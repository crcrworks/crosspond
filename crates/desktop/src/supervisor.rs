//! GUI machines for agents, one per unit of work (issue #412).
//!
//! An agent can run commands and read files, and nothing else: no screen, no
//! pointer, no keyboard. A real browser login, a desktop installer, "take a
//! screenshot and compare" — all of it is out of reach. This module gives each
//! **task** (or, without a task, each thread) one Linux GUI machine, started on
//! the first `desktop` call and used through it until the work is done.
//!
//! The machine is a smolvm microVM, an **external runtime**: smolvm is
//! upstream's release, fetched and verified by the engine on first use
//! ([`crate::runtime`], issue #474) into `{data dir}/runtime/smolvm-<version>`,
//! not bundled. Its bundled `libkrunfw` carries a Linux kernel under GPL-2.0,
//! so Crosspond (MIT) points at it instead of redistributing it — and the
//! bundled kernel is never the copy on this disk that a person is asked to
//! trust.
//!
//! What is guaranteed here, in the order a reviewer should check it:
//!
//! - **One machine per owner.** A call names a task (the durable container,
//!   ADR 0022) or a thread; the same owner always reaches the same machine, so
//!   a login survives the round trip between implementation and review.
//! - **Isolation is the VM boundary.** Nothing of `~/.zeron`, no SSH key, no
//!   provider credential and no home folder is mounted. The only shares are the
//!   helper directory (read-only, `/run/crosspond`), the dedicated cache and,
//!   when a caller explicitly names them, named host mounts with their declared
//!   `ro`/`rw` mode (the legacy `worktree` is one at `/workspace`). Scratch
//!   mounts and per-mount scratch directories live only inside the guest.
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
//!
//! # Where the runtime comes from (issue #474)
//!
//! Three answers, in this order, and [`Supervisor::runtime`] is the one place
//! that decides them: an explicit [`DesktopSettings::smolvm`] (a path, or a
//! word on `PATH` — the developer's and the offline machine's answer); else
//! the pinned runtime this engine fetched into the data dir; else a fetch,
//! on the first `desktop` call that needs a machine, from a pinned and
//! checksum-verified archive ([`crate::runtime`]). `PATH` is still looked at
//! last so a hand-installed `scripts/desktop/install-smolvm.sh` keeps working
//! untouched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::environment::{
    BOT_RECIPE, CACHE_ENV, CACHE_MOUNT, DEFAULT_IMAGE, DesktopSettings, HEADLESS_ENV,
    HEADLESS_SCRIPT, HELPER_BINARY, HELPER_MOUNT, Isolation, LaunchSpec, MountMode, NamedMount,
    Profile, ResolvedRecipe, SCRATCH_ROOT, START_SCRIPT, WORKSPACE_MOUNT, WORKTREE_MOUNT_NAME,
    resolve_recipe, resolve_recipe_with_default, validate_mounts,
};
use crate::rfb::{Framebuffer, RfbClient};
use crate::runtime::RuntimeStatus;
use crate::snapshot::{
    LOGICAL_CACHE, LOGICAL_HELPER, SNAPSHOT_VERSION, SnapshotMetadata, SnapshotMount, SnapshotStore,
};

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
    /// An explicit worktree shared with the machine, when one was asked for
    /// (the compatibility name of the `worktree` mount at `/workspace`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The named environment recipe this machine started with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<String>,
    /// Named mounts (host-backed and machine-local scratch) this machine has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<NamedMount>,
    /// The clean-environment snapshot key this machine used or built (issue
    /// #572, second stage). Absent when the recipe needs no preparation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// Whether the snapshot already existed (`true`) or a clean builder made
    /// it during this start (`false`).
    #[serde(default)]
    pub snapshot_hit: bool,
    /// Persistent per-bot or the existing isolated task/chat disposable VM.
    #[serde(default)]
    pub isolation: Isolation,
    /// Headless or desktop boot profile.
    #[serde(default)]
    pub profile: Profile,
    /// The bot that owns a persistent VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
}

impl Desktop {
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "owner": self.owner,
            "isTask": self.is_task,
            "machine": self.machine,
            "state": self.state.as_str(),
            "reason": self.reason,
            "size": (self.profile == Profile::Desktop).then(|| [self.width, self.height]),
            "helperVersion": self.helper_version,
            "startedAt": self.started_at,
            "worktree": self.worktree,
            "recipe": self.recipe,
            "mounts": self.mounts,
            "snapshot": self.snapshot,
            "snapshotHit": self.snapshot_hit,
            "isolation": self.isolation.as_str(),
            "persistent": self.isolation == Isolation::Bot,
            "profile": self.profile.as_str(),
            "botId": self.bot_id,
            "viewer": (self.profile == Profile::Desktop)
                .then(|| format!("127.0.0.1:{}", self.vnc_port)),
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

/// Per-start choices (issue #572): the named environment recipe and any named
/// mounts requested for this start. Both are optional so the default start is
/// exactly the pre-recipe behavior.
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub recipe: Option<String>,
    pub mounts: Vec<NamedMount>,
}

/// A start with lifetime, profile and bot identity (issue #1098). `StartOptions`
/// stays as the backward-compatible pre-bot shape.
#[derive(Debug, Clone, Default)]
pub struct MachineOptions {
    pub recipe: Option<String>,
    pub mounts: Vec<NamedMount>,
    pub isolation: Isolation,
    pub profile: Profile,
    pub bot_id: Option<String>,
}

impl From<StartOptions> for MachineOptions {
    fn from(options: StartOptions) -> Self {
        Self {
            recipe: options.recipe,
            mounts: options.mounts,
            ..Self::default()
        }
    }
}

/// Structured result of one command in a VM (`exec`): stdout, stderr and the
/// process exit code; a non-zero exit is a result, not an error.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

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
    /// Named mounts a caller asked for on an owner that has no machine yet
    /// (from `share_mount`, `share_worktree`, or `ensure_with`), so the first
    /// start mounts them. A mount named for a *running* machine is added live
    /// instead.
    pending_mounts: Mutex<HashMap<String, Vec<NamedMount>>>,
    /// Serializes cache garbage collection, which only runs while no machine is
    /// live (issue #572).
    cache_gc: Mutex<()>,
    /// One clean-environment snapshot build at a time (issue #572, second
    /// stage): two owners wanting the same key share one builder rather than
    /// racing two checkpoints into the same file.
    snapshot_build: Mutex<()>,
    /// Builder machines currently being prepared, so the orphan reaper never
    /// takes one away from a live build.
    builders: Mutex<HashSet<String>>,
    /// Short-lived display tickets (issue #412: the display is unauthenticated,
    /// so a ticket stands in for Crosspond's authentication).
    tickets: Mutex<HashMap<String, Ticket>>,
    /// Who has the machine's pointer and keyboard right now (issue #442): the
    /// person, when they took it over from the live viewer, so the agent's own
    /// input is refused with a reason instead of fighting them. Kept in memory
    /// and cleared with the machine: an engine that restarts holds no takeover.
    takeovers: Mutex<HashSet<String>>,
    /// How long ago a machine was last used; a test may move it forward.
    clock: Clock,
    /// The runtime a start would use, and how a bootstrap of it is going
    /// (issue #474): `None` until someone asks, so a device that never opens
    /// a machine never looks at the network.
    runtime: Arc<Mutex<Option<RuntimeStatus>>>,
    /// One bootstrap at a time: two owners starting at once share the one
    /// download rather than racing two into the same folder.
    bootstrapping: Mutex<()>,
    /// Whether a start waits for the display port to answer. A caller with a
    /// fake runtime (tests) turns the wait off; production always waits.
    display_probe: std::sync::atomic::AtomicBool,
    /// How long each start stage may take, in seconds. Production uses the
    /// defaults above; tests lower them so a wedged runtime is a second, not
    /// the bridge's 660 s.
    create_timeout: AtomicU64,
    start_timeout: AtomicU64,
    display_wait: AtomicU64,
}

/// `smolvm machine create` includes the first pull of the image: a clean
/// install on a slow connection may take minutes, but it must not wait out a
/// tool call with no answer.
const CREATE_TIMEOUT: Duration = Duration::from_secs(300);
/// `machine start` boots the VM. A start that has not answered in this long is
/// wedged, not slow.
const START_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a started machine gets to present one frame.
const DISPLAY_WAIT: Duration = Duration::from_secs(120);
/// One display probe: connect, handshake and one frame. Longer than the RFB
/// client's own IO timeout, so a slow guest still gets a full attempt.
const DISPLAY_PROBE: Duration = Duration::from_secs(15);
/// One recipe install/verify command inside a fresh guest. Long enough for an
/// `apk add` or toolchain setup, bounded so a wedged step does not hold a start.
const RECIPE_STEP_TIMEOUT: Duration = Duration::from_secs(600);

struct Ticket {
    owner: String,
    expires: Instant,
}

impl Ticket {
    fn live(&self, now: Instant) -> bool {
        self.expires > now
    }
}

/// The result of trying to prepare a clean snapshot for a start.
enum SnapshotBuild {
    /// A promoted snapshot at this metadata.
    Ready(SnapshotMetadata),
    /// The recipe itself failed; the start fails with this.
    Recipe(DesktopError),
    /// The environment prepared but the checkpoint could not be promoted;
    /// the start falls back to a direct machine.
    Unavailable(String),
}

