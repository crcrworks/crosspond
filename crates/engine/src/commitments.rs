//! Commitments: one durable file of open obligations, and the watchdog that
//! raises the ones nothing is closing (issue #63).
//!
//! A bot does not promise in prose; future work becomes an automation, a thread,
//! a task or a decision (ADR 0017, ADR 0006). A commitment is the thin ledger
//! under that rule: who owes what, until when, what it depends on, and how it
//! ended. Two pieces live here:
//!
//! - **the ledger** ([`CommitmentStore`], `commitments.json` under the profile's
//!   store root, beside `automations.json` and `bot-turns.json`): one file, one
//!   lock, one atomic write, so a restart finds exactly what was last true.
//! - **the watchdog** ([`Supervisor`]): one task for the life of the engine. It
//!   looks at open rows whose `check_at` has come and wakes the owning bot with a
//!   compact `[owed]` turn (`TurnLabel::Owed`) — unless somebody is already on
//!   it: the bot's conversation or a referenced chat has live work, or the turn
//!   the last wake queued is still in the queue.
//!
//! The watchdog never does the promised work itself. It raises the debt and
//! moves the row's `check_at` out by [`Timing::recheck`], so an obligation
//! nobody closes comes back on a bounded cadence rather than on every tick.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::commitment::{
    Commitment, CommitmentClosing, CommitmentResolution, CommitmentWake,
};
use zeron_proto::view::session_stale;
use zeron_proto::{SessionStatus, TurnLabel};

use crate::bot_turns::NewTurn;
use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// Rows kept in the ledger. An open obligation is what matters; closed ones are
/// the audit trail and are pruned oldest-first past this.
const KEEP_CLOSED: usize = 2_000;

/// How the watchdog looks, and how long it lets a woken obligation rest
/// (tests shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The shortest wait between looks.
    pub tick: Duration,
    /// The longest wait, however far off the next check is: a laptop waking
    /// from sleep has to notice.
    pub max_sleep: Duration,
    /// How long after a wake the same obligation may be raised again: one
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    commitments: Vec<Commitment>,
}

/// The durable ledger. Every method writes before it returns, so a caller that
/// has an answer has it on disk.
#[derive(Clone)]
pub struct CommitmentStore {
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

impl CommitmentStore {
    /// Open the ledger under a profile's store root. A file that cannot be read
    /// costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("commitments.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "commitments couldn't be read; starting over");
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

    /// The path the ledger is written to (tests and a later sidepane's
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
    pub fn all(&self) -> Vec<Commitment> {
        lock(&self.inner.state).commitments.clone()
    }

    /// One bot's rows, open and closed, oldest first.
    pub fn of_bot(&self, bot_id: &str) -> Vec<Commitment> {
        lock(&self.inner.state)
            .commitments
            .iter()
            .filter(|row| row.bot_id == bot_id)
            .cloned()
            .collect()
    }

    /// The obligations that are still owed.
    pub fn open_all(&self) -> Vec<Commitment> {
        lock(&self.inner.state)
            .commitments
            .iter()
            .filter(|row| row.is_open())
            .cloned()
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Commitment> {
        lock(&self.inner.state)
            .commitments
            .iter()
            .find(|row| row.id == id)
            .cloned()
    }

    /// Write a new obligation down. Its id, timestamps and starting wake facts
    /// are the store's, never the caller's.
    pub fn insert(&self, mut row: Commitment, now: DateTime<Utc>) -> Result<Commitment, String> {
        let title = row.title.trim();
        if title.is_empty() {
            return Err("a commitment needs a title: what is owed, in one line".into());
        }
        if !row.status.is_open() {
            return Err(format!(
                "a new commitment is open (`pending`, `inProgress` or `waitingUser`), not \
                 `{}`",
                row.status.as_str()
            ));
        }
        row.title = title.chars().take(200).collect();
        row.description = row.description.trim().to_string();
        row.closing = None;
        row.wake = CommitmentWake::default();
        row.created_at = now;
        row.updated_at = now;
        Ok(self.update(|state| {
            state.commitments.push(row.clone());
            row
        }))
    }

    /// Apply `change` to one row and keep what it left on disk. `None` when
    /// there is no such row.
    pub fn change<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Commitment) -> T,
    ) -> Option<T> {
        self.update(|state| {
            let row = state.commitments.iter_mut().find(|row| row.id == id)?;
            let out = change(row);
            row.updated_at = Utc::now();
            Some(out)
        })
    }

