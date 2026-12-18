//! The hosts *this device* paired with, and which one it is working with
//! (ADR 0038, ADR 0077, ADR 0081, issue #436 §3).
//!
//! A device without an engine of its own (a phone, or a desktop kept as a
//! viewer) reached one host by one string. A person with two machines wants
//! the list: the host their sessions are on now, the other one they use, and
//! nothing of a host they removed. This module is that list, on disk and
//! owned by the engine — `<data dir>/direct-hosts.json` (0600), one entry per
//! host keyed by its address, and the id of the active one.
//!
//! A pairing string is a credential: it is written here, never listed to
//! another device (`ListDirectHosts` is local-only) and never logged. What a
//! list hands back is the name, the address and the state — enough for a
//! screen to draw a row and switch to it.
//!
//! The engine the app talks to is the device's own; dialing another host is
//! *config*, so switching hosts only needs this book to change and the
//! connection to re-open on [`crate::direct_hosts`]'s answer. The switch
//! itself is [`HostBook::activate`], and the engine applies it at startup
//! (`ZERON_DIRECT_HOST` or the active entry) — see [`EngineConfig::direct_host`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

/// One lock per host-book path: learning is a read-modify-write and several
/// links may learn different rows at once.
fn book_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    locks
        .entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// One host this device paired with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedHostRecord {
    /// The key its row is drawn by: the host's address (`host:port`).
    pub id: String,
    /// The machine name (issue #436 §4): the pairing string's `name=`, else
    /// what the host's `/healthz` said when it was added.
    pub name: String,
    /// `host:port` — what the row says under the name, and what it dials.
    pub address: String,
    /// The whole `crosspond-sync://…` string, bearer included. A credential:
    /// never listed, never logged, and only replaced by another pairing.
    pub pairing: String,
    /// The OS the host runs (`macos`, `linux`, …) when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// The host engine's own device id, learnt once over the pinned link from
    /// `/direct/self`. A viewer that pasted the host's own string has `host`
    /// here, and is not a peer (ADR 0084 §1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// The host machine's engine device id, even for the host's own viewer
    /// pairing. This is the id a direct `LinkCache` may route to; it does not
    /// make the viewer row a peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_device_id: Option<String>,
    /// When it was added (Unix seconds).
    #[serde(default)]
    pub added_at: u64,
    /// The last time this device reached it (Unix seconds), `None` if never
    /// since it was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<u64>,
}

impl PairedHostRecord {
    /// The string a device dials with: the pairing string this record keeps.
    pub fn pairing(&self) -> &str {
        &self.pairing
    }
}

/// The region beside the host in the file: the pairing string, kept on its
/// own so a list handed to a screen never carries it by accident.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(default)]
    hosts: Vec<StoredHost>,
    #[serde(default)]
    active: Option<String>,
    /// Explicit local mode: the person chose "this machine" rather than any
    /// paired host. The list is kept intact, and `active` no longer falls back
    /// to its first entry (issue #826).
    #[serde(default)]
    local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredHost {
    id: String,
    name: String,
    address: String,
    pairing: String,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    host_device_id: Option<String>,
    #[serde(default)]
    added_at: u64,
    #[serde(default)]
    seen_at: Option<u64>,
}

/// The hosts this device paired with, as the engine keeps them.
#[derive(Debug, Clone)]
pub struct HostBook {
    path: PathBuf,
    stored: Stored,
}

