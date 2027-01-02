//! Owner-exclusive persistence for Shared Bot v1 (issue #1050, PR 1).
//!
//! The shared boundary is deliberately separate from the local `bots/` tree
//! and from personal bot homes. Everything stored here is explicitly shared;
//! personal `MEMORY.md`, `BOTS.md`, skills, workflows, credentials, and working
//! files are never read or copied by this module.
//!
//! On the owner device the layout is:
//!
//! ```text
//! <data_dir>/shared-bots/<sharedBotId>/
//!   shared-bot.json       SharedBot, members, profiles, messages, idempotency
//!   shared-memory.json    SharedMemoryEntry rows
//!   links.json            device-local SharedBotLink rows (not synced)
//! ```
//!
//! `SharedBot`, `SharedBotMember`, and `SharedMemoryEntry` writes go through
//! the pure shared ACL first, then are checked against the persisted membership
//! row, so a stale or revoked subject cannot write even if its request claims
//! an active state. Messages are append-only submissions accepted by the owner
//! with an assigned `seq`; the idempotency key is stored with the accepted
//! message so a retry returns the existing record instead of duplicating it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeron_doc::RegistryDoc;
use zeron_proto::{
    DeviceGrant, SharedAction, SharedBot, SharedBotDeviceLinkRequest, SharedBotLink,
    SharedBotMember, SharedBotMemberDevice, SharedBotRelease, SharedBotRole, SharedBotStatus,
    SharedMemberProfile, UserId, DEFAULT_SHARED_ROOM_ID, DEFAULT_SHARED_ROOM_TITLE,
    SharedMemberState, SharedMemoryEntry, SharedMemoryProposal, SharedMemoryProposalState,
    SharedMemoryRevision, SharedMessage, SharedMessageKind,
    SharedOutboxItem, SharedOutboxState, SharedResourceKind, SharedRoom, SharedSubject,
    check_shared_acl, check_shared_profile_write, shared_bot_device_link_payload,
    shared_bot_device_nonce_payload, valid_shared_bot_id, valid_shared_room_id,
};

use crate::EngineError;
use crate::user_identity::UserIdentityStore;

const SHARED_DOC_FILE: &str = "shared-bot.json";
const SHARED_MEMORY_FILE: &str = "shared-memory.json";
const LINKS_FILE: &str = "links.json";
const OUTBOX_FILE: &str = "outbox.json";
const MEMBERSHIP_FILE: &str = "membership.json";
const SHARED_BOT_RELEASE_FILE: &str = "shared-bot-release.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SharedBotDocFile {
    bot: Option<SharedBot>,
    members: Vec<SharedBotMember>,
    /// Per-device rows under each member. v1 documents have none and are read
    /// as every member having one legacy device row from `peerDeviceId`.
    devices: Vec<SharedBotMemberDevice>,
    profiles: Vec<SharedMemberProfile>,
    /// Owner-managed rooms of this Shared Bot. v1 documents have none and are
    /// read as one default `shared` room.
    rooms: Vec<SharedRoom>,
    messages: Vec<SharedMessage>,
    /// Member edit proposals for shared memory (Shared Bot v2 §5), kept in the
    /// owner's shared document and replicated read-only to member replicas.
    memory_proposals: Vec<SharedMemoryProposal>,
    /// Keyed by `member_id` and the request's idempotency key. Stored in the
    /// same atomic document as the message list so acceptance and dedupe move
    /// together.
    accepted_submissions: BTreeMap<String, String>,
    /// Keyed like `accepted_submissions` but for shared memory proposals, so
    /// proposal submission and dedupe move together with the proposal row.
    accepted_proposals: BTreeMap<String, String>,
    /// One-time nonces already consumed by add-device requests.
    used_device_nonces: Vec<String>,
    /// A member's pull-only replica of an owner-hosted Shared Bot. Local shared
    /// document writes are refused while this flag is set.
    replica: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SharedMemoryDocFile {
    entries: Vec<SharedMemoryEntry>,
    /// Every committed revision of every entry, append-only. Kept in the
    /// separate shared memory document and replicated read-only to members.
    revisions: Vec<SharedMemoryRevision>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LocalLinksFile {
    links: Vec<SharedBotLink>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LocalOutboxFile {
    items: Vec<SharedOutboxItem>,
}

/// A member message submission before the owner assigns its id and `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMessageDraft {
    pub room_id: String,
    pub author_member_id: String,
    pub author_device_id: String,
    #[serde(default)]
    pub kind: SharedMessageKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default = "default_now")]
    pub created_at: DateTime<Utc>,
}

fn default_now() -> DateTime<Utc> {
    Utc::now()
}

/// The owner-hosted Shared Bot document exported to a pull-only member replica.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotSnapshot {
    pub bot: SharedBot,
    #[serde(default)]
    pub members: Vec<SharedBotMember>,
    #[serde(default)]
    pub devices: Vec<SharedBotMemberDevice>,
    #[serde(default)]
    pub profiles: Vec<SharedMemberProfile>,
    #[serde(default)]
    pub rooms: Vec<SharedRoom>,
    #[serde(default)]
    pub messages: Vec<SharedMessage>,
    #[serde(default)]
    pub memory_proposals: Vec<SharedMemoryProposal>,
}

/// The owner-hosted Shared Memory document exported to a pull-only member replica.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharedBotMemorySnapshot {
    pub entries: Vec<SharedMemoryEntry>,
    #[serde(default)]
    pub revisions: Vec<SharedMemoryRevision>,
}

/// Where the last verified copy of a member's Shared Bot replica came from.
/// Device-local bookkeeping only: it is never synced or sent to a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharedBotSyncSource {
    Owner,
    Peer,
}

/// Device-local bookkeeping for a Shared Bot this device follows as a member.
/// It is deliberately separate from the shared documents and is never synced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSharedMembership {
    pub shared_bot_id: String,
    pub owner_device_id: String,
    pub member_id: String,
    pub state: SharedMemberState,
    /// The device id this local binding belongs to (Shared Bot v2 §3.4).
    /// Absent on v1 membership files, which read as the peer device of the
    /// local member row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// The User ID verified for this device, when one was presented.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Trust anchor for the owner device (Shared Bot v2 §6.1): the owner's
    /// User ID and device id are immutable; accepted releases must match both
    /// and verify with the owner device public key saved here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_device_public_key: Option<String>,
    /// The verified owner-device DeviceGrant observed at invite acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_device_grant: Option<DeviceGrant>,
    /// The source of the last verified replica (Shared Bot v2 §6.3): the
    /// owner device directly, or a paired active peer device fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_source: Option<SharedBotSyncSource>,
    /// The peer device that served the last verified release, when
    /// `sync_source` is `Peer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_peer_device_id: Option<String>,
    /// The last verified release epoch and generation, when the replica uses
    /// signed releases (legacy v1 owner-pull replicas have neither).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_generation: Option<u64>,
    /// When this device last verified its replica against the owner or a peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<DateTime<Utc>>,
}

/// The read-only Shared Bot projection the app subscribes to for the
/// Dashboard's shared-members widget. It carries only the owner-authored
/// document rows, member states, and member profiles (plus device-local links
/// and membership bookkeeping); never personal files, credentials, provider
/// configuration, or local paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotDocumentView {
    pub id: String,
    pub title: String,
    pub owner_member_id: String,
    pub owner_device_id: String,
    pub status: SharedBotStatus,
    pub share_messages: bool,
    pub share_memory: bool,
    pub members: Vec<SharedBotMember>,
    pub devices: Vec<SharedBotMemberDevice>,
    pub profiles: Vec<SharedMemberProfile>,
    pub links: Vec<SharedBotLink>,
    /// Active and archived rooms, in creation order (the default `shared`
    /// room first on v1 documents).
    pub rooms: Vec<SharedRoom>,
    /// The append-only shared room log, ordered by owner-assigned `seq`.
    pub messages: Vec<SharedMessage>,
    /// This device's local outbox rows (pending and accepted).
    pub outbox: Vec<SharedOutboxItem>,
    /// Current shared memory entries (owner copy or read-only replica).
    pub memory_entries: Vec<SharedMemoryEntry>,
    /// Retained revision history of shared memory entries, oldest first.
    pub memory_revisions: Vec<SharedMemoryRevision>,
    /// Shared memory edit proposals, including resolved ones for history.
    pub memory_proposals: Vec<SharedMemoryProposal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_membership: Option<LocalSharedMembership>,
    /// True on a member's pull-only replica; false on the owner's document.
    pub replica: bool,
}

