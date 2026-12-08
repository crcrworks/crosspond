//! Pairing with a host by string (ADR 0038): the one string the host prints,
//! taken apart, and the check a device makes before it keeps it.
//!
//! `crosspond-sync://host:port?token=<hex>&pin=<sha256 hex>` carries the whole
//! credential: where the host listens, the bearer it minted, and the
//! certificate it serves (the pin). A platform stores the pieces in its
//! keychain; [`PairedHost::parse`] is the only parser, so a phone and the
//! client cannot disagree about what a pairing string means.

use std::time::Duration;

use reqwest::StatusCode;

use crate::config::DIRECT_ORG;
use crate::error::{ClientError, Result};

/// A pairing string, taken apart for a platform that keeps the pieces
/// (Keychain / Keystore) rather than the string itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedHost {
    /// Host name or address as the string names it (`mac-studio.tailnet.ts.net`).
    pub host: String,
    pub port: u16,
    /// `https://host:port` — the base URL this host is dialed at, which is
    /// also the client's `edge_url` when it connects to this host.
    pub url: String,
    /// The bearer the host minted (`token=`).
    pub token: String,
    /// Lowercase hex SHA-256 of the host's certificate (`pin=`).
    pub fingerprint: String,
    /// The host's machine name, when the string carried one (`name=`): the
    /// same name the host's own screen and its device row use (issue #436 §4).
    pub name: Option<String>,
}

/// Whole-request budget for one probe: a phone on the wrong network should
/// say so, not spin.
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

impl PairedHost {
    pub fn parse(text: &str) -> Result<Self> {
        let pairing = zeron_sync::direct::Pairing::parse(text)
            .map_err(ClientError::InvalidArgument)?;
        Ok(Self {
            url: pairing.base_url(),
            host: pairing.host,
            port: pairing.port,
            token: pairing.token,
            fingerprint: pairing.fingerprint,
            name: pairing.name,
        })
    }

    /// The name a device list shows for this host: the pairing string's
    /// `name=`, else the dialled host (MagicDNS or address).
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.host)
    }

    /// Dial the host once and prove what the string claims: the certificate
    /// matches the pin, and the host takes this token.
    ///
    /// A phone runs this before it stores a pairing, so a mistyped pin or a
    /// token the host has revoked is a message on the paste sheet instead of
    /// a workspace that never fills. `Ok` says the host answers *now*; the
    /// client connects on its own afterwards, and reconnects as the path
    /// changes.
    ///
    /// The request runs on [`crate::runtime`], not on whoever polls this future
    /// (issue #215): a platform hands the exported future to Swift concurrency
    /// or Kotlin coroutines, and `reqwest`'s timers and DNS resolution ask the
    /// ambient `Handle::current()` — which panics "there is no reactor running"
    /// on a thread that never entered a runtime. Like the `auth` helpers, the
    /// caller only awaits the join, so the future is executor-agnostic.
    pub async fn probe(&self) -> Result<()> {
        let paired = self.clone();
        crate::runtime::run(async move { paired.probe_on_the_runtime().await })
            .await
    }

    async fn probe_on_the_runtime(&self) -> Result<()> {
        let http = zeron_sync::direct::pinned_http_client(&self.fingerprint)
            .map_err(ClientError::InvalidArgument)?;
        let base = self.url.trim_end_matches('/');
        // Unauthenticated liveness first: a pin that does not match fails the
        // handshake here, and is named as the pairing problem it is.
        http.get(format!("{base}/healthz"))
            .timeout(PROBE_TIMEOUT)
            .send()
            .await
            .map_err(|err| self.transport_error(err))?;
        // Then the token, on an authenticated read (the registry's rows).
        let reply = http
            .get(format!("{base}/registry/{DIRECT_ORG}/rows?since=0"))
            .bearer_auth(&self.token)
            .timeout(PROBE_TIMEOUT)
            .send()
            .await
            .map_err(|err| self.transport_error(err))?;
        match reply.status() {
            StatusCode::OK => Ok(()),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(ClientError::Auth(
                "the host rejected this pairing token — pair again".into(),
            )),
            status => Err(ClientError::Network(format!(
                "the host answered {status}"
            ))),
        }
    }

    /// A failed request: the pinned handshake rejecting the certificate says
    /// which half of the pairing is wrong, everything else is reachability.
    fn transport_error(&self, err: reqwest::Error) -> ClientError {
        if certificate_error(&err) {
            ClientError::Auth(
                "this host's certificate does not match the pin in the pairing string".into(),
            )
        } else {
            ClientError::Network(format!("couldn't reach the host: {err}"))
        }
    }
}

/// Whether a request failed because the certificate did not verify (our pin
/// mismatch, or any other trust failure) rather than because nothing answered.
fn certificate_error(err: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(error) = source {
        if error.to_string().to_ascii_lowercase().contains("certificate") {
            return true;
        }
        source = error.source();
    }
    false
}
