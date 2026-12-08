//! GUI machines for agents, one per unit of work (issue #412).
//!
//! An agent can run commands and read files, and nothing else: no screen, no
//! pointer, no keyboard. A real browser login, a desktop installer, "take a
//! screenshot and compare" — all of it is out of reach. This module gives each
//! **task** (or, without a task, each thread) one Linux GUI machine, started on
//! the first `desktop` call and used through it until the work is done.
//!
//! The machine is a smolvm microVM, an **external runtime**: smolvm is fetched
//! and verified by `scripts/desktop/install-smolvm.sh`, not bundled. Its
//! bundled `libkrunfw` carries a Linux kernel under GPL-2.0, so Crosspond
//! (MIT) points at it instead of redistributing it — and the bundled kernel is
//! never the copy on this disk that a person is asked to trust.
//!
//! What is guaranteed here, in the order a reviewer should check it:
//!
//! - **One machine per owner.** A call names a task (the durable container,
//!   ADR 0022) or a thread; the same owner always reaches the same machine, so
//!   a login survives the round trip between implementation and review.
//! - **Isolation is the VM boundary.** Nothing of `~/.zeron`, no SSH key, no
//!   provider credential and no home folder is mounted. The only shares are the
//!   helper directory (read-only, `/run/crosspond`) and, when a caller asks for
//!   one, an explicit worktree.
//! - **The display never leaves loopback.** `SMOLVM_VNC` binds `127.0.0.1`,
//!   and the port a viewer or a screenshot uses is handed out by this module
//!   under a short-lived ticket, so Crosspond's own authentication is the only
//!   way in to an unauthenticated RFB port.
//! - **A machine does not outlive its reason.** A closed task, an idle machine
//!   (`idle_secs`), engine shutdown, or the reaper at boot stops it; the least
//!   recently used is stopped past `max_running`.
//!
//! The operation helper is Crosspond's own static musl binary, mounted at
//! start. Its version must equal the engine's ([`Supervisor::helper_version`]):
//! a machine running a helper from another build is stopped rather than used,
//! because the two halves of the protocol are deployed as one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::environment::{
    DEFAULT_IMAGE, DesktopSettings, HELPER_BINARY, HELPER_MOUNT, LaunchSpec, START_SCRIPT,
};
use crate::rfb::{Framebuffer, RfbClient};

/// The state a machine can be in. The words match the Cloud provider contract
/// (`edge/src/cloud/sandbox-provider.ts`) so a UI can draw both the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Provisioning,
    Ready,
    Stopping,
    Stopped,
    Error,
    Deleted,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provisioning => "provisioning",
            Self::Ready => "ready",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Error => "error",
            Self::Deleted => "deleted",
        }
    }

    pub fn live(self) -> bool {
        matches!(self, Self::Provisioning | Self::Ready | Self::Stopping)
    }
}

/// One machine, as the tools and the UI see it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Desktop {
    /// Who the machine belongs to: `task-…` or `chat-…`.
    pub owner: String,
    /// Whether `owner` is a task (`true`) or a thread/chat.
    pub is_task: bool,
    /// smolvm's name for the machine (`crosspond-<owner>`).
    pub machine: String,
    pub state: State,
    /// Why it is in `error`/`stopped`, when that is a story.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The loopback port its RFB listens on.
    pub vnc_port: u16,
    pub width: u32,
    pub height: u32,
    /// The helper version the machine runs; `None` until it first answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_version: Option<String>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    /// The last moment this machine was used (`ready`, a call, a screenshot).
    #[serde(skip)]
    pub last_used: Option<Instant>,
    /// An explicit worktree shared with the machine, when one was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

impl Desktop {
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "owner": self.owner,
            "isTask": self.is_task,
            "machine": self.machine,
            "state": self.state.as_str(),
            "reason": self.reason,
            "size": [self.width, self.height],
            "helperVersion": self.helper_version,
            "startedAt": self.started_at,
            "worktree": self.worktree,
            "viewer": format!("127.0.0.1:{}", self.vnc_port),
        })
    }
}

/// A refusal: the tool's reply text.
#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    #[error("{0}")]
    Refused(String),
    #[error("smolvm: {0}")]
    Smolvm(String),
    #[error("{0}")]
    Io(String),
}

impl DesktopError {
    fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }
}

type Result<T> = std::result::Result<T, DesktopError>;

