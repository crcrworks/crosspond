//! Room decision wakes (issue #917, docs/design/chat-centric-rooms.md §5.4
//! Unit 4): deciding which participants of a room should be asked to consider
//! speaking next.
//!
//! The room keeps one transcript. A strong cue (`@handle`, a reply to a bot,
//! an invitation, a thread result) bypasses the decision and wakes its target
//! directly. Everything else is batched (debounce 2.0 s, at most 5 s), and one
//! call to a replaceable decision model reads a bounded text template — room
//! header, short participant profiles, recent context, trigger — and answers
//! strict JSON `{"wake":["botId", …],"reason":"…"}`. The engine validates the
//! ids, clamps the count, wakes the selected bots in the room's own turn queue,
//! and falls back deterministically if the model is unset, fails or answers
//! nonsense. When the room's verbosity allows no wake for the event kind
//! (quiet human messages, normal/quiet unaddressed bot messages), the model
//! is not called at all.
//!
//! The process also enforces the room loop limit (6 consecutive bot messages
//! without the person), suppresses verbatim duplicate bot posts within 10
//! minutes, resets on a person's message, and records the measurement log the
//! design asks for (decision calls, candidates/wakes, speech/silence,
//! duplicate suppressions, input/output size). The Unit 9 measurement record
//! and tuned bounds live in docs/design/chat-centric-rooms.md §3.6.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use zeron_doc::{MessagePart, MessageRole};
use zeron_proto::bot_mention::{self, MentionableBot};
use zeron_proto::{Bot, Chat, ParticipantStatus, TurnLabel};

use crate::bot_turns::{BotTurns, NewTurn};
use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// The default debounce after the latest event in a batch.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(2_000);
/// The default cap from the first event in a batch to the decision call.
pub const DEFAULT_MAX_WAIT: Duration = Duration::from_millis(5_000);
/// Verbatim duplicate bot utterances within this window are suppressed.
pub const DEFAULT_DUPLICATE_WINDOW: Duration = Duration::from_secs(10 * 60);
/// How long one decision model call may take before the fallback applies.
pub const DEFAULT_DECISION_TIMEOUT: Duration = Duration::from_secs(20);
/// Consecutive bot messages without the person before the room pauses.
pub const DEFAULT_CONSECUTIVE_BOT_LIMIT: u32 = 6;
/// Bounds from §3.2 / §4.1, in characters (about 4 characters per token).
const MAX_HEADER_CHARS: usize = 1_200;
const MAX_PROFILE_CHARS: usize = 260;
const MAX_PARTICIPANTS: usize = 10;
const MAX_CONTEXT_CHARS: usize = 4_500;
const MAX_TRIGGER_CHARS: usize = 600;
const MAX_LOG_ROWS: usize = 500;
const MAX_SEEN_EVENTS: usize = 2_000;
/// The decision input/output limits from §4.1, in characters (about 4
/// characters per token) and in estimated tokens.
pub const DECISION_INPUT_CHAR_LIMIT: usize = 10_000;
pub const DECISION_INPUT_TOKEN_LIMIT: usize = 2_500;
pub const DECISION_OUTPUT_CHAR_LIMIT: usize = 1_024;
pub const DECISION_OUTPUT_TOKEN_LIMIT: usize = 256;
/// The rolling summary's first seed keeps at most this many newest entries
/// (a deterministic bounded digest), and every later fold appends to it.
const SUMMARY_TRIGGER_ENTRIES: usize = 8;
const MAX_SUMMARY_CHARS: usize = 1_200;
/// The bounded delta a wake prompt carries when a participant returns.
const WAKE_DELTA_CHARS: usize = 1_500;
const WAKE_DELTA_MESSAGES: usize = 12;
/// Room context returned by the explicit `read_room` tool.
const READ_ROOM_CHARS: usize = 4_500;
const READ_ROOM_MESSAGES: usize = 30;

/// How talkative a room is by default (§3.6). Stored per room by the decider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomVerbosity {
    /// Only explicit mentions, invitations, work results and the like.
    Quiet,
    /// One participant for a person's unaddressed message; one for a bot's.
    #[default]
    Normal,
    /// Up to two participants for a person's unaddressed message.
    Lively,
}

impl RoomVerbosity {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "quiet" => Some(Self::Quiet),
            "normal" => Some(Self::Normal),
            "lively" => Some(Self::Lively),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Lively => "lively",
        }
    }

    /// The maximum number of participants a decision may wake for a person's
    /// unaddressed message.
    pub fn max_human_wakes(self) -> usize {
        match self {
            Self::Quiet => 0,
            Self::Normal => 1,
            Self::Lively => 2,
        }
    }

    /// The maximum number of participants a decision may wake for a bot's
    /// unaddressed message. Normal and quiet keep bot-to-bot chatter at zero
    /// (strong cues still bypass the decision); a lively room allows one.
    pub fn max_bot_wakes(self) -> usize {
        match self {
            Self::Quiet | Self::Normal => 0,
            Self::Lively => 1,
        }
    }
}

/// The replaceable decision model: one bounded text prompt in, one JSON text
/// answer out. Tests substitute a fixed response through
/// [`RoomDecider::set_model`]; production can plug any cheap text model behind
/// the same seam without touching the routing logic.
#[async_trait]
pub trait RoomDecisionModel: Send + Sync {
    async fn decide(&self, input: &str) -> Result<String, String>;
}

/// Timing and limits (tests shorten these).
#[derive(Debug, Clone, Copy)]
pub struct DecisionTiming {
    pub debounce: Duration,
    pub max_wait: Duration,
    pub duplicate_window: Duration,
    pub decision_timeout: Duration,
}

impl Default for DecisionTiming {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_DEBOUNCE,
            max_wait: DEFAULT_MAX_WAIT,
            duplicate_window: DEFAULT_DUPLICATE_WINDOW,
            decision_timeout: DEFAULT_DECISION_TIMEOUT,
        }
    }
}

/// The kind of room event being routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoomEventKind {
    HumanMessage,
    BotMessage,
}

impl RoomEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HumanMessage => "human message",
            Self::BotMessage => "bot message",
        }
    }
}

/// One event appended to a room transcript, before routing.
#[derive(Debug, Clone)]
pub struct RoomEvent {
    pub id: String,
    pub chat_id: String,
    pub kind: RoomEventKind,
    pub sender_name: String,
    pub sender_bot_id: Option<String>,
    pub text: String,
    pub reply_to_id: Option<String>,
}

/// The decision JSON parsed strictly, before id validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionOutput {
    #[serde(default)]
    pub wake: Vec<String>,
    #[serde(default)]
    pub reason: String,
}

/// One measurement row for a decision or bypass (issue #917 §3.6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionLog {
    pub at: DateTime<Utc>,
    pub chat_id: String,
    pub trigger_id: String,
    pub kind: RoomEventKind,
    pub sender: String,
    /// Whether the decision model was called (false for strong-cue bypasses
    /// and for pauses/no-candidate shortcuts).
    pub decision_called: bool,
    /// The wake came from a strong cue (`@handle`, reply target, …).
    pub strong_cue: bool,
    /// The deterministic fallback supplied the wake.
    pub fallback: bool,
    pub candidates: usize,
    /// The ids the model/fallback chose after validation.
    pub selected: Vec<String>,
    /// The bots actually enqueued (after coalescing/quiet/pause checks).
    pub woken: Vec<String>,
    pub reason: String,
    pub input_chars: usize,
    pub input_tokens_estimate: usize,
    pub output_chars: usize,
    pub output_tokens_estimate: usize,
}

