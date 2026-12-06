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
//! Nothing here mints, revokes or moves a listener: [`DirectSyncStatus`] is a
//! snapshot, and the RPC method that answers it is this device's own
//! ([`zeron_rpc::local_only`]), so a paired peer cannot read the host's
//! bearer through the relay.

use serde::Serialize;

use zeron_sync::direct::DirectServer;

/// What `GetDirectSync` answers: `{enabled, host?, port?, fingerprint?,
/// pairing?, loopback}`. Off, only `enabled: false` and `loopback: false`
/// are said.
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
            .finish()
    }
}

impl DirectSyncStatus {
    /// Off: no listener this runtime serves.
    pub fn off() -> Self {
        Self {
            enabled: false,
            host: None,
            port: None,
            fingerprint: None,
            pairing: None,
            loopback: false,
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
        }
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
        };
        let shown = format!("{status:?}");
        assert!(!shown.contains("fake-token-not-real"), "{shown}");
        assert!(shown.contains("redacted"), "{shown}");
        // The serialized answer is the only place the string is said.
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("fake-token-not-real"), "{json}");
    }
}