struct ReleaseTrustAnchor {
    owner_device_public_key: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Persistence for Shared Bot documents rooted at `<data_dir>/shared-bots/`.
#[derive(Clone)]
pub struct SharedBotStore {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
    identity: UserIdentityStore,
}

impl SharedBotStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("shared-bots"),
            lock: Arc::new(Mutex::new(())),
            identity: UserIdentityStore::new(data_dir),
        }
    }

    pub fn identity(&self) -> &UserIdentityStore {
        &self.identity
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn bot_dir(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        Ok(self.root.join(shared_bot_id))
    }

    fn release_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(SHARED_BOT_RELEASE_FILE))
    }

    fn doc_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(SHARED_DOC_FILE))
    }

    fn memory_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(SHARED_MEMORY_FILE))
    }

    fn links_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(LINKS_FILE))
    }

    fn outbox_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(OUTBOX_FILE))
    }

    fn membership_path(&self, shared_bot_id: &str) -> Result<PathBuf, EngineError> {
        Ok(self.bot_dir(shared_bot_id)?.join(MEMBERSHIP_FILE))
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load_doc(&self, shared_bot_id: &str) -> Result<SharedBotDocFile, EngineError> {
        let mut doc: SharedBotDocFile = read_json_or_default(&self.doc_path(shared_bot_id)?)?;
        normalize_doc(&mut doc);
        Ok(doc)
    }

    fn load_memory(&self, shared_bot_id: &str) -> Result<SharedMemoryDocFile, EngineError> {
        read_json_or_default(&self.memory_path(shared_bot_id)?)
    }

    fn save_doc(&self, shared_bot_id: &str, doc: &SharedBotDocFile) -> Result<(), EngineError> {
        write_json_atomic(&self.doc_path(shared_bot_id)?, doc)
    }

    fn save_memory(
        &self,
        shared_bot_id: &str,
        memory: &SharedMemoryDocFile,
    ) -> Result<(), EngineError> {
        write_json_atomic(&self.memory_path(shared_bot_id)?, memory)
    }

    fn owner_identity_ready(&self) -> Result<bool, EngineError> {
        if self.identity.get_user_id()?.is_some() {
            return Ok(true);
        }
        Ok(self.identity.device_public_key()?.is_some())
    }

    fn auto_publish_release_locked(&self, shared_bot_id: &str) -> Result<(), EngineError> {
        if !self.owner_identity_ready()? {
            return Ok(());
        }
        self.publish_release_locked(shared_bot_id)?;
        Ok(())
    }

    fn save_doc_and_publish(
        &self,
        shared_bot_id: &str,
        doc: &SharedBotDocFile,
    ) -> Result<(), EngineError> {
        self.save_doc(shared_bot_id, doc)?;
        self.auto_publish_release_locked(shared_bot_id)?;
        Ok(())
    }

    fn save_memory_and_publish(
        &self,
        shared_bot_id: &str,
        memory: &SharedMemoryDocFile,
    ) -> Result<(), EngineError> {
        self.save_memory(shared_bot_id, memory)?;
        self.auto_publish_release_locked(shared_bot_id)?;
        Ok(())
    }

    fn load_release_locked(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<SharedBotRelease>, EngineError> {
        let path = self.release_path(shared_bot_id)?;
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
                EngineError::Other(format!(
                    "shared bots: invalid release {}: {error}",
                    path.display()
                ))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save_release_locked(
        &self,
        shared_bot_id: &str,
        release: &SharedBotRelease,
    ) -> Result<(), EngineError> {
        write_json_atomic(&self.release_path(shared_bot_id)?, release)
    }

    fn build_release_locked(
        &self,
        shared_bot_id: &str,
        epoch: u64,
        generation: u64,
    ) -> Result<SharedBotRelease, EngineError> {
        let doc = self.load_doc(shared_bot_id)?;
        if doc.replica {
            return Err(denied(
                "a member replica cannot publish a signed owner release",
            ));
        }
        let bot = require_bot(&doc, shared_bot_id)?.clone();
        let memory = self.load_memory(shared_bot_id)?;
        let owner_device_id = if bot.owner_device_id.trim().is_empty() {
            doc_owner_device_id(&doc, &bot)
        } else {
            bot.owner_device_id.clone()
        };
        if owner_device_id.trim().is_empty() {
            return Err(denied("shared bot has no owner device id for its release"));
        }
        let mut snapshot = SharedBotSnapshot {
            bot: bot.clone(),
            members: doc.members,
            devices: doc.devices,
            profiles: doc.profiles,
            rooms: doc.rooms,
            messages: doc.messages,
            memory_proposals: doc.memory_proposals,
        };
        snapshot.bot.owner_device_id = owner_device_id.clone();
        let memory_snapshot = SharedBotMemorySnapshot {
            entries: memory.entries,
            revisions: memory.revisions,
        };
        let doc_bytes = crate::shared_bots_sync::snapshot_to_document(
            &owner_device_id,
            &snapshot,
        )?
        .to_bytes()?;
        let memory_bytes = crate::shared_bots_sync::memory_to_document(
            &owner_device_id,
            &memory_snapshot,
        )?
        .to_bytes()?;
        let owner_user_id = self
            .identity
            .get_user_id()?
            .map(|view| view.user_id.to_string())
            .unwrap_or_default();
        let mut release = SharedBotRelease {
            shared_bot_id: shared_bot_id.to_string(),
            epoch,
            generation,
            owner_device_id,
            owner_user_id,
            issued_at: Utc::now(),
            bot_digest: sha256_hex(&doc_bytes),
            memory_digest: sha256_hex(&memory_bytes),
            bot_snapshot: B64.encode(&doc_bytes),
            memory_snapshot: B64.encode(&memory_bytes),
            signature: String::new(),
        };
        self.identity.sign_shared_bot_release(&mut release)?;
        crate::user_identity::verify_shared_bot_release_signature(
            &release,
            self.identity
                .device_public_key()?
                .as_deref()
                .ok_or_else(|| denied("shared bot owner device key is missing"))?,
        )?;
        Ok(release)
    }

    fn publish_release_locked(
        &self,
        shared_bot_id: &str,
    ) -> Result<SharedBotRelease, EngineError> {
        let existing = self.load_release_locked(shared_bot_id)?;
        let epoch = existing.as_ref().map(|release| release.epoch.max(1)).unwrap_or(1);
        let generation = existing
            .as_ref()
            .map(|release| release.generation)
            .unwrap_or(0)
            .saturating_add(1);
        let release = self.build_release_locked(shared_bot_id, epoch, generation)?;
        self.save_release_locked(shared_bot_id, &release)?;
        Ok(release)
    }

    /// Build and save the next generation of the signed release from the
    /// current both documents, keeping the same epoch. This is called after
    /// every committed owner write.
    pub fn publish_release(&self, shared_bot_id: &str) -> Result<SharedBotRelease, EngineError> {
        let _guard = self.lock();
        self.publish_release_locked(shared_bot_id)
    }

    /// Alias for [`SharedBotStore::publish_release`].
    pub fn create_release(&self, shared_bot_id: &str) -> Result<SharedBotRelease, EngineError> {
        self.publish_release(shared_bot_id)
    }

    /// Explicitly start a new authority epoch on the owner device (used when
    /// resuming ownership from backup). The generation restarts at 1.
    pub fn start_new_epoch(&self, shared_bot_id: &str) -> Result<SharedBotRelease, EngineError> {
        let _guard = self.lock();
        let epoch = self
            .load_release_locked(shared_bot_id)?
            .map(|release| release.epoch.max(1))
            .unwrap_or(0)
            .saturating_add(1);
        let release = self.build_release_locked(shared_bot_id, epoch, 1)?;
        self.save_release_locked(shared_bot_id, &release)?;
        Ok(release)
    }

    /// Read the latest stored release without verifying it. Prefer
    /// [`SharedBotStore::verified_latest_release`] before distributing it.
    pub fn latest_release(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<SharedBotRelease>, EngineError> {
        let _guard = self.lock();
        self.load_release_locked(shared_bot_id)
    }

    fn trust_anchor_for_release(
        &self,
        release: &SharedBotRelease,
    ) -> Result<ReleaseTrustAnchor, EngineError> {
        if !valid_shared_bot_id(&release.shared_bot_id) {
            return Err(denied(format!(
                "invalid shared bot id {:?}",
                release.shared_bot_id
            )));
        }
        if let Some(membership) = self.local_membership(&release.shared_bot_id)? {
            let owner_user_id = membership.owner_user_id.clone().ok_or_else(|| {
                denied(
                    "shared bot release cannot be verified: membership has no owner User ID trust anchor",
                )
            })?;
            let owner_device_public_key = membership
                .owner_device_public_key
                .clone()
                .ok_or_else(|| {
                    denied(
                        "shared bot release cannot be verified: membership has no owner device public key trust anchor",
                    )
                })?;
            if membership.owner_device_id != release.owner_device_id {
                return Err(denied(format!(
                    "shared bot release owner device id {:?} does not match the membership trust anchor {:?}",
                    release.owner_device_id, membership.owner_device_id
                )));
            }
            if owner_user_id != release.owner_user_id {
                return Err(denied(format!(
                    "shared bot release owner User ID {:?} does not match the membership trust anchor {:?}",
                    release.owner_user_id, owner_user_id
                )));
            }
            if let Some(grant) = membership.owner_device_grant.as_ref() {
                crate::user_identity::verify_device_grant(grant).map_err(|error| {
                    denied(format!(
                        "shared bot release owner DeviceGrant does not verify: {error}"
                    ))
                })?;
                if grant.user_id != owner_user_id
                    || grant.device_id != membership.owner_device_id
                    || grant.device_public_key != owner_device_public_key
                {
                    return Err(denied(
                        "shared bot release owner DeviceGrant does not match the membership trust anchor",
                    ));
                }
            }
            Ok(ReleaseTrustAnchor {
                owner_device_public_key,
            })
        } else {
            let doc = self.load_doc(&release.shared_bot_id)?;
            if doc.replica || doc.bot.is_none() {
                return Err(denied(
                    "shared bot release cannot be verified: this device has no membership trust anchor",
                ));
            }
            let bot = require_bot(&doc, &release.shared_bot_id)?;
            let owner_device_id = if bot.owner_device_id.trim().is_empty() {
                doc_owner_device_id(&doc, bot)
            } else {
                bot.owner_device_id.clone()
            };
            if owner_device_id != release.owner_device_id {
                return Err(denied(format!(
                    "shared bot release owner device id {:?} does not match the local owner document {:?}",
                    release.owner_device_id, owner_device_id
                )));
            }
            let local_user_id = self
                .identity
                .get_user_id()?
                .map(|view| view.user_id.to_string());
            if !release.owner_user_id.is_empty() {
                match local_user_id.as_deref() {
                    Some(current) if current == release.owner_user_id => {}
                    Some(current) => {
                        return Err(denied(format!(
                            "shared bot release owner User ID {:?} does not match this device User ID {:?}",
                            release.owner_user_id, current
                        )));
                    }
                    None => {
                        return Err(denied(
                            "shared bot release has an owner User ID but this device has no User ID trust anchor",
                        ));
                    }
                }
            }
            let owner_device_public_key = self
                .identity
                .device_public_key()?
                .or_else(|| {
                    doc.devices
                        .iter()
                        .find(|device| device.device_id == owner_device_id)
                        .and_then(|device| device.device_public_key.clone())
                })
                .ok_or_else(|| {
                    denied("shared bot release cannot be verified: owner device public key is missing")
                })?;
            Ok(ReleaseTrustAnchor {
                owner_device_public_key,
            })
        }
    }

    /// Decode both snapshot bytes from a release and verify each digest,
    /// shared bot id and owner device id. Does not verify the signature.
    pub fn decode_release_snapshots(
        &self,
        release: &SharedBotRelease,
    ) -> Result<(SharedBotSnapshot, SharedBotMemorySnapshot), EngineError> {
        let bot_bytes = B64.decode(&release.bot_snapshot).map_err(|error| {
            denied(format!(
                "shared bot release bot snapshot is not valid base64: {error}"
            ))
        })?;
        let memory_bytes = B64.decode(&release.memory_snapshot).map_err(|error| {
            denied(format!(
                "shared bot release memory snapshot is not valid base64: {error}"
            ))
        })?;
        let actual_bot_digest = sha256_hex(&bot_bytes);
        if release.bot_digest != actual_bot_digest {
            return Err(denied(format!(
                "shared bot release bot digest does not match its snapshot bytes (release {}, actual {})",
                release.bot_digest, actual_bot_digest
            )));
        }
        let actual_memory_digest = sha256_hex(&memory_bytes);
        if release.memory_digest != actual_memory_digest {
            return Err(denied(format!(
                "shared bot release memory digest does not match its snapshot bytes (release {}, actual {})",
                release.memory_digest, actual_memory_digest
            )));
        }
        let bot_doc = RegistryDoc::from_bytes(&bot_bytes, &release.owner_device_id)?;
        let snapshot = crate::shared_bots_sync::snapshot_from_document(&bot_doc)?;
        if snapshot.bot.id != release.shared_bot_id {
            return Err(denied(
                "shared bot release bot snapshot is for another shared bot",
            ));
        }
        if snapshot.bot.owner_device_id != release.owner_device_id {
            return Err(denied(
                "shared bot release bot snapshot owner device does not match the release header",
            ));
        }
        let memory_doc = RegistryDoc::from_bytes(&memory_bytes, &release.owner_device_id)?;
        let memory = crate::shared_bots_sync::memory_from_document(&memory_doc)?;
        Ok((snapshot, memory))
    }

    fn verify_release_locked(&self, release: &SharedBotRelease) -> Result<(), EngineError> {
        let anchor = self.trust_anchor_for_release(release)?;
        crate::user_identity::verify_shared_bot_release_signature(
            release,
            &anchor.owner_device_public_key,
        )
        .map_err(|error| {
            denied(format!(
                "shared bot release signature does not verify with the trusted owner device key: {error}"
            ))
        })?;
        self.decode_release_snapshots(release)?;
        Ok(())
    }

    /// Verify a release's signature against this device's trust anchor
    /// (owner document or member membership) and both snapshot digests.
    pub fn verify_release(&self, release: &SharedBotRelease) -> Result<(), EngineError> {
        let _guard = self.lock();
        self.verify_release_locked(release)
    }

    fn install_release_with_source(
        &self,
        release: &SharedBotRelease,
        from_peer: bool,
    ) -> Result<bool, EngineError> {
        let _guard = self.lock();
        self.verify_release_locked(release)?;
        let (snapshot, memory) = self.decode_release_snapshots(release)?;
        if snapshot
            .devices
            .iter()
            .any(|device| device.device_id == release.owner_device_id && device.legacy)
        {
            return Err(denied(
                "legacy v1 Shared Bot releases stay on owner-only pull until migrated and are not adopted through peer release sync",
            ));
        }
        let current = self.load_release_locked(&release.shared_bot_id)?;
        if let Some(current) = current.as_ref() {
            if release.epoch < current.epoch {
                return Err(denied(format!(
                    "shared bot release epoch {} is older than the current replica epoch {}",
                    release.epoch, current.epoch
                )));
            }
            if release.epoch == current.epoch {
                if release.generation < current.generation {
                    return Err(denied(format!(
                        "shared bot release generation {} is older than the current replica generation {}",
                        release.generation, current.generation
                    )));
                }
                if release.generation == current.generation {
                    if release.bot_digest == current.bot_digest
                        && release.memory_digest == current.memory_digest
                    {
                        return Ok(false);
                    }
                    tracing::warn!(
                        shared_bot = %release.shared_bot_id,
                        epoch = release.epoch,
                        generation = release.generation,
                        "shared bots: owner double-signature detected for the same epoch and generation; refusing to overwrite the current replica"
                    );
                    return Err(denied(format!(
                        "shared bot release double-signature (owner equivocation) at epoch {} generation {}: different digests are already adopted",
                        release.epoch, release.generation
                    )));
                }
            } else if from_peer {
                tracing::warn!(
                    shared_bot = %release.shared_bot_id,
                    current_epoch = current.epoch,
                    peer_epoch = release.epoch,
                    "shared bots: refusing to auto-adopt a new epoch supplied by a peer"
                );
                return Err(denied(format!(
                    "shared bot release from a peer cannot switch epoch from {} to {} without the owner",
                    current.epoch, release.epoch
                )));
            }
        }
        let bot_changed = self.install_replica_snapshot_locked(&snapshot)?;
        let memory_changed = self
            .install_replica_memory_locked(&release.shared_bot_id, &memory)?;
        self.save_release_locked(&release.shared_bot_id, release)?;
        Ok(bot_changed || memory_changed)
    }

    /// Adopt a verified release received from a peer. A newer epoch from a
    /// peer is refused; the owner or a directly received owner release must
    /// introduce an epoch change.
    pub fn install_release(&self, release: &SharedBotRelease) -> Result<bool, EngineError> {
        self.install_release_with_source(release, true)
    }

    /// Alias for [`SharedBotStore::install_release`].
    pub fn install_peer_release(
        &self,
        release: &SharedBotRelease,
    ) -> Result<bool, EngineError> {
        self.install_release(release)
    }

    /// Adopt a verified release received directly from the owner device. This
    /// is the only path that may switch to a newer owner-started epoch.
    pub fn install_release_from_owner(
        &self,
        release: &SharedBotRelease,
    ) -> Result<bool, EngineError> {
        self.install_release_with_source(release, false)
    }

    /// The latest stored release only when it verifies against this device's
    /// trust anchor, both digests match, and it is not a legacy v1 release.
    /// Used by peer serving so unsigned or mismatched documents are never
    /// distributed.
    pub fn verified_latest_release(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<SharedBotRelease>, EngineError> {
        let _guard = self.lock();
        let Some(release) = self.load_release_locked(shared_bot_id)? else {
            return Ok(None);
        };
        if let Some(membership) = self.local_membership(shared_bot_id)?
            && membership.state != SharedMemberState::Active
        {
            return Ok(None);
        }
        if let Err(error) = self.verify_release_locked(&release) {
            tracing::warn!(
                shared_bot = %shared_bot_id,
                %error,
                "shared bots: stored release did not verify and will not be served"
            );
            return Ok(None);
        }
        let (snapshot, _) = self.decode_release_snapshots(&release)?;
        if snapshot.bot.owner_device_id.trim().is_empty()
            || snapshot
                .devices
                .iter()
                .any(|device| device.device_id == release.owner_device_id && device.legacy)
        {
            return Ok(None);
        }
        Ok(Some(release))
    }

    /// This device's owner User ID and owner-device DeviceGrant for a locally
    /// owned Shared Bot, when identity material exists.
    pub fn owner_device_grant(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<(UserId, DeviceGrant)>, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        if doc.replica {
            return Ok(None);
        }
        let Some(bot) = doc.bot.as_ref() else {
            return Ok(None);
        };
        let owner_device_id = if bot.owner_device_id.trim().is_empty() {
            doc_owner_device_id(&doc, bot)
        } else {
            bot.owner_device_id.clone()
        };
        self.identity.local_device_grant(&owner_device_id)
    }

    /// Save the verified owner trust anchor on this member's membership.json.
    pub fn set_local_owner_trust_anchor(
        &self,
        shared_bot_id: &str,
        owner_user_id: &str,
        owner_device_public_key: &str,
        owner_device_grant: Option<&DeviceGrant>,
    ) -> Result<LocalSharedMembership, EngineError> {
        if !UserId::is_valid_str(owner_user_id) {
            return Err(denied(
                "owner trust anchor User ID must have the uid:<hex> shape",
            ));
        }
        if owner_device_public_key.trim().is_empty() {
            return Err(denied(
                "owner trust anchor needs an owner device public key",
            ));
        }
        let _guard = self.lock();
        let mut membership = self
            .local_membership(shared_bot_id)?
            .ok_or_else(|| denied(format!("no local membership for shared bot {shared_bot_id:?}")))?;
        if let Some(grant) = owner_device_grant {
            crate::user_identity::verify_device_grant(grant).map_err(|error| {
                denied(format!(
                    "owner trust anchor DeviceGrant does not verify: {error}"
                ))
            })?;
            if grant.user_id != owner_user_id
                || grant.device_id != membership.owner_device_id
                || grant.device_public_key != owner_device_public_key
            {
                return Err(denied(
                    "owner trust anchor DeviceGrant does not match the membership owner User ID and device",
                ));
            }
        }
        membership.owner_user_id = Some(owner_user_id.to_string());
        membership.owner_device_public_key = Some(owner_device_public_key.to_string());
        membership.owner_device_grant = owner_device_grant.cloned();
        self.save_membership(&membership)?;
        Ok(membership)
    }

    /// Record a successful replica verification (Shared Bot v2 §6.3). The
    /// source, verified epoch/generation, and timestamp are device-local: the
    /// UI uses them to distinguish owner sync from peer fallback and to show
    /// when the replica has gone stale. This never changes membership state.
    #[allow(clippy::too_many_arguments)]
    pub fn record_local_sync_state(
        &self,
        shared_bot_id: &str,
        source: SharedBotSyncSource,
        peer_device_id: Option<&str>,
        epoch: Option<u64>,
        generation: Option<u64>,
        verified_at: DateTime<Utc>,
    ) -> Result<LocalSharedMembership, EngineError> {
        let _guard = self.lock();
        let mut membership = self
            .local_membership(shared_bot_id)?
            .ok_or_else(|| denied(format!("no local membership for shared bot {shared_bot_id:?}")))?;
        membership.sync_source = Some(source);
        membership.sync_peer_device_id = if source == SharedBotSyncSource::Peer {
            peer_device_id.map(str::to_string)
        } else {
            None
        };
        membership.last_verified_epoch = epoch;
        membership.last_verified_generation = generation;
        membership.last_verified_at = Some(verified_at);
        self.save_membership(&membership)?;
        Ok(membership)
    }

    /// Alias for [`SharedBotStore::set_local_owner_trust_anchor`].
    pub fn set_local_membership_trust_anchor(
        &self,
        shared_bot_id: &str,
        owner_user_id: &str,
        owner_device_public_key: &str,
        owner_device_grant: Option<&DeviceGrant>,
    ) -> Result<LocalSharedMembership, EngineError> {
        self.set_local_owner_trust_anchor(
            shared_bot_id,
            owner_user_id,
            owner_device_public_key,
            owner_device_grant,
        )
    }

    fn save_links(&self, shared_bot_id: &str, links: &LocalLinksFile) -> Result<(), EngineError> {
        write_json_atomic(&self.links_path(shared_bot_id)?, links)
    }

    fn save_outbox(
        &self,
        shared_bot_id: &str,
        outbox: &LocalOutboxFile,
    ) -> Result<(), EngineError> {
        write_json_atomic(&self.outbox_path(shared_bot_id)?, outbox)
    }

    fn load_outbox(&self, shared_bot_id: &str) -> Result<LocalOutboxFile, EngineError> {
        read_json_or_default(&self.outbox_path(shared_bot_id)?)
    }

    /// Create a Shared Bot owned by `subject`. The owner member row is created
    /// in the same atomic write.
    pub fn create_shared_bot(
        &self,
        subject: &SharedSubject,
        bot: SharedBot,
    ) -> Result<SharedBot, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        if !valid_shared_bot_id(&bot.id) {
            return Err(denied(format!("invalid shared bot id {:?}", bot.id)));
        }
        if bot.owner_member_id != subject.member_id {
            return Err(denied(
                "the owner member must match the authenticated subject",
            ));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(&bot.id)?;
        ensure_writable(&doc, &bot.id)?;
        if doc.bot.is_some() {
            return Err(denied(format!("shared bot {:?} already exists", bot.id)));
        }
        let now = Utc::now();
        let mut bot = bot;
        bot.owner_device_id = subject.peer_device_id.clone();
        doc.bot = Some(bot.clone());
        doc.members = vec![SharedBotMember {
            shared_bot_id: bot.id.clone(),
            member_id: subject.member_id.clone(),
            peer_device_id: subject.peer_device_id.clone(),
            user_id: None,
            role: SharedBotRole::Owner,
            state: SharedMemberState::Active,
            joined_at: Some(now),
            revoked_at: None,
        }];
        doc.devices = vec![SharedBotMemberDevice {
            shared_bot_id: bot.id.clone(),
            member_id: subject.member_id.clone(),
            user_id: None,
            device_id: subject.peer_device_id.clone(),
            device_public_key: None,
            state: SharedMemberState::Active,
            grant_id: None,
            linked_at: Some(now),
            revoked_at: None,
            approved_by_device_id: None,
            legacy: false,
        }];
        ensure_default_room(&mut doc, now);
        self.save_doc(&bot.id, &doc)?;
        self.save_memory(&bot.id, &SharedMemoryDocFile::default())?;
        self.auto_publish_release_locked(&bot.id)?;
        
        Ok(bot)
    }

    /// Every room of a Shared Bot, including archived rooms, in creation order.
    pub fn rooms(&self, shared_bot_id: &str) -> Result<Vec<SharedRoom>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_doc(shared_bot_id)?.rooms)
    }

    /// Create a new owner-managed room. Only the authoritative owner device
    /// may write rooms; members hold no `SharedRoom` `Write`.
    pub fn create_room(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        room_id: &str,
        title: &str,
    ) -> Result<SharedRoom, EngineError> {
        ensure_allowed(subject, SharedResourceKind::SharedRoom, SharedAction::Write)?;
        if !valid_shared_room_id(room_id) {
            return Err(denied(format!("invalid shared room id {room_id:?}")));
        }
        let title = title.trim();
        if title.is_empty() {
            return Err(denied("a shared room needs a title"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        if doc.rooms.iter().any(|room| room.id == room_id) {
            return Err(denied(format!("shared room {room_id:?} already exists")));
        }
        let now = Utc::now();
        let room = SharedRoom {
            id: room_id.to_string(),
            shared_bot_id: shared_bot_id.to_string(),
            title: title.to_string(),
            created_at: now,
            updated_at: now,
            archived_at: None,
        };
        doc.rooms.push(room.clone());
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(room)
    }

    /// Rename an active room. Archived rooms are retained read-only until
    /// explicitly unarchived by its owner.
    pub fn update_room(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        room_id: &str,
        title: &str,
    ) -> Result<SharedRoom, EngineError> {
        ensure_allowed(subject, SharedResourceKind::SharedRoom, SharedAction::Write)?;
        let title = title.trim();
        if title.is_empty() {
            return Err(denied("a shared room needs a title"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let room = doc
            .rooms
            .iter_mut()
            .find(|room| room.id == room_id)
            .ok_or_else(|| denied(format!("shared room {room_id:?} does not exist")))?;
        if room.is_archived() {
            return Err(denied(format!("shared room {room_id:?} is archived")));
        }
        if room.title != title {
            room.title = title.to_string();
            room.updated_at = Utc::now();
        }
        let updated = room.clone();
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Alias named after the rename operation.
    pub fn rename_room(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        room_id: &str,
        title: &str,
    ) -> Result<SharedRoom, EngineError> {
        self.update_room(subject, shared_bot_id, room_id, title)
    }

    /// Archive or restore a room. Archiving keeps its history readable, rejects
    /// new posts to it, and moves pending local outbox rows targeting it to
    /// `blocked` so they are not retried automatically.
    pub fn set_room_archived(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        room_id: &str,
        archived: bool,
    ) -> Result<SharedRoom, EngineError> {
        ensure_allowed(subject, SharedResourceKind::SharedRoom, SharedAction::Write)?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let room = doc
            .rooms
            .iter_mut()
            .find(|room| room.id == room_id)
            .ok_or_else(|| denied(format!("shared room {room_id:?} does not exist")))?;
        if archived && !room.is_archived() {
            let now = Utc::now();
            room.archived_at = Some(now);
            room.updated_at = now;
        } else if !archived && room.is_archived() {
            room.archived_at = None;
            room.updated_at = Utc::now();
        }
        let updated = room.clone();
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        if archived {
            self.block_pending_outbox_for_inactive_rooms(shared_bot_id)?;
        }
        Ok(updated)
    }

    /// Alias named after the archive operation.
    pub fn archive_room(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        room_id: &str,
    ) -> Result<SharedRoom, EngineError> {
        self.set_room_archived(subject, shared_bot_id, room_id, true)
    }

    /// Update the owner-authored Shared Bot settings. The owner member cannot
    /// be changed by an update.
    pub fn update_shared_bot(
        &self,
        subject: &SharedSubject,
        bot: SharedBot,
    ) -> Result<SharedBot, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        if !valid_shared_bot_id(&bot.id) {
            return Err(denied(format!("invalid shared bot id {:?}", bot.id)));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(&bot.id)?;
        ensure_writable(&doc, &bot.id)?;
        let existing = require_bot(&doc, &bot.id)?.clone();
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        if existing.owner_member_id != subject.member_id
            || bot.owner_member_id != existing.owner_member_id
        {
            return Err(denied("only the owner may update this shared bot"));
        }
        let mut bot = bot;
        if bot.owner_device_id.trim().is_empty() {
            bot.owner_device_id = existing.owner_device_id.clone();
        }
        if !bot.owner_device_id.is_empty()
            && !existing.owner_device_id.is_empty()
            && bot.owner_device_id != existing.owner_device_id
        {
            return Err(denied("the owner device of a shared bot cannot be changed"));
        }
        doc.bot = Some(bot.clone());
        self.save_doc_and_publish(&bot.id, &doc)?;
        Ok(bot)
    }

    /// Invite a paired peer device as a member (v1 compatibility path). The
    /// synthesized device row is marked legacy until the first DeviceGrant is
    /// bound by the owner's local approval.
    pub fn invite_member(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        peer_device_id: &str,
    ) -> Result<SharedBotMember, EngineError> {
        self.invite_member_with_grant(
            subject,
            shared_bot_id,
            member_id,
            peer_device_id,
            None,
            None,
        )
    }

    /// Invite a paired peer device using the User ID of a valid DeviceGrant
    /// the invited device presented (Shared Bot v2 §3.4). The owner never
    /// invents a member from a free-form User ID string.
    pub fn invite_member_with_grant(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        peer_device_id: &str,
        user_id: Option<&str>,
        grant: Option<&DeviceGrant>,
    ) -> Result<SharedBotMember, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        validate_member_fields(member_id, peer_device_id)?;
        let mut resolved_user_id = user_id.map(str::to_string);
        if let Some(grant) = grant {
            crate::user_identity::verify_device_grant(grant)?;
            if grant.device_id != peer_device_id {
                return Err(denied(format!(
                    "the device grant is for device {:?}, not the invited peer device {peer_device_id:?}",
                    grant.device_id
                )));
            }
            if let Some(claimed) = resolved_user_id.as_deref()
                && claimed != grant.user_id.as_str()
            {
                return Err(denied(
                    "the invited User ID does not match the presented device grant",
                ));
            }
            resolved_user_id = Some(grant.user_id.as_str().to_string());
        }
        if let Some(user_id) = resolved_user_id.as_deref()
            && !zeron_proto::UserId::is_valid_str(user_id)
        {
            return Err(denied("a member User ID must have the uid:<hex> shape"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        if let Some(existing) = doc
            .members
            .iter()
            .find(|m| m.member_id == member_id)
            .cloned()
        {
            if existing.role == SharedBotRole::Member
                && existing.state == SharedMemberState::Invited
                && existing.peer_device_id == peer_device_id
            {
                if let Some(grant) = grant {
                    if let Some(row) = doc.devices.iter_mut().find(|d| {
                        d.member_id == member_id && d.device_id == peer_device_id
                    }) {
                        if row.state == SharedMemberState::Revoked {
                            return Err(denied(
                                "a revoked device cannot be re-invited with the same grant",
                            ));
                        }
                        row.user_id = Some(grant.user_id.as_str().to_string());
                        row.device_public_key = Some(grant.device_public_key.clone());
                        row.grant_id = Some(grant.grant_id.clone());
                        row.legacy = false;
                    }
                    if let Some(existing) = doc.members.iter_mut().find(|m| m.member_id == member_id) {
                        existing.user_id = Some(grant.user_id.as_str().to_string());
                        let updated = existing.clone();
                        self.save_doc_and_publish(shared_bot_id, &doc)?;
                        return Ok(updated);
                    }
                }
                return Ok(existing);
            }
            return Err(denied(format!(
                "member {member_id:?} already exists in this shared bot"
            )));
        }
        if let Some(existing_device) = doc.devices.iter().find(|d| d.device_id == peer_device_id) {
            if existing_device.state == SharedMemberState::Revoked {
                return Err(denied(format!(
                    "device {peer_device_id:?} was revoked; rejoin needs a new device key and a new device grant"
                )));
            }
            return Err(denied(format!(
                "device {peer_device_id:?} already belongs to member {:?}",
                existing_device.member_id
            )));
        }
        let member = SharedBotMember {
            shared_bot_id: shared_bot_id.to_string(),
            member_id: member_id.to_string(),
            peer_device_id: peer_device_id.to_string(),
            user_id: resolved_user_id.clone(),
            role: SharedBotRole::Member,
            state: SharedMemberState::Invited,
            joined_at: None,
            revoked_at: None,
        };
        let device = SharedBotMemberDevice {
            shared_bot_id: shared_bot_id.to_string(),
            member_id: member_id.to_string(),
            user_id: resolved_user_id,
            device_id: peer_device_id.to_string(),
            device_public_key: grant.map(|grant| grant.device_public_key.clone()),
            state: SharedMemberState::Invited,
            grant_id: grant.map(|grant| grant.grant_id.clone()),
            linked_at: None,
            revoked_at: None,
            approved_by_device_id: if grant.is_some() {
                Some(subject.peer_device_id.clone())
            } else {
                None
            },
            legacy: grant.is_none(),
        };
        doc.members.push(member.clone());
        doc.devices.push(device);
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(member)
    }

    /// Apply a member state transition and persist it. Only the active owner
    /// may move members; the owner's own row cannot be revoked.
    pub fn transition_member(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        next: SharedMemberState,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMember, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let member_role = doc
            .members
            .iter()
            .find(|m| m.member_id == member_id)
            .map(|m| m.role)
            .ok_or_else(|| denied(format!("member {member_id:?} is not in this shared bot")))?;
        if member_role == SharedBotRole::Owner && next != SharedMemberState::Active {
            return Err(denied("the owner membership cannot be revoked or unjoined"));
        }
        let updated = {
            let member = doc
                .members
                .iter_mut()
                .find(|m| m.member_id == member_id)
                .ok_or_else(|| denied(format!("member {member_id:?} is not in this shared bot")))?;
            member
                .transition_state(next, now)
                .map_err(|error| denied(error.to_string()))?;
            member.clone()
        };
        // Keep the member's device rows in step with the v1-style acceptance
        // and revocation transitions: accepting activates the invited device,
        // revoking the member revokes every device of that member.
        for device in doc.devices.iter_mut().filter(|d| d.member_id == member_id) {
            match next {
                SharedMemberState::Active => {
                    if device.state == SharedMemberState::Invited {
                        device
                            .transition_state(SharedMemberState::Active, now)
                            .map_err(|error| denied(error.to_string()))?;
                        device.approved_by_device_id = Some(subject.peer_device_id.clone());
                    }
                }
                SharedMemberState::Revoked => {
                    if device.state != SharedMemberState::Revoked {
                        device
                            .transition_state(SharedMemberState::Revoked, now)
                            .map_err(|error| denied(error.to_string()))?;
                    }
                }
                SharedMemberState::Invited => {}
            }
        }
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Upsert the caller's shared member profile. Active members write only
    /// their own profile; the active owner may write any active member's row.
    pub fn write_profile(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        profile: SharedMemberProfile,
    ) -> Result<SharedMemberProfile, EngineError> {
        ensure_allowed(subject, SharedResourceKind::Profile, SharedAction::Write)?;
        if profile.member_id.trim().is_empty() {
            return Err(denied("a profile needs a member id"));
        }
        if !check_shared_profile_write(subject, &profile.member_id) {
            return Err(denied("members may only write their own shared profile"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let target = doc
            .members
            .iter()
            .find(|m| m.member_id == profile.member_id)
            .ok_or_else(|| {
                denied(format!(
                    "member {:?} is not in this shared bot",
                    profile.member_id
                ))
            })?;
        if target.state != SharedMemberState::Active {
            return Err(denied("profiles of non-active members cannot be written"));
        }
        if let Some(existing) = doc
            .profiles
            .iter_mut()
            .find(|p| p.member_id == profile.member_id)
        {
            *existing = profile.clone();
        } else {
            doc.profiles.push(profile.clone());
        }
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(profile)
    }

    /// Insert or replace an owner-managed shared memory entry. Revision numbers
    /// must increase for an existing key, and every committed version is kept
    /// in the append-only history of the separate shared memory document.
    pub fn write_memory_entry(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        entry: SharedMemoryEntry,
    ) -> Result<SharedMemoryEntry, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemory,
            SharedAction::Write,
        )?;
        if entry.key.trim().is_empty() {
            return Err(denied("a shared memory entry needs a key"));
        }
        if entry.revision == 0 {
            return Err(denied("a shared memory entry needs revision >= 1"));
        }
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let mut memory = self.load_memory(shared_bot_id)?;
        if let Some(existing) = memory.entries.iter().find(|e| e.key == entry.key) {
            if entry.revision <= existing.revision {
                return Err(denied(format!(
                    "shared memory revision for {:?} must increase",
                    entry.key
                )));
            }
            record_revision(&mut memory.revisions, existing);
            if let Some(existing) = memory.entries.iter_mut().find(|e| e.key == entry.key) {
                *existing = entry.clone();
            }
        } else {
            memory.entries.push(entry.clone());
        }
        record_revision(&mut memory.revisions, &entry);
        self.save_memory_and_publish(shared_bot_id, &memory)?;
        Ok(entry)
    }

    /// Commit one owner-approved shared memory entry and mark the referenced
    /// open proposal accepted in the same owner-side operation. The proposal's
    /// key must match the edited entry; a changed body records
    /// `editedByOwner`.
    pub fn apply_memory_proposal(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        entry: SharedMemoryEntry,
        proposal_id: &str,
    ) -> Result<(SharedMemoryEntry, SharedMemoryProposal), EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemory,
            SharedAction::Write,
        )?;
        if entry.key.trim().is_empty() {
            return Err(denied("a shared memory entry needs a key"));
        }
        if entry.revision == 0 {
            return Err(denied("a shared memory entry needs revision >= 1"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let proposal = doc
            .memory_proposals
            .iter_mut()
            .find(|proposal| proposal.id == proposal_id)
            .ok_or_else(|| {
                denied(format!(
                    "shared memory proposal {proposal_id:?} does not exist in {shared_bot_id:?}"
                ))
            })?;
        if proposal.state != SharedMemoryProposalState::Open {
            return Err(denied(format!(
                "shared memory proposal {proposal_id:?} is not open (state {})",
                proposal.state.as_str()
            )));
        }
        if proposal.key != entry.key {
            return Err(denied(format!(
                "shared memory proposal {proposal_id:?} is for key {:?}, not {:?}",
                proposal.key, entry.key
            )));
        }
        let mut memory = self.load_memory(shared_bot_id)?;
        if let Some(existing) = memory.entries.iter().find(|e| e.key == entry.key) {
            if entry.revision <= existing.revision {
                return Err(denied(format!(
                    "shared memory revision for {:?} must increase",
                    entry.key
                )));
            }
            record_revision(&mut memory.revisions, existing);
            if let Some(existing) = memory.entries.iter_mut().find(|e| e.key == entry.key) {
                *existing = entry.clone();
            }
        } else {
            memory.entries.push(entry.clone());
        }
        record_revision(&mut memory.revisions, &entry);
        let edited_by_owner = proposal.body != entry.body;
        proposal.state = SharedMemoryProposalState::Accepted;
        proposal.resolved_at = Some(Utc::now());
        proposal.resolved_by_device_id = Some(subject.peer_device_id.clone());
        proposal.accepted_revision = Some(entry.revision);
        proposal.edited_by_owner = edited_by_owner;
        let updated_proposal = proposal.clone();
        self.save_memory(shared_bot_id, &memory)?;
        self.save_doc(shared_bot_id, &doc)?;
        self.auto_publish_release_locked(shared_bot_id)?;
        Ok((entry, updated_proposal))
    }

    /// Roll back one shared memory entry to a retained revision. The rollback
    /// itself is a new monotonic revision whose body is the chosen past body,
    /// so history stays append-only and a replica sees an ordinary update.
    pub fn rollback_memory_entry(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        key: &str,
        target_revision: u64,
    ) -> Result<SharedMemoryEntry, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemory,
            SharedAction::Write,
        )?;
        if key.trim().is_empty() {
            return Err(denied("a shared memory entry needs a key"));
        }
        if target_revision == 0 {
            return Err(denied("a shared memory entry needs revision >= 1"));
        }
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let mut memory = self.load_memory(shared_bot_id)?;
        let current = memory
            .entries
            .iter()
            .find(|entry| entry.key == key)
            .cloned()
            .ok_or_else(|| denied(format!("shared memory entry {key:?} does not exist")))?;
        let target = memory
            .revisions
            .iter()
            .find(|revision| revision.key == key && revision.revision == target_revision)
            .cloned()
            .or_else(|| (current.revision == target_revision).then(|| SharedMemoryRevision::from(&current)))
            .ok_or_else(|| {
                denied(format!(
                    "shared memory revision for {key:?} at revision {target_revision} was not found"
                ))
            })?;
        if current.revision == target_revision {
            return Ok(current);
        }
        let latest = memory
            .revisions
            .iter()
            .filter(|revision| revision.key == key)
            .map(|revision| revision.revision)
            .chain(std::iter::once(current.revision))
            .max()
            .unwrap_or(current.revision);
        let restored = SharedMemoryEntry {
            key: key.to_string(),
            body: target.body,
            revision: latest + 1,
            updated_at: Utc::now(),
        };
        record_revision(&mut memory.revisions, &current);
        record_revision(&mut memory.revisions, &restored);
        if let Some(existing) = memory.entries.iter_mut().find(|e| e.key == key) {
            *existing = restored.clone();
        }
        self.save_memory_and_publish(shared_bot_id, &memory)?;
        Ok(restored)
    }

    /// Submit one shared memory edit proposal. The owner pins the author to
    /// the authenticated subject, runs the shared redaction boundary again,
    /// and deduplicates by `(memberId, idempotencyKey)`. A failed redaction
    /// stores nothing and consumes no idempotency key.
    pub fn submit_memory_proposal(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        idempotency_key: &str,
        key: &str,
        body: &str,
        base_revision: Option<u64>,
        note: &str,
    ) -> Result<SharedMemoryProposal, EngineError> {
        self.submit_memory_proposal_with_filter(
            subject,
            shared_bot_id,
            idempotency_key,
            key,
            body,
            base_revision,
            note,
            &crate::shared_redaction::SharedRedactionFilter::global(),
        )
    }

    /// Same as [`submit_memory_proposal`](Self::submit_memory_proposal), with
    /// an explicit filter for deterministic tests.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_memory_proposal_with_filter(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        idempotency_key: &str,
        key: &str,
        body: &str,
        base_revision: Option<u64>,
        note: &str,
        filter: &crate::shared_redaction::SharedRedactionFilter,
    ) -> Result<SharedMemoryProposal, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemoryProposal,
            SharedAction::Write,
        )?;
        if idempotency_key.trim().is_empty() {
            return Err(denied("a shared memory proposal needs an idempotency key"));
        }
        let key = key.trim();
        if key.is_empty() {
            return Err(denied("a shared memory entry needs a key"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        // Owner-side boundary: run redaction before checking or consuming the
        // idempotency key, so a blocked attempt leaves no trace.
        let body = filter
            .filter_for_append(zeron_proto::SharedBoundaryInput::user(body))?
            .payload
            .text;
        let note = filter
            .filter_for_append(zeron_proto::SharedBoundaryInput::user(note))?
            .payload
            .text;
        let submission_key = submission_key(&subject.member_id, idempotency_key.trim());
        if let Some(existing_id) = doc.accepted_proposals.get(&submission_key) {
            let existing = doc
                .memory_proposals
                .iter()
                .find(|proposal| &proposal.id == existing_id)
                .cloned()
                .ok_or_else(|| denied("the previously accepted proposal row is missing"))?;
            if existing.key == key
                && existing.body == body
                && existing.base_revision == base_revision
                && existing.note == note
            {
                return Ok(existing);
            }
            return Err(denied(format!(
                "idempotency key {idempotency_key:?} was already used for a different shared memory proposal"
            )));
        }
        let proposal = SharedMemoryProposal {
            id: format!("shared-proposal-{}", crate::new_id()),
            key: key.to_string(),
            body,
            base_revision,
            note,
            author_member_id: subject.member_id.clone(),
            author_device_id: subject.peer_device_id.clone(),
            state: SharedMemoryProposalState::Open,
            created_at: Utc::now(),
            resolved_at: None,
            resolved_by_device_id: None,
            accepted_revision: None,
            edited_by_owner: false,
        };
        doc.memory_proposals.push(proposal.clone());
        doc.accepted_proposals
            .insert(submission_key, proposal.id.clone());
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(proposal)
    }

    /// Owner-side decline of an open shared memory proposal. Any other state
    /// is refused, so a resolved proposal cannot change twice.
    pub fn decline_memory_proposal(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        proposal_id: &str,
    ) -> Result<SharedMemoryProposal, EngineError> {
        if subject.role != SharedBotRole::Owner {
            return Err(denied("only the owner may decline a shared memory proposal"));
        }
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemoryProposal,
            SharedAction::Write,
        )?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let proposal = doc
            .memory_proposals
            .iter_mut()
            .find(|proposal| proposal.id == proposal_id)
            .ok_or_else(|| {
                denied(format!(
                    "shared memory proposal {proposal_id:?} does not exist in {shared_bot_id:?}"
                ))
            })?;
        if proposal.state != SharedMemoryProposalState::Open {
            return Err(denied(format!(
                "shared memory proposal {proposal_id:?} is not open (state {})",
                proposal.state.as_str()
            )));
        }
        proposal.state = SharedMemoryProposalState::Declined;
        proposal.resolved_at = Some(Utc::now());
        proposal.resolved_by_device_id = Some(subject.peer_device_id.clone());
        let updated = proposal.clone();
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Withdraw an open shared memory proposal by its author. The member id
    /// and author device must both match the authenticated subject.
    pub fn withdraw_memory_proposal(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        proposal_id: &str,
    ) -> Result<SharedMemoryProposal, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMemoryProposal,
            SharedAction::Write,
        )?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let proposal = doc
            .memory_proposals
            .iter_mut()
            .find(|proposal| proposal.id == proposal_id)
            .ok_or_else(|| {
                denied(format!(
                    "shared memory proposal {proposal_id:?} does not exist in {shared_bot_id:?}"
                ))
            })?;
        if proposal.author_member_id != subject.member_id
            || proposal.author_device_id != subject.peer_device_id
        {
            return Err(denied(
                "only the proposal's author device may withdraw it",
            ));
        }
        if proposal.state != SharedMemoryProposalState::Open {
            return Err(denied(format!(
                "shared memory proposal {proposal_id:?} is not open (state {})",
                proposal.state.as_str()
            )));
        }
        proposal.state = SharedMemoryProposalState::Withdrawn;
        proposal.resolved_at = Some(Utc::now());
        proposal.resolved_by_device_id = Some(subject.peer_device_id.clone());
        let updated = proposal.clone();
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Accept an append-only shared message submission. The owner assigns a
    /// monotonic `seq` per Shared Bot. Repeating the same idempotency key from
    /// the same member returns the already-accepted message without appending.
    ///
    /// The draft crosses the owner-side redaction boundary before it is
    /// appended. If redaction fails or leaves a secret-shaped residual, the
    /// call returns `EngineError::SharedRedaction` with a local preview and
    /// nothing is appended or recorded as accepted.
    pub fn submit_message(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        idempotency_key: &str,
        draft: SharedMessageDraft,
    ) -> Result<SharedMessage, EngineError> {
        self.submit_message_with_filter(
            subject,
            shared_bot_id,
            idempotency_key,
            draft,
            &crate::shared_redaction::SharedRedactionFilter::global(),
        )
    }

    /// Same as [`submit_message`](Self::submit_message), with an explicit
    /// filter (used for deterministic tests and non-global registries).
    pub fn submit_message_with_filter(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        idempotency_key: &str,
        draft: SharedMessageDraft,
        filter: &crate::shared_redaction::SharedRedactionFilter,
    ) -> Result<SharedMessage, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::SharedMessage,
            SharedAction::Write,
        )?;
        if idempotency_key.trim().is_empty() {
            return Err(denied("a message submission needs an idempotency key"));
        }
        if draft.author_member_id != subject.member_id
            || draft.author_device_id != subject.peer_device_id
        {
            return Err(denied(
                "a message submission must be attributed to the authenticated member and device",
            ));
        }
        if draft.room_id.trim().is_empty() {
            return Err(denied("a shared message needs a room id"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let submission_key = submission_key(&subject.member_id, idempotency_key);
        if let Some(existing_id) = doc.accepted_submissions.get(&submission_key) {
            if let Some(existing) = doc.messages.iter().find(|m| &m.id == existing_id) {
                return Ok(existing.clone());
            }
        }
        // A room must exist and still be active before an idempotency key or
        // seq is consumed. `replyTo` must point at a message in the same room.
        validate_message_target(&doc, &draft.room_id, draft.reply_to.as_deref())?;
        // Owner-side boundary: re-run redaction even if the sender already did.
        // Failures return before seq/state/doc mutation, so a blocked attempt
        // does not consume its idempotency key or append anything.
        let filtered = filter.filter_draft_for_append(&draft)?;
        let seq = doc
            .messages
            .iter()
            .map(|message| message.seq)
            .max()
            .unwrap_or(0)
            + 1;
        let message = SharedMessage {
            id: format!("shared-message-{}", crate::new_id()),
            seq,
            room_id: draft.room_id,
            author_member_id: draft.author_member_id,
            author_device_id: draft.author_device_id,
            kind: filtered.payload.kind,
            text: filtered.payload.text,
            reply_to: filtered.payload.reply_to,
            created_at: draft.created_at,
        };
        doc.messages.push(message.clone());
        doc.accepted_submissions
            .insert(submission_key, message.id.clone());
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(message)
    }

    /// Link a local bot to a Shared Bot on this device. Links are device-local
    /// and never enter the shared documents.
    pub fn link_local_bot(
        &self,
        shared_bot_id: &str,
        local_bot_id: &str,
        followed_at: DateTime<Utc>,
    ) -> Result<SharedBotLink, EngineError> {
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        if local_bot_id.trim().is_empty() {
            return Err(denied("a local bot link needs a local bot id"));
        }
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let mut links = read_json_or_default::<LocalLinksFile>(&self.links_path(shared_bot_id)?)?;
        let link = SharedBotLink {
            shared_bot_id: shared_bot_id.to_string(),
            local_bot_id: local_bot_id.to_string(),
            followed_at,
        };
        if let Some(existing) = links
            .links
            .iter_mut()
            .find(|link| link.local_bot_id == local_bot_id)
        {
            *existing = link.clone();
        } else {
            links.links.push(link.clone());
        }
        self.save_links(shared_bot_id, &links)?;
        Ok(link)
    }

    /// Remove one device-local local-bot link. Returns whether a link was
    /// present.
    pub fn unlink_local_bot(
        &self,
        shared_bot_id: &str,
        local_bot_id: &str,
    ) -> Result<bool, EngineError> {
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        if local_bot_id.trim().is_empty() {
            return Err(denied("a local bot link needs a local bot id"));
        }
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let mut links = read_json_or_default::<LocalLinksFile>(&self.links_path(shared_bot_id)?)?;
        let before = links.links.len();
        links.links.retain(|link| link.local_bot_id != local_bot_id);
        let removed = links.links.len() != before;
        if removed {
            self.save_links(shared_bot_id, &links)?;
        }
        Ok(removed)
    }

    /// Every device-local outbox row for a Shared Bot, in insertion order.
    pub fn outbox(&self, shared_bot_id: &str) -> Result<Vec<SharedOutboxItem>, EngineError> {
        let _guard = self.lock();
        require_bot(&self.load_doc(shared_bot_id)?, shared_bot_id)?;
        Ok(self.load_outbox(shared_bot_id)?.items)
    }

    /// Pending outbox rows only: the ones a flush still needs to submit.
    pub fn pending_outbox(
        &self,
        shared_bot_id: &str,
    ) -> Result<Vec<SharedOutboxItem>, EngineError> {
        Ok(self
            .outbox(shared_bot_id)?
            .into_iter()
            .filter(|item| item.state == SharedOutboxState::Pending)
            .collect())
    }

    /// Store an already-redacted outbox item on a member device. Repeating
    /// the same `idempotencyKey` returns the existing row unchanged.
    pub fn enqueue_outbox_item(
        &self,
        shared_bot_id: &str,
        mut item: SharedOutboxItem,
    ) -> Result<SharedOutboxItem, EngineError> {
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        if item.shared_bot_id != shared_bot_id {
            return Err(denied(
                "an outbox item must belong to the Shared Bot it is stored under",
            ));
        }
        if item.idempotency_key.trim().is_empty() {
            return Err(denied("an outbox item needs an idempotency key"));
        }
        if item.room_id.trim().is_empty() {
            return Err(denied("an outbox item needs a room id"));
        }
        item.kind = item.payload.kind;
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        validate_message_target(&doc, &item.room_id, item.payload.reply_to.as_deref())?;
        let Some(membership) = self.local_membership(shared_bot_id)? else {
            return Err(denied(format!(
                "no local membership for {shared_bot_id:?}"
            )));
        };
        match membership.state {
            SharedMemberState::Revoked => {
                return Err(denied(format!(
                    "member {:?} is revoked; submissions are stopped",
                    membership.member_id
                )));
            }
            SharedMemberState::Invited => {
                return Err(denied(format!(
                    "member {:?} is not active yet",
                    membership.member_id
                )));
            }
            SharedMemberState::Active => {}
        }
        let mut outbox = self.load_outbox(shared_bot_id)?;
        if let Some(existing) = outbox
            .items
            .iter()
            .find(|row| row.idempotency_key == item.idempotency_key)
        {
            return Ok(existing.clone());
        }
        item.state = SharedOutboxState::Pending;
        outbox.items.push(item.clone());
        self.save_outbox(shared_bot_id, &outbox)?;
        Ok(item)
    }

    /// Validate and redact a member's draft at the sender boundary before
    /// putting it in the outbox. A blocked draft writes nothing: neither the
    /// outbox nor any idempotency key is consumed.
    pub fn enqueue_outbox_with_filter(
        &self,
        shared_bot_id: &str,
        idempotency_key: &str,
        draft: &SharedMessageDraft,
        filter: &crate::shared_redaction::SharedRedactionFilter,
    ) -> Result<SharedOutboxItem, EngineError> {
        if idempotency_key.trim().is_empty() {
            return Err(denied("an outbox item needs an idempotency key"));
        }
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let Some(membership) = self.local_membership(shared_bot_id)? else {
            return Err(denied(format!(
                "no local membership for {shared_bot_id:?}"
            )));
        };
        if draft.author_member_id != membership.member_id {
            return Err(denied(
                "a member may only submit as their own member id",
            ));
        }
        match membership.state {
            SharedMemberState::Revoked => {
                return Err(denied(format!(
                    "member {:?} is revoked; submissions are stopped",
                    membership.member_id
                )));
            }
            SharedMemberState::Invited => {
                return Err(denied(format!(
                    "member {:?} is not active yet",
                    membership.member_id
                )));
            }
            SharedMemberState::Active => {}
        }
        let mut outbox = self.load_outbox(shared_bot_id)?;
        if let Some(existing) = outbox
            .items
            .iter()
            .find(|row| row.idempotency_key == idempotency_key.trim())
        {
            return Ok(existing.clone());
        }
        validate_message_target(&doc, &draft.room_id, draft.reply_to.as_deref())?;
        let filtered = filter
            .filter_draft_for_send(draft)
            .map_err(|blocked| EngineError::Other(format!("shared bots: {blocked}")))?;
        let item = SharedOutboxItem {
            idempotency_key: idempotency_key.trim().to_string(),
            shared_bot_id: shared_bot_id.to_string(),
            room_id: draft.room_id.clone(),
            kind: filtered.payload.kind,
            payload: filtered.payload,
            state: SharedOutboxState::Pending,
        };
        outbox.items.push(item.clone());
        self.save_outbox(shared_bot_id, &outbox)?;
        Ok(item)
    }

    /// Mark an outbox row accepted after the owner returned the committed
    /// message. Repeating the same accepted row is idempotent.
    pub fn mark_outbox_accepted(
        &self,
        shared_bot_id: &str,
        idempotency_key: &str,
        message: &SharedMessage,
    ) -> Result<SharedOutboxItem, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let membership = self.local_membership(shared_bot_id)?.ok_or_else(|| {
            denied(format!(
                "no local membership for {shared_bot_id:?}"
            ))
        })?;
        if message.author_member_id != membership.member_id {
            return Err(denied(
                "the accepted message does not belong to this member",
            ));
        }
        let mut outbox = self.load_outbox(shared_bot_id)?;
        let Some(existing) = outbox
            .items
            .iter_mut()
            .find(|row| row.idempotency_key == idempotency_key)
        else {
            return Err(denied(format!(
                "no outbox item for idempotency key {idempotency_key:?}"
            )));
        };
        existing.state = SharedOutboxState::Accepted;
        let updated = existing.clone();
        self.save_outbox(shared_bot_id, &outbox)?;
        Ok(updated)
    }

    /// Stop automatic retries for one outbox row after the owner rejected its
    /// target room (archived or deleted). The row keeps its payload so the
    /// person can move it to another room or discard it.
    pub fn mark_outbox_blocked(
        &self,
        shared_bot_id: &str,
        idempotency_key: &str,
    ) -> Result<SharedOutboxItem, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let mut outbox = self.load_outbox(shared_bot_id)?;
        let Some(existing) = outbox
            .items
            .iter_mut()
            .find(|row| row.idempotency_key == idempotency_key)
        else {
            return Err(denied(format!(
                "no outbox item for idempotency key {idempotency_key:?}"
            )));
        };
        if existing.state == SharedOutboxState::Pending {
            existing.state = SharedOutboxState::Blocked;
        }
        let updated = existing.clone();
        self.save_outbox(shared_bot_id, &outbox)?;
        Ok(updated)
    }

    fn block_pending_outbox_for_inactive_rooms(
        &self,
        shared_bot_id: &str,
    ) -> Result<(), EngineError> {
        let rooms = self.load_doc(shared_bot_id)?.rooms;
        let active: std::collections::BTreeSet<&str> = rooms
            .iter()
            .filter(|room| !room.is_archived())
            .map(|room| room.id.as_str())
            .collect();
        let mut outbox = self.load_outbox(shared_bot_id)?;
        let mut changed = false;
        for item in &mut outbox.items {
            if item.state == SharedOutboxState::Pending
                && !active.contains(item.room_id.as_str())
            {
                item.state = SharedOutboxState::Blocked;
                changed = true;
            }
        }
        if changed {
            self.save_outbox(shared_bot_id, &outbox)?;
        }
        Ok(())
    }

    /// Remove one device-local outbox row (for example a pending item the
    /// person withdraws before it is accepted).
    pub fn discard_outbox_item(
        &self,
        shared_bot_id: &str,
        idempotency_key: &str,
    ) -> Result<bool, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let mut outbox = self.load_outbox(shared_bot_id)?;
        let before = outbox.items.len();
        outbox
            .items
            .retain(|row| row.idempotency_key != idempotency_key);
        let removed = outbox.items.len() != before;
        if removed {
            self.save_outbox(shared_bot_id, &outbox)?;
        }
        Ok(removed)
    }

    /// All Shared Bots hosted under this data directory, sorted by id.
    pub fn list(&self) -> Result<Vec<SharedBot>, EngineError> {
        let _guard = self.lock();
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut bots = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_shared_bot_id(&name) {
                continue;
            }
            let doc = self.load_doc(&name)?;
            if let Some(bot) = doc.bot {
                if bot.id == name {
                    bots.push(bot);
                }
            }
        }
        bots.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(bots)
    }

    pub fn bot(&self, shared_bot_id: &str) -> Result<Option<SharedBot>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_doc(shared_bot_id)?.bot)
    }

    /// Every local Shared Bot document (owner copy or member replica) as the
    /// app's read-only shared-members widget sees it, sorted by id.
    pub fn documents(&self) -> Result<Vec<SharedBotDocumentView>, EngineError> {
        let _guard = self.lock();
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut views = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_shared_bot_id(&name) {
                continue;
            }
            let doc = self.load_doc(&name)?;
            let Some(bot) = doc.bot else {
                continue;
            };
            if bot.id != name {
                continue;
            }
            let links = read_json_or_default::<LocalLinksFile>(&self.links_path(&name)?)?.links;
            let outbox = self.load_outbox(&name)?.items;
            let memory = self.load_memory(&name)?;
            let mut memory_revisions = memory.revisions;
            memory_revisions.sort_by(|a, b| a.key.cmp(&b.key).then(a.revision.cmp(&b.revision)));
            let mut messages = doc.messages;
            messages.sort_by_key(|message| message.seq);
            let membership_path = self.membership_path(&name)?;
            let local_membership = match std::fs::read(&membership_path) {
                Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(|error| {
                    EngineError::Other(format!(
                        "shared bots: invalid membership {}: {error}",
                        membership_path.display()
                    ))
                })?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            views.push(SharedBotDocumentView {
                id: bot.id,
                title: bot.title,
                owner_member_id: bot.owner_member_id,
                owner_device_id: bot.owner_device_id,
                status: bot.status,
                share_messages: bot.share_messages,
                share_memory: bot.share_memory,
                members: doc.members,
                devices: doc.devices,
                profiles: doc.profiles,
                links,
                rooms: doc.rooms,
                messages,
                outbox,
                memory_entries: memory.entries,
                memory_revisions,
                memory_proposals: doc.memory_proposals,
                local_membership,
                replica: doc.replica,
            });
        }
        views.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(views)
    }

    pub fn members(&self, shared_bot_id: &str) -> Result<Vec<SharedBotMember>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_doc(shared_bot_id)?.members)
    }

    pub fn member(
        &self,
        shared_bot_id: &str,
        member_id: &str,
    ) -> Result<Option<SharedBotMember>, EngineError> {
        let _guard = self.lock();
        Ok(self
            .load_doc(shared_bot_id)?
            .members
            .into_iter()
            .find(|member| member.member_id == member_id))
    }

    pub fn profiles(&self, shared_bot_id: &str) -> Result<Vec<SharedMemberProfile>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_doc(shared_bot_id)?.profiles)
    }

    pub fn messages(&self, shared_bot_id: &str) -> Result<Vec<SharedMessage>, EngineError> {
        let _guard = self.lock();
        let mut messages = self.load_doc(shared_bot_id)?.messages;
        messages.sort_by_key(|message| message.seq);
        Ok(messages)
    }

    pub fn memory_entries(
        &self,
        shared_bot_id: &str,
    ) -> Result<Vec<SharedMemoryEntry>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_memory(shared_bot_id)?.entries)
    }

    /// The retained shared memory revision history, optionally for one key,
    /// ordered by key then ascending revision.
    pub fn memory_revisions(
        &self,
        shared_bot_id: &str,
        key: Option<&str>,
    ) -> Result<Vec<SharedMemoryRevision>, EngineError> {
        let _guard = self.lock();
        let mut revisions = self
            .load_memory(shared_bot_id)?
            .revisions
            .into_iter()
            .filter(|revision| key.is_none_or(|key| revision.key == key))
            .collect::<Vec<_>>();
        revisions.sort_by(|a, b| a.key.cmp(&b.key).then(a.revision.cmp(&b.revision)));
        Ok(revisions)
    }

    /// Shared memory edit proposals stored in the owner document (or its
    /// read-only replica), in insertion order.
    pub fn memory_proposals(
        &self,
        shared_bot_id: &str,
    ) -> Result<Vec<SharedMemoryProposal>, EngineError> {
        let _guard = self.lock();
        Ok(self.load_doc(shared_bot_id)?.memory_proposals)
    }

    pub fn links(&self, shared_bot_id: &str) -> Result<Vec<SharedBotLink>, EngineError> {
        let _guard = self.lock();
        Ok(read_json_or_default::<LocalLinksFile>(&self.links_path(shared_bot_id)?)?.links)
    }

    /// The local member binding for a Shared Bot this device was invited to.
    pub fn local_membership(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<LocalSharedMembership>, EngineError> {
        let path = self.membership_path(shared_bot_id)?;
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
                EngineError::Other(format!(
                    "shared bots: invalid membership {}: {error}",
                    path.display()
                ))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Every local member binding under this data directory, sorted by id.
    pub fn local_memberships(&self) -> Result<Vec<LocalSharedMembership>, EngineError> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut memberships = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_shared_bot_id(&name) {
                continue;
            }
            if let Some(membership) = self.local_membership(&name)? {
                memberships.push(membership);
            }
        }
        memberships.sort_by(|a, b| a.shared_bot_id.cmp(&b.shared_bot_id));
        Ok(memberships)
    }

    fn save_membership(
        &self,
        membership: &LocalSharedMembership,
    ) -> Result<(), EngineError> {
        write_json_atomic(
            &self.membership_path(&membership.shared_bot_id)?,
            membership,
        )
    }

    /// Every device row of a Shared Bot, optionally limited to one member.
    pub fn member_devices(
        &self,
        shared_bot_id: &str,
        member_id: Option<&str>,
    ) -> Result<Vec<SharedBotMemberDevice>, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        Ok(doc
            .devices
            .into_iter()
            .filter(|device| member_id.is_none_or(|id| device.member_id == id))
            .collect())
    }

    /// Record this device's public key on an existing device row. The local
    /// existing device presents its key before signing an add-device request.
    pub fn bind_member_device_public_key(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        device_id: &str,
        device_public_key: &str,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let device = doc
            .devices
            .iter_mut()
            .find(|device| device.member_id == member_id && device.device_id == device_id)
            .ok_or_else(|| denied(format!("device {device_id:?} is not in this shared bot")))?;
        if device.state == SharedMemberState::Revoked {
            return Err(denied(format!(
                "device {device_id:?} is revoked"
            )));
        }
        if let Some(existing) = device.device_public_key.as_deref()
            && existing != device_public_key
        {
            return Err(denied(format!(
                "device {device_id:?} already has a different public key"
            )));
        }
        device.device_public_key = Some(device_public_key.to_string());
        let updated = device.clone();
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Add a second or later device to an existing active member (Shared Bot
    /// v2 §3.4). Both signatures are checked before a device row is created,
    /// and the User ID is taken from the verified `DeviceGrant`, never from an
    /// unchecked caller string. A user-key signature alone can never add a
    /// device because `existing_device_signature` is required as well.
    pub fn link_member_device(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        request: &SharedBotDeviceLinkRequest,
        grant: &DeviceGrant,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        if request.shared_bot_id != shared_bot_id {
            return Err(denied("the device link request names a different shared bot"));
        }
        if request.member_id.trim().is_empty()
            || request.device_id.trim().is_empty()
            || request.device_public_key.trim().is_empty()
            || request.nonce.trim().is_empty()
            || request.existing_device_id.trim().is_empty()
            || request.user_id.trim().is_empty()
        {
            return Err(denied(
                "a device link request needs member, user, device, nonce, and signing device ids",
            ));
        }
        if !zeron_proto::UserId::is_valid_str(&request.user_id) {
            return Err(denied("a member User ID must have the uid:<hex> shape"));
        }
        if !zeron_proto::UserId::is_valid_str(grant.user_id.as_str()) {
            return Err(denied("the device grant User ID is not valid"));
        }
        crate::user_identity::verify_device_grant(grant)?;
        if grant.user_id.as_str() != request.user_id {
            return Err(denied(
                "the device grant User ID does not match the add-device request",
            ));
        }
        if grant.device_id != request.device_id {
            return Err(denied(
                "the device grant device id does not match the add-device request",
            ));
        }
        if grant.device_public_key != request.device_public_key {
            return Err(denied(
                "the device grant public key does not match the add-device request",
            ));
        }
        if request.device_id == request.existing_device_id {
            return Err(denied("a device cannot be added to itself"));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let member = doc
            .members
            .iter()
            .find(|member| member.member_id == request.member_id)
            .cloned()
            .ok_or_else(|| denied(format!("member {:?} is not in this shared bot", request.member_id)))?;
        if member.state == SharedMemberState::Revoked {
            return Err(denied(format!(
                "member {:?} is revoked; devices cannot be added",
                member.member_id
            )));
        }
        let member_user_id = member.user_id.clone().ok_or_else(|| {
            denied(
                "a legacy member must be bound to its User ID by local owner approval before adding a device",
            )
        })?;
        if member_user_id != request.user_id {
            return Err(denied(
                "the add-device User ID does not match the member's bound User ID",
            ));
        }
        let existing_device = doc
            .devices
            .iter()
            .find(|device| {
                device.member_id == request.member_id
                    && device.device_id == request.existing_device_id
            })
            .cloned()
            .ok_or_else(|| {
                denied(format!(
                    "the signing device {:?} is not a device of member {:?}",
                    request.existing_device_id, request.member_id
                ))
            })?;
        if existing_device.state != SharedMemberState::Active {
            return Err(denied(format!(
                "the signing device {:?} is not active",
                existing_device.device_id
            )));
        }
        // Idempotent retry for the already-active same device/grant.
        if let Some(existing) = doc
            .devices
            .iter()
            .find(|device| device.device_id == request.device_id)
        {
            if existing.state == SharedMemberState::Revoked {
                return Err(denied(format!(
                    "device {:?} was revoked; rejoin needs a new device key and a new device grant",
                    request.device_id
                )));
            }
            if existing.member_id != request.member_id {
                return Err(denied(format!(
                    "device {:?} already belongs to another member",
                    request.device_id
                )));
            }
            if existing.state == SharedMemberState::Active
                && existing.grant_id.as_deref() == Some(grant.grant_id.as_str())
            {
                return Ok(existing.clone());
            }
            return Err(denied(format!(
                "device {:?} is already known in this shared bot",
                request.device_id
            )));
        }
        if doc.used_device_nonces.iter().any(|used| used == &request.nonce) {
            return Err(denied("the add-device nonce was already used"));
        }
        let existing_public_key = existing_device
            .device_public_key
            .as_deref()
            .ok_or_else(|| {
                denied(
                    "the existing device row has no device public key to verify its signature",
                )
            })?;
        let payload = shared_bot_device_link_payload(request);
        crate::user_identity::verify_device_signature(
            existing_public_key,
            &payload,
            &request.existing_device_signature,
        )?;
        let nonce_payload = shared_bot_device_nonce_payload(&request.nonce);
        if crate::user_identity::verify_device_signature(
            &request.device_public_key,
            &payload,
            &request.device_signature,
        )
        .is_err()
        {
            crate::user_identity::verify_device_signature(
                &request.device_public_key,
                &nonce_payload,
                &request.device_signature,
            )?;
        }
        let device = SharedBotMemberDevice {
            shared_bot_id: shared_bot_id.to_string(),
            member_id: request.member_id.clone(),
            user_id: Some(request.user_id.clone()),
            device_id: request.device_id.clone(),
            device_public_key: Some(request.device_public_key.clone()),
            state: SharedMemberState::Active,
            grant_id: Some(grant.grant_id.clone()),
            linked_at: Some(now),
            revoked_at: None,
            approved_by_device_id: Some(request.existing_device_id.clone()),
            legacy: false,
        };
        doc.devices.push(device.clone());
        doc.used_device_nonces.push(request.nonce.clone());
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(device)
    }

    /// Alias with the noun order used by the add-device RPC.
    pub fn add_member_device(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        request: &SharedBotDeviceLinkRequest,
        grant: &DeviceGrant,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        self.link_member_device(subject, shared_bot_id, request, grant, now)
    }

    /// Bind a legacy (v1) device row to a verified `DeviceGrant` under local
    /// owner approval (§3.7). No user key is generated; the grant must already
    /// exist and verify. Until this succeeds the member stays on the legacy
    /// single-device path and cannot add devices.
    pub fn approve_legacy_member_device(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        device_id: &str,
        grant: &DeviceGrant,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        crate::user_identity::verify_device_grant(grant)?;
        if grant.device_id != device_id {
            return Err(denied(
                "the device grant is for a different device id than the legacy row",
            ));
        }
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        let member = doc
            .members
            .iter()
            .find(|member| member.member_id == member_id)
            .cloned()
            .ok_or_else(|| denied(format!("member {member_id:?} is not in this shared bot")))?;
        if let Some(existing) = member.user_id.as_deref()
            && existing != grant.user_id.as_str()
        {
            return Err(denied(
                "the member is already bound to a different User ID",
            ));
        }
        let position = doc
            .devices
            .iter()
            .position(|device| device.member_id == member_id && device.device_id == device_id)
            .ok_or_else(|| denied(format!("device {device_id:?} is not in this shared bot")))?;
        if doc.devices[position].state == SharedMemberState::Revoked {
            return Err(denied(format!("device {device_id:?} is revoked")));
        }
        if let Some(existing) = doc.devices[position].user_id.as_deref()
            && existing != grant.user_id.as_str()
        {
            return Err(denied(
                "the device is already bound to a different User ID",
            ));
        }
        let device = &mut doc.devices[position];
        device.user_id = Some(grant.user_id.as_str().to_string());
        device.device_public_key = Some(grant.device_public_key.clone());
        device.grant_id = Some(grant.grant_id.clone());
        device.legacy = false;
        device.approved_by_device_id = Some(subject.peer_device_id.clone());
        if device.state == SharedMemberState::Active && device.linked_at.is_none() {
            device.linked_at = Some(now);
        }
        let updated = device.clone();
        if let Some(member) = doc.members.iter_mut().find(|m| m.member_id == member_id) {
            member.user_id = Some(grant.user_id.as_str().to_string());
        }
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Alias for callers naming the operation by what it binds.
    pub fn bind_legacy_member_device(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        device_id: &str,
        grant: &DeviceGrant,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        self.approve_legacy_member_device(
            subject,
            shared_bot_id,
            member_id,
            device_id,
            grant,
            now,
        )
    }

    /// Revoke one device of a member (Shared Bot v2 §3.5). Only the
    /// authoritative owner device may do this. Other active devices of the
    /// same member keep working; revoking the member's last active device
    /// also revokes the member row. The authoritative `ownerDeviceId` itself
    /// cannot be revoked here.
    pub fn revoke_member_device(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        device_id: &str,
        now: DateTime<Utc>,
    ) -> Result<SharedBotMemberDevice, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        let bot = require_bot(&doc, shared_bot_id)?.clone();
        require_current_member(&doc, subject)?;
        ensure_authoritative_owner_write(&doc, subject)?;
        if device_id == bot.owner_device_id {
            return Err(denied(
                "the authoritative owner device cannot be revoked; owner device loss is handled as a new epoch",
            ));
        }
        let member_position = doc
            .members
            .iter()
            .position(|member| member.member_id == member_id)
            .ok_or_else(|| denied(format!("member {member_id:?} is not in this shared bot")))?;
        let device_position = doc
            .devices
            .iter()
            .position(|device| device.member_id == member_id && device.device_id == device_id)
            .ok_or_else(|| {
                denied(format!(
                    "device {device_id:?} is not a device of member {member_id:?}"
                ))
            })?;
        if doc.devices[device_position].state == SharedMemberState::Revoked {
            return Ok(doc.devices[device_position].clone());
        }
        doc.devices[device_position]
            .transition_state(SharedMemberState::Revoked, now)
            .map_err(|error| denied(error.to_string()))?;
        let updated = doc.devices[device_position].clone();
        let remaining_active = doc.devices.iter().any(|device| {
            device.member_id == member_id && device.state == SharedMemberState::Active
        });
        if !remaining_active
            && doc.members[member_position].state == SharedMemberState::Active
        {
            if doc.members[member_position].role == SharedBotRole::Owner {
                return Err(denied(
                    "the authoritative owner device cannot be revoked; owner device loss is handled as a new epoch",
                ));
            }
            doc.members[member_position]
                .transition_state(SharedMemberState::Revoked, now)
                .map_err(|error| denied(error.to_string()))?;
        }
        self.save_doc_and_publish(shared_bot_id, &doc)?;
        Ok(updated)
    }

    /// Mark one local device binding revoked after an owner-signed notice.
    /// This keeps the local replica member row intact if other devices of the
    /// same member are still active, while stopping this device's own shared
    /// membership.
    pub fn set_local_device_revoked(
        &self,
        shared_bot_id: &str,
        member_id: &str,
        device_id: &str,
        now: DateTime<Utc>,
    ) -> Result<LocalSharedMembership, EngineError> {
        let _guard = self.lock();
        let mut membership = self
            .local_membership(shared_bot_id)?
            .ok_or_else(|| denied(format!("no local membership for shared bot {shared_bot_id:?}")))?;
        if membership.member_id != member_id {
            return Err(denied("the revocation notice is for another member"));
        }
        if let Some(local_device) = membership.device_id.as_deref()
            && local_device != device_id
        {
            return Err(denied("the revocation notice is for another device"));
        }
        let mut doc = self.load_doc(shared_bot_id)?;
        if doc.replica {
            if let Some(device) = doc
                .devices
                .iter_mut()
                .find(|device| device.member_id == member_id && device.device_id == device_id)
                && device.state != SharedMemberState::Revoked
            {
                device
                    .transition_state(SharedMemberState::Revoked, now)
                    .map_err(|error| denied(error.to_string()))?;
            }
            self.save_doc(shared_bot_id, &doc)?;
        }
        if membership.state != SharedMemberState::Revoked {
            membership.state = SharedMemberState::Revoked;
            self.save_membership(&membership)?;
        }
        Ok(membership)
    }

    /// Record an invitation received from the owner device. Only the owner
    /// writes this document; local writes to the replica are refused.
    pub fn record_invite(
        &self,
        shared_bot_id: &str,
        owner_device_id: &str,
        member_id: &str,
        snapshot: SharedBotSnapshot,
    ) -> Result<LocalSharedMembership, EngineError> {
        let device_id = snapshot
            .devices
            .iter()
            .find(|device| device.member_id == member_id)
            .map(|device| device.device_id.clone());
        self.record_invite_for_device(
            shared_bot_id,
            owner_device_id,
            member_id,
            device_id.as_deref(),
            snapshot,
        )
    }

    /// Record an invitation received from the owner device for one specific
    /// local device (Shared Bot v2 §3.4).
    pub fn record_invite_for_device(
        &self,
        shared_bot_id: &str,
        owner_device_id: &str,
        member_id: &str,
        local_device_id: Option<&str>,
        snapshot: SharedBotSnapshot,
    ) -> Result<LocalSharedMembership, EngineError> {
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        if snapshot.bot.id != shared_bot_id {
            return Err(denied("the invited bot does not match the shared bot id"));
        }
        let member = snapshot
            .members
            .iter()
            .find(|member| member.member_id == member_id && member.role == SharedBotRole::Member)
            .ok_or_else(|| denied("the invitation does not contain the invited member"))?;
        if member.shared_bot_id != shared_bot_id {
            return Err(denied("the invited member belongs to another shared bot"));
        }
        let member_id = member.member_id.clone();
        let member_state = member.state;
        let member_user_id = member.user_id.clone();
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        if doc.bot.is_some() && !doc.replica {
            return Err(denied(format!(
                "shared bot {shared_bot_id:?} is already owned by this device"
            )));
        }
        if let Some(existing) = doc.bot.as_ref() {
            if existing.id != shared_bot_id {
                return Err(denied("the invited bot conflicts with a local shared bot"));
            }
        }
        doc.bot = Some(snapshot.bot);
        doc.members = snapshot.members;
        doc.devices = snapshot.devices;
        if !snapshot.profiles.is_empty() {
            doc.profiles = snapshot.profiles;
        }
        if !snapshot.rooms.is_empty() {
            doc.rooms = snapshot.rooms;
        } else {
            ensure_default_room(&mut doc, Utc::now());
        }
        if !snapshot.messages.is_empty() {
            doc.messages = snapshot.messages;
        }
        if !snapshot.memory_proposals.is_empty() {
            doc.memory_proposals = snapshot.memory_proposals;
        }
        doc.replica = true;
        self.save_doc(shared_bot_id, &doc)?;
        let membership = LocalSharedMembership {
            shared_bot_id: shared_bot_id.to_string(),
            owner_device_id: owner_device_id.to_string(),
            member_id,
            state: member_state,
            device_id: local_device_id.map(str::to_string),
            user_id: member_user_id,
            owner_user_id: None,
            owner_device_public_key: None,
            owner_device_grant: None,
            sync_source: None,
            sync_peer_device_id: None,
            last_verified_epoch: None,
            last_verified_generation: None,
            last_verified_at: None,
        };
        self.save_membership(&membership)?;
        Ok(membership)
    }

    /// Move this device's local member binding (and its replica member row)
    /// after the owner accepted or revoked it. This is engine bookkeeping from
    /// an owner-verified response, not a local user edit to shared content.
    pub fn set_local_membership_state(
        &self,
        shared_bot_id: &str,
        next: SharedMemberState,
        now: DateTime<Utc>,
    ) -> Result<LocalSharedMembership, EngineError> {
        let _guard = self.lock();
        let mut membership = self
            .local_membership(shared_bot_id)?
            .ok_or_else(|| denied(format!("no local membership for shared bot {shared_bot_id:?}")))?;
        if !membership.state.can_transition_to(next) {
            return Err(denied(format!(
                "local membership cannot move from {} to {}",
                membership.state.as_str(),
                next.as_str()
            )));
        }
        let mut doc = self.load_doc(shared_bot_id)?;
        if doc.replica {
            let member = doc
                .members
                .iter_mut()
                .find(|member| member.member_id == membership.member_id)
                .ok_or_else(|| denied("the replica does not contain this local member"))?;
            if member.state != SharedMemberState::Revoked || next != SharedMemberState::Revoked {
                member
                    .transition_state(next, now)
                    .map_err(|error| denied(error.to_string()))?;
            }
            let local_device = membership
                .device_id
                .clone()
                .or_else(|| Some(member.peer_device_id.clone()));
            for device in doc.devices.iter_mut().filter(|device| {
                device.member_id == membership.member_id
                    && (local_device.as_deref() == Some(device.device_id.as_str())
                        || next == SharedMemberState::Revoked)
            }) {
                if device.state != SharedMemberState::Revoked || next != SharedMemberState::Revoked {
                    device
                        .transition_state(next, now)
                        .map_err(|error| denied(error.to_string()))?;
                }
            }
            self.save_doc(shared_bot_id, &doc)?;
        }
        membership.state = next;
        self.save_membership(&membership)?;
        Ok(membership)
    }

    /// The persisted owner subject for a locally owned Shared Bot.
    pub fn owner_subject(&self, shared_bot_id: &str) -> Result<SharedSubject, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let bot = require_bot(&doc, shared_bot_id)?;
        let owner = doc
            .members
            .iter()
            .find(|member| member.role == SharedBotRole::Owner && member.state == SharedMemberState::Active)
            .ok_or_else(|| denied("this shared bot has no active owner membership"))?;
        let owner_device_id = if bot.owner_device_id.trim().is_empty() {
            owner.peer_device_id.clone()
        } else {
            bot.owner_device_id.clone()
        };
        let device = doc
            .devices
            .iter()
            .find(|device| device.member_id == owner.member_id && device.device_id == owner_device_id)
            .or_else(|| {
                doc.devices
                    .iter()
                    .find(|device| device.member_id == owner.member_id)
            })
            .ok_or_else(|| denied("this shared bot has no owner device row"))?;
        Ok(SharedSubject::from_member_device(owner, device))
    }

    /// Find the member bound to an authenticated peer device. If the request
    /// names a member id, that id must be the one bound to this device; a
    /// mismatch is refused before any body is read or stored.
    pub fn member_by_device(
        &self,
        shared_bot_id: &str,
        peer_device_id: &str,
        claimed_member_id: Option<&str>,
    ) -> Result<SharedBotMember, EngineError> {
        let (member, _device) =
            self.member_device_by_device(shared_bot_id, peer_device_id, claimed_member_id)?;
        Ok(member)
    }

    /// Find the member and exact device row bound to an authenticated peer
    /// device. Authentication and permission checks use this device row, not
    /// the v1 `peerDeviceId` string on the member row.
    pub fn member_device_by_device(
        &self,
        shared_bot_id: &str,
        peer_device_id: &str,
        claimed_member_id: Option<&str>,
    ) -> Result<(SharedBotMember, SharedBotMemberDevice), EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        if let Some(claimed) = claimed_member_id {
            let member = doc
                .members
                .iter()
                .find(|member| member.member_id == claimed)
                .ok_or_else(|| denied(format!("member {claimed:?} is not in this shared bot")))?;
            let device = doc
                .devices
                .iter()
                .find(|device| {
                    device.member_id == member.member_id && device.device_id == peer_device_id
                })
                .ok_or_else(|| {
                    denied(format!(
                        "member {claimed:?} is not bound to the authenticated peer device {peer_device_id:?}"
                    ))
                })?;
            return Ok((member.clone(), device.clone()));
        }
        let devices: Vec<&SharedBotMemberDevice> = doc
            .devices
            .iter()
            .filter(|device| device.device_id == peer_device_id)
            .collect();
        let Some(device) = devices.first() else {
            return Err(denied(format!(
                "no shared bot member is bound to the authenticated peer device {peer_device_id:?}"
            )));
        };
        if devices.len() > 1 {
            return Err(denied(
                "multiple members are bound to this peer device; name the member id",
            ));
        }
        let member = doc
            .members
            .iter()
            .find(|member| member.member_id == device.member_id)
            .ok_or_else(|| {
                denied(format!(
                    "device {peer_device_id:?} has no member row in this shared bot"
                ))
            })?;
        Ok((member.clone(), (*device).clone()))
    }

    /// Build the verified subject for an authenticated device id. Both the
    /// member row and the device row must be active for the subject to be
    /// active; callers still check that before writing.
    pub fn subject_by_device(
        &self,
        shared_bot_id: &str,
        peer_device_id: &str,
        claimed_member_id: Option<&str>,
    ) -> Result<(SharedBotMember, SharedBotMemberDevice, SharedSubject), EngineError> {
        let (member, device) =
            self.member_device_by_device(shared_bot_id, peer_device_id, claimed_member_id)?;
        let subject = SharedSubject::from_member_device(&member, &device);
        Ok((member, device, subject))
    }

    /// Whether this device locally owns (rather than replicates) the Shared Bot.
    pub fn is_local_owner(&self, shared_bot_id: &str) -> Result<bool, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        Ok(doc.bot.is_some() && !doc.replica)
    }

    pub fn export_snapshot(
        &self,
        shared_bot_id: &str,
    ) -> Result<SharedBotSnapshot, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        let bot = require_bot(&doc, shared_bot_id)?.clone();
        Ok(SharedBotSnapshot {
            bot,
            members: doc.members,
            devices: doc.devices,
            profiles: doc.profiles,
            rooms: doc.rooms,
            messages: doc.messages,
            memory_proposals: doc.memory_proposals,
        })
    }

    pub fn export_memory(
        &self,
        shared_bot_id: &str,
    ) -> Result<SharedBotMemorySnapshot, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        let memory = self.load_memory(shared_bot_id)?;
        Ok(SharedBotMemorySnapshot {
            entries: memory.entries,
            revisions: memory.revisions,
        })
    }

    pub fn replica_snapshot(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<SharedBotSnapshot>, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        if !doc.replica {
            return Ok(None);
        }
        let Some(bot) = doc.bot else {
            return Ok(None);
        };
        Ok(Some(SharedBotSnapshot {
            bot,
            members: doc.members,
            devices: doc.devices,
            profiles: doc.profiles,
            rooms: doc.rooms,
            messages: doc.messages,
            memory_proposals: doc.memory_proposals,
        }))
    }

    pub fn replica_memory(
        &self,
        shared_bot_id: &str,
    ) -> Result<Option<SharedBotMemorySnapshot>, EngineError> {
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        if !doc.replica || doc.bot.is_none() {
            return Ok(None);
        }
        let memory = self.load_memory(shared_bot_id)?;
        Ok(Some(SharedBotMemorySnapshot {
            entries: memory.entries,
            revisions: memory.revisions,
        }))
    }

    /// Install a pull-only Shared Bot snapshot from the owner. Returns whether
    /// the local replica document changed.
    pub fn install_replica_snapshot(
        &self,
        snapshot: &SharedBotSnapshot,
    ) -> Result<bool, EngineError> {
        let _guard = self.lock();
        self.install_replica_snapshot_locked(snapshot)
    }

    fn install_replica_snapshot_locked(
        &self,
        snapshot: &SharedBotSnapshot,
    ) -> Result<bool, EngineError> {
        let shared_bot_id = snapshot.bot.id.as_str();
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        let old = self.load_doc(shared_bot_id)?;
        if old.bot.is_some() && !old.replica {
            return Err(denied(format!(
                "shared bot {shared_bot_id:?} is owned by this device and cannot be replaced by a replica"
            )));
        }
        let mut new = SharedBotDocFile {
            bot: Some(snapshot.bot.clone()),
            members: snapshot.members.clone(),
            devices: snapshot.devices.clone(),
            profiles: snapshot.profiles.clone(),
            rooms: snapshot.rooms.clone(),
            messages: snapshot.messages.clone(),
            memory_proposals: snapshot.memory_proposals.clone(),
            accepted_submissions: if old.replica {
                old.accepted_submissions.clone()
            } else {
                BTreeMap::new()
            },
            accepted_proposals: if old.replica {
                old.accepted_proposals.clone()
            } else {
                BTreeMap::new()
            },
            used_device_nonces: if old.replica {
                old.used_device_nonces.clone()
            } else {
                Vec::new()
            },
            replica: true,
        };
        ensure_default_room(&mut new, Utc::now());
        let changed = !(old.replica && old == new);
        if changed {
            self.save_doc(shared_bot_id, &new)?;
        }
        // A pending row whose room was archived or removed by the owner is
        // no longer retried automatically.
        self.block_pending_outbox_for_inactive_rooms(shared_bot_id)?;
        // Keep the local binding's state in step with the owner's membership row.
        let path = self.membership_path(shared_bot_id)?;
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(mut membership) = serde_json::from_slice::<LocalSharedMembership>(&bytes)
            && let Some(member) = new
                .members
                .iter()
                .find(|member| member.member_id == membership.member_id)
        {
            let device_state = membership
                .device_id
                .as_deref()
                .and_then(|device_id| {
                    new.devices.iter().find(|device| {
                        device.member_id == membership.member_id
                            && device.device_id == device_id
                    })
                })
                .map(|device| device.state);
            let effective = match device_state {
                Some(SharedMemberState::Revoked) => SharedMemberState::Revoked,
                _ => member.state,
            };
            if membership.state != effective {
                if membership.state == SharedMemberState::Revoked {
                    // terminal locally; never move a revoked device back
                } else {
                    membership.state = effective;
                }
                self.save_membership(&membership)?;
            }
        }
        Ok(changed)
    }

    /// Install a pull-only Shared Memory snapshot from the owner. Returns
    /// whether the local replica document changed.
    pub fn install_replica_memory(
        &self,
        shared_bot_id: &str,
        snapshot: &SharedBotMemorySnapshot,
    ) -> Result<bool, EngineError> {
        let _guard = self.lock();
        self.install_replica_memory_locked(shared_bot_id, snapshot)
    }

    fn install_replica_memory_locked(
        &self,
        shared_bot_id: &str,
        snapshot: &SharedBotMemorySnapshot,
    ) -> Result<bool, EngineError> {
        let doc = self.load_doc(shared_bot_id)?;
        if !doc.replica || doc.bot.is_none() {
            return Err(denied(format!(
                "shared bot {shared_bot_id:?} has no local replica"
            )));
        }
        let old = self.load_memory(shared_bot_id)?;
        let new = SharedMemoryDocFile {
            entries: snapshot.entries.clone(),
            revisions: snapshot.revisions.clone(),
        };
        let changed = old != new;
        if changed {
            self.save_memory(shared_bot_id, &new)?;
        }
        Ok(changed)
    }
}

