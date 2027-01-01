//! Shared Bot contracts for the minimal v1 design (issue #1050).
//!
//! A Shared Bot is owned by one owner device, and its shared data lives in a
//! dedicated owner-owned document store rather than in the personal bot rows.
//! The v1 contract here covers the owner-authored entities, the local
//! `SharedBotLink`, the member state machine, and the pure
//! `(subject, resource_kind, action)` ACL used by every shared-row write.
//!
//! The ACL is deliberately shaped after Pi Roam's extensible permission
//! triple: a subject, a resource kind, and `Read | Write | Use`. v1 keeps both
//! the resource kinds and the roles minimal (shared messages, shared memory,
//! member profiles, member management; owner and member). Groups, deep Place
//! hierarchies, and GitHub-specific connections are not core resources.
//! External service integrations are configured by the user through plugins,
//! skills, or workflows instead of being baked into this ACL.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::shared_redaction::SharedMessagePayload;

/// The longest a Shared Bot id may be (it is one directory name under
/// `shared-bots/`).
pub const MAX_SHARED_BOT_ID: usize = 64;

/// The longest a Shared Room id may be.
pub const MAX_SHARED_ROOM_ID: usize = 64;

/// The default shared room id. v1 has one shared room per Shared Bot and every
/// v1 message and outbox item uses this id.
pub const DEFAULT_SHARED_ROOM_ID: &str = "shared";

/// Title of the default shared room backfilled into v1 documents.
pub const DEFAULT_SHARED_ROOM_TITLE: &str = "Shared";

/// Whether `id` can name a Shared Bot: one safe path segment, no traversal,
/// and no hidden name. The engine uses it directly under `shared-bots/`.
pub fn valid_shared_bot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SHARED_BOT_ID
        && id
            .chars()
            .next()
            .is_some_and(|first| first.is_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !id.contains('/')
        && !id.contains('\\')
}

/// Whether `id` can name a Shared Room: the same safe single path segment
/// rules as a Shared Bot id, capped at [`MAX_SHARED_ROOM_ID`].
pub fn valid_shared_room_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SHARED_ROOM_ID
        && id
            .chars()
            .next()
            .is_some_and(|first| first.is_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !id.contains('/')
        && !id.contains('\\')
}

/// The Shared Bot's own lifecycle state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedBotStatus {
    #[default]
    Active,
    Archived,
}

/// One Shared Bot hosted by its owner device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBot {
    pub id: String,
    pub title: String,
    /// The member row that owns this Shared Bot. It is the only subject with
    /// write access to shared bot settings, memberships, and shared memory.
    pub owner_member_id: String,
    /// The one owner device that holds write authority for this Shared Bot
    /// (Shared Bot v2 §3.4). Empty in v1 documents; migration reads the
    /// owner member's `peerDeviceId` as this initial authoritative device.
    #[serde(default)]
    pub owner_device_id: String,
    #[serde(default)]
    pub status: SharedBotStatus,
    #[serde(default)]
    pub share_messages: bool,
    #[serde(default)]
    pub share_memory: bool,
}

/// A subject's v1 role in one Shared Bot. Roles stay minimal: the owner and
/// ordinary invited members. Richer roles belong to a later contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedBotRole {
    Owner,
    #[default]
    Member,
}

impl SharedBotRole {
    pub fn as_str(self) -> &'static str {
        match self {
            SharedBotRole::Owner => "owner",
            SharedBotRole::Member => "member",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "owner" => Some(SharedBotRole::Owner),
            "member" => Some(SharedBotRole::Member),
            _ => None,
        }
    }
}

/// Where an invited peer stands in one Shared Bot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedMemberState {
    /// Invited but not yet accepted; no shared doc access.
    #[default]
    Invited,
    /// Accepted; may read the shared documents and submit its own writes.
    Active,
    /// Stopped; terminal, and every new request is refused.
    Revoked,
}

