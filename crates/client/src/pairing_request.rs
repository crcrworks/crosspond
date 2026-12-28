//! Asking a host to pair, and collecting the bearer a person approved (issue
//! #436 §2 and §3, ADR 0077).
//!
//! A device that found a host ([`crate::discovery`]) has no bearer yet — the
//! host's `direct/pairing.txt` is 0600 on the host, and a sweep carries no
//! secret. So pairing without a pasted string is one conversation with
//! `POST /direct/pair-requests`:
//!
//! 1. Ask, naming this device. The host answers `202` with an ask id and a
//!    secret only this connection was given.
//! 2. Poll with that secret every few seconds until a person at the host
//!    approves it (the answer is the minted bearer) or refuses it.
//! 3. The answer becomes an ordinary [`crate::PairedHost`] — the same struct
//!    a pasted string parses into, so storing and dialing below this point are
//!    one path.
//!
//! Polling is what makes the host's click safe: only a device that keeps
//! coming back is there to take a bearer, so a row whose asker left mints
//! nothing (ADR 0077). The budget here is the device's, and it is the host's
//! own number ([`PAIR_APPROVAL_WAIT`]).
//!
//! The request itself is unauthenticated, so it is *pinned*: the pin is
//! public (it rides every pairing string and the host's `/healthz`), and a
//! discovery sweep learns it there. A device that already knows a pin (a
//! re-pair after a revoke) passes it instead.

use std::time::Duration;

use serde_json::{Value, json};

use crate::error::{ClientError, Result};
use crate::pairing::PairedHost;

/// How long a device keeps asking before it gives up on a person: the host's
/// own budget, so the two sides agree (ADR 0077).
pub const PAIR_APPROVAL_WAIT: Duration = zeron_sync::direct::server::PAIR_APPROVAL_WAIT;

/// How long between polls. A host stops approving an ask nobody has come back
/// for in [`zeron_sync::direct::server::PAIR_ASK_FRESH`], so a poll sits well
/// inside it; a few seconds is also what a person's approval wait feels like.
pub const PAIR_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// One device's ask, as the host answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairAsk {
    /// A person approved it: the host's row for this device, and the bearer
    /// it minted. [`PairAsk::paired`] is the pairing to keep.
    Approved {
        /// The host's device id for this device (its own row key there).
        device_id: String,
        token: String,
    },
    /// Refused by a person at the host, or the host is not taking askers.
    Refused,
    /// Nobody answered before the device's budget ran out. The host mints
    /// nothing for an ask that stopped polling, so this is not an error: the
    /// device may ask again.
    TimedOut,
}

/// Ask `host:port` to pair this device, polling until a person at the host
/// answers or [`PAIR_APPROVAL_WAIT`] runs out.
///
/// `fingerprint` is the host's certificate pin — from a pairing string, or
/// from the `/healthz` answer a sweep read. `name` is what the person at the
/// host sees in **Settings → Devices** (`Wing's iPhone`), and `platform` is
/// this device's OS (`ios` / `android`).
pub async fn request_pairing(
    host: &str,
    port: u16,
    fingerprint: &str,
    name: &str,
    platform: Option<&str>,
) -> Result<PairAsk> {
    request_pairing_as(host, port, fingerprint, name, platform, "viewer", None).await
}

/// Ask `host:port` to enroll this engine as a peer (ADR 0084 §1, issue #1200):
/// the ask carries this engine's own device id and `role: "peer"`, so the host
/// records it as an engine peer in its `HostBook::peer_pairing` once a person
/// approves it.
pub async fn request_peer_pairing(
    host: &str,
    port: u16,
    fingerprint: &str,
    name: &str,
    platform: Option<&str>,
    device_id: &str,
) -> Result<PairAsk> {
    request_pairing_as(host, port, fingerprint, name, platform, "peer", Some(device_id)).await
}

async fn request_pairing_as(
    host: &str,
    port: u16,
    fingerprint: &str,
    name: &str,
    platform: Option<&str>,
    role: &str,
    device_id: Option<&str>,
) -> Result<PairAsk> {
    let host = host.trim().to_owned();
    let fingerprint = fingerprint.trim().to_ascii_lowercase();
    let name = name.trim().to_owned();
    let platform = platform.map(str::to_owned);
    let role = role.trim().to_owned();
    let device_id = device_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    crate::runtime::run(async move {
        ask_on_the_runtime(
            &host,
            port,
            &fingerprint,
            &name,
            platform.as_deref(),
            &role,
            device_id.as_deref(),
        )
        .await
    })
    .await
}

