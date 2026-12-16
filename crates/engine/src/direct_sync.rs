//! Direct sync as this engine serves it (ADR 0038): the read-only view a
//! settings page shows — whether the listener is on, the host and port it
//! advertises, the certificate's pin, and the pairing string a device pastes.
//!
//! The string is a credential. It is the same one
//! `<data dir>/direct/pairing.txt` holds ([`crate::write_pairing_file`]), and
//! the advertised `host` is the one the listener was started with
//! (`ZERON_DIRECT_SYNC_HOST`, else loopback), never a guess made later. This
//! module exists so the one place that assembles the string from live state
//! is the engine, and both frontends ask for it rather than reading the file
//! (or re-deriving the host) themselves.
//!
//! Settings → Devices can also toggle direct sync (issue #626) and choose its
//! connection kind (issue #650): local (no Tailscale: loopback advertise/bind)
//! or Tailscale (MagicDNS advertise, tailnet bind). The explicit choice is
//! kept in `<data dir>/direct-sync.json` (beside `direct-hosts.json`, never
//! among the pairing material under `direct/`), and applies at the next start.
//! An explicit environment setting (`ZERON_DIRECT_SYNC`, `ZERON_DIRECT_SYNC_PORT`,
//! `ZERON_DIRECT_SYNC_HOST`, `ZERON_DIRECT_SYNC_BIND`, or
//! `ZERON_DIRECT_SYNC_TAILSCALE=0`) always wins over that choice; with no
//! enable setting, the current default remains OFF (#625 decides whether that
//! default changes).
//!
//! Nothing here mints, revokes or moves a listener apart from the preference
//! file: [`DirectSyncStatus`] is a snapshot, and the RPC method that answers it
//! is this device's own ([`zeron_rpc::local_only`]), so a paired peer cannot
//! read the host's bearer through the relay.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use zeron_sync::direct::DirectServer;

use crate::{DirectBind, DirectServeConfig};

/// The preference file this device's Settings toggle writes:
/// `<data dir>/direct-sync.json` (explicit ON/OFF and connection kind; absent =
/// untouched default). Kept out of `<data dir>/direct/`, which is the pairing
/// material.
pub const PREFERENCE_FILE: &str = "direct-sync.json";

/// Why the listener is off (a word the UI localizes).
pub const REASON_PORT_IN_USE: &str = "port_in_use";
/// A persisted ON was not applied because this device works through a paired
/// host (it is a viewer, not a host).
pub const REASON_VIEWER: &str = "viewer";
/// A persisted ON was not applied because this runtime uses an edge profile.
pub const REASON_EDGE: &str = "edge";
/// The listener could not start for some reason other than the port already
/// being taken.
pub const REASON_LISTENER_FAILED: &str = "listener_failed";

/// Which address direct sync advertises and where it binds (issue #650 stage 1):
/// `local` does not use Tailscale (loopback advertise, loopback bind); `tailscale`
/// advertises the MagicDNS name and binds the tailnet (falling back to loopback
/// when no tailnet is up). Persisted as `"local"` or `"tailscale"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectSyncKind {
    Local,
    Tailscale,
}

impl DirectSyncKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Tailscale => "tailscale",
        }
    }
}

impl std::fmt::Display for DirectSyncKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DirectSyncKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "tailscale" => Ok(Self::Tailscale),
            other => Err(format!(
                "unknown direct sync kind `{other}` (expected `local` or `tailscale`)"
            )),
        }
    }
}

/// The explicit choices, persisted in `<data dir>/direct-sync.json`. Absent
/// fields mean "no explicit choice", so the current default applies.
#[derive(Debug, Clone)]
pub struct DirectSyncSettings {
    path: PathBuf,
    enabled: Option<bool>,
    kind: Option<DirectSyncKind>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredPreference {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
}

impl DirectSyncSettings {
    /// Where the explicit choice lives for `data_dir`.
    pub fn path_for(data_dir: &Path) -> PathBuf {
        data_dir.join(PREFERENCE_FILE)
    }

    /// Read the choice. No file = `None` (untouched default). An unreadable or
    /// malformed file is treated as no choice rather than failing assembly; a
    /// valid file with an unknown `kind` keeps its `enabled` choice and warns
    /// rather than silently dropping the kind.
    pub fn load(data_dir: &Path) -> Self {
        Self::load_at(Self::path_for(data_dir))
    }

