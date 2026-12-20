//! FFI records/enums mirroring `zeron-client`'s view models, plus the
//! conversions both ways. Plain data: Swift/Kotlin get value types.
//!
//! Wire-string ids (harness `claude-code`, effort `xhigh`) stay strings so a
//! newer host's values never fail to cross the boundary.

use std::collections::HashMap;
use std::sync::Arc;

use zeron_client as zc;

// ── errors ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("not found: {message}")]
    NotFound { message: String },
    #[error("invalid argument: {message}")]
    InvalidArgument { message: String },
    /// The host device could not be reached over the relay.
    #[error("host unavailable: {message}")]
    HostUnavailable { message: String },
    #[error("not supported by the host: {message}")]
    Unsupported { message: String },
    /// The host answered with an error (bad request, git failure, …).
    #[error("host error: {message}")]
    HostError { message: String },
    #[error("network: {message}")]
    Network { message: String },
    /// Credentials rejected. Irrecoverable cases also raise `AuthExpired`.
    #[error("auth: {message}")]
    Auth { message: String },
    #[error("storage: {message}")]
    Storage { message: String },
    #[error("not implemented yet: {message}")]
    NotImplemented { message: String },
    #[error("client is shut down")]
    Closed,
    #[error("{message}")]
    Internal { message: String },
}

