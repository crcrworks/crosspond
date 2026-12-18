//! Engine-to-engine peer links (ADR 0084 §1, slice S1).
//!
//! A peer is a host this device paired with by approval, recorded in the same
//! `direct-hosts.json` book a viewer uses. The book gains the host's engineer
//! device id from `GET /direct/self`; [`PeerLinks`] dials its pinned
//! `wss /device/ws` and caches one ordinary [`zeron_rpc::RpcClient`] per
//! device, so the rest of the engine calls a peer exactly as it calls a relay
//! device.
//!
//! This seam is deliberately separate from [`crate::doc_host::EdgeConfig`]:
//! an engine that serves its own direct listener keeps serving it. A peer is
//! an additional link, never a re-pointing of this engine's edge.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use zeron_rpc::{RpcClient, RpcError};

use crate::direct_hosts_book::HostBook;
use crate::doc_host::EdgeConfig;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pinned direct links this engine holds to its peers, cached by device.
pub struct PeerLinks {
    book_path: PathBuf,
    self_device: String,
    links: Mutex<HashMap<String, Arc<zeron_rpc::DeviceLink>>>,
    dial_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PeerLinks {
    pub fn new(book_path: PathBuf, self_device: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            book_path,
            self_device: self_device.into(),
            links: Mutex::new(HashMap::new()),
            dial_locks: Mutex::new(HashMap::new()),
        })
    }

    /// The book as it is now: a pairing added or replaced is seen on the next
    /// dial, and a host that serves its own listener still reads it.
    pub fn book(&self) -> HostBook {
        HostBook::open(self.book_path.clone())
    }

    /// Whether `device` is a peer this book knows how to dial.
    pub fn has_peer(&self, device: &str) -> bool {
        self.book().peer_pairing(device).is_some()
    }

    /// Whether this book can try to reach `device` as a peer: either it
    /// already knows the device id, or it holds a pairing whose host device id
    /// was never learnt (the first dial learns it from `LocalDevice`).
    pub fn can_reach(&self, device: &str) -> bool {
        self.has_peer(device)
            || self.book().hosts().into_iter().any(|host| {
                host.device_id.is_none() && !host.pairing.trim().is_empty()
            })
    }

    /// The pairing string this book holds for `device`, when it is a peer.
    pub fn pairing(&self, device: &str) -> Option<String> {
        self.book().peer_pairing(device)
    }

    /// A live client to `device`'s engine over the pinned direct link.
    pub async fn client(&self, device: &str) -> Result<Arc<RpcClient>, RpcError> {
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let dial_lock = {
            let mut locks = lock(&self.dial_locks);
            if locks.len() > 64 {
                locks.retain(|_, value| Arc::strong_count(value) > 1);
            }
            locks.entry(device.to_owned()).or_default().clone()
        };
        let _guard = dial_lock.lock().await;
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let book = self.book();
        let mut pairings = Vec::new();
        if let Some(pairing) = book.peer_pairing(device) {
            pairings.push(pairing);
        } else {
            // A host added while asleep (or by an older build) has a pairing
            // but no device id yet. Try those rows and learn the id its
            // authenticated `LocalDevice` answer names.
            for host in book.hosts() {
                if host.device_id.is_none() && !host.pairing.trim().is_empty() {
                    pairings.push(host.pairing);
                }
            }
        }
        if pairings.is_empty() {
            return Err(RpcError::Transport(format!(
                "{device} is not a peer in this device's host book; pair with it first"
            )));
        }
        let mut last_error = None;
        for pairing in pairings {
            match self.dial_pairing(&pairing).await {
                Ok((link, answered)) => {
                    if !answered.is_empty() {
                        self.learn_device(&pairing, &answered);
                    }
                    if answered == device {
                        lock(&self.links).insert(device.to_owned(), link.clone());
                        tracing::info!(device = %device, "peer: direct link connected");
                        return Ok(link.client());
                    }
                    last_error = Some(RpcError::Transport(format!(
                        "peer {device}: the host answered as {answered}; its pairing is stale"
                    )));
                }
                Err(err) => last_error = Some(err),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            RpcError::Transport(format!(
                "{device} is not a peer in this device's host book; pair with it first"
            ))
        }))
    }

    /// Dial one pairing string and prove which engine answered on it.
    async fn dial_pairing(
        &self,
        pairing: &str,
    ) -> Result<(Arc<zeron_rpc::DeviceLink>, String), RpcError> {
        let parsed = zeron_sync::direct::Pairing::parse(pairing)
            .map_err(|error| RpcError::Transport(format!("peer pairing: {error}")))?;
        let edge = EdgeConfig::paired_host(pairing, self.self_device.clone())
            .map_err(|error| RpcError::Transport(format!("peer pairing: {error}")))?;
        let token = edge
            .bearer()
            .await
            .map_err(|error| RpcError::Transport(format!("peer pairing: {error}")))?;
        let ws_base = edge.url.replacen("http", "ws", 1);
        let url = format!(
            "{}/device/ws?token={}",
            ws_base.trim_end_matches('/'),
            token
        );
        let tls = zeron_sync::direct::pinned_client_config(&parsed.fingerprint)
            .map_err(RpcError::Transport)?;
        let link = zeron_rpc::DeviceLink::connect_pinned(&url, Some(tls))
            .await
            .map_err(|error| {
                RpcError::Transport(format!("peer direct link failed: {error}"))
            })?;
        let link = Arc::new(link);
        // Prove which engine answered before caching: a book row for the
        // wrong device is a mis-pairing, not a peer link.
        let answer = link
            .client()
            .call(zeron_rpc::methods::LOCAL_DEVICE, serde_json::json!({}))
            .await
            .map_err(|error| {
                RpcError::Transport(format!("peer identity check failed: {error}"))
            })?;
        let answered = answer
            .get("deviceId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Ok((link, answered))
    }

    /// Remember the engine id a pairing's host answered, if the book still
    /// holds that string. A host's own viewer pairing answers `host`; that is
    /// recorded too, so it is not retried as a peer on every call.
    fn learn_device(&self, pairing: &str, device_id: &str) {
        let mut book = HostBook::open(self.book_path.clone());
        match book.learn_device(pairing, device_id) {
            Ok(true) => tracing::info!(device = %device_id, "peer: learnt host device id from direct link"),
            Ok(false) => {}
            Err(err) => tracing::warn!(%err, "peer: could not record host device id"),
        }
    }

    /// Drop a cached link after a failed call, so the next call re-dials.
    pub fn invalidate(&self, device: &str) {
        lock(&self.links).remove(device);
    }

    pub fn close_all(&self) {
        lock(&self.links).clear();
    }

    fn cached(&self, device: &str) -> Option<Arc<zeron_rpc::DeviceLink>> {
        let mut links = lock(&self.links);
        match links.get(device) {
            Some(link) if !link.is_closed() => Some(link.clone()),
            Some(_) => {
                links.remove(device);
                None
            }
            None => None,
        }
    }
}