impl HostBook {
    /// `<data dir>/direct-hosts.json`, or the file `config` names.
    pub fn path_for(data_dir: &Path, override_path: Option<&Path>) -> PathBuf {
        override_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.join("direct-hosts.json"))
    }

    /// Read the book, or an empty one. An unreadable file is an empty book
    /// rather than a failure: a device with no hosts is still a device, and
    /// its own engine (a host) does not need this one at all.
    pub fn open(path: PathBuf) -> Self {
        let stored = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .unwrap_or_default();
        Self { path, stored }
    }

    pub fn hosts(&self) -> Vec<PairedHostRecord> {
        self.stored
            .hosts
            .iter()
            .map(|host| PairedHostRecord {
                id: host.id.clone(),
                name: host.name.clone(),
                address: host.address.clone(),
                pairing: host.pairing.clone(),
                platform: host.platform.clone(),
                device_id: host.device_id.clone(),
                host_device_id: host.host_device_id.clone(),
                added_at: host.added_at,
                seen_at: host.seen_at,
            })
            .collect()
    }

    /// The host this device works with: the one chosen, else the first
    /// added. `None` = local mode (this device works as itself): either
    /// explicitly chosen with [`Self::deactivate`], or no host paired at all.
    pub fn active(&self) -> Option<PairedHostRecord> {
        if self.stored.local {
            return None;
        }
        let id = self
            .stored
            .active
            .clone()
            .filter(|id| self.stored.hosts.iter().any(|host| &host.id == id))
            .or_else(|| self.stored.hosts.first().map(|host| host.id.clone()))?;
        self.hosts().into_iter().find(|host| host.id == id)
    }

    /// Whether this device is working locally rather than through a paired
    /// host: explicitly chosen, or with no host paired at all.
    pub fn is_local(&self) -> bool {
        self.stored.local || self.active().is_none()
    }

    /// The pairing string of the active host: what the engine dials.
    pub fn active_pairing(&self) -> Option<String> {
        self.active().map(|host| host.pairing)
    }

    /// The pairing string for the peer whose engine device id is `device`.
    /// `None` when no book entry learnt that id, and for an entry whose id is
    /// this direct host's own `host` row: a pasted string is a viewer
    /// pairing, not a peer (ADR 0084 §1).
    pub fn peer_pairing(&self, device: &str) -> Option<String> {
        let device = device.trim();
        if device.is_empty() || device == zeron_sync::direct::pairing::DEFAULT_DEVICE_ID {
            return None;
        }
        self.hosts()
            .into_iter()
            .find(|host| host.device_id.as_deref() == Some(device))
            .map(|host| host.pairing)
    }

    /// Record the identity a host's `/direct/self` answered for its pairing
    /// string. A host added while asleep has no ids yet; the first
    /// authenticated read learns them so a peer can be keyed by the device a
    /// chat names and a viewer pairing still names the host it dials.
    pub fn learn_identity_at(
        path: &Path,
        pairing: &str,
        device_id: &str,
        host_device_id: Option<&str>,
    ) -> std::io::Result<bool> {
        let guard = book_lock(path);
        let _guard = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut book = HostBook::open(path.to_path_buf());
        let device = device_id.trim();
        let host_device = host_device_id.map(str::trim).filter(|id| !id.is_empty());
        let Some(host) = book.stored.hosts.iter_mut().find(|host| host.pairing == pairing) else {
            return Ok(false);
        };
        let mut changed = false;
        if !device.is_empty() && host.device_id.as_deref() != Some(device) {
            host.device_id = Some(device.to_owned());
            changed = true;
        }
        if let Some(host_device) = host_device
            && host.host_device_id.as_deref() != Some(host_device)
        {
            host.host_device_id = Some(host_device.to_owned());
            changed = true;
        }
        if changed {
            book.save()?;
        }
        Ok(changed)
    }

    /// Run a read-modify-write against the current on-disk book under the
    /// book's path lock, so identity learning and user operations (add,
    /// remove, activate, seen) never lose each other's changes.
    fn update_locked<R>(
        &mut self,
        update: impl FnOnce(&mut Self) -> std::io::Result<R>,
    ) -> std::io::Result<R> {
        let guard = book_lock(&self.path);
        let _guard = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .unwrap_or_default();
        let mut fresh = Self {
            path: self.path.clone(),
            stored,
        };
        let result = update(&mut fresh)?;
        *self = fresh;
        Ok(result)
    }

    /// Add (or replace) a host by its address, and keep its row the one a
    /// screen already drew. A first host becomes the active one: a device
    /// with one host has nothing to choose.
    pub fn upsert(&mut self, host: PairedHostRecord) -> std::io::Result<()> {
        self.update_locked(|book| {
            match book
                .stored
                .hosts
                .iter_mut()
                .find(|existing| existing.id == host.id)
            {
                Some(existing) => {
                    // (The pairing may be the same string; the name and the
                    // platform may have been learnt since.)
                    existing.name = host.name;
                    existing.address = host.address;
                    existing.pairing = host.pairing;
                    if host.platform.is_some() {
                        existing.platform = host.platform;
                    }
                    if host.device_id.is_some() {
                        existing.device_id = host.device_id;
                    }
                    if host.host_device_id.is_some() {
                        existing.host_device_id = host.host_device_id;
                    }
                }
                None => {
                    let id = host.id.clone();
                    book.stored.hosts.push(StoredHost {
                        id: host.id,
                        name: host.name,
                        address: host.address,
                        pairing: host.pairing,
                        platform: host.platform,
                        device_id: host.device_id,
                        host_device_id: host.host_device_id,
                        added_at: host.added_at,
                        seen_at: host.seen_at,
                    });
                    if book.stored.active.is_none() && !book.stored.local {
                        book.stored.active = Some(id);
                    }
                }
            }
            book.save()
        })
    }

    /// Forget one host. Removing the active one leaves the first remaining
    /// host active (or none).
    pub fn remove(&mut self, id: &str) -> std::io::Result<bool> {
        self.update_locked(|book| {
            let before = book.stored.hosts.len();
            book.stored.hosts.retain(|host| host.id != id);
            if book.stored.hosts.len() == before {
                return Ok(false);
            }
            if book.stored.active.as_deref() == Some(id) {
                book.stored.active = book.stored.hosts.first().map(|host| host.id.clone());
            }
            book.save()?;
            Ok(true)
        })
    }

    /// Work with `id` from now on: the host the next connection dials.
    pub fn activate(&mut self, id: &str) -> std::io::Result<bool> {
        self.update_locked(|book| {
            if !book.stored.hosts.iter().any(|host| host.id == id) {
                return Ok(false);
            }
            book.stored.local = false;
            book.stored.active = Some(id.to_owned());
            book.save()?;
            Ok(true)
        })
    }

    /// Work locally (this machine) from now on, keeping every paired host in
    /// the book for switching back (issue #826). The next engine start does
    /// not dial a remote host.
    pub fn deactivate(&mut self) -> std::io::Result<()> {
        self.stored.local = true;
        self.stored.active = None;
        self.save()
    }

    /// The host was reached at `now`: its row says when it last was.
    /// `AddDirectHost` records the probe's answer with it, which is how a row
    /// can ever say "last reached" (nothing else dials a host on this
    /// device's behalf).
    pub fn mark_seen(&mut self, id: &str, now: u64) -> std::io::Result<()> {
        self.update_locked(|book| {
            let Some(host) = book.stored.hosts.iter_mut().find(|host| host.id == id) else {
                return Ok(());
            };
            host.seen_at = Some(now);
            book.save()
        })
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(&self.stored)
            .map_err(|error| std::io::Error::other(format!("direct-hosts.json: {error}")))?;
        // Written beside and moved into place, so a crash mid-write leaves
        // the list this device had. A unique name keeps concurrent writers
        // from sharing (and renaming away) the same temporary file.
        static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("direct-hosts.json");
        let temporary = self
            .path
            .with_file_name(format!(".{file_name}.tmp-{}-{sequence}", std::process::id()));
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
            file.write_all(&json)?;
            file.sync_all()?;
        }
        if let Err(error) = std::fs::rename(&temporary, &self.path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }
}

