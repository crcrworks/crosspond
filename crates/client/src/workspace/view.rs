//! Workspace view models — plain data, rebuilt from the registry replica and
//! cheap to diff (every row carries a content-hash `revision`, and unchanged
//! rows keep their `Arc` across snapshots).
//!
//! Ordering mirrors the desktop sidebar (`Shell::sidebar_visible_order`,
//! "In one list" + "Last updated"): pinned sessions in their shared manual
//! order, then the user's sections (each in its placed order), then everything
//! else by recency ([`zeron_proto::view::sort_active`] keys). Archived and
//! child (side/subagent) chats never appear in the active lists, and a chat
//! pointing at a deleted project is hidden (projectless chats are first-class).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use zeron_doc::WorkspaceState;
use zeron_proto::view::{attention_rank, display_status, project_key, representative_space};
use zeron_proto::{
    ChangeRequestState, ChangeRequestSummary, Chat, ChatIndicator, CheckoutChangeRequestStatus,
    Device, SendMode, Session, SidebarPreferences, SleepState, Space, WaitingKind,
};

use crate::catalog;
use crate::connectivity::{PRESENCE_FRESH_MS, SendState};

/// Size of the project color palette [`ProjectRef::color_index`] indexes —
/// the desktop's monogram palette (`ui/src/shell/project_icon.rs`).
pub const PROJECT_COLOR_COUNT: u32 = 8;

/// Stable palette slot for a project, exactly as the desktop picks its
/// monogram tone: 32-bit FNV-1a of the project's path (`"home"` without a
/// project), so a project has the same color on every device.
pub fn project_color_index(space_path: &str) -> u32 {
    let hash = space_path.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16_777_619)
    });
    hash % PROJECT_COLOR_COUNT
}

/// Compact age label for list rows: `now`, `34m`, `4h`, `2d` (legacy
/// `relativeTime`). Future timestamps read as `now`.
pub fn relative_time_label(at_ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - at_ms).max(0) / 1000;
    match secs {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    pub color_index: u32,
}

/// One session row, as every list renders it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: String,
    /// Content hash of every field below — equal ⇒ nothing to redraw.
    pub revision: u64,
    /// Display title ("New session" when untitled).
    pub title: String,
    pub has_title: bool,
    pub preview: Option<String>,
    /// `None` = projectless session (its own scratch folder, or the legacy
    /// host home for rows created before scratch folders).
    pub project: Option<ProjectRef>,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    /// Runs on its own Cloud machine (which a send wakes).
    pub is_cloud: bool,
    pub harness: Option<String>,
    pub harness_label: Option<String>,
    pub model: Option<String>,
    pub model_label: Option<String>,
    pub reasoning: Option<String>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub indicator: ChatIndicator,
    /// Native host status (45s staleness-gated). Stop/busy logic keys off
    /// this; terminal reports and outgoing sends are not native run evidence.
    pub host_indicator: ChatIndicator,
    /// Run start of the live turn while Working/AwaitingInput.
    pub working_since_ms: Option<i64>,
    /// `last_message_at`, falling back to `created_at` (the sort key).
    pub last_activity_ms: i64,
    /// [`relative_time_label`] of `last_activity_ms` at derive time (the 1 Hz
    /// re-derive refreshes it; it changes at most once a minute).
    pub time_label: String,
    pub created_at_ms: i64,
    pub unseen: bool,
    /// How many of its messages the person has not read, as the host engine
    /// counted them on the chat row. Missing on older peers reads as 0.
    pub unread_count: u32,
    /// Subagents of this chat streaming now, staleness-gated like
    /// [`SessionRow::indicator`] (45s): a row past the window counts none.
    pub running_subagents: u32,
    /// Side chats under this chat (at any depth) under way now — working or
    /// waiting on work that wakes them, as the desktop sidebar counts them
    /// (`apps/zgx/src/sessions.rs` `working_below`, issue #351): each counted
    /// once, a cycle in the parents counted none twice. The row's running
    /// total, as the desktop shows it, is `running_subagents +
    /// working_side_chats` (`sidebar.luau`).
    pub working_side_chats: u32,
    pub archived: bool,
    pub pinned: bool,
    pub section_id: Option<String>,
    pub pull_request: Option<ChangeRequestSummary>,
    /// Oldest unadopted send from this device, if any.
    pub send_state: Option<SendState>,
    pub parent_chat_id: Option<String>,
    /// A child its parent's agent delegated to ([`zeron_proto::ChildKind::Subagent`]).
    pub delegated: bool,
    /// What it waits on while [`ChatIndicator::Waiting`], first things first,
    /// each in a line ("Codex · Mac mini · Fix the parser"): empty when it
    /// only blocks on another chat mid-turn.
    pub waiting_on: Vec<String>,
    /// Since when (ms).
    pub waiting_since_ms: Option<i64>,
    /// A subagent it delegated to asks the person for approval or an answer.
    pub child_asks: bool,
    /// Sync room generation (2 = chat2; 1 = legacy, not dialable).
    pub room_gen: u32,
    /// Asleep until then (ms; the Activity view's Asleep), as
    /// [`Chat::sleep_state`] reads it at derive time. `None` when awake or
    /// woken.
    pub sleep_until_ms: Option<i64>,
    /// Woke from sleep then (ms: its time came, or it asked for the person)
    /// and not seen since. `None` otherwise.
    pub woke_at_ms: Option<i64>,
    /// Waiting ([`ChatIndicator::Waiting`]) on a background process its
    /// agent said it waits on: one the person may stop waiting on
    /// (`StopWaiting`). A background agent's wait isn't theirs to end.
    pub waits_on_process: bool,
    /// The bot whose conversation this chat is, or whose thread it is
    /// ([`Chat::bot_id`]). `None` on every chat a person started, and on rows
    /// written before bots existed (they read as the person's own).
    pub bot_id: Option<String>,
    /// A plain workspace session ([`zeron_proto::Chat::is_plain_session`], ADR
    /// 0089): it uses only its workspace and its `ChatConfig` and inherits no
    /// bot home, memory, instructions, subbot/role, or ledger. True on every
    /// row without a `bot_id`, including rows from before bots existed; UI
    /// classification (Bots vs Chats) reads this rather than re-deriving it.
    pub is_plain_session: bool,
    /// This row is that bot's one main conversation
    /// (`Bot::conversation_chat_id` — the default address for automations,
    /// notifications and work that names no chat).
    pub is_bot_conversation: bool,
    /// This row is one of the chats the person talks to the bot in: its main
    /// conversation, or another chat made under it ([`zeron_proto::BotChatKind`],
    /// issue #180). Its identity — prompt, memory, skills, MCP servers,
    /// backend — is the bot's; its transcript, session and turn order are its
    /// own. Chats of one bot read as a tree, the main conversation first.
    pub is_bot_user_chat: bool,
    /// This row is a thread the bot started: a child chat carrying its id,
    /// parented by the chat or task that owns it ([`zeron_proto::bot_thread`]).
    /// Device-local thread ledgers are *not* folded in here — the app reads
    /// them through `ListBotThreads`.
    pub is_bot_child_thread: bool,
    /// Nothing has been said in it yet (its chat row has no `lastMessageAt`):
    /// the chat a bot's `+` reuses instead of making another empty one (issue
    /// #212, ADR 0044).
    pub empty: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionView {
    pub id: String,
    pub name: String,
    pub collapsed: bool,
    pub sessions: Vec<Arc<SessionRow>>,
}

/// The "Threads" page — the desktop sidebar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrontPage {
    pub pinned: Vec<Arc<SessionRow>>,
    pub sections: Vec<SectionView>,
    pub recent: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub color_index: u32,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    /// Lives on Cloud alone: a GitHub repository each session clones.
    pub is_cloud: bool,
    /// The GitHub repository (`owner/name`) behind it, when known: Cloud
    /// can run its sessions when it reaches it.
    pub github_repo: Option<String>,
    pub git_detected: bool,
    pub created_at_ms: i64,
    /// The repository project this checkout belongs to
    /// ([`zeron_proto::view::project_key`]): clones and worktrees of one
    /// repository, on any device, share it.
    pub group_key: String,
    /// The group's name — its representative checkout's — shared by every
    /// member, like `color_index`.
    pub group_name: String,
    /// Most urgent indicator among its active sessions (Idle when none).
    pub indicator: ChatIndicator,
    pub unseen_count: u32,
    /// Active sessions, recency order (the desktop's by-project grouping).
    pub sessions: Vec<Arc<SessionRow>>,
}

