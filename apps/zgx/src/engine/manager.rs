//! Which engine this app works through, and keeping it running: the one
//! place that starts, restarts and refuses engines.
//!
//! **Crosspond.app's beta** (the `beta` feature: this interface as the Crosspond app
//! itself, scripts/package-zgx-macos.sh) manages Crosspond.app's own engine, as
//! the shipping app does (crates/engine/src/managed.rs, through the same
//! crates/launch): the bundle's `Contents/MacOS/Crosspond Engine`, started
//! detached with `ZERON_MANAGED_ENGINE` and the bundle as `ZERON_APP`, its
//! data in `ZERON_DATA_DIR` or ~/.zeron (crates/cli's paths), on
//! `ZERON_IPC_PORT` or 27654. One already serving that port is used as it is
//! (the shipping app's, before this one was installed). It signs in against
//! production only (src/auth.rs), and a staging engine (port 27871,
//! ~/.zeron-staging) or any other edge is refused. No more devices, no other
//! data: the same engine as before the beta. When the bundle is replaced by a
//! newer one, the engine restarts into it by itself once nothing runs
//! (crates/update `SupersededRestart`, weighing the bundle's
//! `ZeronEngineVersion`).
//!
//! **Development builds** work through a staging engine: the one at
//! `ZERON_ZGX_ENGINE_PORT` (27871) with its data in `ZERON_ZGX_ENGINE_DATA`
//! (~/.zeron-staging), scripts/staging-app.sh's. One already serving that port
//! is used as it is; otherwise this app starts `zeron-engine`
//! (`ZERON_ZGX_ENGINE_BIN`, or this checkout's `target/debug/zeron-engine`:
//! `cargo build -p zeron --bin zeron-engine` at the repository's root)
//! against the same edge and sign-in client as `src/auth.rs`'s, detached, so
//! it outlives the app as the shipping app's engine does.
//!
//!   ZERON_ZGX_ENGINE_PORT=<n>     the engine's IPC port (27871)
//!   ZERON_ZGX_ENGINE_DATA=<dir>   its data dir (~/.zeron-staging)
//!   ZERON_ZGX_ENGINE_BIN=<path>   the engine to start when none answers
//!   ZERON_ZGX_ENGINE_HOME=<dir>   a home of its own for the engine it starts
//!                                 (HOME, CLAUDE_CONFIG_DIR, CODEX_HOME), so
//!                                 the agents' logins it reads and writes are
//!                                 that dir's, not this Mac's: for trying
//!                                 sign-ins with throwaway state
//!   ZERON_ZGX_ENGINE_SPAWN=0      never start one; only use one that runs
//!
//! A development build never uses the production engine by accident: ports
//! 27654 and 27655 (Crosspond v3's on Windows), ~/.zeron (and the pre-0.2.0
//! ~/.comet-native) and, on Windows, %LOCALAPPDATA%\Crosspond are refused unless
//! it's asked for by name:
//!
//!   ZERON_ZGX_ENGINE_PRODUCTION=1 the production engine is allowed (the real
//!                                 chats: for comparing against the shipping
//!                                 app; never sign out from it)
//!
//! An engine opens the workspace its profile captured and keeps it: there is
//! no account to switch it (ADR 0083), so nothing restarts it but the app's
//! own StopEngine and a newer bundle.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The production engine's data dirs, relative to home: today's and the one
/// it was renamed from in 0.2.0.
const PRODUCTION_DATA: &[&str] = &[".zeron", ".comet-native"];

/// The ports the production engine serves: Crosspond's, and the one Crosspond v3's
/// Windows install serves beside it.
const PRODUCTION_PORTS: &[u16] = &[zeron_cli::DEFAULT_IPC_PORT, 27655];

/// The production engine's data dirs: [`PRODUCTION_DATA`] under home, and on
/// Windows where zeron_cli puts it there (%LOCALAPPDATA%\Crosspond, which no
/// HOME moves).
fn production_dirs(var: &impl Fn(&str) -> Option<String>, home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = PRODUCTION_DATA.iter().map(|dir| home.join(dir)).collect();
    if cfg!(windows) {
        let local = var("LOCALAPPDATA").map(PathBuf::from).or_else(|| var("USERPROFILE").map(|p| Path::new(&p).join("AppData").join("Local")));
        dirs.extend(local.map(|local| local.join("Crosspond")));
    }
    dirs
}

