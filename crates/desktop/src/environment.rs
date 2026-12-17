//! Where a GUI machine comes from, and what it runs (issue #412).
//!
//! The base image is **the OS floor**, not Crosspond's: a Wayland compositor,
//! a dbus session, the AT-SPI2 registry, a browser, fonts and the locale. It is
//! pinned by tag and built by `scripts/desktop/build-image.sh`, so a start is a
//! copy-on-write boot of something already on disk and never a package
//! installation.
//!
//! The **runtime** is smolvm, and it is neither Crosspond's nor in the image:
//! it is upstream's pinned release, fetched and verified on first use
//! ([`crate::runtime`], issue #474) rather than installed by hand.
//!
//! The **operation helper** is not in the image. It is Crosspond's own static
//! musl binary (`crates/desktop/helper`), bound at start read-only at
//! `/run/crosspond` (`-v <dir>:/run/crosspond:ro`), so updating the engine does
//! not mean rebuilding and redistributing an image. The guest's disk holds
//! nothing of it.
//!
//! Everything here is configuration and string building: [`Supervisor`] runs it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where the helper is mounted in the guest. Read-only, and the only place a
/// caller runs anything from.
pub const HELPER_MOUNT: &str = "/run/crosspond";
/// The helper's own name inside [`HELPER_MOUNT`].
pub const HELPER_BINARY: &str = "zeron-atspi-helper";
/// Where the host's shared cache is mounted in the guest (issue #572).
/// Read-write, and nothing but public downloads and compiler caches belongs
/// there.
pub const CACHE_MOUNT: &str = "/cache";
/// Where cargo writes compiled output inside a guest (issue #572, first slice).
/// Fixed and machine-local on purpose: not under `/workspace` (the host
/// worktree mount — cargo would otherwise leak macOS/Linux artifacts into the
/// host's `target/`) and not under [`CACHE_MOUNT`] (shared across machines,
/// so concurrent builds would race on cargo's lock/fingerprints). The guest
/// disk is discarded with the machine, which is exactly the lifetime a
/// `target/` should have.
pub const CARGO_TARGET_DIR: &str = "/tmp/crosspond-cargo-target";
/// The rustc wrapper every guest command is given (issue #572). It is a shim
/// the start script writes into the guest, not `sccache` by name: only the dev
/// image carries sccache, so naming it directly would break cargo on the base
/// image (which has neither Rust nor sccache). The shim execs `sccache` when
/// one is executable and otherwise execs its arguments (rustc) unchanged.
pub const RUSTC_WRAPPER: &str = "/usr/local/bin/crosspond-rustc-wrapper";
/// The environment that points package managers and compilers at
/// [`CACHE_MOUNT`]. Passed only when a cache is mounted, so a machine without
/// one behaves exactly as before. `RUSTUP_HOME` is here for a base image where
/// the toolchain is installed on first use; the dev image's own toolchain does
/// not need it (its `cargo` and `rustc` are the toolchain's own binaries).
pub const CACHE_ENV: &[(&str, &str)] = &[
    ("CARGO_HOME", "/cache/cargo"),
    ("RUSTUP_HOME", "/cache/rustup"),
    ("npm_config_cache", "/cache/npm"),
    ("YARN_CACHE_FOLDER", "/cache/yarn"),
    ("SCCACHE_DIR", "/cache/sccache"),
    // A base image has no toolchain; an agent that installs one with rustup
    // puts its binaries in CARGO_HOME, which is the cache. This makes the next
    // shell in any machine find them without the agent exporting PATH again.
    (
        "PATH",
        "/cache/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    ),
];
/// What every command the engine runs in the guest is given: the session bus
/// and runtime dir the start script made, and the toolkit variables that turn
/// a11y bridges on. An `exec` is a fresh process, so nothing of the start
/// script's environment is inherited — these are passed every time, or a
/// browser started by an agent would publish no tree.
pub const GUEST_ENV: &[(&str, &str)] = &[
    // Always, cache or not (issue #572): the `/workspace/target` leak must be
    // closed even on a machine with the shared cache turned off, and
    // incremental compilation is never cacheable by sccache (and only bloats a
    // disposable machine-local target), so it stays off.
    ("CARGO_TARGET_DIR", CARGO_TARGET_DIR),
    ("CARGO_INCREMENTAL", "0"),
    ("RUSTC_WRAPPER", RUSTC_WRAPPER),
    ("XDG_RUNTIME_DIR", "/run/xdg"),
    ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/xdg/bus"),
    ("WAYLAND_DISPLAY", "wayland-0"),
    ("DISPLAY", ":0"),
    ("NO_AT_BRIDGE", "0"),
    ("GTK_MODULES", "gail:atk-bridge"),
    ("QT_ACCESSIBILITY", "1"),
    ("ACCESSIBILITY_ENABLED", "1"),
    ("MOZ_ENABLE_WAYLAND", "1"),
];

/// The environment variable the guest's start script reads: the machine's
/// display size, as `WIDTHxHEIGHT`.
pub const DISPLAY_ENV: &str = "SMOLVM_DISPLAY";
/// The environment variable that serves the display from the host.
pub const VNC_ENV: &str = "SMOLVM_VNC";

/// A machine the person has to build once (see [`ImagePlan`]).
pub const DEFAULT_IMAGE: &str = "ghcr.io/crcrworks/crosspond-desktop:1";

/// What a GUI machine is made of. Serialized under the data dir
/// (`desktop.json`), so a restart finds the same picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopSettings {
    /// The OCI image the machine boots. Pinned (`name:tag`), rebuilt by
    /// `scripts/desktop/build-image.sh`.
    pub image: String,
    /// Host directory shared read-write at `/cache` (issue #572). Empty: the
    /// data dir's own `desktop/cache`, a dedicated area. Nothing but public
    /// downloads and compiler caches belongs there; the home folder, the data
    /// dir itself and their parents are refused.
    pub cache_dir: String,
    /// The cache's upper bound in bytes. `0` turns the shared cache off.
    /// Garbage collection removes the least recently modified files first.
    pub cache_max_bytes: u64,
    /// An explicit `smolvm` program (a path, or a word on `PATH`) that wins
    /// over everything else. Empty — the default — means the runtime the
    /// engine fetched under `{data dir}/runtime/smolvm-<version>` (issue
    /// #474), and only then a `smolvm` on `PATH`.
    pub smolvm: String,
    /// Display size, `WIDTHxHEIGHT`.
    pub display: String,
    /// vCPUs per machine.
    pub cpus: u32,
    /// Memory cap in MiB.
    pub memory_mib: u32,
    /// How long an idle machine may sit before it is stopped.
    pub idle_secs: u64,
    /// The most machines running at once; the least recently used is stopped.
    pub max_running: usize,
    /// Whether a machine survives the task it belonged to (for debugging).
    pub keep_after_task: bool,
    /// A machine's display port is bound here (loopback only).
    pub vnc_base_port: u16,
    /// Whether the screenshot's crop and downscale are applied.
    pub screenshot_max_side: u32,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            image: DEFAULT_IMAGE.to_owned(),
            cache_dir: String::new(),
            cache_max_bytes: 20 * 1024 * 1024 * 1024,
            smolvm: String::new(),
            display: "1280x800".to_owned(),
            cpus: 2,
            memory_mib: 2048,
            idle_secs: 30 * 60,
            max_running: 2,
            keep_after_task: false,
            vnc_base_port: 5900,
            screenshot_max_side: 1280,
        }
    }
}