/// Sessions with a change request, by provider state. (The proto carries no
/// draft flag yet — drafts read as Open.)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PullRequestGroups {
    pub open: Vec<Arc<SessionRow>>,
    pub merged: Vec<Arc<SessionRow>>,
    pub closed: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
    pub last_seen_ms: Option<i64>,
    pub version: Option<String>,
    pub capabilities: Vec<String>,
    /// Can run sessions (desktop/server engines — not phones).
    pub is_execution_host: bool,
    /// This device.
    pub is_self: bool,
    pub session_count: u32,
}

/// One persistent bot as the app lists it: the registry row ([`zeron_proto::Bot`],
/// which syncs) plus the `@handle` derived from its name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BotView {
    pub id: String,
    pub name: String,
    /// The `@handle` a mention resolves through — derived from the name, never
    /// stored ([`zeron_proto::bot_mention::handle_of`]).
    pub handle: String,
    /// The device that holds the bot's home and runs its turns.
    pub device_id: String,
    /// Absolute path of the home on `device_id`; `None` on a row whose home has
    /// not been made on this device yet.
    pub home: Option<String>,
    /// The bot's one persistent conversation (a chat carrying its id as
    /// `bot_id`); `None` until it has been made.
    pub conversation_chat_id: Option<String>,
    /// Wire harness id it runs on (`claude-code`).
    pub harness: String,
    pub model: Option<String>,
    /// Wire effort (`xhigh`).
    pub reasoning: Option<String>,
    /// What a message sent while one of this bot's turns runs does (ADR 0075,
    /// issue #428): its own row, over the device's setting, over the built-in
    /// default. `None` = nobody chose here.
    pub send_mode: Option<SendMode>,
    /// It steps aside: its conversation keeps working, its turns run without
    /// its identity, instructions or memory.
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: Option<i64>,
}

impl BotView {
    pub(crate) fn from_bot(bot: &zeron_proto::Bot) -> Self {
        Self {
            id: bot.id.clone(),
            name: bot.name.clone(),
            handle: zeron_proto::bot_mention::handle_of(&bot.name, &bot.id),
            device_id: bot.device_id.clone(),
            home: bot.home.clone(),
            conversation_chat_id: bot.conversation_chat_id.clone(),
            harness: serde_json::to_value(bot.backend.harness)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            model: bot.backend.model.clone(),
            reasoning: bot
                .backend
                .reasoning
                .and_then(|r| serde_json::to_value(r).ok()?.as_str().map(str::to_owned)),
            send_mode: bot.send_mode,
            archived: bot.is_archived(),
            created_at_ms: bot.created_at.timestamp_millis(),
            updated_at_ms: bot.updated_at.map(|t| t.timestamp_millis()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField {
    Title,
    Project,
    Branch,
    Preview,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub session: Arc<SessionRow>,
    pub score: u32,
    /// The strongest field that matched.
    pub field: SearchField,
}

/// Everything the workspace screens render. Immutable; replaced wholesale.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceSnapshot {
    /// Bumped only when content changed.
    pub revision: u64,
    pub computed_at_ms: i64,
    /// Sidebar preferences are known (cached or synced) — pin/section edits
    /// are allowed. False on a fresh install before the first registry sync.
    pub pins_ready: bool,
    /// The registry has reached this device at least once (or demo).
    pub synced: bool,
    pub front: FrontPage,
    pub projects: Vec<ProjectView>,
    /// Active sessions without a project.
    pub projectless: Vec<Arc<SessionRow>>,
    pub pull_requests: PullRequestGroups,
    pub archived: Vec<Arc<SessionRow>>,
    pub devices: Vec<DeviceView>,
    /// The account's persistent bots, in the desktop sidebar's order:
    /// the shared manual order first, then registry (creation) order. Who the
    /// app lists, and the `@handle` each answers to.
    pub bots: Vec<BotView>,
    /// Cloud's per-session machines: never listed, but a chat hosted on one
    /// still needs its version and capabilities.
    cloud_machines: Vec<DeviceView>,
    /// Every chat row (archived and children included), by id.
    pub sessions: HashMap<String, Arc<SessionRow>>,
    children: HashMap<String, Vec<Arc<SessionRow>>>,
    content_hash: u64,
}

impl WorkspaceSnapshot {
    /// A snapshot carrying just `bots`: the layout's own tests render a bot's
    /// conversation without a registry behind it (`#[doc(hidden)]`).
    #[doc(hidden)]
    pub fn for_tests_with_bots(bots: Vec<BotView>) -> Self {
        Self { bots, ..Self::default() }
    }

    pub fn session(&self, chat_id: &str) -> Option<&Arc<SessionRow>> {
        self.sessions.get(chat_id)
    }

    pub fn project(&self, space_id: &str) -> Option<&ProjectView> {
        self.projects.iter().find(|p| p.id == space_id)
    }

    /// Any device by id, a Cloud session machine included.
    pub fn device(&self, device_id: &str) -> Option<&DeviceView> {
        self.devices
            .iter()
            .chain(&self.cloud_machines)
            .find(|d| d.id == device_id)
    }

    /// A bot by id.
    pub fn bot(&self, bot_id: &str) -> Option<&BotView> {
        self.bots.iter().find(|b| b.id == bot_id)
    }

    /// The send mode a message sent in `chat_id` takes while a turn runs
    /// (ADR 0075): the bot's own row, then `device` (the setting on the
    /// device that runs the chat), then the built-in default (Steer).
    pub fn send_mode(&self, chat_id: &str, device: Option<SendMode>) -> SendMode {
        let bot = self
            .session(chat_id)
            .and_then(|row| row.bot_id.as_deref())
            .and_then(|id| self.bot(id))
            .and_then(|bot| bot.send_mode);
        SendMode::resolve(bot, device)
    }

    /// A bot's conversations — the chats the person talks to it in — the main
    /// conversation first, then the others in the order they were made (the
    /// order of their placeholders, "Ada 2" and on). Execution threads the bot
    /// started are not here: they are its ledger's (`ListBotThreads`).
    ///
    /// Archived conversations are included: the Dashboard is where a bot's
    /// chats are read from, so a chat put away is found there rather than
    /// lost (its `archived` flag says which it is). Empty for an unknown bot.
    pub fn bot_conversations(&self, bot_id: &str) -> Vec<Arc<SessionRow>> {
        let main = self
            .bot(bot_id)
            .and_then(|b| b.conversation_chat_id.clone());
        let mut chats: Vec<Arc<SessionRow>> = self
            .sessions
            .values()
            .filter(|row| row.bot_id.as_deref() == Some(bot_id) && row.is_bot_user_chat)
            .cloned()
            .collect();
        chats.sort_by(|a, b| {
            (main.as_deref() != Some(a.id.as_str()))
                .cmp(&(main.as_deref() != Some(b.id.as_str())))
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
        chats
    }

    /// Execution hosts (new-session / new-project pickers).
    pub fn execution_devices(&self) -> Vec<DeviceView> {
        self.devices
            .iter()
            .filter(|d| d.is_execution_host)
            .cloned()
            .collect()
    }

    /// Side chats / subagent chats hanging off `parent_id`, recency order.
    pub fn children(&self, parent_id: &str) -> &[Arc<SessionRow>] {
        self.children.get(parent_id).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// Case-insensitive search over titles, project names, branches and
    /// previews. Every whitespace-separated term must match some field.
    /// Active sessions rank above archived ones; ties break by recency.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<SearchHit> = self
            .sessions
            .values()
            .filter(|row| row.parent_chat_id.is_none())
            .filter_map(|row| score_row(row, &terms).map(|(score, field)| (row, score, field)))
            .map(|(row, score, field)| SearchHit {
                session: row.clone(),
                score: if row.archived { score / 2 } else { score },
                field,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(b.session.last_activity_ms.cmp(&a.session.last_activity_ms))
                .then(a.session.id.cmp(&b.session.id))
        });
        hits.truncate(limit);
        hits
    }
}

fn score_row(row: &SessionRow, terms: &[String]) -> Option<(u32, SearchField)> {
    let title = row.title.to_lowercase();
    let project = row
        .project
        .as_ref()
        .map(|p| p.name.to_lowercase())
        .unwrap_or_default();
    let branch = row.branch.as_deref().unwrap_or("").to_lowercase();
    let preview = row.preview.as_deref().unwrap_or("").to_lowercase();
    let mut total = 0u32;
    let mut best: Option<(u32, SearchField)> = None;
    for term in terms {
        let candidates = [
            (&title, SearchField::Title, 100u32),
            (&project, SearchField::Project, 40),
            (&branch, SearchField::Branch, 30),
            (&preview, SearchField::Preview, 20),
        ];
        let mut term_best: Option<(u32, SearchField)> = None;
        for (haystack, field, weight) in candidates {
            if let Some(at) = haystack.find(term.as_str()) {
                let prefix_bonus =
                    if at == 0 || !haystack.as_bytes()[at - 1].is_ascii_alphanumeric() {
                        weight / 2
                    } else {
                        0
                    };
                let score = weight + prefix_bonus;
                if term_best.is_none_or(|(s, _)| score > s) {
                    term_best = Some((score, field));
                }
            }
        }
        let (score, field) = term_best?;
        total += score;
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, field));
        }
    }
    best.map(|(_, field)| (total, field))
}

/// Inputs that are not in the registry replica.
pub(crate) struct DeriveContext<'a> {
    pub self_device_id: &'a str,
    pub now: DateTime<Utc>,
    /// Newest presence heartbeat per device (epoch ms).
    pub presence: &'a HashMap<String, i64>,
    pub change_requests: &'a [CheckoutChangeRequestStatus],
    /// Oldest-unadopted-send state per chat (open sessions only).
    pub send_states: &'a HashMap<String, SendState>,
    pub synced: bool,
    pub previous: Option<&'a WorkspaceSnapshot>,
}

/// A device's display name, or `None` when it has none worth showing (blank,
/// or the engine's legacy `unknown-device` sentinel). Never an id.
pub(crate) fn device_display_name(device: &Device) -> Option<String> {
    let name = device.name.trim();
    (!name.is_empty() && name != "unknown-device").then(|| name.to_owned())
}

const CLOUD_NAME: &str = "Cloud";

/// A Cloud device: the logical one Cloud projects belong to, or a session's
/// own machine.
pub(crate) fn is_cloud_device(device_id: &str) -> bool {
    device_id.starts_with(zeron_proto::CLOUD_DEVICE_PREFIX)
}

fn is_execution_host(device: &Device) -> bool {
    !matches!(device.platform.as_str(), "ios" | "android" | "ipados")
}

pub(crate) fn device_online(
    device_id: &str,
    presence: &HashMap<String, i64>,
    self_device_id: &str,
    now_ms: i64,
) -> bool {
    device_id == self_device_id
        || presence
            .get(device_id)
            .is_some_and(|at| now_ms - at < PRESENCE_FRESH_MS)
}

fn sort_key(chat: &Chat) -> DateTime<Utc> {
    chat.last_message_at.unwrap_or(chat.created_at)
}

fn sort_recency(rows: &mut [&Chat]) {
    rows.sort_by(|a, b| sort_key(b).cmp(&sort_key(a)).then_with(|| a.id.cmp(&b.id)));
}

/// desktop `change_request_for_chat`: the latest resolution for the chat's
/// own (device, repo root, branch, checkout).
pub(crate) fn change_request_for_chat<'a>(
    chat: &Chat,
    statuses: &'a [CheckoutChangeRequestStatus],
) -> Option<&'a ChangeRequestSummary> {
    let source = chat.source_context.as_ref()?;
    let branch = source.branch.trim();
    if branch.is_empty() {
        return None;
    }
    statuses
        .iter()
        .find(|status| {
            status.device_id == chat.device_id
                && status.cwd == source.repo_root
                && status.branch == branch
                && !status.checkout_id.is_empty()
                && status.checkout_id == source.checkout_id
        })
        .and_then(|status| status.change_request.as_ref())
}

