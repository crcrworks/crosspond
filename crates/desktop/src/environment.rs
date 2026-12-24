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
//! **Named environment recipes** bundle an image with its install/cache/verify
//! declarations (issue #572), and **named mounts** generalize the fixed
//! `/workspace` share to `ro`/`rw` host mounts plus machine-local scratch.
//!
//! Everything here is configuration and string building: [`Supervisor`] runs it.

use std::collections::BTreeMap;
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
/// Guest root for machine-local scratch (issue #572). Never a host mount: it
/// lives on the disposable guest disk and is discarded with the machine. Each
/// named mount gets its own subdirectory here so two workspaces in one machine
/// never share scratch state.
pub const SCRATCH_ROOT: &str = "/tmp/crosspond-scratch";
/// The compatibility name and guest path for a worktree mount.
pub const WORKTREE_MOUNT_NAME: &str = "worktree";
pub const WORKSPACE_MOUNT: &str = "/workspace";
/// The default environment recipe. A start that names none behaves exactly as
/// it did before recipes existed (issue #572, backward compatibility).
pub const DEFAULT_RECIPE: &str = "base";
/// The built-in dev image recipe: the OS floor plus a pinned Rust/Node
/// toolchain (scripts/desktop/build-image.sh, FLAVOR=dev).
pub const RUST_DEV_IMAGE: &str = "ghcr.io/crcrworks/crosspond-desktop-dev:1-rust1.100.0-node22";
/// The headless bot recipe: an Alpine floor with userspace WireGuard tools.
/// Public packages only; no compositor or a11y floor.
pub const BOT_IMAGE: &str = "alpine:3.25";
pub const BOT_RECIPE: &str = "bot-headless";
pub const BUILTIN_RECIPES: &[&str] = &["base", "rust-dev", "bot-headless"];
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
    ("CROSSPOND_SCRATCH_DIR", SCRATCH_ROOT),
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

/// What a headless command inside the guest is given: no display session or
/// a11y bridge variables, only the machine-local build/scratch basics.
pub const HEADLESS_ENV: &[(&str, &str)] = &[
    ("CARGO_TARGET_DIR", CARGO_TARGET_DIR),
    ("CARGO_INCREMENTAL", "0"),
    ("RUSTC_WRAPPER", RUSTC_WRAPPER),
    ("CROSSPOND_SCRATCH_DIR", SCRATCH_ROOT),
];

/// The environment variable the guest's start script reads: the machine's
/// display size, as `WIDTHxHEIGHT`.
pub const DISPLAY_ENV: &str = "SMOLVM_DISPLAY";
/// The environment variable that serves the display from the host.
pub const VNC_ENV: &str = "SMOLVM_VNC";

/// A machine the person has to build once (see [`ImagePlan`]).
pub const DEFAULT_IMAGE: &str = "ghcr.io/crcrworks/crosspond-desktop:1";

/// How a machine is booted: with the desktop floor and display (`desktop`), or
/// without any display/VNC/compositor/a11y (`headless`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Desktop,
    Headless,
}

impl Profile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Headless => "headless",
        }
    }
}

/// Whether a machine belongs to one bot persistently (`bot`) or is the
/// existing task/chat-scoped disposable machine (`isolated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    #[default]
    Isolated,
    Bot,
}

impl Isolation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::Bot => "bot",
        }
    }
}

/// How a named mount is exposed in the guest: read-only or read-write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MountMode {
    Ro,
    #[default]
    Rw,
}

impl MountMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ro => "ro",
            Self::Rw => "rw",
        }
    }
}

/// A named mount a machine may have (issue #572). `host` names a host folder
/// to share; when it is absent the mount is **machine-local scratch** — a
/// directory created inside the disposable guest, never a host share and gone
/// with the machine. The legacy `worktree` is `{ name: "worktree", host: ...,
/// guest: "/workspace", mode: "rw" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedMount {
    pub name: String,
    /// Absolute path inside the guest.
    pub guest: String,
    /// Host folder to share. Absent means machine-local scratch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default)]
    pub mode: MountMode,
}