impl From<zc::ClientError> for CoreError {
    fn from(err: zc::ClientError) -> Self {
        use zc::ClientError as E;
        match err {
            E::NotFound(message) => CoreError::NotFound { message },
            E::InvalidArgument(message) => CoreError::InvalidArgument { message },
            E::HostUnavailable(message) => CoreError::HostUnavailable { message },
            E::Unsupported(message) => CoreError::Unsupported { message },
            E::Network(message) => CoreError::Network { message },
            E::HostError(message) => CoreError::HostError { message },
            E::Auth(message) => CoreError::Auth { message },
            E::Storage(message) => CoreError::Storage { message },
            E::NotImplemented(message) => CoreError::NotImplemented { message },
            E::Closed => CoreError::Closed,
            E::Internal(message) => CoreError::Internal { message },
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

// ── config / credentials ──────────────────────────────────────────────────

/// Static per-install configuration.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CoreConfig {
    /// Edge base URL (`auth_production_edge_url()` for prod).
    pub edge_url: String,
    /// Writable directory for registry/doc snapshots and caches, scoped by
    /// the platform to the signed-in identity (sign-out wipes it).
    pub data_dir: String,
    /// Stable device id (`ios-xxxxxxxx`), stamped on every command/queue row.
    pub device_id: String,
    /// Human name for presence/attribution ("Wing's iPhone").
    pub device_name: String,
    /// `ios` / `android`.
    pub platform: String,
    pub app_version: String,
    /// Run the relay layer (docs/design/relay-mobile.md). Off, this device sends what
    /// a shipped phone does, and holds its account's chats on stored rows.
    #[uniffi(default = false)]
    pub relay_layer: bool,
    /// A paired host's certificate pin (ADR 0038): `edge_url` is then that
    /// host's `https://host:port` and the credential is
    /// [`Credentials::Direct`]. `None` = the public edge.
    #[uniffi(default = None)]
    pub direct_fingerprint: Option<String>,
}

impl From<CoreConfig> for zc::ClientConfig {
    fn from(c: CoreConfig) -> Self {
        let direct = c
            .direct_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|pin| !pin.is_empty())
            .map(|fingerprint| zc::config::DirectLink {
                fingerprint: fingerprint.to_ascii_lowercase(),
            });
        zc::ClientConfig {
            edge_url: c.edge_url,
            data_dir: c.data_dir.into(),
            device_id: c.device_id,
            device_name: c.device_name,
            platform: c.platform,
            app_version: c.app_version,
            direct,
            relay_layer: c.relay_layer,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DemoFixture {
    /// Devices, projects, pinned + sectioned sessions, PRs in every state.
    Standard,
    /// No projects and no sessions (empty states).
    NoProjects,
    /// Only this phone — no execution hosts.
    IosOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TranscriptScale {
    Normal,
    /// 120 synthetic turns.
    Big,
    /// 600 synthetic turns.
    Huge,
    Turns {
        count: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum StreamSpeed {
    /// Word by word at 30–140ms.
    Realistic,
    /// ~4ms per word (benchmarks).
    Fast,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DemoOptions {
    pub fixture: DemoFixture,
    /// Size of the flagship chat's (`chat-veil`) transcript.
    pub transcript_scale: TranscriptScale,
    pub stream_speed: StreamSpeed,
    /// Repeat the scripted reply 12× (long streaming stress).
    pub long_reply: bool,
}

impl From<DemoOptions> for zc::DemoOptions {
    fn from(o: DemoOptions) -> Self {
        zc::DemoOptions {
            fixture: match o.fixture {
                DemoFixture::Standard => zc::DemoFixture::Standard,
                DemoFixture::NoProjects => zc::DemoFixture::NoProjects,
                DemoFixture::IosOnly => zc::DemoFixture::IosOnly,
            },
            transcript_scale: match o.transcript_scale {
                TranscriptScale::Normal => zc::TranscriptScale::Normal,
                TranscriptScale::Big => zc::TranscriptScale::Big,
                TranscriptScale::Huge => zc::TranscriptScale::Huge,
                TranscriptScale::Turns { count } => zc::TranscriptScale::Turns(count),
            },
            stream_speed: match o.stream_speed {
                StreamSpeed::Realistic => zc::StreamSpeed::Realistic,
                StreamSpeed::Fast => zc::StreamSpeed::Fast,
            },
            long_reply: o.long_reply,
        }
    }
}

/// How the client authenticates against its host.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Credentials {
    /// `AUTH_MODE=dev` edge: the bearer is `userId@orgId`.
    Dev { user_id: String, org_id: String },
    /// A paired host (ADR 0038): the bearer its pairing string carried.
    /// Static for the pairing's life — no account to refresh, no org.
    Direct { token: String },
    /// Fully offline dataset with a simulated host.
    Demo { options: DemoOptions },
}

impl From<Credentials> for zc::Credentials {
    fn from(c: Credentials) -> Self {
        match c {
            Credentials::Dev { user_id, org_id } => zc::Credentials::Dev { user_id, org_id },
            Credentials::Direct { token } => zc::Credentials::Direct { token },
            Credentials::Demo { options } => zc::Credentials::Demo(options.into()),
        }
    }
}

// ── pairing ───────────────────────────────────────────────────────────────

/// A host paired by its pairing string (ADR 0038), taken apart for the
/// platform's keychain: the URL to dial, the bearer, and the certificate pin.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairedHost {
    pub host: String,
    pub port: u16,
    /// `https://host:port` — this host's `edge_url`.
    pub url: String,
    pub token: String,
    /// Lowercase hex SHA-256 of the host's certificate.
    pub fingerprint: String,
    /// The host's machine name, when the pairing string carried one (issue
    /// #436 §4) — what the device list shows.
    pub name: Option<String>,
}

impl From<zc::PairedHost> for PairedHost {
    fn from(p: zc::PairedHost) -> Self {
        Self {
            host: p.host,
            port: p.port,
            url: p.url,
            token: p.token,
            fingerprint: p.fingerprint,
            name: p.name,
        }
    }
}

impl From<PairedHost> for zc::PairedHost {
    fn from(p: PairedHost) -> Self {
        Self {
            host: p.host,
            port: p.port,
            url: p.url,
            token: p.token,
            fingerprint: p.fingerprint,
            name: p.name,
        }
    }
}

// ── events / connectivity ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectivityState {
    /// Demo / no edge transports — hide the pill.
    Disabled,
    /// No network path (graced): sends are saved locally.
    Offline,
    /// The registry room is down (graced).
    Reconnecting,
    Connected,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Connectivity {
    pub state: ConnectivityState,
    /// Epoch ms of the next scheduled redial (countdown), if any.
    pub retry_at_ms: Option<i64>,
    /// The failure that started the current outage.
    pub last_failure: Option<String>,
    /// Open chats whose room is graced-degraded.
    pub degraded_chats: Vec<String>,
}

impl From<zc::Connectivity> for Connectivity {
    fn from(c: zc::Connectivity) -> Self {
        Self {
            state: match c.state {
                zc::ConnectivityState::Disabled => ConnectivityState::Disabled,
                zc::ConnectivityState::Offline => ConnectivityState::Offline,
                zc::ConnectivityState::Reconnecting => ConnectivityState::Reconnecting,
                zc::ConnectivityState::Connected => ConnectivityState::Connected,
            },
            retry_at_ms: c.retry_at_ms,
            last_failure: c.last_failure,
            degraded_chats: c.degraded_chats,
        }
    }
}

/// Coalesced change notification. Pull the new state after receiving one;
/// delivered on a client thread — hop to the main thread and return fast.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ClientEvent {
    /// `workspace()` advanced.
    WorkspaceChanged {
        revision: u64,
    },
    /// A session's transcript advanced (the layout engine consumes it in Rust;
    /// this is informational for the platform).
    SessionChanged {
        chat_id: String,
        revision: u64,
    },
    /// A session's `composer()` advanced.
    ComposerChanged {
        chat_id: String,
        revision: u64,
    },
    ConnectivityChanged {
        connectivity: Connectivity,
    },
}

impl From<zc::ClientEvent> for ClientEvent {
    fn from(e: zc::ClientEvent) -> Self {
        match e {
            zc::ClientEvent::WorkspaceChanged { revision } => {
                ClientEvent::WorkspaceChanged { revision }
            }
            zc::ClientEvent::SessionChanged { chat_id, revision } => {
                ClientEvent::SessionChanged { chat_id, revision }
            }
            zc::ClientEvent::ComposerChanged { chat_id, revision } => {
                ClientEvent::ComposerChanged { chat_id, revision }
            }
            zc::ClientEvent::ConnectivityChanged(c) => ClientEvent::ConnectivityChanged {
                connectivity: c.into(),
            },
        }
    }
}

// ── workspace ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ChatIndicator {
    Working,
    AwaitingInput,
    /// Its turn ended, and the agent waits on background work that will
    /// wake it: under way, never "done". Drawn as Working.
    Waiting,
    Errored,
    /// Finished but not seen yet on any device.
    Completed,
    Idle,
}

impl From<zc::ChatIndicator> for ChatIndicator {
    fn from(i: zc::ChatIndicator) -> Self {
        match i {
            zc::ChatIndicator::Working => ChatIndicator::Working,
            zc::ChatIndicator::Waiting => ChatIndicator::Waiting,
            zc::ChatIndicator::AwaitingInput => ChatIndicator::AwaitingInput,
            zc::ChatIndicator::Errored => ChatIndicator::Errored,
            zc::ChatIndicator::Completed => ChatIndicator::Completed,
            zc::ChatIndicator::Idle => ChatIndicator::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SendState {
    Sending,
    /// Durable, waiting on a degraded path.
    Queued,
    /// "Not delivered — retry".
    Failed,
}

impl From<zc::SendState> for SendState {
    fn from(s: zc::SendState) -> Self {
        match s {
            zc::SendState::Sending => SendState::Sending,
            zc::SendState::Queued => SendState::Queued,
            zc::SendState::Failed => SendState::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PullRequestState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PullRequest {
    pub provider: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PullRequestState,
    pub base_ref: String,
    pub head_ref: String,
}

impl From<&zc::ChangeRequestSummary> for PullRequest {
    fn from(p: &zc::ChangeRequestSummary) -> Self {
        Self {
            provider: p.provider.clone(),
            number: p.number,
            title: p.title.clone(),
            url: p.url.clone(),
            state: match p.state {
                zc::ChangeRequestState::Open => PullRequestState::Open,
                zc::ChangeRequestState::Merged => PullRequestState::Merged,
                zc::ChangeRequestState::Closed => PullRequestState::Closed,
            },
            base_ref: p.base_ref.clone(),
            head_ref: p.head_ref.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    /// Stable palette slot (0..PROJECT_COLOR_COUNT).
    pub color_index: u32,
}

/// One bot participant of a room (issue #917, Unit 8): what the mobile room
/// list avatars and the participant sheet read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RoomParticipant {
    pub bot_id: String,
    pub name: String,
    /// `invited`, `member`, `left` or `kicked`.
    pub status: String,
    /// Whether the participant may speak and be mentioned (`invited`/`member`).
    pub is_active: bool,
    pub invited_by: Option<String>,
    pub left_reason: Option<String>,
}

impl From<&zeron_proto::RoomParticipant> for RoomParticipant {
    fn from(p: &zeron_proto::RoomParticipant) -> Self {
        Self {
            bot_id: p.bot_id.clone(),
            name: p.name.clone(),
            status: p.status.as_str().to_owned(),
            is_active: p.is_active(),
            invited_by: p.invited_by.clone(),
            left_reason: p.left_reason.clone(),
        }
    }
}

/// One session row, as every list renders it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionRow {
    pub id: String,
    /// Content hash — equal ⇒ nothing to redraw.
    pub revision: u64,
    /// Display title ("New session" when untitled).
    pub title: String,
    pub has_title: bool,
    pub preview: Option<String>,
    /// `None` = projectless (host's home folder).
    pub project: Option<ProjectRef>,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    /// Cloud: its own Cloud machine (sessions) or Cloud alone (projects).
    pub is_cloud: bool,
    /// Wire harness id (`claude-code`).
    pub harness: Option<String>,
    pub harness_label: Option<String>,
    pub model: Option<String>,
    pub model_label: Option<String>,
    /// Wire effort (`xhigh`).
    pub reasoning: Option<String>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    /// Staleness-gated (45s) live status; an in-flight send reads Working.
    pub indicator: ChatIndicator,
    /// Host-reported status only (no local-send override).
    pub host_indicator: ChatIndicator,
    /// Run start of the live turn while Working/AwaitingInput.
    pub working_since_ms: Option<i64>,
    pub last_activity_ms: i64,
    /// `now` / `34m` / `4h` / `2d` at derive time.
    pub time_label: String,
    pub created_at_ms: i64,
    pub unseen: bool,
    /// How many of its messages the person has not read, as the host engine
    /// counted them on the chat row.
    pub unread_count: u32,
    /// Subagents of this chat streaming now (45s staleness-gated, like
    /// `indicator`).
    pub running_subagents: u32,
    /// Side chats under this chat (any depth) under way now, as the desktop
    /// sidebar counts them. The row's running total is
    /// `running_subagents + working_side_chats`.
    pub working_side_chats: u32,
    pub archived: bool,
    pub pinned: bool,
    pub section_id: Option<String>,
    pub pull_request: Option<PullRequest>,
    /// Oldest unadopted send from this device (open sessions only).
    pub send_state: Option<SendState>,
    pub parent_chat_id: Option<String>,
    /// A child its parent's agent delegated to (listed among the parent's
    /// subagents, not its side chats).
    pub delegated: bool,
    /// What it waits on while `Waiting`, a line each ("Codex · Mac mini ·
    /// Fix the parser"), first things first.
    pub waiting_on: Vec<String>,
    /// Waiting since (ms).
    pub waiting_since_ms: Option<i64>,
    /// A subagent it delegated to asks the person something (its row's
    /// `indicator` reads `AwaitingInput` for it).
    pub child_asks: bool,
    /// 2 = chat2; 1 = legacy (not dialable).
    pub room_gen: u32,
    /// Asleep until then (ms; the Activity view's Asleep). `None` when
    /// awake or woken.
    pub sleep_until_ms: Option<i64>,
    /// Woke from sleep then (ms) and not seen since.
    pub woke_at_ms: Option<i64>,
    /// Waiting on a background process its agent said it waits on: the
    /// person may stop waiting (`CoreClient::stop_waiting`).
    pub waits_on_process: bool,
    /// The bot whose conversation this chat is, or whose thread it is
    /// (synced `Chat::botId`). `None` on every chat a person started — group
    /// rows by this, never by parsing titles or handles out of prose.
    pub bot_id: Option<String>,
    /// A plain workspace session (`bot_id = None`, ADR 0089): only its
    /// workspace and `ChatConfig`, with no bot home, memory or role.
    pub is_plain_session: bool,
    /// This row is a bot's one main conversation (the default address for
    /// automations, notifications and unattributed work).
    pub is_bot_conversation: bool,
    /// This row is one of the chats the person talks to the bot in: its main
    /// conversation, or another chat made under it (issue #180). Group these
    /// under the bot, main conversation first.
    pub is_bot_user_chat: bool,
    /// This row is a thread the bot started (a child chat of its
    /// conversation). Its ledger row — status, brief, result — is device-local
    /// host state: read it with `CoreClient::list_bot_threads`, not from here.
    pub is_bot_child_thread: bool,
    /// Nothing has been said in it yet (no `lastMessageAt`): the chat a bot's
    /// `+` reopens instead of making another empty one (ADR 0044, issue #212).
    pub empty: bool,
    /// The room's bot participants (issue #917): explicit rows, or the legacy
    /// `bot_id` read as its one member.
    pub participants: Vec<RoomParticipant>,
    /// A top-level room (not a side chat, subagent or bot thread).
    pub is_room: bool,
}

impl From<&zc::SessionRow> for SessionRow {
    fn from(r: &zc::SessionRow) -> Self {
        Self {
            id: r.id.clone(),
            revision: r.revision,
            title: r.title.clone(),
            has_title: r.has_title,
            preview: r.preview.clone(),
            project: r.project.as_ref().map(|p| ProjectRef {
                id: p.id.clone(),
                name: p.name.clone(),
                color_index: p.color_index,
            }),
            device_id: r.device_id.clone(),
            device_name: r.device_name.clone(),
            device_online: r.device_online,
            is_cloud: r.is_cloud,
            harness: r.harness.clone(),
            harness_label: r.harness_label.clone(),
            model: r.model.clone(),
            model_label: r.model_label.clone(),
            reasoning: r.reasoning.clone(),
            branch: r.branch.clone(),
            cwd: r.cwd.clone(),
            indicator: r.indicator.into(),
            host_indicator: r.host_indicator.into(),
            working_since_ms: r.working_since_ms,
            last_activity_ms: r.last_activity_ms,
            time_label: r.time_label.clone(),
            created_at_ms: r.created_at_ms,
            unseen: r.unseen,
            unread_count: r.unread_count,
            running_subagents: r.running_subagents,
            working_side_chats: r.working_side_chats,
            archived: r.archived,
            pinned: r.pinned,
            section_id: r.section_id.clone(),
            pull_request: r.pull_request.as_ref().map(PullRequest::from),
            send_state: r.send_state.map(Into::into),
            parent_chat_id: r.parent_chat_id.clone(),
            delegated: r.delegated,
            waiting_on: r.waiting_on.clone(),
            waiting_since_ms: r.waiting_since_ms,
            child_asks: r.child_asks,
            room_gen: r.room_gen,
            sleep_until_ms: r.sleep_until_ms,
            woke_at_ms: r.woke_at_ms,
            waits_on_process: r.waits_on_process,
            bot_id: r.bot_id.clone(),
            is_plain_session: r.is_plain_session,
            is_bot_conversation: r.is_bot_conversation,
            is_bot_user_chat: r.is_bot_user_chat,
            is_bot_child_thread: r.is_bot_child_thread,
            empty: r.empty,
            participants: r.participants.iter().map(RoomParticipant::from).collect(),
            is_room: r.is_room,
        }
    }
}

pub(crate) fn rows(rows: &[Arc<zc::SessionRow>]) -> Vec<SessionRow> {
    rows.iter().map(|r| SessionRow::from(&**r)).collect()
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SectionView {
    pub id: String,
    pub name: String,
    pub collapsed: bool,
    /// Recency order (pinned sessions excluded).
    pub sessions: Vec<SessionRow>,
}

/// The Threads page — the desktop sidebar order.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FrontPage {
    /// Shared manual pin order.
    pub pinned: Vec<SessionRow>,
    /// User sections ("folders"), each in recency order.
    pub sections: Vec<SectionView>,
    /// Everything else, by recency.
    pub recent: Vec<SessionRow>,
}

impl From<&zc::FrontPage> for FrontPage {
    fn from(f: &zc::FrontPage) -> Self {
        Self {
            pinned: rows(&f.pinned),
            sections: f
                .sections
                .iter()
                .map(|s| SectionView {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    collapsed: s.collapsed,
                    sessions: rows(&s.sessions),
                })
                .collect(),
            recent: rows(&f.recent),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub color_index: u32,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    /// Cloud: its own Cloud machine (sessions) or Cloud alone (projects).
    pub is_cloud: bool,
    /// `owner/name`, when the project has a GitHub repository.
    pub github_repo: Option<String>,
    pub git_detected: bool,
    pub created_at_ms: i64,
    /// Shared by every checkout of one repository, on any device.
    pub group_key: String,
    /// The repository group's name, shared like `color_index`.
    pub group_name: String,
    /// Most urgent indicator among its active sessions.
    pub indicator: ChatIndicator,
    pub unseen_count: u32,
    /// Active sessions, recency order.
    pub sessions: Vec<SessionRow>,
}

impl From<&zc::ProjectView> for ProjectView {
    fn from(p: &zc::ProjectView) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            path: p.path.clone(),
            color_index: p.color_index,
            device_id: p.device_id.clone(),
            device_name: p.device_name.clone(),
            device_online: p.device_online,
            is_cloud: p.is_cloud,
            github_repo: p.github_repo.clone(),
            git_detected: p.git_detected,
            created_at_ms: p.created_at_ms,
            group_key: p.group_key.clone(),
            group_name: p.group_name.clone(),
            indicator: p.indicator.into(),
            unseen_count: p.unseen_count,
            sessions: rows(&p.sessions),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PullRequestGroups {
    pub open: Vec<SessionRow>,
    pub merged: Vec<SessionRow>,
    pub closed: Vec<SessionRow>,
}

impl From<&zc::PullRequestGroups> for PullRequestGroups {
    fn from(p: &zc::PullRequestGroups) -> Self {
        Self {
            open: rows(&p.open),
            merged: rows(&p.merged),
            closed: rows(&p.closed),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    pub is_self: bool,
    pub session_count: u32,
}

impl From<&zc::DeviceView> for DeviceView {
    fn from(d: &zc::DeviceView) -> Self {
        Self {
            id: d.id.clone(),
            name: d.name.clone(),
            platform: d.platform.clone(),
            online: d.online,
            last_seen_ms: d.last_seen_ms,
            version: d.version.clone(),
            capabilities: d.capabilities.clone(),
            is_execution_host: d.is_execution_host,
            is_self: d.is_self,
            session_count: d.session_count,
        }
    }
}

/// Everything the workspace screens render.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WorkspaceSnapshot {
    pub revision: u64,
    pub computed_at_ms: i64,
    /// Pin/section edits allowed (sidebar prefs known).
    pub pins_ready: bool,
    /// The registry reached this device at least once (or demo).
    pub synced: bool,
    pub front: FrontPage,
    /// Creation order.
    pub projects: Vec<ProjectView>,
    /// Active sessions without a project.
    pub projectless: Vec<SessionRow>,
    pub pull_requests: PullRequestGroups,
    pub archived: Vec<SessionRow>,
    pub devices: Vec<DeviceView>,
    /// The account's persistent bots, in the desktop sidebar's shared order
    /// (manual order, then registry order): who the app lists, and the
    /// `@handle` each answers to.
    pub bots: Vec<BotSummary>,
}

impl From<&zc::WorkspaceSnapshot> for WorkspaceSnapshot {
    fn from(w: &zc::WorkspaceSnapshot) -> Self {
        Self {
            revision: w.revision,
            computed_at_ms: w.computed_at_ms,
            pins_ready: w.pins_ready,
            synced: w.synced,
            front: (&w.front).into(),
            projects: w.projects.iter().map(Into::into).collect(),
            projectless: rows(&w.projectless),
            pull_requests: (&w.pull_requests).into(),
            archived: rows(&w.archived),
            devices: w.devices.iter().map(Into::into).collect(),
            bots: w.bots.iter().map(Into::into).collect(),
        }
    }
}

// ── bots / host ledgers ───────────────────────────────────────────────────
//
// Both halves of the bot surface meet here. A bot itself (its identity, home
// and conversation) is a *registry* row: it arrives with the workspace sync
// like a chat, and this is what the workspace snapshot carries.
//
// Everything else a bot owns — its child threads, tasks, automations, the
// waits it holds, its workflow runs — is **device-local host state**, kept by
// the engine that runs the bot and never synced. The app reads those through
// the typed host calls on `CoreClient` (`list_bot_threads`, `list_tasks`, …),
// which decode the host's own rows. They are not folded into `SessionRow`:
// a synced row must not start telling a device-local story.
//
// Refresh model for the MVP (no realtime ledger stream):
// - bots and chat rows move with `workspace()`/`workspace_revision()` (sync);
// - ledgers are fetched when a bot conversation opens, when the app comes to
//   the foreground (`on_foreground`), after a mutation this app made, and when
//   the observed chat revision changes. A pull is cheap and idempotent, so a
//   redundant fetch costs less than a stale row.

/// One persistent bot, as the app lists and labels it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotSummary {
    pub bot_id: String,
    pub name: String,
    /// The `@handle` a mention resolves through (derived from the name, never
    /// stored) — type `@` + this to address the bot.
    pub handle: String,
    /// The device that holds the bot's home and runs its turns.
    pub device_id: String,
    /// Absolute path of the home on `device_id`; `None` on a row whose home has
    /// not been made on this device yet.
    pub home_path: Option<String>,
    /// The bot's one persistent conversation; `None` until it has been made
    /// (`open_bot_conversation` makes it).
    pub conversation_chat_id: Option<String>,
    /// Wire harness id (`claude-code`) its turns run on.
    pub harness: String,
    pub model: Option<String>,
    /// Wire effort (`xhigh`).
    pub reasoning: Option<String>,
    /// A short profile description / specialty (issue #917).
    pub description: Option<String>,
    /// It steps aside: its conversation keeps working, its turns run without
    /// its identity, instructions or memory.
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: Option<i64>,
}

impl From<&zc::BotView> for BotSummary {
    fn from(b: &zc::BotView) -> Self {
        Self {
            bot_id: b.id.clone(),
            name: b.name.clone(),
            handle: b.handle.clone(),
            device_id: b.device_id.clone(),
            home_path: b.home.clone(),
            conversation_chat_id: b.conversation_chat_id.clone(),
            harness: b.harness.clone(),
            model: b.model.clone(),
            reasoning: b.reasoning.clone(),
            description: b.description.clone(),
            archived: b.archived,
            created_at_ms: b.created_at_ms,
            updated_at_ms: b.updated_at_ms,
        }
    }
}

/// Where a bot's device-local ledgers are read from, resolved from the synced
/// registry row: the app asks the device that runs the bot, and scopes the
/// ledger calls by the bot's conversation.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotLedgerScope {
    pub bot_id: String,
    /// The device whose engine holds the ledger (the bot's own; never the
    /// phone's).
    pub device_id: String,
    /// The bot's persistent conversation — the `chat_id` the ledger calls
    /// scope by, and the chat whose revision triggers a re-pull.
    pub chat_id: Option<String>,
}

impl From<&zc::BotView> for BotLedgerScope {
    fn from(b: &zc::BotView) -> Self {
        Self {
            bot_id: b.id.clone(),
            device_id: b.device_id.clone(),
            chat_id: b.conversation_chat_id.clone(),
        }
    }
}

/// `open_bot_conversation`'s answer: the bot's one persistent conversation,
/// made on the host if this call found none.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotConversation {
    pub chat_id: String,
    /// This call made it (rather than finding it already there).
    pub created: bool,
}

impl From<zc::BotConversation> for BotConversation {
    fn from(c: zc::BotConversation) -> Self {
        Self {
            chat_id: c.chat_id,
            created: c.created,
        }
    }
}

/// One of a bot's conversations, as the Bot Dashboard lists them (issue
/// #425, #496): a chat the person talks to the bot in — its main conversation
/// or another made with `newBotConversation` — read from the synced chat row.
/// Execution threads the bot started are not conversations; those come from
/// the host's `listBotThreads` ledger instead.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotConversationSummary {
    pub chat_id: String,
    pub bot_id: String,
    pub title: String,
    /// The row carries a name (not the bot's placeholder).
    pub has_title: bool,
    /// The bot's one main conversation — the default address for automations,
    /// notifications and work that names no chat. Listed first, never more
    /// than once.
    pub is_main_conversation: bool,
    /// Put away by the person: kept in the list so it is found, and shown as
    /// archived rather than dropped.
    pub archived: bool,
    /// Its live status, as the synced row reports it.
    pub indicator: ChatIndicator,
    pub unseen: bool,
    pub last_activity_ms: i64,
    /// `now` / `34m` / `4h` / `2d` at derive time.
    pub time_label: String,
    /// The device whose engine runs its turns.
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    /// Wire harness id (`claude-code`).
    pub harness: Option<String>,
    pub model: Option<String>,
    pub created_at_ms: i64,
    /// Nothing has been said in it yet (no `lastMessageAt`), as on the
    /// Dashboard: hidden from the list and reused by the `+` (ADR 0044).
    pub empty: bool,
}

impl BotConversationSummary {
    /// The row as the Dashboard lists it; `main_chat_id` is the bot's
    /// `conversation_chat_id`, so a row's place in the list never comes from
    /// parsing its title.
    pub fn of(row: &zc::SessionRow, main_chat_id: Option<&str>) -> Self {
        Self {
            chat_id: row.id.clone(),
            bot_id: row.bot_id.clone().unwrap_or_default(),
            title: row.title.clone(),
            has_title: row.has_title,
            is_main_conversation: main_chat_id == Some(row.id.as_str()),
            archived: row.archived,
            indicator: row.indicator.into(),
            unseen: row.unseen,
            last_activity_ms: row.last_activity_ms,
            time_label: row.time_label.clone(),
            device_id: row.device_id.clone(),
            device_name: row.device_name.clone(),
            device_online: row.device_online,
            harness: row.harness.clone(),
            model: row.model.clone(),
            created_at_ms: row.created_at_ms,
            empty: row.empty,
        }
    }
}

/// A thread a bot started (host ledger row: `list_bot_threads`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotThreadSummary {
    pub thread_id: String,
    pub bot_id: String,
    /// The bot's conversation, where the result turn lands.
    pub parent_chat_id: String,
    /// The turn of that conversation that started it.
    pub parent_turn_id: String,
    /// The child chat — the thread itself (an ordinary `SessionRow`).
    pub child_chat_id: String,
    pub device_id: String,
    pub title: String,
    pub brief: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    /// The linked project it worked in; `None` = the bot's home.
    pub workspace: Option<BotThreadWorkspace>,
    /// Wire status: `queued`, `running`, `awaitingInput`, `completed`,
    /// `failed`, `cancelled`.
    pub status: String,
    pub created_at_ms: i64,
    pub settled_at_ms: Option<i64>,
    /// The turn queued for the result, once it was.
    pub result_turn_id: Option<String>,
    /// Where the transcript draws this thread's chip, when that is not the
    /// parent turn above (issue #352). Absent reads as the spawn's own place.
    pub chip_chat_id: Option<String>,
    pub chip_turn_id: Option<String>,
    /// The subbot this thread runs as, when one more specific than the bot's
    /// default worker was named at birth.
    pub subbot_id: Option<String>,
    /// Wire effort (`xhigh`), when the thread was given its own.
    pub reasoning: Option<String>,
    /// The message id of the turn the child was started with.
    pub message_id: String,
    /// When the row last moved.
    pub updated_at_ms: Option<i64>,
}

/// The checkout a bot thread ran in, as its row recorded it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotThreadWorkspace {
    pub space_id: String,
    pub name: String,
    pub path: Option<String>,
}

impl From<&zc::BotThreadSummary> for BotThreadSummary {
    fn from(t: &zc::BotThreadSummary) -> Self {
        Self {
            thread_id: t.thread_id.clone(),
            bot_id: t.bot_id.clone(),
            parent_chat_id: t.parent_chat_id.clone(),
            parent_turn_id: t.parent_turn_id.clone(),
            child_chat_id: t.child_chat_id.clone(),
            device_id: t.device_id.clone(),
            title: t.title.clone(),
            brief: t.brief.clone(),
            harness: t.harness.clone(),
            model: t.model.clone(),
            workspace: t.workspace.as_ref().map(|w| BotThreadWorkspace {
                space_id: w.space_id.clone(),
                name: w.name.clone(),
                path: w.path.clone(),
            }),
            status: t.status.clone(),
            created_at_ms: t.created_at.timestamp_millis(),
            settled_at_ms: t.settled_at.map(|at| at.timestamp_millis()),
            result_turn_id: t.result_turn_id.clone(),
            chip_chat_id: t.chip_chat_id.clone(),
            chip_turn_id: t.chip_turn_id.clone(),
            subbot_id: t.subbot_id.clone(),
            reasoning: t.reasoning.clone(),
            message_id: t.message_id.clone(),
            updated_at_ms: t.updated_at.map(|at| at.timestamp_millis()),
        }
    }
}

/// One unit of work a bot holds (host ledger row: `list_tasks`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaskSummary {
    pub task_id: String,
    pub bot_id: String,
    /// The bot's conversation the task belongs to.
    pub parent_chat_id: String,
    pub parent_turn_id: Option<String>,
    pub title: String,
    /// Wire status: `open`, `inProgress`, `waitingUser`, `done`, `cancelled`.
    pub status: String,
    /// Still owed (the host's own reading of the status).
    pub open: bool,
    /// The bundled workflow it walks (`development`), when one is attached.
    pub workflow: Option<String>,
    /// The stage its run is in, when a workflow is attached.
    pub stage: Option<String>,
    pub threads: Vec<TaskThread>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub closed_at_ms: Option<i64>,
}

/// One thread a task holds.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaskThread {
    pub thread_id: String,
    pub chat_id: String,
    pub added_at_ms: i64,
}

impl From<&zc::TaskSummary> for TaskSummary {
    fn from(t: &zc::TaskSummary) -> Self {
        Self {
            task_id: t.task_id.clone(),
            bot_id: t.bot_id.clone(),
            parent_chat_id: t.parent_chat_id.clone(),
            parent_turn_id: t.parent_turn_id.clone(),
            title: t.title.clone(),
            status: t.status.clone(),
            open: t.open,
            workflow: t.workflow.clone(),
            stage: t.stage.clone(),
            threads: t
                .threads
                .iter()
                .map(|thread| TaskThread {
                    thread_id: thread.thread_id.clone(),
                    chat_id: thread.chat_id.clone(),
                    added_at_ms: thread.added_at.timestamp_millis(),
                })
                .collect(),
            created_at_ms: t.created_at.timestamp_millis(),
            updated_at_ms: t.updated_at.timestamp_millis(),
            closed_at_ms: t.closed_at.map(|at| at.timestamp_millis()),
        }
    }
}

/// A standing wiring that wakes a bot (host ledger row: `list_automations`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AutomationSummary {
    pub automation_id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    /// The trigger in one line ("every day 7:00 (Asia/Tokyo)").
    pub trigger_text: Option<String>,
    /// Wire status: `active`, `paused`, `held` (the person is away),
    /// `blocked` (a restart has not settled).
    pub status: Option<String>,
    /// The device whose engine fires it.
    pub device_id: String,
    /// Paused by the person: kept, and firing nothing.
    pub paused: bool,
    pub next_due_at_ms: Option<i64>,
    pub last_fired_at_ms: Option<i64>,
    pub last_success_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl From<&zc::AutomationSummary> for AutomationSummary {
    fn from(a: &zc::AutomationSummary) -> Self {
        Self {
            automation_id: a.id.clone(),
            bot_id: a.bot_id.clone(),
            name: a.name.clone(),
            prompt: a.prompt.clone(),
            trigger_text: a.trigger_text.clone(),
            status: a.status.clone(),
            device_id: a.device_id.clone(),
            paused: a.paused,
            next_due_at_ms: a.next_due_at.map(|at| at.timestamp_millis()),
            last_fired_at_ms: a.last_fired_at.map(|at| at.timestamp_millis()),
            last_success_at_ms: a.last_success_at.map(|at| at.timestamp_millis()),
            created_at_ms: a.created_at.timestamp_millis(),
            updated_at_ms: a.updated_at.timestamp_millis(),
        }
    }
}

/// One execution of an automation (host ledger row: `list_automation_runs`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AutomationRunSummary {
    pub run_id: String,
    pub automation_id: String,
    pub bot_id: String,
    /// The bot's conversation the run belongs to.
    pub chat_id: String,
    /// Wire status: `pending`, `running`, `completed`, `failed`, `closed`,
    /// `skipped`.
    pub status: String,
    /// Why it fired, as facts (the slot, the events, what a catch-up covers).
    pub reason: String,
    pub due_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
    pub thread_id: Option<String>,
    pub thread_chat_id: Option<String>,
    pub turn_id: Option<String>,
    /// The bot's conversation has heard about it.
    pub delivered: bool,
    pub result: Option<String>,
}

impl From<&zc::AutomationRunSummary> for AutomationRunSummary {
    fn from(r: &zc::AutomationRunSummary) -> Self {
        Self {
            run_id: r.id.clone(),
            automation_id: r.automation_id.clone(),
            bot_id: r.bot_id.clone(),
            chat_id: r.chat_id.clone(),
            status: r.status.clone(),
            reason: r.reason.clone(),
            due_at_ms: r.due_at.map(|at| at.timestamp_millis()),
            created_at_ms: r.created_at.timestamp_millis(),
            started_at_ms: r.started_at.map(|at| at.timestamp_millis()),
            finished_at_ms: r.finished_at.map(|at| at.timestamp_millis()),
            thread_id: r.thread_id.clone(),
            thread_chat_id: r.thread_chat_id.clone(),
            turn_id: r.turn_id.clone(),
            delivered: r.delivered,
            result: r.result.clone(),
        }
    }
}

/// A durable wait a conversation is holding (host ledger row:
/// `list_reply_expectations`): a question it asked another bot.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReplyExpectationSummary {
    pub expectation_id: String,
    pub sender_bot_id: String,
    pub sender_chat_id: String,
    pub recipient_bot_id: String,
    pub recipient_chat_id: String,
    pub subject: String,
    pub body: String,
    /// Wire status: `pending`, `answered`, `declined`, `cancelled`,
    /// `undeliverable` (the host emits `pending`; `open` is only a parse alias,
    /// so switch on `pending` for a wait still owed).
    pub status: String,
    pub check_at_ms: i64,
    /// How the wait ended, once it did.
    pub closing: Option<ReplyExpectationClosing>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// How a wait ended.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReplyExpectationClosing {
    /// Wire resolution: `answered`, `declined`, `cancelled`, `undeliverable`.
    pub resolution: String,
    pub note: Option<String>,
    pub reply_turn_id: Option<String>,
    pub at_ms: i64,
}

impl From<&zc::ReplyExpectationSummary> for ReplyExpectationSummary {
    fn from(e: &zc::ReplyExpectationSummary) -> Self {
        Self {
            expectation_id: e.id.clone(),
            sender_bot_id: e.sender_bot_id.clone(),
            sender_chat_id: e.sender_chat_id.clone(),
            recipient_bot_id: e.recipient_bot_id.clone(),
            recipient_chat_id: e.recipient_chat_id.clone(),
            subject: e.subject.clone(),
            body: e.body.clone(),
            status: e.status.clone(),
            check_at_ms: e.check_at.timestamp_millis(),
            closing: e.closing.as_ref().map(|c| ReplyExpectationClosing {
                resolution: c.resolution.clone(),
                note: c.note.clone(),
                reply_turn_id: c.reply_turn_id.clone(),
                at_ms: c.at.timestamp_millis(),
            }),
            created_at_ms: e.created_at.timestamp_millis(),
            updated_at_ms: e.updated_at.timestamp_millis(),
        }
    }
}

/// One workflow run (host ledger row: `list_workflow_runs`): the stage a task
/// is in and the loops it crossed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WorkflowRunSummary {
    pub run_id: String,
    pub task_id: String,
    pub chat_id: Option<String>,
    /// The bundled workflow's id (`development`).
    pub workflow: String,
    pub stage: String,
    pub criteria: Vec<String>,
    /// Loop edge → traversals so far (monotonic).
    pub loops: HashMap<String, u32>,
    /// This stage ends the workflow.
    pub finished: bool,
    /// One line the host adds ("development · review").
    pub summary: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl From<&zc::WorkflowRunSummary> for WorkflowRunSummary {
    fn from(r: &zc::WorkflowRunSummary) -> Self {
        Self {
            run_id: r.id.clone(),
            task_id: r.task_id.clone(),
            chat_id: r.chat_id.clone(),
            workflow: r.workflow.clone(),
            stage: r.stage.clone(),
            criteria: r.criteria.clone(),
            loops: r.loops.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            finished: r.finished,
            summary: r.summary.clone(),
            created_at_ms: r.created_at.timestamp_millis(),
            updated_at_ms: r.updated_at.timestamp_millis(),
        }
    }
}

/// One bot a message named (`@handle`), and the turn it was handed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotMention {
    /// The handle as typed, without the `@`.
    pub typed: String,
    pub bot_id: String,
    pub name: String,
}

/// A handle that reached no bot. Nothing is created for it — no bot, no chat,
/// no turn — and `describe` says why in words the app can show.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnresolvedBotMention {
    /// The handle as typed, without the `@`.
    pub typed: String,
    /// Wire reason: `unknown` (no bot has that handle), `ambiguous` (more than
    /// one does), `unavailable` (it exists but cannot take the message here:
    /// another device runs it, or it has no conversation yet).
    pub reason: String,
    /// Who else it could have been, for `ambiguous`.
    pub candidates: Vec<String>,
    /// The host's own words for an `unavailable` bot.
    pub detail: Option<String>,
    /// What to show the person, in the same words the host answers with.
    pub describe: String,
}

/// What `mention_bots` came to.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct MentionBotsResult {
    pub mentions: Vec<BotMention>,
    pub unresolved: Vec<UnresolvedBotMention>,
}

impl From<zc::MentionBotsResult> for MentionBotsResult {
    fn from(r: zc::MentionBotsResult) -> Self {
        Self {
            mentions: r
                .mentions
                .iter()
                .map(|m| BotMention {
                    typed: m.typed.clone(),
                    bot_id: m.bot_id.clone(),
                    name: m.name.clone(),
                })
                .collect(),
            unresolved: r
                .unresolved
                .iter()
                .map(|u| UnresolvedBotMention {
                    typed: u.typed.clone(),
                    reason: serde_json::to_value(u.reason)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    candidates: u.candidates.clone(),
                    detail: u.detail.clone(),
                    describe: u.describe(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SearchField {
    Title,
    Project,
    Branch,
    Preview,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SearchHit {
    pub session: SessionRow,
    pub score: u32,
    /// The strongest field that matched.
    pub field: SearchField,
}

impl From<&zc::SearchHit> for SearchHit {
    fn from(h: &zc::SearchHit) -> Self {
        Self {
            session: (&*h.session).into(),
            score: h.score,
            field: match h.field {
                zc::SearchField::Title => SearchField::Title,
                zc::SearchField::Project => SearchField::Project,
                zc::SearchField::Branch => SearchField::Branch,
                zc::SearchField::Preview => SearchField::Preview,
            },
        }
    }
}

// ── chat config / new sessions ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SandboxLevel {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

/// A chat's run configuration. Ids are wire strings.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ChatConfig {
    /// `claude-code`, `codex`, …
    pub harness: String,
    pub model: Option<String>,
    /// `low` … `ultrathink`.
    pub reasoning: Option<String>,
    /// Model option id → choice id (`contextWindow` → `1m`).
    pub model_options: HashMap<String, String>,
    pub sandbox: SandboxLevel,
}

fn wire<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn from_wire<T: serde::de::DeserializeOwned>(value: &str, what: &str) -> CoreResult<T> {
    serde_json::from_value(serde_json::Value::String(value.to_owned())).map_err(|_| {
        CoreError::InvalidArgument {
            message: format!("unknown {what} `{value}`"),
        }
    })
}

impl From<&zc::ChatConfig> for ChatConfig {
    fn from(c: &zc::ChatConfig) -> Self {
        Self {
            harness: wire(&c.harness),
            model: c.model.clone(),
            reasoning: c.reasoning.as_ref().map(wire),
            model_options: c
                .model_options
                .iter()
                .map(|(k, v)| {
                    let value = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                    (k.clone(), value)
                })
                .collect(),
            sandbox: match c.sandbox {
                zeron_proto::SandboxLevel::ReadOnly => SandboxLevel::ReadOnly,
                zeron_proto::SandboxLevel::WorkspaceWrite => SandboxLevel::WorkspaceWrite,
                zeron_proto::SandboxLevel::DangerFullAccess => SandboxLevel::DangerFullAccess,
            },
        }
    }
}

impl TryFrom<ChatConfig> for zc::ChatConfig {
    type Error = CoreError;

    fn try_from(c: ChatConfig) -> CoreResult<Self> {
        Ok(zc::ChatConfig {
            harness: from_wire(&c.harness, "harness")?,
            model: c.model,
            reasoning: c
                .reasoning
                .as_deref()
                .map(|r| from_wire(r, "reasoning level"))
                .transpose()?,
            model_options: c
                .model_options
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect(),
            sandbox: match c.sandbox {
                SandboxLevel::ReadOnly => zeron_proto::SandboxLevel::ReadOnly,
                SandboxLevel::WorkspaceWrite => zeron_proto::SandboxLevel::WorkspaceWrite,
                SandboxLevel::DangerFullAccess => zeron_proto::SandboxLevel::DangerFullAccess,
            },
            access: Default::default(),
            plan: false,
        })
    }
}

/// Where a new session runs.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SessionTarget {
    /// In a project (host = its device, cwd = its folder or `cwd` override).
    Project { space_id: String },
    /// No project: the chosen host's home folder.
    Projectless { device_id: String },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NewSession {
    pub target: SessionTarget,
    pub config: Option<ChatConfig>,
    /// Branch stamped from the first frame (picked ref).
    pub branch: Option<String>,
    /// Checkout override (an existing worktree's path).
    pub cwd: Option<String>,
    pub title: Option<String>,
}

impl TryFrom<NewSession> for zc::NewSession {
    type Error = CoreError;

    fn try_from(n: NewSession) -> CoreResult<Self> {
        Ok(zc::NewSession {
            target: match n.target {
                SessionTarget::Project { space_id } => zc::SessionTarget::Project { space_id },
                SessionTarget::Projectless { device_id } => {
                    zc::SessionTarget::Projectless { device_id }
                }
            },
            config: n.config.map(TryInto::try_into).transpose()?,
            branch: n.branch,
            cwd: n.cwd,
            title: n.title,
        })
    }
}

// ── catalogs / host RPC ───────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HarnessInfo {
    pub id: String,
    pub label: String,
    pub supports_steering: Option<bool>,
    /// `step-boundary` / `turn-boundary`.
    pub steering_mode: Option<String>,
    pub reasoning_levels: Vec<String>,
    pub installed: bool,
    pub enabled: Option<bool>,
    /// Installed and not disabled on the device.
    pub offered: bool,
    /// Steers mid-turn (unknown until a live catalog).
    pub mid_turn_steering: Option<bool>,
}

impl From<zc::catalog::HarnessInfo> for HarnessInfo {
    fn from(h: zc::catalog::HarnessInfo) -> Self {
        Self {
            offered: h.offered(),
            mid_turn_steering: h.mid_turn_steering(),
            id: h.id,
            label: h.label,
            supports_steering: h.supports_steering,
            steering_mode: h.steering_mode,
            reasoning_levels: h.reasoning_levels,
            installed: h.installed,
            enabled: h.enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModelOptionChoice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    pub choices: Vec<ModelOptionChoice>,
    pub default_choice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    /// Wire effort values; empty = no effort ladder.
    pub reasoning_levels: Vec<String>,
    pub options: Vec<ModelOption>,
    /// The picker's default effort for this model.
    pub default_reasoning: Option<String>,
}

impl From<zc::catalog::ModelInfo> for ModelInfo {
    fn from(m: zc::catalog::ModelInfo) -> Self {
        Self {
            default_reasoning: zc::catalog::default_reasoning(&m),
            id: m.id,
            label: m.label,
            description: m.description,
            reasoning_levels: m.reasoning_levels,
            options: m
                .options
                .into_iter()
                .map(|o| ModelOption {
                    id: o.id,
                    label: o.label,
                    choices: o
                        .choices
                        .into_iter()
                        .map(|c| ModelOptionChoice {
                            id: c.id,
                            label: c.label,
                        })
                        .collect(),
                    default_choice: o.default_choice,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RepoRef {
    pub name: String,
    /// Checked out in the repo's main folder right now.
    pub current: bool,
    /// Linked worktree this branch is checked out in, if any.
    pub worktree_path: Option<String>,
}

impl From<zc::rpc::RepoRef> for RepoRef {
    fn from(r: zc::rpc::RepoRef) -> Self {
        Self {
            name: r.name,
            current: r.current,
            worktree_path: r.worktree_path,
        }
    }
}

impl From<RepoRef> for zc::rpc::RepoRef {
    fn from(r: RepoRef) -> Self {
        Self {
            name: r.name,
            current: r.current,
            worktree_path: r.worktree_path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FolderEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FolderListing {
    pub path: String,
    pub entries: Vec<FolderEntry>,
    pub truncated: bool,
}

impl From<zc::rpc::FolderListing> for FolderListing {
    fn from(l: zc::rpc::FolderListing) -> Self {
        Self {
            path: l.path,
            entries: l
                .entries
                .into_iter()
                .map(|e| FolderEntry {
                    name: e.name,
                    is_dir: e.is_dir,
                    is_repo: e.is_repo,
                })
                .collect(),
            truncated: l.truncated,
        }
    }
}

// ── attachments ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AppshotLabel {
    pub app_name: String,
    pub window_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UserImage {
    /// Host path (or `pending://` ref) — read via `read_attachment`.
    pub path: String,
    pub name: String,
    pub appshot: Option<AppshotLabel>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ParsedUserMessage {
    /// Visible prompt (trailer + Appshot context stripped).
    pub text: String,
    pub images: Vec<UserImage>,
}

impl From<zc::attachments::ParsedUserMessage> for ParsedUserMessage {
    fn from(p: zc::attachments::ParsedUserMessage) -> Self {
        Self {
            text: p.text,
            images: p
                .images
                .into_iter()
                .map(|i| UserImage {
                    path: i.path,
                    name: i.name,
                    appshot: i.appshot.map(|a| AppshotLabel {
                        app_name: a.app_name,
                        window_title: a.window_title,
                    }),
                })
                .collect(),
        }
    }
}

/// A workspace file or folder for `@` mentions.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FileMatch {
    pub path: String,
    pub is_dir: bool,
}

/// The canonical mention link the host understands (`[name](zeron-file:path)`).
#[uniffi::export]
pub fn file_mention_link(path: String, is_dir: bool) -> String {
    zeron_proto::file_mentions::local_file_link(&path, is_dir)
}

/// Which session notifications this device wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PushPrefs {
    pub done: bool,
    pub input: bool,
    pub failed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> chrono::DateTime<chrono::Utc> {
        text.parse().expect("an RFC 3339 timestamp")
    }

    #[test]
    fn bot_rows_carry_the_derived_handle_and_the_conversation() {
        let view = zc::BotView {
            id: "ada".into(),
            name: "Ada Lovelace".into(),
            handle: "ada-lovelace".into(),
            device_id: "mac".into(),
            home: Some("/Users/wing/bots/ada".into()),
            conversation_chat_id: None,
            harness: "claude-code".into(),
            model: Some("opus-4".into()),
            reasoning: Some("high".into()),
            description: Some("Plans releases.".into()),
            send_mode: None,
            archived: false,
            created_at_ms: 1_766_000_000_000,
            updated_at_ms: None,
        };
        let row = BotSummary::from(&view);
        assert_eq!(row.bot_id, "ada");
        assert_eq!(row.handle, "ada-lovelace");
        assert_eq!(row.home_path.as_deref(), Some("/Users/wing/bots/ada"));
        assert_eq!(row.conversation_chat_id, None, "made on first open");
        assert_eq!(row.harness, "claude-code");
        assert_eq!(row.reasoning.as_deref(), Some("high"));
        assert!(!row.archived);
        assert_eq!(row.updated_at_ms, None);
    }

    #[test]
    fn bot_rows_keep_the_shared_sidebar_order() {
        let view = |id: &str| zc::BotView {
            id: id.into(),
            name: id.into(),
            handle: id.into(),
            device_id: "mac".into(),
            home: None,
            conversation_chat_id: None,
            harness: "claude-code".into(),
            model: None,
            reasoning: None,
            description: None,
            send_mode: None,
            archived: false,
            created_at_ms: 0,
            updated_at_ms: None,
        };
        let snapshot = zc::WorkspaceSnapshot::for_tests_with_bots(vec![view("cy"), view("ada")]);
        let snapshot = WorkspaceSnapshot::from(&snapshot);
        let ids: Vec<&str> = snapshot
            .bots
            .iter()
            .map(|bot| bot.bot_id.as_str())
            .collect();
        assert_eq!(ids, ["cy", "ada"]);
    }

    #[test]
    fn a_bot_ledger_is_read_from_the_bots_own_device() {
        let mut view = zc::BotView {
            id: "ada".into(),
            name: "Ada Lovelace".into(),
            handle: "ada-lovelace".into(),
            device_id: "mac".into(),
            home: None,
            conversation_chat_id: None,
            harness: "claude-code".into(),
            model: None,
            reasoning: None,
            description: None,
            send_mode: None,
            archived: false,
            created_at_ms: 0,
            updated_at_ms: None,
        };
        let scope = BotLedgerScope::from(&view);
        assert_eq!(scope.device_id, "mac", "not the phone that is looking");
        assert_eq!(scope.chat_id, None, "no conversation yet");

        view.conversation_chat_id = Some("chat-ada".into());
        assert_eq!(BotLedgerScope::from(&view).chat_id.as_deref(), Some("chat-ada"));
    }

    #[test]
    fn a_bot_conversation_row_names_its_main_chat_and_its_state() {
        let mut row = test_session_row("chat-ada", Some("ada"));
        row.title = "Ada".into();
        row.has_title = true;
        row.indicator = zc::ChatIndicator::AwaitingInput;
        row.unseen = true;
        row.last_activity_ms = 5_000;
        row.time_label = "34m".into();

        row.empty = true;
        let main = BotConversationSummary::of(&row, Some("chat-ada"));
        assert_eq!(main.chat_id, "chat-ada", "never parsed out of the title");
        assert_eq!(main.bot_id, "ada");
        assert!(main.empty, "nothing said in it yet stays with the summary");
        assert!(
            main.is_main_conversation,
            "the bot's own conversation leads"
        );
        assert!(!main.archived);
        assert!(matches!(main.indicator, ChatIndicator::AwaitingInput));
        assert!(main.unseen);
        assert_eq!(main.time_label, "34m");
        assert_eq!(main.created_at_ms, 1_000);

        let second = BotConversationSummary::of(&row, Some("chat-ada-2"));
        assert!(
            !second.is_main_conversation,
            "another chat is not the main one"
        );
        let unnamed = BotConversationSummary::of(&row, None);
        assert!(
            !unnamed.is_main_conversation,
            "a bot with no conversation yet"
        );
    }

    #[test]
    fn session_rows_carry_the_plain_session_classification() {
        let plain = test_session_row("chat-plain", None);
        assert!(plain.is_plain_session);
        let ffi = SessionRow::from(&plain);
        assert!(ffi.is_plain_session, "a plain row stays plain across FFI");
        assert_eq!(ffi.bot_id, None);

        let bot = test_session_row("chat-ada", Some("ada"));
        assert!(!bot.is_plain_session);
        let ffi = SessionRow::from(&bot);
        assert!(!ffi.is_plain_session, "a bot-owned row stays bot-owned");
        assert_eq!(ffi.bot_id.as_deref(), Some("ada"));
    }

    #[test]
    fn session_rows_carry_room_participants_and_the_room_classification() {
        let mut row = test_session_row("room-1", Some("ada"));
        let now = chrono::Utc::now();
        row.participants = vec![
            zeron_proto::RoomParticipant::invited("bo", "Bo", Some("person".into()), now),
            zeron_proto::room::RoomParticipant::legacy_member("ada", now),
        ];
        row.is_room = true;
        let ffi = SessionRow::from(&row);
        assert!(ffi.is_room);
        assert_eq!(ffi.participants.len(), 2);
        let bo = ffi.participants.iter().find(|p| p.bot_id == "bo").unwrap();
        assert_eq!(bo.name, "Bo");
        assert_eq!(bo.status, "invited");
        assert!(bo.is_active);
        assert_eq!(bo.invited_by.as_deref(), Some("person"));
        let ada = ffi.participants.iter().find(|p| p.bot_id == "ada").unwrap();
        assert_eq!(ada.status, "member");
        assert!(ada.is_active);
    }

    #[test]
    fn session_rows_carry_unread_and_running_subagent_counts() {
        let mut row = test_session_row("chat-1", None);
        row.unread_count = 7;
        row.running_subagents = 2;
        row.working_side_chats = 3;
        let ffi = SessionRow::from(&row);
        assert_eq!(ffi.unread_count, 7);
        assert_eq!(ffi.running_subagents, 2);
        assert_eq!(ffi.working_side_chats, 3);
    }

    #[test]
    fn session_rows_carry_whether_nothing_was_said_yet() {
        let mut row = test_session_row("chat-1", None);
        row.empty = true;
        assert!(SessionRow::from(&row).empty);
        row.empty = false;
        assert!(!SessionRow::from(&row).empty);
    }

    /// The smallest `SessionRow` a row-reading test needs, from the same
    /// fields `CoreClient::bot_conversations` reads.
    fn test_session_row(id: &str, bot: Option<&str>) -> zc::SessionRow {
        zc::SessionRow {
            id: id.into(),
            revision: 1,
            title: "Untitled".into(),
            has_title: false,
            preview: None,
            project: None,
            device_id: "mac".into(),
            device_name: Some("Studio".into()),
            device_online: true,
            is_cloud: false,
            harness: Some("claude-code".into()),
            harness_label: Some("Claude Code".into()),
            model: None,
            model_label: None,
            reasoning: None,
            branch: None,
            cwd: None,
            indicator: zc::ChatIndicator::Idle,
            host_indicator: zc::ChatIndicator::Idle,
            working_since_ms: None,
            last_activity_ms: 2_000,
            time_label: "now".into(),
            created_at_ms: 1_000,
            unseen: false,
            unread_count: 0,
            running_subagents: 0,
            working_side_chats: 0,
            archived: false,
            pinned: false,
            section_id: None,
            pull_request: None,
            send_state: None,
            parent_chat_id: None,
            delegated: false,
            waiting_on: Vec::new(),
            waiting_since_ms: None,
            child_asks: false,
            room_gen: 2,
            sleep_until_ms: None,
            woke_at_ms: None,
            waits_on_process: false,
            bot_id: bot.map(str::to_owned),
            is_plain_session: bot.is_none(),
            is_bot_conversation: bot.is_some(),
            is_bot_user_chat: bot.is_some(),
            is_bot_child_thread: false,
            empty: false,
            participants: bot
                .map(|id| vec![zeron_proto::room::RoomParticipant::legacy_member(id, chrono::Utc::now())])
                .unwrap_or_default(),
            is_room: true,
        }
    }

    #[test]
    fn bot_thread_rows_convert_timestamps_to_millis() {
        let row = zc::BotThreadSummary {
            thread_id: "thread-1".into(),
            bot_id: "ada".into(),
            parent_chat_id: "chat-ada".into(),
            parent_turn_id: "turn-7".into(),
            chip_chat_id: Some("chat-ada".into()),
            chip_turn_id: Some("turn-3".into()),
            child_chat_id: "chat-work".into(),
            device_id: "mac".into(),
            title: "Fix the parser".into(),
            brief: "Fix the failing parser test.".into(),
            harness: Some("claude-code".into()),
            model: None,
            reasoning: Some("xhigh".into()),
            workspace: Some(zc::BotThreadWorkspaceRow {
                space_id: "pond".into(),
                name: "pond".into(),
                path: None,
            }),
            subbot_id: Some("sub-review".into()),
            status: "running".into(),
            message_id: "m-1".into(),
            created_at: at("2026-11-30T00:00:00Z"),
            updated_at: Some(at("2026-11-30T00:01:00Z")),
            settled_at: None,
            result_turn_id: None,
        };
        let row = BotThreadSummary::from(&row);
        assert_eq!(row.child_chat_id, "chat-work");
        assert_eq!(row.chip_chat_id.as_deref(), Some("chat-ada"));
        assert_eq!(row.chip_turn_id.as_deref(), Some("turn-3"));
        assert_eq!(row.reasoning.as_deref(), Some("xhigh"));
        assert_eq!(row.subbot_id.as_deref(), Some("sub-review"));
        assert_eq!(row.message_id, "m-1");
        assert_eq!(row.created_at_ms, 1_795_996_800_000);
        assert_eq!(row.updated_at_ms, Some(1_795_996_860_000));
        assert_eq!(row.settled_at_ms, None);
        assert_eq!(
            row.workspace.as_ref().map(|w| w.space_id.as_str()),
            Some("pond")
        );
    }

    #[test]
    fn automation_rows_and_runs_come_across_whole() {
        let row = zc::AutomationSummary {
            id: "auto-1".into(),
            bot_id: "ada".into(),
            name: "morning report".into(),
            prompt: "summarise the queue".into(),
            trigger_text: Some("every day 7:00 (Asia/Tokyo)".into()),
            status: Some("paused".into()),
            device_id: "mac".into(),
            paused: true,
            next_due_at: Some(at("2026-12-01T22:00:00Z")),
            last_fired_at: None,
            last_success_at: None,
            created_at: at("2026-11-01T00:00:00Z"),
            updated_at: at("2026-11-02T00:00:00Z"),
        };
        let row = AutomationSummary::from(&row);
        assert_eq!(row.automation_id, "auto-1");
        assert!(row.paused);
        assert_eq!(row.status.as_deref(), Some("paused"));
        assert_eq!(row.next_due_at_ms, Some(1_796_162_400_000));

        let run = zc::AutomationRunSummary {
            id: "run-1".into(),
            automation_id: "auto-1".into(),
            bot_id: "ada".into(),
            chat_id: "chat-ada".into(),
            status: "completed".into(),
            reason: "slot 07:00".into(),
            due_at: Some(at("2026-12-01T22:00:00Z")),
            created_at: at("2026-12-01T22:00:00Z"),
            started_at: Some(at("2026-12-01T22:00:05Z")),
            finished_at: Some(at("2026-12-01T22:03:00Z")),
            thread_id: Some("thread-1".into()),
            thread_chat_id: Some("chat-work".into()),
            turn_id: Some("turn-9".into()),
            delivered: true,
            result: Some("wrote the report".into()),
        };
        let run = AutomationRunSummary::from(&run);
        assert_eq!(run.run_id, "run-1");
        assert!(run.delivered);
        assert_eq!(run.status, "completed");
        assert_eq!(run.finished_at_ms, Some(1_796_162_580_000));
    }

    #[test]
    fn workflow_loops_and_criteria_cross_the_ffi() {
        let run = zc::WorkflowRunSummary {
            id: "workflow-1".into(),
            task_id: "task-1".into(),
            chat_id: Some("chat-work".into()),
            workflow: "development".into(),
            stage: "review".into(),
            criteria: vec!["the suite is green".into()],
            loops: [("review-fix".to_owned(), 1u32)].into_iter().collect(),
            finished: false,
            summary: Some("development · review".into()),
            created_at: at("2026-11-30T00:00:00Z"),
            updated_at: at("2026-11-30T00:05:00Z"),
        };
        let run = WorkflowRunSummary::from(&run);
        assert!(!run.finished);
        assert_eq!(run.loops.get("review-fix"), Some(&1));
        assert_eq!(run.criteria, ["the suite is green"]);
    }

    #[test]
    fn unresolved_mentions_come_across_with_the_words_to_show() {
        let result: zc::MentionBotsResult = serde_json::from_value(serde_json::json!({
            "mentions": [{ "typed": "ada", "botId": "ada", "name": "Ada" }],
            "unresolved": [{ "typed": "nobody", "reason": "unknown" }]
        }))
        .expect("the host's answer decodes");
        let result = MentionBotsResult::from(result);
        assert_eq!(result.mentions[0].bot_id, "ada");
        let unresolved = &result.unresolved[0];
        assert_eq!(unresolved.typed, "nobody");
        assert_eq!(unresolved.reason, "unknown", "the wire word, not a debug name");
        assert_eq!(unresolved.describe, "@nobody: no bot by that name");
        assert!(unresolved.candidates.is_empty());
    }
}