    /// Close an obligation with an auditable disposition. A row that is already
    /// closed is refused by name — a second close would rewrite the record of
    /// how it ended.
    pub fn close(
        &self,
        id: &str,
        resolution: CommitmentResolution,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Commitment, String> {
        let Some(row) = self.get(id) else {
            return Err(format!("no such commitment: {id}"));
        };
        if !row.is_open() {
            let how = row
                .closing
                .as_ref()
                .map(|closing| {
                    format!(
                        "{} at {}",
                        closing.resolution.as_str(),
                        closing.at.to_rfc3339()
                    )
                })
                .unwrap_or_else(|| row.status.as_str().to_string());
            return Err(format!("commitment {id} is already closed ({how})"));
        }
        let note = note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        let closed = self.change(id, |row| {
            row.status = resolution.status();
            row.closing = Some(CommitmentClosing {
                resolution,
                note,
                at: now,
            });
        });
        match (closed, self.get(id)) {
            (Some(()), Some(row)) => Ok(row),
            _ => Err(format!("no such commitment: {id}")),
        }
    }

    /// Note that the watchdog raised `id`: the turn it queued, and when the
    /// obligation may be raised again.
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

    /// Subscribe to the ledger's changes (the watchdog's wake-up).
    pub(crate) fn watch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changed.subscribe()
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
                tracing::error!(%error, "commitments weren't saved");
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
        .commitments
        .iter()
        .filter(|row| !row.is_open())
        .count();
    let excess = closed.saturating_sub(KEEP_CLOSED);
    if excess == 0 {
        return;
    }
    let mut doomed: Vec<String> = state
        .commitments
        .iter()
        .filter(|row| !row.is_open())
        .collect::<Vec<_>>()
        .into_iter()
        .map(|row| row.id.clone())
        .take(excess)
        .collect();
    doomed.sort();
    state
        .commitments
        .retain(|row| !doomed.contains(&row.id));
}

/// The watchdog: one task for the life of the engine.
pub struct Supervisor {
    pub commitments: CommitmentStore,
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
        let mut changed = self.commitments.watch();
        loop {
            changed.borrow_and_update();
            let next = self.look().await;
            let timing = self.commitments.timing();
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
        let mut busy: HashSet<String> = HashSet::new();
        for row in self.commitments.open_all() {
            if !row.is_due(now) {
                soonest = Some(soonest.map_or(row.check_at, |have: DateTime<Utc>| have.min(row.check_at)));
                continue;
            }
            // Somebody is already on it: the bot's own conversation or a chat
            // this obligation belongs to has live work, or the turn the last
            // wake queued is still waiting.
            if self.owner_is_live(&row, &live) || self.wake_is_waiting(&row, &waiting) {
                busy.insert(row.id.clone());
                continue;
            }
            if self.wake(&row, now) {
                busy.insert(row.id.clone());
                let recheck = self.commitments.timing().recheck;
                let next = now + chrono::Duration::from_std(recheck).unwrap_or_default();
                soonest = Some(soonest.map_or(next, |have: DateTime<Utc>| have.min(next)));
            }
        }
        tracing::debug!(
            due = busy.len(),
            open = self.commitments.open_all().len(),
            "commitment watchdog looked"
        );
        soonest
            .map(|at| at.signed_duration_since(now).to_std().unwrap_or_default())
    }