impl DesktopSettings {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("desktop.json")
    }

    /// Read the settings, or the defaults when the file is absent or unreadable
    /// (a person never has to create it).
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read(Self::path(data_dir))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Resolved display dimensions, with a sane floor.
    pub fn dimensions(&self) -> (u32, u32) {
        let (w, h) = self
            .display
            .split_once(['x', 'X'])
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
            .unwrap_or((1280, 800));
        (w.clamp(320, 3840), h.clamp(240, 2160))
    }
}

/// What starting one machine runs, as arguments to `smolvm machine run` —
/// built here so the shape is reviewable and testable without a VM.
///
/// `name` is the machine's name in smolvm's registry, and carries the owner's
/// identity so a reaper can find orphans after the engine dies:
/// `crosspond-<owner>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub name: String,
    /// `smolvm` (a path or a word on `PATH`).
    pub program: String,
    pub args: Vec<String>,
    /// The display port this machine's RFB will listen on (loopback).
    pub vnc_port: u16,
}

/// The guest's start script: bridge the container's `/dev` and udev gaps, start
/// the sessions, and stay running. Written to the helper directory as
/// `start.sh` (the only writable-looking thing in a read-only mount is the
/// engine's own copy of it).
pub const START_SCRIPT: &str = r#"#!/bin/sh
# Crosspond's GUI machine start (issue #412).
#
# A container guest is not a devtmpfs and has no systemd: the kernel registers
# evdev devices but /dev/input is never populated, and libinput only adopts what
# udev's database classified. Both gaps are bridged by hand, then the seat, the
# compositor and the accessibility bus come up.
set -e
export XDG_RUNTIME_DIR=/run/xdg
export XDG_CURRENT_DESKTOP=${XDG_CURRENT_DESKTOP:-weston}
mkdir -p "$XDG_RUNTIME_DIR" /tmp/.X11-unix /dev/input /run/udev/data
chmod 700 "$XDG_RUNTIME_DIR"
chmod 1777 /tmp/.X11-unix