impl PairAsk {
    /// The pairing to keep, once a person approved it: the same shape a
    /// pasted string parses into, so a discovered-and-approved host and a
    /// pasted one land in one store.
    ///
    /// `name` is the host's machine name when the caller knows it (a
    /// discovery row's `/healthz` name), so the list shows the computer.
    pub fn paired(
        &self,
        host: &str,
        port: u16,
        fingerprint: &str,
        name: Option<&str>,
    ) -> Option<PairedHost> {
        let PairAsk::Approved { token, .. } = self else {
            return None;
        };
        Some(PairedHost {
            host: host.to_owned(),
            port,
            url: format!("https://{}:{}", host.trim(), port),
            token: token.clone(),
            fingerprint: fingerprint.to_owned(),
            name: name
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
        })
    }
}

async fn ask_on_the_runtime(
    host: &str,
    port: u16,
    fingerprint: &str,
    name: &str,
    platform: Option<&str>,
    role: &str,
    device_id: Option<&str>,
) -> Result<PairAsk> {
    let base = format!("https://{}:{}", host, port);
    let http = zeron_sync::direct::pinned_http_client(fingerprint)
        .map_err(ClientError::InvalidArgument)?;
    let mut body = json!({ "name": name, "role": role });
    if let Some(platform) = platform {
        body["platform"] = Value::from(platform);
    }
    if let Some(device_id) = device_id {
        body["deviceId"] = Value::from(device_id);
    }
    let mut answer = post_ask(&http, &base, &body).await?;
    let deadline = tokio::time::Instant::now() + PAIR_APPROVAL_WAIT;
    loop {
        if let Some(done) = outcome(&answer)? {
            return Ok(done);
        }
        let (request_id, secret) = pending_of(&answer)?;
        if tokio::time::Instant::now() + PAIR_POLL_INTERVAL >= deadline {
            return Ok(PairAsk::TimedOut);
        }
        let poll = json!({
            "name": name,
            "platform": platform,
            "role": role,
            "requestId": request_id,
            "requestSecret": secret,
        });
        let mut poll = poll;
        if let Some(device_id) = device_id {
            poll["deviceId"] = Value::from(device_id);
        }
        tokio::time::sleep(PAIR_POLL_INTERVAL).await;
        answer = post_ask(&http, &base, &poll).await?;
    }
}

/// One `POST /direct/pair-requests`. `403` is a refusal a person made (or a
/// host that is not taking askers), which is an answer, not a failure.
async fn post_ask(http: &reqwest::Client, base: &str, body: &Value) -> Result<Value> {
    let reply = http
        .post(format!("{base}/direct/pair-requests"))
        .json(body)
        .send()
        .await
        .map_err(transport_error)?;
    let status = reply.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(ClientError::Unsupported(
            "this host doesn't take pairing requests — pair with its string instead".into(),
        ));
    }
    let answer: Value = reply
        .json()
        .await
        .map_err(|error| ClientError::Network(format!("the host's answer wasn't JSON: {error}")))?;
    match status.as_u16() {
        200 | 202 => Ok(answer),
        403 => Ok(json!({ "outcome": "refused" })),
        _ => Err(ClientError::HostUnavailable(format!(
            "the host answered {status} to the pairing request"
        ))),
    }
}

/// What a finished ask says, if it is finished. An approved answer with no
/// bearer is a host that broke its side of the protocol, not a pairing: it is
/// named now rather than stored as a host that answers 401 forever.
fn outcome(answer: &Value) -> Result<Option<PairAsk>> {
    match answer["outcome"].as_str() {
        Some("approved") => {
            let token = answer["token"]
                .as_str()
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .ok_or_else(|| {
                    ClientError::HostError("the host approved without a bearer".into())
                })?;
            Ok(Some(PairAsk::Approved {
                device_id: answer["deviceId"].as_str().unwrap_or_default().to_owned(),
                token: token.to_owned(),
            }))
        }
        Some("refused") => Ok(Some(PairAsk::Refused)),
        // "pending", and anything a newer host adds that this device does not
        // know: keep asking until the budget runs out rather than guess.
        _ => Ok(None),
    }
}

fn pending_of(answer: &Value) -> Result<(String, String)> {
    let id = answer["requestId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| ClientError::HostError("the host's ask carries no id".into()))?;
    let secret = answer["requestSecret"]
        .as_str()
        .filter(|secret| !secret.trim().is_empty())
        .ok_or_else(|| ClientError::HostError("the host's ask carries no secret".into()))?;
    Ok((id.to_owned(), secret.to_owned()))
}

fn transport_error(error: reqwest::Error) -> ClientError {
    // The pin lives in the TLS layer, so the wording that says *what* failed
    // is an inner source, not the outer request error (as `pairing.rs` reads
    // it for the pasted-string probe).
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(error) = source {
        if error
            .to_string()
            .to_ascii_lowercase()
            .contains("certificate")
        {
            return ClientError::Auth("this host's certificate doesn't match its pin".into());
        }
        source = error.source();
    }
    ClientError::Network(format!("couldn't reach the host: {error}"))
}