fn record_revision(history: &mut Vec<SharedMemoryRevision>, entry: &SharedMemoryEntry) {
    let revision = SharedMemoryRevision::from(entry);
    if let Some(existing) = history
        .iter_mut()
        .find(|row| row.key == revision.key && row.revision == revision.revision)
    {
        *existing = revision;
    } else {
        history.push(revision);
    }
}

fn doc_owner_device_id(doc: &SharedBotDocFile, bot: &SharedBot) -> String {
    if !bot.owner_device_id.trim().is_empty() {
        return bot.owner_device_id.clone();
    }
    doc.members
        .iter()
        .find(|member| member.role == SharedBotRole::Owner)
        .map(|member| member.peer_device_id.clone())
        .unwrap_or_default()
}

/// Read a v1 document (and any old snapshot) into the v2 device model without
/// rewriting the file: missing `ownerDeviceId` comes from the owner member's
/// `peerDeviceId`, and a member with no device rows gets one synthesized
/// `legacy: true` row from its `peerDeviceId`.
fn normalize_doc(doc: &mut SharedBotDocFile) {
    let Some(bot) = doc.bot.as_ref() else {
        return;
    };
    let mut owner_device_id = bot.owner_device_id.clone();
    if owner_device_id.trim().is_empty() {
        owner_device_id = doc
            .members
            .iter()
            .find(|member| member.role == SharedBotRole::Owner)
            .map(|member| member.peer_device_id.clone())
            .unwrap_or_default();
    }
    if let Some(bot) = doc.bot.as_mut()
        && bot.owner_device_id.trim().is_empty()
    {
        bot.owner_device_id = owner_device_id;
    }
    let members = doc.members.clone();
    for member in &members {
        if member.member_id.trim().is_empty() || member.peer_device_id.trim().is_empty() {
            continue;
        }
        let has_device = doc
            .devices
            .iter()
            .any(|device| device.member_id == member.member_id);
        if !has_device {
            doc.devices.push(SharedBotMemberDevice {
                shared_bot_id: member.shared_bot_id.clone(),
                member_id: member.member_id.clone(),
                user_id: member.user_id.clone(),
                device_id: member.peer_device_id.clone(),
                device_public_key: None,
                state: member.state,
                grant_id: None,
                linked_at: member.joined_at,
                revoked_at: member.revoked_at,
                approved_by_device_id: None,
                legacy: true,
            });
        }
    }
    for device in &mut doc.devices {
        if device.user_id.is_none()
            && let Some(member) = doc
                .members
                .iter()
                .find(|member| member.member_id == device.member_id)
        {
            device.user_id = member.user_id.clone();
        }
    }
    for member in &mut doc.members {
        if member.user_id.is_none()
            && let Some(device) = doc.devices.iter().find(|device| {
                device.member_id == member.member_id
                    && !device.legacy
                    && device.user_id.is_some()
            })
        {
            member.user_id = device.user_id.clone();
        }
    }
    // A synthetic v1 default room is normalized on every read without
    // rewriting the file, so its timestamps stay stable across reads.
    ensure_default_room(doc, DateTime::<Utc>::UNIX_EPOCH);
}