impl NamedMount {
    pub fn rw(name: &str, host: &str, guest: &str) -> Self {
        Self {
            name: name.to_owned(),
            guest: guest.to_owned(),
            host: Some(host.to_owned()),
            mode: MountMode::Rw,
        }
    }

    pub fn ro(name: &str, host: &str, guest: &str) -> Self {
        Self {
            name: name.to_owned(),
            guest: guest.to_owned(),
            host: Some(host.to_owned()),
            mode: MountMode::Ro,
        }
    }

    pub fn scratch(name: &str, guest: &str) -> Self {
        Self {
            name: name.to_owned(),
            guest: guest.to_owned(),
            host: None,
            mode: MountMode::Rw,
        }
    }

    pub fn is_scratch(&self) -> bool {
        self.host
            .as_deref()
            .is_none_or(|host| host.trim().is_empty())
    }

    /// Where this named mount's isolated machine-local scratch lives.
    pub fn scratch_dir(&self) -> String {
        format!("{SCRATCH_ROOT}/{}", self.name)
    }
}

/// A shared cache directory a recipe declares (issue #572): the environment
/// variable that points at it and the directory name under [`CACHE_MOUNT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheDecl {
    pub env: String,
    pub dir: String,
}

/// A named environment recipe: what image to boot, what to install into a
/// fresh machine, which shared cache directories it needs, and how to verify
/// the result. Built-ins are `base` and `rust-dev`; `DesktopSettings::recipes`
/// adds or extends the set under new names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvironmentRecipe {
    /// Image to boot; absent keeps `DesktopSettings::image` (the base recipe's
    /// current behavior).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Commands run in the guest on every fresh machine, with the cache mounted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub install: Vec<String>,
    /// Extra cache directories/env vars this recipe needs under `/cache`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache: Vec<CacheDecl>,
    /// Commands run after install; any failure fails the start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verify: Vec<String>,
}

/// The built-in recipes, before any config additions.
pub fn builtin_recipes() -> BTreeMap<String, EnvironmentRecipe> {
    let mut recipes = BTreeMap::new();
    recipes.insert(DEFAULT_RECIPE.to_owned(), EnvironmentRecipe::default());
    recipes.insert(
        "rust-dev".to_owned(),
        EnvironmentRecipe {
            image: Some(RUST_DEV_IMAGE.to_owned()),
            install: Vec::new(),
            cache: Vec::new(),
            verify: vec![
                "rustc --version".to_owned(),
                "cargo --version".to_owned(),
                "node --version".to_owned(),
            ],
        },
    );
    recipes.insert(
        BOT_RECIPE.to_owned(),
        EnvironmentRecipe {
            image: Some(BOT_IMAGE.to_owned()),
            install: vec![
                "apk add --no-cache iproute2 wireguard-tools wireguard-go ca-certificates"
                    .to_owned(),
            ],
            cache: Vec::new(),
            verify: vec!["wg --version".to_owned()],
        },
    );
    recipes
}

/// A recipe resolved for one start: its name, the image it selects and the
/// commands/cache declarations the supervisor applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRecipe {
    pub name: String,
    pub image: String,
    pub install: Vec<String>,
    pub cache: Vec<CacheDecl>,
    pub verify: Vec<String>,
}

impl ResolvedRecipe {
    /// The extra cache environment this recipe declares (the common cache
    /// variables are always exported when a cache is mounted).
    pub fn cache_env(&self) -> Result<Vec<(String, String)>, String> {
        validate_cache_decls(&self.cache)?;
        Ok(self
            .cache
            .iter()
            .map(|decl| {
                (
                    decl.env.clone(),
                    format!("{CACHE_MOUNT}/{}", decl.dir.trim_matches('/')),
                )
            })
            .collect())
    }
}

