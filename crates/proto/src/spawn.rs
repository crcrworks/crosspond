//! A remote spawn: the parent's intent, the target's receipt, and the bounded
//! identity bundle that travels with it (ADR 0084 §3 and §5, slice S4).
//!
//! A remote `SpawnBotThread` never writes a row in the target's name. The
//! parent writes a durable [`SpawnIntent`] in its own file, calls
//! `AcceptSpawnIntent {intent, bundle}` once, and writes its `BotThread` only
//! from the [`SpawnReceipt`] the target authored. The receipt is a
//! `spawnReceipts` registry row owned by the target, so a lost reply is
//! recovered by replication rather than by a second spawn.
//!
//! The limits are constants here, not in the engine, so the refusal a person
//! reads and the check the target applies cannot drift.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{Bot, BotBinding, Subbot};

/// The whole bundle may be this large. Over it is a refusal that names the
/// number, never a truncation.
pub const SPAWN_BUNDLE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// One file may be this large.
pub const SPAWN_FILE_MAX_BYTES: usize = 512 * 1024;
/// How many files a bundle may hold.
pub const SPAWN_BUNDLE_MAX_FILES: usize = 256;
/// How long the parent's `/healthz` probe of the target is given.
pub const SPAWN_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);
/// How long the parent waits for the one `AcceptSpawnIntent` call.
pub const SPAWN_ACCEPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long an intent may stay pending before the parent marks it expired.
pub const SPAWN_ACCEPT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// A project checkout the thread runs in, when it runs in one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnSpace {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// What the target reads to accept a spawn: everything a local thread would
/// have carried at birth, plus the identity snapshot the run reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnIntent {
    /// Minted by the parent; the idempotency key for the whole accept.
    pub spawn_id: String,
    pub parent_device: String,
    pub target_device: String,
    pub bot_id: String,
    /// `None` is the bot's implicit `worker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    pub parent_chat_id: String,
    /// The bot conversation's turn that started this thread, so the result
    /// lands in the right cohort on the parent.
    pub parent_turn_id: String,
    pub brief: String,
    /// Exactly what a locally spawned thread would have been sent
    /// ([`crate::bot_thread::derived_title`]'s sibling in the engine): the
    /// target queues this verbatim.
    pub first_message: String,
    /// The child's first turn, claimed in the target's ledger.
    pub message_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpawnSpace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The effective model configuration (the subbot's, or the bot's).
    pub binding: BotBinding,
    /// The bot row as it was at birth: the accept and the first turn do not
    /// wait on the target's replica.
    pub identity: Bot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot: Option<Subbot>,
    pub bundle: BundleManifest,
    pub created_at: DateTime<Utc>,
    /// Past it the target refuses an intent that has not started, and the
    /// parent reports an intent that produced no receipt.
    pub deadline: DateTime<Utc>,
}

/// What the parent keeps in `spawn-intents.json` beside the intent itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpawnIntentStatus {
    /// Written, and no receipt adopted yet.
    Pending,
    /// A receipt was adopted and the thread row written.
    Accepted,
    /// The target refused, or the intent never produced a receipt in time.
    Refused,
    /// The deadline passed with no receipt; a late accepted receipt is still
    /// adopted, so a durable run is never orphaned.
    Expired,
}

/// The target's answer, authored as a `spawnReceipts` registry row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnReceipt {
    pub spawn_id: String,
    pub parent_device: String,
    /// The receipt's authority.
    pub target_device: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_chat_id: Option<String>,
    /// The absolute thread-scoped home on the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_home: Option<String>,
    /// By name, for the bot to read when the spawn failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<DateTime<Utc>>,
}

impl SpawnReceipt {
    /// The one line a failed spawn hands back to the bot: the reason, and the
    /// machine that gave it. A reason that already names the machine (the
    /// harness refusal does, in the design's wording) is not prefixed again,
    /// so a bot reads one sentence rather than the device twice (S7).
    pub fn refusal_message(&self) -> String {
        match self.refusal.as_deref() {
            Some(reason) if reason.contains(&self.target_device) => reason.to_string(),
            Some(reason) => format!("{} refused the spawn: {reason}", self.target_device),
            None => format!("{} refused the spawn: it gave no reason", self.target_device),
        }
    }
}

/// Why a target would not take a spawn, as a value a caller can carry: the
/// machine, the intent it names, and the reason in words the bot can read.
/// A receipt keeps the same reason as its `refusal` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRefusal {
    pub spawn_id: String,
    pub target_device: String,
    pub reason: String,
}

impl SpawnRefusal {
    pub fn new(
        spawn_id: impl Into<String>,
        target_device: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            spawn_id: spawn_id.into(),
            target_device: target_device.into(),
            reason: reason.into(),
        }
    }
}

/// The manifest half of a bundle: what the target checks before it claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleManifest {
    /// A digest over the files (path and hash, in order).
    pub digest: String,
    pub bytes: u64,
    pub files: usize,
    /// Things left out of the bundle on purpose (a missing MCP server, a
    /// skipped file): the receipt carries them to the thread's note.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

/// One identity file: home-relative path, its hash, and its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleFile {
    pub path: String,
    /// SHA-256, hex.
    pub sha256: String,
    /// The file's bytes, base64.
    pub bytes: String,
}

/// What travels with the intent: the whole bundle, bytes included, so the
/// target can replay the same identity from disk when the parent is gone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnBundle {
    pub manifest: BundleManifest,
    pub files: Vec<BundleFile>,
}
