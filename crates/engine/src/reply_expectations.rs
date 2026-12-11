//! Reply expectations: the durable ledger of questions bots are waiting on,
//! and the watchdog that raises the ones nothing is closing (issue #79).
//!
//! Mail between bots is durable for delivery (ADR 0008): the message is a turn
//! in the recipient's queue. This is the other half, the *expectation*: a
//! sender that marks a message as expecting an answer gets a row here, tied to
//! the turn it queued, and the row is what says — after a restart, after a
//! compaction, days later — that a question is outstanding, to whom, since
//! when, and how it ended ([`zeron_proto::reply_expectation`]).
//!
//! Two pieces, the same shape as the commitment ledger (ADR 0018):
//!
//! - **the ledger** ([`ReplyExpectationStore`], `reply-expectations.json`
//!   beside `bot-turns.json`): one file, one lock, one atomic write. Open rows
//!   are never pruned; closed ones are the audit trail and are bounded.
//! - **the watchdog** ([`Supervisor`]): one task for the life of the engine. It
//!   looks at open rows whose `check_at` has come and raises the owner's
//!   attention with one compact `[owed]` turn ([`TurnLabel::Owed`]) — the same
//!   label the commitment watchdog uses — and then moves `check_at` out by
//!   [`Timing::recheck`], so a quiet question comes round once a window rather
//!   than on every tick.
//!
//! It is not a planner and not an executor. Nothing here answers, asks again
//! or decides what the question means: a reply, a decline, a cancellation and
//! an undeliverable message close the row where they happen (`rpc::bots`,
//! `bot_turns`), and the watchdog only wakes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::commitment::CommitmentWake;
use zeron_proto::reply_expectation::{
    DEFAULT_CHECK_MINUTES, ReplyExpectation, ReplyExpectationClosing, ReplyExpectationStatus,
    ReplyResolution, collaboration_owed_body, owed_body,
};
use zeron_proto::view::session_stale;
use zeron_proto::{SessionStatus, TurnLabel};

use crate::bot_turns::NewTurn;
use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// Closed rows kept as the audit trail. Open rows are never pruned.
const KEEP_CLOSED: usize = 2_000;

/// How the watchdog looks, and how long a raised question rests (tests
/// shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The shortest wait between looks.
    pub tick: Duration,
    /// The longest wait, however far off the next check is: a laptop waking
    /// from sleep has to notice.
    pub max_sleep: Duration,
    /// How long after a wake the same expectation may be raised again: one
    /// `[owed]` turn per window, not one per tick.
    pub recheck: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            max_sleep: Duration::from_secs(30),
            recheck: Duration::from_secs(30 * 60),
        }
    }
}

/// A row asked for: the store supplies the id, timestamps and check time.
#[derive(Debug, Clone)]
pub struct NewExpectation {
    pub sender_bot_id: String,
    pub sender_chat_id: String,
    pub recipient_bot_id: String,
    pub recipient_chat_id: String,
    /// The turn the question was queued as (the recipient's doc message id).
    pub message_turn_id: String,
    /// The question's words, as sent: the store keeps a preview of it as the
    /// row's subject and the words themselves (bounded) as its body.
    pub subject: String,
}

/// What a close did. A second close of the same row is not a rewrite: it says
/// what the row already ended as, so a duplicated delivery of the same answer
/// is harmless.
#[derive(Debug, Clone, PartialEq)]
pub enum CloseOutcome {
    Closed(ReplyExpectation),
    AlreadyClosed(ReplyExpectation),
}

impl CloseOutcome {
    pub fn row(&self) -> &ReplyExpectation {
        match self {
            Self::Closed(row) | Self::AlreadyClosed(row) => row,
        }
    }

