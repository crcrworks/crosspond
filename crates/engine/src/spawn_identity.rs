//! The thread-scoped identity a remote spawn runs as (ADR 0084 §3.5, slice S5).
//!
//! The target keeps the intent's bot/subbot row snapshot under
//! `{store root}/spawns/<spawnId>/identity.json`, and a `chat_id → spawnId`
//! index beside it (`identity-index.json`), so a later turn reads the identity
//! it was born with without waiting for a replica of the parent's row.
//!
//! The intent's `home` on the parent is recorded (`source_home`) but never
//! used: the run reads [`SpawnIdentity::home`], the copy on this device.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::{Bot, Subbot};

/// The identity a mesh thread was born with, as the run reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnIdentity {
    pub chat_id: String,
    pub spawn_id: String,
    /// The bot row the intent carried.
    pub bot: Bot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot: Option<Subbot>,
    /// The thread-scoped home on this device: where the run reads and writes.
    pub home: String,
    /// The absolute home on the parent. Recorded, never used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_home: Option<String>,
    /// When the copy was taken.
    pub taken_at: DateTime<Utc>,
    /// What this machine does not have (a missing MCP server, a skipped file):
    /// carried to the thread's note and to the receipt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

/// The store beside the spawn accept state: `{store root}/spawns`.
#[derive(Debug)]
pub struct SpawnIdentities {
    root: PathBuf,
    /// The index is one file shared by every spawn: its read-modify-write is
    /// serialized here, so two accepts landing together cannot lose an entry.
    index_lock: Mutex<()>,
}

impl SpawnIdentities {
    pub fn open(store_root: &Path) -> Self {
        Self {
            root: store_root.join("spawns"),
            index_lock: Mutex::new(()),
        }
    }

    fn path(&self, spawn_id: &str) -> PathBuf {
        self.root.join(spawn_id).join("identity.json")
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("identity-index.json")
    }

    /// The identity already recorded for `spawn_id`, when there is one.
    pub fn read(&self, spawn_id: &str) -> Option<SpawnIdentity> {
        let bytes = std::fs::read(self.path(spawn_id)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Record `identity`, and point the index at it. Written after the copy
    /// verifies, so a claim that crashed before the identity has none.
    pub fn write(&self, identity: &SpawnIdentity) -> Result<(), std::io::Error> {
        let path = self.path(&identity.spawn_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write_atomic(
            &path,
            &serde_json::to_vec(identity).map_err(std::io::Error::other)?,
        )?;
        let _guard = self
            .index_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut index = self.index();
        index.insert(identity.chat_id.clone(), identity.spawn_id.clone());
        write_atomic(
            &self.index_path(),
            &serde_json::to_vec(&index).map_err(std::io::Error::other)?,
        )
    }

    /// Every identity this device holds: the index, plus a scan of the spawn
    /// directories so an entry a lost read-modify-write dropped is still found
    /// at boot. The records themselves are the truth, the index is the shortcut.
    pub fn all(&self) -> Vec<SpawnIdentity> {
        let mut spawn_ids: std::collections::BTreeSet<String> =
            self.index().into_values().collect();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    spawn_ids.insert(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        let mut out: Vec<SpawnIdentity> = spawn_ids
            .iter()
            .filter_map(|spawn_id| self.read(spawn_id))
            .collect();
        out.sort_by(|a, b| a.spawn_id.cmp(&b.spawn_id));
        out
    }

    fn index(&self) -> BTreeMap<String, String> {
        std::fs::read(self.index_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}
