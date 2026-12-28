//! The hosts this device paired with, over the engine's RPC surface (ADR
//! 0081, issue #436 §3): list them, add one from a pasted string, switch to
//! one, forget one.
//!
//! The book itself is [`crate::direct_hosts_book`]; this file is the seam a
//! screen asks. Nothing here lists a pairing string back: a string is a
//! credential, and a row needs its name, its address and when it was last
//! reached. The switch changes which host the engine dials, and the interface
//! reconnects to its own engine to pick the change up.

use serde_json::{Value, json};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::direct_hosts_book::{HostBook, PairedHostRecord, record_for};

impl EngineRpc {
    /// `ListDirectHosts {}` → `{hosts: [{id, name, address, platform?,
    /// active, seenAt?, deviceId?, hostDeviceId?, peer, runsEngine,
    /// pairedBack}], active?, local}`. `peer` says whether the row is an
    /// engine peer (a link a spawn may use) rather than a viewer-only pairing;
    /// `hostDeviceId` is the host machine's engine device id even on a viewer
    /// row, so the UI can tell the person a peer pairing is needed (#1200).
    /// `local` is true when no paired host is active (this machine is). This
    /// device's own book; a host's engine answers with its own (usually empty
    /// — a host is an edge, not a viewer).
    ///
    /// S7 makes the mesh legible in that row: `runsEngine` says the host
    /// answered `/direct/self` over its own pin with an engine device id (an
    /// entry whose id is this host's own `host` row is a pasted viewer string,
    /// not a peer), and `pairedBack` says *this* device's listener already
    /// lets that engine in, so the link works in both directions (ADR 0084
    /// §1). A one-directional link is a supported configuration, not a broken
    /// one: A → B is what a spawn needs, B → A is what puts A's chats on B's
    /// screen. `pairedBack` is `null` on a service with no listener attached
    /// (an engine with direct sync off): the arrow is unknown, not missing.
    pub(super) fn list_direct_hosts(&self) -> Result<RpcReply, RpcError> {
        let book = self.host_book();
        let active = book.active().map(|host| host.id);
        let admitted = self.admitted_devices();
        let hosts: Vec<Value> = book
            .hosts()
            .into_iter()
            .map(|host| {
                let engine = host
                    .device_id
                    .as_deref()
                    .filter(|device| *device != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID);
                let mut row = json!({
                    "id": host.id,
                    "name": host.name,
                    "address": host.address,
                    "active": active.as_deref() == Some(host.id.as_str()),
                    "runsEngine": engine.is_some(),
                    // Whether this row is an engine peer (a direct link a
                    // spawn may use) rather than a viewer-only pairing.
                    "peer": engine.is_some(),
                    "pairedBack": match &admitted {
                        Some(admitted) => Value::from(
                            engine.is_some_and(|device| admitted.iter().any(|id| id == device)),
                        ),
                        // No listener on this service: the reverse arrow is
                        // unknown here, never claimed to be missing.
                        None => Value::Null,
                    },
                });
                if let Some(device) = engine {
                    row["deviceId"] = Value::from(device);
                }
                if let Some(host_device) = host.host_device_id.as_deref() {
                    row["hostDeviceId"] = Value::from(host_device);
                }
                if let Some(platform) = host.platform {
                    row["platform"] = Value::from(platform);
                }
                if let Some(seen) = host.seen_at {
                    row["seenAt"] = Value::from(seen);
                }
                row
            })
            .collect();
        let mut answer = json!({ "hosts": hosts, "local": active.is_none() });
        if let Some(active) = active {
            answer["active"] = Value::from(active);
        }
        // Whether this engine dials the host it marks active. A host (its own
        // listener) and a signed-in engine dial the edge instead, so a switch
        // waits for that engine to stop being either — the page says so
        // rather than promising a change that cannot happen yet.
        answer["applies"] = Value::from(self.viewer);
        RpcReply::value(&answer)
    }

