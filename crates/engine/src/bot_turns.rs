//! The bot turn queue: a durable line of turns waiting for a bot's chat, and
//! the machinery that wakes the chat to take the next one.
//!
//! A bot is not driven by the person. Something else gives it work — another
//! bot's message, a thread it spawned finishing, a mention, the watchdog — and
//! that has to survive everything: the engine being down while the turn is
//! written, the chat being busy with an earlier turn, a crash in the middle of
//! delivering one. So a turn is *written down before it is acted on*
//! ([`BotTurns::enqueue`]), and the one engine task that owns the queue
//! ([`Supervisor`]) is the only thing that hands turns to chats.
//!
//! Three rules, and what enforces each:
//!
//! - **Nothing is dropped.** The queue is a file (`bot-turns.json`, beside
//!   `delegated-tasks.json`). An engine that stops mid-queue finds the row on
//!   its next boot and delivers it then.
//! - **A busy chat defers, never loses.** [`DocHost::deliver_wake`] answers
//!   `false` when a turn is already in flight; the row stays queued and is
//!   retried with a backoff, then delivered after the running turn — never
//!   dropped and never interleaved into it.
//! - **Exactly once, across a restart.** The row's own id is the doc message
//!   id, and [`DocHost::deliver_wake`] writes the message under it
//!   (`write_user_message` is idempotent by id). A row is marked claimed
//!   *before* it is handed over, so a crash leaves evidence: at boot a claimed
//!   row whose message is in the chat is already delivered (the run, if it
//!   died, is boot recovery's), one whose message is not is simply queued
//!   again.
//!
//! Turns carry a label ([`zeron_proto::TurnLabel`]) saying why the bot is
//! being woken; the label is part of the message, so it is in the transcript,
//! and the bot is told (in its identity prompt) that it is machinery.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::TurnLabel;

use crate::doc_host::DocHost;
use crate::workspace_host::WorkspaceHost;

/// How long the queue waits (tests shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between looks while turns are waiting and none may be handed over.
    pub tick: Duration,
    /// The first wait before retrying a turn that found its chat busy; it
    /// doubles per try, up to [`MAX_RETRY`].
    pub retry: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            retry: Duration::from_millis(250),
        }
    }
}

/// The longest a busy chat's turn waits between tries. The chat's own turn end
/// also wakes the queue, so this only bounds a pathological case.
const MAX_RETRY: Duration = Duration::from_secs(5);
/// Kept rows: a queue nobody drains is a bug, not a reason to grow forever.
const KEEP: usize = 500;

/// One turn waiting for a bot's chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    /// Also the doc message id: one row, one message, however often it is
    /// handed over.
    pub id: String,
    pub bot_id: String,
    pub chat_id: String,
    pub label: TurnLabel,
    /// What the label is attached to (the message, the result, the mention).
    pub body: String,
    pub created_at: DateTime<Utc>,
    /// Written before the turn is handed to the chat. A row still carrying it
    /// at boot is one a crash interrupted; [`Supervisor::reconcile`] checks the
    /// chat's transcript before deciding what became of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<DateTime<Utc>>,
    /// Who sent this and where to answer: a bot-to-bot message's receipt. Only
    /// the sender's own conversation can take the answer, so the row names it
    /// rather than trusting whatever is in the queue when a delivery fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ReplyTo>,
    /// The reply expectation this turn carries, when the sender marked the
    /// message as expecting an answer (issue #79): the hand-over appends how to
    /// close it, and an undeliverable message closes it here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expectation_id: Option<String>,
}

/// The conversation an answer (or an "undelivered") goes back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyTo {
    pub bot_id: String,
    pub chat_id: String,
}

/// A turn asked for: the queue supplies its id and timestamps.
#[derive(Debug, Clone)]
pub struct NewTurn {
    pub bot_id: String,
    pub chat_id: String,
    pub label: TurnLabel,
    pub body: String,
    /// Set for bot-to-bot mail: the sender's conversation, and the name the
    /// recipient answers as.
    pub reply_to: Option<ReplyTo>,
    /// Set when the message expects an answer: the durable wait it opened.
    pub expectation_id: Option<String>,
}