/// A record for a pairing string that parsed, with the address it names and
/// the time it was added. The caller has already probed the host for its
/// name/OS where it could.
pub fn record_for(
    pairing: &zeron_sync::direct::Pairing,
    name: Option<String>,
    platform: Option<String>,
    now: u64,
) -> PairedHostRecord {
    let address = format!("{}:{}", pairing.host, pairing.port);
    PairedHostRecord {
        id: address.clone(),
        name: name
            .filter(|name| !name.trim().is_empty())
            .or_else(|| pairing.name.clone())
            .unwrap_or_else(|| pairing.host.clone()),
        address,
        pairing: pairing.to_string(),
        platform,
        device_id: None,
        host_device_id: None,
        added_at: now,
        seen_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing(host: &str, port: u16) -> zeron_sync::direct::Pairing {
        zeron_sync::direct::Pairing {
            host: host.into(),
            port,
            token: "0123456789abcdef".into(),
            fingerprint: "a".repeat(64),
            name: Some("Mac Studio".into()),
        }
    }

    fn book(dir: &Path) -> HostBook {
        HostBook::open(HostBook::path_for(dir, None))
    }

    #[test]
    fn the_first_host_is_active_and_the_list_keeps_them_all() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        assert!(hosts.active().is_none(), "no host yet");

        let studio = record_for(
            &pairing("studio.tail.ts.net", 47821),
            None,
            Some("macos".into()),
            10,
        );
        hosts.upsert(studio.clone()).unwrap();
        let air = record_for(
            &pairing("air.tail.ts.net", 47821),
            Some("Air".into()),
            None,
            20,
        );
        hosts.upsert(air.clone()).unwrap();

        // A device with one host has nothing to choose: the first is active.
        assert_eq!(hosts.active().unwrap().id, studio.address);
        assert_eq!(hosts.hosts().len(), 2);

        // Switching changes which string the engine dials, and only that.
        assert!(hosts.activate(&air.address).unwrap());
        assert_eq!(hosts.active_pairing().unwrap(), air.pairing);
        // Re-read from disk: the same list, the same choice.
        let again = book(dir.path());
        assert_eq!(again.active().unwrap().name, "Air");
        assert_eq!(again.hosts().len(), 2);
    }

    #[test]
    fn working_locally_keeps_every_host_and_does_not_fall_back_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        let studio = record_for(&pairing("studio.tail.ts.net", 47821), None, None, 1);
        let air = record_for(&pairing("air.tail.ts.net", 47821), None, None, 2);
        hosts.upsert(studio.clone()).unwrap();
        hosts.upsert(air.clone()).unwrap();
        assert_eq!(hosts.active().unwrap().id, studio.address);
        assert!(!hosts.is_local());

        // Explicitly local: no remote host is active, but none is forgotten.
        hosts.deactivate().unwrap();
        assert_eq!(hosts.hosts().len(), 2);
        assert!(hosts.active().is_none());
        assert!(hosts.active_pairing().is_none());
        assert!(hosts.is_local());
        // Re-read from disk: local mode persists, and adding another host does
        // not silently make it active either.
        let mut again = book(dir.path());
        assert!(again.active().is_none());
        assert!(again.is_local());
        again.upsert(studio.clone()).unwrap();
        assert!(again.active().is_none(), "adding while local stays local");
        assert_eq!(again.hosts().len(), 2);

        // Switching back to a paired host clears local mode.
        assert!(again.activate(&air.address).unwrap());
        assert!(!again.is_local());
        assert_eq!(again.active_pairing().unwrap(), air.pairing);
        let after = book(dir.path());
        assert_eq!(after.active().unwrap().id, air.address);
        assert_eq!(after.hosts().len(), 2);
    }

    #[test]
    fn a_peer_is_keyed_by_its_engine_device_id_and_a_pasted_host_string_is_not_a_peer() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        let mut peer = record_for(
            &pairing("air.tail.ts.net", 47821),
            Some("Air".into()),
            None,
            1,
        );
        peer.device_id = Some("device-air".into());
        let peer_pairing = peer.pairing.clone();
        hosts.upsert(peer).unwrap();
        // The host's own bearer is what a viewer pastes: its answer is
        // `host`, and that entry must never be dialed as a peer.
        let mut viewer = record_for(
            &pairing("studio.tail.ts.net", 47821),
            Some("Studio".into()),
            None,
            1,
        );
        viewer.device_id = Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID.into());
        hosts.upsert(viewer).unwrap();

        assert_eq!(
            hosts.peer_pairing("device-air").as_deref(),
            Some(peer_pairing.as_str())
        );
        assert!(hosts.peer_pairing("host").is_none());
        assert!(hosts.peer_pairing("device-unknown").is_none());
    }

    #[test]
    fn a_pairing_string_is_never_in_what_a_list_hands_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        hosts
            .upsert(record_for(
                &pairing("studio.tail.ts.net", 47821),
                None,
                None,
                1,
            ))
            .unwrap();
        // The record carries it (the engine dials with it)...
        assert!(hosts.hosts()[0].pairing().starts_with("crosspond-sync://"));
        // ...but the row a screen draws is the name and the address, and the
        // file itself is 0600.
        let row = &hosts.hosts()[0];
        assert_eq!(row.name, "Mac Studio");
        assert_eq!(row.address, "studio.tail.ts.net:47821");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(HostBook::path_for(dir.path(), None))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "the file holds bearers");
        }
    }

    #[test]
    fn removing_the_active_host_hands_over_to_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        let one = record_for(&pairing("one.ts.net", 1), None, None, 1);
        let two = record_for(&pairing("two.ts.net", 2), None, None, 2);
        hosts.upsert(one.clone()).unwrap();
        hosts.upsert(two.clone()).unwrap();
        assert!(hosts.activate(&two.address).unwrap());
        assert!(hosts.remove(&two.address).unwrap());
        assert_eq!(hosts.active().unwrap().id, one.address);
        assert!(
            !hosts.remove("nothing.ts.net:1").unwrap(),
            "nothing to remove"
        );
        // And the last one gone leaves no host at all.
        assert!(hosts.remove(&one.address).unwrap());
        assert!(hosts.active().is_none());
    }

    #[test]
    fn adding_the_same_address_again_replaces_its_row_rather_than_growing() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = book(dir.path());
        hosts
            .upsert(record_for(
                &pairing("studio.tail.ts.net", 47821),
                None,
                None,
                1,
            ))
            .unwrap();
        // Paired again (a re-pair mints a new bearer): one row, the new string.
        let mut again = pairing("studio.tail.ts.net", 47821);
        again.token = "fedcba9876543210".into();
        hosts
            .upsert(record_for(
                &again,
                Some("Mac Studio".into()),
                Some("macos".into()),
                5,
            ))
            .unwrap();
        assert_eq!(hosts.hosts().len(), 1);
        assert!(hosts.active_pairing().unwrap().contains(&again.token));
        assert_eq!(hosts.hosts()[0].platform.as_deref(), Some("macos"));
    }

    #[test]
    fn concurrent_identity_learning_keeps_every_row_and_uses_unique_temps() {
        let dir = tempfile::tempdir().unwrap();
        let path = HostBook::path_for(dir.path(), None);
        let mut book = HostBook::open(path.clone());
        for n in 0..16 {
            let paired = pairing(&format!("host{n}.ts.net"), 40000 + n);
            book.upsert(record_for(&paired, None, None, 1)).unwrap();
        }
        let handles: Vec<_> = (0..16)
            .map(|n| {
                let path = path.clone();
                let paired = pairing(&format!("host{n}.ts.net"), 40000 + n);
                std::thread::spawn(move || {
                    HostBook::learn_identity_at(
                        &path,
                        &paired.to_string(),
                        &format!("device-{n}"),
                        Some(&format!("host-device-{n}")),
                    )
                    .unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let book = HostBook::open(path);
        for n in 0..16 {
            let paired = pairing(&format!("host{n}.ts.net"), 40000 + n).to_string();
            let record = book
                .hosts()
                .into_iter()
                .find(|host| host.pairing == paired)
                .expect("row survived concurrent learning");
            assert_eq!(record.device_id.as_deref(), Some(format!("device-{n}").as_str()));
            assert_eq!(
                record.host_device_id.as_deref(),
                Some(format!("host-device-{n}").as_str())
            );
        }
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files left: {leftovers:?}");
    }

    #[test]
    fn concurrent_learning_and_user_upserts_keep_both_changes() {
        for _ in 0..12 {
            let dir = tempfile::tempdir().unwrap();
            let path = HostBook::path_for(dir.path(), None);
            let learned = pairing("learn.ts.net", 41001);
            let added = pairing("added.ts.net", 41002);
            let mut book = HostBook::open(path.clone());
            book.upsert(record_for(&learned, None, None, 1)).unwrap();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let learner = {
                let (path, learned, barrier) = (path.clone(), learned.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    HostBook::learn_identity_at(
                        &path,
                        &learned.to_string(),
                        "device-learned",
                        Some("host-learned"),
                    )
                    .unwrap();
                })
            };
            let adder = {
                let (path, added, barrier) = (path.clone(), added.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let mut book = HostBook::open(path);
                    book.upsert(record_for(&added, Some("Added".into()), None, 2))
                        .unwrap();
                })
            };
            learner.join().unwrap();
            adder.join().unwrap();
            let final_book = HostBook::open(path);
            let learned_row = final_book
                .hosts()
                .into_iter()
                .find(|host| host.pairing == learned.to_string())
                .expect("learned row survived");
            assert_eq!(
                learned_row.device_id.as_deref(),
                Some("device-learned")
            );
            assert_eq!(
                learned_row.host_device_id.as_deref(),
                Some("host-learned")
            );
            assert!(
                final_book
                    .hosts()
                    .iter()
                    .any(|host| host.pairing == added.to_string()),
                "concurrent upsert survived identity learning"
            );
        }
    }
}
