//! Synced entity rows (workspace doc) and local projections.
//!
//! In zeron these were synced Postgres rows; in zeron they live in the per-org
//! workspace Loro doc (see ARCHITECTURE.md §2.2) with the same field surface.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AccessMode, HarnessId, ReasoningLevel, SandboxLevel};

/// Admission limit for new pins. Concurrent offline additions may exceed it;
/// existing pins remain visible, reorderable and removable without truncation.
pub const MAX_SIDEBAR_PINS: usize = 200;

/// Validate an optimistic projection without truncating concurrent overflow.
pub fn validate_sidebar_pin_update(
    current: &[String],
    next: &[String],
) -> Result<(), &'static str> {
    let mut seen = std::collections::HashSet::new();
    if next.iter().any(|id| id.is_empty() || !seen.insert(id)) {
        return Err("Sidebar pins must be non-empty and unique");
    }
    if next.len() > MAX_SIDEBAR_PINS && next.iter().any(|id| !current.contains(id)) {
        return Err("You can pin up to 200 sessions");
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarPreferences {
    #[serde(default)]
    pub pinned_session_ids: Vec<String>,
    #[serde(default)]
    pub sections: Vec<SidebarSection>,
    /// The bots' shared manual order (issue #798): bot ids in the order the
    /// sidebar lists them. Ids the engine has no bot for are ignored, and a bot
    /// not named yet follows the named ones in registry order.
    #[serde(default)]
    pub bot_order: Vec<String>,
}

/// A user-named sidebar section. Archived sessions retain membership so restoring
/// them restores their section; deleting the section never deletes sessions.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SidebarSection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub collapsed: bool,
}

/// Watch payload for pins. `initialized` records known cached state, including
/// an empty list; `synced` records receipt of an authoritative registry state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarPreferencesState {
    /// Monotonic within one engine attachment, not a cross-device order key.
    /// Lets clients reject older watch frames after a mutation response.
    #[serde(default)]
    pub revision: u64,
    pub synced: bool,
    pub initialized: bool,
    #[serde(default)]
    pub pinned_session_ids: Vec<String>,
    #[serde(default)]
    pub sections: Vec<SidebarSection>,
    #[serde(default)]
    pub bot_order: Vec<String>,
}

impl SidebarPreferencesState {
    /// A cached initialized row remains editable offline. An unknown list does not.
    pub fn can_edit(&self) -> bool {
        self.synced || self.initialized
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    /// First registration time (zeron devices.created_at — the Devices page
    /// "Added …" fragment). Optional so pre-existing docs stay readable.
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    /// App version the device's engine last booted with — fleet staleness at a
    /// glance (Devices page). Optional so pre-existing docs stay readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Cursor SDK selected by the owning engine; absent on older engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_sdk_version: Option<String>,
    /// Protocol/document features supported by the engine currently owning
    /// this device row. Missing on older builds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl Device {
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|value| value == capability)
    }
}

/// A synced (device, folder) pair — the unit of organization in the sidebar.
/// Sessions belong to exactly one space; the space fixes their host device and
/// base cwd. Folders need not be git repos: `git_detected` is stamped by the
/// owning device (SpacesSync) and gates branch pickers / the diff sidebar on
/// every device without an RPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub id: String,
    /// Owning device — fixed at create, immutable.
    pub device_id: String,
    /// Absolute folder path on the owning device.
    pub path: String,
    /// User rename; absent ⇒ display = basename(path). As read from the
    /// registry, its repository's: the same on every copy with a shared
    /// `repository_id` (any but `local:`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Owner-stamped: is `path` inside a git work tree?
    #[serde(default)]
    pub git_detected: bool,
    /// Owner-stamped freshness timestamp of the last git check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_checked_at: Option<DateTime<Utc>>,
    /// Owner-stamped when git: canonical checkout identity of the space root
    /// (sha256(deviceId ‖ NUL ‖ git_dir)) — diff grouping key for root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
    /// Owner-stamped when git: identity shared by every clone and worktree of
    /// one repository — its trunk's root commit (`commit:<sha>`, which
    /// survives renames, transfers and remote spellings), else for a shallow
    /// or empty history the normalized origin remote (`host/owner/repo`),
    /// else `local:` + a device-scoped hash of the common git dir. Opaque to
    /// readers: projects with equal ids group together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    /// Owner-stamped when git: the GitHub repository (`owner/name`) of the
    /// folder's `origin` remote. When Cloud reaches it, a session in this
    /// project can run on its own Cloud machine (the checkout picker's Cloud).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    /// The picture its people chose for it (LWW, from any device); absent ⇒
    /// its default tile (its repository's artwork, else its initial). Shared
    /// by a repository's copies like `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<SpaceIcon>,
    /// The chat whose agent registered this project (ADR 0057, issue #304):
    /// provenance the engine stamps, never the caller. Absent when the person
    /// added it in Crosspond. It names the chat, so the person can read who
    /// added the project beside it; it grants nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_chat_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// A project's own picture: an emoji, or an image its people uploaded (an
/// https URL), on an optional palette hue. Written whole, as one field, so a
/// switch from one kind to another never mixes them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceIcon {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// A palette hue's name (`violet`, `amber`…) for the tile behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
}

impl SpaceIcon {
    /// The longest emoji kept (a ZWJ family with skin tones is ~35 bytes).
    pub const MAX_EMOJI_BYTES: usize = 64;
    pub const MAX_IMAGE_URL_BYTES: usize = 1024;
    pub const MAX_HUE_BYTES: usize = 24;

    /// Trimmed, each part checked: an emoji short and without control
    /// characters, an image an https URL, a hue a lowercase word. `None`
    /// when nothing is left (the default tile); `Err` names the bad part.
    pub fn normalized(self) -> Result<Option<SpaceIcon>, &'static str> {
        let trim = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let (emoji, image, hue) = (trim(self.emoji), trim(self.image), trim(self.hue));
        if let Some(e) = &emoji
            && (e.len() > Self::MAX_EMOJI_BYTES || e.chars().any(char::is_control))
        {
            return Err("emoji");
        }
        if let Some(i) = &image
            && (i.len() > Self::MAX_IMAGE_URL_BYTES
                || !i.starts_with("https://")
                || i.chars().any(|c| c.is_control() || c.is_whitespace()))
        {
            return Err("image");
        }
        if let Some(h) = &hue
            && (h.len() > Self::MAX_HUE_BYTES || !h.chars().all(|c| c.is_ascii_lowercase()))
        {
            return Err("hue");
        }
        if emoji.is_some() && image.is_some() {
            return Err("both");
        }
        if emoji.is_none() && image.is_none() && hue.is_none() {
            return Ok(None);
        }
        Ok(Some(SpaceIcon { emoji, image, hue }))
    }
}

impl Space {
    /// Name override, else basename(path), else the path itself.
    /// Lives here (proto) so UI and engine agree on the derivation.
    pub fn display_name(&self) -> &str {
        if let Some(name) = self.name.as_deref()
            && !name.trim().is_empty()
        {
            return name;
        }
        let trimmed = self.path.trim_end_matches(['/', '\\']);
        trimmed
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatConfig {
    pub harness: HarnessId,
    pub model: Option<String>,
    pub reasoning: Option<ReasoningLevel>,
    #[serde(default)]
    pub model_options: serde_json::Map<String, serde_json::Value>,
    pub sandbox: SandboxLevel,
    /// The chat's access mode; absent on chats created before modes, which
    /// ran with full access.
    #[serde(default, skip_serializing_if = "AccessMode::is_full_access")]
    pub access: AccessMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
}

/// Immutable-at-run-start repository context owned by one conversation.
///
/// This is deliberately separate from the live checkout snapshot: another
/// chat may change the branch at the same checkout without changing which
/// branch this conversation belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSourceContext {
    pub checkout_id: String,
    pub repo_root: String,
    pub cwd: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    /// Owning (host) device.
    pub device_id: String,
    pub title: Option<String>,
    /// A short 1-2 sentence summary of what this chat is about, written by the
    /// auto-titler alongside the title (issue #796). Absent on chats not yet
    /// summarized and on rows written before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub archived: bool,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    /// Canonical id of the repo checkout/worktree this chat operates in.
    pub checkout_id: Option<String>,
    /// Repository identity captured for this conversation immediately before
    /// its harness run. Unlike `branch`, this is never inferred from another
    /// chat sharing the same checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_context: Option<ConversationSourceContext>,
    pub config: Option<ChatConfig>,
    pub last_message_preview: Option<String>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// Harness-native session id of the chat's latest run — engine-owned resume
    /// continuity across engine restarts (zeron's `chats.harness_session_id`).
    /// Empty string = explicit
    /// "do not resume" tombstone after a rejected resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_id: Option<String>,
    /// Cwd the harness session was created under. Harness session stores are
    /// cwd-scoped (claude keys conversations by project directory), so resume
    /// is only injected when the next run launches from the same cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_cwd: Option<String>,
    /// Slug of the harness (`HarnessId::as_str`) that owns
    /// `harness_session_id`. A resume id only means something to the harness
    /// that minted it, so a chat switched to another provider must not hand
    /// it over. `None` on rows written before the tag existed: those are
    /// taken to belong to the chat's configured harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_harness: Option<String>,
    /// The `Space` this chat works in (a project folder on a device), when it
    /// works in one. `None` for a projectless session (its own scratch folder
    /// or a legacy `~`), a bot-home chat, and a row whose space has gone: views
    /// do not render a dangling space id, and the hosting device's repair sweep
    /// deletes its own danglers (ADR 0089).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// Synced LWW seen marker — compared against `last_message_at` to derive
    /// the "completed (finished but unseen)" indicator. Reading a chat on any
    /// device clears the badge everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    /// How many of its messages the person has not read: its own assistant
    /// entries (a turn's reply, continuations joined) written after
    /// `last_seen_at` — never the person's own messages, never the machinery's
    /// rows. Written by the engine that hosts the chat (the only one holding
    /// its transcript) as a turn finishes, and cleared wherever the chat is
    /// seen (`last_seen_at` moves). It rides the row like `running_subagents`
    /// so every device's sidebar can say it for a chat it has not opened.
    /// Missing on older peers (read as 0).
    #[serde(default)]
    pub unread_count: u32,
    /// The entry a person marked unread from ("Mark unread" on a transcript
    /// message): everything from it onward counts as unread until the chat is
    /// seen again. Synced like `unread_count`, so every device shows the same
    /// unread boundary and count; absent on rows written before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_from: Option<String>,
    /// Which sync room generation serves this chat (docs/chat2-sync.md M2):
    /// `None`/1 = legacy s2 loro room, 2 = chat2 dumb relay. The HOST flips
    /// this in the same breath as seeding the chat2 checkpoint; every device
    /// dials the room the registry names. Per-chat and instantly revertible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_gen: Option<u32>,
    /// The chat this one hangs off: the conversation a side chat was forked
    /// from, or the chat whose agent spawned this one through the Crosspond MCP
    /// server. Children stay out of the main sidebar and list under their
    /// parent instead. Absent for top-level chats; a dangling id (parent
    /// deleted) is tolerated rather than cascaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<String>,
    /// What a child (`parent_chat_id`) is to its parent: a side chat the
    /// person treats as a conversation of its own, or a subagent the
    /// parent's agent delegated to (listed under the parent's Subagents).
    /// Recorded when an agent creates the child through the Crosspond MCP
    /// server; `None` on top-level chats, on side chats a person started or
    /// forked, and on rows written before the field existed (all read as
    /// side chats). A value from a newer peer this build doesn't know
    /// decodes to `None` rather than costing the row.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_child_kind"
    )]
    pub child_kind: Option<ChildKind>,
    /// Put to sleep by the person until a time (the Activity sidebar's
    /// Asleep): synced, so every device shows it asleep, and the engine that
    /// hosts the chat wakes it early the moment it starts asking for the
    /// person or fails (an ask already open when it was put to sleep is no
    /// such moment). Read it through [`Chat::sleep_state`]. Missing on older
    /// peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep: Option<ChatSleep>,
    /// The bot whose conversation this chat is, when it is one: a bot's
    /// persistent main conversation, or a thread the bot spawned. `None`
    /// defines a **plain session** ([`Chat::is_plain_session`]): it uses only
    /// its workspace (a `Space` or projectless folder) and its [`ChatConfig`],
    /// and inherits no bot home, memory, instructions, subbot/role, or bot
    /// ledger (ADR 0089). Absent on every chat a person starts themselves, and
    /// on rows written before bots existed — those stay plain sessions with no
    /// rewrite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// What a bot's chat is to its bot: a user-facing conversation the
    /// person talks to it in, or an execution thread it started. Absent on
    /// chats a person started, and on rows written before a bot could own
    /// more than one chat (see [`Chat::is_bot_user_chat`] for how those
    /// read). A value from a newer peer this build doesn't know decodes to
    /// `None` rather than costing the row.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_bot_chat_kind"
    )]
    pub bot_chat_kind: Option<BotChatKind>,
    /// The subbot this chat runs as an actor (ADR 0046), when one more
    /// specific than the bot's default `worker` was named at birth. Absent
    /// reads as the bot's `worker` — today's plain thread execution — and on
    /// every row written before subbots existed, so nothing is rewritten on
    /// upgrade. The row is what lets a thread placed on another device resolve
    /// the same actor there; the identity itself lives on the subbot's row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    /// Whether the engine wrote this chat's title itself rather than a person.
    /// `Some(true)`: an engine-managed title — the bot placeholder ("Ada 2"),
    /// an AI summary, or a fallback excerpt — which the auto-titler may upgrade
    /// or update when the topic changes (issue #225, #741).
    /// `Some(false)`: a person's or explicit rename landed, so the titler
    /// leaves it alone. `None`: the row was written before the flag existed;
    /// an untitled chat or a bot additional chat wearing its placeholder shape
    /// is still titler-owned, while any legacy real title is protected (see
    /// `crates/engine/src/titles.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_auto: Option<bool>,
    /// The number this chat was made with in its bot's placeholder name ("Ada
    /// 2", issue #225), recorded when the chat is made so a rename to empty
    /// puts this chat's own number back (issue #267) — not the count the bot
    /// has by then, which would let clearing an older chat take a newer chat's
    /// number. Counted from the bot's conversation as 1. Absent on chats the
    /// engine never numbered (a person's own chat, a bot's main conversation)
    /// and on rows written before numbers were recorded, which read as their
    /// place among the bot's chats instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_chat_number: Option<u32>,
    /// The chat whose bot opened this one, when a bot made it for itself
    /// (issue #455): provenance the engine stamps from the calling
    /// conversation, never the caller, so the person can read which chat
    /// started a new top-level conversation. It grants nothing and is absent
    /// on every other chat — a bot's main conversation, a thread it started,
    /// and every chat a person made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_chat_id: Option<String>,
}

