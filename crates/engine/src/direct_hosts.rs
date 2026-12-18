//! The hosts this machine can see on its tailnet, and what a pasted pairing
//! string claims (ADR 0077, ADR 0081, issue #436 §2 and §4).
//!
//! - **`ScanDirectHosts`** — every online, host-capable peer that answers
//!   `/healthz` as a Crosspond host. Discovery only *lists*; pairing is still
//!   one decision by a person, because the bearer is not discoverable.
//! - **`ValidateDirectPairing {pairing}`** — what a pasted
//!   `crosspond-sync://host:port?token=…&pin=…` names: the address, the
//!   machine name it carries (or the one the host's `/healthz` answers), and
//!   whether a Crosspond host with that certificate answers now.
//!
//! Both live in the engine rather than in a screen: the engine owns a Tokio
//! runtime and reads the tailnet already, and an interface must never shell
//! out to `tailscale` or build its own pinned HTTP client. Neither mints,
//! revokes or stores anything, and neither says the string back — it is a
//! credential.

use serde_json::{Value, json};

use zeron_rpc::{RpcError, RpcReply};

/// A peer's `/healthz` answer, as a host serves it (issue #436 §2):
/// unauthenticated, naming the product and the machine, never a secret.
#[derive(serde::Deserialize)]
struct Health {
    #[serde(default)]
    product: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    port: u16,
    /// Whether it takes pairing asks (issue #436 §3): without this a device
    /// has to paste a string.
    #[serde(default)]
    pairing: bool,
    /// The pin it publishes (issue #436 phase 3). Public by construction —
    /// every pairing string prints it — and what a device asks to be paired
    /// over instead of copying a string. Empty from an older host.
    #[serde(default)]
    fingerprint: String,
}

/// What one sweep may spend on one candidate: a peer that is not a host must
/// not hold the sweep (the same budget `zeron_sync::tailscale` gives it).
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// `ScanDirectHosts {}` → `{hosts, provider}`.
///
/// `provider` says whether there was anything to sweep: `"tailscale"` when the
/// daemon answered, `"none"` when there is no CLI, no tailnet, or a daemon
/// that is logged out. A sweep with no provider is an empty list, not an
/// error: a manual URL is still a way in.
pub(crate) async fn scan_hosts() -> Result<RpcReply, RpcError> {
    let provider = match zeron_sync::tailscale::read_status() {
        Ok(status) if status.is_running() => "tailscale",
        _ => "none",
    };
    if provider == "none" {
        return RpcReply::value(&json!({ "hosts": [], "provider": provider }));
    }
    let status = zeron_sync::tailscale::read_status().expect("read once above");
    let probes = status.host_candidates().into_iter().map(|peer| {
        let dial = peer.dial_host();
        let platform = peer.os.clone();
        let fallback = peer.display_name();
        async move {
            if dial.is_empty() {
                return None;
            }
            let default_port = zeron_sync::direct::pairing::DEFAULT_PORT;
            let health = probe_health(&dial, default_port).await?;
            let port = if health.port == 0 {
                default_port
            } else {
                health.port
            };
            let name = if health.name.trim().is_empty() {
                fallback
            } else {
                health.name
            };
            let fingerprint = health.fingerprint.trim().to_ascii_lowercase();
            let mut row = json!({
                "name": name,
                "host": dial,
                "port": port,
                "platform": platform,
                "url": format!("https://{dial}:{port}"),
                // Whether it takes pairing asks at all, and the pin to ask
                // over: a row with a pin can pair without a pasted string.
                "pairing": health.pairing,
            });
            if fingerprint.len() == 64 {
                row["fingerprint"] = Value::from(fingerprint);
            }
            Some(row)
        }
    });
    let mut hosts: Vec<Value> = futures::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect();
    hosts.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["name"].as_str().unwrap_or_default())
    });
    RpcReply::value(&json!({ "hosts": hosts, "provider": provider }))
}

/// `ValidateDirectPairing {pairing}` → `{host, port, name, url, reachable,
/// problem?}`.
///
/// The string is a credential, so nothing here keeps it or says it back: the
/// answer names the host, its address, and whether it answers *now*, which is
/// what a paste sheet needs to say before a device stores anything.
pub(crate) async fn validate_pairing(params: Value) -> Result<RpcReply, RpcError> {
    let text = params
        .get("pairing")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            RpcError::BadParams("ValidateDirectPairing needs a pairing string".into())
        })?;
    let paired = zeron_sync::direct::Pairing::parse(text)
        .map_err(|error| RpcError::BadParams(error.to_string()))?;
    // The pin is public (it rides every pairing string), so an
    // unauthenticated `/healthz` says whether a Crosspond host at this
    // certificate answers — without handing the bearer anywhere. The read is
    // pinned: a host answering with another certificate is a mistyped string,
    // and saying so now beats a workspace that never fills.
    let health = probe_health_pinned(&paired).await;
    let reachable = health.is_some();
    let name = paired
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            health
                .as_ref()
                .map(|health| health.name.trim().to_owned())
                .filter(|name| !name.is_empty())
        });
    let mut answer = json!({
        "host": paired.host,
        "port": paired.port,
        "name": name,
        "url": paired.base_url(),
        "reachable": reachable,
    });
    if !reachable {
        answer["problem"] = Value::from("unreachable");
    }
    RpcReply::value(&answer)
}