const STAGING_PORT: u16 = 27871;
const STAGING_DATA: &str = ".zeron-staging";

const BETA: bool = cfg!(feature = "beta");

/// The soonest a second engine is started after the first.
const SPAWN_SPACING: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Config {
    pub port: u16,
    pub data_dir: PathBuf,
    bin: Option<PathBuf>,
    home: Option<PathBuf>,
    spawn: bool,
    /// The edge this engine was told about (`ZERON_EDGE_URL`'s default). A
    /// machine with no account opens its own workspace and never joins it;
    /// a Cloud runner is enrolled against it. Kept for what reads it.
    edge: String,
    /// Crosspond.app's engine, managed as Crosspond.app manages it (the beta): its
    /// bundle's, started through crates/launch; it restarts into a newer
    /// bundle by itself.
    managed: bool,
}

/// Why no engine can be used.
pub type Refusal = String;

/// The file in an engine's data dir holding the build of the engine this
/// app started there last (`zeron-engine --build-id`): an engine reporting
/// that build is one this app started.
const STARTED: &str = "zgx-started-build";

impl Config {
    /// The engine this app would start now, if it may start one.
    pub fn startable(&self) -> Option<&Path> {
        if self.spawn { self.bin.as_deref() } else { None }
    }

    /// Whether this is Crosspond.app's engine, which follows its bundle by
    /// itself (no "older than the one on disk" of this app's to judge).
    pub fn follows_bundle(&self) -> bool {
        self.managed
    }

    /// Why there is no engine for this app to start.
    fn no_engine_message(&self) -> &'static str {
        if !self.spawn {
            "starting its engine is turned off (ZERON_ZGX_ENGINE_SPAWN=0)"
        } else if self.managed {
            "this app has no Crosspond Engine beside it"
        } else {
            "build one (`cargo build -p zeron --bin zeron-engine` at the repository's root) \
             or set ZERON_ZGX_ENGINE_BIN"
        }
    }

    /// The binary a restart would launch: the one on disk now, whether or not
    /// this app started the engine running before it. An explicit restart
    /// doesn't depend on the running engine being this app's.
    pub fn restart_target(&self) -> Result<PathBuf, String> {
        let Some(bin) = self.startable() else {
            return Err(format!("there's no engine to start: {}", self.no_engine_message()));
        };
        if !bin.is_file() {
            return Err(format!("the engine on disk wasn't found at {}", bin.display()));
        }
        Ok(bin.to_path_buf())
    }
}

/// Which build `bin` is (`zeron-engine --build-id`), if it says; an engine
/// from before build ids doesn't.
pub fn build_of(bin: &Path) -> Option<String> {
    let out = std::process::Command::new(bin)
        .arg("--build-id")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !id.is_empty() && !id.contains(' ')).then_some(id)
}