    /// `AddDirectHost {pairing, name?, platform?}` → the row added (or
    /// replaced). The string is parsed first, then read once through its own
    /// pin: a host that answers has its row marked reached now (`seenAt`), and
    /// one that does not is still stored — a machine that is asleep is one a
    /// person may pair with before it wakes. A mistyped string is refused
    /// before either.
    ///
    /// A pairing string is a credential, so it is never echoed back.
    pub(super) async fn add_direct_host(&self, params: Value) -> Result<RpcReply, RpcError> {
        let text = params
            .get("pairing")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| RpcError::BadParams("AddDirectHost needs a pairing string".into()))?;
        let pairing = zeron_sync::direct::Pairing::parse(text)
            .map_err(|error| RpcError::BadParams(error.to_string()))?;
        // What the caller learnt of the host (a discovery row's name and OS),
        // when it has one; the string's own `name=` otherwise.
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let platform = params
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|platform| !platform.is_empty())
            .map(str::to_owned);
        // One authenticated read through the string's own pin: it proves the
        // host is reachable *and* gives its engine device id, so this book can
        // key a peer by the device a spawn names (ADR 0084 §1). An older host
        // has no `/direct/self`; it still gets a row, just not a peer one.
        let identity = crate::direct_hosts::direct_self(&pairing).await;
        let reached = if identity.is_some() {
            true
        } else {
            crate::direct_hosts::probe_pinned(&pairing).await
        };
        let mut record = record_for(&pairing, name, platform, now_secs());
        if let Some(identity) = &identity {
            record.device_id = Some(identity.device_id.clone());
            record.host_device_id = identity.host_device_id.clone().or_else(|| {
                (identity.device_id != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID)
                    .then(|| identity.device_id.clone())
            });
            if record.platform.is_none() {
                record.platform = identity.platform.clone();
            }
        }
        let mut book = HostBook::open(self.host_book_path());
        book.upsert(record.clone())
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        if reached {
            book.mark_seen(&record.id, now_secs())
                .map_err(|error| RpcError::Failed(error.to_string()))?;
        }
        let seen = book
            .hosts()
            .into_iter()
            .find(|host| host.id == record.id)
            .and_then(|host| host.seen_at);
        // The probe above is what learns the peer's engine id; the link back is
        // the other direction's answer, read as the list reads it.
        let admitted = self.admitted_devices();
        let engine = record
            .device_id
            .as_deref()
            .filter(|device| *device != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID);
        let mut row = json!({
            "id": record.id,
            "name": record.name,
            "address": record.address,
            "active": book.active().map(|host| host.id) == Some(record.id.clone()),
            "runsEngine": engine.is_some(),
            "peer": engine.is_some(),
            "pairedBack": match &admitted {
                Some(admitted) => Value::from(
                    engine.is_some_and(|device| admitted.iter().any(|id| id == device)),
                ),
                None => Value::Null,
            },
        });
        if let Some(device) = engine {
            row["deviceId"] = Value::from(device);
        }
        if let Some(host_device) = record.host_device_id.as_deref() {
            row["hostDeviceId"] = Value::from(host_device);
        }
        if let Some(seen) = seen {
            row["seenAt"] = Value::from(seen);
        }
        RpcReply::value(&row)
    }

    /// `ActivateDirectHost {id}` → `{ok, active}`: the host the next
    /// connection dials.
    pub(super) fn activate_direct_host(&self, params: Value) -> Result<RpcReply, RpcError> {
        let id = host_id(&params)?;
        let mut book = HostBook::open(self.host_book_path());
        if !book
            .activate(&id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
        {
            return Err(RpcError::BadParams(format!(
                "{id} isn't a host this device paired with"
            )));
        }
        RpcReply::value(&json!({ "ok": true, "active": id, "local": false }))
    }

    /// `DeactivateDirectHost {}` → `{ok, active: null, local: true}`: work on
    /// this machine from now on, keeping every paired host in the book
    /// (issue #826). The next engine start runs as local/self-edge rather
    /// than dialing a remote host.
    pub(super) fn deactivate_direct_host(&self) -> Result<RpcReply, RpcError> {
        let mut book = HostBook::open(self.host_book_path());
        book.deactivate()
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        RpcReply::value(&json!({ "ok": true, "active": Value::Null, "local": true }))
    }

    /// `RemoveDirectHost {id}` → `{ok}`. Its pairing string goes with it; the
    /// host's own device list is not changed (that is the host's
    /// `ResolveDirectDevice`, which a person clicks there).
    pub(super) fn remove_direct_host(&self, params: Value) -> Result<RpcReply, RpcError> {
        let id = host_id(&params)?;
        let mut book = HostBook::open(self.host_book_path());
        if !book
            .remove(&id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
        {
            return Err(RpcError::BadParams(format!(
                "{id} isn't a host this device paired with"
            )));
        }
        RpcReply::value(&json!({ "ok": true }))
    }

    /// The book as it is now, for a caller that has just written it.
    #[allow(dead_code)]
    pub(super) fn direct_hosts(&self) -> Vec<PairedHostRecord> {
        HostBook::open(self.host_book_path()).hosts()
    }

    /// `EnrollDirectPeer {id}` → `{ok: true, outcome: "approved"}`: ask the
    /// paired host `id` to approve this engine as a **peer** (ADR 0084 §1,
    /// issue #1200). The viewer pairing a person pasted stays a viewer row
    /// until a person at the host approves this engine's peer ask; then the row
    /// is replaced with the peer bearer and its engine device id, so a remote
    /// thread may be placed there. Refused, timed out, or unreachable are
    /// reported without replacing the row.
    pub(super) async fn enroll_direct_peer(&self, params: Value) -> Result<RpcReply, RpcError> {
        let id = host_id(&params)?;
        let book = self.host_book();
        let Some(record) = book.hosts().into_iter().find(|host| host.id == id) else {
            return Err(RpcError::BadParams(format!(
                "{id} isn't a host this device paired with"
            )));
        };
        let parsed = zeron_sync::direct::Pairing::parse(record.pairing())
            .map_err(|error| RpcError::BadParams(error.to_string()))?;
        let name = crate::local_device_name(self.doc_host.device_id());
        let platform = crate::runner::device_platform();
        let ask = zeron_client::request_peer_pairing(
            &parsed.host,
            parsed.port,
            &parsed.fingerprint,
            &name,
            Some(&platform),
            self.doc_host.device_id(),
        )
        .await
        .map_err(|error| RpcError::Failed(format!("peer enrollment: {error}")))?;
        let token = match ask {
            zeron_client::PairAsk::Approved { token, .. } => token,
            zeron_client::PairAsk::Refused => {
                return RpcReply::value(&json!({
                    "ok": false,
                    "outcome": "refused",
                }));
            }
            zeron_client::PairAsk::TimedOut => {
                return RpcReply::value(&json!({
                    "ok": false,
                    "outcome": "timed_out",
                }));
            }
        };
        let peer = zeron_sync::direct::Pairing {
            host: parsed.host.clone(),
            port: parsed.port,
            token,
            fingerprint: parsed.fingerprint.clone(),
            name: parsed.name.clone(),
        };
        // Over the peer bearer the host identifies itself by its own engine id
        // (not `host`): that is what a spawn dials.
        let identity = crate::direct_hosts::direct_self(&peer).await;
        let added_at = record.added_at;
        let known_host_device = record.host_device_id.clone();
        let known_platform = record.platform.clone();
        let mut record = record_for(
            &peer,
            Some(record.name.clone()),
            known_platform,
            now_secs(),
        );
        record.added_at = added_at;
        record.device_id = identity
            .as_ref()
            .map(|identity| identity.device_id.clone())
            .or(known_host_device.clone());
        record.host_device_id = identity
            .as_ref()
            .and_then(|identity| identity.host_device_id.clone())
            .or(known_host_device)
            .or_else(|| record.device_id.clone());
        let mut book = HostBook::open(self.host_book_path());
        book.upsert(record)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let _ = book.mark_seen(&id, now_secs());
        RpcReply::value(&json!({
            "ok": true,
            "outcome": "approved",
            "id": id,
        }))
    }

    pub(super) fn host_book(&self) -> HostBook {
        HostBook::open(self.host_book_path())
    }

    /// The devices this device's own listener admits: the reverse arrow of a
    /// peer row's link (S7), read locally and without a dial. `None` when this
    /// service has no listener attached (a test's memory client, or an engine
    /// with direct sync off): the row then says the arrow is unknown rather
    /// than claiming it is missing.
    fn admitted_devices(&self) -> Option<Vec<String>> {
        self.direct.as_ref().map(|direct| {
            direct
                .devices()
                .into_iter()
                .map(|device| device.id)
                .collect()
        })
    }

    fn host_book_path(&self) -> std::path::PathBuf {
        HostBook::path_for(&self.settings_dir, self.direct_hosts_file.as_deref())
    }
}

/// One `id` out of `{id}` (`BadParams` when it is absent).
fn host_id(params: &Value) -> Result<String, RpcError> {
    params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| RpcError::BadParams("a host id is needed".into()))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}