/// How smolvm is reached and what a machine is made of.
pub struct Supervisor {
    settings: Mutex<DesktopSettings>,
    data_dir: PathBuf,
    /// The engine's own id: what a machine's label says, so the reaper knows
    /// which machines are its own.
    engine_id: String,
    /// Where the helper and the start script live on this disk.
    helper_dir: PathBuf,
    machines: Mutex<HashMap<String, Desktop>>,
    /// Taken under `machines` while a machine is being started, so two calls
    /// for one owner do not boot two.
    starting: Mutex<()>,
    /// Folders a caller named for an owner that has no machine yet (the engine
    /// calls `share_worktree` before `ensure`), so the first start mounts it.
    /// A folder named for a *running* machine is mounted live instead.
    pending_worktrees: Mutex<HashMap<String, String>>,
    /// Short-lived display tickets (issue #412: the display is unauthenticated,
    /// so a ticket stands in for Crosspond's authentication).
    tickets: Mutex<HashMap<String, Ticket>>,
    /// How long ago a machine was last used; a test may move it forward.
    clock: Clock,
    /// Whether a start waits for the display port to answer. A caller with a
    /// fake runtime (tests) turns the wait off; production always waits.
    display_probe: std::sync::atomic::AtomicBool,
}

struct Ticket {
    owner: String,
    expires: Instant,
}

/// Where `now` comes from: a real clock, or a test's own.
#[derive(Default)]
struct Clock {
    offset: AtomicU64,
}

impl Clock {
    fn now(&self) -> Instant {
        Instant::now() + Duration::from_secs(self.offset.load(Ordering::Relaxed))
    }
}

/// How long a display ticket is good for.
pub const TICKET_TTL: Duration = Duration::from_secs(120);

impl Supervisor {
    /// Open the supervisor over `data_dir`. Nothing is started here; the reaper
    /// runs on the first call (and at boot from the engine).
    pub fn open(data_dir: &Path, engine_id: &str) -> Arc<Self> {
        let settings = DesktopSettings::load(data_dir);
        Arc::new(Self {
            settings: Mutex::new(settings),
            data_dir: data_dir.to_owned(),
            engine_id: engine_id.to_owned(),
            helper_dir: data_dir.join("desktop").join("helper"),
            machines: Mutex::new(HashMap::new()),
            pending_worktrees: Mutex::new(HashMap::new()),
            starting: Mutex::new(()),
            tickets: Mutex::new(HashMap::new()),
            clock: Clock::default(),
            display_probe: std::sync::atomic::AtomicBool::new(true),
        })
    }

    pub async fn settings(&self) -> DesktopSettings {
        self.settings.lock().await.clone()
    }