/// The build of the engine this app last started with `config`'s data.
pub fn started_build(config: &Config) -> Option<String> {
    let id = std::fs::read_to_string(config.data_dir.join(STARTED)).ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

impl Config {
    /// From the environment.
    pub fn from_env(edge: &str) -> Result<Self, Refusal> {
        let var = |key: &str| std::env::var(key).ok().filter(|v: &String| !v.trim().is_empty());
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let exe = std::env::current_exe().ok();
        Self::from_vars(var, &home, exe.as_deref(), edge)
    }

    fn from_vars(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
    ) -> Result<Self, Refusal> {
        if BETA {
            Self::zeron_app(var, home, exe, edge)
        } else {
            Self::staging(var, home, edge)
        }
    }

    /// The beta's: Crosspond.app's engine, resolved as Crosspond.app resolves it.
    fn zeron_app(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
    ) -> Result<Self, Refusal> {
        let production = crate::about::production_edge();
        if edge != production {
            return Err(format!("{edge} isn't production's edge"));
        }
        let port = zeron_cli::ipc_port_from(var("ZERON_IPC_PORT").as_deref());
        let data_dir = zeron_cli::paths::resolve_data_dir(|key| match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            key => var(key).map(Into::into),
        });
        if port == STAGING_PORT {
            return Err(format!("port {STAGING_PORT} is the staging engine's"));
        }
        if same_dir(&data_dir, &home.join(STAGING_DATA)) {
            return Err(format!("~/{STAGING_DATA} is the staging engine's"));
        }
        Ok(Self {
            port,
            data_dir,
            bin: exe.and_then(zeron_launch::engine_executable),
            home: None,
            spawn: true,
            edge: edge.into(),
            managed: true,
        })
    }

    /// A development build's: a staging engine, never production's.
    fn staging(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        edge: &str,
    ) -> Result<Self, Refusal> {
        let port = match var("ZERON_ZGX_ENGINE_PORT") {
            Some(raw) => raw
                .trim()
                .parse()
                .map_err(|_| format!("ZERON_ZGX_ENGINE_PORT `{raw}` isn't a port"))?,
            None => STAGING_PORT,
        };
        let data_dir = var("ZERON_ZGX_ENGINE_DATA")
            .map(|dir| expand(&dir, home))
            .unwrap_or_else(|| home.join(STAGING_DATA));
        if var("ZERON_ZGX_ENGINE_PRODUCTION").as_deref() != Some("1") {
            if PRODUCTION_PORTS.contains(&port) {
                return Err(format!("port {port} is the production engine's (ZERON_ZGX_ENGINE_PRODUCTION=1 to use it anyway)"));
            }
            if let Some(dir) = production_dirs(&var, home).into_iter().find(|dir| same_dir(&data_dir, dir)) {
                return Err(format!("{} is the production engine's (ZERON_ZGX_ENGINE_PRODUCTION=1 to use it anyway)", dir.display()));
            }
        }
        let bin = var("ZERON_ZGX_ENGINE_BIN").map(|p| expand(&p, home)).or_else(|| {
            // This checkout's: apps/zgx is two below the repository's root.
            let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/zeron-engine");
            built.exists().then_some(built)
        });
        Ok(Self {
            port,
            data_dir,
            bin,
            home: var("ZERON_ZGX_ENGINE_HOME").map(|dir| expand(&dir, home)),
            spawn: var("ZERON_ZGX_ENGINE_SPAWN").as_deref() != Some("0"),
            edge: edge.into(),
            managed: false,
        })
    }

    pub fn describe(&self) -> String {
        format!("port {}, data {}", self.port, self.data_dir.display())
    }
}

fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// Starts engines for `config`, no more often than [`SPAWN_SPACING`].
pub struct Spawner {
    last: Option<Instant>,
    said_missing: bool,
    said_held: bool,
}

impl Spawner {
    pub fn new() -> Self {
        Self { last: None, said_missing: false, said_held: false }
    }

    /// Whether the last look found another engine holding the data dir.
    pub fn held(&self) -> bool {
        self.said_held
    }