/// A chat put to sleep ([`Chat::sleep`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSleep {
    /// When it wakes on its own.
    pub until: DateTime<Utc>,
    /// When it was put to sleep.
    pub at: DateTime<Utc>,
    /// Woken early (it asked for the person, or failed): when. Its time
    /// passing needs no write; [`Chat::sleep_state`] reads that from `until`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woke_at: Option<DateTime<Utc>>,
}

/// Where a chat stands with its sleep at a moment ([`Chat::sleep_state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepState {
    /// Never put to sleep, or woken and seen since.
    Awake,
    /// Asleep until then.
    Asleep { until: DateTime<Utc> },
    /// Woke then (its time came, or it asked for the person), and nobody
    /// has looked at it since.
    Woke { at: DateTime<Utc> },
}

/// Which backend a bot runs on: the harness, and the model and reasoning
/// effort when the person pinned them. `None` means *not chosen here*: the
/// run then takes the backend's own default, exactly as a chat with no pinned
/// model does. Nothing fills these in by guessing — a value the provider does
/// not declare stays unknown (the native-parity invariant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBinding {
    pub harness: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
}

/// How a bot's threads run when they run as the bot itself (issue #639):
/// the model binding its threads use instead of the bot's own binding.
///
/// It is a setting on the bot, not a subbot: a thread runs either as the bot
/// itself or as a named subbot. An absent model follows the bot's `backend`
/// (then the harness's own; the device's shared default is a creation-time
/// value since issue #641). A bot's own threads are write-capable; read-only
/// is a capability of a named subbot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotThreads {
    /// The model configuration the bot's own threads run; `None` follows
    /// [`Bot::backend`]. A binding that pins no model lets its harness choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<BotBinding>,
}

impl BotThreads {
    pub fn is_empty(&self) -> bool {
        self.model.is_none()
    }
}

/// An optional group of Crosspond's own zeron MCP tools that a bot may be
/// offered (issue #659). Most tools (core) are always offered; these groups
/// cost declaration tokens on every request, so they are opt-in per bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ZeronToolCategory {
    /// Plugin authoring, installation and inspection.
    Plugins,
    /// Template authoring, status, import, export and app description.
    Templates,
    /// Theme reading, authoring and wearing.
    Themes,
    /// A category written by a newer peer that this build does not know.
    #[serde(other)]
    Unknown,
}

impl ZeronToolCategory {
    /// Every optional category this build offers, in display order.
    pub const ALL: [Self; 3] = [Self::Plugins, Self::Templates, Self::Themes];

    /// The canonical word for this category (also its JSON spelling).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plugins => "plugins",
            Self::Templates => "templates",
            Self::Themes => "themes",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a category word, accepting the singular aliases as well. `None`
    /// for a word this build does not know.
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "plugins" | "plugin" => Some(Self::Plugins),
            "templates" | "template" => Some(Self::Templates),
            "themes" | "theme" => Some(Self::Themes),
            _ => None,
        }
    }
}

/// A named Crosspond tool profile: the default offers core tools only, while
/// `full` turns on every optional category in [`ZeronToolCategory::ALL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ZeronToolProfile {
    #[serde(rename = "default")]
    Default,
    #[serde(rename = "full")]
    Full,
    /// A profile written by a newer peer that this build does not know.
    #[serde(other)]
    Unknown,
}

impl Default for ZeronToolProfile {
    fn default() -> Self {
        Self::Default
    }
}

impl ZeronToolProfile {
    /// The canonical word for this profile (also its JSON spelling).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Full => "full",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a profile word, accepting `core`, `all` and `authoring` aliases.
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "default" | "core" | "core-only" => Some(Self::Default),
            "full" | "all" | "authoring" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Which optional Crosspond tool categories a bot is offered (issue #659). The
/// default (absent on rows written before it) offers every core tool and none
/// of the optional plugin/template/theme groups; `full` or a named category
/// opts in to those 21 tools.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotToolProfile {
    #[serde(default)]
    pub profile: ZeronToolProfile,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<ZeronToolCategory>,
}

impl BotToolProfile {
    /// The profile with every optional category enabled.
    pub fn full() -> Self {
        Self {
            profile: ZeronToolProfile::Full,
            categories: Vec::new(),
        }
    }

    /// A profile naming specific optional categories on top of the default.
    pub fn with_categories(categories: &[ZeronToolCategory]) -> Self {
        Self {
            profile: ZeronToolProfile::Default,
            categories: categories.to_vec(),
        }
    }

    /// Whether this profile changes any default behavior. Used to keep old
    /// rows and default values out of the wire JSON.
    pub fn is_default(&self) -> bool {
        self.profile == ZeronToolProfile::Default && self.categories.is_empty()
    }

    /// The optional categories enabled by this profile.
    pub fn enabled_categories(&self) -> Vec<ZeronToolCategory> {
        if self.profile == ZeronToolProfile::Full {
            return ZeronToolCategory::ALL.to_vec();
        }
        self.categories
            .iter()
            .copied()
            .filter(|category| *category != ZeronToolCategory::Unknown)
            .collect()
    }

    /// Whether `category` is enabled by this profile.
    pub fn allows(&self, category: ZeronToolCategory) -> bool {
        self.profile == ZeronToolProfile::Full || self.categories.contains(&category)
    }

    /// Drop unknown categories, duplicates and put the list in canonical
    /// order. `full` already enables them all, so its explicit list is empty
    /// (the canonical form the environment round-trips through).
    pub fn normalize(&mut self) {
        if self.profile == ZeronToolProfile::Full {
            self.categories.clear();
            return;
        }
        let mut seen: Vec<ZeronToolCategory> = Vec::new();
        for category in ZeronToolCategory::ALL {
            if self.categories.contains(&category) {
                seen.push(category);
            }
        }
        self.categories = seen;
    }