/// The shell command that creates every machine-local scratch directory a
/// named mount set needs (cargo target, scratch root, per-mount scratch and
/// scratch-mount guest directories).
fn scratch_mkdir(mounts: &[NamedMount]) -> String {
    let mut dirs = vec![
        crate::environment::CARGO_TARGET_DIR.to_owned(),
        SCRATCH_ROOT.to_owned(),
    ];
    for mount in mounts {
        dirs.push(mount.scratch_dir());
        if mount.is_scratch() {
            dirs.push(mount.guest.clone());
        }
    }
    dirs.sort();
    dirs.dedup();
    let quoted: Vec<String> = dirs
        .iter()
        .map(|dir| format!("'{}'", dir.replace('\'', "'\\''")))
        .collect();
    format!("mkdir -p {}", quoted.join(" "))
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
            pending_mounts: Mutex::new(HashMap::new()),
            cache_gc: Mutex::new(()),
            snapshot_build: Mutex::new(()),
            builders: Mutex::new(HashSet::new()),
            starting: Mutex::new(()),
            tickets: Mutex::new(HashMap::new()),
            takeovers: Mutex::new(HashSet::new()),
            clock: Clock::default(),
            runtime: Arc::new(Mutex::new(None)),
            bootstrapping: Mutex::new(()),
            display_probe: std::sync::atomic::AtomicBool::new(true),
            create_timeout: AtomicU64::new(CREATE_TIMEOUT.as_secs()),
            start_timeout: AtomicU64::new(START_TIMEOUT.as_secs()),
            display_wait: AtomicU64::new(DISPLAY_WAIT.as_secs()),
        })
    }

    pub async fn settings(&self) -> DesktopSettings {
        self.settings.lock().await.clone()
    }

    pub async fn set_settings(&self, settings: DesktopSettings) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir).map_err(|err| {
            DesktopError::Io(format!("can't write {}: {err}", self.data_dir.display()))
        })?;
        // Refuse a cache that would expose the home or the data dir before it
        // is written down, rather than at the next start.
        crate::cache::resolve(&settings, &self.data_dir).map_err(DesktopError::refused)?;
        settings.validate().map_err(DesktopError::refused)?;
        let bytes = serde_json::to_vec_pretty(&settings)
            .map_err(|err| DesktopError::Io(format!("settings are not JSON: {err}")))?;
        std::fs::write(DesktopSettings::path(&self.data_dir), bytes)
            .map_err(|err| DesktopError::Io(format!("can't write the desktop settings: {err}")))?;
        *self.settings.lock().await = settings;
        // The answer to "which runtime?" depends on `smolvm` (issue #474), so a
        // remembered answer is stale the moment the setting changes: forget it
        // rather than keep pointing a start at the runtime the person just
        // replaced.
        *self.runtime.lock().await = None;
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
                    "the GUI operation helper is missing at {}: {err}. Reinstall Crosspond so the installer places it; in a source checkout build it with scripts/desktop/build-helper.sh.",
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
        }
        self.write_helper_support()?;
        Ok(self.helper_dir.clone())
    }

    /// The parts of the mount that are this engine's, not the helper binary's:
    /// the start script and the version the guest reports. Written whenever a
    /// start is about to mount the directory, because an older or interrupted
    /// install can leave the binary behind without them — and then smolvm
    /// starts a VM whose workload is `/bin/sh: can't open start.sh`, which
    /// used to look like a machine that simply never drew a frame.
    fn write_helper_support(&self) -> Result<()> {
        std::fs::create_dir_all(&self.helper_dir).map_err(|err| {
            DesktopError::Io(format!("can't create {}: {err}", self.helper_dir.display()))
        })?;
        for (name, body) in [("start.sh", START_SCRIPT), ("headless.sh", HEADLESS_SCRIPT)] {
            let script = self.helper_dir.join(name);
            std::fs::write(&script, body)
                .map_err(|err| DesktopError::Io(format!("can't write the {name}: {err}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755));
            }
        }
        std::fs::write(self.helper_dir.join("VERSION"), self.helper_version())
            .map_err(|err| DesktopError::Io(format!("can't write the helper version: {err}")))?;
        Ok(())
    }

    /// The machine `owner` has, starting one if it has none. The pre-recipe
    /// entry point: same as `ensure_with` with no recipe or mount override.
    pub async fn ensure(&self, owner: &str, is_task: bool) -> Result<Desktop> {
        self.ensure_with(owner, is_task, StartOptions::default())
            .await
    }

    /// The machine `owner` has, starting one with the given per-start recipe
    /// and mounts if it has none (issue #572). A running machine keeps its
    /// recipe; asking for another recipe is refused rather than silently
    /// ignored. Mounts named for a running machine are added live.
    pub async fn ensure_with(
        &self,
        owner: &str,
        is_task: bool,
        options: StartOptions,
    ) -> Result<Desktop> {
        self.ensure_machine(owner, is_task, options.into()).await
    }

    /// The full start (issue #1098): persistent per-bot or isolated disposable,
    /// headless or desktop. `owner` is the task/chat owner for isolated, or the
    /// `bot:<id>` key for a persistent bot VM (with `bot_id` naming the bot).
    pub async fn ensure_machine(
        &self,
        owner: &str,
        is_task: bool,
        options: MachineOptions,
    ) -> Result<Desktop> {
        let settings = self.settings().await;
        let isolation = options.isolation;
        let profile = options.profile;
        let bot_id = options.bot_id.clone().filter(|id| !id.trim().is_empty());
        let owner_key = if isolation == Isolation::Bot {
            let bot = bot_id.as_deref().ok_or_else(|| {
                DesktopError::refused("a persistent bot VM needs a bot id (owner `bot:<id>`)")
            })?;
            format!("bot:{bot}")
        } else {
            owner.to_owned()
        };
        let machine_name = match isolation {
            Isolation::Bot => format!(
                "crosspond-bot-{}",
                crate::environment::slug(bot_id.as_deref().unwrap_or(&owner_key))
            ),
            Isolation::Isolated => format!("crosspond-{}", crate::environment::slug(&owner_key)),
        };
        let existing_row = self.machines.lock().await.get(&owner_key).cloned();
        let listed = if isolation == Isolation::Bot && existing_row.is_none() {
            self.listed_machine(&machine_name).await
        } else {
            None
        };
        let found_recipe = listed.as_ref().and_then(|machine| {
            machine["labels"]["crosspond.recipe"]
                .as_str()
                .map(str::to_owned)
        });
        let requested = options
            .recipe
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let explicit_recipe = requested.is_some();
        if isolation == Isolation::Bot
            && explicit_recipe
            && let Some(running) = found_recipe.as_deref()
            && running != requested.unwrap_or_default()
        {
            return Err(DesktopError::refused(format!(
                "the persistent bot VM for {owner_key} was created with recipe `{running}`; stop and `reset` it before starting it with `{}`",
                requested.unwrap_or_default()
            )));
        }
        let default_recipe = if isolation == Isolation::Bot {
            found_recipe.as_deref().unwrap_or(BOT_RECIPE)
        } else {
            crate::environment::DEFAULT_RECIPE
        };
        let resolved = resolve_recipe_with_default(&settings, requested, default_recipe)
            .map_err(DesktopError::refused)?;
        // A single start's mount list is validated as a whole before any of it
        // is applied: duplicate names or guest paths must not silently replace
        // one another in `pending_mounts`.
        validate_mounts(&options.mounts).map_err(DesktopError::refused)?;
        for mount in &options.mounts {
            self.share_mount(&owner_key, mount).await?;
        }
        let existing = self.machines.lock().await.get(&owner_key).cloned();
        let mut resume_existing = listed.is_some();
        if let Some(machine) = existing {
            if machine.state == State::Ready {
                if explicit_recipe
                    && let Some(running) = machine.recipe.as_deref()
                    && running != resolved.name
                {
                    return Err(DesktopError::refused(format!(
                        "the GUI machine for {owner_key} is already running recipe `{running}`; stop it before starting it with `{}`",
                        resolved.name
                    )));
                }
                if machine.profile != profile {
                    return Err(DesktopError::refused(format!(
                        "the machine for {owner_key} is already running with profile `{}`; stop it before starting it as `{}`",
                        machine.profile.as_str(),
                        profile.as_str()
                    )));
                }
                self.touch(&owner_key).await;
                return Ok(machine);
            }
            if machine.state == State::Provisioning {
                return Err(DesktopError::refused(format!(
                    "the GUI machine for {owner_key} is still starting"
                )));
            }
            if isolation == Isolation::Bot {
                if explicit_recipe
                    && machine
                        .recipe
                        .as_deref()
                        .is_some_and(|running| running != resolved.name)
                {
                    return Err(DesktopError::refused(format!(
                        "the persistent bot VM for {owner_key} was created with recipe `{}`; stop and `reset` it before starting it with `{}`",
                        machine.recipe.as_deref().unwrap_or_default(),
                        resolved.name
                    )));
                }
                // A persistent VM's disk survives stop/error: reuse the same
                // machine instead of creating a fresh one. An error row whose
                // machine never got created starts fresh.
                resume_existing = if machine.state == State::Stopped {
                    true
                } else if machine.state == State::Error {
                    self.listed_machine(&machine.machine).await.is_some()
                } else {
                    true
                };
            } else if machine.state != State::Stopping {
                self.stop(&owner_key, "restarting").await?;
            }
        }
        let _guard = self.starting.lock().await;
        let existing = self.machines.lock().await.get(&owner_key).cloned();
        if let Some(machine) = existing
            && machine.state == State::Ready
        {
            if explicit_recipe
                && let Some(running) = machine.recipe.as_deref()
                && running != resolved.name
            {
                return Err(DesktopError::refused(format!(
                    "the GUI machine for {owner_key} is already running recipe `{running}`; stop it before starting it with `{}`",
                    resolved.name
                )));
            }
            if machine.profile != profile {
                return Err(DesktopError::refused(format!(
                    "the machine for {owner_key} is already running with profile `{}`; stop it before starting it as `{}`",
                    machine.profile.as_str(),
                    profile.as_str()
                )));
            }
            return Ok(machine);
        }
        self.evict_past_limit().await?;
        self.start(
            &owner_key,
            is_task,
            &resolved,
            profile,
            isolation,
            bot_id.as_deref(),
            resume_existing,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start(
        &self,
        owner: &str,
        is_task: bool,
        resolved: &ResolvedRecipe,
        profile: Profile,
        isolation: Isolation,
        bot_id: Option<&str>,
        resume_existing: bool,
    ) -> Result<Desktop> {
        let settings = self.settings().await;
        let (os, arch) = crate::runtime::this_host();
        if let Some(reason) = unsupported_host(
            &settings.smolvm,
            crate::runtime::this_asset().is_some(),
            os,
            arch,
        ) {
            return Err(DesktopError::refused(reason));
        }
        let helper = self.helper_path();
        let needs_helper = profile == Profile::Desktop;
        if needs_helper && !helper.is_file() {
            return Err(DesktopError::refused(format!(
                "the GUI operation helper is not installed at {}. Reinstall Crosspond so the installer places it; in a source checkout build it with scripts/desktop/build-helper.sh. The machine mounts it read-only at {HELPER_MOUNT} and never bakes it into the image.",
                helper.display()
            )));
        }
        // The binary may be here from an older install while the script and
        // version are not. They are cheap to write and the mount needs all
        // three, so repair them before the machine boots rather than starting
        // a guest whose workload dies immediately.
        self.write_helper_support()?;
        let (width, height) = settings.dimensions();
        let slot = if profile == Profile::Headless {
            0
        } else {
            self.next_port(&settings).await?
        };
        let machine_name = match isolation {
            Isolation::Bot => format!(
                "crosspond-bot-{}",
                crate::environment::slug(bot_id.unwrap_or(owner))
            ),
            Isolation::Isolated => format!("crosspond-{}", crate::environment::slug(owner)),
        };
        // The row goes in **before** the runtime is resolved, so a clean
        // install's first fetch is visible as a machine being provisioned
        // instead of a status that says there is none (issue #474).
        let mut machine = Desktop {
            owner: owner.to_owned(),
            is_task,
            machine: machine_name.clone(),
            state: State::Provisioning,
            reason: None,
            vnc_port: slot,
            width,
            height,
            helper_version: None,
            started_at: chrono::Utc::now(),
            last_used: None,
            worktree: None,
            recipe: Some(resolved.name.clone()),
            mounts: Vec::new(),
            snapshot: None,
            snapshot_hit: false,
            isolation,
            profile,
            bot_id: bot_id.map(str::to_owned),
        };
        self.machines
            .lock()
            .await
            .insert(owner.to_owned(), machine.clone());
        // Now the runtime: an explicit setting, the fetched copy, `PATH`, else
        // a bootstrap whose progress `runtime_status` reports.
        let program = match self.program().await {
            Ok(program) => program,
            Err(err) => {
                machine.state = State::Error;
                machine.reason = Some(err.to_string());
                self.machines
                    .lock()
                    .await
                    .insert(owner.to_owned(), machine.clone());
                return Err(err);
            }
        };
        // The inputs outlive the machine: public package downloads and compiler
        // caches live in a host directory mounted read-write at `/cache`.
        let resolved_cache =
            crate::cache::resolve(&settings, &self.data_dir).map_err(DesktopError::refused)?;
        if let Some(cache) = &resolved_cache {
            self.collect_cache(cache, settings.cache_max_bytes).await;
            for decl in &resolved.cache {
                let dir = cache.join(decl.dir.trim().trim_matches('/'));
                std::fs::create_dir_all(&dir).map_err(|err| {
                    DesktopError::Io(format!(
                        "can't create the recipe `{}` cache at {}: {err}",
                        resolved.name,
                        dir.display()
                    ))
                })?;
            }
        }
        // Only mounts a person or caller explicitly named — from settings,
        // from a previous `share_mount`/`share_worktree` call, or from this
        // start's options. Settings provide defaults; pending names replace a
        // same-named default. Nothing else of the host is ever mounted.
        let mut effective = settings.mounts.clone();
        if let Some(pending) = self.pending_mounts.lock().await.get(owner).cloned() {
            for mount in pending {
                if let Some(at) = effective.iter().position(|m| m.name == mount.name) {
                    effective[at] = mount;
                } else {
                    effective.push(mount);
                }
            }
        }
        validate_mounts(&effective).map_err(DesktopError::refused)?;
        for mount in &mut effective {
            if let Some(host) = mount.host.as_deref() {
                let canonical = std::fs::canonicalize(host).map_err(|err| {
                    DesktopError::refused(format!(
                        "`{host}` (mount `{}`) is not a folder this engine can see: {err}",
                        mount.name
                    ))
                })?;
                if !canonical.is_dir() {
                    return Err(DesktopError::refused(format!(
                        "`{host}` (mount `{}`) is not a folder",
                        mount.name
                    )));
                }
                mount.host = Some(canonical.display().to_string());
            }
        }
        // Clean-environment snapshots (issue #572, second stage): only
        // disposable isolated machines restore from a clean builder. A
        // persistent bot VM's disk is its own prepared base and is never
        // checkpointed into or restored from the shared snapshot store.
        let mut snapshot_key_used: Option<String> = None;
        let mut snapshot_hit = false;
        let mut restored_from_snapshot = false;
        let mut captured_mounts: Vec<SnapshotMount> = Vec::new();
        let mut checkpoint: Option<PathBuf> = None;
        if isolation == Isolation::Isolated {
            if settings.snapshot_generations == 0 {
                let _ = self.snapshots().prune_generations(0);
            } else if !resolved.install.is_empty() || !resolved.verify.is_empty() {
                // Keep the cap true even when this start is a cache hit.
                let _ = self
                    .snapshots()
                    .prune_generations(settings.snapshot_generations);
                let image_digest = crate::snapshot::image_digest(&resolved.image).await;
                let (key, recipe_digest) = crate::snapshot::snapshot_key(resolved, &image_digest);
                let store = self.snapshots();
                let found = store.find(&key).await;
                let prepared = if let Some(metadata) = found {
                    snapshot_hit = true;
                    Some(metadata)
                } else {
                    let _one_build = self.snapshot_build.lock().await;
                    // Another owner may have promoted the same key while this one
                    // waited for the build lock.
                    if let Some(metadata) = store.find(&key).await {
                        snapshot_hit = true;
                        Some(metadata)
                    } else {
                        match self
                            .build_snapshot(
                                &program,
                                &settings,
                                resolved,
                                &key,
                                &recipe_digest,
                                &image_digest,
                                resolved_cache.as_deref(),
                            )
                            .await
                        {
                            SnapshotBuild::Ready(metadata) => {
                                store.prune_generations(settings.snapshot_generations);
                                Some(metadata)
                            }
                            SnapshotBuild::Recipe(err) => {
                                let mut machines = self.machines.lock().await;
                                if let Some(machine) = machines.get_mut(owner) {
                                    machine.state = State::Error;
                                    machine.reason = Some(err.to_string());
                                }
                                return Err(err);
                            }
                            SnapshotBuild::Unavailable(reason) => {
                                tracing::info!(key = %key, error = %reason, "desktop: clean snapshot was not promoted; preparing the machine directly");
                                None
                            }
                        }
                    }
                };
                if let Some(metadata) = prepared {
                    snapshot_key_used = Some(key.clone());
                    restored_from_snapshot = true;
                    checkpoint = Some(store.checkpoint_path(&key));
                    captured_mounts = metadata.mounts;
                }
            }
        }
        let spec = if let Some(checkpoint) = checkpoint.as_deref() {
            // A live checkpoint fixes its resources, devices and workload
            // command; restore relocates the mounts it captured by logical
            // name. Task named mounts are attached live after the start
            // (they were deliberately absent from the clean builder).
            let mut spec = LaunchSpec::restoring(
                &machine_name,
                owner,
                &self.helper_dir,
                &self.engine_id,
                &program,
                checkpoint,
            );
            spec.vnc_port = slot;
            for captured in &captured_mounts {
                match captured.name.as_str() {
                    LOGICAL_HELPER => {
                        // `LaunchSpec::restoring` carries the helper mount.
                    }
                    LOGICAL_CACHE => {
                        let host = crate::cache::resolve_dir(&settings, &self.data_dir)
                            .map_err(DesktopError::refused)?;
                        spec.mount(&NamedMount {
                            name: LOGICAL_CACHE.to_owned(),
                            host: Some(host.display().to_string()),
                            guest: captured.guest.clone(),
                            mode: captured.mode,
                        });
                    }
                    other => {
                        return Err(DesktopError::refused(format!(
                            "the clean snapshot for recipe `{}` captured host mount `{other}`, which this engine cannot re-resolve; the snapshot is ignored and the recipe runs directly",
                            resolved.name
                        )));
                    }
                }
            }
            spec
        } else {
            let mut spec = LaunchSpec::named(
                &machine_name,
                owner,
                &settings,
                &self.helper_dir,
                &self.engine_id,
                &program,
            );
            spec.vnc_port = slot;
            spec.set_image(&resolved.image);
            if isolation == Isolation::Bot {
                spec.mark_bot(bot_id.unwrap_or(owner), &resolved.name);
            }
            spec.set_profile(profile);
            if !resume_existing {
                if let Some(cache) = resolved_cache.as_deref() {
                    let host = cache.display().to_string();
                    spec.share(&host, CACHE_MOUNT);
                }
                for mount in &effective {
                    spec.mount(mount);
                }
            }
            spec
        };
        machine.machine = spec.name.clone();
        machine.mounts = effective.clone();
        machine.worktree = effective
            .iter()
            .find(|mount| mount.name == WORKTREE_MOUNT_NAME)
            .and_then(|mount| mount.host.clone());
        machine.snapshot = snapshot_key_used;
        machine.snapshot_hit = snapshot_hit;
        self.machines
            .lock()
            .await
            .insert(owner.to_owned(), machine.clone());
        let outcome = match self.launch(&spec, &settings, resume_existing).await {
            Ok(()) => {
                if resume_existing {
                    Ok(())
                } else if restored_from_snapshot {
                    self.finish_restored(
                        &spec.name,
                        resolved,
                        &effective,
                        &captured_mounts,
                        resolved_cache.as_deref(),
                    )
                    .await
                } else {
                    self.apply_recipe(&spec.name, resolved, &effective, profile)
                        .await
                }
            }
            Err(err) => Err(err),
        };
        if outcome.is_err() {
            self.cleanup_failed(&spec.name, isolation).await;
        }
        let mut machines = self.machines.lock().await;
        match outcome {
            Ok(()) => {
                if let Some(machine) = machines.get_mut(owner) {
                    machine.state = State::Ready;
                    machine.reason = None;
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

    /// Find a named machine in smolvm's registry (`machine ls --json`), for
    /// rediscovering a persistent bot VM after an engine restart.
    async fn listed_machine(&self, name: &str) -> Option<serde_json::Value> {
        let output = self.run_smolvm(&["machine", "ls", "--json"]).await.ok()?;
        let listed: Vec<serde_json::Value> = serde_json::from_str(output.trim()).ok()?;
        listed
            .into_iter()
            .find(|machine| machine["name"].as_str() == Some(name))
    }

    fn snapshots(&self) -> SnapshotStore {
        SnapshotStore::new(&self.data_dir)
    }

    /// Prepare `recipe` on a dedicated **clean builder machine** and promote
    /// the resulting `.smolcheckpoint`. The builder has no task source and no
    /// named mounts: only the helper and (when enabled) the shared cache.
    ///
    /// A recipe failure is the start's failure (and nothing is promoted). A
    /// snapshot failure after the recipe succeeded is not fatal: the caller
    /// falls back to a direct fresh machine, and the temporary file is removed
    /// so a failed preparation never becomes active.
    async fn build_snapshot(
        &self,
        program: &str,
        settings: &DesktopSettings,
        recipe: &ResolvedRecipe,
        key: &str,
        recipe_digest: &str,
        image_digest: &str,
        cache: Option<&Path>,
    ) -> SnapshotBuild {
        let store = self.snapshots();
        if let Err(err) = tokio::fs::create_dir_all(store.dir()).await {
            return SnapshotBuild::Unavailable(format!(
                "can't create the snapshot store {}: {err}",
                store.dir().display()
            ));
        }
        let builder_name = format!("crosspond-builder-{}", &key[..key.len().min(16)]);
        // smolvm requires a checkpoint output to end in `.smolcheckpoint`; the
        // leading dot keeps a half-written one out of the same namespace as a
        // promoted snapshot.
        let temp = store.dir().join(format!(
            ".{key}.{}.tmp.smolcheckpoint",
            uuid::Uuid::new_v4().simple()
        ));
        self.builders.lock().await.insert(builder_name.clone());
        let outcome = async {
            let slot = match self.next_port(settings).await {
                Ok(slot) => slot,
                Err(err) => return SnapshotBuild::Unavailable(err.to_string()),
            };
            let mut spec = LaunchSpec::named(
                &builder_name,
                &format!("snapshot:{}", &key[..key.len().min(12)]),
                settings,
                &self.helper_dir,
                &self.engine_id,
                program,
            );
            spec.vnc_port = slot;
            spec.set_image(&recipe.image);
            // A live checkpoint cannot carry Vulkan GPU state, so the clean
            // builder (and every machine restored from it) uses the
            // software-GL floor; the virtio-gpu scanout the display reads is
            // still there.
            spec.without_gpu();
            if let Some(cache) = cache {
                let host = cache.display().to_string();
                spec.share(&host, CACHE_MOUNT);
            }
            if let Err(err) = self.launch(&spec, settings, false).await {
                self.discard_machine(&builder_name).await;
                return SnapshotBuild::Recipe(err);
            }
            if let Err(err) = self
                .apply_recipe(&builder_name, recipe, &[], Profile::Desktop)
                .await
            {
                self.discard_machine(&builder_name).await;
                return SnapshotBuild::Recipe(err);
            }
            let temp_arg = temp.display().to_string();
            let checkpoint = tokio::time::timeout(
                Duration::from_secs(600),
                self.run_smolvm(&[
                    "machine",
                    "checkpoint",
                    "--name",
                    &builder_name,
                    "--host-mounts",
                    "--output",
                    &temp_arg,
                ]),
            )
            .await;
            let checkpoint = match checkpoint {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Err("machine checkpoint did not finish within 600 s".to_owned()),
            };
            if let Err(err) = checkpoint {
                let _ = tokio::fs::remove_file(&temp).await;
                self.discard_machine(&builder_name).await;
                return SnapshotBuild::Unavailable(err);
            }
            let mut mounts = vec![SnapshotMount {
                name: LOGICAL_HELPER.to_owned(),
                guest: HELPER_MOUNT.to_owned(),
                mode: MountMode::Ro,
            }];
            if cache.is_some() {
                mounts.push(SnapshotMount {
                    name: LOGICAL_CACHE.to_owned(),
                    guest: CACHE_MOUNT.to_owned(),
                    mode: MountMode::Rw,
                });
            }
            let metadata = SnapshotMetadata {
                version: SNAPSHOT_VERSION,
                key: key.to_owned(),
                recipe: recipe.name.clone(),
                recipe_digest: recipe_digest.to_owned(),
                image: recipe.image.clone(),
                image_digest: image_digest.to_owned(),
                created_at: chrono::Utc::now(),
                size_bytes: 0,
                mounts,
            };
            let promoted = store.promote(&temp, metadata).await;
            self.discard_machine(&builder_name).await;
            match promoted {
                Ok(metadata) => SnapshotBuild::Ready(metadata),
                Err(err) => {
                    let _ = tokio::fs::remove_file(&temp).await;
                    SnapshotBuild::Unavailable(err)
                }
            }
        }
        .await;
        self.builders.lock().await.remove(&builder_name);
        outcome
    }

    /// Finish a machine restored from a clean snapshot: create the scratch
    /// directories and attach the task's named host mounts (and the cache when
    /// the snapshot did not capture one) live. Captured mounts were already
    /// relocated at create by logical name; named mounts never were in the
    /// clean builder, so they are mounted against this machine's fresh host
    /// paths rather than the builder's.
    async fn finish_restored(
        &self,
        machine: &str,
        recipe: &ResolvedRecipe,
        mounts: &[NamedMount],
        captured: &[SnapshotMount],
        cache: Option<&Path>,
    ) -> Result<()> {
        let mkdir = scratch_mkdir(mounts);
        self.run_on(machine, Some(&recipe.name), &mkdir, Duration::from_secs(30))
            .await
            .map_err(|err| {
                DesktopError::refused(format!(
                    "could not prepare the restored machine's scratch directories: {err}"
                ))
            })?;
        let captured_cache = captured.iter().any(|mount| mount.name == LOGICAL_CACHE);
        if let Some(cache) = cache
            && !captured_cache
        {
            let host = cache.display().to_string();
            self.run_smolvm(&[
                "machine",
                "mount",
                "add",
                "--name",
                machine,
                "--volume",
                &format!("{host}:{CACHE_MOUNT}:rw"),
            ])
            .await
            .map_err(|err| {
                DesktopError::refused(format!(
                    "could not attach the shared cache to the restored machine: {err}"
                ))
            })?;
        }
        for mount in mounts {
            if let Some(host) = mount.host.as_deref() {
                self.run_smolvm(&[
                    "machine",
                    "mount",
                    "add",
                    "--name",
                    machine,
                    "--volume",
                    &format!("{host}:{}:{}", mount.guest, mount.mode.as_str()),
                ])
                .await
                .map_err(|err| {
                    DesktopError::refused(format!(
                        "could not attach mount `{}` to the restored machine: {err}",
                        mount.name
                    ))
                })?;
            }
        }
        Ok(())
    }

    /// Create the machine's machine-local scratch directories (the legacy cargo
    /// target and a per-mount scratch under [`SCRATCH_ROOT`]), then run a
    /// recipe's install and verify commands inside the guest. A failed command
    /// fails the start, so a broken recipe never reaches the caller as ready.
    async fn apply_recipe(
        &self,
        machine: &str,
        recipe: &ResolvedRecipe,
        mounts: &[NamedMount],
        profile: Profile,
    ) -> Result<()> {
        let mkdir = scratch_mkdir(mounts);
        self.run_on_profile(
            machine,
            Some(&recipe.name),
            profile,
            &mkdir,
            Duration::from_secs(30),
        )
        .await
        .map_err(|err| {
            DesktopError::refused(format!(
                "could not prepare the machine's scratch directories: {err}"
            ))
        })?;
        for command in &recipe.install {
            self.run_on_profile(
                machine,
                Some(&recipe.name),
                profile,
                command,
                RECIPE_STEP_TIMEOUT,
            )
            .await
            .map_err(|err| {
                DesktopError::refused(format!(
                    "recipe `{}` install failed (`{command}`): {err}",
                    recipe.name
                ))
            })?;
        }
        for command in &recipe.verify {
            self.run_on_profile(
                machine,
                Some(&recipe.name),
                profile,
                command,
                RECIPE_STEP_TIMEOUT,
            )
            .await
            .map_err(|err| {
                DesktopError::refused(format!(
                    "recipe `{}` verification failed (`{command}`): {err}",
                    recipe.name
                ))
            })?;
        }
        Ok(())
    }

    /// Create one machine and start it, waiting for its display.
    ///
    /// Two steps because `smolvm machine create` is the form that carries
    /// labels (the reaper's way home) and `machine start` is the process whose
    /// environment says `SMOLVM_DISPLAY`/`SMOLVM_VNC` — the host then serves
    /// the framebuffer.
    async fn launch(
        &self,
        spec: &LaunchSpec,
        settings: &DesktopSettings,
        resume_existing: bool,
    ) -> Result<()> {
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
        if resume_existing {
            // A persistent VM's disk already exists; switch only its boot
            // workload (profile) and start it. Never delete/recreate it.
            let workload = spec.workload_args();
            let mut update_args = vec![
                "machine".to_owned(),
                "update".to_owned(),
                "--name".to_owned(),
                spec.name.clone(),
                "--".to_owned(),
            ];
            update_args.extend(workload);
            let update_refs: Vec<&str> = update_args.iter().map(String::as_str).collect();
            self.run_smolvm(&update_refs).await?;
        } else {
            // A machine of this name that a crash left registered would refuse
            // the create ("already exists"): an isolated machine is cleared
            // first. A persistent bot VM is never deleted here (a listed one
            // takes the resume path above).
            if !spec.persistent {
                self.delete_machine(&spec.name).await;
            }
            tracing::info!(machine = %spec.name, stage = "create", "desktop: creating the GUI machine");
            let mut create = zeron_harness::process::Command::new(&spec.program);
            create.args(&spec.args);
            create.kill_on_drop(true);
            clean(&mut create);
            create
                .stdin(zeron_harness::process::Stdio::null())
                .stdout(zeron_harness::process::Stdio::piped())
                .stderr(zeron_harness::process::Stdio::piped());
            let create_timeout = Duration::from_secs(self.create_timeout.load(Ordering::Relaxed));
            let created = match tokio::time::timeout(create_timeout, create.output()).await {
                Ok(Ok(output)) => output,
                Ok(Err(err)) => {
                    return Err(DesktopError::Smolvm(format!(
                        "couldn't run {}: {err}",
                        spec.program
                    )));
                }
                Err(_) => {
                    self.cleanup_failed(
                        &spec.name,
                        if spec.persistent {
                            Isolation::Bot
                        } else {
                            Isolation::Isolated
                        },
                    )
                    .await;
                    return Err(DesktopError::Smolvm(format!(
                        "machine create did not finish within {} s: the runtime is stuck before the machine exists. Check its logs (`smolvm machine logs` or this engine's log) and try `desktop start` again.",
                        create_timeout.as_secs()
                    )));
                }
            };
            if !created.status.success() {
                return Err(DesktopError::Smolvm(said(
                    &created.stderr,
                    &created.status,
                    "machine create",
                )));
            }
        }
        let stage_display = if spec.headless {
            "headless".to_owned()
        } else {
            format!("127.0.0.1:{}", spec.vnc_port)
        };
        tracing::info!(machine = %spec.name, stage = "start", display = %stage_display, "desktop: starting the GUI machine");
        let mut start = zeron_harness::process::Command::new(&spec.program);
        start.args(spec.start_args());
        start.kill_on_drop(true);
        clean(&mut start);
        if !spec.headless {
            start
                .env(crate::environment::DISPLAY_ENV, format!("{width}x{height}"))
                .env(
                    crate::environment::VNC_ENV,
                    format!("127.0.0.1:{}", spec.vnc_port),
                );
        }
        start
            .stdin(zeron_harness::process::Stdio::null())
            .stdout(zeron_harness::process::Stdio::piped())
            .stderr(zeron_harness::process::Stdio::piped());
        let start_timeout = Duration::from_secs(self.start_timeout.load(Ordering::Relaxed));
        let started = match tokio::time::timeout(start_timeout, start.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => {
                self.cleanup_failed(
                    &spec.name,
                    if spec.persistent {
                        Isolation::Bot
                    } else {
                        Isolation::Isolated
                    },
                )
                .await;
                return Err(DesktopError::Smolvm(format!(
                    "couldn't run {}: {err}",
                    spec.program
                )));
            }
            Err(_) => {
                let hint = self.workload_hint(&spec.name).await;
                self.cleanup_failed(
                    &spec.name,
                    if spec.persistent {
                        Isolation::Bot
                    } else {
                        Isolation::Isolated
                    },
                )
                .await;
                return Err(DesktopError::Smolvm(format!(
                    "machine start did not finish within {} s (the VM may still be booting).{}",
                    start_timeout.as_secs(),
                    hint
                )));
            }
        };
        if !started.status.success() {
            self.cleanup_failed(
                &spec.name,
                if spec.persistent {
                    Isolation::Bot
                } else {
                    Isolation::Isolated
                },
            )
            .await;
            return Err(DesktopError::Smolvm(said(
                &started.stderr,
                &started.status,
                "machine start",
            )));
        }
        if spec.headless {
            // Readiness is a live exec, not a frame: bounded by the start
            // timeout and reported with the workload log on failure.
            let probe_args = [
                "machine",
                "exec",
                "--name",
                spec.name.as_str(),
                "--",
                "/bin/true",
            ];
            let probe = self.run_smolvm(&probe_args);
            match tokio::time::timeout(start_timeout, probe).await {
                Ok(Ok(_)) => {
                    tracing::info!(machine = %spec.name, stage = "ready", "desktop: the headless VM answered exec");
                    return Ok(());
                }
                Ok(Err(err)) => {
                    self.cleanup_failed(
                        &spec.name,
                        if spec.persistent {
                            Isolation::Bot
                        } else {
                            Isolation::Isolated
                        },
                    )
                    .await;
                    return Err(DesktopError::Smolvm(format!(
                        "the headless machine started but its readiness exec failed: {err}"
                    )));
                }
                Err(_) => {
                    let hint = self.workload_hint(&spec.name).await;
                    self.cleanup_failed(
                        &spec.name,
                        if spec.persistent {
                            Isolation::Bot
                        } else {
                            Isolation::Isolated
                        },
                    )
                    .await;
                    return Err(DesktopError::Smolvm(format!(
                        "the headless machine started but did not answer an exec within {} s.{}",
                        start_timeout.as_secs(),
                        hint
                    )));
                }
            }
        }
        if !self.display_probe.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The port answering is not the same as a frame being present: a
        // compositor that never presented leaves a listening RFB server and a
        // black screen, so "started" means one frame was read. Each attempt is
        // bounded as a whole (not only by socket reads): a TCP connect or a
        // wedged display must not hold the deadline below.
        let wait = Duration::from_secs(self.display_wait.load(Ordering::Relaxed));
        let deadline = Instant::now() + wait;
        let port = spec.vnc_port;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let attempt = DISPLAY_PROBE.min(deadline.saturating_duration_since(now));
            let frame_seen = tokio::time::timeout(
                attempt,
                tokio::task::spawn_blocking(move || {
                    RfbClient::connect(("127.0.0.1", port))
                        .and_then(|mut client| client.screenshot())
                        .is_ok()
                }),
            )
            .await
            .ok()
            .and_then(|outcome| outcome.ok())
            .unwrap_or(false);
            if frame_seen {
                tracing::info!(machine = %spec.name, stage = "ready", "desktop: the GUI machine presented its first frame");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let hint = self.workload_hint(&spec.name).await;
        self.cleanup_failed(
            &spec.name,
            if spec.persistent {
                Isolation::Bot
            } else {
                Isolation::Isolated
            },
        )
        .await;
        Err(DesktopError::Smolvm(format!(
            "the machine started but no frame appeared on 127.0.0.1:{} within {} s.{}",
            port,
            wait.as_secs(),
            hint
        )))
    }

    /// What the guest's workload last said, for a start that did not reach the
    /// display. A workload that cannot even open the mounted start script dies
    /// immediately; its log is the difference between "slow" and "this file is
    /// missing". Bounded, because a wedged runtime must not turn one timeout
    /// into another.
    async fn workload_hint(&self, name: &str) -> String {
        let read = async {
            let logs = self
                .run_smolvm(&["machine", "logs", "--name", name])
                .await
                .unwrap_or_default();
            let status = self
                .run_smolvm(&["machine", "status", "--name", name])
                .await
                .unwrap_or_default();
            (logs, status)
        };
        let (logs, status) = match tokio::time::timeout(Duration::from_secs(10), read).await {
            Ok(found) => found,
            Err(_) => return " (the runtime did not answer `machine logs` either)".to_owned(),
        };
        let tail = logs
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        let state = status.lines().next().unwrap_or_default().trim();
        match (tail.trim().is_empty(), state.is_empty()) {
            (true, true) => " Its workload printed nothing (`smolvm machine logs`).".to_owned(),
            (true, false) => format!(" Its runtime reported: {state}"),
            (false, _) => format!(" Its workload said: {tail}"),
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

    /// Bring the shared cache back under `max_bytes`, but only while no machine
    /// is live: a build in progress must not have a file pulled from under it.
    /// The walk happens off the async runtime.
    async fn collect_cache(&self, dir: &Path, max_bytes: u64) {
        let _guard = self.cache_gc.lock().await;
        if self
            .machines
            .lock()
            .await
            .values()
            .any(|machine| machine.state.live())
        {
            return;
        }
        let dir = dir.to_owned();
        let _ = tokio::task::spawn_blocking(move || crate::cache::gc(&dir, max_bytes)).await;
    }

    /// What every command inside a machine is given: the display session, plus
    /// the cache variables when a cache is mounted. The start script's own
    /// environment is not inherited by a fresh `machine exec`, so this is the
    /// only place the variables reach an agent's shell.
    async fn guest_env(&self, owner: &str) -> Vec<(String, String)> {
        let (recipe_name, profile) = {
            let machines = self.machines.lock().await;
            machines
                .get(owner)
                .map(|machine| (machine.recipe.clone(), machine.profile))
                .unwrap_or((None, Profile::Desktop))
        };
        self.guest_env_for(recipe_name.as_deref(), profile).await
    }

    /// The environment a guest command is given for a named recipe and boot
    /// profile. A clean builder machine is not in `machines`, so its commands
    /// pass the recipe name directly.
    async fn guest_env_for(
        &self,
        recipe_name: Option<&str>,
        profile: Profile,
    ) -> Vec<(String, String)> {
        let settings = self.settings().await;
        let base = if profile == Profile::Headless {
            HEADLESS_ENV
        } else {
            crate::environment::GUEST_ENV
        };
        let mut env: Vec<(String, String)> = base
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        if settings.cache_max_bytes > 0 {
            env.extend(
                CACHE_ENV
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
            );
            if let Ok(recipe) = resolve_recipe(&settings, recipe_name)
                && let Ok(extra) = recipe.cache_env()
            {
                env.extend(extra);
            }
        }
        env
    }

    /// The machine `owner` has (`None` when it has none), without starting one.
    ///
    /// Only a **live** machine: a row that failed to start is not something a
    /// ticket, an `exec` or an input can be sent to. What a reader that must
    /// show the failure instead ([`Self::row`]) asks for is the row as it is.
    pub async fn get(&self, owner: &str) -> Option<Desktop> {
        let machines = self.machines.lock().await;
        machines.get(owner).filter(|m| m.state.live()).cloned()
    }

    /// The row `owner` has, whatever state it is in — including `error`, so a
    /// start that failed can say why where the pane looks (issue #474). An
    /// owner with no row at all is `None`.
    pub async fn row(&self, owner: &str) -> Option<Desktop> {
        let machines = self.machines.lock().await;
        machines
            .get(owner)
            .filter(|m| {
                !matches!(m.state, State::Deleted)
                    && (m.state != State::Stopped || m.isolation == Isolation::Bot)
            })
            .cloned()
    }

    /// Whether `owner` has any row (live, stopped persistent or error).
    pub async fn has_row(&self, owner: &str) -> bool {
        self.row(owner).await.is_some()
    }

    /// The profile of the live machine for `owner`, if any.
    pub async fn profile_of(&self, owner: &str) -> Option<Profile> {
        self.get(owner).await.map(|machine| machine.profile)
    }

    /// Refuse display operations on a headless VM by name, keeping the old
    /// "no GUI machine" wording when there is no machine at all.
    pub async fn require_display(&self, owner: &str) -> Result<()> {
        match self.get(owner).await {
            Some(machine) if machine.profile == Profile::Headless => {
                Err(DesktopError::refused(format!(
                    "the VM for {owner} is headless (no display, VNC or accessibility tree); use `exec`/`run`, or stop it and start it with profile `desktop` to use the screen"
                )))
            }
            Some(_) => Ok(()),
            None => Err(DesktopError::refused(format!(
                "there is no GUI machine for {owner}: start one first"
            ))),
        }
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
        let machine = self.machines.lock().await.get(owner).cloned();
        self.tickets
            .lock()
            .await
            .retain(|_, ticket| ticket.owner != owner);
        self.takeovers.lock().await.remove(owner);
        let Some(mut machine) = machine else {
            return Ok(());
        };
        if machine.isolation == Isolation::Bot {
            if machine.state == State::Stopped {
                return Ok(());
            }
            let _ = self
                .run_smolvm(&["machine", "stop", "--name", &machine.machine])
                .await;
            machine.state = State::Stopped;
            machine.reason = Some(why.to_owned());
            machine.last_used = None;
            // Keep the disk and the row (state `stopped`): the next ensure
            // starts the same machine again.
            if let Some(row) = self.machines.lock().await.get_mut(owner) {
                *row = machine;
            }
        } else {
            let _removed = self.machines.lock().await.remove(owner);
            machine.state = State::Stopping;
            machine.reason = Some(why.to_owned());
            let _ = self
                .run_smolvm(&["machine", "stop", "--name", &machine.machine])
                .await;
            let _ = self
                .run_smolvm(&["machine", "delete", "--force", "--name", &machine.machine])
                .await;
            machine.state = State::Deleted;
        }
        // Once the last machine is gone the cache is safe to trim.
        let settings = self.settings().await;
        if let Some(cache) = crate::cache::resolve(&settings, &self.data_dir)
            .ok()
            .flatten()
        {
            self.collect_cache(&cache, settings.cache_max_bytes).await;
        }
        Ok(())
    }

    /// Delete a persistent bot VM's disk (or stop/delete an isolated one)
    /// explicitly. Used by the `reset` action; never implied by `stop`.
    pub async fn reset(&self, owner: &str) -> Result<()> {
        let machine = self.machines.lock().await.get(owner).cloned();
        self.tickets
            .lock()
            .await
            .retain(|_, ticket| ticket.owner != owner);
        self.takeovers.lock().await.remove(owner);
        self.machines.lock().await.remove(owner);
        if let Some(machine) = machine {
            let _ = self
                .run_smolvm(&["machine", "stop", "--name", &machine.machine])
                .await;
            let _ = self
                .run_smolvm(&["machine", "delete", "--force", "--name", &machine.machine])
                .await;
        }
        let settings = self.settings().await;
        if let Some(cache) = crate::cache::resolve(&settings, &self.data_dir)
            .ok()
            .flatten()
        {
            self.collect_cache(&cache, settings.cache_max_bytes).await;
        }
        Ok(())
    }

    /// Stop every machine (engine shutdown), including a clean builder that
    /// was being prepared when the engine is going away.
    pub async fn stop_all(&self, why: &str) {
        let owners: Vec<String> = self.machines.lock().await.keys().cloned().collect();
        for owner in owners {
            let _ = self.stop(&owner, why).await;
        }
        let builders: Vec<String> = self.builders.lock().await.iter().cloned().collect();
        for builder in builders {
            let _ = tokio::time::timeout(
                Duration::from_secs(30),
                self.run_smolvm(&["machine", "stop", "--name", &builder]),
            )
            .await;
            self.delete_machine(&builder).await;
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
                        return None;
                    }
                    // A persistent bot VM is not tied to a task: closing a
                    // task never stops or deletes it; idle below still stops
                    // it (keeping its disk).
                    if machine.isolation != Isolation::Bot
                        && !owner_open(&machine.owner, machine.is_task)
                        && !settings.keep_after_task
                    {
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
        let mut held: Vec<String> = self
            .machines
            .lock()
            .await
            .values()
            .map(|m| m.machine.clone())
            .collect();
        held.extend(self.builders.lock().await.iter().cloned());
        Ok(listed
            .iter()
            .filter_map(|machine| {
                let name = machine["name"].as_str()?;
                let label = machine["labels"]["crosspond.desktop"]
                    .as_str()
                    .unwrap_or_default();
                let persistent = machine["labels"]["crosspond.persistent"].as_str() == Some("1")
                    || machine["labels"]["crosspond.vm"].as_str() == Some("bot");
                let ours = name.starts_with("crosspond-")
                    || label == "1"
                    || machine["labels"]["crosspond.engine"].as_str().is_some();
                (ours && !persistent && !held.iter().any(|held| held == name))
                    .then(|| name.to_owned())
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
        let mut held: Vec<String> = self
            .machines
            .lock()
            .await
            .values()
            .map(|m| m.machine.clone())
            .collect();
        held.extend(self.builders.lock().await.iter().cloned());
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
            let persistent = labels["crosspond.persistent"].as_str() == Some("1")
                || labels["crosspond.vm"].as_str() == Some("bot");
            let _ = self.run_smolvm(&["machine", "stop", "--name", name]).await;
            if !persistent {
                let _ = self
                    .run_smolvm(&["machine", "delete", "--force", "--name", name])
                    .await;
            }
            reaped += 1;
        }
        Ok(reaped)
    }

    /// Hand out a display ticket: a viewer or the screenshot uses this, and the
    /// ticket is what stands in for the missing RFB authentication.
    ///
    /// A ticket is **spent once**: [`Self::redeem`] takes it out of the table,
    /// so the string that opened one viewer cannot open a second. The live
    /// viewer therefore asks for one per connection (and again when a ticket
    /// expires), which is what its 2-minute lifetime is for.
    pub async fn ticket(&self, owner: &str) -> Result<(String, u16)> {
        self.require_display(owner).await?;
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

    /// Who a ticket was minted for, without spending it: what the engine
    /// reads to know whose display a viewer is asking for (the ticket is the
    /// authority; the caller never names the owner). `None` once it is spent
    /// or expired, which is why it is read *before* [`Self::live`] redeems it.
    pub async fn owner_of_ticket(&self, ticket: &str) -> Option<String> {
        let now = self.clock.now();
        let tickets = self.tickets.lock().await;
        let ticket = tickets.get(ticket)?;
        ticket.live(now).then(|| ticket.owner.clone())
    }

    /// Whether a ticket is good, and for which machine's port. Every viewer
    /// connection and every screenshot passes through this, and **spends the
    /// ticket**: the same string is refused the second time.
    ///
    /// An expired ticket is refused the same way a spent one is (`None`), which
    /// is what the viewer says as "ask for the screen again".
    pub async fn redeem(&self, ticket: &str) -> Option<u16> {
        let now = self.clock.now();
        let ticket = self.tickets.lock().await.remove(ticket)?;
        if !ticket.live(now) {
            return None;
        }
        self.machines
            .lock()
            .await
            .get(&ticket.owner)
            .filter(|m| m.state == State::Ready)
            .map(|m| m.vnc_port)
    }

    /// The port a ticket names, **without** spending it: for the one call the
    /// viewer makes with a ticket it already holds (an input event on the
    /// connection the ticket opened). A ticket that was spent or expired is
    /// still refused, because it is no longer in the table.
    pub async fn look(&self, ticket: &str) -> Option<u16> {
        let now = self.clock.now();
        let tickets = self.tickets.lock().await;
        let ticket = tickets.get(ticket)?;
        if !ticket.live(now) {
            return None;
        }
        self.machines
            .lock()
            .await
            .get(&ticket.owner)
            .filter(|m| m.state == State::Ready)
            .map(|m| m.vnc_port)
    }

    /// Who holds the machine right now: `false` until the person takes it
    /// over from the live viewer.
    pub async fn taken_over(&self, owner: &str) -> bool {
        self.takeovers.lock().await.contains(owner)
    }

    /// The person takes the machine's pointer and keyboard (`on`) or gives
    /// them back. Answers whether that changed anything.
    ///
    /// This is not a lock: the agent is not blocked, its input calls are
    /// refused by name while the takeover holds, so a person dragging a slider
    /// is not fought by an agent's click at the same moment.
    pub async fn take_over(&self, owner: &str, on: bool) -> bool {
        let mut taken = self.takeovers.lock().await;
        if on {
            taken.insert(owner.to_owned())
        } else {
            taken.remove(owner)
        }
    }

    /// The agent's input, refused while the person has the machine.
    async fn refuse_if_taken_over(&self, owner: &str) -> Result<()> {
        if self.taken_over(owner).await {
            return Err(DesktopError::refused(
                "the person is operating this GUI machine from the app's viewer right now, so its input belongs to them; wait for them to let go (or ask them to) and try again",
            ));
        }
        Ok(())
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
        let shot = self
            .screenshot_with_ticket(owner, &ticket, crop, max_side)
            .await
            .map(|(_, frame)| frame);
        // (The ticket was minted for this one shot: whatever came of it, it is
        // not left lying around unspent.)
        let _ = self.redeem(&ticket).await;
        shot
    }

    /// Follow a display ticket as a **live** session: the gate is passed once
    /// (which spends the ticket, as every connection does), then the frames
    /// come on that one connection until `stop` says otherwise.
    ///
    /// Each item is what changed: `(x, y, w, h, rgba)` — one rectangle,
    /// because RFB delivers rectangles and a viewer blits them into the
    /// picture it already has. A whole frame is asked for first, so a viewer
    /// that joins late is not left with holes; after that the requests are
    /// incremental and a quiet guest sends nothing (an empty update is not
    /// forwarded: there is nothing to draw).
    ///
    /// This is the same gate as the screenshot's — the loopback RFB port has
    /// no authentication, so the engine is the only way in — and the
    /// connection closes when the returned receiver is dropped, so a viewer
    /// that goes away costs nothing.
    pub async fn live(&self, owner: &str, ticket: &str) -> Result<LiveSession> {
        let port = self.redeem(ticket).await.ok_or_else(|| {
            DesktopError::refused("that display ticket has expired: ask for the screen again")
        })?;
        self.get(owner)
            .await
            .filter(|machine| machine.vnc_port == port)
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        self.touch(owner).await;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        // The viewer's end of this session: dropped by whoever holds it (the
        // engine's stream, when its consumer goes), which is what stops the
        // blocking thread — and with it the RFB connection — even for a guest
        // that never draws again.
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let watching = alive.clone();
        tokio::task::spawn_blocking(move || {
            live_loop(port, watching, tx);
        });
        Ok(LiveSession { frames: rx, alive })
    }

    /// One screenshot for a ticket a caller was given: the display's own gate,
    /// exactly as the live viewer passes through it.
    ///
    /// The ticket is **looked at**, not spent: a screenshot is taken on a
    /// connection this call opens and closes, and the caller's ticket is the
    /// viewer's own (spending it here would close a viewer already open).
    pub async fn screenshot_with_ticket(
        &self,
        owner: &str,
        ticket: &str,
        crop: Option<(u16, u16, u16, u16)>,
        max_side: Option<u32>,
    ) -> Result<(u16, Framebuffer)> {
        let port = self.look(ticket).await.ok_or_else(|| {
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

    /// Share an explicit named mount with a machine (issue #572): a host folder
    /// with its `ro`/`rw` mode, or a machine-local scratch directory when
    /// `host` is absent.
    ///
    /// Named before the machine exists (a caller names it before the start),
    /// it is kept until the start mounts it. Named for a machine already
    /// running, it is added live (`smolvm machine mount add` for a host share,
    /// `mkdir` for scratch), so the answer is true of the machine the caller
    /// is looking at rather than only of its next start. Nothing else of the
    /// host — no home, no keys, no credentials — is ever mounted.
    pub async fn share_mount(&self, owner: &str, mount: &NamedMount) -> Result<()> {
        validate_mounts(std::slice::from_ref(mount)).map_err(DesktopError::refused)?;
        let mut resolved = mount.clone();
        if let Some(host) = mount.host.as_deref() {
            let canonical = std::fs::canonicalize(host).map_err(|err| {
                DesktopError::refused(format!(
                    "`{host}` is not a folder this engine can see: {err}"
                ))
            })?;
            if !canonical.is_dir() {
                return Err(DesktopError::refused(format!(
                    "`{host}` is not a folder this engine can see"
                )));
            }
            resolved.host = Some(canonical.display().to_string());
        }
        // Validate the new mount against the owner's complete mount set so a
        // different name cannot reuse an already taken guest path.
        let settings_mounts = self.settings().await.mounts;
        let pending = self
            .pending_mounts
            .lock()
            .await
            .get(owner)
            .cloned()
            .unwrap_or_default();
        let mut configured = settings_mounts;
        for mount in pending {
            replace_mount(&mut configured, mount);
        }
        let running = {
            let mut machines = self.machines.lock().await;
            match machines.get_mut(owner) {
                Some(machine) if machine.state == State::Ready => {
                    if let Some(existing) = machine.mounts.iter().find(|m| m.name == resolved.name)
                    {
                        if existing == &resolved {
                            return Ok(());
                        }
                        return Err(DesktopError::refused(format!(
                            "mount `{}` is already on the GUI machine for {owner}",
                            resolved.name
                        )));
                    }
                    let mut candidate = machine.mounts.clone();
                    candidate.push(resolved.clone());
                    validate_mounts(&candidate).map_err(DesktopError::refused)?;
                    Some(machine.machine.clone())
                }
                Some(machine) => {
                    let mut candidate = configured.clone();
                    for mount in &machine.mounts {
                        replace_mount(&mut candidate, mount.clone());
                    }
                    replace_mount(&mut candidate, resolved.clone());
                    validate_mounts(&candidate).map_err(DesktopError::refused)?;
                    replace_mount(&mut machine.mounts, resolved.clone());
                    sync_worktree(machine);
                    None
                }
                None => {
                    let mut candidate = configured;
                    replace_mount(&mut candidate, resolved.clone());
                    validate_mounts(&candidate).map_err(DesktopError::refused)?;
                    None
                }
            }
        };
        self.register_pending_mount(owner, resolved.clone()).await;
        let Some(machine) = running else {
            return Ok(());
        };
        // A live mount lasts until the machine stops; `start` mounts it again
        // from the recorded mounts, so a restart does not lose it.
        if let Some(host) = resolved.host.as_deref() {
            self.run_smolvm(&[
                "machine",
                "mount",
                "add",
                "--name",
                &machine,
                "--volume",
                &format!("{host}:{}:{}", resolved.guest, resolved.mode.as_str()),
            ])
            .await?;
        } else {
            let cmd = format!(
                "mkdir -p '{}' '{}'",
                resolved.guest.replace('\'', "'\\''"),
                resolved.scratch_dir().replace('\'', "'\\''")
            );
            self.run(owner, &cmd, Duration::from_secs(30))
                .await
                .map_err(|err| {
                    DesktopError::refused(format!(
                        "could not create scratch mount `{}` at {}: {err}",
                        resolved.name, resolved.guest
                    ))
                })?;
        }
        if let Some(machine) = self.machines.lock().await.get_mut(owner) {
            replace_mount(&mut machine.mounts, resolved);
            sync_worktree(machine);
        }
        Ok(())
    }

    async fn register_pending_mount(&self, owner: &str, mount: NamedMount) {
        let mut pending = self.pending_mounts.lock().await;
        let mounts = pending.entry(owner.to_owned()).or_default();
        replace_mount(mounts, mount);
    }

    /// The compatibility worktree share: a mount named `worktree` at
    /// `/workspace`, read-write.
    pub async fn share_worktree(&self, owner: &str, path: &str) -> Result<()> {
        self.share_mount(
            owner,
            &NamedMount::rw(WORKTREE_MOUNT_NAME, path, WORKSPACE_MOUNT),
        )
        .await
    }

    /// A keystroke, typed text or a click, through the host's RFB session.
    ///
    /// This is the third step of the operating order: after the a11y tree and
    /// commands, for what neither reaches (a canvas, a custom-drawn UI). It
    /// holds the display port no longer than the events themselves.
    pub async fn input(&self, owner: &str, request: &serde_json::Value) -> Result<()> {
        self.refuse_if_taken_over(owner).await?;
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        if machine.profile == Profile::Headless {
            return Err(DesktopError::refused(format!(
                "the VM for {owner} is headless (no display); use `exec`/`run`"
            )));
        }
        let port = machine.vnc_port;
        let action = request["action"].as_str().unwrap_or_default().to_owned();
        let spec = request.clone();
        self.touch(owner).await;
        self.act(port, action, spec).await
    }

    /// The person's own input, from the app's live viewer: the same display,
    /// the same events, but **not** refused by a takeover — this is the
    /// takeover. It takes a display ticket like everything else does, and the
    /// ticket is a viewer's (minted when its connection opened), so an input
    /// event cannot outlive the connection that owns it.
    ///
    /// `pointer` carries `{x, y, buttons?, wheel?}` and `key` carries
    /// `{keysym, down}` or a chord in `key`; both are the display's own
    /// devices, which is the point: a person is not typing into a tree.
    pub async fn person_input(&self, owner: &str, request: &serde_json::Value) -> Result<()> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        if machine.profile == Profile::Headless {
            return Err(DesktopError::refused(format!(
                "the VM for {owner} is headless (no display)"
            )));
        }
        let port = machine.vnc_port;
        let action = request["action"].as_str().unwrap_or_default().to_owned();
        let spec = request.clone();
        self.touch(owner).await;
        self.act(port, action, spec).await
    }

    /// Send one input request down the machine's RFB connection.
    async fn act(&self, port: u16, action: String, spec: serde_json::Value) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            let number = |key: &str| spec[key].as_u64().unwrap_or(0);
            let coordinates = || {
                (
                    number("x").min(u64::from(u16::MAX)) as u16,
                    number("y").min(u64::from(u16::MAX)) as u16,
                )
            };
            let mut client = RfbClient::connect(("127.0.0.1", port))
                .map_err(|err| DesktopError::Io(format!("the display refused input: {err}")))?;
            let outcome = match action.as_str() {
                "key" => crate::input::press(&mut client, spec["key"].as_str().unwrap_or_default()),
                "key_event" => {
                    let keysym = spec["keysym"].as_u64().unwrap_or(0) as u32;
                    if keysym == 0 {
                        return Err(DesktopError::refused(
                            "`key_event` needs a `keysym` (an X11 keysym)",
                        ));
                    }
                    let down = spec["down"].as_bool().unwrap_or(false);
                    crate::input::key_event(&mut client, keysym, down)
                }
                "type" => {
                    crate::input::type_text(&mut client, spec["text"].as_str().unwrap_or_default())
                }
                "click" => {
                    let (x, y) = coordinates();
                    crate::input::click(&mut client, x, y)
                }
                "pointer" => {
                    let (x, y) = coordinates();
                    crate::input::pointer(
                        &mut client,
                        crate::input::Pointer {
                            x,
                            y,
                            buttons: spec["buttons"].as_u64().unwrap_or(0) as u8,
                            wheel: spec["wheel"].as_i64().unwrap_or(0) as i32,
                        },
                    )
                }
                "wheel" => {
                    // A wheel step where the pointer already is: a caller that
                    // knows the position sends `pointer` instead. Both names
                    // are taken (`wheel` is what the viewer sends, `dy` what a
                    // hand-written call may say), so neither spelling is
                    // silently a no-op.
                    let steps = spec["wheel"]
                        .as_i64()
                        .or_else(|| spec["dy"].as_i64())
                        .unwrap_or(0);
                    let (x, y) = coordinates();
                    crate::input::pointer(
                        &mut client,
                        crate::input::Pointer {
                            x,
                            y,
                            buttons: spec["buttons"].as_u64().unwrap_or(0) as u8,
                            wheel: steps as i32,
                        },
                    )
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
        if machine.profile == Profile::Headless {
            return Err(DesktopError::refused(format!(
                "the VM for {owner} is headless (no accessibility tree); use `exec`/`run`, or restart it with profile `desktop`"
            )));
        }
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
        let env = self.guest_env(owner).await;
        args.extend(env.iter().map(|(key, value)| format!("{key}={value}")));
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
        let output = self.exec(owner, command, timeout).await?;
        if output.exit_code != 0 {
            return Err(DesktopError::Smolvm(if output.stderr.trim().is_empty() {
                format!("command exited {}", output.exit_code)
            } else {
                output.stderr.trim().to_owned()
            }));
        }
        Ok(output.stdout)
    }

    /// Structured exec (issue #1098): stdout, stderr and exit code; a non-zero
    /// exit is a result, not an error. Works for both desktop and headless
    /// machines.
    pub async fn exec(&self, owner: &str, command: &str, timeout: Duration) -> Result<ExecOutput> {
        let machine = self
            .get(owner)
            .await
            .ok_or_else(|| DesktopError::refused(format!("there is no GUI machine for {owner}")))?;
        let recipe_name = machine.recipe.clone();
        let output = self
            .exec_on(
                &machine.machine,
                recipe_name.as_deref(),
                machine.profile,
                command,
                timeout,
            )
            .await?;
        self.touch(owner).await;
        Ok(output)
    }

    /// Run a shell command in a named machine (a live owner machine or a
    /// dedicated clean builder, which has no owner row).
    async fn run_on(
        &self,
        machine: &str,
        recipe_name: Option<&str>,
        command: &str,
        timeout: Duration,
    ) -> Result<String> {
        self.run_on_profile(machine, recipe_name, Profile::Desktop, command, timeout)
            .await
    }

    async fn run_on_profile(
        &self,
        machine: &str,
        recipe_name: Option<&str>,
        profile: Profile,
        command: &str,
        timeout: Duration,
    ) -> Result<String> {
        let output = self
            .exec_on(machine, recipe_name, profile, command, timeout)
            .await?;
        if output.exit_code != 0 {
            return Err(DesktopError::Smolvm(if output.stderr.trim().is_empty() {
                format!("command exited {}", output.exit_code)
            } else {
                output.stderr.trim().to_owned()
            }));
        }
        Ok(output.stdout)
    }

    async fn exec_on(
        &self,
        machine: &str,
        recipe_name: Option<&str>,
        profile: Profile,
        command: &str,
        timeout: Duration,
    ) -> Result<ExecOutput> {
        if command.trim().is_empty() {
            return Err(DesktopError::refused("the command is empty"));
        }
        let mut args = vec![
            "machine".to_owned(),
            "exec".to_owned(),
            "--name".to_owned(),
            machine.to_owned(),
            // A command that outlives its own call is the caller's business;
            // this one is bounded so a wedge does not hold the tool.
            "--timeout".to_owned(),
            format!("{}s", timeout.as_secs().max(1)),
            "--".to_owned(),
            "env".to_owned(),
        ];
        let env = self.guest_env_for(recipe_name, profile).await;
        args.extend(env.iter().map(|(key, value)| format!("{key}={value}")));
        args.push("/bin/sh".to_owned());
        args.push("-c".to_owned());
        args.push(command.to_owned());
        let program = self.program().await?;
        let mut cmd = zeron_harness::process::Command::new(&program);
        cmd.args(&args);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("ZERON_") {
                cmd.env_remove(key);
            }
        }
        cmd.kill_on_drop(true)
            .stdin(zeron_harness::process::Stdio::null())
            .stdout(zeron_harness::process::Stdio::piped())
            .stderr(zeron_harness::process::Stdio::piped());
        let output = tokio::time::timeout(timeout + Duration::from_secs(10), cmd.output())
            .await
            .map_err(|_| {
                DesktopError::Smolvm(format!(
                    "command in {machine} did not finish within {} s",
                    timeout.as_secs()
                ))
            })?
            .map_err(|err| DesktopError::Smolvm(format!("couldn't run {program}: {err}")))?;
        let exit_code = output.status.code().unwrap_or(128);
        // Existing tests' fake smolvm returns JSON for some execs and plain
        // text for others; keep stdout verbatim.
        Ok(ExecOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code,
        })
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

    /// The program a machine runs, resolving (and on a clean install fetching)
    /// the pinned runtime when nothing else says otherwise.
    ///
    /// This is the whole of issue #474's decision, in one place: an explicit
    /// setting wins and is used as given; else the pinned runtime already under
    /// `{data dir}/runtime`; else a `smolvm` a person put on `PATH` themselves
    /// (what `scripts/desktop/install-smolvm.sh` used to leave them to do); else
    /// the bootstrap, which downloads, verifies and installs the pinned release
    /// and says why when it cannot.
    pub async fn program(&self) -> Result<String> {
        if let Some(status) = self.runtime_status().await
            && let Some(path) = status.path.as_deref()
        {
            return Ok(path.to_owned());
        }
        let status = self.bootstrap_runtime().await;
        match status.path.as_deref() {
            Some(path) if status.usable() => Ok(path.to_owned()),
            _ => Err(DesktopError::refused(status.reason.clone().unwrap_or_else(
                || "no GUI machine runtime is available".to_owned(),
            ))),
        }
    }

    /// Where the runtime stands right now, without touching the network: an
    /// explicit setting, an installed pinned runtime, or a `smolvm` on `PATH`.
    /// `None` only when nothing at all could be found — the one answer that
    /// means "fetch it", which only a start does.
    pub async fn runtime_status(&self) -> Option<RuntimeStatus> {
        {
            let known = self.runtime.lock().await.clone();
            if let Some(status) = known {
                return Some(status);
            }
        }
        let found = self.probe_runtime().await;
        *self.runtime.lock().await = found.clone();
        found
    }

    /// [`Self::runtime_status`], but a device with no runtime fetches the
    /// pinned one (once; concurrent callers share it). A failure is a status,
    /// not an error: the pane shows it, and the next call tries again.
    pub async fn bootstrap_runtime(&self) -> RuntimeStatus {
        let _one_at_a_time = self.bootstrapping.lock().await;
        if let Some(status) = self.probe_runtime().await {
            *self.runtime.lock().await = Some(status.clone());
            return status;
        }
        let (os, arch) = crate::runtime::this_host();
        let Some(_) = crate::runtime::this_asset() else {
            let status = RuntimeStatus::new("unsupported")
                .with_reason(crate::runtime::unsupported(os, arch));
            *self.runtime.lock().await = Some(status.clone());
            return status;
        };
        // A previous attempt's failure is not remembered: a machine that is
        // asked for again is a person or an agent trying again, with the
        // network back up or the proxy fixed.
        *self.runtime.lock().await = Some(RuntimeStatus::new("downloading"));
        let data_dir = self.data_dir.clone();
        let progress = {
            let supervisor = self.runtime.clone();
            move |received: u64, total: Option<u64>| {
                // Non-blocking: a progress tick must never hold a start up, so
                // it is written only when the lock is free.
                if let Ok(mut slot) = supervisor.try_lock() {
                    let mut status = RuntimeStatus::new("downloading");
                    status.received = received;
                    status.total = total;
                    *slot = Some(status);
                }
            }
        };
        let outcome = crate::runtime::install(&data_dir, progress).await;
        let status = match outcome {
            Ok(program) => RuntimeStatus::at("ready", &program),
            Err(err) => {
                tracing::info!(error = %err, "desktop: the GUI machine runtime could not be fetched");
                RuntimeStatus::failed(err)
            }
        };
        *self.runtime.lock().await = Some(status.clone());
        status
    }

    /// What is already on this disk, in the order it wins: the explicit
    /// setting, the pinned runtime, then `PATH`.
    async fn probe_runtime(&self) -> Option<RuntimeStatus> {
        let settings = self.settings().await;
        let explicit = settings.smolvm.trim();
        if !explicit.is_empty() {
            // A configured program is the person's answer, whether or not it
            // is there yet: a start says what failed, in their own path's
            // words, rather than quietly fetching another runtime.
            return Some(RuntimeStatus::at("override", Path::new(explicit)));
        }
        if let Some(program) = crate::runtime::installed(&self.data_dir) {
            return Some(RuntimeStatus::at("ready", &program));
        }
        if let Some(program) = on_path("smolvm") {
            return Some(RuntimeStatus::at("ready", &program));
        }
        // Nothing anywhere: the explicit answer is "fetch it", which only a
        // start does (a status call must not download 46 MB behind a pane's
        // back).
        None
    }

    /// Clean up after a failed start: an isolated machine is discarded as
    /// today; a persistent bot VM is only stopped, never deleted (its disk is
    /// the bot's data and VPN configuration).
    async fn cleanup_failed(&self, name: &str, isolation: Isolation) {
        if isolation == Isolation::Bot {
            let _ = tokio::time::timeout(
                Duration::from_secs(30),
                self.run_smolvm(&["machine", "stop", "--name", name]),
            )
            .await;
        } else {
            self.discard_machine(name).await;
        }
    }

    /// Stop and delete one machine without letting a wedged runtime hold the
    /// caller: a failed start still has to answer. Both commands are bounded,
    /// and a cancelled one takes its child with it (`kill_on_drop`).
    async fn discard_machine(&self, name: &str) {
        let _ = tokio::time::timeout(
            Duration::from_secs(30),
            self.run_smolvm(&["machine", "stop", "--name", name]),
        )
        .await;
        self.delete_machine(name).await;
    }

    /// Forget a machine a crash left registered, without stopping anything:
    /// the launch's first step, before the same name is created again.
    async fn delete_machine(&self, name: &str) {
        let _ = tokio::time::timeout(
            Duration::from_secs(30),
            self.run_smolvm(&["machine", "delete", "--force", "--name", name]),
        )
        .await;
    }

    async fn run_smolvm(&self, args: &[&str]) -> Result<String> {
        let program = self.program().await?;
        let mut command = zeron_harness::process::Command::new(&program);
        command
            .args(args)
            .kill_on_drop(true)
            .stdin(zeron_harness::process::Stdio::null());
        let output = command.output().await.map_err(|err| {
            DesktopError::Smolvm(format!(
                "couldn't run {program} (the GUI machine runtime; see `DesktopRuntime` and \
                     docs/design/desktop-machines.md): {err}"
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

    /// Wait for a frame after a start (the production default, restored by a
    /// test that needs to exercise the wait itself).
    #[doc(hidden)]
    pub fn with_display_probe(&self) {
        self.display_probe.store(true, Ordering::Relaxed);
    }

    /// Move the clock forward, so an idle machine can be tested in a moment
    /// rather than half an hour.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.clock.offset.fetch_add(by.as_secs(), Ordering::Relaxed);
    }

    /// Shorten the launch stages so a wedged runtime is a test's second, not
    /// the bridge's 660 s. Production never calls this.
    #[doc(hidden)]
    pub fn set_launch_timeouts(&self, create: Duration, start: Duration, display: Duration) {
        self.create_timeout
            .store(create.as_secs().max(1), Ordering::Relaxed);
        self.start_timeout
            .store(start.as_secs().max(1), Ordering::Relaxed);
        self.display_wait
            .store(display.as_secs().max(1), Ordering::Relaxed);
    }
}

fn replace_mount(mounts: &mut Vec<NamedMount>, mount: NamedMount) {
    if let Some(at) = mounts.iter().position(|m| m.name == mount.name) {
        mounts[at] = mount;
    } else {
        mounts.push(mount);
    }
}

fn sync_worktree(machine: &mut Desktop) {
    machine.worktree = machine
        .mounts
        .iter()
        .find(|mount| mount.name == WORKTREE_MOUNT_NAME)
        .and_then(|mount| mount.host.clone());
}

/// What one live update carries: a rectangle of RGBA pixels the viewer blits
/// into its picture at `(x, y)`.
#[derive(Debug, Clone)]
pub struct LiveFrame {
    pub width: u16,
    pub height: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// `w * h * 4` bytes, row-major.
    pub rgba: Vec<u8>,
}

/// One live display session: the frames as they arrive, and the flag that
/// says the viewer is still there.
///
/// Dropping this ends the session — the blocking reader sees it between
/// reads and closes the connection — so a tab that is closed (or hidden)
/// costs nothing even when the guest never draws again.
pub struct LiveSession {
    frames: tokio::sync::mpsc::Receiver<LiveFrame>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl LiveSession {
    /// The next rectangle that changed, or `None` when the session ended.
    pub async fn recv(&mut self) -> Option<LiveFrame> {
        self.frames.recv().await
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How long a live read blocks before looking at whether the viewer is still
/// there. Short enough that a closed tab releases its connection promptly,
/// long enough that a quiet desktop costs one wake a second.
const LIVE_TICK: Duration = Duration::from_millis(250);

/// Read frames off one RFB connection until `alive` goes false or the display
/// goes.
///
/// Blocking (the socket has a short read timeout, so the flag is looked at
/// between reads): run on a blocking thread, and the sender it fills is
/// bounded, so a viewer that stops reading makes the loop wait rather than
/// pile frames up in memory.
fn live_loop(
    port: u16,
    alive: Arc<std::sync::atomic::AtomicBool>,
    tx: tokio::sync::mpsc::Sender<LiveFrame>,
) {
    use std::sync::atomic::Ordering as AtomicOrdering;
    let Ok(mut client) = RfbClient::connect(("127.0.0.1", port)) else {
        return;
    };
    // One tick of silence is How the viewer's flag is looked at between
    // messages; a message already under way waits through a slow frame
    // (`read_exact_mid`), and stops early if the viewer goes.
    let _ = client.set_read_timeout(LIVE_TICK);
    client.set_alive(alive.clone());
    let size = (client.width, client.height);
    let mut frame = Framebuffer::blank(size.0, size.1);
    if client.request(false).is_err() {
        return;
    }
    while alive.load(AtomicOrdering::Relaxed) {
        frame.mark_clean();
        match client.read_update(&mut frame) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                // Either nothing has arrived this tick (ask again on the next
                // one, when the viewer's flag has been looked at) or the
                // viewer went away mid-frame (`read_exact_mid`'s signal).
                if !alive.load(AtomicOrdering::Relaxed) {
                    return;
                }
                continue;
            }
            Err(_) => return,
        }
        let Some((x, y, w, h)) = frame.changed() else {
            // An update that changed nothing (a shared session whose damage
            // another client already saw): nothing to draw, ask again.
            if client.request(true).is_err() {
                return;
            }
            continue;
        };
        let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for row in 0..u32::from(h) {
            let start = ((u32::from(y) + row) * u32::from(size.0) + u32::from(x)) as usize * 4;
            rgba.extend_from_slice(&frame.rgba[start..start + usize::from(w) * 4]);
        }
        let live = LiveFrame {
            width: size.0,
            height: size.1,
            x,
            y,
            w,
            h,
            rgba,
        };
        if tx.blocking_send(live).is_err() {
            // The viewer went away.
            return;
        }
        if client.request(true).is_err() {
            return;
        }
    }
}

/// Why this host cannot start a GUI machine at all, before asking for the
/// helper: upstream ships no smolvm runtime for it and the person has not
/// named an explicit `smolvm` override. On Windows this is the answer, not
/// the Linux arm64 helper's build script.
fn unsupported_host(
    smolvm: &str,
    has_pinned_runtime: bool,
    os: &str,
    arch: &str,
) -> Option<String> {
    if has_pinned_runtime || !smolvm.trim().is_empty() {
        return None;
    }
    Some(crate::runtime::unsupported(os, arch))
}

/// The one thing this module needs a `smolvm` wrapper, and never an image
/// fetch: whether `name` is a program on `PATH`, as `PATH` commands work.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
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
    fn an_unsupported_host_is_refused_before_the_helper_is_asked_for() {
        let said = unsupported_host("", false, "windows", "x86_64")
            .expect("Windows has no pinned smolvm runtime");
        assert!(said.contains("windows-x86_64"), "{said}");
        assert!(!said.contains("build-helper.sh"), "{said}");
        assert!(unsupported_host("C:/tools/smolvm.exe", false, "windows", "x86_64").is_none());
        assert!(unsupported_host("", true, "macos", "aarch64").is_none());
    }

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