    /// Whether an engine this app started is likely still coming up: started
    /// less than [`SPAWN_SPACING`] ago, so it's dialled again soon rather
    /// than less and less often.
    pub fn starting(&self) -> bool {
        self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING)
    }

    /// Notes that an engine was started outside [`Spawner::start_if_due`]
    /// (an explicit restart, which doesn't wait for the spacing): it counts
    /// as coming up just the same, so the supervisor doesn't start another.
    pub fn note_started(&mut self) {
        self.said_held = false;
        self.last = Some(Instant::now());
    }

    /// Nothing answers on the port: start an engine, if this app may and
    /// it's been long enough since the last. Whether one was started. An
    /// engine that holds the data dir without serving yet is on its way in or
    /// out: none is started beside it, and one follows once it has let go.
    pub fn start_if_due(&mut self, config: &Config) -> bool {
        if !config.spawn || self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING) {
            return false;
        }
        let Some(bin) = &config.bin else {
            if !self.said_missing {
                self.said_missing = true;
                eprintln!(
                    "zeron-zgx: engine: nothing answers on {} and there's no engine to start: {}",
                    config.describe(),
                    config.no_engine_message()
                );
            }
            return false;
        };
        if zeron_launch::data_dir_held(&config.data_dir) {
            if !self.said_held {
                self.said_held = true;
                eprintln!("zeron-zgx: engine: another holds {} and isn't serving; waiting for it", config.data_dir.display());
            }
            return false;
        }
        self.note_started();
        // Started on a thread of its own: creating the process waits for the
        // system to map (and Windows' antivirus to scan) the engine's
        // executable, a few hundred milliseconds the first time a new
        // version runs, which the window's first frame shouldn't wait for.
        let (config, bin) = (config.clone(), bin.clone());
        let started = std::thread::Builder::new().name("engine-start".into()).spawn(move || {
            let started = if config.managed { launch(&config) } else { spawn(&config, &bin) };
            match started {
                Ok(()) => eprintln!("zeron-zgx: engine: started {} ({})", bin.display(), config.describe()),
                Err(error) => eprintln!("zeron-zgx: engine: {} didn't start: {error}", bin.display()),
            }
        });
        if let Err(error) = started {
            eprintln!("zeron-zgx: engine: couldn't start a thread to start it: {error}");
            self.last = None;
            return false;
        }
        true
    }
}

/// Starts `config`'s engine on disk now, without waiting for the spawn
/// spacing, and returns once the process has been made or why it couldn't
/// be. The caller waits for the previous engine to let go first; an explicit
/// restart decides whether the new engine answers by its handshake.
pub async fn start_now(config: &Config) -> Result<(), String> {
    let bin = config.restart_target()?;
    let config = config.clone();
    let (tx, mut rx) = zgx::task::latest::<Result<(), String>>();
    let spawned = std::thread::Builder::new().name("engine-start".into()).spawn(move || {
        let started = if config.managed { launch(&config) } else { spawn(&config, &bin) };
        let result = started.map_err(|error| format!("{} didn't start: {error}", bin.display()));
        match &result {
            Ok(()) => eprintln!("zeron-zgx: engine: started {} ({})", bin.display(), config.describe()),
            Err(error) => eprintln!("zeron-zgx: engine: {error}"),
        }
        tx.send(result);
    });
    if let Err(error) = spawned {
        return Err(format!("couldn't start a thread to start the engine: {error}"));
    }
    rx.recv()
        .await
        .ok_or_else(|| "the engine start didn't report back".to_string())?
}

/// Crosspond.app's engine, started as Crosspond.app starts it (crates/launch).
fn launch(config: &Config) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let child = zeron_launch::launch(
        &zeron_launch::LaunchConfig {
            data_dir: config.data_dir.clone(),
            ipc_port: config.port,
            edge_url: config.edge.clone(),
            edge_token: None,
            org_id: None,
        },
        &exe,
    )?;
    zeron_launch::reap(child);
    Ok(())
}