    /// Reject words this build does not know (an RPC caller's typo) rather
    /// than silently keeping a category that enables nothing. Rows read from
    /// a peer are normalized instead, so a newer peer's category degrades to
    /// off rather than losing the bot row.
    pub fn validate(&self) -> Result<(), String> {
        if self.profile == ZeronToolProfile::Unknown {
            return Err("unknown Crosspond tool profile: use `default` or `full`".into());
        }
        if self.categories.contains(&ZeronToolCategory::Unknown) {
            return Err(format!(
                "unknown Crosspond tool category: use {}",
                ZeronToolCategory::ALL
                    .iter()
                    .map(|category| category.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        Ok(())
    }

    /// Profile and category words for the run's environment.
    pub fn env_values(&self) -> (&'static str, String) {
        let categories = self
            .enabled_categories()
            .into_iter()
            .map(ZeronToolCategory::as_str)
            .collect::<Vec<_>>()
            .join(",");
        (self.profile.as_str(), categories)
    }

    /// Rebuild a profile from the run environment's two values.
    pub fn from_env(profile: Option<&str>, categories: Option<&str>) -> Self {
        let profile = profile.and_then(ZeronToolProfile::parse).unwrap_or_default();
        let categories = categories
            .unwrap_or_default()
            .split(',')
            .filter(|word| !word.trim().is_empty())
            .filter_map(|word| ZeronToolCategory::parse(word))
            .collect();
        let mut profile = Self {
            profile,
            categories,
        };
        profile.normalize();
        profile
    }
}

/// The id of the one bot Crosspond ships with: the settings bot, seeded on a
/// first launch and the way every other bot is made (design 3.9, issue 39).
///
/// It is here rather than in the engine because two crates gate on it: the
/// engine refuses to delete it and keeps its skills current, and Crosspond's
/// MCP server offers its bot-making tools in its conversation only.
pub const SETTINGS_BOT_ID: &str = "settings";

/// The name a person sees for [`SETTINGS_BOT_ID`] — the sidebar row and its
/// conversation.
pub const SETTINGS_BOT_NAME: &str = "Settings";

/// A persistent bot: an identity in the engine that outlives the window, owns
/// one home directory of plain markdown and one main conversation.
///
/// The row lives in the workspace registry beside chats and spaces (it syncs
/// for free, and survives a restart with them); its *content* — `BOTS.md`
/// (behaviour) and `MEMORY.md` (knowledge) — stays plain files under
/// `home`, so a person can edit them with any editor and the next turn reads
/// what they wrote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bot {
    pub id: String,
    pub name: String,
    /// The device that holds the home directory (and runs the bot's turns).
    pub device_id: String,
    /// Absolute path of the bot's home directory on `device_id`. The engine
    /// makes it when it creates the bot and records it here; `None` only on a
    /// row whose home has not been made on this device yet (one written by
    /// another device, or by a hand-made row), where the engine falls back to
    /// `{data_dir}/bots/{id}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    pub backend: BotBinding,
    /// The bot's one persistent main conversation (a chat with this bot's id
    /// as `Chat::bot_id`). Made with the bot; absent only on a row whose
    /// conversation has not been created yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_chat_id: Option<String>,
    /// The projects this bot may work in (design 3.6's linked project
    /// workspaces): the checkouts a thread it starts can be given instead of
    /// the home. Written whole (`set_bot_projects`), so two devices editing
    /// the list at once resolve last-writer-wins instead of merging into
    /// something neither of them chose. Empty on every row written before the
    /// link existed, which reads as "this bot works in its home".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<BotProject>,
    /// The shared skill library entries this bot may use, by id: its
    /// attachment set (ADR 0023). The definitions live once, in this device's
    /// skill library (`{data}/skills/<id>/SKILL.md`); the bot carries only the
    /// ids, and a turn of this bot (its conversation, or a thread it started)
    /// sees exactly these plus the private skills in its own home. Written
    /// whole (`SetBotSkills`), so two devices editing it end on one of their
    /// lists. Empty on every row written before the attachment existed, and an
    /// empty list means no shared skill — never all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The MCP servers this bot may use, by server id (`McpServerView::id`, or
    /// `plugin-<pluginId>` for a plugin's native server): its attachment set
    /// (ADR 0023). The servers stay registered centrally in Settings → MCP,
    /// and a bot's run stamps only these; an ordinary chat keeps the whole
    /// enabled set. Written whole (`SetBotMcpServers`); empty means no server
    /// — least capability, never everything by accident. A secret is never
    /// here: the vault or the local store keeps it, always.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    /// This bot's own thread limits, over this device's (issue #406). Every
    /// field absent is the device's choice, which is the built-in default when
    /// the device has none — so a row written before the setting existed reads
    /// exactly as it behaved, and a bot never has an "unlimited".
    #[serde(default, skip_serializing_if = "crate::BotThreadLimits::is_empty")]
    pub thread_limits: crate::BotThreadLimits,
    /// What its threads run as the bot itself: the thread model binding
    /// (issue #639). Absent on rows written before the setting existed, where
    /// a configured legacy `worker` row is migrated into it.
    #[serde(default, skip_serializing_if = "crate::BotThreads::is_empty")]
    pub threads: crate::BotThreads,
    /// The legacy per-bot Decision Model that decides this bot's workflow
    /// judged stages (`triage`, `review`, `merge-proposal`, …). Settings → Bot
    /// now edits the device-wide common Decision Model (`GetDecisionModel` /
    /// `SetDecisionModel`), which wins for every bot when set; this row value
    /// is kept readable (and written only through the legacy
    /// `SetBotDecisionModel`) so existing rows and older peers keep deciding as
    /// they did while the common setting is unset. Absent then falls through to
    /// the stage's decision role, else the reviewer role, else the bot itself
    /// with its thread model (the legacy `worker` fallback). A stage-specific
    /// `decisionRole` binding still overrides either model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_model: Option<BotBinding>,
    /// The legacy per-bot harness/model this bot's automatic chat titles use.
    /// Settings → Bot now edits the device-wide common Title Model
    /// (`GetTitleModel` / `SetTitleModel`), which wins for every bot when set;
    /// this row value is kept readable (and written only through the legacy
    /// `SetBotTitleModel`) so existing rows keep titling as they did while the
    /// common setting is unset. Absent then inherits the device's title
    /// settings, then Auto (the chat's session harness and selected model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_model: Option<BotBinding>,
    /// What a message sent while one of this bot's turns runs does (issue
    /// #428): queue it, or steer it into the live turn. Absent is *not
    /// chosen here* — this device's setting (`GetSendMode`/`SetSendMode`)
    /// holds instead, and the built-in default (steer) under that. A row
    /// written before the setting existed, or by a peer that does not know
    /// it, resolves exactly as it behaved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_mode: Option<crate::SendMode>,
    /// Which optional Crosspond MCP tool categories this bot is offered (issue
    /// #659). Absent is the default profile: core tools only, without the 21
    /// plugin/template/theme authoring tools. `full` or a named category opts
    /// in; the Settings bot always has them.
    #[serde(default, skip_serializing_if = "BotToolProfile::is_default")]
    pub tool_profile: BotToolProfile,
    /// Whether this bot offers the engine's `development` workflow (issue
    /// #999): enabled by default, including on rows written before the setting
    /// existed. Disabling hides `development` from the bot's template library
    /// (and so from `workflow_templates` and `start_task`) without deleting the
    /// seeded files in its home; re-enabling brings them back.
    #[serde(
        default = "default_development_workflow",
        skip_serializing_if = "is_true"
    )]
    pub development_workflow: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
}

/// The default for [`Bot::development_workflow`]: every existing bot keeps the
/// `development` workflow it already had until the person turns it off.
fn default_development_workflow() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl Bot {
    /// The principal a bot's writes are issued as (`QueueCommand`'s
    /// `issuedBy`): a bot appends only its own entries, like any other
    /// writer.
    pub fn principal(&self) -> String {
        format!("bot:{}", self.id)
    }

    /// Whether `project_id` is one of the projects this bot may work in.
    pub fn links_project(&self, project_id: &str) -> bool {
        self.projects.iter().any(|link| link.space_id == project_id)
    }

    /// Whether the shared skill library entry `skill_id` is attached to this
    /// bot.
    pub fn uses_skill(&self, skill_id: &str) -> bool {
        self.skills.iter().any(|id| id == skill_id)
    }

    /// Whether the MCP server `server_id` is attached to this bot.
    pub fn uses_mcp_server(&self, server_id: &str) -> bool {
        self.mcp_servers.iter().any(|id| id == server_id)
    }

    /// The link for `project_id`, when the bot has one.
    pub fn project_link(&self, project_id: &str) -> Option<&BotProject> {
        self.projects
            .iter()
            .find(|link| link.space_id == project_id)
    }

    /// The longest role a link may carry, in **bytes** (what the row and the
    /// prompt actually hold). A role is one short line — what the bot is to that
    /// project ("the site", "the engine") — not a description.
    pub const MAX_ROLE_BYTES: usize = 120;

    /// The role as stored: trimmed, one line, bounded to
    /// [`Self::MAX_ROLE_BYTES`] bytes on a char boundary. `None` when nothing is
    /// left (a link without a role is a link with no explanation needed).
    pub fn normalized_role(role: Option<&str>) -> Option<String> {
        let role = role?.trim();
        if role.is_empty() {
            return None;
        }
        let flat = role.split_whitespace().collect::<Vec<_>>().join(" ");
        // Bytes, on a char boundary: the limit is what the row and the prompt
        // can hold, so a multi-byte role does not quietly exceed it.
        let mut out = String::new();
        for c in flat.chars() {
            if out.len() + c.len_utf8() > Self::MAX_ROLE_BYTES {
                break;
            }
            out.push(c);
        }
        Some(out)
    }

    /// Whether it is archived: its row, home and conversation stay, but its
    /// turns run without it (no identity, `BOTS.md` or `MEMORY.md`) until it
    /// is unarchived.
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// One project a bot is linked to (design 3.6's linked project workspaces):
/// an existing project of the app (a `Space`: a folder on a device), and what
/// the bot is to it.
///
/// The link is deliberately this small. The checkout, its branch, its
/// worktrees and its diffs stay the project's — nothing here is a second
/// project model, so a thread that names a linked project runs in exactly the
/// checkout any other chat of that project runs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProject {
    /// The project's id (a `Space` row). Never a path: the path is the
    /// project's and may move on its device without the link changing.
    pub space_id: String,
    /// What the bot is to this project, in its own words and one short line
    /// ("the site", "the engine and its tests"). Listed in the bot's prompt
    /// so it can choose where a piece of work belongs; absent when the
    /// project's own name says enough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub linked_at: DateTime<Utc>,
}

/// A child chat's relation to its parent ([`Chat::child_kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChildKind {
    /// A side conversation: shown under the parent's side chats.
    Side,
    /// Delegated work: shown under the parent's subagents.
    Subagent,
    /// A collaboration thread (issue #159): a shared transcript the host bot
    /// invited other bots into, read and joined by the person. Shown under the
    /// conversation that hosts it, marked as a collaboration rather than a
    /// subagent.
    Collaboration,
}

impl ChildKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChildKind::Side => "side",
            ChildKind::Subagent => "subagent",
            ChildKind::Collaboration => "collaboration",
        }
    }

    /// The kind a stored value names; `None` for one this build doesn't know.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "side" => Some(ChildKind::Side),
            "subagent" => Some(ChildKind::Subagent),
            "collaboration" => Some(ChildKind::Collaboration),
            _ => None,
        }
    }
}

/// Decode `childKind` leniently: an unknown kind (a newer peer's) or a
/// non-string reads as `None`, never failing the row.
pub fn lenient_child_kind<'de, D>(deserializer: D) -> Result<Option<ChildKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(ChildKind::parse))
}

/// What a bot's chat is to its bot ([`Chat::bot_chat_kind`]).
///
/// A bot owns one identity — its home, its memory, its skills, its MCP
/// servers and its backend — and any number of *user-facing chats*: separate
/// conversational contexts that all run as that bot, each one started by a
/// person (or by a bot at a person's word through `NewBotConversation`) and each one
/// listed under the bot's row. A bot has no "main conversation" any more
/// (issue #425, Phase 3): its old one survives as an ordinary chat, and
/// [`Bot::conversation_chat_id`] is legacy metadata nothing routes by.
///
/// An execution thread the bot started ([`Chat::parent_chat_id`]) is not a
/// chat the person talks to: it belongs to the chat or task that needed the
/// work. There are no hidden background chats; the retired `background` kind
/// reads as unknown (and is migrated to `Chat` on workspace open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotChatKind {
    /// A user-facing conversation with the bot: one the person started (or the
    /// bot at their word), listed under its row.
    Chat,
    /// An execution thread the bot started (ADR 0006): a worker, nested
    /// under the chat or task that owns it rather than listed beside the
    /// person's chats.
    Thread,
}

impl BotChatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BotChatKind::Chat => "chat",
            BotChatKind::Thread => "thread",
        }
    }

    /// The kind a stored value names; `None` for one this build doesn't know.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "chat" => Some(BotChatKind::Chat),
            "thread" => Some(BotChatKind::Thread),
            _ => None,
        }
    }
}

/// Decode `botChatKind` leniently, as [`lenient_child_kind`] does.
pub fn lenient_bot_chat_kind<'de, D>(deserializer: D) -> Result<Option<BotChatKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(BotChatKind::parse))
}

impl Chat {
    /// A session the user sees in chat lists: neither another chat's worker
    /// (`parent_chat_id`) nor a hidden voice orchestrator.
    pub fn is_top_level(&self) -> bool {
        self.parent_chat_id.is_none() && !crate::voice::is_orchestrator_chat(&self.id)
    }

    /// True when this chat syncs over the chat2 dumb relay.
    pub fn on_chat2(&self) -> bool {
        self.room_gen.unwrap_or(1) >= 2
    }

    /// Whether this chat is a **plain workspace session**: no bot owns it
    /// (`bot_id = None`), so it runs with only its workspace (a project
    /// `Space`, its own scratch folder, or a legacy `~`) and its [`ChatConfig`]
    /// — no bot home, memory, instructions, role/subbot, or bot ledger
    /// (ADR 0089). Rows written before bots existed are plain sessions without
    /// any migration.
    pub fn is_plain_session(&self) -> bool {
        self.bot_id.is_none()
    }

    /// Whether a bot owns this chat (its conversation or a thread it started).
    pub fn is_bot_chat(&self) -> bool {
        !self.is_plain_session()
    }

    /// Whether this chat is a user-facing conversation of the bot it belongs
    /// to, rather than an execution thread it started.
    ///
    /// `main_conversation` is the bot's legacy `conversation_chat_id` when the
    /// caller has the bot row at hand; it is consulted only for a row written
    /// before kinds existed, where the chat that used to be the bot's main
    /// conversation still reads as a chat. A chat with no `bot_id` is nobody's
    /// conversation — the person's own.
    pub fn is_bot_user_chat(&self, main_conversation: Option<&str>) -> bool {
        if self.is_plain_session() {
            return false;
        }
        match self.bot_chat_kind {
            Some(BotChatKind::Chat) => true,
            Some(BotChatKind::Thread) => false,
            None => main_conversation == Some(self.id.as_str()),
        }
    }

    /// The bot this chat is a user-facing conversation of, with the bot row
    /// consulted (its archived state is not checked here).
    pub fn is_bot_user_chat_of(&self, bot: &Bot) -> bool {
        self.bot_id.as_deref() == Some(bot.id.as_str())
            && self.is_bot_user_chat(bot.conversation_chat_id.as_deref())
    }
}

impl Chat {
    /// True when the chat has activity the user hasn't seen on any device.
    /// A manual unread boundary or an engine-counted unread reply counts even
    /// when the seen stamp is already at or past `lastMessageAt` — the same
    /// rule that clears them when the chat is marked seen.
    pub fn unseen(&self) -> bool {
        self.seen_marks().unseen()
            || self.unread_count > 0
            || self
                .unread_from
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
    }

    /// What its display status reads from the chat itself.
    pub fn seen_marks(&self) -> SeenMarks {
        SeenMarks {
            last_message_at: self.last_message_at,
            last_seen_at: self.last_seen_at,
        }
    }

    /// Its sleep at `now` ([`ChatSleep::state`]). Pure.
    pub fn sleep_state(&self, now: DateTime<Utc>) -> SleepState {
        self.sleep.as_ref().map_or(SleepState::Awake, |sleep| {
            sleep.state(self.last_seen_at, now)
        })
    }
}

/// What a chat's display status reads from the chat itself: when it last
/// said something, and when it was last seen. A viewport that holds chats
/// as raw rows reads these two and derives the status as every other does
/// ([`crate::view::display_status_from`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeenMarks {
    pub last_message_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