impl SharedMemberState {
    pub fn as_str(self) -> &'static str {
        match self {
            SharedMemberState::Invited => "invited",
            SharedMemberState::Active => "active",
            SharedMemberState::Revoked => "revoked",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "invited" => Some(SharedMemberState::Invited),
            "active" => Some(SharedMemberState::Active),
            "revoked" => Some(SharedMemberState::Revoked),
            _ => None,
        }
    }

    /// Whether moving from this state to `next` is accepted. Repeating the
    /// current state is an idempotent no-op; otherwise `invited` may become
    /// `active` or `revoked`, and `active` may become `revoked`. `revoked` is
    /// terminal. The transition is pure, so the engine store and tests share
    /// the same rule.
    pub fn can_transition_to(self, next: Self) -> bool {
        self == next
            || matches!(
                (self, next),
                (SharedMemberState::Invited, SharedMemberState::Active)
                    | (SharedMemberState::Invited, SharedMemberState::Revoked)
                    | (SharedMemberState::Active, SharedMemberState::Revoked)
            )
    }

    /// Apply the state machine, returning the new state or the refused pair.
    pub fn transition_to(self, next: Self) -> Result<Self, InvalidMemberTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidMemberTransition {
                from: self,
                to: next,
            })
        }
    }
}

/// A refused member state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidMemberTransition {
    pub from: SharedMemberState,
    pub to: SharedMemberState,
}

impl fmt::Display for InvalidMemberTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "shared bot member cannot move from {} to {}",
            self.from.as_str(),
            self.to.as_str()
        )
    }
}

impl std::error::Error for InvalidMemberTransition {}

/// One member of a Shared Bot. Owner-authoritative: only the owner writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotMember {
    pub shared_bot_id: String,
    pub member_id: String,
    /// The first active device of this membership, kept for v1 compatibility.
    /// In v2 the authoritative device list is [`SharedBotMemberDevice`].
    pub peer_device_id: String,
    /// The verified User ID this member belongs to. Absent for a v1 member
    /// until a legacy device is locally bound to a DeviceGrant (§3.7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default)]
    pub role: SharedBotRole,
    #[serde(default)]
    pub state: SharedMemberState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
}

/// One device belonging to a Shared Bot member (Shared Bot v2 §3.4).
///
/// Device rows are settled by the owner device in the owner's shared
/// document. They are not a new ACL resource kind: they belong to
/// `MemberManagement`, and they are not personal registry facts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotMemberDevice {
    pub shared_bot_id: String,
    pub member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_public_key: Option<String>,
    #[serde(default)]
    pub state: SharedMemberState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by_device_id: Option<String>,
    /// A synthesized row for a v1 member that has no DeviceGrant yet.
    #[serde(default)]
    pub legacy: bool,
}

impl SharedBotMemberDevice {
    pub fn transition_state(
        &mut self,
        next: SharedMemberState,
        now: DateTime<Utc>,
    ) -> Result<(), InvalidMemberTransition> {
        let next = self.state.transition_to(next)?;
        if next == self.state {
            return Ok(());
        }
        self.state = next;
        match next {
            SharedMemberState::Invited => {}
            SharedMemberState::Active => {
                if self.linked_at.is_none() {
                    self.linked_at = Some(now);
                }
            }
            SharedMemberState::Revoked => {
                if self.revoked_at.is_none() {
                    self.revoked_at = Some(now);
                }
            }
        }
        Ok(())
    }
}

impl SharedBotMember {
    /// Apply the state machine and stamp the matching lifecycle timestamp.
    /// The timestamp is passed in so callers (and tests) stay deterministic.
    pub fn transition_state(
        &mut self,
        next: SharedMemberState,
        now: DateTime<Utc>,
    ) -> Result<(), InvalidMemberTransition> {
        let next = self.state.transition_to(next)?;
        if next == self.state {
            return Ok(());
        }
        self.state = next;
        match next {
            SharedMemberState::Invited => {}
            SharedMemberState::Active => {
                if self.joined_at.is_none() {
                    self.joined_at = Some(now);
                }
            }
            SharedMemberState::Revoked => {
                if self.revoked_at.is_none() {
                    self.revoked_at = Some(now);
                }
            }
        }
        Ok(())
    }
}

/// The member-controlled profile shared with the other members. It carries
/// display and model-preference fields only; credentials, provider settings,
/// account names, and local paths never belong here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMemberProfile {
    pub member_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// What kind of shared room text a message carries. v1 only shares the
/// person's words and the local bot's final answer, never tool calls or
/// command output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedMessageKind {
    #[default]
    User,
    BotFinal,
}

/// One owner-managed room in a Shared Bot. Every active member of the Shared
/// Bot may read and use every room; only the owner may create, rename, or
/// archive one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedRoom {
    pub id: String,
    #[serde(default)]
    pub shared_bot_id: String,
    #[serde(default)]
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
}

