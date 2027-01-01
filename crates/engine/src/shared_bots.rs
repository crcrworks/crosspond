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

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeron_proto::{
    SharedAction, SharedBot, SharedBotLink, SharedBotMember, SharedBotRole, SharedBotStatus,
    SharedMemberProfile, SharedMemberState, SharedMemoryEntry, SharedMemoryRevision, SharedMessage,
    SharedMessageKind, SharedOutboxItem, SharedOutboxState, SharedResourceKind, SharedSubject,
    check_shared_acl, check_shared_profile_write, valid_shared_bot_id,
};

use crate::EngineError;

const SHARED_DOC_FILE: &str = "shared-bot.json";
const SHARED_MEMORY_FILE: &str = "shared-memory.json";
const LINKS_FILE: &str = "links.json";
const OUTBOX_FILE: &str = "outbox.json";
const MEMBERSHIP_FILE: &str = "membership.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SharedBotDocFile {
    bot: Option<SharedBot>,
    members: Vec<SharedBotMember>,
    profiles: Vec<SharedMemberProfile>,
    messages: Vec<SharedMessage>,
    /// Keyed by `member_id` and the request's idempotency key. Stored in the
    /// same atomic document as the message list so acceptance and dedupe move
    /// together.
    accepted_submissions: BTreeMap<String, String>,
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
    pub profiles: Vec<SharedMemberProfile>,
    #[serde(default)]
    pub messages: Vec<SharedMessage>,
}

/// The owner-hosted Shared Memory document exported to a pull-only member replica.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharedBotMemorySnapshot {
    pub entries: Vec<SharedMemoryEntry>,
    #[serde(default)]
    pub revisions: Vec<SharedMemoryRevision>,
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
    pub status: SharedBotStatus,
    pub share_messages: bool,
    pub share_memory: bool,
    pub members: Vec<SharedBotMember>,
    pub profiles: Vec<SharedMemberProfile>,
    pub links: Vec<SharedBotLink>,
    /// The append-only shared room log, ordered by owner-assigned `seq`.
    pub messages: Vec<SharedMessage>,
    /// This device's local outbox rows (pending and accepted).
    pub outbox: Vec<SharedOutboxItem>,
    /// Current shared memory entries (owner copy or read-only replica).
    pub memory_entries: Vec<SharedMemoryEntry>,
    /// Retained revision history of shared memory entries, oldest first.
    pub memory_revisions: Vec<SharedMemoryRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_membership: Option<LocalSharedMembership>,
    /// True on a member's pull-only replica; false on the owner's document.
    pub replica: bool,
}