    pub fn load_at(path: PathBuf) -> Self {
        let (enabled, kind) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<StoredPreference>(&bytes) {
                Ok(stored) => {
                    let kind = match stored.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                        None => None,
                        Some(raw) => match raw.parse::<DirectSyncKind>() {
                            Ok(kind) => Some(kind),
                            Err(error) => {
                                tracing::warn!(
                                    path = %path.display(),
                                    %error,
                                    "direct sync: unknown connection kind in preference file; ignoring it"
                                );
                                None
                            }
                        },
                    };
                    (stored.enabled, kind)
                }
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "direct sync: preference file unreadable; treating as no explicit choice"
                    );
                    (None, None)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "direct sync: preference file could not be read; treating as no explicit choice"
                );
                (None, None)
            }
        };
        Self { path, enabled, kind }
    }

    /// The explicit ON/OFF choice, if the person has toggled it.
    pub fn enabled(&self) -> Option<bool> {
        self.enabled
    }

    /// The explicit connection kind, if the person has chosen one.
    pub fn kind(&self) -> Option<DirectSyncKind> {
        self.kind
    }

    /// Persist an explicit ON/OFF choice, keeping any chosen kind. Written
    /// whole beside the file, then moved into place, so a crash never leaves a
    /// half preference.
    pub fn set_enabled(&mut self, enabled: bool) -> std::io::Result<()> {
        let previous = self.enabled;
        self.enabled = Some(enabled);
        if let Err(error) = self.write() {
            self.enabled = previous;
            return Err(error);
        }
        Ok(())
    }

    /// Persist an explicit connection kind, keeping any ON/OFF choice.
    pub fn set_kind(&mut self, kind: DirectSyncKind) -> std::io::Result<()> {
        let previous = self.kind;
        self.kind = Some(kind);
        if let Err(error) = self.write() {
            self.kind = previous;
            return Err(error);
        }
        Ok(())
    }

    fn write(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        let stored = StoredPreference {
            enabled: self.enabled,
            kind: self.kind.map(|kind| kind.as_str().to_owned()),
        };
        let bytes = serde_json::to_vec_pretty(&stored)
            .map_err(|error| std::io::Error::other(format!("{PREFERENCE_FILE}: {error}")))?;
        let temporary = self.path.with_extension(format!(
            "json.tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        if let Err(error) = std::fs::rename(&temporary, &self.path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }
}

/// What the direct-sync environment variables say about enabling:
/// `ZERON_DIRECT_SYNC=0/false` explicitly disables; a non-zero value or an
/// explicit `ZERON_DIRECT_SYNC_PORT` enables; neither is `Unset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvDecision {
    Unset,
    Enabled,
    Disabled,
}

pub fn env_decision() -> EnvDecision {
    match std::env::var("ZERON_DIRECT_SYNC") {
        Ok(value) => {
            if value == "0" || value.eq_ignore_ascii_case("false") {
                EnvDecision::Disabled
            } else {
                EnvDecision::Enabled
            }
        }
        Err(_) => {
            if std::env::var_os("ZERON_DIRECT_SYNC_PORT").is_some() {
                EnvDecision::Enabled
            } else {
                EnvDecision::Unset
            }
        }
    }
}

/// The listener configuration from environment variables alone, when they
/// enable direct sync (ADR 0038): `ZERON_DIRECT_SYNC=1` (or an explicit
/// `ZERON_DIRECT_SYNC_PORT`).
///
/// - `ZERON_DIRECT_SYNC_HOST` is the address a pairing string advertises. Unset
///   with Tailscale up, the host advertises its MagicDNS name; unset with no
///   tailnet, `127.0.0.1` ([`crate::advertise_host`]).
/// - `ZERON_DIRECT_SYNC_BIND` is where it listens, which is independent of the
///   advertised name (issue #436 §3): `tailnet` (the tailnet address plus
///   loopback), `loopback`, or an explicit IP — including `0.0.0.0`, which is
///   an operator's deliberate choice and not a default.
pub fn serve_config_from_env() -> Option<DirectServeConfig> {
    match env_decision() {
        EnvDecision::Enabled => Some(serve_config_defaults()),
        EnvDecision::Disabled | EnvDecision::Unset => None,
    }
}

/// The environment variables that decide direct sync's addressing (issue #650),
/// read once so resolution itself is pure and testable.
#[derive(Debug, Clone, Default)]
struct DirectSyncEnv {
    port: Option<u16>,
    host: Option<String>,
    bind: Option<String>,
    tailscale: Option<String>,
}

fn read_env() -> DirectSyncEnv {
    DirectSyncEnv {
        port: std::env::var("ZERON_DIRECT_SYNC_PORT")
            .ok()
            .and_then(|value| value.trim().parse().ok()),
        host: std::env::var("ZERON_DIRECT_SYNC_HOST")
            .ok()
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty()),
        bind: std::env::var("ZERON_DIRECT_SYNC_BIND")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
        tailscale: std::env::var("ZERON_DIRECT_SYNC_TAILSCALE").ok(),
    }
}