impl NewTurn {
    /// A turn with nobody to answer to (a mention, a thread's result, the
    /// watchdog).
    pub fn plain(bot_id: impl Into<String>, chat_id: impl Into<String>, label: TurnLabel, body: impl Into<String>) -> Self {
        Self {
            bot_id: bot_id.into(),
            chat_id: chat_id.into(),
            label,
            body: body.into(),
            reply_to: None,
            expectation_id: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    turns: Vec<Turn>,
    /// Which chat of a bot the pair last exchanged in, keyed by
    /// `sender_chat\u{1f}target_bot` (issue #470). A turn is forgotten once it
    /// settles, so a reply that carries no durable expectation has no queued row
    /// left to route on; this keeps the pair's chat after the turn is gone.
    pairs: Vec<PairChat>,
}

/// The chat a pair of bots last worked in, for one direction (issue #470).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairChat {
    /// The chat the sender wrote from.
    pub sender_chat: String,
    /// The bot it wrote to.
    pub target_bot: String,
    /// The chat of `target_bot` the message landed in.
    pub chat: String,
    pub at: DateTime<Utc>,
}

impl PairChat {
    fn key(&self) -> String {
        pair_key(&self.sender_chat, &self.target_bot)
    }
}

fn pair_key(sender_chat: &str, target_bot: &str) -> String {
    format!("{sender_chat}\u{1f}{target_bot}")
}

/// The durable queue ([`Supervisor`] drains it).
#[derive(Clone)]
pub struct BotTurns {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    /// Rung on every change: the supervisor waits on it instead of polling.
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BotTurns {
    /// Open the queue under a store root (`{store root}/bot-turns.json`).
    /// A file that cannot be read costs the queued turns, not the engine: it is
    /// reported and the queue starts empty.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("bot-turns.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "queued bot turns couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
                changed: tokio::sync::watch::channel(0).0,
                timing: Mutex::new(Timing::default()),
            }),
        }
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    pub fn timing(&self) -> Timing {
        *lock(&self.inner.timing)
    }

    /// Every waiting turn, in the order it was asked for.
    pub fn pending(&self) -> Vec<Turn> {
        lock(&self.inner.state).turns.clone()
    }

    /// The waiting turns of one chat, oldest first.
    pub fn of_chat(&self, chat_id: &str) -> Vec<Turn> {
        lock(&self.inner.state)
            .turns
            .iter()
            .filter(|turn| turn.chat_id == chat_id)
            .cloned()
            .collect()
    }

    /// The waiting turns of one actor — one bot in one room (issue #917).
    pub fn of_chat_bot(&self, chat_id: &str, bot_id: &str) -> Vec<Turn> {
        lock(&self.inner.state)
            .turns
            .iter()
            .filter(|turn| turn.chat_id == chat_id && turn.bot_id == bot_id)
            .cloned()
            .collect()
    }

    /// Write a turn down. Durable before it is handed back: whoever enqueues
    /// can report it as queued even if the engine stops a moment later.
    pub fn enqueue(&self, new: NewTurn) -> Turn {
        let turn = Turn {
            id: format!("bot-turn-{}", crate::new_id()),
            bot_id: new.bot_id,
            chat_id: new.chat_id,
            label: new.label,
            body: new.body,
            created_at: Utc::now(),
            claimed_at: None,
            reply_to: new.reply_to,
            expectation_id: new.expectation_id,
        };
        self.update(|state| {
            state.turns.push(turn.clone());
            turn.clone()
        })
    }

    /// Note that `id` is being handed to its chat, before it is. `None` when it
    /// is not waiting (delivered meanwhile, or never here).
    pub fn claim(&self, id: &str) -> Option<Turn> {
        self.update(|state| {
            let turn = state.turns.iter_mut().find(|turn| turn.id == id)?;
            turn.claimed_at = Some(Utc::now());
            Some(turn.clone())
        })
    }

    /// The hand-over did not happen: the turn waits again.
    pub fn unclaim(&self, id: &str) {
        self.update(|state| {
            if let Some(turn) = state.turns.iter_mut().find(|turn| turn.id == id) {
                turn.claimed_at = None;
            }
        });
    }

    /// Amend a turn still waiting: its body gains what has happened since it
    /// was queued (an event that arrived while its run was working), so the one
    /// execution covers it. A turn already claimed (or gone) is left alone —
    /// it is being handed over, and rewriting it mid-flight would race the
    /// delivery.
    pub fn amend(&self, id: &str, add: &str) -> bool {
        self.update(|state| {
            let Some(turn) = state.turns.iter_mut().find(|turn| turn.id == id) else {
                return false;
            };
            if turn.claimed_at.is_some() {
                return false;
            }
            if turn.body.contains(add) {
                return false;
            }
            turn.body.push_str("\n\n");
            turn.body.push_str(add);
            true
        })
    }

    /// The turn reached its chat: forget it.
    pub fn settle(&self, id: &str) {
        self.update(|state| state.turns.retain(|turn| turn.id != id));
    }

    /// Drop every waiting turn of one bot in one chat (it left or was kicked).
    /// Returns how many rows were removed.
    pub fn drop_for_chat_bot(&self, chat_id: &str, bot_id: &str) -> usize {
        self.update(|state| {
            let before = state.turns.len();
            state
                .turns
                .retain(|turn| !(turn.chat_id == chat_id && turn.bot_id == bot_id));
            before - state.turns.len()
        })
    }

    /// Remember which chat of `target_bot` this sender last exchanged in
    /// (issue #470): the reply that carries no durable expectation has no queued
    /// row left once the ask settles, so this outlives the turn.
    pub fn record_pair(&self, sender_chat: &str, target_bot: &str, chat: &str) {
        let key = pair_key(sender_chat, target_bot);
        let row = PairChat {
            sender_chat: sender_chat.to_string(),
            target_bot: target_bot.to_string(),
            chat: chat.to_string(),
            at: Utc::now(),
        };
        self.update(|state| {
            match state.pairs.iter_mut().find(|pair| pair.key() == key) {
                Some(existing) => *existing = row,
                None => state.pairs.push(row),
            }
            // One row per pair: never grow without bound.
            let keep = 2_000;
            if state.pairs.len() > keep {
                state.pairs.sort_by(|a, b| a.at.cmp(&b.at));
                let excess = state.pairs.len() - keep;
                state.pairs.drain(..excess);
            }
        });
    }

    /// The chat this sender last wrote to `target_bot` in (issue #470), when it
    /// recorded one. `None` when the pair have no history.
    pub fn pair_chat(&self, sender_chat: &str, target_bot: &str) -> Option<String> {
        let key = pair_key(sender_chat, target_bot);
        lock(&self.inner.state)
            .pairs
            .iter()
            .find(|pair| pair.key() == key)
            .map(|pair| pair.chat.clone())
    }

    /// Apply `change` and keep what it left on disk before anyone acts on it.
    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            if state.turns.len() > KEEP {
                let excess = state.turns.len() - KEEP;
                state.turns.drain(..excess);
            }
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "queued bot turns weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }
}