fn hash_row(row: &SessionRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    row.id.hash(&mut h);
    row.title.hash(&mut h);
    row.has_title.hash(&mut h);
    row.preview.hash(&mut h);
    row.project.hash(&mut h);
    row.device_id.hash(&mut h);
    row.device_name.hash(&mut h);
    row.device_online.hash(&mut h);
    row.is_cloud.hash(&mut h);
    row.harness.hash(&mut h);
    row.model.hash(&mut h);
    row.reasoning.hash(&mut h);
    row.branch.hash(&mut h);
    row.cwd.hash(&mut h);
    attention_rank(row.indicator).hash(&mut h);
    attention_rank(row.host_indicator).hash(&mut h);
    row.working_since_ms.hash(&mut h);
    row.last_activity_ms.hash(&mut h);
    row.time_label.hash(&mut h);
    row.created_at_ms.hash(&mut h);
    row.unseen.hash(&mut h);
    row.unread_count.hash(&mut h);
    row.running_subagents.hash(&mut h);
    row.working_side_chats.hash(&mut h);
    row.archived.hash(&mut h);
    row.pinned.hash(&mut h);
    row.section_id.hash(&mut h);
    if let Some(pr) = &row.pull_request {
        pr.number.hash(&mut h);
        pr.url.hash(&mut h);
        pr.title.hash(&mut h);
        (pr.state as u8).hash(&mut h);
        if let Some(signals) = &pr.signals {
            (signals.review_decision as u8).hash(&mut h);
            signals.review_requested_of_viewer.hash(&mut h);
            (signals.ci as u8).hash(&mut h);
        }
    }
    row.send_state.hash(&mut h);
    row.parent_chat_id.hash(&mut h);
    row.room_gen.hash(&mut h);
    row.sleep_until_ms.hash(&mut h);
    row.woke_at_ms.hash(&mut h);
    row.waits_on_process.hash(&mut h);
    row.delegated.hash(&mut h);
    row.waiting_on.hash(&mut h);
    row.waiting_since_ms.hash(&mut h);
    row.child_asks.hash(&mut h);
    row.bot_id.hash(&mut h);
    row.is_plain_session.hash(&mut h);
    row.is_bot_conversation.hash(&mut h);
    row.is_bot_user_chat.hash(&mut h);
    row.is_bot_child_thread.hash(&mut h);
    row.empty.hash(&mut h);
    h.finish()
}

struct RowContext<'a> {
    all_spaces: &'a [Space],
    spaces: HashMap<&'a str, &'a Space>,
    devices: HashMap<&'a str, &'a Device>,
    sessions: HashMap<&'a str, &'a Session>,
    pinned: HashSet<&'a str>,
    section_of: HashMap<&'a str, &'a str>,
    /// Chats a delegated child of which asks the person something.
    asking_under: HashSet<&'a str>,
    /// Each bot's conversation chat id, by bot id: what tells a bot's own
    /// conversation from a thread it started (both carry `bot_id`).
    bot_conversations: HashMap<&'a str, &'a str>,
    /// Descendant side chats under way per chat (see
    /// [`SessionRow::working_side_chats`]); only chats with any appear.
    working_side_chats: HashMap<String, u32>,
}

/// One thing a chat waits on: a child chat's agent, its device where that's
/// another one, and its task; anything else by its label.
fn waiting_line(on: &zeron_proto::WaitingOn, chat: &Chat, rc: &RowContext<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if on.kind == WaitingKind::SubagentChat {
        parts.extend(on.harness.map(|h| catalog::harness_label(h.as_str())));
        parts.extend(
            on.device_id
                .as_deref()
                .filter(|device| *device != chat.device_id)
                .and_then(|device| rc.devices.get(device))
                .and_then(|device| device_display_name(device)),
        );
    }
    parts.push(zeron_proto::view::single_line(&on.label));
    parts.join(" · ")
}