    pub fn changed(&self) -> bool {
        matches!(self, Self::Closed(_))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    expectations: Vec<ReplyExpectation>,
}

/// The durable ledger. Every method writes before it returns, so a caller that
/// has an answer has it on disk.
#[derive(Clone)]
pub struct ReplyExpectationStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    /// Rung on every change: the watchdog waits on it instead of polling.
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ReplyExpectationStore {
    /// Open the ledger under a profile's store root. A file that cannot be
    /// read costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("reply-expectations.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "reply expectations couldn't be read; starting over");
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

    /// The path the ledger is written to (tests, and a later surface's
    /// diagnostics).
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    pub fn timing(&self) -> Timing {
        *lock(&self.inner.timing)
    }

    /// Every row, open and closed, oldest first.
    pub fn all(&self) -> Vec<ReplyExpectation> {
        lock(&self.inner.state).expectations.clone()
    }

    /// The expectations a conversation is waiting on (it asked): open and
    /// closed, oldest first.
    pub fn of_chat(&self, chat_id: &str) -> Vec<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .filter(|row| row.sender_chat_id == chat_id)
            .cloned()
            .collect()
    }

    /// The rows still owed.
    pub fn open_all(&self) -> Vec<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .filter(|row| row.is_open())
            .cloned()
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .find(|row| row.id == id)
            .cloned()
    }

    /// The open expectation the turn `turn_id` carried, if there is one.
    pub fn open_for_message(&self, turn_id: &str) -> Option<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .find(|row| row.is_open() && row.message_turn_id == turn_id)
            .cloned()
    }

    /// The open expectations one bot's conversation is waiting on: what an
    /// answer from it would close.
    pub fn open_for_recipient(
        &self,
        sender_chat_id: &str,
        recipient_chat_id: &str,
    ) -> Vec<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .filter(|row| {
                row.is_open()
                    && row.sender_chat_id == sender_chat_id
                    && row.recipient_chat_id == recipient_chat_id
            })
            .cloned()
            .collect()
    }

    /// Every open question delivered to `recipient_chat_id`, whoever asked it
    /// and from whichever chat: a reply is matched against the bot it answers,
    /// not against the chat that bot happened to ask from (issue #180).
    pub fn open_for_recipient_chat(&self, recipient_chat_id: &str) -> Vec<ReplyExpectation> {
        lock(&self.inner.state)
            .expectations
            .iter()
            .filter(|row| row.is_open() && row.recipient_chat_id == recipient_chat_id)
            .cloned()
            .collect()
    }

    /// The id the next row will be written under: a caller that has to name the
    /// expectation in the turn it is about to queue (the send path does) takes
    /// it first, then creates the row with [`Self::create_with_id`].
    pub fn next_id(&self) -> String {
        format!("reply-expectation-{}", crate::new_id())
    }

    /// Write a new expectation down. The message turn it belongs to is the
    /// correlation key: a second create for the same turn returns the row that
    /// already exists (`created == false`) instead of minting a duplicate.
    pub fn create(
        &self,
        new: NewExpectation,
        now: DateTime<Utc>,
    ) -> Result<(ReplyExpectation, bool), String> {
        let id = self.next_id();
        self.create_with_id(id, new, now)
    }

    /// [`Self::create`] under an id the caller minted (so the turn that carries
    /// the question can name it before either row exists).
    pub fn create_with_id(
        &self,
        id: String,
        new: NewExpectation,
        now: DateTime<Utc>,
    ) -> Result<(ReplyExpectation, bool), String> {
        if new.message_turn_id.trim().is_empty() {
            return Err("a reply expectation needs the message turn it belongs to".into());
        }
        if new.sender_chat_id.trim().is_empty() || new.recipient_chat_id.trim().is_empty() {
            return Err("a reply expectation names both conversations".into());
        }
        if let Some(existing) = self.open_for_message(&new.message_turn_id) {
            return Ok((existing, false));
        }
        let row = ReplyExpectation {
            id,
            sender_bot_id: new.sender_bot_id,
            sender_chat_id: new.sender_chat_id,
            recipient_bot_id: new.recipient_bot_id,
            recipient_chat_id: new.recipient_chat_id,
            message_turn_id: new.message_turn_id,
            subject: zeron_proto::reply_expectation::preview(&new.subject),
            body: zeron_proto::reply_expectation::body(&new.subject),
            status: ReplyExpectationStatus::Pending,
            check_at: now + chrono::Duration::minutes(DEFAULT_CHECK_MINUTES),
            closing: None,
            wake: CommitmentWake::default(),
            created_at: now,
            updated_at: now,
        };
        Ok((
            self.update(|state| {
                state.expectations.push(row.clone());
                row
            }),
            true,
        ))
    }

    /// Close an expectation with an auditable disposition. A row that is
    /// already closed is not rewritten: the outcome says what it ended as.
    pub fn close(
        &self,
        id: &str,
        resolution: ReplyResolution,
        note: Option<String>,
        reply_turn_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<CloseOutcome, String> {
        let note = note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        // The open check and the write are one step: a reply and a decline
        // racing on the same wait leave one winner, and the other is told the
        // row is already closed rather than reporting a close it didn't make.
        let outcome = self.change(id, |row| {
            if !row.is_open() {
                return None;
            }
            row.status = resolution.status();
            row.closing = Some(ReplyExpectationClosing {
                resolution,
                note,
                reply_turn_id,
                at: now,
            });
            Some(())
        });
        match (outcome, self.get(id)) {
            (Some(Some(())), Some(row)) => Ok(CloseOutcome::Closed(row)),
            (Some(None), Some(row)) => Ok(CloseOutcome::AlreadyClosed(row)),
            _ => Err(format!("no such reply expectation: {id}")),
        }
    }

    /// Close the expectation a message turn carried, when it is still open.
    /// `None` when that turn never expected a reply (or its row is gone).
    pub fn close_for_message(
        &self,
        turn_id: &str,
        resolution: ReplyResolution,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Option<CloseOutcome> {
        let row = self.open_for_message(turn_id)?;
        self.close(&row.id, resolution, note, None, now).ok()
    }

    /// Note that the watchdog raised `id`: the turn it queued, and when the
    /// wait may be raised again.
    pub fn record_wake(
        &self,
        id: &str,
        turn_id: &str,
        check_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        self.change(id, |row| {
            row.wake.count = row.wake.count.saturating_add(1);
            row.wake.last_wake_at = Some(now);
            row.wake.last_wake_turn_id = Some(turn_id.to_string());
            row.check_at = check_at;
        });
    }

    /// Move a wait's next look without raising anyone: the watchdog looked and
    /// could not (the owner is gone, archived, or its conversation is not here
    /// to queue for). Without this, a due row it cannot raise is re-examined
    /// every tick for as long as it stays open. Also how a check is made due
    /// sooner, which is what a test of the overdue path does.
    pub fn defer_until(&self, id: &str, check_at: DateTime<Utc>) {
        self.change(id, |row| row.check_at = check_at);
    }

    /// Subscribe to the ledger's changes (the watchdog's wake-up).
    pub(crate) fn watch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    /// Apply `change` to one row and keep what it left on disk. `None` when
    /// there is no such row.
    fn change<T>(&self, id: &str, change: impl FnOnce(&mut ReplyExpectation) -> T) -> Option<T> {
        self.update(|state| {
            let row = state.expectations.iter_mut().find(|row| row.id == id)?;
            let out = change(row);
            row.updated_at = Utc::now();
            Some(out)
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            prune(&mut state);
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "reply expectations weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }
}

/// Keep the audit trail bounded: open rows always stay, closed ones go oldest
/// first past [`KEEP_CLOSED`].
fn prune(state: &mut State) {
    let closed: usize = state
        .expectations
        .iter()
        .filter(|row| !row.is_open())
        .count();
    let excess = closed.saturating_sub(KEEP_CLOSED);
    if excess == 0 {
        return;
    }
    let doomed: Vec<String> = state
        .expectations
        .iter()
        .filter(|row| !row.is_open())
        .take(excess)
        .map(|row| row.id.clone())
        .collect();
    state.expectations.retain(|row| !doomed.contains(&row.id));
}

/// The watchdog: one task for the life of the engine.
pub struct Supervisor {
    pub expectations: ReplyExpectationStore,
    pub doc_host: DocHost,
    pub workspace: WorkspaceHost,
    pub sessions: SessionsEngine,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut changed = self.expectations.watch();
        loop {
            changed.borrow_and_update();
            let next = self.look().await;
            let timing = self.expectations.timing();
            let wait = next
                .unwrap_or(timing.tick)
                .min(timing.max_sleep)
                .max(Duration::from_millis(1));
            let tick = tokio::time::sleep(wait);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                () = tick => {}
            }
        }
    }

    /// One look. Returns how long it may sleep, when the next check is sooner
    /// than a tick.
    async fn look(&self) -> Option<Duration> {
        let now = Utc::now();
        let live = self.live_chats(now);
        let waiting: HashSet<String> = self
            .doc_host
            .bot_turns()
            .map(|turns| turns.pending().into_iter().map(|turn| turn.id).collect())
            .unwrap_or_default();
        let mut soonest: Option<DateTime<Utc>> = None;
        for row in self.expectations.open_all() {
            if !row.is_due(now) {
                soonest = Some(
                    soonest.map_or(row.check_at, |have: DateTime<Utc>| have.min(row.check_at)),
                );
                continue;
            }
            // Somebody is already on it: either conversation has live work, or
            // the turn the last wake queued is still waiting.
            if live.contains(&row.sender_chat_id)
                || live.contains(&row.recipient_chat_id)
                || self.wake_is_waiting(&row, &waiting)
            {
                continue;
            }
            let recheck = self.expectations.timing().recheck;
            let next = now + chrono::Duration::from_std(recheck).unwrap_or_default();
            if self.wake(&row, now) {
                soonest = Some(soonest.map_or(next, |have: DateTime<Utc>| have.min(next)));
            } else {
                // Nobody could be raised (the owner is gone, archived, or its
                // conversation is not here): the wait stays owed, but looking
                // at it again every tick would only repeat the same miss, and
                // log it, five seconds at a time.
                self.expectations.defer_until(&row.id, next);
                soonest = Some(soonest.map_or(next, |have: DateTime<Utc>| have.min(next)));
            }
        }
        soonest.map(|at| at.signed_duration_since(now).to_std().unwrap_or_default())
    }

    /// The chats with work in flight right now, by the same reading the
    /// commitment and thread supervisors use.
    fn live_chats(&self, now: DateTime<Utc>) -> HashSet<String> {
        let sessions = self
            .workspace
            .merged_sessions(&self.sessions.watch_sessions());
        sessions
            .into_iter()
            .filter(|row| {
                matches!(
                    row.activity_status(),
                    SessionStatus::Working | SessionStatus::AwaitingInput
                ) && !session_stale(row, now)
            })
            .map(|row| row.chat_id)
            .collect()
    }

    /// Whether the turn the last wake queued is still on the queue (queued, or
    /// claimed mid-hand-over): one wake per wait at a time.
    fn wake_is_waiting(&self, row: &ReplyExpectation, waiting: &HashSet<String>) -> bool {
        row.wake
            .last_wake_turn_id
            .as_deref()
            .is_some_and(|turn| waiting.contains(turn))
    }

    /// Wake the sender with a compact `[owed]` turn, and record it in the same
    /// breath (the row moves its `check_at` with the wake, so a crash after
    /// the enqueue cannot raise the same wait twice at once).
    fn wake(&self, row: &ReplyExpectation, now: DateTime<Utc>) -> bool {
        let Some(turns) = self.doc_host.bot_turns() else {
            tracing::warn!(expectation = %row.id, "the bot turn queue is not wired here");
            return false;
        };
        let bot = match self.workspace.bot(&row.sender_bot_id) {
            Ok(Some(bot)) => bot,
            Ok(None) => {
                tracing::warn!(expectation = %row.id, bot = %row.sender_bot_id,
                    "a reply expectation's owner is gone; nothing to wake");
                return false;
            }
            Err(error) => {
                tracing::warn!(expectation = %row.id, %error, "the wait's owner couldn't be read");
                return false;
            }
        };
        if bot.is_archived() {
            return false;
        }
        // Where the wait is raised: the chat it was asked in (issue #159). Mail
        // asks in the asker's own conversation, so there the two coincide; a
        // question asked in a collaboration thread is raised *in that thread*,
        // where the answer will arrive and where `collaboration_say` is
        // offered. Raising it in the asker's own conversation instead would
        // copy the thread's words out of the shared transcript — the one thing
        // a collaboration exists to prevent.
        let thread = self
            .doc_host
            .collaborations()
            .and_then(|store| store.by_chat(&row.sender_chat_id));
        let chat_id = match thread.as_ref() {
            Some(thread) if thread.is_open() => row.sender_chat_id.clone(),
            Some(thread) => {
                // A closed thread takes no turns and its words are history: the
                // wait is raised nowhere rather than leaked out of it.
                tracing::info!(expectation = %row.id, collaboration = %thread.id,
                    "a thread wait outlived its thread; not raised in the owner's conversation");
                return false;
            }
            // The chat that asked (issue #425's Phase 3): a wait is raised
            // where the ask came from, and a bot has no main conversation to
            // fall back to. A chat that is gone hands the wake to the bot's
            // workroom — never to a conversation it does not own.
            None => {
                let live = row.sender_chat_id.clone();
                match self
                    .workspace
                    .chat(&live)
                    .ok()
                    .flatten()
                    .filter(|chat| !chat.archived)
                {
                    Some(_) => live,
                    None => match crate::bots::workroom_chat(&self.workspace, &bot) {
                        Ok(chat_id) => chat_id,
                        Err(error) => {
                            tracing::warn!(expectation = %row.id, bot = %row.sender_bot_id, %error,
                                "the wait's workroom couldn't be made");
                            return false;
                        }
                    },
                }
            },
        };
        let recipient = self
            .workspace
            .bot(&row.recipient_bot_id)
            .ok()
            .flatten()
            .map(|bot| {
                let name = bot.name.trim();
                if name.is_empty() {
                    bot.id.clone()
                } else {
                    name.to_string()
                }
            })
            .unwrap_or_else(|| row.recipient_bot_id.clone());
        let body = match thread.as_ref() {
            Some(_) => collaboration_owed_body(row, &recipient, now),
            None => owed_body(row, &recipient, now),
        };
        let turn = turns.enqueue(NewTurn::plain(
            row.sender_bot_id.clone(),
            chat_id,
            TurnLabel::Owed,
            body,
        ));
        let recheck = self.expectations.timing().recheck;
        let next = now
            + chrono::Duration::from_std(recheck).unwrap_or_else(|_| chrono::Duration::minutes(30));
        self.expectations.record_wake(&row.id, &turn.id, next, now);
        tracing::info!(expectation = %row.id, bot = %row.sender_bot_id, turn = %turn.id,
            "the watchdog woke a bot about a reply it is waiting for");
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(message_turn_id: &str) -> NewExpectation {
        NewExpectation {
            sender_bot_id: "ada".into(),
            sender_chat_id: "ada-chat".into(),
            recipient_bot_id: "pond".into(),
            recipient_chat_id: "pond-chat".into(),
            message_turn_id: message_turn_id.into(),
            subject: "the parser fix\nis it in?".into(),
        }
    }

    fn store() -> (tempfile::TempDir, ReplyExpectationStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ReplyExpectationStore::open(dir.path());
        (dir, store)
    }

    #[test]
    fn an_expectation_survives_a_store_opened_again() {
        let (dir, store) = store();
        let now = Utc::now();
        let (asked, created) = store.create(ask("bot-turn-1"), now).expect("stored");
        assert!(created);
        assert_eq!(asked.subject, "the parser fix is it in?");
        assert!(asked.is_open());
        drop(store);

        let reopened = ReplyExpectationStore::open(dir.path());
        let read = reopened.get(&asked.id).expect("still there");
        assert_eq!(read.message_turn_id, "bot-turn-1");
        assert_eq!(read.status, ReplyExpectationStatus::Pending);
        assert_eq!(reopened.open_all().len(), 1);
    }

    #[test]
    fn one_message_turn_makes_one_expectation() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (first, created) = store.create(ask("bot-turn-1"), now).unwrap();
        assert!(created);
        let (again, created) = store.create(ask("bot-turn-1"), now).unwrap();
        assert!(!created, "the same turn does not mint a second row");
        assert_eq!(again.id, first.id);
        assert_eq!(store.all().len(), 1);
        // Another turn is another question.
        let (other, created) = store.create(ask("bot-turn-2"), now).unwrap();
        assert!(created);
        assert_ne!(other.id, first.id);
    }

    #[test]
    fn a_close_happens_once_and_a_second_one_is_not_a_rewrite() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (asked, _) = store.create(ask("bot-turn-1"), now).unwrap();
        let first = store
            .close(
                &asked.id,
                ReplyResolution::Answered,
                None,
                Some("bot-turn-2".into()),
                now,
            )
            .expect("closed");
        assert!(first.changed());
        assert_eq!(first.row().status, ReplyExpectationStatus::Answered);
        assert_eq!(
            first
                .row()
                .closing
                .as_ref()
                .unwrap()
                .reply_turn_id
                .as_deref(),
            Some("bot-turn-2")
        );
        let second = store
            .close(&asked.id, ReplyResolution::Declined, None, None, now)
            .expect("a second close is answered, not a rewrite");
        assert!(!second.changed());
        assert_eq!(second.row().status, ReplyExpectationStatus::Answered);
        assert_eq!(
            second.row().closing.as_ref().unwrap().resolution,
            ReplyResolution::Answered
        );
        assert!(store.open_all().is_empty());
        assert!(
            store
                .close("no-such-row", ReplyResolution::Answered, None, None, now)
                .is_err()
        );
    }

    #[test]
    fn an_undeliverable_message_closes_its_own_expectation_only() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (asked, _) = store.create(ask("bot-turn-1"), now).unwrap();
        let (other, _) = store.create(ask("bot-turn-2"), now).unwrap();
        let closed = store
            .close_for_message("bot-turn-1", ReplyResolution::Undeliverable, None, now)
            .expect("the row it carried");
        assert_eq!(closed.row().status, ReplyExpectationStatus::Undeliverable);
        assert!(
            store
                .close_for_message("bot-turn-9", ReplyResolution::Undeliverable, None, now)
                .is_none()
        );
        let left = store.open_all();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, other.id);
        assert!(store.get(&asked.id).unwrap().closing.is_some());
    }

    #[test]
    fn an_answer_is_matched_by_the_two_conversations_and_the_message() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (asked, _) = store.create(ask("bot-turn-1"), now).unwrap();
        assert!(
            store
                .open_for_recipient("ada-chat", "other-chat")
                .is_empty()
        );
        let found = store.open_for_recipient("ada-chat", "pond-chat");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, asked.id);
        assert_eq!(
            store.open_for_message("bot-turn-1").map(|row| row.id),
            Some(asked.id.clone())
        );
        store
            .close(&asked.id, ReplyResolution::Answered, None, None, now)
            .unwrap();
        assert!(store.open_for_recipient("ada-chat", "pond-chat").is_empty());
    }

    #[test]
    fn a_wake_moves_the_check_time_and_counts_itself() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (asked, _) = store.create(ask("bot-turn-1"), now).unwrap();
        let next = now + chrono::Duration::minutes(30);
        store.record_wake(&asked.id, "bot-turn-7", next, now);
        let after = store.get(&asked.id).unwrap();
        assert_eq!(after.wake.count, 1);
        assert_eq!(after.wake.last_wake_turn_id.as_deref(), Some("bot-turn-7"));
        assert_eq!(after.check_at, next);
        assert!(!after.is_due(now + chrono::Duration::minutes(1)));
    }

    #[test]
    fn an_unreadable_ledger_costs_the_rows_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("reply-expectations.json"), b"{ not json").unwrap();
        let store = ReplyExpectationStore::open(dir.path());
        assert!(store.all().is_empty());
        assert!(store.create(ask("bot-turn-1"), Utc::now()).is_ok());
    }
}