impl SeenMarks {
    /// It said something since it was last seen.
    pub fn unseen(&self) -> bool {
        match (self.last_message_at, self.last_seen_at) {
            (Some(msg), Some(seen)) => msg > seen,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

impl ChatSleep {
    /// Where its chat stands at `now`, last seen at `last_seen_at`: asleep
    /// until its time unless woken early; once woken, "woke" until the chat
    /// is seen after it woke. Pure.
    pub fn state(&self, last_seen_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> SleepState {
        let woke = match self.woke_at {
            Some(at) => at,
            None if self.until > now => return SleepState::Asleep { until: self.until },
            None => self.until,
        };
        if last_seen_at.is_some_and(|seen| seen >= woke) {
            SleepState::Awake
        } else {
            SleepState::Woke { at: woke }
        }
    }
}

/// Display status for a chat row/tab: the four user-facing states plus a
/// distinct Errored. Derived — never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatIndicator {
    Working,
    AwaitingInput,
    /// It waits on work it started: after its turn ended, on what will wake it
    /// (a background agent, a command it said it waits on, a child chat it
    /// delegated to), or mid-turn with nothing else running but a tool call
    /// blocked on another chat. Not finished, not working, nothing for the
    /// person yet.
    Waiting,
    Errored,
    /// Finished running (or errored out) but not seen yet on any device.
    Completed,
    Idle,
}

/// Derive display status from fresh evidence. Use `view::display_status` at
/// presentation boundaries; it handles stale activity without inventing success.
pub fn chat_indicator(chat: &Chat, live: Option<&Session>) -> ChatIndicator {
    indicator_from(chat.seen_marks(), live, true)
}

pub(crate) fn indicator_from(
    chat: SeenMarks,
    live: Option<&Session>,
    terminal_activity: bool,
) -> ChatIndicator {
    let terminal = live
        .filter(|_| terminal_activity)
        .and_then(|s| s.terminal_activity.as_ref());
    let terminal_unseen = terminal.is_some_and(|activity| {
        chat.last_seen_at
            .is_none_or(|seen| activity.updated_at > seen)
    });
    match live.map(|s| {
        if terminal_activity {
            s.activity_status()
        } else {
            s.status
        }
    }) {
        // All its turn does is wait for another chat.
        Some(SessionStatus::Working)
            if live.is_some_and(|s| s.status == SessionStatus::Working && s.blocked_on_wait) =>
        {
            ChatIndicator::Waiting
        }
        Some(SessionStatus::Working) => ChatIndicator::Working,
        Some(SessionStatus::AwaitingInput) => ChatIndicator::AwaitingInput,
        Some(SessionStatus::Idle) if live.is_some_and(|s| s.waiting.is_some()) => {
            ChatIndicator::Waiting
        }
        _ if live.is_some_and(|s| s.status == SessionStatus::Errored) && chat.unseen()
            || terminal_unseen
                && terminal.is_some_and(|a| a.report.state == crate::ProgramState::Error) =>
        {
            ChatIndicator::Errored
        }
        _ if terminal_unseen
            && terminal.is_some_and(|a| a.report.state == crate::ProgramState::Done) =>
        {
            ChatIndicator::Completed
        }
        _ if chat.unseen()
            && !live.is_some_and(|s| {
                s.last_turn_outcome
                    .is_some_and(|o| o.status == crate::DoneStatus::Interrupted)
            }) =>
        {
            ChatIndicator::Completed
        }
        _ => ChatIndicator::Idle,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    Idle,
    Working,
    AwaitingInput,
    Errored,
}

/// Native outcome evidence survives coalesced watches, including consecutive
/// turns with the same outcome. Terminal leases never rewrite `finished_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTurnOutcome {
    pub status: crate::DoneStatus,
    pub finished_at: DateTime<Utc>,
    /// Interrupted by its engine's own stop, which its next start picks back
    /// up: the turn isn't over, whoever waits for it. Missing on older peers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumes: bool,
}

/// Live run status for a chat — drives the Working indicator and sidebar status dots.
/// Staleness-checked client-side against `updated_at` so a crashed backend never shows
/// an eternal "Working".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// Latest native turn outcome, independently of process lifetime and
    /// unread activity. Missing on older peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_outcome: Option<NativeTurnOutcome>,
    /// OSC 7501 activity is additive; it never changes native `status` or
    /// `last_completed_turn` (which command execution and waits rely on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_activity: Option<crate::TerminalActivity>,
    /// Last successfully completed assistant turn. Retained while the next turn
    /// runs so coalesced status watches do not lose normal queue completions.
    /// Interrupts, failures and liveness expiry never advance this marker.
    #[serde(default)]
    pub last_completed_turn: Option<String>,
    pub chat_id: String,
    pub device_id: String,
    pub status: SessionStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    /// Subagents of this chat streaming right now. Rides the session row (and
    /// its staleness window) so every device's sidebar can badge a chat it
    /// has not opened; read it through `view::running_subagents`.
    #[serde(default)]
    pub running_subagents: u32,
    /// Processes the chat's agent started in the background that still run
    /// (Claude's `run_in_background` shells, Codex commands that outlived
    /// their turn). The runtime's own authoritative set, oldest first; read it
    /// through `view::background_tasks`. Missing on older peers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_tasks: Vec<BackgroundTask>,
    /// Set while the turn has ended and the agent waits on background work
    /// that wakes it when it ends (`status` stays `Idle`; the completion it
    /// would mark is held back until the wait is over). Only the hosting
    /// engine writes it, heartbeating the row while it holds; read it
    /// through `view::waiting`, which drops a stale one. Missing on older
    /// peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<SessionWaiting>,
    /// The turn runs, and all it does is block on another chat (Crosspond's
    /// `wait_for_turn`, or a create or send asked to wait): it reads as
    /// Waiting, while `status` stays `Working`. Missing on older peers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked_on_wait: bool,
}

/// What a chat's agent waits on after its turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWaiting {
    /// When the turn ended into the wait.
    pub since: DateTime<Utc>,
    /// The work it waits on, oldest first (empty for a moment after the
    /// last of it ended, while the wake turn starts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<WaitingOn>,
}

/// One piece of work a waiting agent will be woken by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingOn {
    /// The runtime's id for it (a background process's `BackgroundTask::id`).
    pub id: String,
    pub kind: WaitingKind,
    /// What it is, as the person would read it: a command, or an agent's task.
    pub label: String,
    /// The child chat doing it ([`WaitingKind::SubagentChat`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_chat_id: Option<String>,
    /// The device that child runs on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// The agent it runs on, so a device that hasn't the child's row yet can
    /// still name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<crate::HarnessId>,
    /// When it was handed over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
}

impl WaitingOn {
    /// Work of the chat's own runtime.
    pub fn runtime(id: impl Into<String>, kind: WaitingKind, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            label: label.into(),
            child_chat_id: None,
            device_id: None,
            harness: None,
            started_at: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitingKind {
    /// A background agent: it always reports back.
    Agent,
    /// A background process the agent said it waits on.
    Process,
    /// A child chat it delegated to, on any device and provider.
    SubagentChat,
    /// A durable workflow wait the engine will wake the chat for (issue #845).
    WorkflowWait,
    /// A kind from a newer peer.
    #[serde(other)]
    Other,
}

/// One background process of a chat's agent, as its runtime reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTask {
    /// The runtime's id for it: what `StopBackgroundTask` and
    /// `ReadBackgroundTaskOutput` address.
    pub id: String,
    /// The command line, or the agent's description of it when the runtime
    /// never said what it runs.
    pub command: String,
    /// The agent's one-line description, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// When the host first saw it running.
    pub started_at: DateTime<Utc>,
}

/// The tail of a background process's output (`ReadBackgroundTaskOutput`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskOutput {
    /// Plain text (terminal escapes stripped), ending with the latest line.
    pub text: String,
    /// Earlier output was cut off.
    #[serde(default)]
    pub truncated: bool,
}

/// Bytes of a command's whole output its host serves (`ReadToolOutput`): the
/// END of it, redacted. A run journal holds at most
/// [`crate::COMMAND_OUTPUT_CAP`] per command today; this bounds a journal
/// that holds more (an older build's, a harness without the cap).
pub const TOOL_OUTPUT_MAX_BYTES: usize = 1024 * 1024;
/// Bytes of text one `ReadToolOutput` reply carries (an attachment chunk's
/// size, so a relayed reply stays as small as theirs).
pub const TOOL_OUTPUT_CHUNK_BYTES: usize = 48 * 1024;

/// One chunk of a command's whole output, read from its host's run journal
/// (`ReadToolOutput {chatId, toolId, offset}`), redacted as the chat's tail
/// is. Ask again from `next_offset` until `done`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutputChunk {
    /// The text from the asked-for byte offset, ending on a character.
    pub text: String,
    pub next_offset: u64,
    pub done: bool,
    /// Bytes in the whole (redacted, trimmed) text served.
    pub bytes: u64,
    /// Lines in it.
    pub lines: u64,
    /// Earlier output was trimmed to [`TOOL_OUTPUT_MAX_BYTES`].
    #[serde(default)]
    pub trimmed: bool,
    /// The command's exit status, as its harness reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

impl Session {
    /// Attention across native and terminal work. Native execution control must
    /// keep using `status`: a terminal report cannot complete/steer a native run.
    pub fn activity_status(&self) -> SessionStatus {
        let terminal = self.terminal_activity.as_ref().map(|a| a.report.state);
        if self.status == SessionStatus::AwaitingInput
            || terminal == Some(crate::ProgramState::Blocked)
        {
            SessionStatus::AwaitingInput
        } else if self.status == SessionStatus::Working
            || terminal == Some(crate::ProgramState::Working)
        {
            SessionStatus::Working
        } else if self.status == SessionStatus::Errored
            || terminal == Some(crate::ProgramState::Error)
        {
            SessionStatus::Errored
        } else {
            SessionStatus::Idle
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    pub path: String,
    pub name: String,
    pub default_branch: Option<String>,
}

/// One row of `ListRefs`: a branch plus its checkout state — whether it is
/// the repo's current (main-checkout) branch and whether it is materialized
/// as a linked worktree. Drives the composer's ref picker (`current` /
/// `worktree` tags) and the checkout-kind selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    pub name: String,
    /// Checked out in the repo's MAIN folder right now.
    #[serde(default)]
    pub current: bool,
    /// Path of the linked worktree this branch is checked out in, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

/// Public Git reference attached to a commit in the history graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitHistoryRefKind {
    Branch,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryRef {
    pub kind: GitHistoryRefKind,
    pub label: String,
}

/// One topologically ordered row in the repository history graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryCommit {
    pub sha: String,
    pub parent_shas: Vec<String>,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    #[serde(default)]
    pub refs: Vec<GitHistoryRef>,
}

/// Divergence between the checked-out branch and the repository's integration
/// branch. Counts are computed only from locally available refs; callers must
/// fetch explicitly when they want newer remote state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryComparison {
    /// The local remote-tracking ref used as the comparison base, e.g.
    /// `upstream/main`.
    pub base: String,
    /// Commits reachable from HEAD but not from [`Self::base`].
    pub ahead: usize,
    /// Commits reachable from [`Self::base`] but not from HEAD.
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryPage {
    pub commits: Vec<GitHistoryCommit>,
    /// Deduplicated tips of every public local/remote branch. Populated with
    /// the first page so clients can switch to the compact overview without
    /// another round trip or loading the complete history.
    #[serde(default)]
    pub branch_tips: Vec<GitHistoryCommit>,
    pub head_sha: Option<String>,
    pub next_cursor: Option<usize>,
    pub total_count: Option<usize>,
    /// Number of commits reachable from the active checkout's HEAD.
    #[serde(default)]
    pub head_commit_count: Option<usize>,
    /// Current branch divergence from the preferred integration branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<GitHistoryComparison>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub repo_path: String,
    pub path: String,
    pub branch: String,
    /// Generated worktree folder name (`zeron/<name>` is its branch).
    #[serde(default)]
    pub name: String,
    /// Canonical checkout identity (device-scoped hash of the git dir).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub path: String,
    pub entries: Vec<FolderEntry>,
    /// True when the listing hit the entry cap.
    #[serde(default)]
    pub truncated: bool,
}

/// Device-local preferences, used only when creating a new worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorktreeSettings {
    pub use_custom_directory: bool,
    /// Remembered even while the custom location is disabled.
    pub custom_directory: Option<String>,
}

/// This device's thread-limit settings (issue #406): the tier under a bot's own
/// overrides. `settings` is what the person chose here (every field absent means
/// the built-in default), and `resolved` is what a bot with no override is
/// actually held to — the numbers a refusal interpolates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotThreadLimitsStatus {
    pub settings: crate::BotThreadLimits,
    pub resolved: crate::ResolvedThreadLimits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingsStatus {
    pub settings: WorktreeSettings,
    pub default_directory: String,
    pub effective_directory: String,
    /// An explicit host environment override takes precedence over preferences.
    pub environment_override: Option<String>,
}