fn build_row(chat: &Chat, rc: &RowContext<'_>, cx: &DeriveContext<'_>) -> Arc<SessionRow> {
    let now_ms = cx.now.timestamp_millis();
    let session = rc.sessions.get(chat.id.as_str()).copied();
    let send_state = cx.send_states.get(&chat.id).copied();
    let host_indicator = zeron_proto::view::native_display_status(chat, session, cx.now);
    // A delegated child isn't listed: what it asks the person shows on its
    // parent, unless that is at work (it answers what it can).
    let child_asks = rc.asking_under.contains(chat.id.as_str());
    let own = display_status(chat, session, cx.now);
    let indicator = match own {
        ChatIndicator::Waiting | ChatIndicator::Completed | ChatIndicator::Idle if child_asks => {
            ChatIndicator::AwaitingInput
        }
        own => own,
    };
    let (sleep_until_ms, woke_at_ms) = match chat.sleep_state(cx.now) {
        SleepState::Awake => (None, None),
        SleepState::Asleep { until } => (Some(until.timestamp_millis()), None),
        SleepState::Woke { at } => (None, Some(at.timestamp_millis())),
    };
    let is_bot_conversation = chat.bot_id.as_deref().is_some_and(|bot_id| {
        rc.bot_conversations
            .get(chat.id.as_str())
            .is_some_and(|at| *at == bot_id)
    });
    // A chat the person talks to the bot in (issue #180): the bot's main
    // conversation, or another chat made under it. Everything else carrying the
    // bot's id is a thread it started — including rows written before the kind
    // existed, which only a main conversation could be one of.
    let is_bot_user_chat = is_bot_conversation
        || (chat.bot_id.is_some() && chat.bot_chat_kind == Some(zeron_proto::BotChatKind::Chat));
    let waits_on_process = indicator == ChatIndicator::Waiting
        && zeron_proto::view::waiting(session, cx.now)
            .is_some_and(|w| w.on.iter().any(|on| on.kind == WaitingKind::Process));
    // (Still waiting while a child's ask shows over it.)
    let waiting = session.filter(|_| own == ChatIndicator::Waiting);
    let waiting_on = waiting
        .and_then(|s| zeron_proto::view::waiting(Some(s), cx.now))
        .map(|w| w.on.iter().map(|on| waiting_line(on, chat, rc)).collect())
        .unwrap_or_default();
    let waiting_since_ms = waiting
        .and_then(|s| s.waiting.as_ref().map(|w| w.since).or(s.started_at))
        .map(|since| since.timestamp_millis());
    let working_since_ms = match host_indicator {
        ChatIndicator::Working | ChatIndicator::AwaitingInput => session
            .and_then(|s| s.started_at)
            .map(|t| t.timestamp_millis()),
        _ => None,
    };
    let project = chat
        .space_id
        .as_deref()
        .and_then(|id| rc.spaces.get(id))
        .map(|space| ProjectRef {
            id: space.id.clone(),
            name: space.display_name().to_owned(),
            // Clones of one repository share their representative's color.
            color_index: project_color_index(&representative_space(rc.all_spaces, space).path),
        });
    let device = rc.devices.get(chat.device_id.as_str());
    let config = chat.config.as_ref();
    let harness = config.and_then(|c| {
        serde_json::to_value(c.harness)
            .ok()?
            .as_str()
            .map(str::to_owned)
    });
    let model = config.and_then(|c| c.model.clone());
    let reasoning = config
        .and_then(|c| c.reasoning)
        .and_then(|r| serde_json::to_value(r).ok()?.as_str().map(str::to_owned));
    let title = chat
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let mut row = SessionRow {
        id: chat.id.clone(),
        revision: 0,
        title: title.unwrap_or("New session").to_owned(),
        has_title: title.is_some(),
        preview: chat
            .last_message_preview
            .as_deref()
            .map(zeron_proto::view::single_line)
            .filter(|p| !p.is_empty()),
        project,
        device_id: chat.device_id.clone(),
        device_name: if is_cloud_device(&chat.device_id) {
            Some(CLOUD_NAME.to_owned())
        } else {
            device.and_then(|d| device_display_name(d))
        },
        device_online: is_cloud_device(&chat.device_id)
            || device_online(&chat.device_id, cx.presence, cx.self_device_id, now_ms),
        is_cloud: is_cloud_device(&chat.device_id),
        harness_label: harness.as_deref().map(catalog::harness_label),
        model_label: match (harness.as_deref(), model.as_deref()) {
            (Some(h), Some(m)) => Some(catalog::model_label(h, m)),
            (None, Some(m)) => Some(m.to_owned()),
            _ => None,
        },
        harness,
        model,
        reasoning,
        branch: chat
            .source_context
            .as_ref()
            .map(|s| s.branch.clone())
            .or_else(|| chat.branch.clone())
            .filter(|b| !b.trim().is_empty()),
        cwd: chat.cwd.clone(),
        indicator,
        host_indicator,
        working_since_ms,
        last_activity_ms: sort_key(chat).timestamp_millis(),
        time_label: relative_time_label(sort_key(chat).timestamp_millis(), now_ms),
        created_at_ms: chat.created_at.timestamp_millis(),
        unseen: zeron_proto::view::has_unseen_activity(chat, session),
        unread_count: chat.unread_count,
        running_subagents: zeron_proto::view::last_known_running_subagents(session, cx.now),
        working_side_chats: rc
            .working_side_chats
            .get(chat.id.as_str())
            .copied()
            .unwrap_or(0),
        archived: chat.archived,
        pinned: rc.pinned.contains(chat.id.as_str()),
        section_id: rc.section_of.get(chat.id.as_str()).map(|s| (*s).to_owned()),
        pull_request: change_request_for_chat(chat, cx.change_requests).cloned(),
        send_state,
        parent_chat_id: chat.parent_chat_id.clone(),
        delegated: chat.child_kind == Some(zeron_proto::ChildKind::Subagent),
        waiting_on,
        waiting_since_ms,
        child_asks,
        room_gen: chat.room_gen.unwrap_or(1),
        sleep_until_ms,
        woke_at_ms,
        waits_on_process,
        is_bot_conversation,
        is_bot_user_chat,
        is_bot_child_thread: chat.is_bot_chat() && !is_bot_user_chat,
        bot_id: chat.bot_id.clone(),
        is_plain_session: chat.is_plain_session(),
        empty: chat.last_message_at.is_none(),
    };
    row.revision = hash_row(&row);
    // Unchanged rows keep their Arc across snapshots (pointer-equal diffing).
    if let Some(previous) = cx.previous.and_then(|p| p.sessions.get(&chat.id))
        && previous.revision == row.revision
        && **previous == row
    {
        return previous.clone();
    }
    Arc::new(row)
}

/// Side chats under way under each chat, at any depth: the count the
/// desktop sidebar puts on a row beside its running subagents
/// (`working_below` + `Kids::sort` in `apps/zgx/src/sessions.rs`, issue
/// #351). A chat is under way when its display status is working or waiting
/// on work that will wake it; each chat counts once for an ancestor, so a
/// cycle in the parents ends instead of looping. Only chats with a nonzero
/// count appear.
fn working_side_chats_by_chat(
    state: &WorkspaceState,
    sessions: &HashMap<&str, &Session>,
    now: DateTime<Utc>,
) -> HashMap<String, u32> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut named: HashSet<(&str, &str)> = HashSet::new();
    for chat in &state.chats {
        if let Some(parent) = chat.parent_chat_id.as_deref()
            && named.insert((parent, chat.id.as_str()))
        {
            children.entry(parent).or_default().push(chat.id.as_str());
        }
    }
    let under_way: HashSet<&str> = state
        .chats
        .iter()
        .filter(|c| {
            let session = sessions.get(c.id.as_str()).copied();
            matches!(
                display_status(c, session, now),
                ChatIndicator::Working | ChatIndicator::Waiting
            ) || zeron_proto::view::last_known_under_way(session, now)
        })
        .map(|c| c.id.as_str())
        .collect();
    let mut counts: HashMap<String, u32> = HashMap::new();
    for chat in &state.chats {
        // (The chat itself is seen first, so a cycle back to it never counts
        // it as its own side chat.)
        let mut seen: HashSet<&str> = HashSet::from([chat.id.as_str()]);
        let mut frontier: Vec<&str> = children
            .get(chat.id.as_str())
            .map_or_else(Vec::new, Vec::clone);
        let mut working = 0;
        while let Some(id) = frontier.pop() {
            if !seen.insert(id) {
                continue;
            }
            if under_way.contains(id) {
                working += 1;
            }
            if let Some(kids) = children.get(id) {
                frontier.extend(kids.iter().copied());
            }
        }
        if working > 0 {
            counts.insert(chat.id.clone(), working);
        }
    }
    counts
}