/// Backfill the single v1 default room on documents that carry no rooms yet.
/// Newly created bots call this at creation time and keep their own rooms.
fn ensure_default_room(doc: &mut SharedBotDocFile, now: DateTime<Utc>) {
    let Some(bot) = doc.bot.as_ref() else {
        return;
    };
    if !doc.rooms.is_empty() {
        return;
    }
    doc.rooms.push(SharedRoom {
        id: DEFAULT_SHARED_ROOM_ID.to_string(),
        shared_bot_id: bot.id.clone(),
        title: DEFAULT_SHARED_ROOM_TITLE.to_string(),
        created_at: now,
        updated_at: now,
        archived_at: None,
    });
}

/// A post must target an existing active room. A reply must point at a
/// message accepted in that same room, so rooms never cross-reference each
/// other's history.
fn validate_message_target(
    doc: &SharedBotDocFile,
    room_id: &str,
    reply_to: Option<&str>,
) -> Result<(), EngineError> {
    if !valid_shared_room_id(room_id) {
        return Err(denied(format!("invalid shared room id {room_id:?}")));
    }
    let room = doc
        .rooms
        .iter()
        .find(|room| room.id == room_id)
        .ok_or_else(|| denied(format!("shared room {room_id:?} does not exist")))?;
    if room.is_archived() {
        return Err(denied(format!("shared room {room_id:?} is archived")));
    }
    if let Some(reply_to) = reply_to {
        let target = doc
            .messages
            .iter()
            .find(|message| message.id == reply_to)
            .ok_or_else(|| {
                denied(format!(
                    "reply target {reply_to:?} does not exist in shared room {room_id:?}"
                ))
            })?;
        if target.room_id != room_id {
            return Err(denied(format!(
                "reply target {reply_to:?} belongs to shared room {:?}, not {room_id:?}",
                target.room_id
            )));
        }
    }
    Ok(())
}