impl SharedRoom {
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// One append-only message in a Shared Bot's shared room. The owner assigns
/// `seq` when it accepts the submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMessage {
    pub id: String,
    pub seq: u64,
    pub room_id: String,
    pub author_member_id: String,
    pub author_device_id: String,
    #[serde(default)]
    pub kind: SharedMessageKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One owner-managed shared memory entry. Shared memory is a separate
/// document from every member's personal `MEMORY.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMemoryEntry {
    pub key: String,
    pub body: String,
    #[serde(default = "first_revision")]
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
}

fn first_revision() -> u64 {
    1
}

/// One retained past revision of a shared memory entry. History is append-only
/// on the owner device and replicated read-only in the separate shared memory
/// document, so a member can inspect it and the owner can roll back to it
/// without ever touching personal `MEMORY.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMemoryRevision {
    pub key: String,
    pub body: String,
    #[serde(default = "first_revision")]
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
}

impl From<&SharedMemoryEntry> for SharedMemoryRevision {
    fn from(entry: &SharedMemoryEntry) -> Self {
        Self {
            key: entry.key.clone(),
            body: entry.body.clone(),
            revision: entry.revision,
            updated_at: entry.updated_at,
        }
    }
}

/// State of a member's shared memory edit proposal. A proposal is `open`
/// until the owner approves it (`accepted`) or declines it (`declined`), or
/// its author withdraws it (`withdrawn`); the last three are terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedMemoryProposalState {
    #[default]
    Open,
    Accepted,
    Declined,
    Withdrawn,
}

impl SharedMemoryProposalState {
    pub fn as_str(self) -> &'static str {
        match self {
            SharedMemoryProposalState::Open => "open",
            SharedMemoryProposalState::Accepted => "accepted",
            SharedMemoryProposalState::Declined => "declined",
            SharedMemoryProposalState::Withdrawn => "withdrawn",
        }
    }

    pub fn is_terminal(self) -> bool {
        self != SharedMemoryProposalState::Open
    }
}

/// One member's proposed edit to shared memory (Shared Bot v2 §5). The row
/// lives in the owner's Shared Bot document and is replicated read-only to
/// member replicas. Its body is always stored after the shared redaction
/// boundary has run on both the sender and owner devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMemoryProposal {
    pub id: String,
    pub key: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
    #[serde(default)]
    pub note: String,
    pub author_member_id: String,
    pub author_device_id: String,
    #[serde(default)]
    pub state: SharedMemoryProposalState,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_revision: Option<u64>,
    #[serde(default)]
    pub edited_by_owner: bool,
}

/// The local mapping from a Shared Bot to the local bot following it on this
/// device. Device-local and never replicated as a shared document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotLink {
    pub shared_bot_id: String,
    pub local_bot_id: String,
    pub followed_at: DateTime<Utc>,
}

/// Whether a device-local outbox submission is still waiting for the owner to
/// accept it (`pending`) or has been accepted into the shared log
/// (`accepted`). A redaction failure leaves the item where it was; it never
/// advances either the outbox state or the shared log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedOutboxState {
    #[default]
    Pending,
    Accepted,
    /// The owner refused the target room (archived or missing); the item is
    /// kept but is no longer retried automatically until edited or discarded.
    Blocked,
}

/// One member device's pending submission to a Shared Bot room. Outbox rows
/// live only on the member's device and survive the owner being offline; a
/// flush sends each `idempotencyKey` once and the owner returns the existing
/// accepted message on retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedOutboxItem {
    pub idempotency_key: String,
    pub shared_bot_id: String,
    #[serde(default = "default_shared_room_id")]
    pub room_id: String,
    #[serde(default)]
    pub kind: SharedMessageKind,
    pub payload: SharedMessagePayload,
    #[serde(default)]
    pub state: SharedOutboxState,
}

fn default_shared_room_id() -> String {
    DEFAULT_SHARED_ROOM_ID.to_string()
}

/// What a subject wants to do with a shared resource. Pi Roam's action triple:
/// `Read` views the resource, `Write` creates or changes it, and `Use` feeds it
/// into a local execution (for v1, shared messages and shared memory may be
/// used as cited input to a member's local bot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedAction {
    Read,
    Write,
    Use,
}

impl SharedAction {
    pub fn as_str(self) -> &'static str {
        match self {
            SharedAction::Read => "read",
            SharedAction::Write => "write",
            SharedAction::Use => "use",
        }
    }
}

