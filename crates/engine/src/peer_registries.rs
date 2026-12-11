//! Read-only peer registries for the mesh (ADR 0084 §2, slice S2).
//!
//! For every peer in the host book this engine keeps a pull-only
//! [`RegistryDoc`] fed by that peer's own registry room with its own cursor.
//! The snapshots live beside the local registry (`registry-peer-<deviceId>`),
//! so an offline peer's rows keep reading as stale, never as an error.
//!
//! Nothing here originates a row. [`crate::workspace_host::WorkspaceHost`]
//! reads the local doc first and then these replicas; a write aimed at a
//! replicated row is captured by the doc's authority guard and forwarded
//! here through [`crate::rpc::methods::APPLY_ROW_WRITE`].

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use zeron_doc::{RefusedRowWrite, RegistryDoc};
use zeron_sync::{DocsStore, RegistryClient, RegistryEvent, RegistryTuning};

use crate::EngineError;
use crate::direct_hosts_book::HostBook;
use crate::doc_host::EdgeConfig;
use crate::peer_links::PeerLinks;

const PEER_DOC_PREFIX: &str = "registry-peer-";
const BOOK_REFRESH: Duration = Duration::from_secs(1);
const PEER_RECONNECT: Duration = Duration::from_secs(2);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct PeerEntry {
    pairing: String,
    doc: Arc<Mutex<RegistryDoc>>,
    stop: tokio::sync::watch::Sender<bool>,
}

/// One pull-only replica per paired peer, and the links that fill them.
pub struct PeerRegistries {
    store: Arc<DocsStore>,
    book_path: PathBuf,
    self_device: String,
    org_id: String,
    links: Arc<PeerLinks>,
    entries: Mutex<HashMap<String, PeerEntry>>,
    started: AtomicBool,
    /// The workspace publish loop's change watch: a row landing in a replica
    /// must republish the lists, or `WatchChats` never shows a peer's chat
    /// (S7). A `watch::Sender` rather than the workspace itself, so this does
    /// not keep the host alive.
    wake: Mutex<Option<tokio::sync::watch::Sender<u64>>>,
}