# Cargo's target and rustc wrapper (issue #572): fixed machine-local paths, so
# a guest build never writes the mounted worktree's target/. The wrapper is a
# shim, not sccache by name -- the base image has no sccache (and no Rust), so
# cargo there must fall through to plain rustc instead of failing to find it.
mkdir -p /tmp/crosspond-cargo-target
cat > /usr/local/bin/crosspond-rustc-wrapper <<'WRAPPER'
#!/bin/sh
if command -v sccache >/dev/null 2>&1; then
  # libkrun's TSI network answers a closed loopback port with EACCES instead of
  # ECONNREFUSED, so sccache cannot auto-start its server on 127.0.0.1:4226.
  # Start it explicitly; "Address in use" just means it is already up.
  SCCACHE_IDLE_TIMEOUT=0 sccache --start-server >/dev/null 2>&1 || true
  exec sccache "$@"
fi
exec "$@"
WRAPPER
chmod +x /usr/local/bin/crosspond-rustc-wrapper

# /dev/input from sysfs.
for device in /sys/class/input/event*; do
  [ -e "$device" ] || continue
  node=$(basename "$device")
  dev=$(cat "$device/dev")
  major=${dev%%:*}
  minor=${dev##*:}
  [ -e "/dev/input/$node" ] || mknod "/dev/input/$node" c "$major" "$minor"
  chmod 660 "/dev/input/$node"
  case "$(cat "$device/device/name" 2>/dev/null)" in
    *pointer*|*mouse*|*Mouse*)
      printf 'c:%s:%s\nE:ID_INPUT=1\nE:ID_INPUT_MOUSE=1\n' "$major" "$minor" > "/run/udev/data/c$major:$minor" ;;
    *)
      printf 'c:%s:%s\nE:ID_INPUT=1\nE:ID_INPUT_KEYBOARD=1\n' "$major" "$minor" > "/run/udev/data/c$major:$minor" ;;
  esac
done

# The host's shared cache, when one is mounted (issue #572): package downloads
# and compiler caches only. apk has no environment variable for its directory,
# so /var/cache/apk becomes a link into the volume. A start without a cache
# leaves this exactly as it was.
if [ -d /cache ]; then
  mkdir -p /cache/apk /cache/cargo /cache/rustup /cache/npm /cache/yarn /cache/sccache
  if [ -L /var/cache/apk ]; then
    [ "$(readlink /var/cache/apk)" = /cache/apk ] || rm -f /var/cache/apk
  elif [ -e /var/cache/apk ]; then
    rm -rf /var/cache/apk
  fi
  [ -e /var/cache/apk ] || ln -s /cache/apk /var/cache/apk
  # sccache's client auto-starts its server only on ECONNREFUSED from
  # 127.0.0.1:4226; libkrun's TSI network answers a closed loopback port with
  # EACCES ("Permission denied (os error 13)"), so the server never starts.
  # Start it here with no idle timeout, and let the wrapper retry if it is gone.
  if command -v sccache >/dev/null 2>&1; then
    SCCACHE_DIR=/cache/sccache SCCACHE_IDLE_TIMEOUT=0 sccache --start-server \
      > /run/sccache.log 2>&1 || true
  fi