/// Resolve the recipe for a start: an explicit name wins, then the setting's
/// default, then `base`. Unknown names are refused by name.
pub fn resolve_recipe(
    settings: &DesktopSettings,
    requested: Option<&str>,
) -> Result<ResolvedRecipe, String> {
    resolve_recipe_with_default(settings, requested, DEFAULT_RECIPE)
}

/// [`resolve_recipe`] with a caller-selected fallback: a persistent bot VM
/// defaults to `bot-headless` when neither the request nor settings name one.
pub fn resolve_recipe_with_default(
    settings: &DesktopSettings,
    requested: Option<&str>,
    default_recipe: &str,
) -> Result<ResolvedRecipe, String> {
    settings.validate_recipes()?;
    let explicit = requested.map(str::trim).filter(|name| !name.is_empty());
    let configured = settings.recipe.trim();
    let name = explicit
        .or_else(|| (!configured.is_empty()).then_some(configured))
        .unwrap_or(default_recipe);
    let builtins = builtin_recipes();
    let recipe = builtins
        .get(name)
        .or_else(|| settings.recipes.get(name))
        .cloned()
        .ok_or_else(|| {
            let custom: Vec<&str> = settings.recipes.keys().map(String::as_str).collect();
            format!(
                "`{name}` is not a desktop environment recipe (built-in: {}{})",
                BUILTIN_RECIPES.join(", "),
                if custom.is_empty() {
                    String::new()
                } else {
                    format!("; configured: {}", custom.join(", "))
                }
            )
        })?;
    validate_cache_decls(&recipe.cache)?;
    validate_commands(&recipe.install, "install")?;
    validate_commands(&recipe.verify, "verify")?;
    let image = recipe
        .image
        .as_deref()
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if settings.image.trim().is_empty() {
                DEFAULT_IMAGE.to_owned()
            } else {
                settings.image.clone()
            }
        });
    Ok(ResolvedRecipe {
        name: name.to_owned(),
        image,
        install: recipe.install,
        cache: recipe.cache,
        verify: recipe.verify,
    })
}

fn validate_commands(commands: &[String], field: &str) -> Result<(), String> {
    for command in commands {
        if command.trim().is_empty() {
            return Err(format!("a desktop recipe `{field}` command is empty"));
        }
    }
    Ok(())
}

fn validate_cache_decls(decls: &[CacheDecl]) -> Result<(), String> {
    for decl in decls {
        let env = decl.env.trim();
        let mut chars = env.chars();
        let valid_env = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid_env {
            return Err(format!(
                "`{}` is not a valid cache environment variable name",
                decl.env
            ));
        }
        let dir = decl.dir.trim().trim_matches('/');
        if dir.is_empty()
            || dir
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || decl.dir.trim().starts_with('/')
        {
            return Err(format!(
                "`{}` is not a safe cache directory under {CACHE_MOUNT}",
                decl.dir
            ));
        }
    }
    Ok(())
}