impl PeerRegistries {
    pub fn new(
        store: Arc<DocsStore>,
        book_path: PathBuf,
        self_device: impl Into<String>,
        org_id: impl Into<String>,
        links: Arc<PeerLinks>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            book_path,
            self_device: self_device.into(),
            org_id: org_id.into(),
            links,
            entries: Mutex::new(HashMap::new()),
            started: AtomicBool::new(false),
            wake: Mutex::new(None),
        })
    }

    /// Tell the workspace how a replica's change reaches its lists. Set once,
    /// at assembly, before the replicas start.
    pub fn set_wake(&self, wake: tokio::sync::watch::Sender<u64>) {
        *lock(&self.wake) = Some(wake);
    }

    /// A peer row landed here: the workspace republishes its lists.
    fn wake_rows(&self) {
        if let Some(wake) = lock(&self.wake).as_ref() {
            wake.send_modify(|version| *version = version.wrapping_add(1));
        }
    }

    /// Keep the replicas joined to the book for this engine's lifetime. Safe
    /// to call twice; only the first starts the refresh loop.
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(peers) = weak.upgrade() else { return };
                peers.refresh();
                drop(peers);
                tokio::time::sleep(BOOK_REFRESH).await;
            }
        });
    }

    /// Re-read the host book now: add replicas for new peers, replace a
    /// pairing that changed, and stop the ones whose entry is gone.
    pub fn refresh(self: &Arc<Self>) {
        let desired: BTreeMap<String, String> = HostBook::open(self.book_path.clone())
            .hosts()
            .into_iter()
            .filter_map(|host| {
                let device = host.device_id?;
                if device == self.self_device
                    || device == zeron_sync::direct::pairing::DEFAULT_DEVICE_ID
                {
                    return None;
                }
                Some((device, host.pairing))
            })
            .collect();
        let mut starts = Vec::new();
        {
            let mut entries = lock(&self.entries);
            entries.retain(|device, entry| {
                let keep = desired.get(device) == Some(&entry.pairing);
                if !keep {
                    let _ = entry.stop.send(true);
                }
                keep
            });
            for (device, pairing) in desired {
                if entries.contains_key(&device) {
                    continue;
                }
                let doc = self.load_doc(&device);
                let (stop, stop_rx) = tokio::sync::watch::channel(false);
                entries.insert(
                    device.clone(),
                    PeerEntry {
                        pairing: pairing.clone(),
                        doc: doc.clone(),
                        stop,
                    },
                );
                starts.push((device, pairing, doc, stop_rx));
            }
        }
        for (device, pairing, doc, stop) in starts {
            self.spawn_peer(device, pairing, doc, stop);
        }
    }

    /// Every joined replica, for the workspace's read fan-out.
    pub fn replicas(&self) -> Vec<(String, Arc<Mutex<RegistryDoc>>)> {
        lock(&self.entries)
            .iter()
            .map(|(device, entry)| (device.clone(), entry.doc.clone()))
            .collect()
    }

    /// The peer devices whose rows this engine reads but must not write.
    pub fn peer_devices(&self) -> Vec<String> {
        lock(&self.entries).keys().cloned().collect()
    }

    /// Every peer row's (kind, id, authority), for the local doc's write
    /// guard: the row itself stays in the replica, but a setter must know it
    /// exists and belongs elsewhere.
    pub fn authority_index(&self) -> Vec<(String, String, String)> {
        let docs: Vec<Arc<Mutex<RegistryDoc>>> = lock(&self.entries)
            .values()
            .map(|entry| entry.doc.clone())
            .collect();
        docs.into_iter()
            .flat_map(|doc| lock(&doc).authority_index())
            .collect()
    }

    pub fn replica(&self, device: &str) -> Option<Arc<Mutex<RegistryDoc>>> {
        lock(&self.entries)
            .get(device)
            .map(|entry| entry.doc.clone())
    }

    /// Drop a peer's replica and its saved cursor, and let the refresh loop
    /// build a fresh one. A direct room's sequence lives only as long as its
    /// engine: a peer that restarted may have seeded rows below a cursor this
    /// device saved, which a delta join would never ask for again.
    #[doc(hidden)]
    pub fn forget(&self, device: &str) {
        if let Some(entry) = lock(&self.entries).remove(device) {
            let _ = entry.stop.send(true);
        }
        let _ = self
            .store
            .delete_snapshot(&format!("{PEER_DOC_PREFIX}{device}"));
    }

    /// Forward captured foreign writes to the device that owns each row.
    pub async fn forward_writes(&self, writes: Vec<RefusedRowWrite>) -> Result<(), EngineError> {
        let mut by_device: BTreeMap<String, Vec<zeron_doc::RowOp>> = BTreeMap::new();
        for write in writes {
            if write.authority.trim().is_empty() {
                return Err(EngineError::Other(
                    "this row does not say which device owns it; refusing to write it".into(),
                ));
            }
            by_device.entry(write.authority).or_default().push(write.op);
        }
        for (device, ops) in by_device {
            let client = self
                .links
                .client(&device)
                .await
                .map_err(|error| EngineError::Other(format!("{device}: {error}")))?;
            for op in ops {
                let set = op.set.unwrap_or_default();
                let delete = op.op == zeron_doc::OpKind::Delete;
                client
                    .call(
                        zeron_rpc::methods::APPLY_ROW_WRITE,
                        serde_json::json!({
                            "kind": op.kind,
                            "id": op.id,
                            "set": set,
                            "delete": delete,
                        }),
                    )
                    .await
                    .map_err(|error| {
                        EngineError::Other(format!(
                            "{device} could not be reached to apply {} {}: {error}",
                            op.kind, op.id
                        ))
                    })?;
            }
        }
        Ok(())
    }

    fn load_doc(&self, device: &str) -> Arc<Mutex<RegistryDoc>> {
        let id = format!("{PEER_DOC_PREFIX}{device}");
        let doc = self
            .store
            .load_snapshot(&id)
            .ok()
            .flatten()
            .and_then(|bytes| RegistryDoc::from_bytes(&bytes, &self.self_device).ok())
            .unwrap_or_else(|| RegistryDoc::new(&self.self_device));
        let mut doc = doc;
        doc.set_replica(true);
        Arc::new(Mutex::new(doc))
    }

    fn save_doc(&self, device: &str, doc: &Arc<Mutex<RegistryDoc>>) {
        let mut doc = lock(doc);
        let bytes = match doc.to_bytes() {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(peer = %device, %error, "peer registry snapshot could not serialize");
                return;
            }
        };
        if let Err(error) = self
            .store
            .save_snapshot(&format!("{PEER_DOC_PREFIX}{device}"), &bytes)
        {
            tracing::warn!(peer = %device, %error, "peer registry snapshot save failed");
            return;
        }
        doc.mark_saved();
    }

    fn spawn_peer(
        self: &Arc<Self>,
        device: String,
        pairing: String,
        doc: Arc<Mutex<RegistryDoc>>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let peers = self.clone();
        tokio::spawn(async move {
            loop {
                if *stop.borrow() {
                    return;
                }
                let edge = match EdgeConfig::paired_host(&pairing, peers.self_device.clone()) {
                    Ok(edge) => edge,
                    Err(error) => {
                        tracing::warn!(peer = %device, %error, "peer registry pairing is unusable");
                        if wait_or_stop(&mut stop, PEER_RECONNECT).await {
                            return;
                        }
                        continue;
                    }
                };
                let url = edge.room_url(format!("/registry/{}/ws", peers.org_id));
                // The mesh rig and a quiet two-machine pair want a prompt
                // reconnect, not the edge's 15-minute probe cadence.
                let tuning = RegistryTuning {
                    probe_quiet: Duration::from_secs(30),
                    ..RegistryTuning::default()
                };
                match RegistryClient::connect_via_tuned(
                    url,
                    doc.clone(),
                    &peers.self_device,
                    tuning,
                )
                .await
                {
                    Ok(client) => {
                        peers.save_doc(&device, &doc);
                        let mut events = client.events();
                        loop {
                            tokio::select! {
                                _ = stop.changed() => {
                                    if *stop.borrow() {
                                        let _ = client.shutdown().await;
                                        return;
                                    }
                                }
                                event = events.recv() => match event {
                                    Ok(RegistryEvent::Applied) => {
                                        peers.save_doc(&device, &doc);
                                        peers.wake_rows();
                                    }
                                    Ok(RegistryEvent::Disconnected) => break,
                                    Ok(_) => {}
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                    Err(_) => {}
                                }
                            }
                        }
                        let _ = client.shutdown().await;
                    }
                    Err(error) => {
                        tracing::debug!(peer = %device, %error,
                            "peer registry is offline; keeping its last snapshot");
                    }
                }
                if wait_or_stop(&mut stop, PEER_RECONNECT).await {
                    return;
                }
            }
        });
    }
}

/// Wait for `duration`, or return true as soon as the entry is stopped.
async fn wait_or_stop(stop: &mut tokio::sync::watch::Receiver<bool>, duration: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(duration) => *stop.borrow(),
        _ = stop.changed() => *stop.borrow(),
    }
}