/// Owner-role writes are allowed by the pure ACL, but only the one
/// authoritative owner device may actually write the shared documents.
/// Additional devices of the owner User ID are read-only replicas.
fn ensure_authoritative_owner_write(
    doc: &SharedBotDocFile,
    subject: &SharedSubject,
) -> Result<(), EngineError> {
    if subject.role != SharedBotRole::Owner {
        return Ok(());
    }
    let owner_device = doc
        .bot
        .as_ref()
        .map(|bot| bot.owner_device_id.as_str())
        .unwrap_or_default();
    if !owner_device.is_empty() && subject.peer_device_id != owner_device {
        return Err(denied(format!(
            "owner-role writes are only accepted from the authoritative owner device {owner_device:?}, not {:?}",
            subject.peer_device_id
        )));
    }
    Ok(())
}

fn ensure_writable(doc: &SharedBotDocFile, shared_bot_id: &str) -> Result<(), EngineError> {
    if doc.replica {
        return Err(denied(format!(
            "shared bot {shared_bot_id:?} is a pull-only replica on this device; local shared writes are refused"
        )));
    }
    Ok(())
}

fn ensure_allowed(
    subject: &SharedSubject,
    resource_kind: SharedResourceKind,
    action: SharedAction,
) -> Result<(), EngineError> {
    if check_shared_acl(subject, resource_kind, action) {
        Ok(())
    } else {
        Err(denied(format!(
            "subject {:?} may not {} {:?}",
            subject.member_id,
            action.as_str(),
            resource_kind
        )))
    }
}