    pub async fn set_settings(&self, settings: DesktopSettings) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir).map_err(|err| {
            DesktopError::Io(format!("can't write {}: {err}", self.data_dir.display()))
        })?;
        let bytes = serde_json::to_vec_pretty(&settings)
            .map_err(|err| DesktopError::Io(format!("settings are not JSON: {err}")))?;
        std::fs::write(DesktopSettings::path(&self.data_dir), bytes)
            .map_err(|err| DesktopError::Io(format!("can't write the desktop settings: {err}")))?;
        *self.settings.lock().await = settings;
        Ok(())
    }

    /// The helper build this engine expects a machine to run.
    pub fn helper_version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    /// The helper's file on this disk: what a machine mounts. Written by
    /// [`Self::prepare_helper`] from the copy this build ships
    /// ([`Self::shipped_helper`]).
    pub fn helper_path(&self) -> PathBuf {
        self.helper_dir.join(HELPER_BINARY)
    }

    /// The helper shipped beside this executable, when the distribution has
    /// one: `zeron-atspi-helper` next to the engine (or, in a bundled app, in
    /// its `Resources`).
    ///
    /// The engine does not link the helper (it is a guest binary for another
    /// OS and architecture), so this file is how an install carries it. A
    /// development build finds the one `scripts/desktop/build-helper.sh`
    /// produces, by walking up to the checkout's `crates/desktop/helper/dist`.
    pub fn shipped_helper() -> Option<PathBuf> {
        let name = HELPER_BINARY;
        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join(name));
            // macOS: `Contents/MacOS/<exe>` and `Contents/Resources`.
            candidates.push(dir.join("Resources").join(name));
            candidates.push(dir.join("..").join("Resources").join(name));
            // A checkout's build directory: walk up looking for the script's
            // output.
            let mut up = Some(dir);
            for _ in 0..6 {
                let Some(dir) = up else { break };
                candidates.push(dir.join("crates/desktop/helper/dist").join(name));
                up = dir.parent();
            }
        }
        if let Ok(dir) = std::env::var("ZERON_DESKTOP_HELPER") {
            candidates.insert(0, PathBuf::from(dir));
        }
        candidates.into_iter().find(|path| path.is_file())
    }

    /// The helper this engine will mount, installing it from `shipped` when it
    /// is not there yet. `None` when the distribution has no helper at all, so
    /// a caller can say what to build instead of guessing.
    pub fn install_shipped_helper(&self, shipped: Option<&Path>) -> Result<bool> {
        let Some(shipped) = shipped else {
            return Ok(false);
        };
        self.prepare_helper(shipped)?;
        Ok(true)
    }

    /// Make the helper directory the machine mounts: the binary, the start
    /// script, and a `VERSION` the guest can report. Written once per engine
    /// build, so a machine always mounts the build that made it.
    pub fn prepare_helper(&self, helper: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.helper_dir).map_err(|err| {
            DesktopError::Io(format!("can't create {}: {err}", self.helper_dir.display()))
        })?;
        let target = self.helper_path();
        let needs_copy = match (std::fs::metadata(helper), std::fs::metadata(&target)) {
            (Ok(source), Ok(dest)) => {
                source.len() != dest.len() || source.modified().ok() != dest.modified().ok()
            }
            (Ok(_), Err(_)) => true,
            (Err(err), _) => {
                return Err(DesktopError::refused(format!(
                    "the GUI operation helper is missing at {}: {err}. Build it with scripts/desktop/build-helper.sh, or reinstall Crosspond.",
                    helper.display()
                )));
            }
        };
        if needs_copy {
            std::fs::copy(helper, &target).map_err(|err| {
                DesktopError::Io(format!(
                    "can't install the helper at {}: {err}",
                    target.display()
                ))
            })?;
        }
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
        std::fs::write(self.helper_dir.join("start.sh"), START_SCRIPT)
            .map_err(|err| DesktopError::Io(format!("can't write the start script: {err}")))?;
        let _ = std::fs::set_permissions(
            self.helper_dir.join("start.sh"),
            std::fs::Permissions::from_mode(0o755),
        );
        std::fs::write(self.helper_dir.join("VERSION"), self.helper_version())
            .map_err(|err| DesktopError::Io(format!("can't write the helper version: {err}")))?;
        Ok(self.helper_dir.clone())
    }

    /// The machine `owner` has, starting one if it has none.
    pub async fn ensure(&self, owner: &str, is_task: bool) -> Result<Desktop> {
        // Bound before the `if let`, so the map's lock is released: `touch`
        // below takes it again, and a guard held by the scrutinee would
        // deadlock against it.
        let existing = self.machines.lock().await.get(owner).cloned();
        if let Some(machine) = existing {
            if machine.state == State::Ready {
                self.touch(owner).await;
                return Ok(machine);
            }
            if machine.state == State::Provisioning {
                return Err(DesktopError::refused(format!(
                    "the GUI machine for {owner} is still starting"
                )));
            }
            // A stopped or failed machine: a fresh one, never a resurrected one
            // (its scratch disk is gone with it by design).
            if machine.state != State::Stopping {
                self.stop(owner, "restarting").await?;
            }
        }
        let _guard = self.starting.lock().await;
        let existing = self.machines.lock().await.get(owner).cloned();
        if let Some(machine) = existing
            && machine.state == State::Ready
        {
            return Ok(machine);
        }
        self.evict_past_limit().await?;
        let started = self.start(owner, is_task).await?;
        Ok(started)
    }

    async fn start(&self, owner: &str, is_task: bool) -> Result<Desktop> {
        let settings = self.settings().await;
        let helper = self.helper_path();
        if !helper.exists() {
            return Err(DesktopError::refused(format!(
                "the GUI operation helper is not installed at {}. Build it with scripts/desktop/build-helper.sh; the machine mounts it read-only at {HELPER_MOUNT} and never bakes it into the image.",
                helper.display()
            )));
        }
        let (width, height) = settings.dimensions();
        let slot = self.next_port(&settings).await?;
        let mut spec = LaunchSpec::new(owner, &settings, &self.helper_dir, &self.engine_id);
        spec.vnc_port = slot;
        // Only a folder a caller explicitly named: the machine has no other
        // view of this host. It may have been recorded on an earlier row (a
        // restart) or named before the first start (`share_worktree` then
        // `ensure`), so both are read.
        let worktree = match self
            .machines
            .lock()
            .await
            .get(owner)
            .and_then(|machine| machine.worktree.clone())
        {
            Some(worktree) => Some(worktree),
            None => self.pending_worktrees.lock().await.get(owner).cloned(),
        };
        if let Some(worktree) = worktree.as_deref() {
            spec.share(worktree, "/workspace");
        }
        let machine = Desktop {
            owner: owner.to_owned(),
            is_task,
            machine: spec.name.clone(),
            state: State::Provisioning,
            reason: None,
            vnc_port: slot,
            width,
            height,
            helper_version: None,
            started_at: chrono::Utc::now(),
            last_used: None,
            worktree,
        };
        self.machines
            .lock()
            .await
            .insert(owner.to_owned(), machine.clone());
        let outcome = self.launch(&spec, &settings).await;
        let mut machines = self.machines.lock().await;
        match outcome {
            Ok(()) => {
                if let Some(machine) = machines.get_mut(owner) {
                    machine.state = State::Ready;
                    machine.last_used = Some(self.clock.now());
                }
                Ok(machines.get(owner).cloned().unwrap_or(machine))
            }
            Err(err) => {
                if let Some(machine) = machines.get_mut(owner) {
                    machine.state = State::Error;
                    machine.reason = Some(err.to_string());
                }
                Err(err)
            }
        }
    }

    /// Create one machine and start it, waiting for its display.
    ///
    /// Two steps because `smolvm machine create` is the form that carries
    /// labels (the reaper's way home) and `machine start` is the process whose
    /// environment says `SMOLVM_DISPLAY`/`SMOLVM_VNC` — the host then serves
    /// the framebuffer.
    async fn launch(&self, spec: &LaunchSpec, settings: &DesktopSettings) -> Result<()> {
        let (width, height) = settings.dimensions();
        // Nothing of this process's own Crosspond environment — keys, tokens,
        // data dir — rides into a runtime that was asked for a clean machine.
        let clean = |command: &mut zeron_harness::process::Command| {
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("ZERON_") {
                    command.env_remove(key);
                }
            }
        };
        // A machine of this name that a crash left registered would refuse the
        // create ("already exists"): its resources are already gone with the
        // engine, so it is cleared first.
        let _ = self
            .run_smolvm(&["machine", "delete", "--force", "--name", &spec.name])
            .await;
        let mut create = zeron_harness::process::Command::new(&spec.program);
        create.args(&spec.args);
        clean(&mut create);
        create
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let created = create
            .output()
            .await
            .map_err(|err| DesktopError::Smolvm(format!("couldn't run {}: {err}", spec.program)))?;
        if !created.status.success() {
            return Err(DesktopError::Smolvm(said(
                &created.stderr,
                &created.status,
                "machine create",
            )));
        }
        let mut start = zeron_harness::process::Command::new(&spec.program);
        start.args(spec.start_args());
        clean(&mut start);
        start
            .env(crate::environment::DISPLAY_ENV, format!("{width}x{height}"))
            .env(
                crate::environment::VNC_ENV,
                format!("127.0.0.1:{}", spec.vnc_port),
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let started = start
            .output()
            .await
            .map_err(|err| DesktopError::Smolvm(format!("couldn't run {}: {err}", spec.program)))?;
        if !started.status.success() {
            let _ = self
                .run_smolvm(&["machine", "delete", "--force", "--name", &spec.name])
                .await;
            return Err(DesktopError::Smolvm(said(
                &started.stderr,
                &started.status,
                "machine start",
            )));
        }
        if !self.display_probe.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The port answering is not the same as a frame being present: a
        // compositor that never presented leaves a listening RFB server and a
        // black screen, so "started" means one frame was read.
        let deadline = Instant::now() + Duration::from_secs(120);
        let port = spec.vnc_port;
        let mut frame_seen = false;
        loop {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() && !frame_seen {
                frame_seen = tokio::task::spawn_blocking(move || {
                    RfbClient::connect(("127.0.0.1", port))
                        .and_then(|mut client| client.screenshot())
                        .is_ok()
                })
                .await
                .unwrap_or(false);
                if frame_seen {
                    return Ok(());
                }
            }
            if Instant::now() > deadline {
                let _ = self
                    .run_smolvm(&["machine", "stop", "--name", &spec.name])
                    .await;
                let _ = self
                    .run_smolvm(&["machine", "delete", "--force", "--name", &spec.name])
                    .await;
                return Err(DesktopError::Smolvm(
                    "the machine started but its display never opened on loopback".to_owned(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// The port this machine's display gets: its configured base plus the
    /// first free slot, so two machines never share one.
    async fn next_port(&self, settings: &DesktopSettings) -> Result<u16> {
        let machines = self.machines.lock().await;
        let taken: Vec<u16> = machines
            .values()
            .filter(|m| m.state.live())
            .map(|m| m.vnc_port)
            .collect();
        for offset in 0..64u16 {
            let port = settings.vnc_base_port.saturating_add(offset);
            // Ours, and nobody else's: smolvm binds the port only when it
            // starts the machine, and a machine that found someone else there
            // starts without a display. Asking here is the difference between
            // "the port is free in this engine" and "the port is free".
            if taken.contains(&port) || port_in_use(port) {
                continue;
            }
            return Ok(port);
        }
        Err(DesktopError::refused(
            "every display port in this range is taken: stop a GUI machine first, or change `vncBasePort`",
        ))
    }

    /// Stop the least recently used machines until one more fits under the cap.
    async fn evict_past_limit(&self) -> Result<()> {
        let limit = self.settings().await.max_running.max(1);
        loop {
            let victim = {
                let machines = self.machines.lock().await;
                let live: Vec<(&String, &Desktop)> = machines
                    .iter()
                    .filter(|(_, m)| m.state == State::Ready)
                    .collect();
                if live.len() < limit {
                    return Ok(());
                }
                live.into_iter()
                    .min_by_key(|(_, m)| {
                        m.last_used
                            .unwrap_or(Instant::now() - Duration::from_secs(86400))
                    })
                    .map(|(owner, _)| owner.clone())
            };
            match victim {
                Some(owner) => {
                    self.stop(&owner, "the GUI machine limit was reached, so the least recently used one was stopped").await?;
                }
                None => return Ok(()),
            }
        }
    }

    async fn touch(&self, owner: &str) {
        let mut machines = self.machines.lock().await;
        if let Some(machine) = machines.get_mut(owner) {
            machine.last_used = Some(self.clock.now());
        }
    }

    /// The machine `owner` has (`None` when it has none), without starting one.
    pub async fn get(&self, owner: &str) -> Option<Desktop> {
        let machines = self.machines.lock().await;
        machines.get(owner).filter(|m| m.state.live()).cloned()
    }

    /// Every machine this engine holds.
    pub async fn list(&self) -> Vec<Desktop> {
        let machines = self.machines.lock().await;
        let mut all: Vec<Desktop> = machines.values().cloned().collect();
        all.sort_by_key(|machine| machine.started_at);
        all
    }

    /// Stop one machine and give its resources back. Idempotent: stopping a
    /// machine that is already gone is not an error.
    pub async fn stop(&self, owner: &str, why: &str) -> Result<()> {
        let machine = {
            let mut machines = self.machines.lock().await;
            machines.remove(owner)
        };
        self.tickets
            .lock()
            .await
            .retain(|_, ticket| ticket.owner != owner);
        let Some(mut machine) = machine else {
            return Ok(());
        };
        machine.state = State::Stopping;
        machine.reason = Some(why.to_owned());
        let _ = self
            .run_smolvm(&["machine", "stop", "--name", &machine.machine])
            .await;
        let _ = self
            .run_smolvm(&["machine", "delete", "--force", "--name", &machine.machine])
            .await;
        machine.state = State::Deleted;
        Ok(())
    }

    /// Stop every machine (engine shutdown).
    pub async fn stop_all(&self, why: &str) {
        let owners: Vec<String> = self.machines.lock().await.keys().cloned().collect();
        for owner in owners {
            let _ = self.stop(&owner, why).await;
        }
    }

    /// Stop machines nobody is using: idle past `idle_secs`, or owned by a task
    /// that has closed (asked of `owner_open`). Run at boot and on a timer.
    pub async fn reap(&self, owner_open: impl Fn(&str, bool) -> bool) -> Result<usize> {
        let settings = self.settings().await;
        let idle = Duration::from_secs(settings.idle_secs);
        let now = self.clock.now();
        let victims: Vec<(String, String)> = {
            let machines = self.machines.lock().await;
            machines
                .values()
                .filter_map(|machine| {
                    if !machine.state.live() {
                        return Some((
                            machine.owner.clone(),
                            "it was no longer running".to_owned(),
                        ));
                    }
                    if !owner_open(&machine.owner, machine.is_task) && !settings.keep_after_task {
                        return Some((
                            machine.owner.clone(),
                            "its task is closed, so its GUI machine went with it".to_owned(),
                        ));
                    }
                    // A machine that never recorded a use is as old as it is.
                    let last = machine.last_used.unwrap_or_else(|| self.clock.now());
                    if now.duration_since(last) >= idle {
                        return Some((
                            machine.owner.clone(),
                            format!("it was idle for {} minutes", idle.as_secs() / 60),
                        ));
                    }
                    None
                })
                .collect()
        };
        let count = victims.len();
        for (owner, why) in victims {
            let _ = self.stop(&owner, &why).await;
        }
        // Expired tickets go too.
        let now_instant = self.clock.now();
        self.tickets
            .lock()
            .await
            .retain(|_, ticket| ticket.expires > now_instant);
        Ok(count)
    }

    /// Machines smolvm still has, that this engine no longer holds: what a
    /// reaper at boot reclaims after a crash.
    pub async fn orphans(&self) -> Result<Vec<String>> {
        let output = self.run_smolvm(&["machine", "ls", "--json"]).await?;
        let listed: Vec<serde_json::Value> = serde_json::from_str(output.trim())
            .map_err(|err| DesktopError::Smolvm(format!("machine ls is not JSON: {err}")))?;
        let held: Vec<String> = self
            .machines
            .lock()
            .await
            .values()
            .map(|m| m.machine.clone())
            .collect();
        Ok(listed
            .iter()
            .filter_map(|machine| {
                let name = machine["name"].as_str()?;
                let label = machine["labels"]["crosspond.desktop"]
                    .as_str()
                    .unwrap_or_default();
                let ours = name.starts_with("crosspond-")
                    || label == "1"
                    || machine["labels"]["crosspond.engine"].as_str().is_some();
                (ours && !held.iter().any(|held| held == name)).then(|| name.to_owned())
            })
            .collect())
    }

    /// Stop every machine this engine no longer holds (the boot reaper).
    ///
    /// A machine labeled by **another** engine is left alone: two engines on
    /// one device must not stop each other's work.
    pub async fn reap_orphans(&self) -> Result<usize> {
        let output = self.run_smolvm(&["machine", "ls", "--json"]).await?;
        let listed: Vec<serde_json::Value> = serde_json::from_str(output.trim())
            .map_err(|err| DesktopError::Smolvm(format!("machine ls is not JSON: {err}")))?;
        let held: Vec<String> = self
            .machines
            .lock()
            .await
            .values()
            .map(|m| m.machine.clone())
            .collect();
        let mut reaped = 0;
        for machine in listed {
            let Some(name) = machine["name"].as_str() else {
                continue;
            };
            let labels = &machine["labels"];
            let ours =
                labels["crosspond.desktop"].as_str() == Some("1") || name.starts_with("crosspond-");
            if !ours || held.iter().any(|held| held == name) {
                continue;
            }
            if let Some(engine) = labels["crosspond.engine"].as_str()
                && engine != self.engine_id
            {
                continue;
            }
            let _ = self.run_smolvm(&["machine", "stop", "--name", name]).await;
            let _ = self
                .run_smolvm(&["machine", "delete", "--force", "--name", name])
                .await;
            reaped += 1;
        }
        Ok(reaped)
    }

    /// Hand out a display ticket: a viewer or the screenshot uses this, and the
    /// ticket is what stands in for the missing RFB authentication.
    pub async fn ticket(&self, owner: &str) -> Result<(String, u16)> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let id = uuid::Uuid::new_v4().to_string();
        self.tickets.lock().await.insert(
            id.clone(),
            Ticket {
                owner: owner.to_owned(),
                expires: self.clock.now() + TICKET_TTL,
            },
        );
        Ok((id, machine.vnc_port))
    }

    /// Whether a ticket is good, and for which machine's port. Every viewer
    /// connection and every screenshot passes through this.
    pub async fn redeem(&self, ticket: &str) -> Option<u16> {
        let now = self.clock.now();
        let tickets = self.tickets.lock().await;
        let ticket = tickets.get(ticket)?;
        if ticket.expires <= now {
            return None;
        }
        self.machines
            .lock()
            .await
            .get(&ticket.owner)
            .filter(|m| m.state == State::Ready)
            .map(|m| m.vnc_port)
    }

    /// One screenshot, straight from the host's framebuffer.
    ///
    /// It goes through a display ticket like the viewer does, because the port
    /// it reads has no authentication of its own: the engine mints a ticket for
    /// a caller it has already authenticated, and [`Self::redeem`] is the one
    /// gate in front of the display.
    ///
    /// `crop` is an element's screen bounds (as the a11y tree reports them);
    /// `max_side` shrinks the long edge. Both keep the image a review needs
    /// instead of a raw 1280×800 frame the model would pay for.
    pub async fn screenshot(
        &self,
        owner: &str,
        crop: Option<(u16, u16, u16, u16)>,
        max_side: Option<u32>,
    ) -> Result<Framebuffer> {
        let (ticket, _port) = self.ticket(owner).await?;
        self.screenshot_with_ticket(owner, &ticket, crop, max_side)
            .await
            .map(|(_, frame)| frame)
    }

    /// One screenshot for a ticket a caller was given: the display's own gate,
    /// exactly as the live viewer will pass through it.
    pub async fn screenshot_with_ticket(
        &self,
        owner: &str,
        ticket: &str,
        crop: Option<(u16, u16, u16, u16)>,
        max_side: Option<u32>,
    ) -> Result<(u16, Framebuffer)> {
        let port = self.redeem(ticket).await.ok_or_else(|| {
            DesktopError::refused("that display ticket has expired: ask for the screen again")
        })?;
        self.get(owner)
            .await
            .filter(|machine| machine.vnc_port == port)
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let settings = self.settings().await;
        let limit = max_side.unwrap_or(settings.screenshot_max_side);
        self.touch(owner).await;
        let frame = tokio::task::spawn_blocking(move || {
            let mut client = RfbClient::connect(("127.0.0.1", port))
                .map_err(|err| DesktopError::Io(format!("the display refused a read: {err}")))?;
            client
                .screenshot()
                .map_err(|err| DesktopError::Io(format!("the display sent no frame: {err}")))
        })
        .await
        .map_err(|err| DesktopError::Io(format!("the screenshot task ended: {err}")))??;
        Ok((port, crate::image::crop_and_shrink(&frame, crop, limit)))
    }

    /// Share an explicit folder with a machine: the one thing of the person's
    /// that is allowed inside, and only when a caller names it.
    ///
    /// Named before the machine exists (the engine resolves the folder from the
    /// call, then starts), it is kept until the start mounts it with
    /// `-v ...:rw`. Named for a machine already running, it is mounted now
    /// (`smolvm machine mount add`), so the answer is true of the machine the
    /// caller is looking at rather than only of its next start. Nothing else of
    /// the host — no home, no keys, no credentials — is ever mounted.
    pub async fn share_worktree(&self, owner: &str, path: &str) -> Result<()> {
        let canonical = std::fs::canonicalize(path).map_err(|err| {
            DesktopError::refused(format!(
                "`{path}` is not a folder this engine can see: {err}"
            ))
        })?;
        let canonical = canonical.display().to_string();
        let running = {
            let mut machines = self.machines.lock().await;
            match machines.get_mut(owner) {
                Some(machine) if machine.state == State::Ready => Some(machine.machine.clone()),
                Some(machine) => {
                    machine.worktree = Some(canonical.clone());
                    None
                }
                None => None,
            }
        };
        self.pending_worktrees
            .lock()
            .await
            .insert(owner.to_owned(), canonical.clone());
        let Some(machine) = running else {
            return Ok(());
        };
        // A live mount lasts until the machine stops; `start` mounts it again
        // from the recorded folder, so a restart does not lose it.
        self.run_smolvm(&[
            "machine",
            "mount",
            "add",
            "--name",
            &machine,
            "--volume",
            &format!("{canonical}:/workspace"),
        ])
        .await?;
        if let Some(machine) = self.machines.lock().await.get_mut(owner) {
            machine.worktree = Some(canonical);
        }
        Ok(())
    }

    /// A keystroke, typed text or a click, through the host's RFB session.
    ///
    /// This is the third step of the operating order: after the a11y tree and
    /// commands, for what neither reaches (a canvas, a custom-drawn UI). It
    /// holds the display port no longer than the events themselves.
    pub async fn input(&self, owner: &str, request: &serde_json::Value) -> Result<()> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let port = machine.vnc_port;
        let action = request["action"].as_str().unwrap_or_default().to_owned();
        let spec = request.clone();
        self.touch(owner).await;
        tokio::task::spawn_blocking(move || {
            let mut client = RfbClient::connect(("127.0.0.1", port))
                .map_err(|err| DesktopError::Io(format!("the display refused input: {err}")))?;
            let outcome = match action.as_str() {
                "key" => crate::input::press(&mut client, spec["key"].as_str().unwrap_or_default()),
                "type" => {
                    crate::input::type_text(&mut client, spec["text"].as_str().unwrap_or_default())
                }
                "click" => {
                    let x = spec["x"].as_u64().unwrap_or(0) as u16;
                    let y = spec["y"].as_u64().unwrap_or(0) as u16;
                    crate::input::click(&mut client, x, y)
                }
                other => {
                    return Err(DesktopError::refused(format!(
                        "`{other}` is not input the display takes"
                    )));
                }
            };
            outcome.map_err(|err| DesktopError::Io(err.to_string()))
        })
        .await
        .map_err(|err| DesktopError::Io(format!("the input task ended: {err}")))?
    }

    /// Run the operation helper inside the machine, one request in and one
    /// reply out.
    pub async fn helper(
        &self,
        owner: &str,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let argument = serde_json::to_string(request)
            .map_err(|err| DesktopError::Io(format!("the request is not JSON: {err}")))?;
        let mut args = vec![
            "machine".to_owned(),
            "exec".to_owned(),
            "--name".to_owned(),
            machine.machine.clone(),
            "--".to_owned(),
            "env".to_owned(),
        ];
        args.extend(
            crate::environment::GUEST_ENV
                .iter()
                .map(|(key, value)| format!("{key}={value}")),
        );
        args.push(format!("{HELPER_MOUNT}/{HELPER_BINARY}"));
        args.push(argument);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = self.run_smolvm(&args).await?;
        self.touch(owner).await;
        let reply = output.trim();
        serde_json::from_str(reply).map_err(|err| {
            DesktopError::Io(format!(
                "the helper's reply is not JSON ({err}): {}",
                reply.chars().take(400).collect::<String>()
            ))
        })
    }

    /// Run a shell command **inside** the machine: how an agent starts a
    /// browser, and the second step of the operating order (after the tree,
    /// before coordinates) for what no element exposes.
    pub async fn run(&self, owner: &str, command: &str, timeout: Duration) -> Result<String> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        if command.trim().is_empty() {
            return Err(DesktopError::refused("the command is empty"));
        }
        let mut args = vec![
            "machine".to_owned(),
            "exec".to_owned(),
            "--name".to_owned(),
            machine.machine.clone(),
            // A command that outlives its own call is the caller's business;
            // this one is bounded so a wedge does not hold the tool.
            "--timeout".to_owned(),
            format!("{}s", timeout.as_secs().max(1)),
            "--".to_owned(),
            "env".to_owned(),
        ];
        args.extend(
            crate::environment::GUEST_ENV
                .iter()
                .map(|(key, value)| format!("{key}={value}")),
        );
        args.push("/bin/sh".to_owned());
        args.push("-c".to_owned());
        args.push(command.to_owned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = self.run_smolvm(&args).await?;
        self.touch(owner).await;
        Ok(output)
    }

    /// The helper version a guest reports, when it can say.
    pub async fn probe_helper(&self, owner: &str) -> Result<String> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let output = self
            .run_smolvm(&[
                "machine",
                "exec",
                "--name",
                &machine.machine,
                "--",
                "cat",
                &format!("{HELPER_MOUNT}/VERSION"),
            ])
            .await?;
        Ok(output.trim().to_owned())
    }

    async fn run_smolvm(&self, args: &[&str]) -> Result<String> {
        let settings = self.settings().await;
        let program = if settings.smolvm.trim().is_empty() {
            "smolvm".to_owned()
        } else {
            settings.smolvm.clone()
        };
        let output = zeron_harness::process::Command::new(&program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|err| {
                DesktopError::Smolvm(format!(
                    "couldn't run {program} (see scripts/desktop/install-smolvm.sh): {err}"
                ))
            })?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(DesktopError::Smolvm(if said.is_empty() {
                format!("{program} {} exited {}", args.join(" "), output.status)
            } else {
                said
            }));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Install the helper and start the reaper; called once at engine boot.
    /// A device with no smolvm (or no helper) is not an error: `desktop` says
    /// so when it is called, and the engine boots as it always did.
    pub async fn boot(self: &Arc<Self>, bundled_helper: Option<&Path>) {
        if let Some(helper) = bundled_helper
            && let Err(err) = self.prepare_helper(helper)
        {
            tracing::info!(error = %err, "desktop: the helper is not installed");
        }
        match self.reap_orphans().await {
            Ok(0) => {}
            Ok(n) => tracing::info!(machines = n, "desktop: reaped orphaned GUI machines"),
            Err(DesktopError::Smolvm(err)) if err.contains("couldn't run") => {}
            Err(err) => tracing::info!(error = %err, "desktop: the orphan reaper could not run"),
        }
    }

    /// Don't wait for a display port after `machine run` (a fake runtime in a
    /// test opens none). Production never calls this.
    #[doc(hidden)]
    pub fn without_display_probe(&self) {
        self.display_probe.store(false, Ordering::Relaxed);
    }

    /// Move the clock forward, so an idle machine can be tested in a moment
    /// rather than half an hour.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.clock.offset.fetch_add(by.as_secs(), Ordering::Relaxed);
    }
}

/// Whether anything listens on `port` on loopback right now.
fn port_in_use(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

/// A failed smolvm command's own words, or its status when it said nothing.
fn said(stderr: &[u8], status: &std::process::ExitStatus, what: &str) -> String {
    let said = String::from_utf8_lossy(stderr);
    let said = said.trim();
    if said.is_empty() {
        format!("{what} exited {status}")
    } else {
        said.to_owned()
    }
}

/// The base image a boot expects, for a caller that wants to say what to build.
pub fn base_image() -> &'static str {
    DEFAULT_IMAGE
}

/// The data dir's helper folder, for a caller installing one by hand.
pub fn helper_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop").join("helper")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_someone_else_holds_is_not_offered() {
        // A listener on the base port stands in for any other program: the
        // machine started there would come up with no display, which is what a
        // first end-to-end run actually hit.
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(port_in_use(port), "{port} should read as taken");
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let free_port = free.local_addr().unwrap().port();
        drop(free);
        assert!(!port_in_use(free_port));
    }
}