fn valid_mount_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Validate a set of named mounts: unique safe names and guest paths, absolute
/// guest paths, no reserved guest locations, and scratch mounts always rw.
pub fn validate_mounts(mounts: &[NamedMount]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    let mut guests = std::collections::HashSet::new();
    for mount in mounts {
        if !valid_mount_name(&mount.name) {
            return Err(format!(
                "`{}` is not a mount name (use letters, digits, `-`, `_`, `.`, starting with a letter or digit)",
                mount.name
            ));
        }
        if !names.insert(mount.name.as_str()) {
            return Err(format!("two mounts are named `{}`", mount.name));
        }
        let guest = mount.guest.trim();
        let absolute =
            guest.starts_with('/') && guest.split('/').all(|part| part != ".." && part != ".");
        if !absolute {
            return Err(format!(
                "mount `{}` needs an absolute guest path without `.` or `..`: `{}`",
                mount.name, mount.guest
            ));
        }
        let normalized = guest.trim_end_matches('/');
        let reserved = normalized.is_empty()
            || normalized == HELPER_MOUNT
            || normalized.starts_with(&format!("{HELPER_MOUNT}/"))
            || normalized == CACHE_MOUNT
            || normalized.starts_with(&format!("{CACHE_MOUNT}/"))
            || normalized == SCRATCH_ROOT
            || normalized.starts_with(&format!("{SCRATCH_ROOT}/"));
        if reserved {
            return Err(format!(
                "mount `{}` cannot use the reserved guest path `{}`",
                mount.name, mount.guest
            ));
        }
        if !guests.insert(normalized) {
            return Err(format!("two mounts share the guest path `{guest}`"));
        }
        if let Some(host) = mount.host.as_deref() {
            if host.trim().is_empty() {
                return Err(format!(
                    "mount `{}` has an empty host path; omit `host` for machine-local scratch",
                    mount.name
                ));
            }
        } else if mount.mode != MountMode::Rw {
            return Err(format!("scratch mount `{}` must be read-write", mount.name));
        }
    }
    Ok(())
}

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
    /// Default named environment recipe for starts that name none. Empty means
    /// `base`, which is the pre-recipe behavior (issue #572).
    pub recipe: String,
    /// Additional named environment recipes, on top of the built-ins `base`
    /// and `rust-dev`. A custom recipe may not replace a built-in name.
    pub recipes: BTreeMap<String, EnvironmentRecipe>,
    /// Named mounts every machine gets at start. Per-start `mounts` and the
    /// legacy `worktree` are merged in by name.
    pub mounts: Vec<NamedMount>,
    /// How many clean-environment snapshots to keep per recipe (issue #572,
    /// second stage). `2` keeps the current preparation and one predecessor;
    /// `0` turns snapshots off (every machine prepares itself as before).
    pub snapshot_generations: usize,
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
            recipe: String::new(),
            recipes: BTreeMap::new(),
            mounts: Vec::new(),
            snapshot_generations: 2,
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

    /// Check the recipe and mount declarations that do not need the
    /// filesystem (start still validates host paths and checks that they exist).
    pub fn validate(&self) -> Result<(), String> {
        self.validate_recipes()?;
        validate_mounts(&self.mounts)?;
        Ok(())
    }

    fn validate_recipes(&self) -> Result<(), String> {
        for (name, recipe) in &self.recipes {
            if !valid_mount_name(name) {
                return Err(format!(
                    "`{name}` is not a recipe name (use letters, digits, `-`, `_`, `.`, starting with a letter or digit)"
                ));
            }
            if BUILTIN_RECIPES.contains(&name.as_str()) {
                return Err(format!(
                    "`{name}` is a built-in desktop recipe and cannot be redefined; choose another name"
                ));
            }
            if recipe
                .image
                .as_deref()
                .is_some_and(|image| image.trim().is_empty())
            {
                return Err(format!("recipe `{name}` has an empty image"));
            }
            validate_commands(&recipe.install, "install")?;
            validate_commands(&recipe.verify, "verify")?;
            validate_cache_decls(&recipe.cache)?;
        }
        Ok(())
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
    /// Named mounts this launch carries (host-backed and scratch).
    pub mounts: Vec<NamedMount>,
    /// Headless profile: no display/VNC/GPU; the supervisor skips display
    /// probing and readiness is an exec health check.
    pub headless: bool,
    /// Persistent bot VM: a failed start stops but never deletes its disk.
    pub persistent: bool,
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
mkdir -p /tmp/crosspond-cargo-target /tmp/crosspond-scratch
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

/// The guest's headless start script: no compositor, no display, no a11y.
/// Ensures `/dev/net/tun` (the verified userspace WireGuard path needs it),
/// runs persisted start hooks (e.g. bringing a WireGuard config up), and stays
/// alive until the machine stops. With no hooks it boots straight to ready.
pub const HEADLESS_SCRIPT: &str = r#"#!/bin/sh
# Crosspond's headless bot VM start (issue #1098).
set -e
mkdir -p /run/crosspond /tmp/crosspond-scratch
if [ ! -e /dev/net/tun ]; then
  mkdir -p /dev/net
  mknod /dev/net/tun c 10 200 2>/dev/null || true
  chmod 600 /dev/net/tun 2>/dev/null || true
fi
if [ -d /etc/crosspond/start.d ]; then
  for hook in /etc/crosspond/start.d/*.sh; do
    [ -x "$hook" ] || continue
    "$hook" || true
  done
fi
echo "crosspond headless ready"
trap 'exit 0' TERM INT
while :; do
  sleep 3600 &
  wait $! || true
done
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
        let (source_flag, source) = image_source(&settings.image);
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
            mounts: Vec::new(),
            headless: false,
            persistent: false,
        }
    }

    /// The launch shape for a machine restored from a clean-environment
    /// snapshot (issue #572, second stage).
    ///
    /// A live checkpoint fixes its resources, network/GPU devices and workload
    /// command (smolvm refuses to set them on restore), so this shape carries
    /// only the name, the checkpoint, the labels (which replace the builder's)
    /// and the helper mount. The builder captured the operation helper (and
    /// the shared cache when one was mounted); restore relocates those by
    /// logical name, and per-task named mounts are attached live after the
    /// restored machine starts — they were deliberately not in the builder's
    /// checkpoint.
    pub fn restoring(
        name: &str,
        owner: &str,
        helper_dir: &Path,
        engine_id: &str,
        program: &str,
        checkpoint: &Path,
    ) -> Self {
        let args = vec![
            "machine".to_owned(),
            "create".to_owned(),
            "--name".to_owned(),
            name.to_owned(),
            "--from".to_owned(),
            checkpoint.display().to_string(),
            "--label".to_owned(),
            format!("crosspond.engine={engine_id}"),
            "--label".to_owned(),
            format!("crosspond.owner={owner}"),
            "--label".to_owned(),
            "crosspond.desktop=1".to_owned(),
            "--volume".to_owned(),
            format!("{}:{HELPER_MOUNT}:ro", helper_dir.display()),
        ];
        Self {
            name: name.to_owned(),
            program: program.to_owned(),
            args,
            vnc_port: 0,
            mounts: Vec::new(),
            headless: false,
            persistent: false,
        }
    }

    /// Replace the boot image (a resolved recipe's image wins over the
    /// setting's default).
    pub fn set_image(&mut self, image: &str) {
        let (source_flag, source) = image_source(image);
        if let Some(at) = self
            .args
            .iter()
            .position(|arg| arg == "--image" || arg == "--from")
        {
            self.args[at] = source_flag.to_owned();
            self.args[at + 1] = source;
        }
    }

    /// Drop `--gpu` from a create shape. smolvm's portable checkpoint refuses a
    /// machine with Vulkan GPU state ("does not support Vulkan GPU state"); a
    /// clean builder therefore runs on the software-GL floor, which still
    /// drives the virtio-gpu scanout the display is captured from.
    pub fn without_gpu(&mut self) {
        self.args.retain(|arg| arg != "--gpu");
    }

    /// Select the boot profile on a create shape: headless drops `--gpu` and
    /// runs the headless start script instead of the desktop floor.
    pub fn set_profile(&mut self, profile: Profile) {
        self.headless = profile == Profile::Headless;
        if self.headless {
            self.args.retain(|arg| arg != "--gpu");
        }
        let from = if self.headless {
            format!("{HELPER_MOUNT}/start.sh")
        } else {
            format!("{HELPER_MOUNT}/headless.sh")
        };
        let to = if self.headless {
            format!("{HELPER_MOUNT}/headless.sh")
        } else {
            format!("{HELPER_MOUNT}/start.sh")
        };
        for arg in &mut self.args {
            if *arg == from {
                *arg = to.clone();
            }
        }
    }

    /// Mark a create shape as a persistent bot VM: named labels for
    /// rediscovery/reaping and virtio-net for real netdev/egress controls.
    pub fn mark_bot(&mut self, bot_id: &str, recipe: &str) {
        self.persistent = true;
        let at = self
            .args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(self.args.len());
        let labels = vec![
            "--label".to_owned(),
            "crosspond.vm=bot".to_owned(),
            "--label".to_owned(),
            format!("crosspond.bot={bot_id}"),
            "--label".to_owned(),
            "crosspond.persistent=1".to_owned(),
            "--label".to_owned(),
            format!("crosspond.recipe={recipe}"),
        ];
        self.args.splice(at..at, labels);
        if !self.args.iter().any(|arg| arg == "--net-backend") {
            if let Some(net) = self.args.iter().position(|arg| arg == "--net") {
                self.args.splice(
                    net + 1..net + 1,
                    ["--net-backend".to_owned(), "virtio-net".to_owned()],
                );
            }
        }
        let mut i = 0;
        while i + 1 < self.args.len() {
            if self.args[i] == "--label" && self.args[i + 1] == "crosspond.desktop=1" {
                self.args.drain(i..i + 2);
            } else {
                i += 1;
            }
        }
    }

    /// The workload command after `--`, when the shape has one.
    pub fn workload_args(&self) -> Vec<String> {
        self.args
            .iter()
            .skip_while(|arg| arg.as_str() != "--")
            .skip(1)
            .map(|arg| arg.clone())
            .collect()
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
    /// Add a named mount. A host-backed mount becomes a smolvm `--volume` with
    /// its explicit `ro`/`rw` mode; a scratch mount (no host) adds no volume —
    /// it is a directory created inside the disposable guest.
    pub fn mount(&mut self, mount: &NamedMount) {
        if let Some(host) = mount.host.as_deref() {
            let at = self
                .args
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(self.args.len());
            self.args.splice(
                at..at,
                [
                    "--volume".to_owned(),
                    format!("{host}:{}:{}", mount.guest, mount.mode.as_str()),
                ],
            );
        }
        self.mounts.push(mount.clone());
    }

    /// Mount `host` at `guest`, read-write: the legacy worktree share, kept
    /// as a shorthand for an unnamed (worktree) mount.
    pub fn share(&mut self, host: &str, guest: &str) {
        self.mount(&NamedMount::rw(WORKTREE_MOUNT_NAME, host, guest));
    }
}

/// A `.smolmachine` pack or a checkpoint boots with `--from`; a registry
/// reference or a local `docker save` archive boots with `--image`.
fn image_source(image: &str) -> (&'static str, String) {
    if image.ends_with(".smolmachine") || image.ends_with(".smolcheckpoint") {
        ("--from", image.to_owned())
    } else {
        ("--image", image.to_owned())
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
    fn a_default_start_stays_on_the_base_recipe_and_configured_image() {
        let mut settings = DesktopSettings::default();
        settings.image = "example/base:7".into();
        let recipe = resolve_recipe(&settings, None).unwrap();
        assert_eq!(recipe.name, DEFAULT_RECIPE);
        assert_eq!(recipe.image, "example/base:7");
        assert!(recipe.install.is_empty() && recipe.verify.is_empty());
        // A setting that names `base` or a recipe still defaults cleanly when
        // left empty (the backward-compatible path).
        settings.recipe = "rust-dev".into();
        let recipe = resolve_recipe(&settings, None).unwrap();
        assert_eq!(recipe.name, "rust-dev");
        assert_eq!(recipe.image, RUST_DEV_IMAGE);
    }

    #[test]
    fn the_builtin_rust_dev_recipe_selects_the_dev_image_and_verifies_its_tools() {
        let recipe = resolve_recipe(&DesktopSettings::default(), Some("rust-dev")).unwrap();
        assert_eq!(recipe.image, RUST_DEV_IMAGE);
        assert_eq!(
            recipe.verify,
            vec!["rustc --version", "cargo --version", "node --version"]
        );
        assert!(recipe.install.is_empty());
    }

    #[test]
    fn a_configured_recipe_declares_install_cache_and_verify() {
        let mut settings = DesktopSettings::default();
        settings.recipes.insert(
            "python-dev".into(),
            EnvironmentRecipe {
                image: None,
                install: vec!["apk add --no-cache python3".into()],
                cache: vec![CacheDecl {
                    env: "PIP_CACHE_DIR".into(),
                    dir: "pip".into(),
                }],
                verify: vec!["python3 --version".into()],
            },
        );
        settings.validate().unwrap();
        let recipe = resolve_recipe(&settings, Some("python-dev")).unwrap();
        assert_eq!(recipe.name, "python-dev");
        assert_eq!(recipe.install, ["apk add --no-cache python3"]);
        assert_eq!(recipe.verify, ["python3 --version"]);
        assert_eq!(
            recipe.cache_env().unwrap(),
            vec![("PIP_CACHE_DIR".into(), "/cache/pip".into())]
        );
        let unknown = resolve_recipe(&settings, Some("nope")).unwrap_err();
        assert!(
            unknown.contains("not a desktop environment recipe"),
            "{unknown}"
        );
    }

    #[test]
    fn recipes_do_not_redefine_builtins_and_cache_dirs_stay_under_cache() {
        let mut settings = DesktopSettings::default();
        settings
            .recipes
            .insert("base".into(), EnvironmentRecipe::default());
        let err = settings.validate().unwrap_err();
        assert!(err.contains("built-in"), "{err}");

        let mut settings = DesktopSettings::default();
        settings.recipes.insert(
            "escape".into(),
            EnvironmentRecipe {
                cache: vec![CacheDecl {
                    env: "PIP_CACHE_DIR".into(),
                    dir: "../escape".into(),
                }],
                ..Default::default()
            },
        );
        let err = resolve_recipe(&settings, Some("escape")).unwrap_err();
        assert!(err.contains("not a safe cache directory"), "{err}");

        let mut settings = DesktopSettings::default();
        settings.recipes.insert(
            "badenv".into(),
            EnvironmentRecipe {
                cache: vec![CacheDecl {
                    env: "1BAD".into(),
                    dir: "ok".into(),
                }],
                ..Default::default()
            },
        );
        let err = settings.validate().unwrap_err();
        assert!(err.contains("not a valid cache environment"), "{err}");
    }

    #[test]
    fn named_mounts_support_ro_rw_and_machine_local_scratch() {
        let mounts = vec![
            NamedMount::ro("reference", "/host/reference", "/reference"),
            NamedMount::rw("worktree", "/host/worktree", "/workspace"),
            NamedMount::scratch("scratch", "/scratch"),
        ];
        validate_mounts(&mounts).unwrap();
        let mut settings = DesktopSettings::default();
        settings.mounts = mounts.clone();
        let mut spec = LaunchSpec::new("task-a", &settings, Path::new("/h"), "e", "smolvm");
        for mount in &mounts {
            spec.mount(mount);
        }
        let line = spec.args.join(" ");
        assert!(line.contains("/host/reference:/reference:ro"), "{line}");
        assert!(line.contains("/host/worktree:/workspace:rw"), "{line}");
        assert!(
            !line.contains(":/scratch"),
            "a scratch mount is never a host volume: {line}"
        );
        assert_eq!(spec.mounts.len(), 3);
        assert_eq!(
            NamedMount::scratch("scratch", "/scratch").scratch_dir(),
            "/tmp/crosspond-scratch/scratch"
        );
    }

    #[test]
    fn mount_validation_refuses_duplicates_reserved_paths_and_ro_scratch() {
        let dup_name = vec![
            NamedMount::ro("ref", "/a", "/ref"),
            NamedMount::rw("ref", "/b", "/other"),
        ];
        assert!(
            validate_mounts(&dup_name)
                .unwrap_err()
                .contains("two mounts are named")
        );
        let dup_guest = vec![
            NamedMount::ro("a", "/a", "/same"),
            NamedMount::ro("b", "/b", "/same"),
        ];
        assert!(
            validate_mounts(&dup_guest)
                .unwrap_err()
                .contains("share the guest path")
        );
        for reserved in [
            "/",
            "/run/crosspond",
            "/cache",
            "/cache/cargo",
            "/tmp/crosspond-scratch",
        ] {
            let mounts = vec![NamedMount::ro("x", "/host", reserved)];
            let err = validate_mounts(&mounts).unwrap_err();
            assert!(err.contains("reserved guest path"), "{reserved}: {err}");
        }
        let relative = vec![NamedMount::ro("x", "/host", "relative")];
        assert!(
            validate_mounts(&relative)
                .unwrap_err()
                .contains("absolute guest path")
        );
        let mut scratch = NamedMount::scratch("s", "/scratch");
        scratch.mode = MountMode::Ro;
        let err = validate_mounts(&[scratch]).unwrap_err();
        assert!(err.contains("scratch mount"), "{err}");
    }

    #[test]
    fn old_settings_load_with_recipe_defaults_and_new_fields_parse_from_json() {
        let old: DesktopSettings = serde_json::from_str(r#"{"image":"x:1"}"#).unwrap();
        assert_eq!(old.image, "x:1");
        assert!(old.recipe.is_empty());
        assert!(old.recipes.is_empty() && old.mounts.is_empty());
        assert_eq!(old.snapshot_generations, 2);
        let generations: DesktopSettings =
            serde_json::from_str(r#"{"snapshotGenerations": 3}"#).unwrap();
        assert_eq!(generations.snapshot_generations, 3);

        let parsed: DesktopSettings = serde_json::from_str(
            r#"{
              "recipe": "python-dev",
              "recipes": {
                "python-dev": {
                  "install": ["apk add python3"],
                  "cache": [{"env": "PIP_CACHE_DIR", "dir": "pip"}],
                  "verify": ["python3 --version"]
                }
              },
              "mounts": [
                {"name": "reference", "host": "/host/ref", "guest": "/reference", "mode": "ro"},
                {"name": "scratch", "guest": "/scratch"}
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(parsed.recipe, "python-dev");
        assert_eq!(parsed.recipes["python-dev"].install, ["apk add python3"]);
        assert_eq!(parsed.mounts[0].mode, MountMode::Ro);
        assert!(parsed.mounts[1].is_scratch());
        assert_eq!(parsed.mounts[1].mode, MountMode::Rw);
    }

    #[test]
    fn the_headless_script_ensures_tun_runs_hooks_and_has_no_display() {
        for expected in [
            "/dev/net/tun",
            "mknod /dev/net/tun c 10 200",
            "/etc/crosspond/start.d",
            "sleep 3600",
        ] {
            assert!(HEADLESS_SCRIPT.contains(expected), "missing `{expected}`");
        }
        for forbidden in ["weston", "SMOLVM_VNC", "WAYLAND_DISPLAY", "at-spi"] {
            assert!(
                !HEADLESS_SCRIPT.contains(forbidden),
                "headless script must not start the desktop floor: `{forbidden}`"
            );
        }
    }

    #[test]
    fn the_builtin_bot_headless_recipe_installs_userspace_wireguard_only() {
        let recipe =
            resolve_recipe_with_default(&DesktopSettings::default(), None, BOT_RECIPE).unwrap();
        assert_eq!(recipe.name, BOT_RECIPE);
        assert_eq!(recipe.image, BOT_IMAGE);
        let install = recipe.install.join(" ");
        for tool in ["wireguard-go", "wireguard-tools", "iproute2"] {
            assert!(install.contains(tool), "missing {tool}: {install}");
        }
        assert!(
            !install.contains("/etc/wireguard")
                && !install.contains("private")
                && !install.contains("/cache"),
            "the recipe installs only public packages, never secrets or cache paths: {install}"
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