/// Whether the host a pairing string names answers now, read through the
/// string's own pin (`AddDirectHost` records "last reached" with it).
pub(crate) async fn probe_pinned(paired: &zeron_sync::direct::Pairing) -> bool {
    probe_health_pinned(paired).await.is_some()
}

/// [`probe_pinned`] with the caller's own budget: a spawn checks the target
/// within [`zeron_proto::spawn::SPAWN_PROBE_TIMEOUT`], so an offline peer
/// refuses while the bot can still choose another device.
pub(crate) async fn probe_pinned_within(
    paired: &zeron_sync::direct::Pairing,
    timeout: std::time::Duration,
) -> bool {
    let Ok(client) = zeron_sync::direct::pinned_http_client(&paired.fingerprint) else {
        return false;
    };
    health_of(&client, &paired.host, paired.port, timeout)
        .await
        .is_some()
}

/// The host's own identity over an authenticated, pinned link
/// (`GET /direct/self`): its engine device id, name and platform. This is
/// what lets the host book key a peer by the device a spawn names
/// (ADR 0084 §1). An older host has no such route, so this is `None`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelfIdentity {
    pub device_id: String,
    /// The host engine's own device id even when the bearer is the host's
    /// viewer pairing (whose `device_id` answer is `host`).
    #[serde(default)]
    pub host_device_id: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
}

pub(crate) async fn direct_self(paired: &zeron_sync::direct::Pairing) -> Option<SelfIdentity> {
    let client = zeron_sync::direct::pinned_http_client(&paired.fingerprint).ok()?;
    let reply = client
        .get(format!("{}/direct/self", paired.base_url()))
        .bearer_auth(&paired.token)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !reply.status().is_success() {
        return None;
    }
    let identity: SelfIdentity = reply.json().await.ok()?;
    (!identity.device_id.trim().is_empty()).then_some(identity)
}

/// [`probe_health`] through the pin a pairing string carries: only the host
/// that serves *this* certificate is the one the string names.
async fn probe_health_pinned(paired: &zeron_sync::direct::Pairing) -> Option<Health> {
    let client = zeron_sync::direct::pinned_http_client(&paired.fingerprint).ok()?;
    health_of(&client, &paired.host, paired.port, PROBE_TIMEOUT).await
}

/// Ask one `host:port` whether it is a Crosspond host, trusting any
/// certificate (a sweep has no pin yet: that is what discovery is for). Every
/// failure — nothing listening, no TLS, another product, a bare `ok` — is "not
/// a host this sweep can see", never an error.
async fn probe_health(host: &str, port: u16) -> Option<Health> {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(PROBE_TIMEOUT)
        .build()
        .ok()?;
    health_of(&client, host, port, PROBE_TIMEOUT).await
}

/// One `/healthz` read with `client`, as a Crosspond host's identity.
async fn health_of(
    client: &reqwest::Client,
    host: &str,
    port: u16,
    timeout: std::time::Duration,
) -> Option<Health> {
    let reply = client
        .get(format!("https://{host}:{port}/healthz"))
        .timeout(timeout)
        .send()
        .await
        .ok()?;
    if !reply.status().is_success() {
        return None;
    }
    let health: Health = reply.json().await.ok()?;
    health
        .product
        .eq_ignore_ascii_case("crosspond")
        .then_some(health)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_health_answer_is_a_host_only_when_it_says_crosspond() {
        let ours: Health =
            serde_json::from_str(r#"{"product":"crosspond","name":"Mac Studio","port":47821}"#)
                .unwrap();
        assert!(ours.product.eq_ignore_ascii_case("crosspond"));
        assert_eq!(ours.name, "Mac Studio");
        // An older Crosspond's bare `ok`, or another listener's copy, is not
        // a host: the product is what makes the answer an answer.
        let old: Result<Health, _> = serde_json::from_str(r#""ok""#);
        assert!(old.is_err());
        let other: Health = serde_json::from_str(r#"{"product":"something-else"}"#).unwrap();
        assert!(!other.product.eq_ignore_ascii_case("crosspond"));
    }

    #[tokio::test]
    async fn a_string_that_is_not_a_pairing_is_refused_by_name() {
        let Err(error) = validate_pairing(json!({ "pairing": "https://example.com" })).await else {
            panic!("not a pairing string must be refused");
        };
        assert!(matches!(error, RpcError::BadParams(_)), "{error:?}");
        let Err(missing) = validate_pairing(json!({})).await else {
            panic!("no string must be refused");
        };
        assert!(matches!(missing, RpcError::BadParams(_)), "{missing:?}");
    }
}