impl DirectSyncEnv {
    /// The explicit `ZERON_DIRECT_SYNC_TAILSCALE` choice, read the way the old
    /// code did: any value other than `0` / `false` turns Tailscale on.
    fn tailscale_choice(&self) -> Option<bool> {
        self.tailscale
            .as_deref()
            .map(|value| !(value == "0" || value.eq_ignore_ascii_case("false")))
    }

    /// The kind the environment fixes: an explicit host or Tailscale-off value
    /// pins local, an explicit Tailscale-on value pins Tailscale.
    fn kind_override(&self) -> Option<DirectSyncKind> {
        if self.host.is_some() {
            return Some(DirectSyncKind::Local);
        }
        self.tailscale_choice().map(|on| {
            if on {
                DirectSyncKind::Tailscale
            } else {
                DirectSyncKind::Local
            }
        })
    }
}

/// The connection kind this start uses: an explicit environment setting wins
/// (`HOST` or `TAILSCALE=0/false` pins local, `TAILSCALE=1/true` pins
/// Tailscale); otherwise the persisted kind applies, and with none the
/// historical auto decision asks Tailscale (which falls back to loopback when
/// no tailnet is up).
fn kind_for(env: &DirectSyncEnv, preference: Option<DirectSyncKind>) -> DirectSyncKind {
    env.kind_override()
        .unwrap_or_else(|| preference.unwrap_or(DirectSyncKind::Tailscale))
}

/// The listener configuration's non-enable settings (port, host, bind,
/// tailscale discovery), used both when the environment enables direct sync
/// and when a persisted toggle choice does.
pub fn serve_config_defaults() -> DirectServeConfig {
    serve_config_defaults_for(None)
}

/// The same listener configuration with a persisted connection kind (issue
/// #650): an explicit environment setting still wins (host, explicit bind,
/// `ZERON_DIRECT_SYNC_TAILSCALE=0`).
pub fn serve_config_defaults_for(kind: Option<DirectSyncKind>) -> DirectServeConfig {
    let env = read_env();
    let kind = kind_for(&env, kind);
    // A local kind never asks Tailscale who this machine is: the tailnet probe
    // is lazy and skipped entirely for Local (and for an explicit bind).
    serve_config_with_kind(&env, kind, tailnet_is_up)
}

#[cfg(test)]
fn serve_config_with(
    env: &DirectSyncEnv,
    preference: Option<DirectSyncKind>,
    tailnet_up: bool,
) -> DirectServeConfig {
    serve_config_with_kind(env, kind_for(env, preference), || tailnet_up)
}

fn serve_config_with_kind(
    env: &DirectSyncEnv,
    kind: DirectSyncKind,
    tailnet_is_up: impl FnOnce() -> bool,
) -> DirectServeConfig {
    let port = env.port.unwrap_or(DirectServeConfig::DEFAULT_PORT);
    let discover_tailscale = kind == DirectSyncKind::Tailscale;
    let bind = match env.bind.as_deref().map(parse_bind) {
        Some(bind) => bind,
        None if discover_tailscale && tailnet_is_up() => DirectBind::Tailnet,
        None => DirectBind::Loopback,
    };
    let mut config = DirectServeConfig::new(port)
        .with_discover_tailscale(discover_tailscale)
        .with_bind(bind);
    if let Some(host) = env.host.clone() {
        config = config.with_host(host);
    }
    config
}