/// Build the whole snapshot. Pure given its inputs.
pub(crate) fn derive(
    state: &WorkspaceState,
    prefs: Option<&SidebarPreferences>,
    cx: &DeriveContext<'_>,
) -> WorkspaceSnapshot {
    let now_ms = cx.now.timestamp_millis();
    let pinned_order: &[String] = prefs.map_or(&[], |p| p.pinned_session_ids.as_slice());
    let sections: &[zeron_proto::SidebarSection] = prefs.map_or(&[], |p| p.sections.as_slice());
    let mut section_of: HashMap<&str, &str> = HashMap::new();
    for section in sections {
        for id in &section.session_ids {
            section_of.entry(id.as_str()).or_insert(section.id.as_str());
        }
    }
    let sessions: HashMap<&str, &Session> = state
        .sessions
        .iter()
        .map(|s| (s.chat_id.as_str(), s))
        .collect();
    let working_side_chats = working_side_chats_by_chat(state, &sessions, cx.now);
    let rc = RowContext {
        all_spaces: &state.spaces,
        spaces: state.spaces.iter().map(|s| (s.id.as_str(), s)).collect(),
        devices: state.devices.iter().map(|d| (d.id.as_str(), d)).collect(),
        sessions,
        pinned: pinned_order.iter().map(String::as_str).collect(),
        section_of,
        asking_under: HashSet::new(),
        bot_conversations: state
            .bots
            .iter()
            .filter_map(|bot| {
                bot.conversation_chat_id
                    .as_deref()
                    .map(|chat_id| (chat_id, bot.id.as_str()))
            })
            .collect(),
        working_side_chats,
    };
    let rc = RowContext {
        asking_under: state
            .chats
            .iter()
            .filter(|c| c.child_kind == Some(zeron_proto::ChildKind::Subagent) && !c.archived)
            .filter(|c| {
                let session = rc.sessions.get(c.id.as_str()).copied();
                zeron_proto::view::native_display_status(c, session, cx.now) == ChatIndicator::AwaitingInput
            })
            .filter_map(|c| c.parent_chat_id.as_deref())
            .collect(),
        ..rc
    };

    let rows: HashMap<String, Arc<SessionRow>> = state
        .chats
        .iter()
        .map(|chat| (chat.id.clone(), build_row(chat, &rc, cx)))
        .collect();

    // Active = not archived, top-level, project alive (or projectless).
    let mut active: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| !c.archived && c.is_top_level())
        .filter(|c| {
            c.space_id
                .as_deref()
                .is_none_or(|id| rc.spaces.contains_key(id))
        })
        .collect();
    sort_recency(&mut active);
    let row = |chat: &Chat| rows[&chat.id].clone();

    // Front page.
    let active_ids: HashSet<&str> = active.iter().map(|c| c.id.as_str()).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let pinned: Vec<Arc<SessionRow>> = pinned_order
        .iter()
        .filter(|id| active_ids.contains(id.as_str()) && seen.insert(id.as_str()))
        .map(|id| rows[id].clone())
        .collect();
    let section_views: Vec<SectionView> = sections
        .iter()
        .map(|section| SectionView {
            id: section.id.clone(),
            name: section.name.clone(),
            collapsed: section.collapsed,
            // Members keep their placed order, as on desktop.
            sessions: section
                .session_ids
                .iter()
                .filter(|id| active_ids.contains(id.as_str()) && !rc.pinned.contains(id.as_str()))
                .filter(|id| rc.section_of.get(id.as_str()) == Some(&section.id.as_str()))
                .filter(|id| seen.insert(id.as_str()))
                .map(|id| rows[id].clone())
                .collect(),
        })
        .collect();
    let recent: Vec<Arc<SessionRow>> = active
        .iter()
        .filter(|c| {
            !rc.pinned.contains(c.id.as_str()) && !rc.section_of.contains_key(c.id.as_str())
        })
        .map(|c| row(c))
        .collect();

    // Projects (creation order), sessions by recency.
    let mut spaces: Vec<&Space> = state.spaces.iter().collect();
    spaces.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let projects: Vec<ProjectView> = spaces
        .iter()
        .map(|space| {
            let sessions: Vec<Arc<SessionRow>> = active
                .iter()
                .filter(|c| c.space_id.as_deref() == Some(space.id.as_str()))
                .map(|c| row(c))
                .collect();
            let indicator = sessions
                .iter()
                .map(|r| r.indicator)
                .min_by_key(|i| attention_rank(*i))
                .unwrap_or(ChatIndicator::Idle);
            let representative = representative_space(&state.spaces, space);
            ProjectView {
                id: space.id.clone(),
                name: space.display_name().to_owned(),
                path: space.path.clone(),
                color_index: project_color_index(&representative.path),
                device_id: space.device_id.clone(),
                device_name: if is_cloud_device(&space.device_id) {
                    Some(CLOUD_NAME.to_owned())
                } else {
                    rc.devices
                        .get(space.device_id.as_str())
                        .and_then(|d| device_display_name(d))
                },
                device_online: is_cloud_device(&space.device_id)
                    || device_online(&space.device_id, cx.presence, cx.self_device_id, now_ms),
                is_cloud: is_cloud_device(&space.device_id),
                github_repo: space.github_repo.clone(),
                git_detected: space.git_detected,
                created_at_ms: space.created_at.timestamp_millis(),
                group_key: project_key(space),
                group_name: representative.display_name().to_owned(),
                indicator,
                unseen_count: sessions.iter().filter(|r| r.unseen).count() as u32,
                sessions,
            }
        })
        .collect();
    let projectless: Vec<Arc<SessionRow>> = active
        .iter()
        .filter(|c| c.space_id.is_none())
        .map(|c| row(c))
        .collect();

    let mut pull_requests = PullRequestGroups::default();
    for chat in &active {
        let row = row(chat);
        match row.pull_request.as_ref().map(|pr| pr.state) {
            Some(ChangeRequestState::Open) => pull_requests.open.push(row),
            Some(ChangeRequestState::Merged) => pull_requests.merged.push(row),
            Some(ChangeRequestState::Closed) => pull_requests.closed.push(row),
            None => {}
        }
    }

    let mut archived_chats: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| c.archived && c.is_top_level())
        .collect();
    sort_recency(&mut archived_chats);
    let archived: Vec<Arc<SessionRow>> = archived_chats.iter().map(|c| row(c)).collect();

    let mut children: HashMap<String, Vec<Arc<SessionRow>>> = HashMap::new();
    let mut child_chats: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| c.parent_chat_id.is_some())
        .collect();
    sort_recency(&mut child_chats);
    for chat in child_chats {
        if let Some(parent) = &chat.parent_chat_id {
            children.entry(parent.clone()).or_default().push(row(chat));
        }
    }

    let (cloud_machines, mut devices): (Vec<DeviceView>, Vec<DeviceView>) = state
        .devices
        .iter()
        .map(|device| DeviceView {
            id: device.id.clone(),
            name: device_display_name(device).unwrap_or_else(|| "Unknown device".to_owned()),
            platform: device.platform.clone(),
            online: device_online(&device.id, cx.presence, cx.self_device_id, now_ms),
            last_seen_ms: cx
                .presence
                .get(&device.id)
                .copied()
                .or_else(|| device.last_seen_at.map(|t| t.timestamp_millis())),
            version: device.version.clone(),
            capabilities: device.capabilities.clone(),
            is_execution_host: is_execution_host(device),
            is_self: device.id == cx.self_device_id,
            session_count: active.iter().filter(|c| c.device_id == device.id).count() as u32,
        })
        // Cloud's per-session machines aren't devices to pick or list; Cloud
        // is offered on its own.
        .partition(|device| {
            device
                .capabilities
                .iter()
                .any(|c| c == zeron_proto::CLOUD_SESSION_CAPABILITY)
        });
    devices.sort_by(|a, b| {
        b.is_execution_host
            .cmp(&a.is_execution_host)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    let bot_rank: HashMap<&str, usize> = prefs
        .map(|p| {
            let mut rank = HashMap::new();
            for (i, id) in p.bot_order.iter().enumerate() {
                // First mention wins, as the desktop sidebar's rank table does.
                rank.entry(id.as_str()).or_insert(i);
            }
            rank
        })
        .unwrap_or_default();
    let rank = |id: &str| bot_rank.get(id).copied().unwrap_or(usize::MAX);
    let mut bots: Vec<&zeron_proto::Bot> = state.bots.iter().collect();
    bots.sort_by(|a, b| {
        rank(&a.id)
            .cmp(&rank(&b.id))
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let bots: Vec<BotView> = bots.iter().map(|bot| BotView::from_bot(bot)).collect();

    let mut snapshot = WorkspaceSnapshot {
        revision: 0,
        computed_at_ms: now_ms,
        pins_ready: prefs.is_some(),
        synced: cx.synced,
        front: FrontPage {
            pinned,
            sections: section_views,
            recent,
        },
        projects,
        projectless,
        pull_requests,
        archived,
        devices,
        bots,
        cloud_machines,
        sessions: rows,
        children,
        content_hash: 0,
    };
    snapshot.content_hash = snapshot_hash(&snapshot);
    snapshot
}

fn snapshot_hash(s: &WorkspaceSnapshot) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let ids = |h: &mut std::collections::hash_map::DefaultHasher, rows: &[Arc<SessionRow>]| {
        rows.len().hash(h);
        for row in rows {
            row.revision.hash(h);
        }
    };
    s.pins_ready.hash(&mut h);
    s.synced.hash(&mut h);
    ids(&mut h, &s.front.pinned);
    for section in &s.front.sections {
        section.id.hash(&mut h);
        section.name.hash(&mut h);
        section.collapsed.hash(&mut h);
        ids(&mut h, &section.sessions);
    }
    ids(&mut h, &s.front.recent);
    for project in &s.projects {
        project.id.hash(&mut h);
        project.name.hash(&mut h);
        project.path.hash(&mut h);
        project.color_index.hash(&mut h);
        project.group_key.hash(&mut h);
        project.group_name.hash(&mut h);
        project.device_name.hash(&mut h);
        project.device_online.hash(&mut h);
        project.is_cloud.hash(&mut h);
        project.github_repo.hash(&mut h);
        project.git_detected.hash(&mut h);
        ids(&mut h, &project.sessions);
    }
    ids(&mut h, &s.projectless);
    ids(&mut h, &s.archived);
    for device in s.devices.iter().chain(&s.cloud_machines) {
        device.hash(&mut h);
    }
    s.bots.hash(&mut h);
    let mut all: Vec<(&String, u64)> = s.sessions.iter().map(|(k, v)| (k, v.revision)).collect();
    all.sort();
    all.hash(&mut h);
    h.finish()
}

impl Hash for DeviceView {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.id.hash(h);
        self.name.hash(h);
        self.platform.hash(h);
        self.online.hash(h);
        self.version.hash(h);
        self.capabilities.hash(h);
        self.is_execution_host.hash(h);
        self.session_count.hash(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_labels() {
        let now = 10 * 86_400_000;
        assert_eq!(relative_time_label(now - 59_000, now), "now");
        assert_eq!(relative_time_label(now + 5_000, now), "now");
        assert_eq!(relative_time_label(now - 34 * 60_000, now), "34m");
        assert_eq!(relative_time_label(now - 4 * 3_600_000 - 1, now), "4h");
        assert_eq!(relative_time_label(now - 2 * 86_400_000, now), "2d");
    }

    #[test]
    fn bots_list_with_their_handle_and_mark_their_conversation_and_threads() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
            "spaces": [],
            "bots": [
                {"id": "ada", "name": "Ada Lovelace", "deviceId": "mac",
                 "home": "/Users/wing/bots/ada",
                 "backend": {"harness": "claude-code", "model": "opus-4", "reasoning": "high"},
                 "conversationChatId": "chat-ada",
                 "createdAt": "2026-11-01T00:00:00Z"},
                {"id": "old", "name": "Retired", "deviceId": "mac",
                 "backend": {"harness": "codex"},
                 "createdAt": "2026-10-01T00:00:00Z",
                 "archivedAt": "2026-10-02T00:00:00Z"}
            ],
            "chats": [
                // The bot's own conversation.
                {"id": "chat-ada", "deviceId": "mac", "title": "Ada", "archived": false,
                 "botId": "ada", "createdAt": "2026-11-02T00:00:00Z"},
                // A thread it started: carries the id, parented by the conversation.
                {"id": "chat-work", "deviceId": "mac", "title": "Fix the parser",
                 "archived": false, "botId": "ada", "parentChatId": "chat-ada",
                 "createdAt": "2026-11-03T00:00:00Z"},
                // Another chat the person made under the bot (issue #180): its
                // own transcript, the bot's identity, no parent.
                {"id": "chat-ada-2", "deviceId": "mac", "title": "Ada 2",
                 "archived": false, "botId": "ada", "botChatKind": "chat",
                 "createdAt": "2026-11-03T12:00:00Z",
                 "lastMessageAt": "2026-11-03T13:00:00Z"},
                // A person's own chat.
                {"id": "chat-mine", "deviceId": "mac", "title": "Mine", "archived": false,
                 "createdAt": "2026-11-04T00:00:00Z"}
            ],
            "sessions": []
        }))
        .unwrap();
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        // Creation order, with the handle derived (never stored).
        let bots: Vec<(&str, &str)> = snapshot
            .bots
            .iter()
            .map(|b| (b.id.as_str(), b.handle.as_str()))
            .collect();
        assert_eq!(bots, [("old", "retired"), ("ada", "ada-lovelace")]);
        let ada = snapshot.bot("ada").unwrap();
        assert_eq!(ada.home.as_deref(), Some("/Users/wing/bots/ada"));
        assert_eq!(ada.conversation_chat_id.as_deref(), Some("chat-ada"));
        assert_eq!(ada.harness, "claude-code");
        assert_eq!(ada.model.as_deref(), Some("opus-4"));
        assert_eq!(ada.reasoning.as_deref(), Some("high"));
        assert!(!ada.archived);
        assert!(snapshot.bot("old").unwrap().archived, "archivedAt reads as archived");

        let conversation = snapshot.session("chat-ada").unwrap();
        assert_eq!(conversation.bot_id.as_deref(), Some("ada"));
        assert!(conversation.is_bot_conversation);
        assert!(conversation.is_bot_user_chat);
        assert!(!conversation.is_bot_child_thread);
        assert!(conversation.empty, "no lastMessageAt reads as nothing said yet");

        // A second chat of the same bot is a user-facing chat, not a thread —
        // and it is not the main conversation.
        let second = snapshot.session("chat-ada-2").unwrap();
        assert_eq!(second.bot_id.as_deref(), Some("ada"));
        assert!(second.is_bot_user_chat);
        assert!(!second.is_bot_conversation);
        assert!(!second.is_bot_child_thread);
        assert!(!second.empty, "a chat with a message is not empty");

        let thread = snapshot.session("chat-work").unwrap();
        assert_eq!(thread.bot_id.as_deref(), Some("ada"));
        assert!(thread.is_bot_child_thread, "a bot's child thread is classified by metadata");
        assert!(!thread.is_bot_conversation && !thread.is_bot_user_chat);
        assert_eq!(thread.parent_chat_id.as_deref(), Some("chat-ada"));

        let mine = snapshot.session("chat-mine").unwrap();
        assert_eq!(mine.bot_id, None);
        assert!(!mine.is_bot_conversation && !mine.is_bot_child_thread);
        assert!(
            mine.is_plain_session,
            "a chat with no bot is a plain workspace session"
        );
        assert!(!conversation.is_plain_session);
        assert!(!second.is_plain_session);
        assert!(!thread.is_plain_session);

        // The Dashboard's conversations: the main conversation first, then the
        // chats made after it in the order they were made, and never a thread
        // the bot started (issue #496).
        let conversations: Vec<String> = snapshot
            .bot_conversations("ada")
            .iter()
            .map(|row| row.id.clone())
            .collect();
        assert_eq!(conversations, ["chat-ada", "chat-ada-2"]);
        assert!(snapshot.bot_conversations("nobody").is_empty());
    }

    #[test]
    fn bots_follow_the_shared_manual_order_then_registry_order() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [],
            "spaces": [],
            "bots": [
                {"id": "ada", "name": "Ada", "deviceId": "mac",
                 "backend": {"harness": "claude-code"},
                 "createdAt": "2026-11-01T00:00:00Z"},
                {"id": "bo", "name": "Bo", "deviceId": "mac",
                 "backend": {"harness": "claude-code"},
                 "createdAt": "2026-11-02T00:00:00Z"},
                {"id": "cy", "name": "Cy", "deviceId": "mac",
                 "backend": {"harness": "claude-code"},
                 "createdAt": "2026-11-03T00:00:00Z"}
            ],
            "chats": [],
            "sessions": []
        }))
        .unwrap();
        let prefs = SidebarPreferences {
            pinned_session_ids: vec![],
            sections: vec![],
            bot_order: vec!["cy".into(), "ada".into(), "missing".into()],
        };
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            Some(&prefs),
            &DeriveContext {
                self_device_id: "phone",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let ids: Vec<&str> = snapshot.bots.iter().map(|bot| bot.id.as_str()).collect();
        assert_eq!(ids, ["cy", "ada", "bo"]);
    }

    #[test]
    fn duplicate_bot_order_entries_keep_the_first_rank() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [],
            "spaces": [],
            "bots": [
                {"id": "ada", "name": "Ada", "deviceId": "mac",
                 "backend": {"harness": "claude-code"},
                 "createdAt": "2026-11-01T00:00:00Z"},
                {"id": "bo", "name": "Bo", "deviceId": "mac",
                 "backend": {"harness": "claude-code"},
                 "createdAt": "2026-11-02T00:00:00Z"}
            ],
            "chats": [],
            "sessions": []
        }))
        .unwrap();
        let prefs = SidebarPreferences {
            pinned_session_ids: vec![],
            sections: vec![],
            bot_order: vec!["bo".into(), "ada".into(), "bo".into()],
        };
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            Some(&prefs),
            &DeriveContext {
                self_device_id: "phone",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let ids: Vec<&str> = snapshot.bots.iter().map(|bot| bot.id.as_str()).collect();
        assert_eq!(ids, ["bo", "ada"]);
    }

    #[test]
    fn a_chat_with_a_dangling_space_id_is_hidden_from_active_lists() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
            "spaces": [
                {"id": "pond", "deviceId": "mac", "path": "/Users/wing/pond",
                 "createdAt": "2026-11-01T00:00:00Z"}
            ],
            "chats": [
                {"id": "in-pond", "deviceId": "mac", "spaceId": "pond",
                 "title": "In pond", "archived": false,
                 "createdAt": "2026-11-02T00:00:00Z"},
                // A row synced after its project was deleted: still a chat row,
                // but no active list may render it under a missing project.
                {"id": "dangling", "deviceId": "mac", "spaceId": "gone-space",
                 "title": "Dangling", "archived": false,
                 "createdAt": "2026-11-03T00:00:00Z"},
                {"id": "free", "deviceId": "mac", "title": "Free", "archived": false,
                 "createdAt": "2026-11-04T00:00:00Z"}
            ],
            "sessions": []
        }))
        .unwrap();
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "mac",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let listed = |rows: &[Arc<SessionRow>]| -> Vec<String> {
            rows.iter().map(|row| row.id.clone()).collect()
        };
        assert_eq!(listed(&snapshot.front.recent), vec!["free", "in-pond"]);
        assert!(snapshot.front.pinned.is_empty());
        assert!(snapshot.front.sections.is_empty());
        assert_eq!(snapshot.projects.len(), 1);
        assert_eq!(listed(&snapshot.projects[0].sessions), vec!["in-pond"]);
        assert_eq!(listed(&snapshot.projectless), vec!["free"]);
        assert!(listed(&snapshot.archived).is_empty());
        assert!(
            !snapshot.sessions["dangling"]
                .project
                .as_ref()
                .is_some_and(|project| project.id == "gone-space"),
            "a missing project is never resolved as a project"
        );
    }

    #[test]
    fn cloud_projects_and_sessions_read_as_cloud_and_its_machines_arent_devices() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [
                {"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null},
                {"id": "cloud-s1", "name": "Cloud session", "platform": "linux",
                 "lastSeenAt": null, "capabilities": ["cloud-session"]}
            ],
            "spaces": [
                {"id": "web", "deviceId": "cloud-acct", "path": "/home/user/web",
                 "githubRepo": "acme/web", "gitDetected": true,
                 "createdAt": "2026-10-19T12:00:00Z"}
            ],
            "chats": [
                {"id": "c", "deviceId": "cloud-s1", "spaceId": "web", "archived": false,
                 "createdAt": "2026-10-19T12:00:00Z"}
            ],
            "sessions": []
        }))
        .unwrap();
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let project = &snapshot.projects[0];
        assert!(project.is_cloud && project.device_online);
        assert_eq!(project.device_name.as_deref(), Some("Cloud"));
        let row = &project.sessions[0];
        assert!(
            row.is_cloud && row.device_online,
            "a send wakes the machine"
        );
        assert_eq!(row.device_name.as_deref(), Some("Cloud"));
        let devices: Vec<&str> = snapshot.devices.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(devices, ["mac"]);
        // Unlisted, but its chats still read what it can do.
        let machine = snapshot.device("cloud-s1").expect("a Cloud machine is still found by id");
        assert_eq!(machine.capabilities, ["cloud-session"]);
    }

    #[test]
    fn delegated_chats_join_the_spawns_with_where_and_what_they_run_on() {
        use crate::subagents::{SubagentOrigin, SubagentState, all_subagents};
        use zeron_proto::{ChildKind, Session, SessionStatus, SessionWaiting, WaitingKind, WaitingOn};
        let now = chrono::Utc::now();
        let chat = |id: &str, device: &str, parent: Option<&str>, kind: Option<ChildKind>| -> zeron_proto::Chat {
            serde_json::from_value(serde_json::json!({
                "id": id, "deviceId": device, "title": id, "archived": false,
                "parentChatId": parent, "childKind": kind, "createdAt": now,
                "config": { "harness": "codex", "model": "gpt-5", "reasoning": null, "sandbox": "workspace-write" },
            }))
            .unwrap()
        };
        let session = |id: &str, device: &str, status: SessionStatus, waiting| Session {
            last_turn_outcome: None,
            terminal_activity: None,
            last_completed_turn: None,
            chat_id: id.into(),
            device_id: device.into(),
            status,
            started_at: Some(now),
            updated_at: now,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting,
            blocked_on_wait: false,
        };
        let device = |id: &str, name: &str| -> zeron_proto::Device {
            serde_json::from_value(serde_json::json!({ "id": id, "name": name, "platform": "macos" })).unwrap()
        };
        let mut waits_on = WaitingOn::runtime("t1", WaitingKind::SubagentChat, "Fix the parser");
        waits_on.device_id = Some("mini".into());
        waits_on.harness = Some(zeron_proto::HarnessId::Codex);
        let state = WorkspaceState {
            chats: vec![
                chat("parent", "mac", None, None),
                chat("work", "mini", Some("parent"), Some(ChildKind::Subagent)),
                chat("side", "mac", Some("parent"), Some(ChildKind::Side)),
            ],
            devices: vec![device("mac", "MacBook"), device("mini", "Mac mini")],
            sessions: vec![
                session(
                    "parent",
                    "mac",
                    SessionStatus::Idle,
                    Some(SessionWaiting { since: now, on: vec![waits_on] }),
                ),
                session("work", "mini", SessionStatus::Working, None),
            ],
            spaces: Vec::new(),
            bots: Vec::new(),
        };
        let derive = |state: &WorkspaceState| {
            super::derive(
                state,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let snapshot = derive(&state);
        let row = snapshot.session("parent").unwrap();
        assert_eq!(row.indicator, ChatIndicator::Waiting);
        assert_eq!(row.waiting_on, ["Codex · Mac mini · Fix the parser"]);
        let listed = all_subagents(&[], "parent", &snapshot);
        assert_eq!(listed.len(), 1, "the person's side chat isn't one");
        assert_eq!(listed[0].state, SubagentState::Running);
        assert_eq!(
            listed[0].origin,
            SubagentOrigin::Delegated {
                chat_id: "work".into(),
                device_id: "mini".into(),
                device_name: Some("Mac mini".into()),
                harness: Some("codex".into()),
                asks: false,
            }
        );
        // It asks the person: its parent, waiting, says so.
        let mut state = state;
        state.sessions[1].status = SessionStatus::AwaitingInput;
        let snapshot = derive(&state);
        assert_eq!(snapshot.session("parent").unwrap().indicator, ChatIndicator::AwaitingInput);
        // At work, it's its own to look at first.
        state.sessions[0].status = SessionStatus::Working;
        state.sessions[0].waiting = None;
        let snapshot = derive(&state);
        assert_eq!(snapshot.session("parent").unwrap().indicator, ChatIndicator::Working);
        // Blocked on another chat mid-turn: Waiting, its turn running.
        state.sessions[0].blocked_on_wait = true;
        state.sessions[1].status = SessionStatus::Working;
        let snapshot = derive(&state);
        let row = snapshot.session("parent").unwrap();
        assert_eq!(row.indicator, ChatIndicator::Waiting);
        assert!(row.waiting_on.is_empty() && row.waiting_since_ms.is_some());
    }

    #[test]
    fn rows_carry_unread_count_and_fresh_running_subagents() {
        let now = "2026-12-16T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let fresh = now - chrono::Duration::seconds(10);
        let stale = now - chrono::Duration::milliseconds(
            zeron_proto::view::THREAD_COUNT_GRACE_MS + 1,
        );
        let state = |updated_at: DateTime<Utc>| -> WorkspaceState {
            serde_json::from_value(serde_json::json!({
                "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
                "spaces": [],
                "chats": [
                    {"id": "chat-1", "deviceId": "mac", "title": "Work", "archived": false,
                     "createdAt": "2026-12-15T00:00:00Z",
                     "lastMessageAt": "2026-12-15T01:00:00Z",
                     "lastSeenAt": "2026-12-15T02:00:00Z", "unreadCount": 3}
                ],
                "sessions": [
                    {"chatId": "chat-1", "deviceId": "mac", "status": "working",
                     "startedAt": updated_at, "updatedAt": updated_at, "runningSubagents": 2}
                ]
            }))
            .unwrap()
        };
        let derive = |state: &WorkspaceState| {
            super::derive(
                state,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let snapshot = derive(&state(fresh));
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(row.unread_count, 3);
        assert!(
            row.unseen,
            "unread replies keep the row unseen even when lastSeenAt is newer than lastMessageAt"
        );
        assert_eq!(row.running_subagents, 2);

        // A session row past the last-known grace counts none.
        let snapshot = derive(&state(stale));
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(
            row.unread_count, 3,
            "unread is the engine's persisted count"
        );
        assert_eq!(row.running_subagents, 0);
    }

    #[test]
    fn rows_count_working_side_chats_below_them_at_any_depth() {
        let now = "2026-12-16T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let fresh = now - chrono::Duration::seconds(10);
        let stale = now - chrono::Duration::milliseconds(
            zeron_proto::view::THREAD_COUNT_GRACE_MS + 1,
        );
        let at = |t: DateTime<Utc>| t.to_rfc3339();
        // chat-1 runs 2 subagents of its own and has side chats under it:
        // one working (with a working grandchild under it), one idle, and
        // one whose working row is past even the last-known grace. As the
        // desktop sidebar sums them (`sidebar.luau`), the row reads 2 + 2.
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
            "spaces": [],
            "chats": [
                {"id": "chat-1", "deviceId": "mac", "title": "Work", "archived": false,
                 "createdAt": "2026-12-15T00:00:00Z"},
                {"id": "side-1", "deviceId": "mac", "title": "Side", "archived": false,
                 "createdAt": "2026-12-15T00:00:00Z", "parentChatId": "chat-1"},
                {"id": "grand-1", "deviceId": "mac", "title": "Grand", "archived": false,
                 "createdAt": "2026-12-15T00:00:00Z", "parentChatId": "side-1"},
                {"id": "side-idle", "deviceId": "mac", "title": "Idle", "archived": false,
                 "createdAt": "2026-12-15T00:00:00Z", "parentChatId": "chat-1"},
                {"id": "side-stale", "deviceId": "mac", "title": "Stale", "archived": false,
                 "createdAt": "2026-12-15T00:00:00Z", "parentChatId": "chat-1"}
            ],
            "sessions": [
                {"chatId": "chat-1", "deviceId": "mac", "status": "working",
                 "startedAt": at(fresh), "updatedAt": at(fresh), "runningSubagents": 2},
                {"chatId": "side-1", "deviceId": "mac", "status": "working",
                 "startedAt": at(fresh), "updatedAt": at(fresh), "runningSubagents": 0},
                {"chatId": "grand-1", "deviceId": "mac", "status": "working",
                 "startedAt": at(fresh), "updatedAt": at(fresh), "runningSubagents": 0},
                {"chatId": "side-idle", "deviceId": "mac", "status": "idle",
                 "startedAt": at(fresh), "updatedAt": at(fresh), "runningSubagents": 0},
                {"chatId": "side-stale", "deviceId": "mac", "status": "working",
                 "startedAt": at(stale), "updatedAt": at(stale), "runningSubagents": 0}
            ]
        }))
        .unwrap();
        let snapshot = super::derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now,
                presence: &HashMap::new(),
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(row.running_subagents, 2);
        assert_eq!(row.working_side_chats, 2);
        assert_eq!(row.running_subagents + row.working_side_chats, 4);
        // The grandchild counts for the side chat above it too.
        assert_eq!(snapshot.session("side-1").unwrap().working_side_chats, 1);
        assert_eq!(snapshot.session("grand-1").unwrap().working_side_chats, 0);
    }

    #[test]
    fn restarted_engine_thread_counts_get_a_short_last_known_grace_then_clear() {
        let now = "2026-12-16T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let state = |age_secs: i64, status: &str, running: u32, child_status: &str| -> WorkspaceState {
            let at = (now - chrono::Duration::seconds(age_secs)).to_rfc3339();
            serde_json::from_value(serde_json::json!({
                "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
                "spaces": [],
                "chats": [
                    {"id": "chat-1", "deviceId": "mac", "title": "Work", "archived": false,
                     "createdAt": "2026-12-15T00:00:00Z"},
                    {"id": "side-1", "deviceId": "mac", "title": "Side", "archived": false,
                     "createdAt": "2026-12-15T00:00:00Z", "parentChatId": "chat-1"}
                ],
                "sessions": [
                    {"chatId": "chat-1", "deviceId": "mac", "status": status,
                     "startedAt": at, "updatedAt": at, "runningSubagents": running},
                    {"chatId": "side-1", "deviceId": "mac", "status": child_status,
                     "startedAt": at, "updatedAt": at, "runningSubagents": 0}
                ]
            }))
            .unwrap()
        };
        let derive = |state: &WorkspaceState| {
            super::derive(
                state,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        // Past the 45s live gate (an engine restart stopped the heartbeat):
        // the last-known count stays visible for a short grace.
        let snapshot = derive(&state(90, "working", 2, "working"));
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(row.running_subagents, 2);
        assert_eq!(row.working_side_chats, 1);
        assert_eq!(row.running_subagents + row.working_side_chats, 3);
        // The grace is bounded: a thread that died with its engine cannot
        // stay counted forever.
        let snapshot = derive(&state(10 * 60, "working", 2, "working"));
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(row.running_subagents, 0);
        assert_eq!(row.working_side_chats, 0);
        // A thread that actually ended does not count.
        let snapshot = derive(&state(1, "idle", 0, "idle"));
        let row = snapshot.session("chat-1").unwrap();
        assert_eq!(row.running_subagents, 0);
        assert_eq!(row.working_side_chats, 0);
    }

    #[test]
    fn send_mode_is_the_bot_over_the_device_over_the_default() {
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [{"id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null}],
            "spaces": [],
            "bots": [{
                "id": "ada", "name": "Ada", "deviceId": "mac",
                "backend": {"harness": "claude-code"},
                "conversationChatId": "chat-ada",
                "sendMode": "queue",
                "createdAt": "2026-11-01T00:00:00Z"
            }],
            "chats": [
                {"id": "chat-ada", "deviceId": "mac", "archived": false,
                 "botId": "ada", "createdAt": "2026-11-02T00:00:00Z"},
                {"id": "chat-mine", "deviceId": "mac", "archived": false,
                 "createdAt": "2026-11-04T00:00:00Z"}
            ],
            "sessions": []
        }))
        .unwrap();
        let presence = HashMap::new();
        let snapshot = derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now: Utc::now(),
                presence: &presence,
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        // The bot chose Queue: it wins over the device and the default.
        assert_eq!(snapshot.send_mode("chat-ada", None), SendMode::Queue);
        assert_eq!(
            snapshot.send_mode("chat-ada", Some(SendMode::Steer)),
            SendMode::Queue
        );
        // The person's own chat has no bot tier: the device's choice, then
        // the built-in default (Steer, issue #482).
        assert_eq!(snapshot.send_mode("chat-mine", None), SendMode::Steer);
        assert_eq!(
            snapshot.send_mode("chat-mine", Some(SendMode::Queue)),
            SendMode::Queue
        );
        assert_eq!(snapshot.send_mode("unknown", None), SendMode::Steer);
    }
    #[test]
    fn a_thread_rows_pull_request_and_ci_signals_reach_the_snapshot() {
        use zeron_proto::change_request_assessment::CiState;
        use zeron_proto::{
            ChangeRequestReviewDecision, ChangeRequestSignals, ChangeRequestState,
            ChangeRequestSummary,
        };
        let state: WorkspaceState = serde_json::from_value(serde_json::json!({
            "devices": [{ "id": "mac", "name": "Studio", "platform": "macos", "lastSeenAt": null }],
            "spaces": [],
            "chats": [
                { "id": "parent", "deviceId": "mac", "title": "Parent", "archived": false,
                  "createdAt": "2026-11-01T00:00:00Z" },
                {
                    "id": "thread", "deviceId": "mac", "title": "Thread", "archived": false,
                    "parentChatId": "parent", "botId": "ada", "childKind": "subagent",
                    "createdAt": "2026-11-01T00:00:00Z",
                    "sourceContext": {
                        "checkoutId": "co-thread", "repoRoot": "/repo",
                        "cwd": "/repo/.worktrees/thread", "branch": "zeron/thread-pr",
                        "observedAt": "2026-11-01T00:00:00Z"
                    }
                }
            ],
            "sessions": []
        }))
        .unwrap();
        let status = |ci: CiState| zeron_proto::CheckoutChangeRequestStatus {
            checkout_id: "co-thread".into(),
            device_id: "mac".into(),
            cwd: "/repo".into(),
            branch: "zeron/thread-pr".into(),
            change_request: Some(ChangeRequestSummary {
                provider: "github".into(),
                number: 787,
                title: "Thread pull request".into(),
                url: "https://github.com/acme/crosspond/pull/787".into(),
                state: ChangeRequestState::Open,
                base_ref: "main".into(),
                head_ref: "zeron/thread-pr".into(),
                head_ref_oid: String::new(),
                signals: Some(ChangeRequestSignals {
                    review_decision: ChangeRequestReviewDecision::ReviewRequired,
                    review_requested_of_viewer: Some(false),
                    ci,
                }),
            }),
            updated_at: Utc::now(),
        };
        let derive = |status: &zeron_proto::CheckoutChangeRequestStatus| {
            super::derive(
                &state,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now: Utc::now(),
                    presence: &HashMap::new(),
                    change_requests: std::slice::from_ref(status),
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let running = derive(&status(CiState::Pending));
        let row = running.session("thread").expect("the thread's row");
        let pr = row.pull_request.as_ref().expect("the thread's pull request");
        assert_eq!(pr.number, 787);
        assert_eq!(pr.signals.as_ref().map(|s| s.ci), Some(CiState::Pending));
        assert!(
            running.children("parent").iter().any(|child| child.id == "thread"),
            "the thread stays in its parent's children"
        );

        let passed = derive(&status(CiState::Passed));
        let after = passed.session("thread").expect("the thread's row");
        assert_eq!(
            after.pull_request.as_ref().and_then(|pr| pr.signals.as_ref()).map(|s| s.ci),
            Some(CiState::Passed)
        );
        assert_ne!(
            row.revision, after.revision,
            "a CI change moves the row's revision"
        );
        assert_ne!(
            running.content_hash, passed.content_hash,
            "a CI change moves the snapshot hash"
        );
    }

}