/// The minimal v1 resource kinds in the shared-boundary ACL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedResourceKind {
    /// The append-only shared room log. An active member's `Write` is a
    /// submission that the owner validates and commits with a `seq`; it never
    /// rewrites another member's row.
    SharedMessage,
    /// Owner-managed shared memory entries. Members may read and use them,
    /// never write them.
    SharedMemory,
    /// Member edit proposals for shared memory. A member's `Write` submits a
    /// proposal row only; it never grants `Write` on `SharedMemory` itself.
    SharedMemoryProposal,
    /// Member profiles. An active member may write only its own profile; the
    /// target identity check is separate from the kind-level ACL.
    Profile,
    /// Shared rooms. Owner-only writes; members may read and use every room.
    SharedRoom,
    /// Shared Bot settings, membership rows, and lifecycle. Owner-only writes.
    MemberManagement,
}

impl SharedResourceKind {
    /// Map a shared row kind from `authority` to its v1 ACL resource.
    pub fn from_row_kind(kind: &str) -> Option<Self> {
        match kind {
            crate::authority::KIND_SHARED_BOTS
            | crate::authority::KIND_SHARED_BOT_MEMBERS
            | crate::authority::KIND_SHARED_BOT_MEMBER_DEVICES
            | crate::authority::KIND_SHARED_BOT_LINKS => Some(SharedResourceKind::MemberManagement),
            crate::authority::KIND_SHARED_MEMBER_PROFILES => Some(SharedResourceKind::Profile),
            crate::authority::KIND_SHARED_ROOMS => Some(SharedResourceKind::SharedRoom),
            crate::authority::KIND_SHARED_MESSAGES => Some(SharedResourceKind::SharedMessage),
            crate::authority::KIND_SHARED_MEMORY_ENTRIES
            | crate::authority::KIND_SHARED_MEMORY_REVISIONS => {
                Some(SharedResourceKind::SharedMemory)
            }
            crate::authority::KIND_SHARED_MEMORY_PROPOSALS => {
                Some(SharedResourceKind::SharedMemoryProposal)
            }
            _ => None,
        }
    }
}

/// The authenticated subject a shared request is checked as. The engine builds
/// it from the verified peer binding and the current membership row, never
/// from a request's claimed author fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedSubject {
    pub member_id: String,
    pub peer_device_id: String,
    #[serde(default)]
    pub role: SharedBotRole,
    #[serde(default)]
    pub state: SharedMemberState,
}

impl SharedSubject {
    /// Build a subject from a persisted membership row (the pair-bound identity
    /// and role/state the owner last recorded).
    pub fn from_member(member: &SharedBotMember) -> Self {
        Self {
            member_id: member.member_id.clone(),
            peer_device_id: member.peer_device_id.clone(),
            role: member.role,
            state: member.state,
        }
    }

    /// Build a subject from the authenticated device row. Both the member row
    /// and the device row must be active.
    pub fn from_member_device(
        member: &SharedBotMember,
        device: &SharedBotMemberDevice,
    ) -> Self {
        Self {
            member_id: member.member_id.clone(),
            peer_device_id: device.device_id.clone(),
            role: member.role,
            state: if member.state == SharedMemberState::Active
                && device.state == SharedMemberState::Active
            {
                SharedMemberState::Active
            } else {
                device.state
            },
        }
    }
}

/// The signing domain for adding a device to an existing Shared Bot member
/// (Shared Bot v2 §3.4). Both the existing active device and the new device
/// sign the same canonical request payload; the old user-key-only path is
/// never accepted for adding a device.
pub const SHARED_BOT_DEVICE_LINK_DOMAIN: &str = "crosspond-shared-bot-device-link-v1\n";

/// What an existing active device asks the owner to add: one new device of
/// the same User ID to a member. The authenticated peer device id must match
/// `existing_device_id`, and `device_id` must match the authenticated device
/// of the new-device side when presented on that side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBotDeviceLinkRequest {
    #[serde(default)]
    pub shared_bot_id: String,
    #[serde(default)]
    pub member_id: String,
    #[serde(default)]
    pub user_id: String,
    /// The new device being added.
    #[serde(default, alias = "newDeviceId")]
    pub device_id: String,
    #[serde(default, alias = "newDevicePublicKey")]
    pub device_public_key: String,
    /// A one-time nonce for this add-device request (fresh direct pairing).
    #[serde(default)]
    pub nonce: String,
    /// The existing active device that signs the request.
    #[serde(default, alias = "approvingDeviceId")]
    pub existing_device_id: String,
    /// Signature by the existing active device's device key over
    /// [`shared_bot_device_link_payload`].
    #[serde(default, alias = "existingSignature")]
    pub existing_device_signature: String,
    /// Signature by the new device's device key over the canonical payload
    /// (or over the one-time nonce domain payload).
    #[serde(default, alias = "newDeviceSignature")]
    pub device_signature: String,
}