/// A development engine, detached (its own process group, no inherited
/// pipes), so this app closing leaves it running; it logs to its data dir.
fn spawn(config: &Config, bin: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(&config.data_dir)?;
    // Which build it is, kept (an engine that reports it is this app's), as
    // its reaper asks below: off this thread, since asking runs the binary.
    // Until then none is kept, so a check meanwhile reads it as not ours.
    let started = config.data_dir.join(STARTED);
    let _ = std::fs::remove_file(&started);
    let mut command = std::process::Command::new(bin);
    command
        .env("ZERON_DATA_DIR", &config.data_dir)
        .env("ZERON_IPC_PORT", config.port.to_string())
        .env("ZERON_EDGE_URL", &config.edge)
        // Not the shipping app's: no app to open from a banner.
        .env_remove("ZERON_APP")
        // Nor a chat's (this app run from a Crosspond terminal): an engine that
        // carries a chat's origin marker lends it to everything it runs, so
        // the shipping engine's preview scan would probe its agents'
        // sign-in callbacks (Gemini CLI's OAuth ends on the first stray
        // request).
        .env_remove("ZERON_ORIGIN")
        .env_remove("ZERON_EDGE_TOKEN")
        .env_remove("ZERON_IPC_TOKEN")
        .env_remove("ZERON_IPC_TOKEN_FILE");
    zeron_launch::sanitize_command_temp_env(&mut command);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = &config.home {
        let (claude, codex) = (home.join(".claude"), home.join(".codex"));
        std::fs::create_dir_all(&claude)?;
        std::fs::create_dir_all(&codex)?;
        command
            .env("HOME", home)
            .env("CLAUDE_CONFIG_DIR", claude)
            .env("CODEX_HOME", codex);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn()?;
    // Its build kept, then it reaped when it exits, whenever that is.
    let bin = bin.to_path_buf();
    std::thread::spawn(move || {
        if let Some(id) = build_of(&bin) {
            let _ = std::fs::write(&started, id);
        }
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_of(vars: &[(&str, &str)], home: &Path, exe: Option<&Path>, edge: &str) -> Result<Config, Refusal> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_vars(
            move |key| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            home,
            exe,
            edge,
        )
    }

    /// A development build never touches the production engine: its port,
    /// today's data dir or the one it was renamed from.
    #[cfg(not(feature = "beta"))]
    #[test]
    fn a_development_build_refuses_the_production_engine() {
        let home = Path::new("/Users/someone");
        let edge = "https://staging.zeron.sh";
        assert!(config_of(&[("ZERON_ZGX_ENGINE_PORT", "27654")], home, None, edge).is_err());
        assert!(config_of(&[("ZERON_ZGX_ENGINE_DATA", "~/.zeron")], home, None, edge).is_err());
        assert!(config_of(&[("ZERON_ZGX_ENGINE_DATA", "~/.comet-native")], home, None, edge).is_err());
        assert!(config_of(&[("ZERON_ZGX_ENGINE_PORT", "27655")], home, None, edge).is_err());
        // Asked for by name, it's allowed.
        let production = config_of(&[("ZERON_ZGX_ENGINE_PORT", "27655"), ("ZERON_ZGX_ENGINE_DATA", "~/.zeron"), ("ZERON_ZGX_ENGINE_PRODUCTION", "1")], home, None, edge).unwrap();
        assert_eq!((production.port, production.data_dir.clone()), (27655, home.join(".zeron")));
        // Windows' own place for it, which no HOME moves.
        if cfg!(windows) {
            let local = [("LOCALAPPDATA", r"C:\Users\someone\AppData\Local"), ("ZERON_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Crosspond")];
            assert!(config_of(&local, home, None, edge).is_err());
            let profile = [("USERPROFILE", r"C:\Users\someone"), ("ZERON_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Crosspond")];
            assert!(config_of(&profile, home, None, edge).is_err());
        }
        let staging = config_of(&[], home, None, edge).unwrap();
        assert_eq!((staging.port, staging.data_dir.clone()), (STAGING_PORT, home.join(STAGING_DATA)));
        assert!(!staging.follows_bundle());
    }

    /// The beta manages Crosspond.app's own engine: its port and data, the
    /// bundle's engine, production's edge and sign-in; never staging's.
    #[cfg(feature = "beta")]
    #[test]
    fn a_beta_build_manages_zeron_app_s_engine() {
        let dir = std::env::temp_dir().join(format!("zgx-beta-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let macos = dir.join("Crosspond.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("zeron");
        std::fs::write(macos.join("Crosspond Engine"), "").unwrap();
        let home = Path::new("/Users/someone");
        let prod = crate::about::production_edge();
        let beta = config_of(&[], home, Some(&exe), prod).unwrap();
        assert_eq!((beta.port, beta.data_dir.clone()), (27654, home.join(".zeron")));
        assert_eq!(beta.startable(), Some(macos.join("Crosspond Engine").as_path()));
        assert_eq!(beta.edge.as_str(), prod);
        assert!(beta.follows_bundle());
        // As Crosspond.app: ZERON_DATA_DIR and ZERON_IPC_PORT move it; the
        // development variables don't.
        let moved = config_of(&[("ZERON_DATA_DIR", "/tmp/z"), ("ZERON_IPC_PORT", "27700"), ("ZERON_ZGX_ENGINE_PORT", "1")], home, Some(&exe), prod).unwrap();
        assert_eq!((moved.port, moved.data_dir), (27700, PathBuf::from("/tmp/z")));
        // Never staging's engine, nor another edge.
        assert!(config_of(&[("ZERON_IPC_PORT", "27871")], home, Some(&exe), prod).is_err());
        assert!(config_of(&[("ZERON_DATA_DIR", "/Users/someone/.zeron-staging")], home, Some(&exe), prod).is_err());
        assert!(config_of(&[], home, Some(&exe), "https://staging.zeron.sh").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An engine holding the data dir is on its way in or out: no second one
    /// is started beside it (it would only queue for the lock), and one is
    /// started as soon as it lets go.
    #[cfg(unix)]
    #[test]
    fn no_engine_starts_while_one_holds_the_data_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("engine");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(bin),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        std::fs::create_dir_all(&config.data_dir).unwrap();
        let lock = std::fs::File::create(config.data_dir.join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        let mut spawner = Spawner::new();
        assert!(!spawner.start_if_due(&config), "held: nothing started");
        lock.unlock().unwrap();
        assert!(spawner.start_if_due(&config), "let go: started at once");
    }

    /// A start returns at once (the process is made on a thread of its own),
    /// and the engine it started counts as coming up until a second could
    /// be started: one start, not two, however soon it's asked again.
    #[test]
    fn a_start_returns_at_once_and_is_coming_up_until_the_next_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(dir.path().join("no-such-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut spawner = Spawner::new();
        assert!(!spawner.starting());
        let asked = Instant::now();
        assert!(spawner.start_if_due(&config));
        assert!(asked.elapsed() < Duration::from_secs(1), "not waiting for the process");
        assert!(spawner.starting());
        assert!(!spawner.start_if_due(&config), "one start per SPAWN_SPACING");
        let never = Config { spawn: false, ..config };
        assert!(!Spawner::new().start_if_due(&never));
    }

    #[test]
    fn home_relative_paths_expand() {
        let home = Path::new("/Users/someone");
        assert_eq!(expand("~/.zeron-staging", home), home.join(".zeron-staging"));
        assert_eq!(expand("/tmp/x", home), PathBuf::from("/tmp/x"));
    }

    /// An explicit restart launches the binary on disk whatever started the
    /// engine running before (no build check), and says why when there is
    /// none to start before anyone stops the running one.
    #[test]
    fn an_explicit_restart_takes_the_binary_on_disk_and_says_why_when_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("zeron-engine");
        std::fs::write(&bin, b"").unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(bin.clone()),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        assert_eq!(config.restart_target().unwrap(), bin);
        let missing = Config { bin: Some(dir.path().join("gone")), ..config.clone() };
        let error = missing.restart_target().unwrap_err();
        assert!(error.contains("wasn't found"), "{error}");
        assert!(error.contains("gone"), "{error}");
        let off = Config { spawn: false, ..config.clone() };
        let error = off.restart_target().unwrap_err();
        assert!(error.contains("turned off"), "{error}");
        let none = Config { bin: None, ..config.clone() };
        let error = none.restart_target().unwrap_err();
        assert!(error.contains("ZERON_ZGX_ENGINE_BIN"), "{error}");
    }

    /// An explicit start launches the new binary right away (not waiting for
    /// the supervisor's spacing), and reports a start that couldn't happen.
    #[cfg(unix)]
    #[test]
    fn an_explicit_start_runs_the_binary_on_disk_now() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let bin = dir.path().join("engine");
        std::fs::write(
            &bin,
            format!("#!/bin/sh\nprintf started > '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(bin),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut future = std::pin::pin!(start_now(&config));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let started = loop {
            if let std::task::Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                break result;
            }
            std::thread::yield_now();
        };
        assert_eq!(started, Ok(()));
        let until = Instant::now() + Duration::from_secs(3);
        while !marker.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default(), "started");
        let missing = Config { bin: Some(dir.path().join("gone")), ..config.clone() };
        let mut future = std::pin::pin!(start_now(&missing));
        let result = loop {
            if let std::task::Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                break result;
            }
            std::thread::yield_now();
        };
        assert!(result.unwrap_err().contains("wasn't found"));
    }
}