fn require_bot<'a>(
    doc: &'a SharedBotDocFile,
    shared_bot_id: &str,
) -> Result<&'a SharedBot, EngineError> {
    doc.bot
        .as_ref()
        .filter(|bot| bot.id == shared_bot_id)
        .ok_or_else(|| denied(format!("shared bot {shared_bot_id:?} does not exist")))
}

fn require_current_member<'a>(
    doc: &'a SharedBotDocFile,
    subject: &SharedSubject,
) -> Result<&'a SharedBotMember, EngineError> {
    let member = doc
        .members
        .iter()
        .find(|member| member.member_id == subject.member_id)
        .ok_or_else(|| denied("the subject is not a member of this shared bot"))?;
    if member.role != subject.role || member.state != SharedMemberState::Active {
        return Err(denied(
            "the subject is not an active member bound to this peer device",
        ));
    }
    let device = doc
        .devices
        .iter()
        .find(|device| {
            device.member_id == subject.member_id
                && device.device_id == subject.peer_device_id
        })
        .ok_or_else(|| {
            denied("the subject is not bound to an active device of this shared bot")
        })?;
    if device.state != SharedMemberState::Active {
        return Err(denied(format!(
            "device {:?} is not active in this shared bot",
            subject.peer_device_id
        )));
    }
    Ok(member)
}