/// Design name for an add-device request (`LinkSharedBotDeviceRequest`).
pub type LinkSharedBotDeviceRequest = SharedBotDeviceLinkRequest;

/// The canonical bytes both devices sign for one add-device request.
pub fn shared_bot_device_link_payload(request: &SharedBotDeviceLinkRequest) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SHARED_BOT_DEVICE_LINK_DOMAIN.as_bytes());
    for value in [
        &request.shared_bot_id,
        &request.member_id,
        &request.user_id,
        &request.device_id,
        &request.device_public_key,
        &request.nonce,
        &request.existing_device_id,
    ] {
        out.extend_from_slice(value.as_bytes());
        out.push(b'\n');
    }
    out
}

/// The shorter payload the new device may sign over the one-time nonce alone.
pub fn shared_bot_device_nonce_payload(nonce: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"crosspond-shared-bot-device-nonce-v1\n");
    out.extend_from_slice(nonce.as_bytes());
    out
}

/// The signing domain for a signed Shared Bot release (Shared Bot v2 §6.1).
/// The owner device signs both document snapshots and their header with its
/// device key; no other signing domain is accepted for a release.
pub const SHARED_BOT_RELEASE_DOMAIN: &str = "crosspond-shared-bot-release-v1\n";

/// One signed generation of both owner-hosted Shared Bot documents.
///
/// `bot_snapshot` and `memory_snapshot` are the base64-encoded registry
/// document bytes; `bot_digest` and `memory_digest` are the lowercase hex
/// SHA-256 digests of those exact bytes. A member adopts the two snapshots
/// together or not at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharedBotRelease {
    #[serde(default)]
    pub shared_bot_id: String,
    #[serde(default = "default_release_epoch")]
    pub epoch: u64,
    #[serde(default = "default_release_generation")]
    pub generation: u64,
    #[serde(default)]
    pub owner_device_id: String,
    #[serde(default)]
    pub owner_user_id: String,
    #[serde(default = "default_release_issued_at")]
    pub issued_at: DateTime<Utc>,
    #[serde(default)]
    pub bot_digest: String,
    #[serde(default)]
    pub memory_digest: String,
    #[serde(default, alias = "botSnapshotBytes", alias = "botBytes")]
    pub bot_snapshot: String,
    #[serde(default, alias = "memorySnapshotBytes", alias = "memoryBytes")]
    pub memory_snapshot: String,
    #[serde(default)]
    pub signature: String,
}

fn default_release_epoch() -> u64 {
    1
}

fn default_release_generation() -> u64 {
    1
}

fn default_release_issued_at() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH
}

impl Default for SharedBotRelease {
    fn default() -> Self {
        Self {
            shared_bot_id: String::new(),
            epoch: default_release_epoch(),
            generation: default_release_generation(),
            owner_device_id: String::new(),
            owner_user_id: String::new(),
            issued_at: default_release_issued_at(),
            bot_digest: String::new(),
            memory_digest: String::new(),
            bot_snapshot: String::new(),
            memory_snapshot: String::new(),
            signature: String::new(),
        }
    }
}

/// The canonical bytes the owner device signs for one release. It covers the
/// header (id, epoch, generation, owner ids, issued time), both snapshot
/// digests, and both snapshot encodings; never the signature itself.
pub fn shared_bot_release_signing_payload(release: &SharedBotRelease) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SHARED_BOT_RELEASE_DOMAIN.as_bytes());
    let epoch = release.epoch.to_string();
    let generation = release.generation.to_string();
    let issued_at = release.issued_at.to_rfc3339();
    for value in [
        &release.shared_bot_id,
        &epoch,
        &generation,
        &release.owner_device_id,
        &release.owner_user_id,
        &issued_at,
        &release.bot_digest,
        &release.memory_digest,
        &release.bot_snapshot,
        &release.memory_snapshot,
    ] {
        out.extend_from_slice(value.as_bytes());
        out.push(b'\n');
    }
    out
}

