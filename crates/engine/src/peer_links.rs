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

    /// Whether `device` is a peer this book knows how to dial (an exact device
    /// id match, not merely the presence of some unlearnt pairing row).
    pub fn has_peer(&self, device: &str) -> bool {
        self.book().peer_pairing(device).is_some()
    }

    /// Whether the book still holds a pairing whose host identity has not
    /// been learnt yet. Such rows are only tried as a last-resort fallback,
    /// and their `/direct/self` answer decides whether they are a peer or the
    /// host's own viewer pairing.
    pub fn has_unlearnt(&self) -> bool {
        self.book().hosts().into_iter().any(|host| {
            host.device_id.is_none() && !host.pairing.trim().is_empty()
        })
    }

    /// The pairing string this book holds for `device`, when it is a peer.
    pub fn pairing(&self, device: &str) -> Option<String> {
        self.book().peer_pairing(device)
    }

    fn dial_lock(&self, device: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = lock(&self.dial_locks);
        if locks.len() > 64 {
            locks.retain(|_, value| Arc::strong_count(value) > 1);
        }
        locks.entry(device.to_owned()).or_default().clone()
    }

    /// A live client to `device`'s engine over the pinned direct link, using
    /// only an exact peer row already keyed by that device id.
    pub async fn client(&self, device: &str) -> Result<Arc<RpcClient>, RpcError> {
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let dial_lock = self.dial_lock(device);
        let _guard = dial_lock.lock().await;
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let pairing = self.book().peer_pairing(device).ok_or_else(|| {
            RpcError::Transport(format!(
                "{device} is not a peer in this device's host book; pair with it first"
            ))
        })?;
        let (link, answered) = self.dial_pairing(&pairing).await?;
        if answered != device {
            return Err(RpcError::Transport(format!(
                "peer {device}: the host answered as {answered}; its pairing is stale"
            )));
        }
        lock(&self.links).insert(device.to_owned(), link.clone());
        tracing::info!(device = %device, "peer: direct link connected");
        Ok(link.client())
    }

    /// Last-resort client resolution: try pairing rows whose host identity was
    /// never learnt. Each row is identified through the authenticated pinned
    /// `GET /direct/self` first; only a matching peer engine id is dialed as a
    /// peer. The host's own viewer pairing answers `host` there and is recorded
    /// as a viewer row, never misclassified as a peer (ADR 0084 §1).
    pub async fn client_learning(&self, device: &str) -> Result<Arc<RpcClient>, RpcError> {
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let dial_lock = self.dial_lock(device);
        let _guard = dial_lock.lock().await;
        if let Some(link) = self.cached(device) {
            return Ok(link.client());
        }
        let book = self.book();
        if let Some(pairing) = book.peer_pairing(device) {
            let (link, answered) = self.dial_pairing(&pairing).await?;
            if answered == device {
                lock(&self.links).insert(device.to_owned(), link.clone());
                tracing::info!(device = %device, "peer: direct link connected");
                return Ok(link.client());
            }
            return Err(RpcError::Transport(format!(
                "peer {device}: the host answered as {answered}; its pairing is stale"
            )));
        }
        let unlearnt: Vec<_> = book
            .hosts()
            .into_iter()
            .filter(|host| host.device_id.is_none() && !host.pairing.trim().is_empty())
            .collect();
        let mut last_error = None;
        for host in unlearnt {
            let parsed = match zeron_sync::direct::Pairing::parse(&host.pairing) {
                Ok(parsed) => parsed,
                Err(error) => {
                    last_error = Some(RpcError::Transport(format!(
                        "peer {device}: unlearnt pairing is invalid: {error}"
                    )));
                    continue;
                }
            };
            let Some(identity) = crate::direct_hosts::direct_self(&parsed).await else {
                last_error = Some(RpcError::Transport(format!(
                    "peer {device}: the host did not identify itself over a pinned link"
                )));
                continue;
            };
            let host_device_id = identity.host_device_id.clone().or_else(|| {
                (identity.device_id != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID)
                    .then(|| identity.device_id.clone())
            });
            self.learn_identity(
                &host.pairing,
                &identity.device_id,
                host_device_id.as_deref(),
            );
            if identity.device_id != device
                || identity.device_id == zeron_sync::direct::pairing::DEFAULT_DEVICE_ID
            {
                continue;
            }
            match self.dial_pairing(&host.pairing).await {
                Ok((link, answered)) if answered == device => {
                    lock(&self.links).insert(device.to_owned(), link.clone());
                    tracing::info!(device = %device, "peer: direct link connected");
                    return Ok(link.client());
                }
                Ok((_link, answered)) => {
                    last_error = Some(RpcError::Transport(format!(
                        "peer {device}: the host answered as {answered}; its pairing is stale"
                    )));
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            RpcError::Transport(format!(
                "{device} is not a peer in this device's host book; pair with it first"
            ))
        }))
    }

    /// Persist an identity learnt outside this peer dialer (for example the
    /// direct cache's lazy `/direct/self` refresh).
    pub(crate) fn record_identity(
        &self,
        pairing: &str,
        device_id: &str,
        host_device_id: Option<&str>,
    ) {
        self.learn_identity(pairing, device_id, host_device_id);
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

    /// Remember the identity a pairing's host answered, if the book still
    /// holds that string. A host's own viewer pairing records `host` as its
    /// device id (not a peer) plus the host machine's own id separately.
    fn learn_identity(&self, pairing: &str, device_id: &str, host_device_id: Option<&str>) {
        match HostBook::learn_identity_at(
            &self.book_path,
            pairing,
            device_id,
            host_device_id,
        ) {
            Ok(true) => tracing::info!(
                device = %device_id,
                host_device = ?host_device_id,
                "peer: learnt host identity from direct link"
            ),
            Ok(false) => {}
            Err(err) => tracing::warn!(%err, "peer: could not record host identity"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct_hosts_book::record_for;

    fn pairing(host: &str, token: &str) -> String {
        zeron_sync::direct::Pairing {
            host: host.into(),
            port: 1,
            token: token.into(),
            fingerprint: "a".repeat(64),
            name: Some("Peer".into()),
        }
        .to_string()
    }

    #[test]
    fn an_unlearnt_row_does_not_make_other_devices_peers() {
        let dir = tempfile::tempdir().unwrap();
        let path = HostBook::path_for(dir.path(), None);
        let text = pairing("sleeping.ts.net", "tok-sleeping");
        let parsed = zeron_sync::direct::Pairing::parse(&text).unwrap();
        let mut book = HostBook::open(path.clone());
        book.upsert(record_for(&parsed, None, None, 1)).unwrap();

        let links = PeerLinks::new(path, "here");
        assert!(!links.has_peer("device-elsewhere"));
        assert!(links.has_unlearnt());
        assert!(links.pairing("device-elsewhere").is_none());
    }
}
