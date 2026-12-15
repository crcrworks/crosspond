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
//! Settings → Devices can also toggle direct sync (issue #626). The explicit
//! choice is kept in `<data dir>/direct-sync.json` (beside `direct-hosts.json`,
//! never among the pairing material under `direct/`), and applies at the next
//! start. An explicit environment setting (`ZERON_DIRECT_SYNC` or
//! `ZERON_DIRECT_SYNC_PORT`) always wins over that choice; with neither set,
//! the current default remains OFF (#625 decides whether that default changes).
//!
//! Nothing here mints, revokes or moves a listener apart from the preference
//! file: [`DirectSyncStatus`] is a snapshot, and the RPC method that answers it
//! is this device's own ([`zeron_rpc::local_only`]), so a paired peer cannot
//! read the host's bearer through the relay.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use zeron_sync::direct::DirectServer;

use crate::{DirectBind, DirectServeConfig};

/// The preference file this device's Settings toggle writes:
/// `<data dir>/direct-sync.json` (explicit ON/OFF only; absent = untouched
/// default). Kept out of `<data dir>/direct/`, which is the pairing material.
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

/// The explicit toggle choice, persisted in `<data dir>/direct-sync.json`.
/// Absent means "no explicit choice", so the current default (OFF) applies.
#[derive(Debug, Clone)]
pub struct DirectSyncSettings {
    path: PathBuf,
    enabled: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredPreference {
    enabled: bool,
}

impl DirectSyncSettings {
    /// Where the explicit choice lives for `data_dir`.
    pub fn path_for(data_dir: &Path) -> PathBuf {
        data_dir.join(PREFERENCE_FILE)
    }

    /// Read the choice. No file = `None` (untouched default). An unreadable or
    /// malformed file is treated as no choice rather than failing assembly.
    pub fn load(data_dir: &Path) -> Self {
        Self::load_at(Self::path_for(data_dir))
    }

    pub fn load_at(path: PathBuf) -> Self {
        let enabled = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<StoredPreference>(&bytes) {
                Ok(stored) => Some(stored.enabled),
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "direct sync: preference file unreadable; treating as no explicit choice"
                    );
                    None
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "direct sync: preference file could not be read; treating as no explicit choice"
                );
                None
            }
        };
        Self { path, enabled }
    }

    /// The explicit choice, if the person has toggled it (`Some(true/false)`).
    pub fn enabled(&self) -> Option<bool> {
        self.enabled
    }

    /// Persist an explicit ON/OFF choice. Written whole beside the file, then
    /// moved into place, so a crash never leaves a half preference.
    pub fn set_enabled(&mut self, enabled: bool) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(&StoredPreference { enabled })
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
        self.enabled = Some(enabled);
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

/// The same listener configuration's non-enable settings (port, host, bind,
/// tailscale discovery), used both when the environment enables direct sync
/// and when a persisted toggle choice does.
pub fn serve_config_defaults() -> DirectServeConfig {
    let port = std::env::var("ZERON_DIRECT_SYNC_PORT")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DirectServeConfig::DEFAULT_PORT);
    let configured_host = std::env::var("ZERON_DIRECT_SYNC_HOST")
        .ok()
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty());
    // Discovery is on unless an operator set the advertised name themselves:
    // that setting means "advertise exactly this", not "also ask Tailscale".
    let discover_tailscale = configured_host.is_none()
        && std::env::var("ZERON_DIRECT_SYNC_TAILSCALE")
            .map(|value| !(value == "0" || value.eq_ignore_ascii_case("false")))
            .unwrap_or(true);
    let mut config = DirectServeConfig::new(port)
        .with_discover_tailscale(discover_tailscale)
        .with_bind(direct_bind_from_env(discover_tailscale));
    if let Some(host) = configured_host {
        config = config.with_host(host);
    }
    config
}