/// `SearchHomeFolders`: folders anywhere under the host's home whose names
/// match `query`, for the new-project picker. An empty query only starts the
/// host's home search index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHomeFoldersRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeFolderMatch {
    /// Absolute path on the host.
    pub path: String,
    /// Home-relative, `/`-separated (what the picker shows).
    pub relative: String,
    pub is_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeFolderSearchResult {
    pub matches: Vec<HomeFolderMatch>,
    /// The host's home index was still scanning; results may be incomplete.
    pub indexing: bool,
}

/// A browse root beyond home: a mounted drive/volume (or the system root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveEntry {
    /// Display name (volume label / mount folder name; "System" for `/`).
    pub name: String,
    /// Absolute mount point.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveListing {
    pub drives: Vec<DriveEntry>,
}

/// A workspace-relative file or directory returned by `SearchFiles`.
/// Contents deliberately never cross this boundary: mentioning a path leaves
/// the harness to read it through its normal workspace tools when needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchMatch {
    pub path: String,
    pub is_dir: bool,
}

/// Identifies the local checkout used by workspace file operations.
/// Exactly one of `chat_id` and `space_id` must be present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListWorkspaceDirectoryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub include_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDirectoryPage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_capabilities: Option<WorkspaceMutationCapabilities>,
    pub directory: String,
    pub entries: Vec<WorkspaceEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_revision: Option<String>,
    pub path: String,
    pub name: String,
    pub kind: WorkspaceEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
    pub ignored: bool,
    pub read_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceEntryKind {
    File,
    Directory,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchWorkspaceFilesRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub query: String,
    #[serde(default)]
    pub include_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileSearchMatch {
    pub path: String,
    pub name: String,
    pub kind: WorkspaceEntryKind,
    pub score: i64,
}

/// Plain-text search over a workspace's file contents (smart case). Binary
/// and oversized files are skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchWorkspaceContentRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_file_limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceContentMatch {
    /// Workspace-relative, `/`-separated.
    pub path: String,
    /// 1-based.
    pub line: u64,
    /// 0-based byte column of the first match in the original line.
    pub column: u64,
    /// The matched line, leading whitespace trimmed, at most 512 bytes.
    pub preview: String,
    /// `[start, end)` byte ranges of the matches within `preview`.
    pub ranges: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceContentSearchResult {
    pub matches: Vec<WorkspaceContentMatch>,
    /// More matches exist, or the host's time budget ran out.
    pub truncated: bool,
    /// The host's index was still scanning; results may be incomplete.
    pub indexing: bool,
}

/// Start (or keep alive) the host's search index for a workspace, so the
/// chat's first search finds it built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmWorkspaceSearchRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceSearchIndexState {
    /// The initial scan is still running; searches may be incomplete.
    Building,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmWorkspaceSearchResult {
    pub state: WorkspaceSearchIndexState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkspaceFileRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
}

/// Workspace images travel in bounded relay frames, independently of text reads.
pub const MAX_WORKSPACE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const WORKSPACE_IMAGE_CHUNK_BYTES: usize = 384 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkspaceImageRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
    pub expected_checkout_id: String,
    pub offset: usize,
    pub expected_content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceImageChunk {
    pub checkout_id: String,
    pub content_hash: String,
    pub mime_type: String,
    pub data: String,
    pub next_offset: usize,
    pub size: usize,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileText {
    /// Identity of the checkout this snapshot was read from.
    pub checkout_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
    pub encoding: WorkspaceTextEncoding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_ending: Option<WorkspaceLineEnding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_reason: Option<WorkspaceReadOnlyReason>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceTextEncoding {
    Utf8,
    Utf8Bom,
    Binary,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceLineEnding {
    Lf,
    Crlf,
    Mixed,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceReadOnlyReason {
    Binary,
    UnsupportedEncoding,
    MixedLineEndings,
    Symlink,
    TooLarge,
    PermissionDenied,
    NotRegularFile,
    /// A file read by absolute path beyond the chat's workspace root: reads
    /// are allowed, writes never are. Older peers never see this variant —
    /// only a new UI asks for an absolute path — so the wire stays additive.
    OutsideWorkspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteWorkspaceFileRequest {
    /// Must match the read snapshot, even if the chat has since changed cwd.
    pub expected_checkout_id: String,
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
    pub text: String,
    pub expected_content_hash: String,
    pub encoding: WorkspaceWritableEncoding,
    pub line_ending: WorkspaceWritableLineEnding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceWritableEncoding {
    Utf8,
    Utf8Bom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceWritableLineEnding {
    Lf,
    Crlf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum WriteWorkspaceFileOutcome {
    #[serde(rename_all = "camelCase")]
    Written { file: WorkspaceFileWriteResult },
    #[serde(rename_all = "camelCase")]
    Conflict {
        reason: WorkspaceFileConflictReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_content_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_modified_at: Option<DateTime<Utc>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileWriteResult {
    pub path: String,
    pub content_hash: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceFileConflictReason {
    Changed,
    Deleted,
    Replaced,
    NotRegularFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchWorkspaceFilesRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileChanges {
    pub sequence: u64,
    pub resync_required: bool,
    pub changes: Vec<WorkspaceFileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub kind: WorkspaceFileChangeKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceFileChangeKind {
    Created,
    Modified,
    Removed,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFileSummary {
    pub path: String,
    /// Previous path for renames/copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default)]
    pub binary: bool,
}

/// Git porcelain states, independent of patch size and line counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitFileState {
    Unchanged,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Unmerged,
    Untracked,
    TypeChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileStatus {
    pub path: String,
    pub old_path: Option<String>,
    pub index: GitFileState,
    pub worktree: GitFileState,
}

/// Latest status only: never contains file content or a patch. `complete = false`
/// means unavailable/partial, not clean. Revision covers only these statuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutGitStatus {
    pub checkout_id: String,
    pub device_id: String,
    pub revision: String,
    pub complete: bool,
    pub files: Vec<GitFileStatus>,
}

/// Keep unavailable updates inside an object: the RPC envelope uses JSON null
/// for a missing item, so a bare optional snapshot cannot signal invalidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGitStatusFrame {
    pub status: Option<CheckoutGitStatus>,
}

/// Working-tree diff for a checkout — latest-only sidecar, 3MiB patch cap.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiff {
    pub checkout_id: String,
    pub device_id: String,
    pub cwd: String,
    pub patch: String,
    pub files: Vec<DiffFileSummary>,
    pub additions: u32,
    pub deletions: u32,
    /// True when the patch was truncated at the byte cap ("Partial snapshot").
    pub truncated: bool,
    pub checksum: String,
    pub updated_at: DateTime<Utc>,
}

/// Provider-neutral lifecycle state for a code change request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestState {
    Open,
    Closed,
    Merged,
}

/// Whether a change request can be merged without resolving conflicts first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestMergeability {
    Mergeable,
    Conflicting,
    Unknown,
}

/// Aggregate review decision reported for a change request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[default]
    Unknown,
}

/// Compact provider-neutral change request metadata for checkout surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestSummary {
    pub provider: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ChangeRequestState,
    pub base_ref: String,
    pub head_ref: String,
    /// The commit the request's head pointed at when the provider answered
    /// (provider-neutral head OID, issue #845). Absent on older rows and
    /// responses that did not report it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_ref_oid: String,
    /// Where an open request's review and checks stand, when the provider
    /// told it. Absent from older engines and closed requests; clients that
    /// don't read it are unaffected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signals: Option<ChangeRequestSignals>,
}

/// Where an open change request's review and checks stand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestSignals {
    pub review_decision: ChangeRequestReviewDecision,
    /// Whether a review is requested of the signed-in account; `None` when
    /// the account can't be told.
    pub review_requested_of_viewer: Option<bool>,
    /// The checks' rollup.
    pub ci: crate::change_request_assessment::CiState,
}

/// Relationship filter for one repository; never widens repository scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestFilter {
    #[default]
    Authored,
    All,
    Reviewing,
}

/// Provider-neutral change request metadata for global listing surfaces.
///
/// Unlike [`ChangeRequestSummary`], this contract is not tied to a checkout
/// and therefore identifies the repository instead of requiring branch refs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestListItem {
    pub provider: String,
    #[serde(default)]
    pub author: ChangeRequestActor,
    pub repository: String,
    /// Current source commit, captured with the CI rollup in one provider request.
    #[serde(default)]
    pub head_ref_oid: String,
    #[serde(default)]
    pub ci: crate::change_request_assessment::ChangeRequestCi,
    /// None means an older host or unavailable viewer relationship metadata.
    #[serde(default)]
    pub viewer_did_author: Option<bool>,
    #[serde(default)]
    pub viewer_review_requested: Option<bool>,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ChangeRequestState,
    pub is_draft: bool,
    /// `Unknown` when the provider reports no decision.
    #[serde(default)]
    pub review_decision: ChangeRequestReviewDecision,
    pub additions: u64,
    pub deletions: u64,
    pub mergeability: ChangeRequestMergeability,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One page of a repository-scoped listing, newest updates first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestPage {
    pub items: Vec<ChangeRequestListItem>,
    /// Opaque provider cursor for the following page; `None` on the last one.
    pub next_cursor: Option<String>,
    /// Every match for the query, when the provider reports it.
    pub total_count: Option<u64>,
    /// When the engine fetched this page from the provider. A page served
    /// from the engine's on-disk copy carries its original time, so clients
    /// can show it at once and refresh it when it has aged. Absent from
    /// engines that predate the copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<DateTime<Utc>>,
}

/// Read-only GitHub detail response. Optional collections tolerate absent provider data.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestDetail {
    pub title: String,
    pub body: String,
    pub url: String,
    pub number: u64,
    pub author: ChangeRequestActor,
    pub base_ref_name: String,
    pub base_ref_oid: String,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub ci: crate::change_request_assessment::ChangeRequestCi,
    pub viewer_did_author: Option<bool>,
    pub viewer_review_requested: Option<bool>,
    pub state: String,
    pub is_draft: bool,
    pub review_decision: String,
    pub mergeable: String,
    pub additions: u64,
    pub deletions: u64,
    pub comments: Vec<ChangeRequestComment>,
    pub reviews: Vec<ChangeRequestComment>,
    /// None means unavailable (including an older engine), not no feedback.
    pub review_threads: Option<Vec<ChangeRequestReviewThread>>,
    pub files: Vec<ChangeRequestFile>,
    pub status_check_rollup: Vec<ChangeRequestCheck>,
    /// The signed-in GitHub account, so clients can tell which comments and
    /// reviews are the viewer's. Absent from older engines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_login: Option<String>,
}

impl ChangeRequestDetail {
    pub fn activity_comments(&self) -> impl Iterator<Item = &ChangeRequestComment> {
        self.comments.iter().chain(&self.reviews).chain(
            self.review_threads
                .iter()
                .flatten()
                .flat_map(|thread| &thread.comments),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestReviewThread {
    pub id: String,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub path: String,
    pub line: Option<u64>,
    pub start_line: Option<u64>,
    pub original_line: Option<u64>,
    pub original_start_line: Option<u64>,
    pub diff_side: String,
    pub start_diff_side: Option<String>,
    pub comments: Vec<ChangeRequestComment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestActor {
    pub login: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestComment {
    pub id: String,
    pub url: String,
    pub reply_to: Option<ChangeRequestCommentReference>,
    /// Provided by GitHub for the authenticated viewer, independent of PR authorship.
    pub viewer_did_author: bool,
    pub author: ChangeRequestActor,
    pub body: String,
    pub state: String,
    pub created_at: String,
    pub submitted_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestCommentReference {
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestFile {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestCheck {
    pub name: String,
    pub context: String,
    pub status: String,
    pub conclusion: String,
    pub state: String,
    pub details_url: String,
    pub target_url: String,
}

/// Latest successful change request resolution for one checkout and branch.
///
/// `change_request: None` is an authoritative successful lookup with no match;
/// resolution failures must retain the previous successful snapshot instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutChangeRequestStatus {
    pub checkout_id: String,
    pub device_id: String,
    pub cwd: String,
    pub branch: String,
    pub change_request: Option<ChangeRequestSummary>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCheckoutFileDiffTextRequest {
    pub checkout_id: String,
    pub cwd: String,
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// Pinned commit for History's per-commit diff scope. When present, the
    /// source pair is read from the commit parent and this commit, never from
    /// the live working tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    pub diff_checksum: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutFileDiffText {
    pub diff_checksum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_content_hash: Option<String>,
    pub binary: bool,
    pub truncated: bool,
    #[serde(default)]
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfile {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AuthState {
    SignedOut,
    NeedsOrganization {
        user: UserProfile,
    },
    #[serde(rename_all = "camelCase")]
    SignedIn {
        user: UserProfile,
        org_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccount {
    pub id: String,
    pub harness: HarnessId,
    pub email: Option<String>,
    pub plan_label: Option<String>,
    pub active: bool,
    #[serde(default)]
    pub usage_windows: Vec<AgentUsageWindow>,
    /// Epoch millis the `usage_windows` were fetched. The engine serves the
    /// last good probe (persisted across restarts) while a refresh runs, so
    /// windows may be minutes old; `None` = never fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_fetched_at: Option<i64>,
    /// Why the last usage probe failed ("Rate limited — retrying in 2m",
    /// "Sign in again", …), shown instead of a bare "Usage unavailable" — or
    /// beside stale windows. `None` when the last probe succeeded or none ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_reset_credits: Option<CodexResetCredits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// How the CLI is signed in (`oauth` account vs raw `api-key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_kind: Option<AgentAuthKind>,
    /// False for a live login whose credentials we could not read (e.g. macOS
    /// Keychain denied) or whose account couldn't be identified — shown, but
    /// not re-activatable. Always false for Hermes: Hermes owns its
    /// credential pool (it picks and rotates entries itself), so zeron lists
    /// it read-only — no switch, no remove; accounts are added through
    /// `hermes auth add`.
    #[serde(default)]
    pub switchable: bool,
    /// Epoch millis of the slot's last snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<i64>,
    /// The upstream login this row belongs to inside an agent that keeps one
    /// login PER model provider (OpenCode's `openai`, Pi's `anthropic`,
    /// Hermes' `nous`). Rows sharing it form one single-choice group — at
    /// most one of them is in use. `None` for single-login agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetCredits {
    pub available_count: u64,
    pub credits: Vec<CodexResetCredit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetCredit {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetOutcome {
    pub outcome: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentAuthKind {
    Oauth,
    ApiKey,
}

/// A model provider an agent takes an API key for, beyond the built-in list
/// (`api_key_options`): discovered from the agent's own definitions — for Pi,
/// its built-in provider catalog, `models.json` and `auth.json` entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentApiKeyProvider {
    pub harness: HarnessId,
    pub provider: String,
    pub label: String,
}

/// Everything the Accounts settings page renders, rebuilt after every mutation.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountsSnapshot {
    pub accounts: Vec<AgentAccount>,
    pub warnings: Vec<AgentAccountWarning>,
    /// Provider ids an agent's own definitions add to its API-key choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_key_providers: Vec<AgentApiKeyProvider>,
}

/// A per-harness detection warning (e.g. Keychain denied reading the live login).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountWarning {
    pub harness: HarnessId,
    pub message: String,
}

/// `StartAgentLogin` reply: open `url`, then either paste the code back
/// (`CompleteAgentLogin`) or poll until the browser flow lands (`PollAgentLogin`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLoginStart {
    pub login_id: String,
    /// Empty when the sign-in page is only known later (a poll carries it).
    pub url: String,
    pub mode: AgentLoginMode,
    /// The loopback port the login's OAuth redirect lands on, on the device
    /// running the login. A requester on ANOTHER device forwards that same
    /// port on its own loopback to it, so its browser finishes the redirect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentLoginMode {
    /// Claude's fallback when no loopback port could be bound: the user
    /// pastes the OAuth code back into the app.
    PasteCode,
    /// A loopback callback completes the sign-in in the browser (every
    /// provider's default); poll until done.
    Browser,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLoginPoll {
    pub status: AgentLoginStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// a sign-in page that only became known after the start reply (the
    /// agent had to install first); the app opens it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// [`AgentLoginStart::callback_port`] for a page that arrived with this
    /// poll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// A device code the sign-in showed, to check against the page it
    /// opened (said as it is, apart from `message`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentLoginStatus {
    Pending,
    Done,
    Error,
}

/// Labels of Cursor's usage windows. The composer's plan ring picks between
/// them by the selected model, so the engine (which writes them) and the UI
/// (which reads them) share these.
pub const CURSOR_USAGE_CURSOR: &str = "Cursor";
pub const CURSOR_USAGE_GROK: &str = "Grok";
pub const CURSOR_USAGE_OTHER: &str = "Other";

/// The groups Antigravity's usage windows are labelled by ("Gemini Session",
/// "Claude & GPT Week"): Google limits each group of models on its own, and
/// the composer shows the group of the selected model.
pub const ANTIGRAVITY_USAGE_GEMINI: &str = "Gemini";
pub const ANTIGRAVITY_USAGE_OTHER: &str = "Claude & GPT";

/// CLI plan rate-limit window (accounts settings meters) — NOT app token accounting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageWindow {
    pub label: String,
    /// 0.0..=1.0
    pub used_fraction: f32,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectActionIcon {
    Play,
    Test,
    Lint,
    Configure,
    Build,
    Debug,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAction {
    pub id: String,
    pub name: String,
    pub command: String,
    pub icon: ProjectActionIcon,
    pub run_on_worktree_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionDraft {
    pub name: String,
    pub command: String,
    pub icon: ProjectActionIcon,
    #[serde(default)]
    pub run_on_worktree_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionsSnapshot {
    pub space_id: String,
    pub actions: Vec<ProjectAction>,
    pub importable_actions: Vec<ProjectActionDraft>,
    pub project_file_issue: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionRun {
    pub action_id: String,
    pub action_name: String,
    pub terminal: TerminalSession,
}

/// Result of creating a worktree. The worktree remains flattened so this is
/// wire-compatible with both legacy callers and legacy engine replies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktreeOutcome {
    #[serde(flatten)]
    pub worktree: Worktree,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_action: Option<ProjectActionRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_error: Option<String>,
}

/// An open PTY session on the owning device (`OpenTerminal` reply).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSession {
    pub id: String,
    pub cwd: String,
    /// Shell basename (`zsh`, `bash`, …) for the tab label.
    pub shell: String,
    /// The host answers the terminal's queries itself (device attributes,
    /// cursor position, …), so a viewer must not answer them too. Absent
    /// from hosts that predate it, whose viewers answer as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_replies: bool,
}

/// `TerminalStatus`: whether closing the terminal would end a program
/// running in it (something other than its shell in the foreground), and
/// whether its shell has exited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStatus {
    pub busy: bool,
    pub exited: bool,
}

/// One `SubscribeTerminal` stream item. `seq` is a per-terminal monotonic counter
/// used for replay resumption (`afterSeq`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalEvent {
    /// Output chunk; `data` is base64 (PTY output is raw bytes, not valid UTF-8).
    Data { seq: u64, data: String },
    #[serde(rename_all = "camelCase")]
    Exit {
        seq: u64,
        exit_code: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
}

/// One in-flight queued-attachment transfer (the `WatchTransfers` stream):
/// raw-byte progress of the engine-side relay leg pushing staged bytes to a
/// remote host. An entry appears when a file's chunks start moving, updates
/// per landed chunk, and disappears when the host commits it (or the attempt
/// fails — the retry re-adds it). Keyed by the send-minted uploadId, so the
/// sender's thumbnails can resolve their `pending://{uploadId}/…` refs to a
/// real percent instead of an indeterminate spinner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub upload_id: String,
    pub file_name: String,
    /// Raw bytes the host has acknowledged so far.
    pub done: u64,
    /// Total raw bytes of the staged file.
    pub total: u64,
}

/// A send waiting for its attachment bytes to reach the edge's store before it
/// enters the chat (`WatchHeldSends`). It survives restarts, so a restarted
/// interface can still show the message and what it's waiting on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldSendStatus {
    pub id: String,
    pub chat_id: String,
    /// The transcript message it becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// As the transcript would show it, attachment trailer included.
    pub prompt: String,
    /// It becomes a queue row, not a message going out now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_row: bool,
    /// Epoch millis.
    pub created_at: i64,
    /// Why it stopped trying; it waits for the user's retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// A message on its way to a chat's agent and not yet taken (`WatchWaitingMessages`):
/// in the chat's doc for its host to run, or held here while its files upload. A
/// composer can say how old one is before it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingMessage {
    /// The command's id, or the outbox row's.
    pub id: String,
    pub chat_id: String,
    /// The transcript message it becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// As the transcript would show it, attachment trailer included.
    pub prompt: String,
    /// The device that sent it.
    pub issued_by: String,
    /// Epoch millis: when it went out to the chat (held: when it was sent).
    pub sent_at: i64,
    /// Epoch millis past which it won't run. Held sends have none yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Still in this device's outbox, its files uploading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// Why a held send stopped trying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// Live edge-connectivity posture (the `WatchConnectivity` stream): the truth
/// the connection pill, composer honesty, and queued-send badges render.
/// Derived engine-side from the registry room's reconnect state, the OS
/// network-path monitor, and each open chat room's stats.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connectivity {
    pub state: ConnectivityState,
    /// Epoch ms of the next scheduled registry dial while reconnecting
    /// (0 = none pending / dialing right now). The countdown renders
    /// client-side from this.
    #[serde(default)]
    pub retry_at_ms: i64,
    /// The failure that started the current outage — sticky through the next
    /// attempt (no flicker back to a bare "connecting…"), cleared on rejoin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
    /// Per-OPEN-chat room state; a chat absent here is unknown (consumers
    /// fall back to the global state).
    #[serde(default)]
    pub chats: Vec<ChatConnectivity>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectivityState {
    /// No edge transports on this profile (local scope) — hide the pill.
    #[default]
    Disabled,
    /// The OS reports no network path.
    Offline,
    /// Edge expected but the registry room is down (dialing/backing off).
    Reconnecting,
    Connected,
}

/// Additive per-chat admission status; legacy peers omit it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatSyncState {
    Local,
    Waiting,
    Connecting,
    Synced,
    Offline,
    StorageError,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatConnectivity {
    pub chat_id: String,
    #[serde(default)]
    pub sync_state: ChatSyncState,
    /// Grace-filtered per-chat health; true does not prove live delivery.
    pub connected: bool,
    /// This chat can currently deliver over its room or HTTP fallback.
    /// Older engines omit it, so consumers conservatively assume false.
    #[serde(default)]
    pub delivery_live: bool,
    /// Local update batches not yet acked by the chat's edge room.
    #[serde(default)]
    pub pending_pushes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn an_old_bot_row_without_a_title_model_decodes_as_inherited() {
        let bot: Bot = serde_json::from_value(serde_json::json!({
            "id": "ada",
            "name": "Ada",
            "deviceId": "mac",
            "backend": { "harness": "mock" },
            "createdAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert!(bot.title_model.is_none());
        assert!(serde_json::to_value(&bot).unwrap().get("titleModel").is_none());
    }

    #[test]
    fn outside_workspace_reads_round_trip_without_breaking_older_reasons() {
        let reason = WorkspaceReadOnlyReason::OutsideWorkspace;
        assert_eq!(serde_json::to_value(reason).unwrap(), "outsideWorkspace");
        assert_eq!(
            serde_json::from_value::<WorkspaceReadOnlyReason>(serde_json::json!("symlink"))
                .unwrap(),
            WorkspaceReadOnlyReason::Symlink,
            "older peers keep parsing every reason they knew"
        );
    }

    /// Issue #180: a bot's chat says whether it is a conversation of the bot
    /// or an execution thread; rows written before that field read as they did
    /// (the main conversation a chat, every other bot-owned chat a thread), and
    /// a kind from a newer peer costs nothing.
    #[test]
    fn a_bots_chat_kind_reads_leniently_and_legacy_rows_read_as_they_did() {
        let chat = |value: serde_json::Value| -> Chat { serde_json::from_value(value).unwrap() };
        let row = |extra: serde_json::Value| {
            let mut base = serde_json::json!({
                "id": "chat-2", "deviceId": "mac", "title": "Second", "archived": false,
                "createdAt": "2026-11-02T00:00:00Z", "botId": "ada"
            });
            if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
            base
        };

        let legacy = chat(row(serde_json::json!({})));
        assert_eq!(legacy.bot_chat_kind, None);
        assert!(!legacy.is_bot_user_chat(None));
        assert!(!legacy.is_bot_user_chat(Some("chat-main")));
        assert!(
            legacy.is_bot_user_chat(Some("chat-2")),
            "the main conversation is a chat"
        );

        let second = chat(row(serde_json::json!({"botChatKind": "chat"})));
        assert_eq!(second.bot_chat_kind, Some(BotChatKind::Chat));
        assert!(second.is_bot_user_chat(Some("chat-main")));
        assert_eq!(
            serde_json::to_value(&second).unwrap()["botChatKind"],
            "chat"
        );

        let thread = chat(row(serde_json::json!({"botChatKind": "thread"})));
        assert_eq!(thread.bot_chat_kind, Some(BotChatKind::Thread));
        assert!(
            !thread.is_bot_user_chat(Some("chat-2")),
            "a thread is not the main conversation"
        );

        // The retired background kind is unknown to this build; workspace
        // open migrates those rows to `chat`.
        let background = chat(row(serde_json::json!({"botChatKind": "background"})));
        assert_eq!(background.bot_chat_kind, None);
        let inbox = chat(row(
            serde_json::json!({"id": "bot-inbox-ada", "botId": "ada"}),
        ));
        assert!(inbox.is_top_level(), "a legacy inbox row is an ordinary chat row");

        let newer = chat(row(serde_json::json!({"botChatKind": "workroom"})));
        assert_eq!(
            newer.bot_chat_kind, None,
            "a kind this build doesn't know costs nothing"
        );
        assert_eq!(newer.id, "chat-2");

        assert_eq!(
            serde_json::to_value(&legacy).unwrap().get("botChatKind"),
            None
        );
    }

    /// Issue #747 / ADR 0089: a row with no `botId` — including one written
    /// before bots existed, with neither `spaceId` nor `botChatKind` — is a
    /// plain workspace session, never a broken or unfinished bot chat.
    #[test]
    fn a_chat_without_a_bot_reads_as_a_plain_workspace_session() {
        let plain: Chat = serde_json::from_value(serde_json::json!({
            "id": "chat-plain",
            "deviceId": "mac",
            "title": "Notes",
            "archived": false,
            "createdAt": "2026-10-19T12:00:00Z"
        }))
        .unwrap();
        assert!(plain.is_plain_session());
        assert!(!plain.is_bot_chat());
        assert!(!plain.is_bot_user_chat(None));
        assert!(!plain.is_bot_user_chat(Some("chat-plain")));
        assert_eq!(plain.bot_id, None);
        assert_eq!(plain.space_id, None, "projectless plain session");

        let in_space: Chat = serde_json::from_value(serde_json::json!({
            "id": "chat-space",
            "deviceId": "mac",
            "title": "Fix the build",
            "archived": false,
            "spaceId": "pond-space",
            "createdAt": "2026-10-19T12:00:00Z"
        }))
        .unwrap();
        assert!(in_space.is_plain_session());
        assert_eq!(in_space.space_id.as_deref(), Some("pond-space"));
        // Nothing bot-shaped is needed on disk or in the row.
        assert_eq!(in_space.bot_chat_kind, None);
    }

    #[test]
    fn legacy_chat_connectivity_has_no_live_delivery_proof() {
        let chat: ChatConnectivity = serde_json::from_value(serde_json::json!({
            "chatId": "remote",
            "connected": true,
            "syncState": "synced"
        }))
        .unwrap();
        assert!(!chat.delivery_live);
        let mut live = chat;
        live.delivery_live = true;
        assert_eq!(serde_json::to_value(live).unwrap()["deliveryLive"], true);
    }

    #[test]
    fn checkout_change_request_status_round_trips_all_states_as_camel_case() {
        for (state, encoded_state) in [
            (ChangeRequestState::Open, "open"),
            (ChangeRequestState::Closed, "closed"),
            (ChangeRequestState::Merged, "merged"),
        ] {
            let status = CheckoutChangeRequestStatus {
                checkout_id: "checkout-1".into(),
                device_id: "device-1".into(),
                cwd: "/repo".into(),
                branch: "feature/change".into(),
                change_request: Some(ChangeRequestSummary {
                    provider: "github".into(),
                    number: 90,
                    title: "Model checkout change request status".into(),
                    url: "https://github.com/acme/zeron/pull/90".into(),
                    state,
                    base_ref: "main".into(),
                    head_ref: "feature/change".into(),
                    head_ref_oid: String::new(),
                    signals: None,
                }),
                updated_at: Utc.with_ymd_and_hms(2026, 8, 15, 12, 30, 0).unwrap(),
            };

            let value = serde_json::to_value(&status).unwrap();
            assert_eq!(value["checkoutId"], "checkout-1");
            assert_eq!(value["deviceId"], "device-1");
            assert_eq!(value["changeRequest"]["state"], encoded_state);
            assert_eq!(value["changeRequest"]["baseRef"], "main");
            assert_eq!(value["changeRequest"]["headRef"], "feature/change");
            assert_eq!(
                serde_json::from_value::<CheckoutChangeRequestStatus>(value).unwrap(),
                status
            );
        }
    }

    #[test]
    fn change_request_list_item_round_trips_all_states_as_camel_case() {
        for (state, encoded_state) in [
            (ChangeRequestState::Open, "open"),
            (ChangeRequestState::Closed, "closed"),
            (ChangeRequestState::Merged, "merged"),
        ] {
            let item = ChangeRequestListItem {
                provider: "github".into(),
                author: Default::default(),
                head_ref_oid: String::new(),
                ci: Default::default(),
                viewer_did_author: None,
                viewer_review_requested: None,
                repository: "private-owner/private-repo".into(),
                number: 123,
                title: "Add pull request dashboard".into(),
                url: "https://github.com/private-owner/private-repo/pull/123".into(),
                state,
                is_draft: true,
                review_decision: ChangeRequestReviewDecision::ChangesRequested,
                additions: 42,
                deletions: 7,
                mergeability: ChangeRequestMergeability::Conflicting,
                created_at: Utc.with_ymd_and_hms(2026, 8, 10, 9, 30, 0).unwrap(),
                updated_at: Utc.with_ymd_and_hms(2026, 8, 19, 12, 0, 0).unwrap(),
            };

            let value = serde_json::to_value(&item).unwrap();
            assert_eq!(value["repository"], "private-owner/private-repo");
            assert_eq!(value["state"], encoded_state);
            assert_eq!(value["isDraft"], true);
            assert_eq!(value["reviewDecision"], "changesRequested");
            assert_eq!(value["additions"], 42);
            assert_eq!(value["deletions"], 7);
            assert_eq!(value["mergeability"], "conflicting");
            assert_eq!(value["createdAt"], "2026-08-10T09:30:00Z");
            assert_eq!(value["updatedAt"], "2026-08-19T12:00:00Z");
            assert!(value.get("baseRef").is_none());
            assert!(value.get("headRef").is_none());
            assert_eq!(
                serde_json::from_value::<ChangeRequestListItem>(value).unwrap(),
                item
            );
        }
    }

    #[test]
    fn change_request_mergeability_round_trips_all_states() {
        for (state, encoded) in [
            (ChangeRequestMergeability::Mergeable, "mergeable"),
            (ChangeRequestMergeability::Conflicting, "conflicting"),
            (ChangeRequestMergeability::Unknown, "unknown"),
        ] {
            let value = serde_json::to_value(state).unwrap();
            assert_eq!(value, encoded);
            assert_eq!(
                serde_json::from_value::<ChangeRequestMergeability>(value).unwrap(),
                state
            );
        }
    }

    #[test]
    fn change_request_review_decision_round_trips_and_defaults_when_absent() {
        for (decision, encoded) in [
            (ChangeRequestReviewDecision::Approved, "approved"),
            (
                ChangeRequestReviewDecision::ChangesRequested,
                "changesRequested",
            ),
            (
                ChangeRequestReviewDecision::ReviewRequired,
                "reviewRequired",
            ),
            (ChangeRequestReviewDecision::Unknown, "unknown"),
        ] {
            let value = serde_json::to_value(decision).unwrap();
            assert_eq!(value, encoded);
            assert_eq!(
                serde_json::from_value::<ChangeRequestReviewDecision>(value).unwrap(),
                decision
            );
        }

        let mut value = serde_json::to_value(ChangeRequestListItem {
            provider: "github".into(),
            author: Default::default(),
            head_ref_oid: String::new(),
            ci: Default::default(),
            viewer_did_author: None,
            viewer_review_requested: None,
            repository: "acme/zeron".into(),
            number: 1,
            title: "No decision".into(),
            url: "https://github.com/acme/zeron/pull/1".into(),
            state: ChangeRequestState::Open,
            is_draft: false,
            review_decision: ChangeRequestReviewDecision::Approved,
            additions: 1,
            deletions: 0,
            mergeability: ChangeRequestMergeability::Mergeable,
            created_at: Utc.with_ymd_and_hms(2026, 8, 10, 9, 30, 0).unwrap(),
            updated_at: Utc.with_ymd_and_hms(2026, 8, 19, 12, 0, 0).unwrap(),
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("reviewDecision");
        assert_eq!(
            serde_json::from_value::<ChangeRequestListItem>(value)
                .unwrap()
                .review_decision,
            ChangeRequestReviewDecision::Unknown
        );
    }

    #[test]
    fn checkout_file_diff_text_contract_is_camel_case() {
        let request = GetCheckoutFileDiffTextRequest {
            checkout_id: "checkout".into(),
            cwd: "/repo".into(),
            path: "src/lib.rs".into(),
            mode: "branch".into(),
            base_ref: Some("main".into()),
            chat_id: None,
            commit_sha: Some("deadbeef".into()),
            diff_checksum: "abc".into(),
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["checkoutId"], "checkout");
        assert_eq!(value["diffChecksum"], "abc");
        assert_eq!(value["commitSha"], "deadbeef");
        assert_eq!(
            serde_json::from_value::<GetCheckoutFileDiffTextRequest>(value).unwrap(),
            request
        );
    }

    #[test]
    fn create_worktree_outcome_accepts_legacy_reply_and_stays_flattened() {
        let legacy = serde_json::json!({
            "repoPath": "/repo",
            "path": "/worktree",
            "branch": "zeron/branch",
            "name": "branch",
            "checkoutId": "checkout",
        });
        let outcome: CreateWorktreeOutcome = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(outcome.worktree.path, "/worktree");
        assert!(outcome.setup_action.is_none());
        assert!(outcome.setup_error.is_none());

        let encoded = serde_json::to_value(outcome).unwrap();
        assert_eq!(encoded["path"], legacy["path"]);
        assert!(encoded.get("worktree").is_none());
        assert!(encoded.get("setupAction").is_none());
        assert!(encoded.get("setupError").is_none());
        assert!(serde_json::from_value::<Worktree>(encoded).is_ok());
    }

    #[test]
    fn workspace_file_requests_flatten_target_and_omit_options() {
        let request = ListWorkspaceDirectoryRequest {
            target: WorkspaceTarget {
                chat_id: Some("chat-1".into()),
                space_id: None,
                checkout_path: None,
            },
            directory: "src/日本語".into(),
            include_ignored: false,
            cursor: None,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "chatId": "chat-1",
                "directory": "src/日本語",
                "includeIgnored": false,
            })
        );
        assert_eq!(
            serde_json::from_value::<ListWorkspaceDirectoryRequest>(value).unwrap(),
            request
        );

        let requests = [
            serde_json::to_value(SearchWorkspaceFilesRequest {
                target: request.target.clone(),
                query: "main".into(),
                include_ignored: false,
                limit: None,
            })
            .unwrap(),
            serde_json::to_value(ReadWorkspaceFileRequest {
                target: request.target.clone(),
                path: "src/main.rs".into(),
            })
            .unwrap(),
            serde_json::to_value(WatchWorkspaceFilesRequest {
                target: request.target,
            })
            .unwrap(),
        ];
        assert!(requests.iter().all(|value| value["chatId"] == "chat-1"));
    }

    #[test]
    fn warm_workspace_search_flattens_its_target() {
        // Early clients also sent a `pin` flag; it is ignored now.
        let request: WarmWorkspaceSearchRequest =
            serde_json::from_value(serde_json::json!({ "chatId": "chat-1", "pin": true })).unwrap();
        assert_eq!(request.target.chat_id.as_deref(), Some("chat-1"));
        assert_eq!(
            serde_json::to_value(WarmWorkspaceSearchResult {
                state: WorkspaceSearchIndexState::Building,
            })
            .unwrap(),
            serde_json::json!({ "state": "building" })
        );
    }

    #[test]
    fn workspace_write_outcomes_have_stable_tags() {
        let written = WriteWorkspaceFileOutcome::Written {
            file: WorkspaceFileWriteResult {
                path: "src/emoji-🛰️.rs".into(),
                content_hash: "hash-2".into(),
                size: 12,
                modified_at: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&written).unwrap(),
            serde_json::json!({
                "status": "written",
                "file": {
                    "path": "src/emoji-🛰️.rs",
                    "contentHash": "hash-2",
                    "size": 12,
                }
            })
        );
        assert_eq!(
            serde_json::from_value::<WriteWorkspaceFileOutcome>(
                serde_json::to_value(&written).unwrap()
            )
            .unwrap(),
            written
        );

        let conflict = WriteWorkspaceFileOutcome::Conflict {
            reason: WorkspaceFileConflictReason::Changed,
            current_content_hash: Some("hash-3".into()),
            current_modified_at: None,
        };
        assert_eq!(
            serde_json::to_value(&conflict).unwrap(),
            serde_json::json!({
                "status": "conflict",
                "reason": "changed",
                "currentContentHash": "hash-3",
            })
        );
    }

    #[test]
    fn workspace_file_change_contract_is_camel_case() {
        let changes = WorkspaceFileChanges {
            sequence: 4,
            resync_required: false,
            changes: vec![WorkspaceFileChange {
                operation_id: None,
                kind: WorkspaceFileChangeKind::Renamed,
                path: "src/new.rs".into(),
                old_path: Some("src/old.rs".into()),
            }],
        };
        let value = serde_json::to_value(&changes).unwrap();
        assert_eq!(value["resyncRequired"], false);
        assert_eq!(value["changes"][0]["kind"], "renamed");
        assert_eq!(value["changes"][0]["oldPath"], "src/old.rs");
        assert_eq!(
            serde_json::from_value::<WorkspaceFileChanges>(value).unwrap(),
            changes
        );
    }
}

/// Host capabilities; absent fields keep older peers read-only for mutations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMutationCapabilities {
    #[serde(default)]
    pub move_entry: bool,
    #[serde(default)]
    pub delete_entry: bool,
    /// `CreateWorkspaceEntry`: an empty file or folder made at a new path.
    #[serde(default)]
    pub create_entry: bool,
}

/// An empty file or folder at a path where nothing is, never replacing
/// anything (an entry already there is `DestinationExists`). Its parent
/// folder must already be there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub path: String,
    /// `File` or `Directory`; links are never made.
    pub kind: WorkspaceEntryKind,
}

/// Rename and move share the same no-replacement operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub source_path: String,
    pub destination_path: String,
    pub expected_source_revision: String,
    pub expected_kind: WorkspaceEntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub path: String,
    pub expected_source_revision: String,
    pub expected_kind: WorkspaceEntryKind,
    /// Explicit consent to delete the directory's current contents.
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum WorkspaceMutationOutcome {
    #[serde(rename_all = "camelCase")]
    Applied {
        operation_id: String,
        checkout_id: String,
        change: WorkspaceFileChange,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<WorkspaceEntry>,
    },
    #[serde(rename_all = "camelCase")]
    Rejected {
        operation_id: String,
        reason: WorkspaceMutationRejection,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceMutationRejection {
    InvalidPath,
    WorkspaceChanged,
    SourceMissing,
    SourceChanged,
    DestinationExists,
    InvalidDestination,
    PermissionDenied,
    Unsupported,
    Busy,
    PartialFailure,
}

#[cfg(test)]
mod mutation_contract_tests {
    use super::*;
    #[test]
    fn old_peers_remain_readable_without_mutation_support() {
        let page: WorkspaceDirectoryPage = serde_json::from_value(serde_json::json!({
            "directory":"", "entries":[{"path":"a", "name":"a", "kind":"file", "ignored":false, "readOnly":false}],
            "truncated":false
        })).unwrap();
        assert_eq!(page.checkout_id, None);
        assert_eq!(page.mutation_capabilities, None);
        assert_eq!(page.entries[0].mutation_revision, None);
        let change: WorkspaceFileChange =
            serde_json::from_value(serde_json::json!({"kind":"removed", "path":"a"})).unwrap();
        assert_eq!(change.operation_id, None);
    }
    #[test]
    fn mutation_requests_and_outcomes_round_trip() {
        let request = serde_json::json!({"chatId":"chat", "operationId":"op", "expectedCheckoutId":"checkout", "sourcePath":"a", "destinationPath":"b", "expectedSourceRevision":"rev", "expectedKind":"file"});
        let decoded: MoveWorkspaceEntryRequest = serde_json::from_value(request.clone()).unwrap();
        let encoded = serde_json::to_value(decoded).unwrap();
        for (key, value) in request.as_object().unwrap() {
            assert_eq!(&encoded[key], value);
        }
        let delete: DeleteWorkspaceEntryRequest = serde_json::from_value(serde_json::json!({"chatId":"chat", "operationId":"op", "expectedCheckoutId":"checkout", "path":"a", "expectedSourceRevision":"rev", "expectedKind":"directory", "recursive":true})).unwrap();
        assert_eq!(
            serde_json::from_value::<DeleteWorkspaceEntryRequest>(
                serde_json::to_value(&delete).unwrap()
            )
            .unwrap(),
            delete
        );
        let create: CreateWorkspaceEntryRequest = serde_json::from_value(serde_json::json!({"spaceId":"space", "operationId":"op", "expectedCheckoutId":"checkout", "path":"src/new.rs", "kind":"file"})).unwrap();
        assert_eq!(create.kind, WorkspaceEntryKind::File);
        assert_eq!(
            serde_json::from_value::<CreateWorkspaceEntryRequest>(
                serde_json::to_value(&create).unwrap()
            )
            .unwrap(),
            create
        );
        let outcome = WorkspaceMutationOutcome::Rejected {
            operation_id: "op".into(),
            reason: WorkspaceMutationRejection::DestinationExists,
            message: "Destination exists".into(),
        };
        assert_eq!(
            serde_json::from_value::<WorkspaceMutationOutcome>(
                serde_json::to_value(&outcome).unwrap()
            )
            .unwrap(),
            outcome
        );
        assert!(
            serde_json::from_value::<WorkspaceMutationRejection>(serde_json::json!("overwrite"))
                .is_err()
        );
    }
}

#[cfg(test)]
mod space_icon_tests {
    use super::SpaceIcon;

    fn icon(emoji: Option<&str>, image: Option<&str>, hue: Option<&str>) -> SpaceIcon {
        SpaceIcon {
            emoji: emoji.map(Into::into),
            image: image.map(Into::into),
            hue: hue.map(Into::into),
        }
    }

    #[test]
    fn a_space_icon_is_trimmed_checked_and_empty_is_none() {
        assert_eq!(
            icon(Some(" 🚀 "), None, Some("violet")).normalized(),
            Ok(Some(icon(Some("🚀"), None, Some("violet"))))
        );
        assert_eq!(icon(Some("  "), Some(""), None).normalized(), Ok(None));
        assert_eq!(
            icon(None, Some("https://e.test/auth/avatars/a"), None).normalized(),
            Ok(Some(icon(
                None,
                Some("https://e.test/auth/avatars/a"),
                None
            )))
        );
        // A family with skin tones fits; a paragraph doesn't.
        assert!(
            icon(Some("👩🏽\u{200d}👩🏽\u{200d}👧🏽"), None, None)
                .normalized()
                .is_ok()
        );
        assert_eq!(
            icon(Some(&"x".repeat(65)), None, None).normalized(),
            Err("emoji")
        );
        assert_eq!(icon(Some("a\nb"), None, None).normalized(), Err("emoji"));
        assert_eq!(
            icon(None, Some("http://e.test/a.png"), None).normalized(),
            Err("image")
        );
        assert_eq!(
            icon(None, Some("file:///etc/passwd"), None).normalized(),
            Err("image")
        );
        assert_eq!(icon(None, None, Some("Violet")).normalized(), Err("hue"));
        assert_eq!(
            icon(Some("🚀"), Some("https://e.test/a"), None).normalized(),
            Err("both")
        );
        // A hue alone colours the default tile.
        assert_eq!(
            icon(None, None, Some("amber")).normalized(),
            Ok(Some(icon(None, None, Some("amber"))))
        );
    }
}

#[cfg(test)]
mod child_kind_tests {
    use super::{Chat, ChildKind};

    fn row(extra: serde_json::Value) -> serde_json::Value {
        let mut row = serde_json::json!({
            "id": "c", "deviceId": "d", "title": null, "archived": false, "cwd": null,
            "branch": null, "checkoutId": null, "config": null, "lastMessagePreview": null,
            "lastMessageAt": null, "createdAt": "2026-11-03T10:00:00Z", "parentChatId": "p"
        });
        for (k, v) in extra.as_object().unwrap() {
            row[k] = v.clone();
        }
        row
    }

    #[test]
    fn a_child_kind_round_trips_and_an_unknown_one_costs_only_itself() {
        let chat: Chat =
            serde_json::from_value(row(serde_json::json!({ "childKind": "subagent" }))).unwrap();
        assert_eq!(chat.child_kind, Some(ChildKind::Subagent));
        assert_eq!(
            serde_json::to_value(&chat).unwrap()["childKind"],
            "subagent"
        );
        let side: Chat =
            serde_json::from_value(row(serde_json::json!({ "childKind": "side" }))).unwrap();
        assert_eq!(side.child_kind, Some(ChildKind::Side));
        // A newer peer's kind, or none at all: the row stays, the kind is None.
        for extra in [
            serde_json::json!({ "childKind": "orbit" }),
            serde_json::json!({ "childKind": 3 }),
            serde_json::json!({}),
        ] {
            let chat: Chat = serde_json::from_value(row(extra)).unwrap();
            assert_eq!(chat.child_kind, None);
            assert!(
                serde_json::to_value(&chat)
                    .unwrap()
                    .get("childKind")
                    .is_none()
            );
        }
    }
}

#[cfg(test)]
mod bot_threads_tests {
    use super::{BotThreads, HarnessId};

    #[test]
    fn legacy_readonly_is_ignored_and_never_serialized() {
        let legacy: BotThreads = serde_json::from_value(serde_json::json!({ "readOnly": true }))
            .expect("a row from before bot-level read-only was removed still decodes");
        assert!(legacy.is_empty());
        assert_eq!(serde_json::to_value(&legacy).unwrap(), serde_json::json!({}));

        let with_model: BotThreads = serde_json::from_value(serde_json::json!({
            "model": { "harness": "mock", "model": "mock-narrow" },
            "readOnly": true,
        }))
        .expect("the model survives beside the stale field");
        assert_eq!(
            with_model.model.as_ref().map(|m| (m.harness, m.model.as_deref())),
            Some((HarnessId::Mock, Some("mock-narrow")))
        );
        let out = serde_json::to_value(&with_model).unwrap();
        assert!(out.get("readOnly").is_none(), "{out}");
        assert_eq!(out, serde_json::json!({
            "model": { "harness": "mock", "model": "mock-narrow" }
        }));
    }
}

#[cfg(test)]
mod bot_tool_profile_tests {
    use super::{BotToolProfile, ZeronToolCategory, ZeronToolProfile};

    #[test]
    fn tool_profile_defaults_off_and_round_trips_opt_in_categories() {
        let default = BotToolProfile::default();
        assert!(default.is_default());
        assert!(!default.allows(ZeronToolCategory::Plugins));
        assert!(!default.allows(ZeronToolCategory::Themes));

        let themes = BotToolProfile::with_categories(&[ZeronToolCategory::Themes]);
        assert!(themes.allows(ZeronToolCategory::Themes));
        assert!(!themes.allows(ZeronToolCategory::Plugins));
        let json = serde_json::to_value(&themes).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "profile": "default", "categories": ["themes"] })
        );
        assert_eq!(
            serde_json::from_value::<BotToolProfile>(json).unwrap(),
            themes
        );

        let full = BotToolProfile::full();
        for category in ZeronToolCategory::ALL {
            assert!(full.allows(category), "{category:?}");
        }
        assert_eq!(full.profile, ZeronToolProfile::Full);
        assert_eq!(full.env_values(), ("full", "plugins,templates,themes".to_string()));
        assert_eq!(
            BotToolProfile::from_env(Some("full"), Some("plugins,templates,themes")),
            full
        );
    }

    #[test]
    fn a_newer_peers_unknown_profile_or_category_stays_off_without_losing_the_row() {
        let parsed: BotToolProfile = serde_json::from_value(serde_json::json!({
            "profile": "custom-future",
            "categories": ["themes", "future-tools"],
        }))
        .unwrap();
        assert_eq!(parsed.profile, ZeronToolProfile::Unknown);
        assert!(parsed.validate().is_err(), "an RPC write rejects the unknown word");
        let mut normalized = parsed;
        normalized.normalize();
        assert_eq!(normalized.categories, vec![ZeronToolCategory::Themes]);
        assert!(normalized.allows(ZeronToolCategory::Themes));
        assert!(!normalized.allows(ZeronToolCategory::Plugins));
    }
}