fi

# A session bus (D-Bus needs a machine id, which a container lacks).
#
# It is bound at the address every client looks in when nothing says otherwise
# (`$XDG_RUNTIME_DIR/bus`), so a later `machine exec` of the operation helper
# finds it with no environment passed along: only this script's own process
# tree would inherit a random `--print-address` value, and the helper runs in a
# fresh exec each time.
[ -e /etc/machine-id ] || dbus-uuidgen --ensure=/etc/machine-id
dbus-daemon --session --address="unix:path=$XDG_RUNTIME_DIR/bus" --fork --nopidfile \
  > /run/dbus.log 2>&1 || true
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"

# A seat that is not VT-bound: a workload container has no /dev/tty0, and a
# VT-bound seat fails much later, in the client, with "Failed to open a session".
SEATD_VTBOUND=0 seatd -g root > /run/seatd.log 2>&1 &

# The compositor drives the virtio-gpu scanout; software GL is the floor on a
# machine without Venus, and is what a spike verified here.
weston --backend=drm-backend.so --xwayland --socket=wayland-0 --idle-time=0 \
  > /run/weston.log 2>&1 &
export WAYLAND_DISPLAY=wayland-0

# A browser with no desktop bus session would be a browser with no a11y tree,
# and a browser only builds one when something is watching: Firefox's
# `accessibility.force_disabled` is baked into the image's pref defaults; these
# two say the same for a toolkit that asks the environment instead.
export GTK_MODULES=gail:atk-bridge
export NO_AT_BRIDGE=0
export QT_ACCESSIBILITY=1
export ACCESSIBILITY_ENABLED=1

# AT-SPI2's registry on the session bus, so applications publish their trees.
/usr/libexec/at-spi-bus-launcher --launch-immediately > /run/at-spi.log 2>&1 &

echo "crosspond desktop ready"
wait
"#;

impl LaunchSpec {
    /// The machine `owner` (a task or thread id) boots under `settings`.
    ///
    /// `smolvm machine create` then `machine start`, not `machine run`: only
    /// `create` carries **labels**, and a label is how a boot-time reaper finds
    /// what a crashed engine left behind (`machine run` has no `--label`). It
    /// also splits the two environments that matter: `SMOLVM_DISPLAY` and
    /// `SMOLVM_VNC` are read by the process that *starts* a machine, so the
    /// supervisor sets them around `start`, and nothing about the display
    /// leaks into the image or the workload's environment.
    pub fn new(
        owner: &str,
        settings: &DesktopSettings,
        helper_dir: &Path,
        engine_id: &str,
        program: &str,
    ) -> Self {
        Self::named(
            &format!("crosspond-{}", slug(owner)),
            owner,
            settings,
            helper_dir,
            engine_id,
            program,
        )
    }