/// `ZERON_DIRECT_SYNC_BIND`: the escape hatch (issue #436 §3). Defaults to the
/// tailnet address when discovery says a tailnet is up, loopback otherwise —
/// never `0.0.0.0`, which a listener that advertises a host name used to take
/// without anyone asking for it.
fn direct_bind_from_env(discover_tailscale: bool) -> DirectBind {
    match std::env::var("ZERON_DIRECT_SYNC_BIND")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .as_deref()
    {
        Some("loopback") => DirectBind::Loopback,
        Some("tailnet") => DirectBind::Tailnet,
        Some("all") | Some("any") => {
            DirectBind::Address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
        }
        Some(address) => match address.parse() {
            Ok(address) => DirectBind::Address(address),
            Err(_) => {
                tracing::warn!(
                    %address,
                    "ZERON_DIRECT_SYNC_BIND is not an IP; listening on loopback"
                );
                DirectBind::Loopback
            }
        },
        None if discover_tailscale && tailnet_is_up() => DirectBind::Tailnet,
        None => DirectBind::Loopback,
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
pub fn resolve_direct_config(
    explicit: Option<&DirectServeConfig>,
    env: EnvDecision,
    preference: Option<bool>,
    role_block: Option<&'static str>,
) -> (Option<DirectServeConfig>, Option<&'static str>) {
    if let Some(config) = explicit {
        return (Some(config.clone()), None);
    }
    match env {
        EnvDecision::Enabled => (Some(serve_config_defaults()), None),
        EnvDecision::Disabled => (None, None),
        EnvDecision::Unset => match preference {
            Some(true) => match role_block {
                Some(reason) => (None, Some(reason)),
                None => (Some(serve_config_defaults()), None),
            },
            Some(false) | None => (None, None),
        },
    }
}

/// What `GetDirectSync` answers: `{enabled, host?, port?, fingerprint?,
/// pairing?, loopback, reason?, preference?, envOverride?}`. Off, only
/// `enabled: false` and `loopback: false` are required; `reason` names why it
/// is off, `preference` is the persisted explicit choice, and `envOverride`
/// is set when the environment decides (and therefore the switch is fixed).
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
    /// The explicit choice persisted from Settings → Devices, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preference: Option<bool>,
    /// The environment's explicit enable/disable decision, when one is set:
    /// it wins over the switch, so the page shows it as fixed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_override: Option<bool>,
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
        };
        let shown = format!("{status:?}");
        assert!(!shown.contains("fake-token-not-real"), "{shown}");
        assert!(shown.contains("redacted"), "{shown}");
        // The serialized answer is the only place the string is said.
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("fake-token-not-real"), "{json}");
    }

    #[test]
    fn an_explicit_choice_round_trips_and_absent_means_no_choice() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = DirectSyncSettings::load(dir.path());
        assert_eq!(prefs.enabled(), None, "default is no explicit choice");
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
        assert_eq!(DirectSyncSettings::load(dir.path()).enabled(), None);
    }

    #[test]
    fn environment_wins_over_the_persisted_choice() {
        let explicit = DirectServeConfig::new(1).with_bind(DirectBind::Loopback);
        // Explicit configuration wins even over an env-disabled decision.
        let (config, reason) =
            resolve_direct_config(Some(&explicit), EnvDecision::Disabled, Some(false), None);
        assert!(config.is_some());
        assert!(reason.is_none());

        // Env ON overrides a persisted OFF.
        let (config, reason) =
            resolve_direct_config(None, EnvDecision::Enabled, Some(false), Some(REASON_VIEWER));
        assert!(config.is_some(), "env on still serves");
        assert!(reason.is_none());

        // Env OFF overrides a persisted ON, including on a viewer.
        let (config, reason) = resolve_direct_config(None, EnvDecision::Disabled, Some(true), None);
        assert!(config.is_none());
        assert!(reason.is_none());

        // Env unset: the persisted choice is what applies, otherwise OFF.
        let (config, _) = resolve_direct_config(None, EnvDecision::Unset, None, None);
        assert!(config.is_none(), "the current default stays OFF");
        let (config, _) = resolve_direct_config(None, EnvDecision::Unset, Some(false), None);
        assert!(config.is_none());
        let (config, _) = resolve_direct_config(None, EnvDecision::Unset, Some(true), None);
        assert!(config.is_some(), "an explicit ON is applied");
    }

    #[test]
    fn a_persisted_on_does_not_make_a_viewer_or_edge_a_host() {
        for (reason, label) in [(REASON_VIEWER, "viewer"), (REASON_EDGE, "edge")] {
            let (config, why) =
                resolve_direct_config(None, EnvDecision::Unset, Some(true), Some(reason));
            assert!(config.is_none(), "{label} stays off");
            assert_eq!(why, Some(reason));
        }
    }

    #[test]
    fn off_with_a_reason_serializes_the_reason_and_port() {
        let status =
            DirectSyncStatus::off_with(Some(REASON_PORT_IN_USE), Some(47821), Some(true), None);
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["enabled"], false);
        assert_eq!(json["reason"], "port_in_use");
        assert_eq!(json["port"], 47821);
        assert_eq!(json["preference"], true);
        assert!(json.get("envOverride").is_none());
        // Plain off says only enabled/loopback, as before.
        let json = serde_json::to_value(DirectSyncStatus::off()).unwrap();
        assert_eq!(json["enabled"], false);
        assert!(json.get("reason").is_none());
        assert!(json.get("preference").is_none());
    }
}