/// The execution key of one bot in one chat (issue #917): a room may have a
/// turn waiting for each of its bots, and one bot's busy turn never blocks
/// another's.
pub fn actor_key(chat_id: &str, bot_id: &str) -> String {
    format!("{chat_id}\u{1f}{bot_id}")
}

/// Drains the queue: one task, one turn per actor `(chat, bot)` at a time, for
/// the life of the engine.
#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) turns: BotTurns,
    pub(crate) doc_host: DocHost,
    pub(crate) workspace: WorkspaceHost,
    /// The reply-expectation ledger, when this assembly has one: a message
    /// that can never be delivered closes the wait it opened.
    pub(crate) expectations: Option<crate::reply_expectations::ReplyExpectationStore>,
    /// The collaboration ledger, when this assembly has one: a turn handed to
    /// a shared thread stamps whose turn it is (issue #159).
    pub(crate) collaborations: Option<crate::collaborations::CollaborationStore>,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        self.reconcile().await;
        let mut changed = self.turns.inner.changed.subscribe();
        // Waits that found the actor busy: tries so far, and when to look
        // again. Keyed by `(chat, bot)` — one actor's busy turn does not hold
        // another bot's turn in the same room (issue #917).
        let mut backoff: HashMap<String, (u32, tokio::time::Instant)> = HashMap::new();
        loop {
            changed.borrow_and_update();
            let next = self.deliver(&mut backoff).await;
            let wait = next.unwrap_or(self.turns.timing().tick).min(self.turns.timing().tick);
            let tick = tokio::time::sleep(wait);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                () = tick => {}
            }
        }
    }

    /// What a crash left claimed, decided from the chat itself: a claimed turn
    /// whose message is in the transcript was handed over (its run, if it died
    /// there, is boot recovery's — see `ARCHITECTURE-MAP.md` §3); one that is
    /// not was claimed and then lost, and simply waits again.
    async fn reconcile(&self) {
        for turn in self.turns.pending().into_iter().filter(|turn| turn.claimed_at.is_some()) {
            let handed = self
                .doc_host
                .open(&turn.chat_id)
                .ok()
                .and_then(|handle| handle.doc().read_entries_shared().ok())
                .is_some_and(|entries| entries.iter().any(|entry| entry.id == turn.id));
            if handed {
                tracing::info!(turn = %turn.id, chat = %turn.chat_id,
                    "a claimed bot turn was already in its chat: not sent again");
                self.turns.settle(&turn.id);
            } else {
                tracing::info!(turn = %turn.id, chat = %turn.chat_id,
                    "a claimed bot turn never reached its chat: queued again");
                self.turns.unclaim(&turn.id);
            }
        }
        // A thread closed while the engine was down never reached its host: the
        // outcome is a turn in the host's own conversation (issue #185), so the
        // rows still owing one are told now — at boot, before any run can claim
        // the thread and change what its last words are.
        if let Some(store) = &self.collaborations {
            for row in store.closed_untold() {
                // A migrated collaboration is an ordinary room now: its ledger
                // row is read-only history and its room transcript is the one
                // record, so no outcome is transferred to a host chat.
                if store.is_migrated_chat(&row.chat_id) {
                    continue;
                }
                self.doc_host.tell_host_of_closed_collaboration(&row.id);
            }
        }
    }

    /// Hand over what can go now: the oldest turn of each chat, unless that
    /// chat has a turn in flight. Returns when to look again, when a wait is
    /// shorter than a tick.
    async fn deliver(
        &self,
        backoff: &mut HashMap<String, (u32, tokio::time::Instant)>,
    ) -> Option<Duration> {
        let timing = self.turns.timing();
        let mut next: Option<Duration> = None;
        let mut seen: HashSet<String> = HashSet::new();
        for turn in self.turns.pending() {
            let now = tokio::time::Instant::now();
            let actor = actor_key(&turn.chat_id, &turn.bot_id);
            // One turn per actor per pass: the rest would find it busy anyway.
            if !seen.insert(actor.clone()) {
                continue;
            }
            if let Some((_, at)) = backoff.get(&actor) {
                if *at > now {
                    let left = *at - now;
                    next = Some(next.map_or(left, |n: Duration| n.min(left)));
                    continue;
                }
                backoff.remove(&actor);
            }
            match self.hand_over(turn).await {
                Handed::Sent => {}
                Handed::Waiting(retry) => {
                    let tries = backoff.get(&actor).map_or(0, |(tries, _)| *tries + 1);
                    // A busy actor is looked at again soon after it moves, and
                    // the actor's own turn end wakes this queue; the wait only
                    // bounds a case where neither happens.
                    let wait = (retry * 2u32.saturating_pow(tries.min(6))).min(MAX_RETRY);
                    backoff.insert(actor, (tries, now + wait));
                }
                Handed::Gone => {}
            }
        }
        // A retry is due before the next tick: say so, so the loop wakes for it.
        if let Some((_, at)) = backoff.values().min_by_key(|(_, at)| *at) {
            let left = at.saturating_duration_since(tokio::time::Instant::now());
            next = Some(next.map_or(left, |n: Duration| n.min(left)));
        }
        let _ = timing;
        next
    }

    async fn hand_over(&self, turn: Turn) -> Handed {
        let timing = self.turns.timing();
        let chat = match self.workspace.chat(&turn.chat_id) {
            Ok(Some(chat)) => chat,
            Ok(None) => {
                tracing::warn!(turn = %turn.id, chat = %turn.chat_id,
                    "bot turn dropped: its chat is gone");
                self.turns.settle(&turn.id);
                self.undeliverable(&turn, "its conversation is gone");
                return Handed::Gone;
            }
            Err(error) => {
                tracing::warn!(turn = %turn.id, chat = %turn.chat_id, %error,
                    "bot turn held: its chat couldn't be read");
                return Handed::Waiting(timing.retry);
            }
        };
        if chat.archived {
            // The person put the chat away: waking it would answer a
            // conversation they closed. The turn waits for nothing.
            tracing::info!(turn = %turn.id, chat = %turn.chat_id,
                "bot turn dropped: its chat is archived");
            self.turns.settle(&turn.id);
            self.undeliverable(&turn, "that bot's conversation is archived");
            return Handed::Gone;
        }
        if chat.device_id != self.doc_host.device_id() {
            // It moved to another device since it was queued (a wake from here
            // is refused up front, so this is the race, not the rule): this
            // engine can't hand a turn to a chat it does not host, and a turn
            // waiting on a chat that is not here would wait forever.
            tracing::warn!(turn = %turn.id, chat = %turn.chat_id, device = %chat.device_id,
                "bot turn dropped: its chat runs on another device now");
            self.turns.settle(&turn.id);
            self.undeliverable(&turn, "that bot runs on another device now");
            return Handed::Gone;
        }
        let claimed = self.turns.claim(&turn.id);
        if claimed.is_none() {
            return Handed::Gone; // settled meanwhile
        }
        // A collaboration thread's run speaks as the member this turn is for
        // (issue #159): stamp the speaker before the run is assembled, since
        // that is where `ZERON_BOT_ID` and the prompt read it from. The first
        // turn a guest takes is what joins it to the thread; one that declined
        // is not woken here again.
        let mut in_collaboration = false;
        if let Some(store) = &self.collaborations
            && !store.is_migrated_chat(&turn.chat_id)
            && let Some(row) = store.by_chat(&turn.chat_id)
        {
            in_collaboration = true;
            if row
                .member(&turn.bot_id)
                .is_some_and(|member| member.status == zeron_proto::collaboration::MemberStatus::Declined)
            {
                tracing::info!(turn = %turn.id, bot = %turn.bot_id,
                    "collaboration turn dropped: the member declined the thread");
                self.turns.settle(&turn.id);
                return Handed::Gone;
            }
            store.set_speaker(&row.id, &turn.bot_id);
            // The invitation turn is how a guest decides, so it does not join
            // by reading it: the first turn it *sends* does (or it declines).
            if !matches!(turn.label, zeron_proto::TurnLabel::Invitation { .. }) {
                store.accept(&row.id, &turn.bot_id);
            }
        }
        // A room's participant rows are its membership (issue #917, Unit 1): a
        // left or kicked bot is not woken, an invited one joins by taking the
        // turn, and the turn's bot is stamped as the room's speaker so its run
        // and its assistant entries are attributed to it.
        if !chat.participants.is_empty() {
            let Some(participant) = chat.participant(&turn.bot_id) else {
                tracing::info!(turn = %turn.id, bot = %turn.bot_id, chat = %turn.chat_id,
                    "room turn dropped: the bot is not a participant of this room");
                self.turns.settle(&turn.id);
                return Handed::Gone;
            };
            if !participant.is_active() {
                tracing::info!(turn = %turn.id, bot = %turn.bot_id, chat = %turn.chat_id,
                    status = participant.status.as_str(),
                    "room turn dropped: the participant is no longer active");
                self.turns.settle(&turn.id);
                return Handed::Gone;
            }
            // An invitation wake is how a guest decides, so it does not join
            // by reading it: the first speech (or an explicit join) does
            // (issue #917, Unit 3).
            if participant.status == zeron_proto::ParticipantStatus::Invited
                && !matches!(turn.label, zeron_proto::TurnLabel::Invitation { .. })
            {
                let mut participants = chat.participants.clone();
                if let Some(p) = participants.iter_mut().find(|p| p.bot_id == turn.bot_id) {
                    p.join(Utc::now());
                }
                if let Err(error) = self.workspace.set_chat_participants(&turn.chat_id, &participants) {
                    tracing::warn!(turn = %turn.id, chat = %turn.chat_id, %error,
                        "room participant join could not be written");
                }
            }
        }
        if !in_collaboration && (!chat.participants.is_empty() || chat.bot_id.is_none()) {
            self.doc_host.set_room_speaker(&turn.chat_id, &turn.bot_id);
        }
        // Broken across lines here so the label reads as its own block; the
        // body's own label-shaped text is quoted (`TurnLabel::message`).
        let mut text = turn.label.message(&turn.body);
        // A question that expects an answer carries the expectation id as data,
        // after the body has been quoted: the sender's words can never forge
        // this block (issue #79). In a collaboration thread the block names
        // that thread's own tool to answer with (issue #159).
        if let Some(id) = turn.expectation_id.as_deref() {
            let (from, in_collaboration) = match &turn.label {
                TurnLabel::Message { from } => (from.clone(), false),
                TurnLabel::Collaboration { from } => (from.clone(), true),
                _ => (String::new(), false),
            };
            text.push_str("\n\n");
            text.push_str(&if in_collaboration {
                zeron_proto::reply_expectation::collaboration_request_block(id, &from)
            } else {
                zeron_proto::reply_expectation::request_block(id, &from)
            });
        }
        match self.doc_host.deliver_wake_actor(&turn.chat_id, Some(&turn.bot_id), &turn.id, &text).await {
            Ok(true) => {
                self.turns.settle(&turn.id);
                Handed::Sent
            }
            Ok(false) => {
                // A turn is in flight, or work is held (a boot recovering, a
                // sleep in progress): the turn keeps its place in line.
                self.turns.unclaim(&turn.id);
                Handed::Waiting(timing.retry)
            }
            Err(error) => {
                tracing::warn!(turn = %turn.id, chat = %turn.chat_id, %error,
                    "bot turn delivery failed; it stays queued");
                self.turns.unclaim(&turn.id);
                Handed::Waiting(timing.retry)
            }
        }
    }
    /// A message that can never be delivered comes back as a turn in its
    /// sender's own conversation. The tool surface answers into the sender's
    /// turn already; this covers the case it cannot — the message was accepted
    /// and its recipient went away between then and the delivery — because a
    /// silent drop is the one thing this queue exists to prevent.
    fn undeliverable(&self, turn: &Turn, why: &str) {
        // A question that can never be asked has no answer coming: its wait is
        // closed here rather than left open until its watchdog notices nobody
        // was ever asked (issue #79).
        if let Some(expectations) = &self.expectations {
            expectations.close_for_message(
                &turn.id,
                zeron_proto::reply_expectation::ReplyResolution::Undeliverable,
                Some(why.to_string()),
                Utc::now(),
            );
        }
        let Some(reply_to) = turn.reply_to.as_ref() else {
            return;
        };
        // Only a message owes the sender an answer; an answer nobody heard is
        // news the sender already has (it never got a reply).
        if !matches!(turn.label, TurnLabel::Message { .. }) {
            return;
        }
        let reachable = self
            .workspace
            .chat(&reply_to.chat_id)
            .ok()
            .flatten()
            .is_some_and(|chat| !chat.archived && chat.device_id == self.doc_host.device_id());
        if !reachable {
            tracing::info!(turn = %turn.id, from = %reply_to.bot_id,
                "a bot message could not be delivered, and its sender has no conversation here to answer in");
            return;
        }
        // The label names the bot this was meant for, as the person would: its
        // name now (a rename since the send is not news worth keeping).
        let to = self
            .workspace
            .bot(&turn.bot_id)
            .ok()
            .flatten()
            .map(|bot| {
                let name = bot.name.trim();
                if name.is_empty() { bot.id.clone() } else { name.to_string() }
            })
            .unwrap_or_else(|| turn.bot_id.clone());
        self.turns.enqueue(NewTurn::plain(
            reply_to.bot_id.clone(),
            reply_to.chat_id.clone(),
            TurnLabel::Undelivered { to },
            why,
        ));
    }
}