    /// [`Self::new`] under a machine name the caller chose (a **placeholder**
    /// the supervisor registers before the runtime exists, and replaces with
    /// the real machine once it has one — issue #474). `owner` still travels
    /// as the label the reaper reads, whatever the machine is called.
    pub fn named(
        name: &str,
        owner: &str,
        settings: &DesktopSettings,
        helper_dir: &Path,
        engine_id: &str,
        program: &str,
    ) -> Self {
        let name = name.to_owned();
        // Resolved by the supervisor ([`crate::Supervisor::runtime`]), which
        // knows the data dir: an explicit setting, else the runtime this
        // engine fetched, else `PATH`.
        let program = program.to_owned();
        // The script is run from inside the mount, at the guest path — the
        // host path it lives at is not visible in the machine.
        let script = format!("{HELPER_MOUNT}/start.sh");
        // A `.smolmachine` pack or a checkpoint boots with `--from`; a
        // registry reference (what build-image.sh publishes) or the local
        // `docker save` archive it writes boots with `--image`.
        let (source_flag, source) = if settings.image.ends_with(".smolmachine")
            || settings.image.ends_with(".smolcheckpoint")
        {
            ("--from", settings.image.clone())
        } else {
            ("--image", settings.image.clone())
        };
        let args = vec![
            "machine".to_owned(),
            "create".to_owned(),
            "--name".to_owned(),
            name.clone(),
            source_flag.to_owned(),
            source,
            "--net".to_owned(),
            "--gpu".to_owned(),
            "--cpus".to_owned(),
            settings.cpus.to_string(),
            "--mem".to_owned(),
            settings.memory_mib.to_string(),
            "--label".to_owned(),
            format!("crosspond.engine={engine_id}"),
            "--label".to_owned(),
            format!("crosspond.owner={owner}"),
            "--label".to_owned(),
            "crosspond.desktop=1".to_owned(),
            "--volume".to_owned(),
            format!("{}:{HELPER_MOUNT}:ro", helper_dir.display()),
            "--".to_owned(),
            "/bin/sh".to_owned(),
            script.clone(),
        ];
        Self {
            name,
            program,
            args,
            // The range this machine's port comes from; the supervisor assigns
            // the free one it actually gets.
            vnc_port: settings.vnc_base_port,
        }
    }

    /// Start a machine `create` already registered: what reads the display
    /// environment variables.
    pub fn start_args(&self) -> Vec<String> {
        vec![
            "machine".to_owned(),
            "start".to_owned(),
            "--name".to_owned(),
            self.name.clone(),
        ]
    }
}

impl LaunchSpec {
    /// Mount `host` at `guest`, read-write: the explicit slice of this machine
    /// a caller agreed to share (a worktree), and nothing else.
    pub fn share(&mut self, host: &str, guest: &str) {
        let at = self
            .args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(self.args.len());
        self.args.splice(
            at..at,
            ["--volume".to_owned(), format!("{host}:{guest}:rw")],
        );
    }
}