/// Persistence for Shared Bot documents rooted at `<data_dir>/shared-bots/`.
#[derive(Clone)]
pub struct SharedBotStore {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl SharedBotStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("shared-bots"),
            lock: Arc::new(Mutex::new(())),
        }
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
        read_json_or_default(&self.doc_path(shared_bot_id)?)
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
        doc.bot = Some(bot.clone());
        doc.members = vec![SharedBotMember {
            shared_bot_id: bot.id.clone(),
            member_id: subject.member_id.clone(),
            peer_device_id: subject.peer_device_id.clone(),
            role: SharedBotRole::Owner,
            state: SharedMemberState::Active,
            joined_at: Some(now),
            revoked_at: None,
        }];
        self.save_doc(&bot.id, &doc)?;
        self.save_memory(&bot.id, &SharedMemoryDocFile::default())?;
        Ok(bot)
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
        if existing.owner_member_id != subject.member_id
            || bot.owner_member_id != existing.owner_member_id
        {
            return Err(denied("only the owner may update this shared bot"));
        }
        doc.bot = Some(bot.clone());
        self.save_doc(&bot.id, &doc)?;
        Ok(bot)
    }

    /// Invite a paired peer device as a member. Repeating the same invite is
    /// idempotent; a conflicting member id is refused.
    pub fn invite_member(
        &self,
        subject: &SharedSubject,
        shared_bot_id: &str,
        member_id: &str,
        peer_device_id: &str,
    ) -> Result<SharedBotMember, EngineError> {
        ensure_allowed(
            subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Write,
        )?;
        validate_member_fields(member_id, peer_device_id)?;
        let _guard = self.lock();
        let mut doc = self.load_doc(shared_bot_id)?;
        ensure_writable(&doc, shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        require_current_member(&doc, subject)?;
        if let Some(existing) = doc.members.iter().find(|m| m.member_id == member_id) {
            if existing.role == SharedBotRole::Member
                && existing.state == SharedMemberState::Invited
                && existing.peer_device_id == peer_device_id
            {
                return Ok(existing.clone());
            }
            return Err(denied(format!(
                "member {member_id:?} already exists in this shared bot"
            )));
        }
        let member = SharedBotMember {
            shared_bot_id: shared_bot_id.to_string(),
            member_id: member_id.to_string(),
            peer_device_id: peer_device_id.to_string(),
            role: SharedBotRole::Member,
            state: SharedMemberState::Invited,
            joined_at: None,
            revoked_at: None,
        };
        doc.members.push(member.clone());
        self.save_doc(shared_bot_id, &doc)?;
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
        let member = doc
            .members
            .iter_mut()
            .find(|m| m.member_id == member_id)
            .ok_or_else(|| denied(format!("member {member_id:?} is not in this shared bot")))?;
        if member.role == SharedBotRole::Owner && next != SharedMemberState::Active {
            return Err(denied("the owner membership cannot be revoked or unjoined"));
        }
        member
            .transition_state(next, now)
            .map_err(|error| denied(error.to_string()))?;
        let updated = member.clone();
        self.save_doc(shared_bot_id, &doc)?;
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
        self.save_doc(shared_bot_id, &doc)?;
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
        self.save_memory(shared_bot_id, &memory)?;
        Ok(entry)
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
        self.save_memory(shared_bot_id, &memory)?;
        Ok(restored)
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
        let submission_key = submission_key(&subject.member_id, idempotency_key);
        if let Some(existing_id) = doc.accepted_submissions.get(&submission_key) {
            if let Some(existing) = doc.messages.iter().find(|m| &m.id == existing_id) {
                return Ok(existing.clone());
            }
        }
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
        self.save_doc(shared_bot_id, &doc)?;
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
        item.kind = item.payload.kind;
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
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
        let filtered = filter
            .filter_draft_for_send(draft)
            .map_err(|blocked| EngineError::Other(format!("shared bots: {blocked}")))?;
        let item = SharedOutboxItem {
            idempotency_key: idempotency_key.trim().to_string(),
            shared_bot_id: shared_bot_id.to_string(),
            kind: filtered.payload.kind,
            payload: filtered.payload,
            state: SharedOutboxState::Pending,
        };
        let mut outbox = self.load_outbox(shared_bot_id)?;
        if let Some(existing) = outbox
            .items
            .iter()
            .find(|row| row.idempotency_key == item.idempotency_key)
        {
            return Ok(existing.clone());
        }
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
                status: bot.status,
                share_messages: bot.share_messages,
                share_memory: bot.share_memory,
                members: doc.members,
                profiles: doc.profiles,
                links,
                messages,
                outbox,
                memory_entries: memory.entries,
                memory_revisions,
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

    /// Record an invitation received from the owner device. Only the owner
    /// writes this document; local writes to the replica are refused.
    pub fn record_invite(
        &self,
        shared_bot_id: &str,
        owner_device_id: &str,
        member_id: &str,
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
        if !snapshot.profiles.is_empty() {
            doc.profiles = snapshot.profiles;
        }
        if !snapshot.messages.is_empty() {
            doc.messages = snapshot.messages;
        }
        doc.replica = true;
        self.save_doc(shared_bot_id, &doc)?;
        let membership = LocalSharedMembership {
            shared_bot_id: shared_bot_id.to_string(),
            owner_device_id: owner_device_id.to_string(),
            member_id,
            state: member_state,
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
            member
                .transition_state(next, now)
                .map_err(|error| denied(error.to_string()))?;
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
        let owner = doc
            .members
            .iter()
            .find(|member| member.role == SharedBotRole::Owner && member.state == SharedMemberState::Active)
            .ok_or_else(|| denied("this shared bot has no active owner membership"))?;
        Ok(SharedSubject::from_member(owner))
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
        let _guard = self.lock();
        let doc = self.load_doc(shared_bot_id)?;
        require_bot(&doc, shared_bot_id)?;
        if let Some(claimed) = claimed_member_id {
            let member = doc
                .members
                .iter()
                .find(|member| member.member_id == claimed && member.role == SharedBotRole::Member)
                .ok_or_else(|| denied(format!("member {claimed:?} is not in this shared bot")))?;
            if member.peer_device_id != peer_device_id {
                return Err(denied(format!(
                    "member {claimed:?} is not bound to the authenticated peer device {peer_device_id:?}"
                )));
            }
            return Ok(member.clone());
        }
        let mut bound = doc
            .members
            .iter()
            .filter(|member| {
                member.role == SharedBotRole::Member && member.peer_device_id == peer_device_id
            });
        let Some(member) = bound.next() else {
            return Err(denied(format!(
                "no shared bot member is bound to the authenticated peer device {peer_device_id:?}"
            )));
        };
        if bound.next().is_some() {
            return Err(denied(
                "multiple members are bound to this peer device; name the member id",
            ));
        }
        Ok(member.clone())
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
            profiles: doc.profiles,
            messages: doc.messages,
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
            profiles: doc.profiles,
            messages: doc.messages,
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
        let shared_bot_id = snapshot.bot.id.as_str();
        if !valid_shared_bot_id(shared_bot_id) {
            return Err(denied(format!("invalid shared bot id {shared_bot_id:?}")));
        }
        let _guard = self.lock();
        let old = self.load_doc(shared_bot_id)?;
        if old.bot.is_some() && !old.replica {
            return Err(denied(format!(
                "shared bot {shared_bot_id:?} is owned by this device and cannot be replaced by a replica"
            )));
        }
        let new = SharedBotDocFile {
            bot: Some(snapshot.bot.clone()),
            members: snapshot.members.clone(),
            profiles: snapshot.profiles.clone(),
            messages: snapshot.messages.clone(),
            accepted_submissions: if old.replica {
                old.accepted_submissions.clone()
            } else {
                BTreeMap::new()
            },
            replica: true,
        };
        let changed = !(old.replica && old == new);
        if changed {
            self.save_doc(shared_bot_id, &new)?;
        }
        // Keep the local binding's state in step with the owner's membership row.
        let path = self.membership_path(shared_bot_id)?;
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(mut membership) = serde_json::from_slice::<LocalSharedMembership>(&bytes)
            && let Some(member) = new
                .members
                .iter()
                .find(|member| member.member_id == membership.member_id)
            && membership.state != member.state
        {
            membership.state = member.state;
            self.save_membership(&membership)?;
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
    if member.peer_device_id != subject.peer_device_id
        || member.role != subject.role
        || member.state != SharedMemberState::Active
    {
        return Err(denied(
            "the subject is not an active member bound to this peer device",
        ));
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
            status: zeron_proto::SharedBotStatus::Active,
            share_messages: true,
            share_memory: true,
        }
    }

    fn draft(subject: &SharedSubject, text: &str) -> SharedMessageDraft {
        SharedMessageDraft {
            room_id: "room-1".into(),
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
            room_id: "room-1".into(),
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
}