/// The effective connection kind for `config`: `discover_tailscale` on means
/// Tailscale was asked to advertise/bind, off means local.
pub fn kind_of_config(config: &DirectServeConfig) -> DirectSyncKind {
    if config.discover_tailscale {
        DirectSyncKind::Tailscale
    } else {
        DirectSyncKind::Local
    }
}

/// The kind the environment fixes (if any): `ZERON_DIRECT_SYNC_HOST` or
/// `ZERON_DIRECT_SYNC_TAILSCALE=0/false` pins local, `TAILSCALE=1/true` pins
/// Tailscale, so the page's picker follows the environment instead of
/// pretending to change it.
pub fn env_kind_override() -> Option<DirectSyncKind> {
    read_env().kind_override()
}

/// The effective kind for this start even when no listener config was built
/// (direct sync off, a viewer, or a failed bind).
pub fn resolved_kind(preference: Option<DirectSyncKind>) -> DirectSyncKind {
    kind_for(&read_env(), preference)
}

/// `ZERON_DIRECT_SYNC_BIND`: the escape hatch (issue #436 §3). Defaults to the
/// tailnet address when discovery says a tailnet is up, loopback otherwise —
/// never `0.0.0.0`, which a listener that advertises a host name used to take
/// without anyone asking for it.
fn parse_bind(value: &str) -> DirectBind {
    match value {
        "loopback" => DirectBind::Loopback,
        "tailnet" => DirectBind::Tailnet,
        "all" | "any" => {
            DirectBind::Address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
        }
        address => match address.parse() {
            Ok(address) => DirectBind::Address(address),
            Err(_) => {
                tracing::warn!(
                    %address,
                    "ZERON_DIRECT_SYNC_BIND is not an IP; listening on loopback"
                );
                DirectBind::Loopback
            }
        },
    }
}

fn tailnet_is_up() -> bool {
    zeron_sync::tailscale::read_status()
        .map(|status| status.is_running())
        .unwrap_or(false)
}

/// Resolve whether this start serves a direct listener and, when a persisted
/// ON is not applied, why.
///
/// `explicit` is a configuration handed to the engine (the env path in the
/// app, or a test) and always wins. Otherwise the environment's own decision
/// wins over the persisted preference. The preference only ever enables a
/// listener on a host candidate: a device with a paired host (`role_block` =
/// `viewer`) or an edge profile (`edge`) stays a viewer/dialer, not a host.
/// `kind` is the persisted connection kind (issue #650), applied unless an
/// explicit environment setting overrides it.
pub fn resolve_direct_config(
    explicit: Option<&DirectServeConfig>,
    env: EnvDecision,
    preference: Option<bool>,
    kind: Option<DirectSyncKind>,
    role_block: Option<&'static str>,
) -> (Option<DirectServeConfig>, Option<&'static str>) {
    let settings = read_env();
    resolve_direct_config_in(
        explicit,
        env,
        preference,
        kind,
        role_block,
        &settings,
        tailnet_is_up,
    )
}

/// The pure form of [`resolve_direct_config`], taking the environment snapshot
/// and tailnet probe so tests are hermetic rather than reading the process env.
fn resolve_direct_config_in(
    explicit: Option<&DirectServeConfig>,
    env: EnvDecision,
    preference: Option<bool>,
    kind: Option<DirectSyncKind>,
    role_block: Option<&'static str>,
    settings: &DirectSyncEnv,
    tailnet_is_up: impl FnOnce() -> bool,
) -> (Option<DirectServeConfig>, Option<&'static str>) {
    if let Some(config) = explicit {
        return (Some(config.clone()), None);
    }
    match env {
        EnvDecision::Enabled => (
            Some(serve_config_with_kind(
                settings,
                kind_for(settings, kind),
                tailnet_is_up,
            )),
            None,
        ),
        EnvDecision::Disabled => (None, None),
        EnvDecision::Unset => match preference {
            Some(true) => match role_block {
                Some(reason) => (None, Some(reason)),
                None => (
                    Some(serve_config_with_kind(
                        settings,
                        kind_for(settings, kind),
                        tailnet_is_up,
                    )),
                    None,
                ),
            },
            Some(false) | None => (None, None),
        },
    }
}