fn validate_member_fields(member_id: &str, peer_device_id: &str) -> Result<(), EngineError> {
    if member_id.trim().is_empty() {
        return Err(denied("a member needs a member id"));
    }
    if peer_device_id.trim().is_empty() {
        return Err(denied("a member needs a peer device id"));
    }
    Ok(())
}

fn submission_key(member_id: &str, idempotency_key: &str) -> String {
    format!("{member_id}\0{idempotency_key}")
}

fn denied(message: impl Into<String>) -> EngineError {
    EngineError::Other(format!("shared bots: {}", message.into()))
}

fn read_json_or_default<T: Default + DeserializeOwned>(path: &Path) -> Result<T, EngineError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            EngineError::Other(format!(
                "shared bots: invalid document {}: {error}",
                path.display()
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), EngineError> {
    let parent = path
        .parent()
        .ok_or_else(|| EngineError::Other("shared bots: document has no parent".into()))?;
    std::fs::create_dir_all(parent)?;
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| EngineError::Other(format!("shared bots: encode failed: {error}")))?;
    bytes.push(b'\n');
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .map_err(|error| EngineError::Io(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn time(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 31, hour, 0, 0).unwrap()
    }

    fn owner_subject() -> SharedSubject {
        SharedSubject {
            member_id: "owner".into(),
            peer_device_id: "owner-device".into(),
            role: SharedBotRole::Owner,
            state: SharedMemberState::Active,
        }
    }

    fn member_subject(member_id: &str, device_id: &str) -> SharedSubject {
        SharedSubject {
            member_id: member_id.into(),
            peer_device_id: device_id.into(),
            role: SharedBotRole::Member,
            state: SharedMemberState::Active,
        }
    }

    fn bot(id: &str) -> SharedBot {
        SharedBot {
            id: id.into(),
            title: "Team bot".into(),
            owner_member_id: "owner".into(),
            owner_device_id: "owner-device".into(),
            status: zeron_proto::SharedBotStatus::Active,
            share_messages: true,
            share_memory: true,
        }
    }

    fn draft(subject: &SharedSubject, text: &str) -> SharedMessageDraft {
        SharedMessageDraft {
            room_id: DEFAULT_SHARED_ROOM_ID.into(),
            author_member_id: subject.member_id.clone(),
            author_device_id: subject.peer_device_id.clone(),
            kind: SharedMessageKind::User,
            text: text.into(),
            reply_to: None,
            created_at: time(1),
        }
    }

    fn setup_store() -> (
        tempfile::TempDir,
        SharedBotStore,
        SharedSubject,
        SharedSubject,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = SharedBotStore::new(dir.path());
        let owner = owner_subject();
        store.create_shared_bot(&owner, bot("shared-1")).unwrap();
        store
            .invite_member(&owner, "shared-1", "member-a", "device-a")
            .unwrap();
        store
            .transition_member(
                &owner,
                "shared-1",
                "member-a",
                SharedMemberState::Active,
                time(2),
            )
            .unwrap();
        let member = member_subject("member-a", "device-a");
        (dir, store, owner, member)
    }

    #[test]
    fn shared_documents_are_persisted_under_the_shared_bots_root() {
        let (dir, store, _owner, _member) = setup_store();
        assert_eq!(store.root(), dir.path().join("shared-bots"));
        assert_eq!(
            store.bot("shared-1").unwrap().unwrap().owner_member_id,
            "owner"
        );
        let members = store.members("shared-1").unwrap();
        assert_eq!(members.len(), 2);
        let owner_row = store.member("shared-1", "owner").unwrap().unwrap();
        assert_eq!(owner_row.role, SharedBotRole::Owner);
        assert_eq!(owner_row.state, SharedMemberState::Active);
        assert!(owner_row.joined_at.is_some());
        let member_row = store.member("shared-1", "member-a").unwrap().unwrap();
        assert_eq!(member_row.role, SharedBotRole::Member);
        assert_eq!(member_row.state, SharedMemberState::Active);
        assert_eq!(member_row.joined_at, Some(time(2)));

        let reopened = SharedBotStore::new(dir.path());
        assert_eq!(reopened.list().unwrap(), vec![bot("shared-1")]);
    }

    #[test]
    fn documents_projects_members_profiles_and_links_without_private_paths() {
        let (dir, store, owner, member) = setup_store();
        assert!(store.documents().unwrap().len() == 1);
        let profile = SharedMemberProfile {
            member_id: "member-a".into(),
            display_name: "Mei".into(),
            model: Some("gpt-5.1".into()),
            harness: Some("codex".into()),
            reasoning: Some("high".into()),
            updated_at: time(5),
        };
        store
            .write_profile(&member, "shared-1", profile.clone())
            .unwrap();
        store.link_local_bot("shared-1", "umi", time(6)).unwrap();
        store.create_shared_bot(&owner, bot("aaa-shared")).unwrap();
        // (Stray directories and files under the root do not become documents.)
        std::fs::create_dir_all(store.root().join("not-a-shared-bot")).unwrap();
        std::fs::write(store.root().join("README.txt"), "stray").unwrap();

        let docs = store.documents().unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].id, "aaa-shared");
        let view = &docs[1];
        assert_eq!(view.id, "shared-1");
        assert_eq!(view.title, "Team bot");
        assert_eq!(view.owner_member_id, "owner");
        assert_eq!(view.status, SharedBotStatus::Active);
        assert!(view.share_messages);
        assert!(view.share_memory);
        assert_eq!(view.members.len(), 2);
        assert_eq!(view.profiles, vec![profile]);
        assert_eq!(view.links.len(), 1);
        assert_eq!(view.links[0].local_bot_id, "umi");
        assert_eq!(view.local_membership, None);
        assert!(!view.replica);

        // (The projection is only the shared rows and device-local bindings:
        // no store root path and no personal bot files.)
        let json = serde_json::to_string(view).unwrap();
        assert!(json.contains("\"ownerMemberId\":\"owner\""));
        assert!(!json.contains(&dir.path().to_string_lossy().into_owned()));
        assert!(!json.contains("MEMORY.md"));
        assert!(!json.contains("API_KEY"));
    }

    #[test]
    fn documents_on_a_missing_root_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = SharedBotStore::new(dir.path());
        assert!(store.documents().unwrap().is_empty());
        assert!(!dir.path().join("shared-bots").exists());
    }

    #[test]
    fn member_states_follow_the_persisted_state_machine() {
        let (dir, store, owner, _) = setup_store();
        store
            .invite_member(&owner, "shared-1", "member-b", "device-b")
            .unwrap();
        let invited = store.member("shared-1", "member-b").unwrap().unwrap();
        assert_eq!(invited.state, SharedMemberState::Invited);
        assert_eq!(invited.joined_at, None);

        // Repeating an invite is idempotent.
        let repeated = store
            .invite_member(&owner, "shared-1", "member-b", "device-b")
            .unwrap();
        assert_eq!(repeated, invited);

        // An invited member cannot jump back or write yet.
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "member-b",
                    SharedMemberState::Invited,
                    time(3)
                )
                .is_ok()
        );
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "member-b",
                    SharedMemberState::Active,
                    time(3)
                )
                .is_ok()
        );
        let active = store.member("shared-1", "member-b").unwrap().unwrap();
        assert_eq!(active.state, SharedMemberState::Active);
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "member-b",
                    SharedMemberState::Invited,
                    time(4)
                )
                .is_err()
        );
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "member-b",
                    SharedMemberState::Revoked,
                    time(4)
                )
                .is_ok()
        );
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "member-b",
                    SharedMemberState::Active,
                    time(5)
                )
                .is_err()
        );
        // The owner row cannot be revoked.
        assert!(
            store
                .transition_member(
                    &owner,
                    "shared-1",
                    "owner",
                    SharedMemberState::Revoked,
                    time(5)
                )
                .is_err()
        );
        let reopened = SharedBotStore::new(dir.path());
        assert_eq!(
            reopened
                .member("shared-1", "member-b")
                .unwrap()
                .unwrap()
                .state,
            SharedMemberState::Revoked
        );
    }

    #[test]
    fn members_cannot_write_owner_only_resources() {
        let (_dir, store, _owner, member) = setup_store();
        assert!(store.create_shared_bot(&member, bot("shared-2")).is_err());
        let mut changed = bot("shared-1");
        changed.title = "Renamed by member".into();
        assert!(store.update_shared_bot(&member, changed).is_err());
        assert!(
            store
                .invite_member(&member, "shared-1", "member-b", "device-b")
                .is_err()
        );
        assert!(
            store
                .transition_member(
                    &member,
                    "shared-1",
                    "owner",
                    SharedMemberState::Revoked,
                    time(3)
                )
                .is_err()
        );
        assert!(
            store
                .write_memory_entry(
                    &member,
                    "shared-1",
                    SharedMemoryEntry {
                        key: "rule".into(),
                        body: "not allowed".into(),
                        revision: 1,
                        updated_at: time(3),
                    }
                )
                .is_err()
        );
        assert_eq!(store.memory_entries("shared-1").unwrap(), Vec::new());
        assert_eq!(store.bot("shared-1").unwrap().unwrap().title, "Team bot");
    }

    #[test]
    fn member_submissions_assign_sequence_and_deduplicate_by_idempotency_key() {
        let (_dir, store, owner, member) = setup_store();
        let first = store
            .submit_message(&member, "shared-1", "key-1", draft(&member, "hello"))
            .unwrap();
        assert_eq!(first.seq, 1);
        assert_eq!(first.author_member_id, "member-a");
        let duplicate = store
            .submit_message(&member, "shared-1", "key-1", draft(&member, "changed text"))
            .unwrap();
        assert_eq!(duplicate, first);
        let second = store
            .submit_message(&member, "shared-1", "key-2", draft(&member, "next"))
            .unwrap();
        assert_eq!(second.seq, 2);
        let owner_message = store
            .submit_message(&owner, "shared-1", "key-1", draft(&owner, "owner says"))
            .unwrap();
        assert_eq!(owner_message.seq, 3);
        let messages = store.messages("shared-1").unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(
            messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn impersonation_and_revoked_member_submissions_are_rejected() {
        let (_dir, store, owner, member) = setup_store();
        let mut forged = draft(&member, "I am someone else");
        forged.author_member_id = "owner".into();
        assert!(
            store
                .submit_message(&member, "shared-1", "key-forged", forged)
                .is_err()
        );
        let mut forged_device = draft(&member, "wrong device");
        forged_device.author_device_id = "other-device".into();
        assert!(
            store
                .submit_message(&member, "shared-1", "key-device", forged_device)
                .is_err()
        );
        assert_eq!(store.messages("shared-1").unwrap(), Vec::new());

        // A stale subject that still claims active is also rejected once the
        // owner has revoked the persisted membership row.
        store
            .transition_member(
                &owner,
                "shared-1",
                "member-a",
                SharedMemberState::Revoked,
                time(3),
            )
            .unwrap();
        let stale = member_subject("member-a", "device-a");
        assert!(
            store
                .submit_message(
                    &stale,
                    "shared-1",
                    "key-after-revoke",
                    draft(&stale, "after")
                )
                .is_err()
        );
        let revoked_subject = SharedSubject {
            state: SharedMemberState::Revoked,
            ..member_subject("member-a", "device-a")
        };
        assert!(
            store
                .submit_message(
                    &revoked_subject,
                    "shared-1",
                    "key-revoked",
                    draft(&revoked_subject, "no")
                )
                .is_err()
        );
        assert!(
            store
                .write_profile(
                    &stale,
                    "shared-1",
                    SharedMemberProfile {
                        member_id: "member-a".into(),
                        display_name: "After revoke".into(),
                        model: None,
                        harness: None,
                        reasoning: None,
                        updated_at: time(3),
                    }
                )
                .is_err()
        );
        assert_eq!(store.messages("shared-1").unwrap(), Vec::new());
    }

    #[test]
    fn profiles_are_self_or_owner_only_and_memory_is_owner_only() {
        let (_dir, store, owner, member) = setup_store();
        let own_profile = SharedMemberProfile {
            member_id: "member-a".into(),
            display_name: "Member A".into(),
            model: Some("model-a".into()),
            harness: Some("harness".into()),
            reasoning: None,
            updated_at: time(3),
        };
        store
            .write_profile(&member, "shared-1", own_profile.clone())
            .unwrap();
        let other_profile = SharedMemberProfile {
            member_id: "owner".into(),
            display_name: "Impersonated".into(),
            ..own_profile.clone()
        };
        assert!(
            store
                .write_profile(&member, "shared-1", other_profile)
                .is_err()
        );
        let owner_profile = SharedMemberProfile {
            member_id: "owner".into(),
            display_name: "Owner".into(),
            ..own_profile.clone()
        };
        store
            .write_profile(&owner, "shared-1", owner_profile.clone())
            .unwrap();
        let profiles = store.profiles("shared-1").unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(profiles.iter().any(|profile| profile == &own_profile));
        assert!(profiles.iter().any(|profile| profile == &owner_profile));

        let entry = SharedMemoryEntry {
            key: "conventions".into(),
            body: "Use short sentences.".into(),
            revision: 1,
            updated_at: time(3),
        };
        store
            .write_memory_entry(&owner, "shared-1", entry.clone())
            .unwrap();
        assert_eq!(
            store.memory_entries("shared-1").unwrap(),
            vec![entry.clone()]
        );
        let next = SharedMemoryEntry {
            body: "Use short sentences and direct verbs.".into(),
            revision: 2,
            updated_at: time(4),
            ..entry
        };
        store
            .write_memory_entry(&owner, "shared-1", next.clone())
            .unwrap();
        assert_eq!(
            store.memory_entries("shared-1").unwrap(),
            vec![next.clone()]
        );
        let stale = SharedMemoryEntry {
            revision: 2,
            ..next
        };
        assert!(store.write_memory_entry(&owner, "shared-1", stale).is_err());
    }

    #[test]
    fn local_links_stay_device_local_and_round_trip() {
        let (dir, store, _owner, _member) = setup_store();
        let link = store
            .link_local_bot("shared-1", "local-bot", time(5))
            .unwrap();
        assert_eq!(link.shared_bot_id, "shared-1");
        assert_eq!(link.local_bot_id, "local-bot");
        assert_eq!(
            SharedBotStore::new(dir.path()).links("shared-1").unwrap(),
            vec![link]
        );
        // The shared doc does not carry the local link.
        let doc = std::fs::read_to_string(store.doc_path("shared-1").unwrap()).unwrap();
        assert!(!doc.contains("local-bot"));
    }

    #[test]
    fn shared_documents_never_include_personal_bot_files() {
        let (dir, store, _owner, _member) = setup_store();
        // A personal bot home may sit next to the shared root with all the
        // private materials; the shared store never reads or copies them.
        let bot_home = dir.path().join("bots").join("personal");
        std::fs::create_dir_all(bot_home.join("skills")).unwrap();
        std::fs::write(bot_home.join("MEMORY.md"), "private memory").unwrap();
        std::fs::write(bot_home.join("BOTS.md"), "private instructions").unwrap();
        std::fs::write(bot_home.join(".env"), "API_KEY=secret").unwrap();
        std::fs::write(bot_home.join("skills").join("private.md"), "skill").unwrap();
        store
            .submit_message(
                &member_subject("member-a", "device-a"),
                "shared-1",
                "key-shared",
                draft(&member_subject("member-a", "device-a"), "public text"),
            )
            .unwrap();
        let shared_dir = store.bot_dir("shared-1").unwrap();
        let mut files = std::fs::read_dir(&shared_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, vec!["shared-bot.json", "shared-memory.json"]);
        let all_shared = files
            .iter()
            .map(|file| std::fs::read_to_string(shared_dir.join(file)).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for private in [
            "private memory",
            "private instructions",
            "API_KEY",
            "skills",
            "MEMORY.md",
            "BOTS.md",
        ] {
            assert!(!all_shared.contains(private), "{private}");
        }
    }

    #[test]
    fn invalid_shared_bot_ids_cannot_escape_the_store_root() {
        let dir = tempfile::tempdir().unwrap();
        let store = SharedBotStore::new(dir.path());
        assert!(store.bot_dir("../escape").is_err());
        assert!(store.bot_dir("a/b").is_err());
        assert!(store.bot(".").is_err());
        assert!(store.members("..").is_err());
        assert!(!dir.path().join("shared-bots").exists());
    }

    #[test]
    fn submitted_messages_cross_the_redaction_boundary_before_append() {
        let (_dir, store, _owner, member) = setup_store();
        let secret = "shared-store-known-secret-5c1d9e";
        let registry = crate::secret_redaction::KnownSecretRegistry::new();
        registry.register(secret);
        let filter = crate::shared_redaction::SharedRedactionFilter::new(registry);
        let submitted = store
            .submit_message_with_filter(
                &member,
                "shared-1",
                "key-redacted",
                draft(
                    &member,
                    &format!(
                        "token: abc123def\nOPENAI_API_KEY=sk-proj-abc123\nknown {secret} at /Users/alice/private"
                    ),
                ),
                &filter,
            )
            .unwrap();
        for gone in [
            "abc123def",
            "sk-proj-abc123",
            secret,
            "/Users/alice/private",
        ] {
            assert!(!submitted.text.contains(gone), "{gone}: {}", submitted.text);
        }
        assert!(submitted.text.contains("token: [redacted]"));
        assert!(submitted.text.contains("OPENAI_API_KEY=[redacted]"));
        assert!(submitted.text.contains("[path]"));
        assert_eq!(submitted.seq, 1);

        // The stored shared document is already redacted.
        let doc = std::fs::read_to_string(store.doc_path("shared-1").unwrap()).unwrap();
        assert!(!doc.contains(secret));
        assert!(!doc.contains("abc123def"));
        assert!(!doc.contains("/Users/alice/private"));
    }

    #[test]
    fn sender_redacted_text_survives_owner_re_redaction_without_double_markers() {
        let (_dir, store, _owner, member) = setup_store();
        use zeron_proto::SharedBoundaryInput;
        let filter = crate::shared_redaction::SharedRedactionFilter::new(
            crate::secret_redaction::KnownSecretRegistry::new(),
        );
        let sender = filter
            .filter_for_send(SharedBoundaryInput::user(
                "token: abc123def\nCode: WXYZ-9876\npassword: hunter2",
            ))
            .unwrap();
        let mut outgoing = draft(&member, &sender.payload.text);
        outgoing.kind = sender.payload.kind;
        let submitted = store
            .submit_message_with_filter(
                &member,
                "shared-1",
                "key-sender-owner",
                outgoing,
                &filter,
            )
            .unwrap();
        assert_eq!(submitted.text, sender.payload.text);
        assert!(!submitted.text.contains("]]"), "{}", submitted.text);
    }

    #[test]
    fn blocked_submission_returns_preview_and_does_not_append_or_consume_key() {
        let (_dir, store, _owner, member) = setup_store();
        let failing = crate::shared_redaction::SharedRedactionFilter::failing_for_test(
            "synthetic redaction failure",
        );
        let text = "password: hunter2";
        let error = store
            .submit_message_with_filter(
                &member,
                "shared-1",
                "key-blocked",
                draft(&member, text),
                &failing,
            )
            .unwrap_err();
        let blocked = match error {
            EngineError::SharedRedaction(blocked) => blocked,
            other => panic!("expected SharedRedaction, got {other:?}"),
        };
        assert_eq!(blocked.preview, text);
        assert!(blocked.notice.contains("cannot guarantee"));
        assert!(store.messages("shared-1").unwrap().is_empty());

        // A residual secret after a pass that claimed success is also blocked.
        let bypassing = crate::shared_redaction::SharedRedactionFilter::bypassing_for_test();
        let error = store
            .submit_message_with_filter(
                &member,
                "shared-1",
                "key-blocked",
                draft(&member, text),
                &bypassing,
            )
            .unwrap_err();
        assert!(matches!(error, EngineError::SharedRedaction(_)));
        assert!(store.messages("shared-1").unwrap().is_empty());

        // The blocked attempt did not consume the idempotency key.
        let accepted = store
            .submit_message_with_filter(
                &member,
                "shared-1",
                "key-blocked",
                draft(&member, "safe message"),
                &crate::shared_redaction::SharedRedactionFilter::new(
                    crate::secret_redaction::KnownSecretRegistry::new(),
                ),
            )
            .unwrap();
        assert_eq!(accepted.seq, 1);
        assert_eq!(accepted.text, "safe message");
    }

    #[test]
    fn outbox_enqueue_is_fail_closed_idempotent_and_rejects_revoked_members() {
        let (_owner_dir, owner_store, _owner, member) = setup_store();
        let snapshot = owner_store.export_snapshot("shared-1").unwrap();
        let member_dir = tempfile::tempdir().unwrap();
        let member_store = SharedBotStore::new(member_dir.path());
        let membership = member_store
            .record_invite("shared-1", "owner-device", "member-a", snapshot)
            .unwrap();
        assert_eq!(membership.state, SharedMemberState::Active);

        // A blocked redaction writes no row and consumes no idempotency key.
        let failing = crate::shared_redaction::SharedRedactionFilter::failing_for_test(
            "synthetic redaction failure",
        );
        let error = member_store
            .enqueue_outbox_with_filter(
                "shared-1",
                "key-1",
                &draft(&member, "password: hunter2"),
                &failing,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("synthetic redaction failure"),
            "{error}"
        );
        assert!(member_store.outbox("shared-1").unwrap().is_empty());
        assert!(member_store.pending_outbox("shared-1").unwrap().is_empty());

        // The same key works after the blocked attempt, and a repeat returns
        // the existing row instead of adding another one.
        let global = crate::shared_redaction::SharedRedactionFilter::new(
            crate::secret_redaction::KnownSecretRegistry::new(),
        );
        let item = member_store
            .enqueue_outbox_with_filter("shared-1", "key-1", &draft(&member, "safe draft"), &global)
            .unwrap();
        assert_eq!(item.state, SharedOutboxState::Pending);
        let duplicate = member_store
            .enqueue_outbox_with_filter(
                "shared-1",
                "key-1",
                &draft(&member, "a different body under the same key"),
                &global,
            )
            .unwrap();
        assert_eq!(duplicate.payload.text, "safe draft");
        assert_eq!(member_store.outbox("shared-1").unwrap().len(), 1);

        let accepted = SharedMessage {
            id: "shared-message-1".into(),
            seq: 1,
            room_id: DEFAULT_SHARED_ROOM_ID.into(),
            author_member_id: "member-a".into(),
            author_device_id: "device-a".into(),
            kind: SharedMessageKind::User,
            text: "safe draft".into(),
            reply_to: None,
            created_at: time(4),
        };
        let marked = member_store
            .mark_outbox_accepted("shared-1", "key-1", &accepted)
            .unwrap();
        assert_eq!(marked.state, SharedOutboxState::Accepted);
        assert!(member_store.pending_outbox("shared-1").unwrap().is_empty());
        assert!(
            member_store
                .discard_outbox_item("shared-1", "key-1")
                .unwrap()
        );
        assert!(member_store.outbox("shared-1").unwrap().is_empty());

        member_store
            .set_local_membership_state("shared-1", SharedMemberState::Revoked, time(5))
            .unwrap();
        let stopped = member_store
            .enqueue_outbox_with_filter(
                "shared-1",
                "key-2",
                &draft(&member, "after revoke"),
                &global,
            )
            .unwrap_err();
        assert!(stopped.to_string().contains("revoked"), "{stopped}");
        assert!(member_store.outbox("shared-1").unwrap().is_empty());
    }

    #[test]
    fn owner_memory_edits_keep_history_and_roll_back_as_new_revisions() {
        let (_dir, store, owner, member) = setup_store();
        let entry = |body: &str, revision: u64, hour: u32| SharedMemoryEntry {
            key: "notes".into(),
            body: body.into(),
            revision,
            updated_at: time(hour),
        };
        store
            .write_memory_entry(&member, "shared-1", entry("member write", 1, 1))
            .unwrap_err();
        assert!(store.memory_entries("shared-1").unwrap().is_empty());
        assert!(store.memory_revisions("shared-1", None).unwrap().is_empty());

        store
            .write_memory_entry(&owner, "shared-1", entry("first body", 1, 1))
            .unwrap();
        store
            .write_memory_entry(&owner, "shared-1", entry("second body", 2, 2))
            .unwrap();
        let history = store.memory_revisions("shared-1", Some("notes")).unwrap();
        assert_eq!(
            history
                .iter()
                .map(|revision| (revision.revision, revision.body.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "first body"), (2, "second body")]
        );
        let current = store.memory_entries("shared-1").unwrap();
        assert_eq!(current[0].revision, 2);
        assert_eq!(current[0].body, "second body");

        let restored = store
            .rollback_memory_entry(&member, "shared-1", "notes", 1)
            .unwrap_err();
        assert!(restored.to_string().contains("may not write"), "{restored}");
        let restored = store
            .rollback_memory_entry(&owner, "shared-1", "notes", 1)
            .unwrap();
        assert_eq!(restored.revision, 3);
        assert_eq!(restored.body, "first body");
        let history = store.memory_revisions("shared-1", None).unwrap();
        assert_eq!(
            history
                .iter()
                .map(|revision| (revision.revision, revision.body.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "first body"),
                (2, "second body"),
                (3, "first body")
            ]
        );
        let missing = store
            .rollback_memory_entry(&owner, "shared-1", "notes", 99)
            .unwrap_err();
        assert!(missing.to_string().contains("not found"), "{missing}");
    }

    #[test]
    fn memory_document_carries_history_and_replica_refuses_memory_writes() {
        let (_owner_dir, owner_store, owner, member) = setup_store();
        for (body, revision, hour) in [("v1", 1, 1), ("v2", 2, 2)] {
            owner_store
                .write_memory_entry(
                    &owner,
                    "shared-1",
                    SharedMemoryEntry {
                        key: "facts".into(),
                        body: body.into(),
                        revision,
                        updated_at: time(hour),
                    },
                )
                .unwrap();
        }
        let snapshot = owner_store.export_snapshot("shared-1").unwrap();
        let memory = owner_store.export_memory("shared-1").unwrap();
        assert_eq!(memory.revisions.len(), 2);

        let member_dir = tempfile::tempdir().unwrap();
        let member_store = SharedBotStore::new(member_dir.path());
        member_store
            .record_invite("shared-1", "owner-device", "member-a", snapshot.clone())
            .unwrap();
        member_store
            .install_replica_snapshot(&snapshot)
            .unwrap();
        member_store
            .install_replica_memory("shared-1", &memory)
            .unwrap();
        assert_eq!(member_store.memory_entries("shared-1").unwrap().len(), 1);
        assert_eq!(
            member_store
                .memory_revisions("shared-1", None)
                .unwrap()
                .len(),
            2
        );
        let edit = SharedMemoryEntry {
            key: "facts".into(),
            body: "member edit".into(),
            revision: 3,
            updated_at: time(3),
        };
        let refused = member_store
            .write_memory_entry(&member, "shared-1", edit.clone())
            .unwrap_err();
        assert!(refused.to_string().contains("may not write"), "{refused}");
        let refused = member_store
            .rollback_memory_entry(&member, "shared-1", "facts", 1)
            .unwrap_err();
        assert!(refused.to_string().contains("may not write"), "{refused}");
        // Even an owner subject reaching the replica cannot write locally:
        // the replica itself is pull-only.
        let refused = member_store
            .write_memory_entry(&owner, "shared-1", edit)
            .unwrap_err();
        assert!(refused.to_string().contains("pull-only replica"), "{refused}");
        let refused = member_store
            .rollback_memory_entry(&owner, "shared-1", "facts", 1)
            .unwrap_err();
        assert!(refused.to_string().contains("pull-only replica"), "{refused}");
        let doc = member_store.documents().unwrap().remove(0);
        assert_eq!(doc.memory_revisions.len(), 2);
        assert_eq!(doc.memory_entries[0].body, "v2");
    }

    #[test]
    fn blocked_memory_proposal_redaction_stores_nothing_and_keeps_the_key() {
        let (_dir, store, _owner, member) = setup_store();
        let failing =
            crate::shared_redaction::SharedRedactionFilter::failing_for_test("vault unavailable");
        let error = store
            .submit_memory_proposal_with_filter(
                &member,
                "shared-1",
                "retry-key",
                "notes",
                "plain proposed body",
                None,
                "note",
                &failing,
            )
            .unwrap_err();
        assert!(error.to_string().contains("vault unavailable"), "{error}");
        assert!(store.memory_proposals("shared-1").unwrap().is_empty());

        let bypass = crate::shared_redaction::SharedRedactionFilter::bypassing_for_test();
        let error = store
            .submit_memory_proposal_with_filter(
                &member,
                "shared-1",
                "retry-key",
                "notes",
                "my secret is password: hunter2",
                None,
                "",
                &bypass,
            )
            .unwrap_err();
        assert!(error.to_string().contains("secret"), "{error}");
        assert!(store.memory_proposals("shared-1").unwrap().is_empty());

        let first = store
            .submit_memory_proposal(
                &member,
                "shared-1",
                "retry-key",
                "notes",
                "plain proposed body",
                None,
                "note",
            )
            .expect("the blocked attempt did not consume the idempotency key");
        assert_eq!(first.state, SharedMemoryProposalState::Open);
        assert_eq!(first.author_member_id, "member-a");
        assert_eq!(first.author_device_id, "device-a");

        let resent = store
            .submit_memory_proposal(
                &member,
                "shared-1",
                "retry-key",
                "notes",
                "plain proposed body",
                None,
                "note",
            )
            .unwrap();
        assert_eq!(resent.id, first.id);
        assert_eq!(store.memory_proposals("shared-1").unwrap().len(), 1);

        let conflict = store
            .submit_memory_proposal(
                &member,
                "shared-1",
                "retry-key",
                "notes",
                "different body",
                None,
                "note",
            )
            .unwrap_err();
        assert!(conflict.to_string().contains("already used"), "{conflict}");
        assert_eq!(store.memory_proposals("shared-1").unwrap().len(), 1);
    }
}