    /// The chats with work in flight right now (native or terminal activity),
    /// by the same reading the thread and automation supervisors use.
    fn live_chats(&self, now: DateTime<Utc>) -> HashSet<String> {
        let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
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

    /// Whether a live chat is already closing this obligation: the chat the
    /// wake would land in, or one of the chats it names.
    ///
    /// `waitingUser` is still an open obligation — the watchdog raises it so the
    /// person can see it — but a conversation waiting on the person is live
    /// activity, so nothing new is queued over it.
    fn owner_is_live(&self, row: &Commitment, live: &HashSet<String>) -> bool {
        let fallback_live = self
            .workspace
            .bot(&row.bot_id)
            .ok()
            .flatten()
            .is_some_and(|bot| {
                crate::bots::addressed_chat(&self.workspace, &bot)
                    .ok()
                    .flatten()
                    .is_some_and(|chat| live.contains(&chat))
            });
        if fallback_live {
            return true;
        }
        row.chat_ids().iter().any(|chat| live.contains(*chat))
    }

    /// Whether the turn the last wake queued is still on the queue (queued, or
    /// claimed mid-hand-over): one wake per obligation at a time.
    fn wake_is_waiting(&self, row: &Commitment, waiting: &HashSet<String>) -> bool {
        row.wake
            .last_wake_turn_id
            .as_deref()
            .is_some_and(|turn| waiting.contains(turn))
    }

    /// Wake the owner with a compact `[owed]` turn, and record it in the same
    /// breath (the row moves its `check_at` with the wake, so a crash after the
    /// enqueue cannot raise the same obligation twice at once).
    fn wake(&self, row: &Commitment, now: DateTime<Utc>) -> bool {
        let Some(turns) = self.doc_host.bot_turns() else {
            tracing::warn!(commitment = %row.id, "the bot turn queue is not wired here");
            return false;
        };
        let bot = match self.workspace.bot(&row.bot_id) {
            Ok(Some(bot)) => bot,
            Ok(None) => {
                tracing::warn!(commitment = %row.id, bot = %row.bot_id,
                    "a commitment's owner is gone; nothing to wake");
                return false;
            }
            Err(error) => {
                tracing::warn!(commitment = %row.id, %error, "the commitment's owner couldn't be read");
                return false;
            }
        };
        if bot.is_archived() {
            return false;
        }
        // Where the wake lands: the chat the obligation was raised in when the
        // person can read it there (a commitment made in a conversation is
        // answered in that conversation), else an existing user-facing chat of
        // the bot. Neither is opened to hold the wake (issue #699).
        let source = row.source_chat_id.clone().filter(|chat_id| {
            self.workspace
                .chat(chat_id)
                .ok()
                .flatten()
                .is_some_and(|chat| !chat.archived && chat.is_bot_user_chat_of(&bot))
        });
        let chat_id = match source {
            Some(chat_id) => chat_id,
            None => match crate::bots::addressed_chat(&self.workspace, &bot) {
                Ok(Some(chat_id)) => chat_id,
                Ok(None) => {
                    tracing::warn!(commitment = %row.id, bot = %bot.id,
                        "the commitment's bot has no chat to wake");
                    return false;
                }
                Err(error) => {
                    tracing::warn!(commitment = %row.id, bot = %bot.id, %error,
                        "the commitment's chat could not be found");
                    return false;
                }
            },
        };
        let body = owed_body(row, now);
        let turn = turns.enqueue(NewTurn::plain(
            row.bot_id.clone(),
            chat_id,
            TurnLabel::Owed,
            body,
        ));
        let recheck = self.commitments.timing().recheck;
        let next = now
            + chrono::Duration::from_std(recheck).unwrap_or_else(|_| chrono::Duration::minutes(30));
        self.commitments.record_wake(&row.id, &turn.id, next, now);
        tracing::info!(commitment = %row.id, bot = %row.bot_id, turn = %turn.id,
            "the watchdog woke a bot about an open obligation");
        true
    }
}

/// The `[owed]` turn's body: the facts the owner needs, and nothing it has to
/// infer. The label is the queue's (`[owed]` on the first line).
pub fn owed_body(row: &Commitment, now: DateTime<Utc>) -> String {
    let mut body = format!("Commitment {}: {}\n", row.id, row.title);
    if !row.description.trim().is_empty() {
        body.push_str(row.description.trim());
        body.push('\n');
    }
    body.push_str(&format!("Status: {}\n", row.status.as_str()));
    let overdue = now.signed_duration_since(row.check_at).num_minutes();
    body.push_str(&format!(
        "Check at: {} ({})\n",
        row.check_at.to_rfc3339(),
        if overdue > 0 {
            format!("{overdue}m overdue")
        } else {
            "due now".to_string()
        }
    ));
    if let Some(source) = row.source_chat_id.as_deref() {
        body.push_str(&format!("Raised in: chat {source}\n"));
    }
    if let Some(thread) = row.source_thread_id.as_deref() {
        body.push_str(&format!("Raised in: thread {thread}\n"));
    }
    if !row.refs.is_empty() {
        let refs: Vec<String> = row.refs.iter().map(|reference| reference.summary()).collect();
        body.push_str(&format!("Depends on: {}\n", refs.join(", ")));
    }
    body.push_str(&format!("Wakes so far: {}\n\n", row.wake.count));
    body.push_str(
        "Nothing is closing this obligation. Do it now, or say what it waits on: `commitment` \
         with `update` (`status: waitingUser`, a later `checkAt`) or `close` (`resolution`: \
         done, cancelled, superseded). Use an automation, thread or task instead when one fits \
         — a commitment is the safety net, not a substitute.",
    );
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::commitment::{CommitmentRef, CommitmentStatus};

    fn row(title: &str) -> Commitment {
        let now = Utc::now();
        Commitment {
            id: "c1".into(),
            bot_id: "ada".into(),
            title: title.into(),
            description: "the numbers".into(),
            status: CommitmentStatus::Pending,
            source_chat_id: Some("ada-chat".into()),
            source_thread_id: None,
            check_at: now,
            refs: vec![CommitmentRef::Thread {
                thread_id: "thr_1".into(),
                chat_id: Some("child".into()),
            }],
            closing: None,
            wake: CommitmentWake::default(),
            created_at: now,
            updated_at: now,
        }
    }

    /// A row written to one store is read back by a store opened on the same
    /// directory: the restart the ledger has to survive.
    #[test]
    fn a_commitment_survives_a_store_opened_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = CommitmentStore::open(dir.path());
        let now = Utc::now();
        let stored = store.insert(row("send the report"), now).expect("stored");
        drop(store);

        let reopened = CommitmentStore::open(dir.path());
        let read = reopened.get(&stored.id).expect("still there");
        assert_eq!(read.title, "send the report");
        assert_eq!(read.status, CommitmentStatus::Pending);
        // ...and a close is on disk for the next boot too.
        reopened
            .close(
                &stored.id,
                CommitmentResolution::Done,
                Some("sent".into()),
                now,
            )
            .expect("closed");
        drop(reopened);
        let third = CommitmentStore::open(dir.path());
        let closed = third.get(&stored.id).expect("still there");
        assert_eq!(closed.status, CommitmentStatus::Done);
        assert_eq!(
            closed.closing.expect("a close record").resolution,
            CommitmentResolution::Done
        );
        assert!(third.open_all().is_empty());
    }