/// Aggregate counters for the §3.6 measurement items.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DecisionMetrics {
    pub decision_calls: u64,
    pub decision_failures: u64,
    pub fallbacks: u64,
    pub strong_cues: u64,
    pub candidate_total: u64,
    pub woken_total: u64,
    pub speech_count: u64,
    pub silence_count: u64,
    pub duplicate_suppressed: u64,
    pub human_messages: u64,
    pub bot_messages: u64,
    pub consecutive_bot_turns_max: u64,
    pub pauses: u64,
    /// Decision input/output token estimates accumulated over model calls,
    /// with their per-call maxima and how often a bound was exceeded.
    pub decision_input_tokens_total: u64,
    pub decision_input_tokens_max: u64,
    pub decision_output_tokens_total: u64,
    pub decision_output_tokens_max: u64,
    pub decision_input_over_limit: u64,
    pub decision_output_over_limit: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RoomSummaryState {
    digest: String,
    through_entry_id: Option<String>,
    entries_covered: u64,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParticipantCursor {
    bot_id: String,
    last_seen_entry_id: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RoomState {
    chat_id: String,
    verbosity: RoomVerbosity,
    consecutive_bot_turns: u32,
    paused: bool,
    summary: RoomSummaryState,
    cursors: Vec<ParticipantCursor>,
    decision_cursor: Option<String>,
}

/// One message in the bounded room context returned to a participant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomContextMessage {
    pub id: String,
    pub speaker: String,
    pub speaker_bot_id: Option<String>,
    pub text: String,
}

/// What `read_room` answers: the room header/summary and only the entries
/// since this participant's cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomContextView {
    pub chat_id: String,
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub summary: String,
    pub participants: Vec<String>,
    pub messages: Vec<RoomContextMessage>,
    pub cursor: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpeechRecord {
    chat_id: String,
    bot_id: String,
    message_id: String,
    normalized: String,
    at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    rooms: Vec<RoomState>,
    seen_events: Vec<String>,
    recent_speeches: Vec<SpeechRecord>,
    log: Vec<DecisionLog>,
    metrics: DecisionMetrics,
}

struct PendingBatch {
    events: Vec<RoomEvent>,
    first: tokio::time::Instant,
    last: tokio::time::Instant,
}

pub(crate) struct Inner {
    path: PathBuf,
    state: Mutex<State>,
    pending: Mutex<HashMap<String, PendingBatch>>,
    model: RwLock<Option<Arc<dyn RoomDecisionModel>>>,
    timing: Mutex<DecisionTiming>,
    consecutive_limit: Mutex<u32>,
    changed: watch::Sender<u64>,
    doc_host: DocHost,
    workspace: WorkspaceHost,
    sessions: SessionsEngine,
    turns: BotTurns,
    /// Woken turns awaiting their run's end, per actor, and whether that actor
    /// has spoken since: used for the speech/silence measurement.
    pending_wakes: Mutex<HashMap<(String, String), u32>>,
    spoke_since_wake: Mutex<HashSet<(String, String)>>,
}

/// A weak handle to the decider, held by `DocHost` so the service can be
/// reached from the doc host without forming a strong `DocHost` ⇄
/// `RoomDecider` cycle that would keep a shut-down engine alive.
pub(crate) type WeakRoomDecider = std::sync::Weak<Inner>;

/// The room decision service (one per engine, like the other supervisors).
#[derive(Clone)]
pub struct RoomDecider {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn estimate_tokens(text: &str) -> usize {
    text.chars()
        .count()
        .div_ceil(4)
        .max(if text.is_empty() { 0 } else { 1 })
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Clamp the decision input to its hard ceiling, reporting whether the
/// pre-clamp input was over the character OR token limit so the measurement
/// records the overflow instead of measuring only the already-truncated text.
fn clamp_decision_input(input: String) -> (String, bool) {
    let over = input.chars().count() > DECISION_INPUT_CHAR_LIMIT
        || estimate_tokens(&input) > DECISION_INPUT_TOKEN_LIMIT;
    let clamped = if over {
        truncate_chars(&input, DECISION_INPUT_CHAR_LIMIT)
    } else {
        input
    };
    (clamped, over)
}

/// Normalize a message for the verbatim duplicate guard: case, whitespace and
/// punctuation are ignored; only letters and digits remain.
pub fn normalize_for_duplicate(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Parse the decision model's strict JSON output. Extra keys, wrong types,
/// code fences and trailing prose are refused (and trigger the fallback).
pub fn parse_decision_output(raw: &str) -> Result<DecisionOutput, String> {
    let trimmed = raw.trim();
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|error| format!("invalid JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "decision output must be a JSON object".to_string())?;
    for key in object.keys() {
        if key != "wake" && key != "reason" {
            return Err(format!("unexpected decision key: {key}"));
        }
    }
    let wake = object
        .get("wake")
        .ok_or_else(|| "decision output is missing `wake`".to_string())?
        .as_array()
        .ok_or_else(|| "`wake` must be an array of bot ids".to_string())?;
    let mut ids = Vec::with_capacity(wake.len());
    for item in wake {
        let id = item
            .as_str()
            .ok_or_else(|| "`wake` must contain only strings".to_string())?;
        ids.push(id.to_string());
    }
    let reason = match object.get("reason") {
        Some(value) => value
            .as_str()
            .ok_or_else(|| "`reason` must be a string".to_string())?
            .to_string(),
        None => String::new(),
    };
    Ok(DecisionOutput { wake: ids, reason })
}

fn entry_text(entry: &zeron_doc::SessionMessageEntry) -> String {
    entry
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn is_machinery_entry(entry: &zeron_doc::SessionMessageEntry) -> bool {
    entry.role == MessageRole::System
        || (entry.role == MessageRole::User && TurnLabel::parse(&entry_text(entry)).is_some())
}

fn bot_name(bot: &Bot) -> String {
    if bot.name.trim().is_empty() {
        bot.id.clone()
    } else {
        bot.name.clone()
    }
}

impl RoomDecider {
    /// Open the store under the engine's store root and wire it to the engine
    /// services it reads (workspace rows, transcript, sessions, turn queue).
    pub fn open(
        store_root: &Path,
        doc_host: DocHost,
        workspace: WorkspaceHost,
        sessions: SessionsEngine,
        turns: BotTurns,
    ) -> Self {
        let path = store_root.join("room-decisions.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "room decision state couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Inner {
                path,
                state: Mutex::new(state),
                pending: Mutex::new(HashMap::new()),
                model: RwLock::new(None),
                timing: Mutex::new(DecisionTiming::default()),
                consecutive_limit: Mutex::new(DEFAULT_CONSECUTIVE_BOT_LIMIT),
                changed: watch::channel(0).0,
                doc_host,
                workspace,
                sessions,
                turns,
                pending_wakes: Mutex::new(HashMap::new()),
                spoke_since_wake: Mutex::new(HashSet::new()),
            }),
        }
    }

    /// A weak handle for `DocHost` (it must not own the decider strongly:
    /// the decider already owns the doc host).
    pub(crate) fn downgrade(&self) -> WeakRoomDecider {
        Arc::downgrade(&self.inner)
    }

    /// The service from a weak handle, while the engine still holds it.
    pub(crate) fn from_weak(weak: &WeakRoomDecider) -> Option<Self> {
        weak.upgrade().map(|inner| Self { inner })
    }

    /// Replace (or clear) the decision model. Tests plug a fixed response here.
    pub fn set_model(&self, model: Option<Arc<dyn RoomDecisionModel>>) {
        *self
            .inner
            .model
            .write()
            .unwrap_or_else(PoisonError::into_inner) = model;
    }

    pub fn has_model(&self) -> bool {
        self.inner
            .model
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: DecisionTiming) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    pub fn timing(&self) -> DecisionTiming {
        *lock(&self.inner.timing)
    }

    /// The room's pause threshold (default [`DEFAULT_CONSECUTIVE_BOT_LIMIT`]).
    pub fn set_consecutive_limit(&self, limit: u32) {
        *lock(&self.inner.consecutive_limit) = limit.max(1);
    }

    /// The room's verbosity (default [`RoomVerbosity::Normal`]).
    pub fn verbosity(&self, chat_id: &str) -> RoomVerbosity {
        let state = lock(&self.inner.state);
        state
            .rooms
            .iter()
            .find(|room| room.chat_id == chat_id)
            .map(|room| room.verbosity)
            .unwrap_or_default()
    }

    /// Set the room's verbosity, persisted with the decider's small state.
    pub fn set_verbosity(&self, chat_id: &str, verbosity: RoomVerbosity) {
        self.update_state(|state| {
            if let Some(room) = state.rooms.iter_mut().find(|room| room.chat_id == chat_id) {
                room.verbosity = verbosity;
            } else {
                state.rooms.push(RoomState {
                    chat_id: chat_id.to_string(),
                    verbosity,
                    ..Default::default()
                });
            }
        });
    }

    pub fn consecutive_bot_turns(&self, chat_id: &str) -> u32 {
        let state = lock(&self.inner.state);
        state
            .rooms
            .iter()
            .find(|room| room.chat_id == chat_id)
            .map(|room| room.consecutive_bot_turns)
            .unwrap_or(0)
    }

    pub fn is_paused(&self, chat_id: &str) -> bool {
        let state = lock(&self.inner.state);
        state
            .rooms
            .iter()
            .find(|room| room.chat_id == chat_id)
            .is_some_and(|room| room.paused)
    }

    /// The measurement rows recorded so far, oldest first.
    pub fn log(&self) -> Vec<DecisionLog> {
        lock(&self.inner.state).log.clone()
    }

    /// Aggregate measurement counters.
    pub fn metrics(&self) -> DecisionMetrics {
        lock(&self.inner.state).metrics.clone()
    }

    /// The worker that applies batch deadlines and calls the decision model.
    /// Spawned once by the engine alongside the other supervisors.
    pub(crate) fn spawn(self, host: &DocHost) {
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut changed = self.inner.changed.subscribe();
        loop {
            changed.borrow_and_update();
            for batch in self.take_due_batches() {
                self.process_batch(batch).await;
            }
            let next = self.next_deadline();
            let wait = next
                .map(|at| at.saturating_duration_since(tokio::time::Instant::now()))
                .unwrap_or(Duration::from_secs(3600))
                .max(Duration::from_millis(1));
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    fn deadline(&self, batch: &PendingBatch) -> tokio::time::Instant {
        let timing = self.timing();
        let debounce = batch.last + timing.debounce;
        let cap = batch.first + timing.max_wait;
        debounce.min(cap)
    }

    fn next_deadline(&self) -> Option<tokio::time::Instant> {
        let pending = lock(&self.inner.pending);
        pending.values().map(|batch| self.deadline(batch)).min()
    }

    fn take_due_batches(&self) -> Vec<Vec<RoomEvent>> {
        let now = tokio::time::Instant::now();
        let mut pending = lock(&self.inner.pending);
        let due: Vec<String> = pending
            .iter()
            .filter(|(_, batch)| {
                let timing = *lock(&self.inner.timing);
                (batch.last + timing.debounce).min(batch.first + timing.max_wait) <= now
            })
            .map(|(chat, _)| chat.clone())
            .collect();
        due.into_iter()
            .filter_map(|chat| pending.remove(&chat).map(|batch| batch.events))
            .collect()
    }

    fn update_state<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            if state.log.len() > MAX_LOG_ROWS {
                let excess = state.log.len() - MAX_LOG_ROWS;
                state.log.drain(..excess);
            }
            if state.seen_events.len() > MAX_SEEN_EVENTS {
                let excess = state.seen_events.len() - MAX_SEEN_EVENTS;
                state.seen_events.drain(..excess);
            }
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "room decision state wasn't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }

    fn room_state_mut<'a>(state: &'a mut State, chat_id: &str) -> &'a mut RoomState {
        if let Some(index) = state.rooms.iter().position(|room| room.chat_id == chat_id) {
            return &mut state.rooms[index];
        }
        state.rooms.push(RoomState {
            chat_id: chat_id.to_string(),
            ..Default::default()
        });
        state.rooms.last_mut().expect("just pushed")
    }

    fn room_entries(&self, chat_id: &str) -> Vec<Arc<zeron_doc::SessionMessageEntry>> {
        self.inner
            .doc_host
            .open(chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_entries_shared().ok())
            .unwrap_or_default()
    }

    fn entry_speaker(chat: &Chat, entry: &zeron_doc::SessionMessageEntry) -> String {
        match entry.role {
            MessageRole::User => "The person".to_string(),
            MessageRole::Assistant => entry
                .speaker_bot_id
                .as_deref()
                .map(|id| {
                    let name = chat
                        .effective_participant(id)
                        .map(|p| {
                            if p.name.trim().is_empty() {
                                id.to_string()
                            } else {
                                p.name.clone()
                            }
                        })
                        .unwrap_or_else(|| id.to_string());
                    format!("{name} (`{id}`)")
                })
                .unwrap_or_else(|| "Another bot".to_string()),
            MessageRole::System => "The room".to_string(),
        }
    }

    fn render_entry(
        chat: &Chat,
        entry: &zeron_doc::SessionMessageEntry,
        max_chars: usize,
    ) -> Option<RoomContextMessage> {
        if is_machinery_entry(entry) {
            return None;
        }
        let text = entry_text(entry);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        Some(RoomContextMessage {
            id: entry.id.clone(),
            speaker: Self::entry_speaker(chat, entry),
            speaker_bot_id: entry.speaker_bot_id.clone(),
            text: truncate_chars(text, max_chars),
        })
    }

    fn append_summary_lines(existing: &str, new_lines: &[String]) -> String {
        let mut lines: Vec<String> = existing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        lines.extend(new_lines.iter().cloned());
        loop {
            let total: usize = lines.iter().map(|line| line.chars().count() + 1).sum();
            if lines.len() <= 1 || total <= MAX_SUMMARY_CHARS {
                break;
            }
            lines.remove(0);
        }
        let joined = lines.join("\n");
        if joined.chars().count() > MAX_SUMMARY_CHARS {
            truncate_chars(&joined, MAX_SUMMARY_CHARS)
        } else {
            joined
        }
    }

    /// Fold everything up to `through_entry_id` that is not already summarized
    /// into the room's rolling digest. The caller's cursor only advances after
    /// the entries it passed are covered here, so a quiet room never drops the
    /// previous message between two decisions (or wakes) with neither delta nor
    /// summary carrying it.
    fn refresh_summary(
        &self,
        chat: &Chat,
        entries: &[Arc<zeron_doc::SessionMessageEntry>],
        skip_ids: &HashSet<String>,
        through_entry_id: Option<&str>,
    ) -> RoomSummaryState {
        let current = {
            let state = lock(&self.inner.state);
            state
                .rooms
                .iter()
                .find(|room| room.chat_id == chat.id)
                .map(|room| room.summary.clone())
                .unwrap_or_default()
        };
        let Some(through_id) = through_entry_id else {
            return current;
        };
        let Some(target_index) = entries.iter().position(|entry| entry.id == through_id) else {
            return current;
        };
        let start = match current.through_entry_id.as_deref() {
            Some(id) => entries
                .iter()
                .position(|entry| entry.id == id)
                .map(|index| index + 1)
                .unwrap_or(0),
            None => 0,
        };
        if start > target_index {
            return current;
        }
        let renderable: Vec<(usize, RoomContextMessage)> = (start..=target_index)
            .filter(|&index| !skip_ids.contains(&entries[index].id))
            .filter_map(|index| {
                Self::render_entry(chat, &entries[index], 400).map(|message| (index, message))
            })
            .collect();
        if renderable.is_empty() {
            return current;
        }
        let first_summary = current.through_entry_id.is_none() && current.digest.is_empty();
        let new_lines: Vec<String> = if first_summary {
            // Seed the rolling summary from the newest bounded window, never
            // from an ancient backlog: old history stays outside the prompt.
            let mut lines: Vec<String> = renderable
                .iter()
                .rev()
                .take(SUMMARY_TRIGGER_ENTRIES)
                .map(|(_, message)| {
                    format!(
                        "- {}: {}",
                        message.speaker,
                        truncate_chars(&message.text, 100)
                    )
                })
                .collect();
            lines.reverse();
            lines
        } else {
            renderable
                .iter()
                .map(|(_, message)| {
                    format!(
                        "- {}: {}",
                        message.speaker,
                        truncate_chars(&message.text, 100)
                    )
                })
                .collect()
        };
        let digest = Self::append_summary_lines(&current.digest, &new_lines);
        let through_id = entries[target_index].id.clone();
        let folded = renderable.len() as u64;
        self.update_state(|state| {
            let room = Self::room_state_mut(state, &chat.id);
            room.summary = RoomSummaryState {
                digest,
                through_entry_id: Some(through_id),
                entries_covered: room.summary.entries_covered + folded,
                updated_at: Some(Utc::now()),
            };
            room.summary.clone()
        })
    }

    fn base_after(
        entries: &[Arc<zeron_doc::SessionMessageEntry>],
        cursor: Option<&str>,
        summary_through: Option<&str>,
    ) -> usize {
        let mut base = 0;
        for id in [cursor, summary_through].into_iter().flatten() {
            if let Some(index) = entries.iter().position(|entry| entry.id == id) {
                base = base.max(index + 1);
            }
        }
        base
    }

    fn collect_delta(
        chat: &Chat,
        entries: &[Arc<zeron_doc::SessionMessageEntry>],
        start: usize,
        max_chars: usize,
        max_messages: usize,
        skip_ids: &HashSet<String>,
        text_chars: usize,
    ) -> (Vec<RoomContextMessage>, bool) {
        let mut picked: Vec<RoomContextMessage> = Vec::new();
        let mut used = 0usize;
        let mut truncated = false;
        for entry in entries.iter().skip(start).rev() {
            if skip_ids.contains(&entry.id) {
                continue;
            }
            let Some(message) = Self::render_entry(chat, entry, text_chars) else {
                continue;
            };
            let len = message.speaker.chars().count() + message.text.chars().count() + 6;
            if picked.len() >= max_messages || used + len > max_chars {
                truncated = true;
                break;
            }
            used += len;
            picked.push(message);
        }
        picked.reverse();
        (picked, truncated)
    }

    fn ensure_room_context(
        &self,
        chat: &Chat,
        bot_id: &str,
        skip_ids: &HashSet<String>,
        max_chars: usize,
        max_messages: usize,
    ) -> (
        RoomSummaryState,
        Vec<RoomContextMessage>,
        bool,
        Option<String>,
    ) {
        let entries = self.room_entries(&chat.id);
        let cursor = {
            let state = lock(&self.inner.state);
            state
                .rooms
                .iter()
                .find(|room| room.chat_id == chat.id)
                .and_then(|room| {
                    room.cursors
                        .iter()
                        .find(|cursor| cursor.bot_id == bot_id)
                        .map(|cursor| cursor.last_seen_entry_id.clone())
                })
        };
        let summary = self.refresh_summary(chat, &entries, skip_ids, cursor.as_deref());
        let base = Self::base_after(
            &entries,
            cursor.as_deref(),
            summary.through_entry_id.as_deref(),
        );
        let (messages, truncated) =
            Self::collect_delta(chat, &entries, base, max_chars, max_messages, skip_ids, 400);
        let latest = entries.last().map(|entry| entry.id.clone());
        if let Some(latest) = latest.as_deref() {
            self.advance_participant_cursor(&chat.id, bot_id, latest);
        }
        (summary, messages, truncated, latest)
    }

    fn advance_participant_cursor(&self, chat_id: &str, bot_id: &str, entry_id: &str) {
        self.update_state(|state| {
            let room = Self::room_state_mut(state, chat_id);
            let now = Utc::now();
            if let Some(cursor) = room
                .cursors
                .iter_mut()
                .find(|cursor| cursor.bot_id == bot_id)
            {
                cursor.last_seen_entry_id = entry_id.to_string();
                cursor.updated_at = now;
            } else {
                room.cursors.push(ParticipantCursor {
                    bot_id: bot_id.to_string(),
                    last_seen_entry_id: entry_id.to_string(),
                    updated_at: now,
                });
            }
        });
    }

    fn advance_decision_cursor(&self, chat_id: &str, entry_id: Option<&str>) {
        let Some(entry_id) = entry_id else {
            return;
        };
        self.update_state(|state| {
            let room = Self::room_state_mut(state, chat_id);
            room.decision_cursor = Some(entry_id.to_string());
        });
    }

    /// Initialize (or reset) a newly invited participant's cursor at the
    /// current end of the room, so the invitation is the base it reads from.
    pub fn note_participant_invited(&self, chat_id: &str, bot_id: &str) {
        let entries = self.room_entries(chat_id);
        if let Some(latest) = entries.last().map(|entry| entry.id.clone()) {
            self.advance_participant_cursor(chat_id, bot_id, &latest);
        }
    }

    /// The participant's persisted cursor (last entry it has seen).
    pub fn participant_cursor(&self, chat_id: &str, bot_id: &str) -> Option<String> {
        let state = lock(&self.inner.state);
        state
            .rooms
            .iter()
            .find(|room| room.chat_id == chat_id)
            .and_then(|room| {
                room.cursors
                    .iter()
                    .find(|cursor| cursor.bot_id == bot_id)
                    .map(|cursor| cursor.last_seen_entry_id.clone())
            })
    }

    /// The room's rolling summary (purpose plus the deterministic digest).
    pub fn room_summary(&self, chat_id: &str) -> Option<String> {
        let purpose = self
            .inner
            .workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .and_then(|chat| {
                chat.summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|summary| !summary.is_empty())
                    .map(str::to_owned)
            });
        let digest = {
            let state = lock(&self.inner.state);
            state
                .rooms
                .iter()
                .find(|room| room.chat_id == chat_id)
                .map(|room| room.summary.digest.trim().to_string())
                .unwrap_or_default()
        };
        match (purpose, digest.is_empty()) {
            (Some(purpose), true) => Some(purpose),
            (Some(purpose), false) => Some(format!("{purpose}\n{digest}")),
            (None, false) => Some(digest),
            (None, true) => None,
        }
    }

    fn compose_wake_body(
        &self,
        chat: &Chat,
        bot_id: &str,
        trigger: &str,
        extra: Option<&str>,
        skip_ids: &HashSet<String>,
    ) -> String {
        let title = chat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("this room");
        let purpose = chat
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|summary| !summary.is_empty());
        let (summary, messages, truncated, _) = self.ensure_room_context(
            chat,
            bot_id,
            skip_ids,
            WAKE_DELTA_CHARS,
            WAKE_DELTA_MESSAGES,
        );
        let participants: Vec<String> = chat
            .effective_participants()
            .into_iter()
            .filter(|p| p.is_active())
            .map(|p| {
                let name = zeron_proto::room::participant_name(&p);
                let you = if p.bot_id == bot_id { " (you)" } else { "" };
                format!("{name} (`{}`){you}", p.bot_id)
            })
            .collect();
        let mut body = format!("You were woken in the room \"{title}\" to consider speaking.\n");
        if let Some(purpose) = purpose {
            body.push_str(&format!("Purpose: {purpose}\n"));
        }
        if !participants.is_empty() {
            body.push_str(&format!("Participants: {}\n", participants.join(", ")));
        }
        if summary.digest.trim().is_empty() {
            body.push_str("Room summary: (no older summary yet)\n");
        } else {
            body.push_str(&format!("Room summary:\n{}\n", summary.digest.trim()));
        }
        if messages.is_empty() {
            body.push_str("\nNew since your last look:\n(nothing new — only the trigger below)\n");
        } else {
            body.push_str("\nNew since your last look (oldest first):\n");
            body.push_str(&Self::format_context_messages(&messages, 400));
            if truncated {
                body.push_str("…(older messages are folded into the room summary above)\n");
            }
        }
        if let Some(extra) = extra.filter(|extra| !extra.trim().is_empty()) {
            body.push_str(&format!("\n{extra}\n"));
        }
        body.push_str(&format!("\nTrigger:\n{}\n\n", trigger.trim()));
        body.push_str(
            "What you write in this room is your own utterance in its single transcript. \
             If you have something useful to add, say it briefly with `room_say`; if not, \
             call `stay_silent` or end your turn without posting. Do not repeat another \
             participant's words verbatim.",
        );
        body
    }

    fn format_context_messages(messages: &[RoomContextMessage], _text_chars: usize) -> String {
        let mut out = String::new();
        for message in messages {
            out.push_str(&format!("- {}: {}\n", message.speaker, message.text.trim()));
        }
        out
    }

    /// The wake body for a direct cue or explicit wake (mention, reply,
    /// `wake_participant`, `read_room`), carrying only the delta since the
    /// participant's cursor plus the room summary.
    pub fn wake_body_for(
        &self,
        chat: &Chat,
        bot_id: &str,
        trigger: &str,
        skip_ids: &[String],
    ) -> String {
        let skip: HashSet<String> = skip_ids.iter().cloned().collect();
        self.compose_wake_body(chat, bot_id, trigger, None, &skip)
    }

    /// Record an explicit `wake_participant` call as a strong cue in the same
    /// measurement log the decision path writes.
    pub fn note_explicit_wake(&self, chat_id: &str, sender: &str, bot_id: &str, turn_id: &str) {
        self.update_state(|state| {
            state.metrics.strong_cues += 1;
            state.metrics.woken_total += 1;
            state.log.push(DecisionLog {
                at: Utc::now(),
                chat_id: chat_id.to_string(),
                trigger_id: turn_id.to_string(),
                kind: RoomEventKind::BotMessage,
                sender: sender.to_string(),
                decision_called: false,
                strong_cue: true,
                fallback: false,
                candidates: 0,
                selected: vec![bot_id.to_string()],
                woken: vec![bot_id.to_string()],
                reason: "wake_participant".to_string(),
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
        });
    }

    /// The bounded context for the room's explicit `read_room` tool: summary
    /// plus messages since the participant's cursor, advancing the cursor.
    pub fn read_room_context(
        &self,
        chat: &Chat,
        bot_id: &str,
        limit: Option<usize>,
    ) -> RoomContextView {
        let max_messages = limit.unwrap_or(READ_ROOM_MESSAGES).clamp(1, 50);
        let skip = HashSet::new();
        let (summary, messages, truncated, latest) =
            self.ensure_room_context(chat, bot_id, &skip, READ_ROOM_CHARS, max_messages);
        RoomContextView {
            chat_id: chat.id.clone(),
            title: chat
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned),
            purpose: chat
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|summary| !summary.is_empty())
                .map(str::to_owned),
            summary: summary.digest,
            participants: chat
                .effective_participants()
                .into_iter()
                .filter(|p| p.is_active())
                .map(|p| {
                    format!(
                        "{} (`{}`)",
                        zeron_proto::room::participant_name(&p),
                        p.bot_id
                    )
                })
                .collect(),
            messages,
            cursor: latest,
            truncated,
        }
    }

    /// A person wrote in an explicit room: reset the loop limit/pause, record
    /// the human message, then either handle a strong cue directly or submit
    /// the event to the batch.
    pub fn on_human_message(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        reply_to_id: Option<&str>,
    ) {
        if !self.begin_event(chat_id, message_id) {
            return; // retried delivery: one event, one route
        }
        self.update_state(|state| {
            let room = Self::room_state_mut(state, chat_id);
            room.consecutive_bot_turns = 0;
            room.paused = false;
            state.metrics.human_messages += 1;
        });
        let event = RoomEvent {
            id: message_id.to_string(),
            chat_id: chat_id.to_string(),
            kind: RoomEventKind::HumanMessage,
            sender_name: "The person".to_string(),
            sender_bot_id: None,
            text: text.to_string(),
            reply_to_id: reply_to_id.map(str::to_owned),
        };
        self.route_event(event);
    }

    /// A participant bot posted into an explicit room (already written to the
    /// transcript): route it through strong cues or the batch. `had_mention`
    /// is true when the caller already resolved and woke explicit `@handle`s.
    pub fn on_bot_message(
        &self,
        chat_id: &str,
        bot_id: &str,
        sender_name: &str,
        message_id: &str,
        text: &str,
        reply_to_id: Option<&str>,
        had_mention: bool,
    ) {
        if !self.begin_event(chat_id, message_id) {
            return;
        }
        if self.is_paused(chat_id) {
            self.push_log(DecisionLog {
                at: Utc::now(),
                chat_id: chat_id.to_string(),
                trigger_id: message_id.to_string(),
                kind: RoomEventKind::BotMessage,
                sender: sender_name.to_string(),
                decision_called: false,
                strong_cue: false,
                fallback: false,
                candidates: 0,
                selected: Vec::new(),
                woken: Vec::new(),
                reason: "room is paused after consecutive bot turns".to_string(),
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
            return;
        }
        let event = RoomEvent {
            id: message_id.to_string(),
            chat_id: chat_id.to_string(),
            kind: RoomEventKind::BotMessage,
            sender_name: sender_name.to_string(),
            sender_bot_id: Some(bot_id.to_string()),
            text: text.to_string(),
            reply_to_id: reply_to_id.map(str::to_owned),
        };
        if had_mention {
            // The RPC already woke every resolved mention in this room; a
            // mention is a strong cue and bypasses the decision entirely.
            self.update_state(|state| state.metrics.strong_cues += 1);
            self.push_log(DecisionLog {
                at: Utc::now(),
                chat_id: chat_id.to_string(),
                trigger_id: message_id.to_string(),
                kind: RoomEventKind::BotMessage,
                sender: sender_name.to_string(),
                decision_called: false,
                strong_cue: true,
                fallback: false,
                candidates: 0,
                selected: Vec::new(),
                woken: Vec::new(),
                reason: "mention handled directly".to_string(),
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
            return;
        }
        self.route_event(event);
    }

    fn begin_event(&self, chat_id: &str, event_id: &str) -> bool {
        let key = format!("{chat_id}\u{1f}{event_id}");
        let mut state = lock(&self.inner.state);
        if state.seen_events.iter().any(|seen| seen == &key) {
            return false;
        }
        state.seen_events.push(key);
        true
    }

    /// Resolve the strong cues of an event (reply target, then mentions). If
    /// one names an active participant, wake it immediately in the room and
    /// skip the decision; otherwise put the event in the room's batch.
    fn route_event(&self, event: RoomEvent) {
        let Some(chat) = self
            .inner
            .workspace
            .chat(&event.chat_id)
            .ok()
            .flatten()
            .filter(|chat| !chat.archived && chat.is_explicit_room())
        else {
            return;
        };
        let title = chat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        let mut targets: Vec<(String, String)> = Vec::new(); // (bot_id, display name)
        if let Some(reply_id) = event.reply_to_id.as_deref()
            && let Some(target) = self.reply_target_bot(&chat, reply_id)
            && Some(target.0.as_str()) != event.sender_bot_id.as_deref()
        {
            targets.push(target);
        }
        let mut unresolved_mentions = false;
        // Both strong cues of one message are honoured (spec §3.1 steps 2–3):
        // a reply target and any resolved `@handle` participants each wake
        // once; a message that is both does not drop its mentions.
        if !bot_mention::mentions_in(&event.text).is_empty() {
            let (found, unresolved) = self.resolve_room_mentions(&chat, &event.text);
            unresolved_mentions = !unresolved.is_empty();
            for mention in found {
                if Some(mention.0.as_str()) == event.sender_bot_id.as_deref() {
                    continue;
                }
                if !targets.iter().any(|(id, _)| id == &mention.0) {
                    targets.push(mention);
                }
            }
        }
        if !targets.is_empty() {
            let mut woken = Vec::new();
            for (bot_id, _name) in &targets {
                let from = if event.reply_to_id.is_some()
                    && event.sender_bot_id.is_none()
                    && !bot_mention::mentions_in(&event.text).is_empty()
                {
                    event.sender_name.clone()
                } else if event.reply_to_id.is_some() {
                    format!("{} (replying to you)", event.sender_name)
                } else {
                    event.sender_name.clone()
                };
                let trigger =
                    zeron_proto::room::mention_turn_body(&event.text, title.as_deref(), &from);
                let body =
                    self.wake_body_for(&chat, bot_id, &trigger, std::slice::from_ref(&event.id));
                let turn = self.inner.turns.enqueue(NewTurn::plain(
                    bot_id.clone(),
                    chat.id.clone(),
                    TurnLabel::Mention {
                        chat: title.clone(),
                    },
                    body,
                ));
                self.note_wake_enqueued(&chat.id, bot_id);
                woken.push((bot_id.clone(), turn.id));
            }
            self.update_state(|state| {
                state.metrics.strong_cues += 1;
                state.metrics.woken_total += woken.len() as u64;
            });
            self.push_log(DecisionLog {
                at: Utc::now(),
                chat_id: chat.id.clone(),
                trigger_id: event.id.clone(),
                kind: event.kind,
                sender: event.sender_name.clone(),
                decision_called: false,
                strong_cue: true,
                fallback: false,
                candidates: 0,
                selected: targets.iter().map(|(id, _)| id.clone()).collect(),
                woken: woken.iter().map(|(id, _)| id.clone()).collect(),
                reason: if unresolved_mentions {
                    "strong cue (mention with unresolved names)".to_string()
                } else {
                    "strong cue".to_string()
                },
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
            return;
        }
        // A bot message with an unresolved mention is still addressed at
        // someone; do not let the decision pick a different bot behind it.
        if event.kind == RoomEventKind::BotMessage
            && !bot_mention::mentions_in(&event.text).is_empty()
        {
            self.push_log(DecisionLog {
                at: Utc::now(),
                chat_id: chat.id.clone(),
                trigger_id: event.id.clone(),
                kind: event.kind,
                sender: event.sender_name.clone(),
                decision_called: false,
                strong_cue: false,
                fallback: false,
                candidates: 0,
                selected: Vec::new(),
                woken: Vec::new(),
                reason: "unresolved mention; no decision".to_string(),
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
            return;
        }
        self.submit_batch(event);
    }

    fn submit_batch(&self, event: RoomEvent) {
        let now = tokio::time::Instant::now();
        {
            let mut pending = lock(&self.inner.pending);
            match pending.get_mut(&event.chat_id) {
                Some(batch) => {
                    batch.events.push(event);
                    batch.last = now;
                }
                None => {
                    pending.insert(
                        event.chat_id.clone(),
                        PendingBatch {
                            events: vec![event],
                            first: now,
                            last: now,
                        },
                    );
                }
            }
        }
        self.inner.changed.send_modify(|n| *n += 1);
    }

    fn reply_target_bot(&self, chat: &Chat, reply_id: &str) -> Option<(String, String)> {
        let entries = self
            .inner
            .doc_host
            .open(&chat.id)
            .ok()?
            .doc()
            .read_entries_shared()
            .ok()?;
        let answered = entries.iter().find(|entry| entry.id == reply_id)?;
        let bot_id = answered.speaker_bot_id.as_deref()?;
        let participant = chat.effective_participant(bot_id)?;
        if !participant.is_active() {
            return None;
        }
        let bot = self.inner.workspace.bot(bot_id).ok().flatten()?;
        if bot.is_archived() || bot.device_id != self.inner.doc_host.device_id() {
            return None;
        }
        Some((bot.id.clone(), bot_name(&bot)))
    }

    fn resolve_room_mentions(
        &self,
        chat: &Chat,
        text: &str,
    ) -> (Vec<(String, String)>, Vec<String>) {
        let handles = bot_mention::mentions_in(text);
        let mut mentionable = Vec::new();
        for participant in chat.effective_participants() {
            if !participant.is_active() {
                continue;
            }
            let row = self.inner.workspace.bot(&participant.bot_id).ok().flatten();
            let name = row
                .as_ref()
                .map(bot_name)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| {
                    if participant.name.trim().is_empty() {
                        participant.bot_id.clone()
                    } else {
                        participant.name.clone()
                    }
                });
            mentionable.push(MentionableBot {
                id: participant.bot_id.clone(),
                name,
                archived: row.as_ref().is_some_and(Bot::is_archived),
                subbots: Vec::new(),
            });
        }
        let found = bot_mention::resolve(&handles, &mentionable);
        let targets = found
            .mentions
            .into_iter()
            .filter(|mention| mention.subbot_id.is_none())
            .filter_map(|mention| {
                let bot = self.inner.workspace.bot(&mention.bot_id).ok().flatten()?;
                if bot.is_archived() || bot.device_id != self.inner.doc_host.device_id() {
                    return None;
                }
                Some((mention.bot_id, mention.name))
            })
            .collect();
        let unresolved = found.unresolved.into_iter().map(|u| u.typed).collect();
        (targets, unresolved)
    }

    async fn process_batch(&self, events: Vec<RoomEvent>) {
        let Some(first) = events.first().cloned() else {
            return;
        };
        let chat_id = first.chat_id.clone();
        let Some(chat) = self
            .inner
            .workspace
            .chat(&chat_id)
            .ok()
            .flatten()
            .filter(|chat| !chat.archived && chat.is_explicit_room())
        else {
            return;
        };
        if self.is_paused(&chat_id) {
            return;
        }
        let candidates = self.candidate_participants(&chat);
        if candidates.is_empty() {
            self.push_log(DecisionLog {
                at: Utc::now(),
                chat_id: chat_id.clone(),
                trigger_id: first.id.clone(),
                kind: first.kind,
                sender: first.sender_name.clone(),
                decision_called: false,
                strong_cue: false,
                fallback: false,
                candidates: 0,
                selected: Vec::new(),
                woken: Vec::new(),
                reason: "no joined participants to consider".to_string(),
                input_chars: 0,
                input_tokens_estimate: 0,
                output_chars: 0,
                output_tokens_estimate: 0,
            });
            return;
        }
        let (input, decision_latest, input_over_limit) =
            self.build_input(&chat, &candidates, &events);
        let input_chars = input.chars().count();
        let input_tokens_estimate = estimate_tokens(&input);
        let has_human = events
            .iter()
            .any(|event| event.kind == RoomEventKind::HumanMessage);
        let kind = if has_human {
            RoomEventKind::HumanMessage
        } else {
            RoomEventKind::BotMessage
        };
        let verbosity = self.verbosity(&chat_id);
        let max_wakes = if has_human {
            verbosity.max_human_wakes()
        } else {
            verbosity.max_bot_wakes()
        };
        if max_wakes == 0 {
            // Nothing this event kind may wake without a strong cue: do not
            // spend a decision-model call on an answer that would be clamped
            // to nobody. Keep the room summary/cursor moving for the next
            // real decision.
            let (_, decision_latest, _) = self.build_input(&chat, &candidates, &events);
            self.advance_decision_cursor(&chat_id, decision_latest.as_deref());
            self.update_state(|state| {
                state.metrics.candidate_total += candidates.len() as u64;
                state.log.push(DecisionLog {
                    at: Utc::now(),
                    chat_id: chat_id.clone(),
                    trigger_id: first.id.clone(),
                    kind,
                    sender: first.sender_name.clone(),
                    decision_called: false,
                    strong_cue: false,
                    fallback: false,
                    candidates: candidates.len(),
                    selected: Vec::new(),
                    woken: Vec::new(),
                    reason: format!(
                        "verbosity {} allows no unaddressed wake for a {}",
                        verbosity.as_str(),
                        kind.as_str()
                    ),
                    input_chars: 0,
                    input_tokens_estimate: 0,
                    output_chars: 0,
                    output_tokens_estimate: 0,
                });
            });
            return;
        }
        let candidate_ids: HashSet<String> =
            candidates.iter().map(|(id, _, _)| id.clone()).collect();
        let model = self
            .inner
            .model
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut decision_called = false;
        let mut fallback = false;
        let mut output_chars = 0;
        let mut output_tokens_estimate = 0;
        let mut output_over_limit = false;
        let (selected, reason) = match model {
            Some(model) => {
                decision_called = true;
                self.update_state(|state| state.metrics.decision_calls += 1);
                let timeout = self.timing().decision_timeout;
                let answer = tokio::time::timeout(timeout, model.decide(&input))
                    .await
                    .unwrap_or_else(|_| Err("decision model timed out".to_string()))
                    .and_then(|raw| {
                        output_chars = raw.chars().count();
                        output_tokens_estimate = estimate_tokens(&raw);
                        if output_chars > DECISION_OUTPUT_CHAR_LIMIT
                            || output_tokens_estimate > DECISION_OUTPUT_TOKEN_LIMIT
                        {
                            output_over_limit = true;
                            Err(format!(
                                "decision output exceeded {} chars / {} tokens",
                                DECISION_OUTPUT_CHAR_LIMIT, DECISION_OUTPUT_TOKEN_LIMIT
                            ))
                        } else {
                            parse_decision_output(&raw)
                        }
                    });
                match answer {
                    Ok(output) => {
                        let selected =
                            self.validate_selection(output.wake, &candidate_ids, max_wakes);
                        (selected, output.reason)
                    }
                    Err(error) => {
                        self.update_state(|state| state.metrics.decision_failures += 1);
                        fallback = true;
                        let selected =
                            self.fallback_selection(&chat, &candidates, has_human, max_wakes);
                        (
                            selected,
                            format!("decision failed ({error}); deterministic fallback"),
                        )
                    }
                }
            }
            None => {
                fallback = true;
                let selected = self.fallback_selection(&chat, &candidates, has_human, max_wakes);
                (
                    selected,
                    "decision model is not configured; deterministic fallback".to_string(),
                )
            }
        };
        if fallback {
            self.update_state(|state| state.metrics.fallbacks += 1);
        }
        let mut woken = Vec::new();
        for bot_id in &selected {
            if let Some(turn_id) =
                self.enqueue_decision_wake(&chat, bot_id, &candidates, &events, &selected)
            {
                self.note_wake_enqueued(&chat_id, bot_id);
                woken.push(bot_id.clone());
                tracing::debug!(chat = %chat_id, bot = %bot_id, turn = %turn_id,
                    "room decision wake queued");
            }
        }
        self.update_state(|state| {
            state.metrics.candidate_total += candidates.len() as u64;
            state.metrics.woken_total += woken.len() as u64;
            state.metrics.decision_input_tokens_total += input_tokens_estimate as u64;
            state.metrics.decision_input_tokens_max = state
                .metrics
                .decision_input_tokens_max
                .max(input_tokens_estimate as u64);
            if decision_called {
                state.metrics.decision_output_tokens_total += output_tokens_estimate as u64;
                state.metrics.decision_output_tokens_max = state
                    .metrics
                    .decision_output_tokens_max
                    .max(output_tokens_estimate as u64);
            }
            if input_over_limit
                || input_chars > DECISION_INPUT_CHAR_LIMIT
                || input_tokens_estimate > DECISION_INPUT_TOKEN_LIMIT
            {
                state.metrics.decision_input_over_limit += 1;
            }
            if output_over_limit {
                state.metrics.decision_output_over_limit += 1;
            }
            state.log.push(DecisionLog {
                at: Utc::now(),
                chat_id: chat_id.clone(),
                trigger_id: first.id.clone(),
                kind,
                sender: first.sender_name.clone(),
                decision_called,
                strong_cue: false,
                fallback,
                candidates: candidates.len(),
                selected: selected.clone(),
                woken: woken.clone(),
                reason: reason.clone(),
                input_chars,
                input_tokens_estimate,
                output_chars,
                output_tokens_estimate,
            });
        });
        self.advance_decision_cursor(&chat_id, decision_latest.as_deref());
        tracing::info!(
            chat = %chat_id,
            decision_called,
            fallback,
            candidates = candidates.len(),
            selected = ?selected,
            woken = ?woken,
            input_chars,
            input_tokens_estimate,
            output_chars,
            output_tokens_estimate,
            reason = %reason,
            "room decision"
        );
    }

    fn candidate_participants(&self, chat: &Chat) -> Vec<(String, String, Bot)> {
        let mut out = Vec::new();
        for participant in chat.effective_participants() {
            if participant.status != ParticipantStatus::Member {
                continue;
            }
            let Some(bot) = self
                .inner
                .workspace
                .bot(&participant.bot_id)
                .ok()
                .flatten()
                .filter(|bot| {
                    !bot.is_archived() && bot.device_id == self.inner.doc_host.device_id()
                })
            else {
                continue;
            };
            let name = bot_name(&bot);
            out.push((participant.bot_id.clone(), name, bot));
            if out.len() >= MAX_PARTICIPANTS {
                break;
            }
        }
        out
    }

    fn validate_selection(
        &self,
        raw: Vec<String>,
        candidates: &HashSet<String>,
        max_wakes: usize,
    ) -> Vec<String> {
        let mut selected = Vec::new();
        for id in raw {
            if selected.len() >= max_wakes {
                break;
            }
            if candidates.contains(&id) && !selected.iter().any(|seen| seen == &id) {
                selected.push(id);
            }
        }
        selected
    }

    fn fallback_selection(
        &self,
        chat: &Chat,
        candidates: &[(String, String, Bot)],
        has_human: bool,
        max_wakes: usize,
    ) -> Vec<String> {
        if !has_human || max_wakes == 0 {
            return Vec::new();
        }
        let candidate_ids: HashSet<&str> =
            candidates.iter().map(|(id, _, _)| id.as_str()).collect();
        let entries = match self
            .inner
            .doc_host
            .open(&chat.id)
            .ok()
            .and_then(|handle| handle.doc().read_entries_shared().ok())
        {
            Some(entries) => entries,
            None => return Vec::new(),
        };
        for entry in entries.iter().rev() {
            if entry.role != MessageRole::Assistant {
                continue;
            }
            let Some(speaker) = entry.speaker_bot_id.as_deref() else {
                continue;
            };
            if candidate_ids.contains(speaker) {
                return vec![speaker.to_string()];
            }
        }
        Vec::new()
    }

    fn build_input(
        &self,
        chat: &Chat,
        candidates: &[(String, String, Bot)],
        events: &[RoomEvent],
    ) -> (String, Option<String>, bool) {
        let title = chat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("this room");
        let entries = self.room_entries(&chat.id);
        let skip_ids: HashSet<String> = events.iter().map(|event| event.id.clone()).collect();
        let decision_cursor = {
            let state = lock(&self.inner.state);
            state
                .rooms
                .iter()
                .find(|room| room.chat_id == chat.id)
                .and_then(|room| room.decision_cursor.clone())
        };
        let summary = self.refresh_summary(chat, &entries, &skip_ids, decision_cursor.as_deref());
        let purpose = chat
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|summary| !summary.is_empty());
        let mut header = format!("Title: {title}");
        if let Some(purpose) = purpose {
            header.push_str(&format!("\nPurpose: {purpose}"));
        }
        if !summary.digest.trim().is_empty() {
            header.push_str(&format!("\nRoom summary:\n{}", summary.digest.trim()));
        }
        let header = truncate_chars(&header, MAX_HEADER_CHARS);
        let mut profiles = String::new();
        for (id, name, bot) in candidates {
            let mut line = format!(
                "- {name} (botId: `{id}`; handle: @{})",
                bot_mention::handle_of(&bot.name, &bot.id)
            );
            let profile = self.profile_text(bot);
            if !profile.is_empty() {
                line.push_str(&format!(" — {profile}"));
            }
            let state = if self.inner.sessions.turn_in_flight_actor(&chat.id, id) {
                "working"
            } else {
                "idle"
            };
            line.push_str(&format!("; state: {state}"));
            if let Some(last) = entries.iter().rev().find(|entry| {
                entry.role == MessageRole::Assistant
                    && entry.speaker_bot_id.as_deref() == Some(id.as_str())
            }) {
                let at = DateTime::from_timestamp_millis(last.created_at)
                    .map(|at| {
                        let mins = (Utc::now() - at).num_minutes().max(0);
                        if mins < 1 {
                            "just now".to_string()
                        } else if mins < 60 {
                            format!("{mins}m ago")
                        } else {
                            format!("{}h ago", mins / 60)
                        }
                    })
                    .unwrap_or_else(|| "recently".to_string());
                line.push_str(&format!("; last spoke: {at}"));
            } else {
                line.push_str("; last spoke: never");
            }
            profiles.push_str(&truncate_chars(&line, MAX_PROFILE_CHARS));
            profiles.push('\n');
        }
        let mut trigger = String::new();
        for event in events {
            let sender = if let Some(bot) = event.sender_bot_id.as_deref() {
                format!("{} (`{bot}`)", event.sender_name)
            } else {
                event.sender_name.clone()
            };
            let text = truncate_chars(event.text.trim(), MAX_TRIGGER_CHARS / events.len().max(1));
            trigger.push_str(&format!(
                "- {} from {sender}: {text}\n",
                event.kind.as_str()
            ));
        }
        let trigger = truncate_chars(trigger.trim_end(), MAX_TRIGGER_CHARS);
        // The decision context is the delta since the room's last decision
        // (bounded), never the full history; the rolling summary carries what
        // was folded earlier.
        let fixed_chars =
            header.chars().count() + profiles.chars().count() + trigger.chars().count() + 1_200; // prompt template + headings
        let context_budget = MAX_CONTEXT_CHARS
            .min(DECISION_INPUT_CHAR_LIMIT.saturating_sub(fixed_chars))
            .max(0);
        let base = Self::base_after(
            &entries,
            decision_cursor.as_deref(),
            summary.through_entry_id.as_deref(),
        );
        let (messages, truncated) =
            Self::collect_delta(chat, &entries, base, context_budget, 12, &skip_ids, 500);
        let recent = if messages.is_empty() {
            "(no earlier messages)".to_string()
        } else {
            let mut text = Self::format_context_messages(&messages, 500);
            if truncated {
                text.push_str("…(older messages are in the room summary above)\n");
            }
            text
        };
        let input = format!(
            "You route a shared chat room's messages. Decide which joined participants, if any, \
             should be woken to consider speaking next. A participant may stay silent on its turn. \
             For a bot's message, wake someone only when it clearly needs another participant; \
             the default is nobody. Never choose a bot that is not listed.\n\n\
             Reply with ONLY strict JSON, no prose and no code fence: \
             {{\"wake\":[\"botId\"],\"reason\":\"short reason\"}}.\n\n\
             ## Room\n{header}\n\n\
             ## Participants (joined, capped)\n{profiles}\n\
             ## Recent context (bounded delta; machinery rows omitted)\n{recent}\n\n\
             ## Trigger\n{trigger}\n"
        );
        let (input, input_over_limit) = clamp_decision_input(input);
        let latest = entries.last().map(|entry| entry.id.clone());
        (input, latest, input_over_limit)
    }

    fn profile_text(&self, bot: &Bot) -> String {
        let mut pieces = Vec::new();
        let mut projects: Vec<String> = bot
            .projects
            .iter()
            .map(|link| {
                match link
                    .role
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                {
                    Some(role) => format!("{role} ({})", link.space_id),
                    None => link.space_id.clone(),
                }
            })
            .collect();
        projects.sort();
        projects.dedup();
        if !projects.is_empty() {
            let shown: Vec<String> = projects.into_iter().take(2).collect();
            pieces.push(format!("projects: {}", shown.join(", ")));
        }
        if !bot.skills.is_empty() {
            let mut skills = bot.skills.clone();
            skills.sort();
            skills.truncate(3);
            pieces.push(format!("skills: {}", skills.join(", ")));
        }
        // A short first paragraph from the bot's BOTS.md (never the full file).
        if let Some(home) = bot.home.as_deref() {
            if let Ok(text) = std::fs::read_to_string(Path::new(home).join("BOTS.md")) {
                let snippet = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| {
                        !line.is_empty() && !line.starts_with('#') && !line.starts_with("---")
                    })
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                if !snippet.is_empty() {
                    pieces.push(truncate_chars(&snippet, 120));
                }
            }
        }
        if pieces.is_empty() {
            pieces.push(format!(
                "runs {} / {}",
                bot.backend.harness.as_str(),
                bot.backend.model.as_deref().unwrap_or("default model")
            ));
        }
        pieces.join("; ")
    }

    fn wake_body(
        &self,
        chat: &Chat,
        bot_id: &str,
        candidates: &[(String, String, Bot)],
        events: &[RoomEvent],
        selected: &[String],
    ) -> String {
        let names: Vec<String> = candidates
            .iter()
            .filter(|(id, _, _)| selected.iter().any(|chosen| chosen == id))
            .map(|(id, name, _)| format!("{name} (`{id}`)"))
            .collect();
        let extra =
            (names.len() > 1).then(|| format!("Also woken in this round: {}", names.join(", ")));
        let mut trigger = String::new();
        for event in events {
            let sender = if let Some(bot) = event.sender_bot_id.as_deref() {
                format!("{} (`{bot}`)", event.sender_name)
            } else {
                event.sender_name.clone()
            };
            trigger.push_str(&format!(
                "- {} from {sender}: {}\n",
                event.kind.as_str(),
                truncate_chars(event.text.trim(), 600)
            ));
        }
        let skip: HashSet<String> = events.iter().map(|event| event.id.clone()).collect();
        self.compose_wake_body(chat, bot_id, trigger.trim(), extra.as_deref(), &skip)
    }

    fn enqueue_decision_wake(
        &self,
        chat: &Chat,
        bot_id: &str,
        candidates: &[(String, String, Bot)],
        events: &[RoomEvent],
        selected: &[String],
    ) -> Option<String> {
        let body = self.wake_body(chat, bot_id, candidates, events, selected);
        // A busy bot has one turn waiting: fold this wake's additional context
        // into it instead of stacking another turn for the same actor.
        let pending = self.inner.turns.of_chat_bot(&chat.id, bot_id);
        if let Some(existing) = pending.into_iter().find(|turn| turn.claimed_at.is_none()) {
            let add = format!("\n\n{}", body.trim());
            if self.inner.turns.amend(&existing.id, &add) {
                return Some(existing.id);
            }
        }
        let title = chat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let turn = self.inner.turns.enqueue(NewTurn::plain(
            bot_id.to_string(),
            chat.id.clone(),
            TurnLabel::Room { chat: title },
            body,
        ));
        Some(turn.id)
    }

    fn note_wake_enqueued(&self, chat_id: &str, bot_id: &str) {
        let key = (chat_id.to_string(), bot_id.to_string());
        *lock(&self.inner.pending_wakes).entry(key).or_insert(0) += 1;
    }

    fn push_log(&self, log: DecisionLog) {
        self.update_state(|state| state.log.push(log));
    }

    /// Before a bot utterance is written (the `RoomSay` path): suppress a
    /// verbatim duplicate of a recent bot utterance (normalized exact match
    /// within the duplicate window), and record the speech otherwise. Returns
    /// `false` when the utterance is a duplicate and must not be posted.
    pub fn allow_bot_speech(
        &self,
        chat_id: &str,
        bot_id: &str,
        message_id: &str,
        text: &str,
    ) -> bool {
        let normalized = normalize_for_duplicate(text);
        if normalized.is_empty() {
            return true;
        }
        let window = self.timing().duplicate_window;
        let now = Utc::now();
        let duplicate = {
            let mut state = lock(&self.inner.state);
            let cutoff =
                now - chrono::Duration::from_std(window).unwrap_or(chrono::Duration::minutes(10));
            state
                .recent_speeches
                .retain(|row| row.at >= cutoff && row.at <= now + chrono::Duration::minutes(1));
            let already = state
                .recent_speeches
                .iter()
                .any(|row| row.chat_id == chat_id && row.message_id == message_id);
            if already {
                return true;
            }
            let duplicate = state.recent_speeches.iter().any(|row| {
                row.chat_id == chat_id
                    && row.normalized == normalized
                    && row.message_id != message_id
            });
            if duplicate {
                state.metrics.duplicate_suppressed += 1;
            } else {
                state.recent_speeches.push(SpeechRecord {
                    chat_id: chat_id.to_string(),
                    bot_id: bot_id.to_string(),
                    message_id: message_id.to_string(),
                    normalized,
                    at: now,
                });
            }
            duplicate
        };
        if duplicate {
            tracing::info!(chat = %chat_id, bot = %bot_id, message = %message_id,
                "a verbatim duplicate room utterance was suppressed");
            return false;
        }
        self.note_bot_speech(chat_id, bot_id);
        true
    }

    /// A bot turn wrote a non-empty assistant utterance in a room (the session
    /// path): count it once per turn/message for the loop limit and metrics.
    /// Does not suppress already-streamed text; `RoomSay` uses
    /// [`Self::allow_bot_speech`] for the pre-post guard.
    pub fn note_bot_turn_speech(&self, chat_id: &str, bot_id: &str, message_id: &str, text: &str) {
        let chat = self.inner.workspace.chat(chat_id).ok().flatten();
        if !chat.is_some_and(|chat| chat.is_explicit_room()) {
            return;
        }
        let normalized = normalize_for_duplicate(text);
        if normalized.is_empty() {
            return;
        }
        let now = Utc::now();
        let new_row = {
            let mut state = lock(&self.inner.state);
            if state
                .recent_speeches
                .iter()
                .any(|row| row.chat_id == chat_id && row.message_id == message_id)
            {
                return;
            }
            state.recent_speeches.push(SpeechRecord {
                chat_id: chat_id.to_string(),
                bot_id: bot_id.to_string(),
                message_id: message_id.to_string(),
                normalized,
                at: now,
            });
            true
        };
        if new_row {
            self.note_bot_speech(chat_id, bot_id);
        }
    }

    fn note_bot_speech(&self, chat_id: &str, bot_id: &str) {
        let limit = *lock(&self.inner.consecutive_limit);
        let paused_now = self.update_state(|state| {
            state.metrics.speech_count += 1;
            state.metrics.bot_messages += 1;
            let consecutive = {
                let room = Self::room_state_mut(state, chat_id);
                room.consecutive_bot_turns = room.consecutive_bot_turns.saturating_add(1);
                room.consecutive_bot_turns
            };
            let max = &mut state.metrics.consecutive_bot_turns_max;
            *max = (*max).max(consecutive as u64);
            if consecutive >= limit {
                let room = Self::room_state_mut(state, chat_id);
                let fired = !room.paused;
                room.paused = true;
                if fired {
                    state.metrics.pauses += 1;
                }
                fired
            } else {
                false
            }
        });
        let key = (chat_id.to_string(), bot_id.to_string());
        if lock(&self.inner.pending_wakes).contains_key(&key) {
            lock(&self.inner.spoke_since_wake).insert(key);
        }
        if paused_now {
            let text = format!(
                "The room paused after {limit} consecutive bot messages without the person. \
                 It wakes again when the person writes."
            );
            let key = format!("room-pause-{chat_id}-{limit}-{}", self.metrics().pauses);
            let _ = self
                .inner
                .doc_host
                .push_room_audit_event(chat_id, Some(&key), &text);
            tracing::warn!(chat = %chat_id, limit, "room paused at its consecutive bot turn limit");
        }
    }

    /// A bot actor's turn in a room settled: if it was a decision wake and the
    /// actor added no speech, count the silence.
    pub fn note_actor_turn_settled(&self, chat_id: &str, bot_id: &str) {
        let chat = self.inner.workspace.chat(chat_id).ok().flatten();
        if !chat.is_some_and(|chat| chat.is_explicit_room()) {
            return;
        }
        let key = (chat_id.to_string(), bot_id.to_string());
        let mut pending = lock(&self.inner.pending_wakes);
        let Some(count) = pending.get_mut(&key) else {
            return;
        };
        let spoke = lock(&self.inner.spoke_since_wake).remove(&key);
        *count = count.saturating_sub(1);
        if *count == 0 {
            pending.remove(&key);
        }
        drop(pending);
        if !spoke {
            self.update_state(|state| state.metrics.silence_count += 1);
        }
    }

    /// A bot left or was kicked: forget its pending wake meter and cursor so a
    /// later re-invitation starts fresh.
    pub fn clear_actor(&self, chat_id: &str, bot_id: &str) {
        let key = (chat_id.to_string(), bot_id.to_string());
        lock(&self.inner.pending_wakes).remove(&key);
        lock(&self.inner.spoke_since_wake).remove(&key);
        self.update_state(|state| {
            if let Some(room) = state.rooms.iter_mut().find(|room| room.chat_id == chat_id) {
                room.cursors.retain(|cursor| cursor.bot_id != bot_id);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_output_is_strict_json() {
        let parsed =
            parse_decision_output(r#"{"wake":["ada","bo"],"reason":"they own it"}"#).unwrap();
        assert_eq!(parsed.wake, vec!["ada", "bo"]);
        assert_eq!(parsed.reason, "they own it");
        assert!(
            parse_decision_output(
                r#"```json
{"wake":[],"reason":"no"}
```"#
            )
            .is_err()
        );
        assert!(parse_decision_output(r#"{"wake":[],"reason":"no","extra":1}"#).is_err());
        assert!(parse_decision_output(r#"{"wake":["ada"]} trailing"#).is_err());
        assert!(parse_decision_output(r#"{"wake":[42],"reason":"no"}"#).is_err());
        assert!(parse_decision_output(r#"{"reason":"missing wake"}"#).is_err());
    }

    #[test]
    fn duplicate_normalization_ignores_case_space_and_punctuation() {
        assert_eq!(
            normalize_for_duplicate("  Yes, agreed!! "),
            normalize_for_duplicate("yes agreed")
        );
        assert_ne!(
            normalize_for_duplicate("Yes, agreed"),
            normalize_for_duplicate("No, I disagree")
        );
    }

    #[test]
    fn verbosity_bounds_match_the_design_defaults() {
        assert_eq!(RoomVerbosity::Normal.max_human_wakes(), 1);
        assert_eq!(RoomVerbosity::Lively.max_human_wakes(), 2);
        assert_eq!(RoomVerbosity::Quiet.max_human_wakes(), 0);
        assert_eq!(RoomVerbosity::Normal.max_bot_wakes(), 0);
        assert_eq!(RoomVerbosity::Lively.max_bot_wakes(), 1);
        assert_eq!(RoomVerbosity::Quiet.max_bot_wakes(), 0);
    }

    #[test]
    fn decision_input_limit_flag_is_measured_before_clamping() {
        let (clamped, over) = clamp_decision_input("x".repeat(DECISION_INPUT_CHAR_LIMIT + 1));
        assert!(over, "overflow is measured before truncation");
        assert!(clamped.chars().count() <= DECISION_INPUT_CHAR_LIMIT);
        let (fits, over) = clamp_decision_input("short decision input".to_string());
        assert!(!over);
        assert_eq!(fits, "short decision input");
    }
}