/// What `GetDirectSync` answers: `{enabled, host?, port?, fingerprint?,
/// pairing?, loopback, reason?, preference?, envOverride?, kind?,
/// preferenceKind?, envKindOverride?}`. Off, only `enabled: false` and
/// `loopback: false` are required; `reason` names why it is off, `preference`
/// is the persisted enable choice, `envOverride` is set when the environment
/// decides enabling, `kind` is the effective connection kind (issue #650),
/// `preferenceKind` the persisted kind, and `envKindOverride` the kind the
/// environment fixes (when one does).
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectSyncStatus {
    pub enabled: bool,
    /// The address the pairing string advertises, as the listener was started
    /// with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Lowercase hex SHA-256 of the host certificate's DER (the string's
    /// `pin`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// The whole `crosspond-sync://host:port?token=…&pin=…`: a credential, and
    /// never logged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairing: Option<String>,
    /// Whether `host` is this machine's own address (or every interface's,
    /// `0.0.0.0`): a phone cannot reach it, so the row that shows it should
    /// say so.
    pub loopback: bool,
    /// Why the listener is off (one of the `REASON_*` words), when there is a
    /// reason to say (issue #626).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The explicit enable choice persisted from Settings → Devices, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preference: Option<bool>,
    /// The environment's explicit enable/disable decision, when one is set:
    /// it wins over the switch, so the page shows it as fixed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_override: Option<bool>,
    /// The effective connection kind for this start (issue #650).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<DirectSyncKind>,
    /// The connection kind persisted from Settings → Devices, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preference_kind: Option<DirectSyncKind>,
    /// Set when the environment pins the kind (host, tailscale=0/false or
    /// tailscale=1/true): the picker follows it and says so rather than
    /// pretending to change it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_kind_override: Option<DirectSyncKind>,
}

impl std::fmt::Debug for DirectSyncStatus {
    /// As [`zeron_sync::direct::Pairing`]: the bearer is left out, so a
    /// diagnostic that prints the status cannot print the credential.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectSyncStatus")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("fingerprint", &self.fingerprint)
            .field("pairing", &self.pairing.as_ref().map(|_| "<redacted>"))
            .field("loopback", &self.loopback)
            .field("reason", &self.reason)
            .field("preference", &self.preference)
            .field("env_override", &self.env_override)
            .field("kind", &self.kind)
            .field("preference_kind", &self.preference_kind)
            .field("env_kind_override", &self.env_kind_override)
            .finish()
    }
}

impl DirectSyncStatus {
    /// Off: no listener this runtime serves, with no further explanation.
    pub fn off() -> Self {
        Self {
            enabled: false,
            host: None,
            port: None,
            fingerprint: None,
            pairing: None,
            loopback: false,
            reason: None,
            preference: None,
            env_override: None,
            kind: None,
            preference_kind: None,
            env_kind_override: None,
        }
    }

    /// Off for a reason (a `REASON_*` word), optionally naming the port that
    /// failed to bind, and carrying the preference/environment context.
    pub fn off_with(
        reason: Option<&str>,
        port: Option<u16>,
        preference: Option<bool>,
        env_override: Option<bool>,
    ) -> Self {
        Self {
            enabled: false,
            host: None,
            port,
            fingerprint: None,
            pairing: None,
            loopback: false,
            reason: reason
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned),
            preference,
            env_override,
            kind: None,
            preference_kind: None,
            env_kind_override: None,
        }
    }

    /// The listener as it is running, paired with the `host` it advertises.
    pub fn from_server(server: &DirectServer, host: &str) -> Self {
        let host = host.trim();
        Self {
            enabled: true,
            host: Some(host.to_owned()),
            port: Some(server.port()),
            fingerprint: Some(server.fingerprint().to_owned()),
            pairing: Some(server.pairing(host).to_string()),
            loopback: is_loopback(host),
            reason: None,
            preference: None,
            env_override: None,
            kind: None,
            preference_kind: None,
            env_kind_override: None,
        }
    }

    pub fn with_preference(mut self, preference: Option<bool>) -> Self {
        self.preference = preference;
        self
    }

    pub fn with_env_override(mut self, env_override: Option<bool>) -> Self {
        self.env_override = env_override;
        self
    }

    pub fn with_kind(mut self, kind: Option<DirectSyncKind>) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_preference_kind(mut self, preference_kind: Option<DirectSyncKind>) -> Self {
        self.preference_kind = preference_kind;
        self
    }

    pub fn with_env_kind_override(
        mut self,
        env_kind_override: Option<DirectSyncKind>,
    ) -> Self {
        self.env_kind_override = env_kind_override;
        self
    }
}