    #[test]
    fn a_close_needs_a_disposition_and_happens_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = CommitmentStore::open(dir.path());
        let now = Utc::now();
        let stored = store.insert(row("send the report"), now).expect("stored");
        store
            .close(&stored.id, CommitmentResolution::Superseded, None, now)
            .expect("closed");
        let again = store.close(&stored.id, CommitmentResolution::Done, None, now);
        assert!(
            again.expect_err("a second close is refused").contains("already closed"),
            "the record of how it ended is not rewritten"
        );
        let closed = store.get(&stored.id).unwrap();
        assert_eq!(closed.status, CommitmentStatus::Cancelled);
        assert_eq!(
            closed.closing.unwrap().resolution,
            CommitmentResolution::Superseded
        );
    }

    #[test]
    fn a_new_commitment_is_open_and_its_facts_are_the_stores() {
        let dir = tempfile::tempdir().unwrap();
        let store = CommitmentStore::open(dir.path());
        let now = Utc::now();
        assert!(store.insert(row("  "), now).expect_err("a title").contains("title"));
        let mut closed = row("send the report");
        closed.status = CommitmentStatus::Done;
        assert!(store.insert(closed, now).expect_err("closed").contains("open"));
        let stored = store.insert(row("send the report"), now).expect("stored");
        assert_eq!(stored.wake.count, 0);
        assert_eq!(stored.created_at, now);
    }

    #[test]
    fn a_wake_moves_the_check_time_and_counts_itself() {
        let dir = tempfile::tempdir().unwrap();
        let store = CommitmentStore::open(dir.path());
        let now = Utc::now();
        let stored = store.insert(row("send the report"), now).expect("stored");
        let next = now + chrono::Duration::minutes(30);
        store.record_wake(&stored.id, "bot-turn-1", next, now);
        let after = store.get(&stored.id).unwrap();
        assert_eq!(after.wake.count, 1);
        assert_eq!(after.wake.last_wake_turn_id.as_deref(), Some("bot-turn-1"));
        assert_eq!(after.check_at, next);
        assert!(!after.is_due(now));
    }

    #[test]
    fn the_owed_body_carries_the_facts() {
        let now = Utc::now();
        let mut row = row("send the report");
        row.check_at = now - chrono::Duration::minutes(12);
        row.wake.count = 1;
        let body = owed_body(&row, now);
        assert!(body.contains("Commitment c1: send the report"), "{body}");
        assert!(body.contains("Status: pending"), "{body}");
        assert!(body.contains("12m overdue"), "{body}");
        assert!(body.contains("Depends on: thread thr_1"), "{body}");
        assert!(body.contains("resolution`"), "{body}");
    }
}