/// The pure `(subject, resource_kind, action)` ACL decision for v1.
///
/// Invited and revoked members are denied every action. The active owner is
/// allowed every action on every v1 resource. An active member may read its
/// shared documents, submit shared messages (`Write` on `SharedMessage`),
/// update its own profile (`Write` on `Profile`, with the caller also checking
/// the target member id), and consume messages/memory through a local bot
/// (`Use`). It may not write shared memory, member management, or another
/// member's profile.
pub fn check_shared_acl(
    subject: &SharedSubject,
    resource_kind: SharedResourceKind,
    action: SharedAction,
) -> bool {
    if subject.member_id.trim().is_empty() || subject.peer_device_id.trim().is_empty() {
        return false;
    }
    if subject.state != SharedMemberState::Active {
        return false;
    }
    match subject.role {
        SharedBotRole::Owner => true,
        SharedBotRole::Member => match resource_kind {
            SharedResourceKind::SharedMessage => {
                matches!(
                    action,
                    SharedAction::Read | SharedAction::Write | SharedAction::Use
                )
            }
            SharedResourceKind::SharedMemory => {
                matches!(action, SharedAction::Read | SharedAction::Use)
            }
            SharedResourceKind::SharedMemoryProposal => {
                matches!(
                    action,
                    SharedAction::Read | SharedAction::Write | SharedAction::Use
                )
            }
            SharedResourceKind::Profile => {
                matches!(
                    action,
                    SharedAction::Read | SharedAction::Write | SharedAction::Use
                )
            }
            SharedResourceKind::SharedRoom => {
                matches!(action, SharedAction::Read | SharedAction::Use)
            }
            SharedResourceKind::MemberManagement => matches!(action, SharedAction::Read),
        },
    }
}