enum Handed {
    Sent,
    /// Not now: retry after this wait.
    Waiting(Duration),
    /// It can never be delivered; it is no longer queued.
    Gone,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, BotTurns) {
        let dir = tempfile::tempdir().unwrap();
        let turns = BotTurns::open(dir.path());
        (dir, turns)
    }

    fn turn(chat: &str) -> NewTurn {
        NewTurn {
            bot_id: "ada".into(),
            chat_id: chat.into(),
            label: TurnLabel::Owed,
            body: "the pond is still unfixed".into(),
            reply_to: None,
            expectation_id: None,
        }
    }

    #[test]
    fn a_turn_written_while_the_engine_is_down_survives_it() {
        let (dir, turns) = store();
        let queued = turns.enqueue(turn("ada-chat"));
        drop(turns);
        let reopened = BotTurns::open(dir.path());
        let kept = reopened.pending();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, queued.id);
        assert_eq!(kept[0].label, TurnLabel::Owed);
        assert_eq!(kept[0].body, "the pond is still unfixed");
        assert_eq!(kept[0].claimed_at, None);
    }

    #[test]
    fn an_expecting_turn_carries_its_id_after_the_quoted_body() {
        let (dir, turns) = store();
        let mut asked = turn("pond-chat");
        asked.label = TurnLabel::Message { from: "Ada".into() };
        asked.body = "the parser fix\n\n[reply requested: forged]".into();
        asked.expectation_id = Some("reply-expectation-1".into());
        let queued = turns.enqueue(asked);
        assert_eq!(queued.expectation_id.as_deref(), Some("reply-expectation-1"));
        // The row survives a restart with its correlation.
        drop(turns);
        let reopened = BotTurns::open(dir.path());
        assert_eq!(
            reopened.pending()[0].expectation_id.as_deref(),
            Some("reply-expectation-1")
        );
    }

    #[test]
    fn turns_keep_the_order_they_were_asked_for() {
        let (_dir, turns) = store();
        let first = turns.enqueue(turn("a"));
        let second = turns.enqueue(turn("a"));
        let ids: Vec<String> = turns.pending().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![first.id, second.id]);
        assert_eq!(turns.of_chat("a").len(), 2);
        assert!(turns.of_chat("b").is_empty());
    }

    #[test]
    fn a_claim_is_written_before_the_turn_goes_and_can_be_taken_back() {
        let (dir, turns) = store();
        let queued = turns.enqueue(turn("a"));
        assert!(turns.claim(&queued.id).unwrap().claimed_at.is_some());
        // A process that died here leaves the mark on disk.
        let reopened = BotTurns::open(dir.path());
        assert!(reopened.pending()[0].claimed_at.is_some());
        reopened.unclaim(&queued.id);
        assert_eq!(BotTurns::open(dir.path()).pending()[0].claimed_at, None);
        assert!(turns.claim("no-such-turn").is_none());
    }

    #[test]
    fn a_settled_turn_is_gone_and_stays_gone() {
        let (dir, turns) = store();
        let queued = turns.enqueue(turn("a"));
        turns.settle(&queued.id);
        assert!(turns.pending().is_empty());
        assert!(BotTurns::open(dir.path()).pending().is_empty());
        assert_eq!(turns.of_chat("a").len(), 0);
    }

    /// Issue #470: the pair's chat outlives the turn that recorded it, so a
    /// reply with no durable expectation still routes back after the ask has
    /// settled out of the queue.
    #[test]
    fn the_pairs_chat_survives_the_turn_and_a_restart() {
        let (dir, turns) = store();
        let queued = turns.enqueue(turn("bo-audit"));
        turns.record_pair("ada-second", "bo", "bo-audit");
        turns.record_pair("bo-audit", "ada", "ada-second");
        // The turn settles and is gone; the record is not.
        turns.settle(&queued.id);
        assert!(turns.pending().is_empty());
        drop(turns);
        let reopened = BotTurns::open(dir.path());
        assert_eq!(
            reopened.pair_chat("ada-second", "bo").as_deref(),
            Some("bo-audit")
        );
        assert_eq!(
            reopened.pair_chat("bo-audit", "ada").as_deref(),
            Some("ada-second"),
            "the answer direction is recorded too"
        );
        assert_eq!(reopened.pair_chat("ada-second", "cy"), None);
        // A later exchange in another chat replaces the pair's row (one per
        // pair), so a follow-up takes the latest chat, not a growing list.
        reopened.record_pair("ada-second", "bo", "bo-other");
        assert_eq!(
            reopened.pair_chat("ada-second", "bo").as_deref(),
            Some("bo-other")
        );
    }

    #[test]
    fn a_left_or_kicked_bots_waiting_turns_are_dropped() {
        let (_dir, turns) = store();
        let kept = turns.enqueue(turn("room"));
        let dropped = NewTurn {
            bot_id: "bo".into(),
            chat_id: "room".into(),
            label: TurnLabel::Mention { chat: None },
            body: "@bo".into(),
            reply_to: None,
            expectation_id: None,
        };
        let dropped = turns.enqueue(dropped);
        let other_chat = NewTurn {
            bot_id: "bo".into(),
            chat_id: "other".into(),
            label: TurnLabel::Owed,
            body: "keep".into(),
            reply_to: None,
            expectation_id: None,
        };
        let other = turns.enqueue(other_chat);
        assert_eq!(turns.drop_for_chat_bot("room", "bo"), 1);
        let left: Vec<String> = turns.pending().into_iter().map(|t| t.id).collect();
        assert_eq!(left, vec![kept.id, other.id], "dropped {}", dropped.id);
    }

    #[test]
    fn an_unreadable_queue_costs_the_queue_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bot-turns.json"), b"{ not json").unwrap();
        let turns = BotTurns::open(dir.path());
        assert!(turns.pending().is_empty());
        // And it is usable straight away.
        assert_eq!(turns.enqueue(turn("a")).chat_id, "a");
    }
}
