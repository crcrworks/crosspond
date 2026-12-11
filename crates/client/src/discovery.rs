//! Discovery: which devices on this tailnet are Crosspond hosts (issue #436
//! §2)?
//!
//! A discovery provider supplies one thing — a `host:port` — and the
//! transport below it is unchanged: the same pairing string, the same pinned
//! certificate, the same bearer. Tailscale is the first provider; it reads
//! `tailscale status --json` (never a socket of its own), asks each online
//! peer's `/healthz` whether it is a Crosspond host, and lists what answered.
//!
//! Asking is not pairing. A discovery sweep names a host; a person still
//! approves pairing once (the `/healthz` answer carries no bearer, and the
//! host's `direct/pairing.txt` is 0600 on the host). Afterwards the device
//! reconnects on its own with the bearer it was given.
//!
//! Nothing here fails a caller: no CLI, a logged-out daemon, a peer that
//! times out — all mean "not a host this sweep can see".

use std::time::Duration;

use crate::error::{ClientError, Result};

/// A device on the tailnet that answered as a Crosspond host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredHost {
    /// The host's machine name — the same `local_device_name` its own screen
    /// and pairing string use (issue #436 §4).
    pub name: String,
    /// The address to dial: MagicDNS when the tailnet has it, else the
    /// address or host name the daemon reported.
    pub host: String,
    pub port: u16,
    /// The OS the daemon reported (`macOS`, `linux`, `windows`, …), so a list
    /// can say what kind of machine it is.
    pub platform: Option<String>,
    /// `https://host:port`.
    pub url: String,
    /// The pin from the host's `/healthz` (issue #436 phase 3), when it
    /// published one. A pin is public — every pairing string prints it — and
    /// with it a device can ask the host to pair over a pinned connection
    /// ([`crate::request_pairing`]) instead of asking a person to copy a
    /// string. `None` for an older host: that one still pairs by string.
    pub fingerprint: Option<String>,
}

impl DiscoveredHost {
    /// The pairing string this host would hand out, once a person approved
    /// this device: discovery knows the address and the pin is learned from
    /// the host's own answer, but the bearer only comes from approval.
    ///
    /// So what a device has after discovery is enough to *ask* to be paired
    /// (the host's `/direct/pair-requests`), not to sync.
    pub fn pairing_url(&self) -> String {
        self.url.clone()
    }
}

/// Whole-sweep budget: a phone sweeping a dozen peers should not feel it.
pub const SWEEP_TIMEOUT: Duration = Duration::from_secs(20);

/// Ask every host-capable online peer whether it is a Crosspond host, keeping
/// the ones that answer with a product identity.
///
/// Peers are probed concurrently, each bounded by
/// [`zeron_sync::tailscale::PROBE_TIMEOUT`]; the sweep returns what answered.
/// A peer that is not a host (no listener, a different product, an old
/// Crosspond answering bare `ok`) is simply not on the list.
pub async fn discover_hosts() -> Vec<DiscoveredHost> {
    let status = match zeron_sync::tailscale::read_status() {
        Ok(status) if status.is_running() => status,
        // No CLI (a phone), no daemon, or a daemon that is not running: no
        // provider, not an error. Other dial paths keep working.
        _ => return Vec::new(),
    };
    let peers: Vec<_> = status.host_candidates().into_iter().cloned().collect();
    let probes = peers.into_iter().map(|peer| async move {
        let host = peer.dial_host();
        if host.is_empty() {
            return None;
        }
        let identity = probe_identity(&host, zeron_sync::direct::pairing::DEFAULT_PORT).await?;
        let port = if identity.port == 0 {
            zeron_sync::direct::pairing::DEFAULT_PORT
        } else {
            identity.port
        };
        Some(DiscoveredHost {
            name: if identity.name.trim().is_empty() {
                peer.display_name()
            } else {
                identity.name
            },
            host: host.clone(),
            port,
            platform: peer.os.clone(),
            url: format!("https://{host}:{port}"),
            // A host that published no pin (or a malformed one) has none: the
            // device pairs with its string instead. A pin is 64 hex chars.
            fingerprint: Some(identity.fingerprint.trim().to_ascii_lowercase())
                .filter(|pin| pin.len() == 64),
        })
    });
    let results = futures::future::join_all(probes).await;
    let mut hosts: Vec<DiscoveredHost> = results.into_iter().flatten().collect();
    hosts.sort_by(|a, b| a.name.cmp(&b.name));
    hosts
}

/// The `/healthz` identity of `host:port`, when it is a Crosspond host.
///
/// Runs on the client runtime (see [`crate::runtime`]): a platform may poll
/// this from a Swift task or a Kotlin coroutine that never entered a Tokio
/// runtime.
pub async fn probe_identity(
    host: &str,
    port: u16,
) -> Option<zeron_sync::tailscale::HostIdentity> {
    let host = host.to_owned();
    // A probe's failures are all "not a host we can see"; the sweep keeps
    // going either way.
    crate::runtime::run(async move { identify_host(&host, port).await })
        .await
        .ok()
        .flatten()
}

/// Probe one `host:port` for a Crosspond identity, with no runtime surprises
/// (the caller may poll this from Swift/Kotlin, as [`crate::PairedHost::probe`]
/// is).
pub async fn identify_host(
    host: &str,
    port: u16,
) -> Result<Option<zeron_sync::tailscale::HostIdentity>> {
    let url = format!("https://{host}:{port}/healthz");
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(zeron_sync::tailscale::PROBE_TIMEOUT)
        .build()
        .map_err(|error| ClientError::Network(error.to_string()))?;
    let reply = match client.get(url).send().await {
        Ok(reply) => reply,
        // Nothing listening, or a TLS failure: not a host this probe can see.
        Err(_) => return Ok(None),
    };
    if !reply.status().is_success() {
        return Ok(None);
    }
    let body = reply
        .bytes()
        .await
        .map_err(|error| ClientError::Network(error.to_string()))?;
    Ok(zeron_sync::tailscale::HostIdentity::from_json(&body))
}