/// Whether `subject` may write `target_member_id`'s profile. The kind-level
/// ACL permits an active member to write profiles; this adds the ownership
/// check so one member can never impersonate another.
pub fn check_shared_profile_write(subject: &SharedSubject, target_member_id: &str) -> bool {
    check_shared_acl(subject, SharedResourceKind::Profile, SharedAction::Write)
        && (subject.role == SharedBotRole::Owner || subject.member_id == target_member_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::{
        KIND_SHARED_BOT_LINKS, KIND_SHARED_BOT_MEMBERS, KIND_SHARED_BOTS,
        KIND_SHARED_MEMBER_PROFILES, KIND_SHARED_MEMORY_ENTRIES, KIND_SHARED_MEMORY_PROPOSALS,
        KIND_SHARED_MEMORY_REVISIONS, KIND_SHARED_MESSAGES, KIND_SHARED_ROOMS,
    };

    fn subject(role: SharedBotRole, state: SharedMemberState) -> SharedSubject {
        SharedSubject {
            member_id: if role == SharedBotRole::Owner {
                "owner".into()
            } else {
                "member-a".into()
            },
            peer_device_id: "device-a".into(),
            role,
            state,
        }
    }

    #[test]
    fn shared_bot_ids_are_one_safe_directory_name() {
        for good in ["shared-1", "team_a", "a1.2"] {
            assert!(valid_shared_bot_id(good), "{good}");
        }
        for bad in [
            "",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "two words",
            "-lead",
        ] {
            assert!(!valid_shared_bot_id(bad), "{bad}");
        }
        assert!(!valid_shared_bot_id(&"x".repeat(MAX_SHARED_BOT_ID + 1)));
    }

    #[test]
    fn member_state_machine_is_forward_only_after_revocation() {
        use SharedMemberState::{Active, Invited, Revoked};
        assert_eq!(Invited.transition_to(Active).unwrap(), Active);
        assert_eq!(Invited.transition_to(Revoked).unwrap(), Revoked);
        assert_eq!(Active.transition_to(Revoked).unwrap(), Revoked);
        // Repeating the current state is an idempotent no-op.
        assert_eq!(Invited.transition_to(Invited).unwrap(), Invited);
        assert_eq!(Active.transition_to(Active).unwrap(), Active);
        assert_eq!(Revoked.transition_to(Revoked).unwrap(), Revoked);

        assert!(Active.transition_to(Invited).is_err());
        assert!(Revoked.transition_to(Active).is_err());
        assert!(Revoked.transition_to(Invited).is_err());
        assert!(!Revoked.can_transition_to(Active));
    }

    #[test]
    fn member_transition_stamps_joined_and_revoked() {
        use chrono::TimeZone;
        let invited_at = Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).unwrap();
        let joined_at = Utc.with_ymd_and_hms(2026, 12, 31, 1, 0, 0).unwrap();
        let revoked_at = Utc.with_ymd_and_hms(2026, 12, 31, 2, 0, 0).unwrap();
        let mut member = SharedBotMember {
            shared_bot_id: "shared-1".into(),
            member_id: "member-a".into(),
            peer_device_id: "device-a".into(),
            user_id: None,
            role: SharedBotRole::Member,
            state: SharedMemberState::Invited,
            joined_at: None,
            revoked_at: None,
        };
        member
            .transition_state(SharedMemberState::Active, joined_at)
            .unwrap();
        assert_eq!(member.joined_at, Some(joined_at));
        assert_eq!(member.revoked_at, None);
        member
            .transition_state(SharedMemberState::Revoked, revoked_at)
            .unwrap();
        assert_eq!(member.joined_at, Some(joined_at));
        assert_eq!(member.revoked_at, Some(revoked_at));
        assert_eq!(member.state, SharedMemberState::Revoked);
        assert!(
            member
                .transition_state(SharedMemberState::Active, invited_at)
                .is_err()
        );
    }

    #[test]
    fn owner_can_read_write_and_use_every_v1_resource() {
        let owner = subject(SharedBotRole::Owner, SharedMemberState::Active);
        for resource in [
            SharedResourceKind::SharedMessage,
            SharedResourceKind::SharedMemory,
            SharedResourceKind::SharedMemoryProposal,
            SharedResourceKind::Profile,
            SharedResourceKind::SharedRoom,
            SharedResourceKind::MemberManagement,
        ] {
            for action in [SharedAction::Read, SharedAction::Write, SharedAction::Use] {
                assert!(
                    check_shared_acl(&owner, resource, action),
                    "{resource:?} {action:?}"
                );
            }
        }
    }

    #[test]
    fn active_member_cannot_write_shared_memory_or_member_management() {
        let member = subject(SharedBotRole::Member, SharedMemberState::Active);
        assert!(!check_shared_acl(
            &member,
            SharedResourceKind::SharedMemory,
            SharedAction::Write
        ));
        assert!(!check_shared_acl(
            &member,
            SharedResourceKind::MemberManagement,
            SharedAction::Write
        ));
        assert!(check_shared_acl(
            &member,
            SharedResourceKind::SharedMemory,
            SharedAction::Read
        ));
        assert!(check_shared_acl(
            &member,
            SharedResourceKind::SharedMemory,
            SharedAction::Use
        ));
        for action in [SharedAction::Read, SharedAction::Write, SharedAction::Use] {
            assert!(
                check_shared_acl(&member, SharedResourceKind::SharedMemoryProposal, action),
                "{action:?}"
            );
        }
        assert!(check_shared_acl(
            &member,
            SharedResourceKind::MemberManagement,
            SharedAction::Read
        ));
        assert!(!check_shared_acl(
            &member,
            SharedResourceKind::MemberManagement,
            SharedAction::Use
        ));
    }

    #[test]
    fn active_member_submits_messages_and_writes_only_own_profile() {
        let member = subject(SharedBotRole::Member, SharedMemberState::Active);
        for action in [SharedAction::Read, SharedAction::Write, SharedAction::Use] {
            assert!(check_shared_acl(
                &member,
                SharedResourceKind::SharedMessage,
                action
            ));
        }
        assert!(check_shared_profile_write(&member, "member-a"));
        assert!(!check_shared_profile_write(&member, "member-b"));
        assert!(check_shared_acl(
            &member,
            SharedResourceKind::Profile,
            SharedAction::Use
        ));
    }

    #[test]
    fn invited_and_revoked_subjects_are_denied_everything() {
        for state in [SharedMemberState::Invited, SharedMemberState::Revoked] {
            for role in [SharedBotRole::Owner, SharedBotRole::Member] {
                let subject = subject(role, state);
                for resource in [
                    SharedResourceKind::SharedMessage,
                    SharedResourceKind::SharedMemory,
                    SharedResourceKind::SharedMemoryProposal,
                    SharedResourceKind::Profile,
                    SharedResourceKind::SharedRoom,
                    SharedResourceKind::MemberManagement,
                ] {
                    for action in [SharedAction::Read, SharedAction::Write, SharedAction::Use] {
                        assert!(
                            !check_shared_acl(&subject, resource, action),
                            "{role:?} {state:?} {resource:?} {action:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn blank_or_unbound_subjects_are_denied() {
        let mut member = subject(SharedBotRole::Member, SharedMemberState::Active);
        member.member_id.clear();
        assert!(!check_shared_acl(
            &member,
            SharedResourceKind::SharedMessage,
            SharedAction::Read
        ));
        let mut member = subject(SharedBotRole::Member, SharedMemberState::Active);
        member.peer_device_id.clear();
        assert!(!check_shared_acl(
            &member,
            SharedResourceKind::SharedMessage,
            SharedAction::Read
        ));
    }

    #[test]
    fn room_ids_are_safe_path_segments() {
        for good in ["shared", "room-1", "team_a", "a1.2"] {
            assert!(valid_shared_room_id(good), "{good}");
        }
        for bad in ["", "..", ".hidden", "../escape", "a/b", "two words", "-lead"] {
            assert!(!valid_shared_room_id(bad), "{bad}");
        }
        assert!(!valid_shared_room_id(&"x".repeat(MAX_SHARED_ROOM_ID + 1)));
    }

    #[test]
    fn members_can_read_rooms_but_only_owner_writes_them() {
        let member = subject(SharedBotRole::Member, SharedMemberState::Active);
        assert!(check_shared_acl(&member, SharedResourceKind::SharedRoom, SharedAction::Read));
        assert!(check_shared_acl(&member, SharedResourceKind::SharedRoom, SharedAction::Use));
        assert!(!check_shared_acl(&member, SharedResourceKind::SharedRoom, SharedAction::Write));
        let owner = subject(SharedBotRole::Owner, SharedMemberState::Active);
        for action in [SharedAction::Read, SharedAction::Write, SharedAction::Use] {
            assert!(check_shared_acl(&owner, SharedResourceKind::SharedRoom, action));
        }
    }

    #[test]
    fn shared_contracts_round_trip_as_camel_case_json() {
        use chrono::TimeZone;
        let at = Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).unwrap();
        let member = SharedBotMember {
            shared_bot_id: "shared-1".into(),
            member_id: "member-a".into(),
            peer_device_id: "device-a".into(),
            user_id: None,
            role: SharedBotRole::Member,
            state: SharedMemberState::Invited,
            joined_at: Some(at),
            revoked_at: None,
        };
        let json = serde_json::to_value(&member).unwrap();
        assert_eq!(json["sharedBotId"], "shared-1");
        assert_eq!(json["peerDeviceId"], "device-a");
        assert_eq!(json["state"], "invited");
        assert_eq!(serde_json::from_value::<SharedBotMember>(json).unwrap(), member);

        let message = SharedMessage {
            id: "m1".into(),
            seq: 3,
            room_id: "room-1".into(),
            author_member_id: "member-a".into(),
            author_device_id: "device-a".into(),
            kind: SharedMessageKind::BotFinal,
            text: "done".into(),
            reply_to: Some("m0".into()),
            created_at: at,
        };
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["authorMemberId"], "member-a");
        assert_eq!(json["kind"], "botFinal");
        assert_eq!(json["replyTo"], "m0");
        assert_eq!(serde_json::from_value::<SharedMessage>(json).unwrap(), message);

        assert_eq!(
            serde_json::from_str::<SharedBotRole>("\"owner\"").unwrap(),
            SharedBotRole::Owner
        );
        assert_eq!(
            serde_json::from_str::<SharedAction>("\"use\"").unwrap(),
            SharedAction::Use
        );
    }

    #[test]
    fn shared_row_kinds_map_to_the_minimal_resources() {
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_BOTS),
            Some(SharedResourceKind::MemberManagement)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_BOT_MEMBERS),
            Some(SharedResourceKind::MemberManagement)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_BOT_LINKS),
            Some(SharedResourceKind::MemberManagement)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_MEMBER_PROFILES),
            Some(SharedResourceKind::Profile)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_ROOMS),
            Some(SharedResourceKind::SharedRoom)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_MESSAGES),
            Some(SharedResourceKind::SharedMessage)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_MEMORY_ENTRIES),
            Some(SharedResourceKind::SharedMemory)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_MEMORY_REVISIONS),
            Some(SharedResourceKind::SharedMemory)
        );
        assert_eq!(
            SharedResourceKind::from_row_kind(KIND_SHARED_MEMORY_PROPOSALS),
            Some(SharedResourceKind::SharedMemoryProposal)
        );
        assert_eq!(SharedResourceKind::from_row_kind("bots"), None);
    }
}