/// A machine name smolvm accepts: lowercase alphanumerics and dashes.
pub fn slug(owner: &str) -> String {
    let mut out = String::with_capacity(owner.len());
    for ch in owner.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.len() > 48 {
        // Keep a tail of the id, which is the part that distinguishes two.
        let tail: String = trimmed
            .chars()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        tail
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_name_is_smolvm_safe_and_names_its_owner() {
        assert_eq!(slug("task-fd15d777-87a4-4a15"), "task-fd15d777-87a4-4a15");
        assert_eq!(slug("Task One!!"), "task-one");
        assert_eq!(slug("---"), "");
    }

    #[test]
    fn a_display_size_falls_back_and_is_clamped() {
        let mut settings = DesktopSettings::default();
        assert_eq!(settings.dimensions(), (1280, 800));
        settings.display = "1920x1080".into();
        assert_eq!(settings.dimensions(), (1920, 1080));
        settings.display = "junk".into();
        assert_eq!(settings.dimensions(), (1280, 800));
        settings.display = "10x10".into();
        assert_eq!(settings.dimensions(), (320, 240));
    }

    #[test]
    fn a_launch_is_detached_named_labeled_and_mounts_the_helper_read_only() {
        let settings = DesktopSettings::default();
        let spec = LaunchSpec::new(
            "task-abc",
            &settings,
            Path::new("/tmp/helper"),
            "engine-9",
            "smolvm",
        );
        assert_eq!(spec.program, "smolvm");
        assert_eq!(spec.name, "crosspond-task-abc");
        let line = spec.args.join(" ");
        assert!(
            line.starts_with("machine create --name crosspond-task-abc"),
            "create carries the labels the reaper needs: {line}"
        );
        assert!(
            line.contains("--gpu"),
            "a display needs the virtio-gpu scanout: {line}"
        );
        assert!(
            line.contains("/tmp/helper:/run/crosspond:ro"),
            "the helper is injected ro: {line}"
        );
        assert!(
            line.contains("crosspond.engine=engine-9"),
            "the reaper finds its own: {line}"
        );
        assert!(line.contains("--label crosspond.owner=task-abc"), "{line}");
        assert_eq!(
            spec.start_args(),
            vec!["machine", "start", "--name", "crosspond-task-abc"]
        );
        assert!(line.ends_with("/bin/sh /run/crosspond/start.sh"), "{line}");
    }

    #[test]
    fn a_pack_boots_from_its_sidecar_and_a_tag_from_the_registry() {
        let mut settings = DesktopSettings::default();
        let spec = LaunchSpec::new("t", &settings, Path::new("/h"), "e", "smolvm");
        assert!(
            spec.args
                .windows(2)
                .any(|pair| pair == ["--image", "ghcr.io/crcrworks/crosspond-desktop:1"])
        );
        settings.image = "/tmp/floor.smolmachine".into();
        let spec = LaunchSpec::new("t", &settings, Path::new("/h"), "e", "smolvm");
        assert!(
            spec.args
                .windows(2)
                .any(|pair| pair == ["--from", "/tmp/floor.smolmachine"])
        );
        assert!(!spec.args.iter().any(|arg| arg == "--image"));
    }

    #[test]
    fn a_resolved_program_is_used_verbatim() {
        // The supervisor resolves it (an explicit setting, the fetched
        // runtime, then `PATH`); the launch shape only carries the answer.
        let settings = DesktopSettings::default();
        let spec = LaunchSpec::new(
            "thread-1",
            &settings,
            Path::new("/h"),
            "e",
            "/data/runtime/smolvm-1.40.4/smolvm",
        );
        assert_eq!(spec.program, "/data/runtime/smolvm-1.40.4/smolvm");
    }

    #[test]
    fn the_start_script_links_apk_at_the_cache_only_when_one_is_mounted() {
        assert!(
            START_SCRIPT.contains("if [ -d /cache ]"),
            "a machine without a cache must be unchanged"
        );
        assert!(
            START_SCRIPT.contains("ln -s /cache/apk /var/cache/apk"),
            "apk has no cache environment variable"
        );
    }

    #[test]
    fn the_cache_environment_names_the_guest_mount() {
        for (key, value) in CACHE_ENV {
            assert!(!key.is_empty() && !value.is_empty(), "{key}={value}");
            if *key != "PATH" {
                assert!(value.starts_with(CACHE_MOUNT), "{key}={value}");
            }
        }
        let keys: Vec<&str> = CACHE_ENV.iter().map(|(key, _)| *key).collect();
        for expected in [
            "CARGO_HOME",
            "RUSTUP_HOME",
            "npm_config_cache",
            "SCCACHE_DIR",
        ] {
            assert!(keys.contains(&expected), "{expected} is missing: {keys:?}");
        }
    }

    #[test]
    fn guest_commands_never_write_target_into_the_worktree() {
        // Issue #572: without CARGO_TARGET_DIR a guest `cargo build` in
        // /workspace writes the host worktree's target/. The pin is always
        // sent (GUEST_ENV, not the cache-gated CACHE_ENV), machine-local,
        // and incremental stays off so sccache can actually hit.
        let env: std::collections::HashMap<&str, &str> = GUEST_ENV.iter().copied().collect();
        assert_eq!(env.get("CARGO_TARGET_DIR"), Some(&CARGO_TARGET_DIR));
        assert!(
            CARGO_TARGET_DIR.starts_with("/tmp/"),
            "target must be machine-local, not the worktree or the shared cache: {CARGO_TARGET_DIR}"
        );
        assert!(
            !CARGO_TARGET_DIR.starts_with("/workspace")
                && !CARGO_TARGET_DIR.starts_with(CACHE_MOUNT)
        );
        assert_eq!(env.get("CARGO_INCREMENTAL"), Some(&"0"));
        assert_eq!(env.get("RUSTC_WRAPPER"), Some(&RUSTC_WRAPPER));
        assert!(
            !CACHE_ENV.iter().any(|(key, _)| *key == "CARGO_TARGET_DIR"),
            "the target pin must not be cache-gated"
        );
    }

    #[test]
    fn the_start_script_installs_a_falling_back_rustc_wrapper() {
        assert!(
            START_SCRIPT.contains("mkdir -p /tmp/crosspond-cargo-target"),
            "the pinned target dir is created at start"
        );
        assert!(
            START_SCRIPT.contains("cat > /usr/local/bin/crosspond-rustc-wrapper"),
            "the wrapper GUEST_ENV names must exist in every guest"
        );
        assert!(
            START_SCRIPT.contains("command -v sccache"),
            "sccache is used only when executable (dev image)"
        );
        assert!(
            START_SCRIPT.contains("exec \"$@\""),
            "without sccache the shim must exec rustc unchanged, never fail"
        );
    }

    #[test]
    fn the_start_script_prestarts_sccache_with_the_shared_cache() {
        let cache = START_SCRIPT
            .find("if [ -d /cache ]")
            .expect("the cache block is present");
        let start = START_SCRIPT
            .find("SCCACHE_DIR=/cache/sccache SCCACHE_IDLE_TIMEOUT=0 sccache --start-server")
            .expect("the server starts against the shared cache and never idles out");
        assert!(
            start > cache,
            "the pre-start lives inside the cache-gated block, not on a base machine"
        );
        assert!(
            START_SCRIPT.contains("command -v sccache"),
            "the pre-start is skipped when sccache is not executable"
        );
    }

    #[cfg(unix)]
    fn wrapper_script() -> String {
        let marker = "cat > /usr/local/bin/crosspond-rustc-wrapper <<'WRAPPER'\n";
        let start = START_SCRIPT.find(marker).expect("wrapper heredoc") + marker.len();
        let end = START_SCRIPT[start..]
            .find("\nWRAPPER\n")
            .expect("wrapper heredoc end")
            + start;
        START_SCRIPT[start..end].to_owned()
    }

    #[cfg(unix)]
    fn write_executable(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_rustc_wrapper_starts_sccache_as_a_fallback_and_execs_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let log = dir.path().join("log");
        write_executable(
            &bin.join("sccache"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"--start-server\" ]; then\n  echo \"start:$SCCACHE_IDLE_TIMEOUT\" >> \"{}\"\n  exit 2\nfi\necho \"run:$*\" >> \"{}\"\n",
                log.display(),
                log.display()
            ),
        );
        let wrapper = dir.path().join("crosspond-rustc-wrapper");
        write_executable(&wrapper, &wrapper_script());
        let output = std::process::Command::new(&wrapper)
            .args(["rustc", "--version"])
            .env_clear()
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "a failed start (already running) must not stop the wrapper: {output:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "start:0\nrun:rustc --version\n",
            "the shim tries the server with idle timeout 0, then runs sccache"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_rustc_wrapper_execs_rustc_unchanged_without_sccache() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let log = dir.path().join("log");
        write_executable(
            &bin.join("rustc"),
            &format!("#!/bin/sh\necho \"rustc:$*\" >> \"{}\"\n", log.display()),
        );
        let wrapper = dir.path().join("crosspond-rustc-wrapper");
        write_executable(&wrapper, &wrapper_script());
        let output = std::process::Command::new(&wrapper)
            .args(["rustc", "--crate-name", "x"])
            .env_clear()
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "rustc:--crate-name x\n",
            "without sccache the shim falls through to the plain compiler"
        );
    }

    #[test]
    fn the_start_script_bridges_the_container_gaps() {
        // Each of these cost real debugging time in the spike; the script is
        // the place they stay fixed.
        assert!(
            START_SCRIPT.contains("SEATD_VTBOUND=0"),
            "a VT-bound seat fails in the client"
        );
        assert!(
            START_SCRIPT.contains("mknod"),
            "/dev/input is never populated"
        );
        assert!(
            START_SCRIPT.contains("/run/udev/data/c"),
            "libinput reads the udev database"
        );
        assert!(
            START_SCRIPT.contains("at-spi-bus-launcher"),
            "apps must publish their trees"
        );
        assert!(
            START_SCRIPT.contains("drm-backend.so"),
            "the scanout is a KMS connector"
        );
    }
}