/// Whether `host` names this machine alone (or every interface, `0.0.0.0`):
/// a string built on it reaches nothing a phone can open.
pub fn is_loopback(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "::1" | "localhost" | "0.0.0.0"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_recognised_in_the_forms_people_set() {
        for host in ["127.0.0.1", " localhost ", "[::1]", "::1", "0.0.0.0"] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["mac-studio.tail1234.ts.net", "192.168.1.20", "::2"] {
            assert!(!is_loopback(host), "{host}");
        }
    }

    #[test]
    fn the_status_debug_never_carries_the_bearer() {
        let status = DirectSyncStatus {
            enabled: true,
            host: Some("mac-studio.tail1234.ts.net".into()),
            port: Some(47821),
            fingerprint: Some("a".repeat(64)),
            pairing: Some(
                "crosspond-sync://mac-studio.tail1234.ts.net:47821?token=fake-token-not-real&pin=aa"
                    .into(),
            ),
            loopback: false,
            reason: None,
            preference: Some(true),
            env_override: None,
            kind: Some(DirectSyncKind::Tailscale),
            preference_kind: Some(DirectSyncKind::Tailscale),
            env_kind_override: None,
        };
        let shown = format!("{status:?}");
        assert!(!shown.contains("fake-token-not-real"), "{shown}");
        assert!(shown.contains("redacted"), "{shown}");
        // The serialized answer is the only place the string is said.
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("fake-token-not-real"), "{json}");
        assert!(json.contains("\"kind\":\"tailscale\""), "{json}");
    }

    #[test]
    fn an_explicit_choice_round_trips_and_absent_means_no_choice() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = DirectSyncSettings::load(dir.path());
        assert_eq!(prefs.enabled(), None, "default is no explicit choice");
        assert_eq!(prefs.kind(), None, "default is no explicit kind");
        assert!(!DirectSyncSettings::path_for(dir.path()).exists());

        prefs.set_enabled(true).unwrap();
        assert_eq!(DirectSyncSettings::load(dir.path()).enabled(), Some(true));
        prefs.set_enabled(false).unwrap();
        assert_eq!(DirectSyncSettings::load(dir.path()).enabled(), Some(false));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(DirectSyncSettings::path_for(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        // A malformed file is no choice, not a crash.
        std::fs::write(DirectSyncSettings::path_for(dir.path()), b"not json").unwrap();
        let prefs = DirectSyncSettings::load(dir.path());
        assert_eq!(prefs.enabled(), None);
        assert_eq!(prefs.kind(), None);
    }

    #[test]
    fn the_connection_kind_persists_alongside_enabled_and_rejects_typos() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = DirectSyncSettings::load(dir.path());
        prefs.set_kind(DirectSyncKind::Local).unwrap();
        let loaded = DirectSyncSettings::load(dir.path());
        assert_eq!(loaded.kind(), Some(DirectSyncKind::Local));
        assert_eq!(loaded.enabled(), None, "choosing a kind does not toggle sync");
        prefs.set_enabled(true).unwrap();
        let loaded = DirectSyncSettings::load(dir.path());
        assert_eq!(loaded.enabled(), Some(true));
        assert_eq!(loaded.kind(), Some(DirectSyncKind::Local));
        prefs.set_kind(DirectSyncKind::Tailscale).unwrap();
        let loaded = DirectSyncSettings::load(dir.path());
        assert_eq!(loaded.enabled(), Some(true), "choosing a kind keeps ON");
        assert_eq!(loaded.kind(), Some(DirectSyncKind::Tailscale));

        // A typo in the file is not silently mistaken for a choice; the file's
        // valid enable choice survives and the unknown kind is ignored.
        std::fs::write(
            DirectSyncSettings::path_for(dir.path()),
            br#"{"enabled": true, "kind": "tailnet"}"#,
        )
        .unwrap();
        let loaded = DirectSyncSettings::load(dir.path());
        assert_eq!(loaded.enabled(), Some(true));
        assert_eq!(loaded.kind(), None);
        assert!(DirectSyncKind::from_str("bogus")
            .unwrap_err()
            .contains("expected `local` or `tailscale`"));
    }

    #[test]
    fn local_kind_never_uses_tailscale_and_tailscale_kind_binds_the_tailnet() {
        let no_env = DirectSyncEnv::default();

        // Local ignores a running tailnet: loopback advertise (no host) and
        // loopback bind — and never even probes Tailscale.
        let local = serve_config_with_kind(&no_env, DirectSyncKind::Local, || {
            panic!("local must not ask Tailscale")
        });
        assert_eq!(kind_of_config(&local), DirectSyncKind::Local);
        assert!(!local.discover_tailscale);
        assert_eq!(local.host, None);
        assert_eq!(local.bind, DirectBind::Loopback);

        // Tailscale asks for MagicDNS and binds the tailnet when it is up.
        let tailscale = serve_config_with(&no_env, Some(DirectSyncKind::Tailscale), true);
        assert_eq!(kind_of_config(&tailscale), DirectSyncKind::Tailscale);
        assert!(tailscale.discover_tailscale);
        assert_eq!(tailscale.bind, DirectBind::Tailnet);

        // A tailnet that is down falls back to loopback, not a broken bind.
        let down = serve_config_with(&no_env, Some(DirectSyncKind::Tailscale), false);
        assert_eq!(kind_of_config(&down), DirectSyncKind::Tailscale);
        assert_eq!(down.bind, DirectBind::Loopback);

        // No persisted kind keeps the historical auto decision.
        let auto = serve_config_with(&no_env, None, true);
        assert_eq!(kind_of_config(&auto), DirectSyncKind::Tailscale);
        assert_eq!(auto.bind, DirectBind::Tailnet);
    }

    #[test]
    fn explicit_environment_settings_win_over_the_persisted_kind() {
        let no_env = DirectSyncEnv::default();

        // ZERON_DIRECT_SYNC_HOST decides the advertised host and turns off
        // Tailscale discovery, even when the persisted kind is tailscale.
        let host_env = DirectSyncEnv {
            host: Some("box.example".into()),
            ..no_env.clone()
        };
        let config = serve_config_with(&host_env, Some(DirectSyncKind::Tailscale), true);
        assert_eq!(config.host.as_deref(), Some("box.example"));
        assert!(!config.discover_tailscale);
        assert_eq!(config.bind, DirectBind::Loopback);
        assert_eq!(kind_for(&host_env, Some(DirectSyncKind::Tailscale)), DirectSyncKind::Local);

        // ZERON_DIRECT_SYNC_BIND decides the bind, while the kind still
        // decides advertise/discovery.
        let bind_env = DirectSyncEnv {
            bind: Some("all".into()),
            ..no_env.clone()
        };
        let local = serve_config_with(&bind_env, Some(DirectSyncKind::Local), true);
        assert_eq!(
            local.bind,
            DirectBind::Address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
        );
        assert!(!local.discover_tailscale, "local still does not ask Tailscale");
        let tailscale = serve_config_with(&bind_env, Some(DirectSyncKind::Tailscale), true);
        assert_eq!(
            tailscale.bind,
            DirectBind::Address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
        );
        assert!(tailscale.discover_tailscale);

        // ZERON_DIRECT_SYNC_TAILSCALE=0 wins over a persisted tailscale kind.
        let off_env = DirectSyncEnv {
            tailscale: Some("0".into()),
            ..no_env.clone()
        };
        let config = serve_config_with(&off_env, Some(DirectSyncKind::Tailscale), true);
        assert!(!config.discover_tailscale);
        assert_eq!(config.bind, DirectBind::Loopback);
        assert_eq!(kind_for(&off_env, Some(DirectSyncKind::Tailscale)), DirectSyncKind::Local);
        assert_eq!(off_env.kind_override(), Some(DirectSyncKind::Local));

        // ZERON_DIRECT_SYNC_TAILSCALE=1 / true pins Tailscale even when the
        // persisted kind is local, and is reported as an env override too.
        for value in ["1", "true"] {
            let on_env = DirectSyncEnv {
                tailscale: Some(value.into()),
                ..no_env.clone()
            };
            assert_eq!(on_env.kind_override(), Some(DirectSyncKind::Tailscale), "{value}");
            let config = serve_config_with(&on_env, Some(DirectSyncKind::Local), true);
            assert!(config.discover_tailscale, "{value}");
            assert_eq!(kind_of_config(&config), DirectSyncKind::Tailscale);
            assert_eq!(config.bind, DirectBind::Tailnet);
            assert_eq!(
                kind_for(&on_env, Some(DirectSyncKind::Local)),
                DirectSyncKind::Tailscale
            );
        }
        assert_eq!(no_env.kind_override(), None);
        assert_eq!(host_env.kind_override(), Some(DirectSyncKind::Local));
    }

    #[test]
    fn environment_wins_over_the_persisted_choice() {
        let no_env = DirectSyncEnv::default();
        let explicit = DirectServeConfig::new(1).with_bind(DirectBind::Loopback);
        // Explicit configuration wins even over an env-disabled decision.
        let (config, reason) = resolve_direct_config_in(
            Some(&explicit),
            EnvDecision::Disabled,
            Some(false),
            None,
            None,
            &no_env,
            || true,
        );
        assert!(config.is_some());
        assert!(reason.is_none());

        // Env ON overrides a persisted OFF.
        let (config, reason) = resolve_direct_config_in(
            None,
            EnvDecision::Enabled,
            Some(false),
            Some(DirectSyncKind::Local),
            Some(REASON_VIEWER),
            &no_env,
            || true,
        );
        assert!(config.is_some(), "env on still serves");
        assert!(reason.is_none());
        assert_eq!(
            config.map(|config| kind_of_config(&config)),
            Some(DirectSyncKind::Local),
            "an env-enabled host still honors the persisted kind"
        );

        // Env OFF overrides a persisted ON, including on a viewer.
        let (config, reason) = resolve_direct_config_in(
            None,
            EnvDecision::Disabled,
            Some(true),
            None,
            None,
            &no_env,
            || true,
        );
        assert!(config.is_none());
        assert!(reason.is_none());

        // Env unset: the persisted choice is what applies, otherwise OFF.
        let (config, _) = resolve_direct_config_in(
            None,
            EnvDecision::Unset,
            None,
            None,
            None,
            &no_env,
            || true,
        );
        assert!(config.is_none(), "the current default stays OFF");
        let (config, _) = resolve_direct_config_in(
            None,
            EnvDecision::Unset,
            Some(false),
            None,
            None,
            &no_env,
            || true,
        );
        assert!(config.is_none());
        let (config, _) = resolve_direct_config_in(
            None,
            EnvDecision::Unset,
            Some(true),
            Some(DirectSyncKind::Local),
            None,
            &no_env,
            || true,
        );
        assert!(config.is_some(), "an explicit ON is applied");
        let config = config.unwrap();
        assert!(!config.discover_tailscale);
        assert_eq!(config.bind, DirectBind::Loopback);
    }

    #[test]
    fn a_persisted_on_does_not_make_a_viewer_or_edge_a_host() {
        let no_env = DirectSyncEnv::default();
        for (reason, label) in [(REASON_VIEWER, "viewer"), (REASON_EDGE, "edge")] {
            let (config, why) = resolve_direct_config_in(
                None,
                EnvDecision::Unset,
                Some(true),
                Some(DirectSyncKind::Tailscale),
                Some(reason),
                &no_env,
                || true,
            );
            assert!(config.is_none(), "{label} stays off");
            assert_eq!(why, Some(reason));
        }
    }

    #[test]
    fn off_with_a_reason_serializes_the_reason_and_port() {
        let status =
            DirectSyncStatus::off_with(Some(REASON_PORT_IN_USE), Some(47821), Some(true), None)
                .with_kind(Some(DirectSyncKind::Local))
                .with_preference_kind(Some(DirectSyncKind::Local));
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["enabled"], false);
        assert_eq!(json["reason"], "port_in_use");
        assert_eq!(json["port"], 47821);
        assert_eq!(json["preference"], true);
        assert_eq!(json["kind"], "local");
        assert_eq!(json["preferenceKind"], "local");
        assert!(json.get("envOverride").is_none());
        // Plain off says only enabled/loopback, as before.
        let json = serde_json::to_value(DirectSyncStatus::off()).unwrap();
        assert_eq!(json["enabled"], false);
        assert!(json.get("reason").is_none());
        assert!(json.get("preference").is_none());
    }
}
