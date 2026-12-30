//! A bot's child threads: the work a bot hands to a thread of its own, watched
//! until its result has come back to the bot.
//!
//! The row is [`zeron_proto::BotThread`]; the child itself is an ordinary chat
//! on the bot's device — or on another of the account's computers, when the
//! spawn placed it there (ADR 0030) — carrying `botId` (identity and
//! `MEMORY.md`) and the bot's conversation as its parent. This module owns the
//! two things a chat row cannot say by itself:
//!
//! - **the send.** A thread row is written *before* its first message goes
//!   out, and one task — this supervisor — does the sending. A crash in the
//!   window leaves a row with no message, and the next boot sends it once (the
//!   child's transcript is the record: the message id is the row's, and
//!   `dispatch_queued` writes under it; a child hosted elsewhere also counts
//!   the command row this device queued for it, since its transcript only
//!   comes back over chat2).
//! - **the return.** When the child's turn ends, the result is queued as a
//!   [`zeron_proto::TurnLabel::Result`] turn in the bot's conversation — the
//!   same durable queue the rest of the machinery wakes a bot through
//!   ([`crate::bot_turns`]), so a result that arrives while the bot is busy is
//!   deferred rather than dropped. The queue row's id is written in the same
//!   change that marks the thread reported, so a restart between the two says
//!   "reported" rather than reporting twice.
//! - **the continuation.** A turn that starts in the child's chat after the
//!   thread settled — a bot's `send_message`, a person typing — reopens the
//!   row under that turn's message id ([`BotThreads::reopen`], issue #409), so
//!   its answer comes back the same way instead of running unwatched.
//!
//! A child that a restart cut off is not over: its turn's outcome says
//! `resumes`, and nothing here settles it (the same rule delegation follows).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zeron_proto::bot_thread::{BotThread, BotThreadStatus};
use zeron_proto::{DoneStatus, SessionStatus, TurnLabel};

use crate::doc_host::DocHost;
use crate::workspace_host::WorkspaceHost;

/// How long the supervisor waits between looks when nothing rouses it (tests
/// shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub tick: Duration,
    /// The first wait before retrying a send that found the child busy.
    pub retry: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            retry: Duration::from_millis(500),
        }
    }
}

/// The longest a send waits between tries (the chat's own turn end also rouses
/// this supervisor, so this only bounds a pathological case).
const MAX_RETRY: Duration = Duration::from_secs(10);
/// Whether a claimed send may still be on its way: within [`CLAIM_GRACE`] of
/// the claim. Older, and the claim is a crash's — the message never landed.
fn claim_is_live(sent_at: Option<chrono::DateTime<Utc>>, now: chrono::DateTime<Utc>) -> bool {
    let Some(sent_at) = sent_at else {
        return false;
    };
    now.signed_duration_since(sent_at)
        .to_std()
        .map(|age| age < CLAIM_GRACE)
        .unwrap_or(true) // a claim from the future (a clock that stepped): keep it
}

/// How long a claimed send is given before it is taken as lost: boot recovery
/// drains a queued message in milliseconds, so this only bounds a crash's row.
const CLAIM_GRACE: Duration = Duration::from_secs(5);
/// How long a settle waits for a remote child's transcript to catch up before
/// it settles on what it has: the rows are a second channel (chat2) and can lag
/// the turn-ended signal (the registry), but one that never arrives must not
/// hold the thread open for the life of the engine.
const SETTLE_CATCH_UP: Duration = Duration::from_secs(120);
/// Rows kept: a settled thread's result is its chat's, and the chat is the
/// record. Keeps the file bounded on a bot that delegates all day.
const KEEP_SETTLED: chrono::Duration = chrono::Duration::days(30);
const KEEP_PER_BOT: usize = 50;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    threads: Vec<BotThread>,
}

/// The durable store ([`Supervisor`] drains it, the RPC writes it).
#[derive(Clone)]
pub struct BotThreads {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    /// Rung on every change: the supervisor waits on it instead of polling.
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
    /// Rows written by a caller that still has to finish them (start_task
    /// appends the entry stage brief after creating the run). The row is
    /// durable, but the supervisor will not send it until it is released.
    held: Mutex<HashSet<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BotThreads {
    /// Open the store under a profile's store root (`bot-threads.json`, beside
    /// `delegated-tasks.json`). A file that cannot be read costs the rows, not
    /// the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("bot-threads.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "bot threads couldn't be read; starting over");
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
                held: Mutex::new(HashSet::new()),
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

    /// Every thread of one bot, newest last.
    pub fn of_bot(&self, bot_id: &str) -> Vec<BotThread> {
        lock(&self.inner.state)
            .threads
            .iter()
            .filter(|thread| thread.bot_id == bot_id)
            .cloned()
            .collect()
    }

    /// The threads one bot's conversation started (any of its turns), newest
    /// last — what its transcript's rows show.
    pub fn of_parent(&self, chat_id: &str) -> Vec<BotThread> {
        lock(&self.inner.state)
            .threads
            .iter()
            .filter(|thread| thread.parent_chat_id == chat_id)
            .cloned()
            .collect()
    }

    /// One thread, by the chat it is.
    pub fn of_child(&self, child_chat_id: &str) -> Option<BotThread> {
        lock(&self.inner.state)
            .threads
            .iter()
            .find(|thread| thread.child_chat_id == child_chat_id)
            .cloned()
    }

    /// The row a spawn intent became, if this parent already adopted one.
    pub fn of_spawn(&self, spawn_id: &str) -> Option<BotThread> {
        lock(&self.inner.state)
            .threads
            .iter()
            .find(|thread| thread.spawn_id.as_deref() == Some(spawn_id))
            .cloned()
    }

    pub fn get(&self, thread_id: &str) -> Option<BotThread> {
        lock(&self.inner.state)
            .threads
            .iter()
            .find(|thread| thread.thread_id == thread_id)
            .cloned()
    }

    /// A new turn is starting in a thread's child chat (issue #409): a row
    /// that already settled goes back to `running` under that turn's message
    /// id, so the supervisor watches the turn and reports its answer where it
    /// would otherwise keep saying Completed and leave the bot unwoken.
    ///
    /// Only a settled row moves — an open thread is already being watched and
    /// its turn's reply is read under whatever message it is already on — and
    /// a chat that is no thread at all has no row to reopen. `created_at`
    /// moves with the row because `status_of` judges the *next* turn's outcome
    /// against it: an outcome the thread's birth already predates is the old
    /// turn's. The row reads `running`, never `queued`: its turn has been
    /// handed to the child's chat, and a started thread is never Queued
    /// (issue #408).
    pub fn reopen(&self, child_chat_id: &str, message_id: &str) -> Option<BotThread> {
        let row = self.of_child(child_chat_id)?;
        if row.is_open() {
            return None;
        }
        let now = Utc::now();
        self.update_thread(&row.thread_id, |thread| {
            thread.status = BotThreadStatus::Running;
            thread.message_id = message_id.to_string();
            thread.continued = true;
            thread.sent_at = Some(now);
            thread.created_at = now;
            thread.settled_at = None;
            thread.result_turn_id = None;
        });
        tracing::info!(thread = %row.thread_id, chat = %child_chat_id,
            "a settled thread's row reopened for a new turn");
        self.get(&row.thread_id)
    }

    /// How many of `bot_id`'s threads are still running.
    pub fn open_of_bot(&self, bot_id: &str) -> usize {
        lock(&self.inner.state)
            .threads
            .iter()
            .filter(|thread| thread.bot_id == bot_id && thread.is_open())
            .count()
    }

    /// Write a thread down. Durable before the caller returns, and rouses the
    /// supervisor: the send is the supervisor's, so a row that is written is a
    /// row that goes out.
    pub fn insert(&self, thread: BotThread) -> BotThread {
        self.update(|state| {
            state.threads.push(thread.clone());
            thread
        })
    }

    /// Write a thread down without letting the supervisor send it yet: the
    /// caller is still finishing the row (start_task appends the run's entry
    /// stage brief after creating the run). [`Self::release`] lets it go; a
    /// crash before that leaves the row to be sent once on the next boot, as
    /// any unsent row is.
    pub fn insert_held(&self, thread: BotThread) -> BotThread {
        lock(&self.inner.held).insert(thread.thread_id.clone());
        self.insert(thread)
    }

    /// Let a held row be sent, rousing the supervisor.
    pub fn release(&self, thread_id: &str) {
        if lock(&self.inner.held).remove(thread_id) {
            self.inner.changed.send_modify(|n| *n += 1);
        }
    }

    fn is_held(&self, thread_id: &str) -> bool {
        lock(&self.inner.held).contains(thread_id)
    }

    /// Apply `change` to one thread and keep what it left on disk before anyone
    /// acts on it.
    pub fn update_thread<T>(
        &self,
        thread_id: &str,
        change: impl FnOnce(&mut BotThread) -> T,
    ) -> Option<T> {
        self.update(|state| {
            let thread = state.threads.iter_mut().find(|t| t.thread_id == thread_id)?;
            thread.updated_at = Utc::now();
            Some(change(thread))
        })
    }

    /// Every row, for a test's failure message.
    #[doc(hidden)]
    pub fn pending_dump(&self) -> Vec<BotThread> {
        self.all()
    }

    /// Every row, oldest first — the supervisor's look.
    fn all(&self) -> Vec<BotThread> {
        lock(&self.inner.state).threads.clone()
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
                tracing::error!(%error, "bot threads weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }
}

/// Keep the file bounded: a settled thread older than a month goes, and a bot
/// keeps its most recent settled ones.
fn prune(state: &mut State) {
    let cutoff = Utc::now() - KEEP_SETTLED;
    state.threads.retain(|thread| {
        thread.is_open() || thread.settled_at.is_none_or(|at| at > cutoff)
    });
    let mut kept: HashMap<String, usize> = HashMap::new();
    let mut keep: Vec<bool> = state
        .threads
        .iter()
        .rev()
        .map(|thread| {
            if thread.is_open() {
                return true;
            }
            let n = kept.entry(thread.bot_id.clone()).or_default();
            *n += 1;
            *n <= KEEP_PER_BOT
        })
        .collect();
    keep.reverse();
    let mut keep = keep.into_iter();
    state.threads.retain(|_| keep.next().unwrap_or(true));
}

/// The chats' archive flags, by id: what the supervisor watches on the
/// workspace row stream so an archive wakes it at once without ordinary
/// message/status row changes doing the same.
fn archived_flags(chats: &[zeron_proto::Chat]) -> HashMap<String, bool> {
    chats
        .iter()
        .map(|chat| (chat.id.clone(), chat.archived))
        .collect()
}

async fn next_archive_change(
    chats: &mut tokio::sync::watch::Receiver<Vec<zeron_proto::Chat>>,
    seen: &mut HashMap<String, bool>,
) -> bool {
    loop {
        if chats.changed().await.is_err() {
            return false;
        }
        let now = archived_flags(&chats.borrow_and_update());
        if now != *seen {
            *seen = now;
            return true;
        }
    }
}

/// Drains the sends, and reports what came back. One task, for the life of the
/// engine.
#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) threads: BotThreads,
    pub(crate) doc_host: DocHost,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) sessions: crate::sessions::SessionsEngine,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut changed = self.threads.inner.changed.subscribe();
        let mut chat_rows = self.workspace.watch_chats();
        let mut archived = archived_flags(&chat_rows.borrow_and_update());
        // Sends that found the child busy: tries so far, and when to look again.
        let mut backoff: HashMap<String, (u32, tokio::time::Instant)> = HashMap::new();
        // Settles held back until a remote child's transcript catches up, and
        // the deadline each was given.
        let mut settling: HashMap<String, tokio::time::Instant> = HashMap::new();
        loop {
            changed.borrow_and_update();
            let next = self.look(&mut backoff, &mut settling).await;
            let timing = self.threads.timing();
            let wait = next.unwrap_or(timing.tick).min(timing.tick);
            let tick = tokio::time::sleep(wait);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                archive_changed = next_archive_change(&mut chat_rows, &mut archived) => {
                    if !archive_changed { return };
                }
                () = tick => {}
            }
        }
    }

    /// One look at every thread. Returns when to look again, when that is
    /// sooner than a tick.
    async fn look(
        &self,
        backoff: &mut HashMap<String, (u32, tokio::time::Instant)>,
        settling: &mut HashMap<String, tokio::time::Instant>,
    ) -> Option<Duration> {
        let now = Utc::now();
        let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
        let mut next: Option<Duration> = None;
        let rows = self.threads.all();
        for thread in &rows {
            if self.threads.is_held(&thread.thread_id) {
                continue;
            }
            let chat = match self.workspace.chat(&thread.child_chat_id) {
                Ok(Some(chat)) => chat,
                Ok(None) | Err(_) => {
                    if self.workspace.chat_deleted(&thread.child_chat_id) {
                        self.settle(&thread, BotThreadStatus::Cancelled);
                    }
                    // (A row whose chat has not synced here yet says nothing.)
                    continue;
                }
            };
            if thread.is_open() && self.archived_lineage(&chat) {
                self.stop_archived_thread(thread, &chat).await;
                continue;
            }
            // A message that never ran must not read as running. A send whose
            // command resolved as rejected/expired has nothing that will start
            // it — a worktree that could not be cut, an attachment that never
            // arrived — so the child stayed empty while its chip turned
            // (issue #536). Say why in the child's transcript, then settle the
            // thread so the bot hears back. A live turn owns the chat
            // regardless (a follow-up sent over the dead brief).
            if thread.is_open() && !self.sessions.turn_in_flight(&thread.child_chat_id) {
                let command = self.brief_command(thread);
                let standing = brief_standing(command.as_ref());
                let (note, settled) = match &standing {
                    BriefStanding::Dead(resolution) => {
                        let why = resolution
                            .clone()
                            .filter(|why| !why.trim().is_empty())
                            .unwrap_or_else(|| match command.as_ref().map(|c| c.status) {
                                Some(zeron_doc::SessionCommandStatus::Expired) => {
                                    "it waited too long to start".to_owned()
                                }
                                _ => "the engine could not start it".to_owned(),
                            });
                        (
                            format!("This thread's message never ran: {why}"),
                            BotThreadStatus::Failed,
                        )
                    }
                    BriefStanding::Cancelled => (
                        "This thread's message was stopped before it ran.".to_owned(),
                        BotThreadStatus::Cancelled,
                    ),
                    BriefStanding::None | BriefStanding::Pending | BriefStanding::Ran => {
                        (String::new(), BotThreadStatus::Running)
                    }
                };
                if settled != BotThreadStatus::Running {
                    tracing::warn!(thread = %thread.thread_id, chat = %thread.child_chat_id,
                        %note, ?standing,
                        "a thread's message never ran; settling the thread");
                    if let Err(err) = self.doc_host.note_turn_failure(
                        &thread.child_chat_id,
                        &thread.message_id,
                        &note,
                    ) {
                        tracing::warn!(thread = %thread.thread_id, error = %err,
                            "noting a thread's dead brief failed");
                    }
                    backoff.remove(&thread.thread_id);
                    self.settle(thread, settled);
                    continue;
                }
            }
            // The first message: sent once, by this task, and never again once
            // the child's transcript holds it (its id is the row's). A thread
            // that was continued after it settled (issue #409) is never sent
            // again from here: `message_id` is the follow-up's, and replaying
            // `child_message` would run the original brief in its place.
            let started = brief_started(thread, self.was_sent(thread));
            if thread.is_open() && !started {
                let at = tokio::time::Instant::now();
                if let Some((_, due)) = backoff.get(&thread.thread_id)
                    && *due > at
                {
                    let left = *due - at;
                    next = Some(next.map_or(left, |n: Duration| n.min(left)));
                    continue;
                }
                match self.send(&thread).await {
                    Send::Sent => {
                        backoff.remove(&thread.thread_id);
                    }
                    Send::Busy => {
                        let tries = backoff.get(&thread.thread_id).map_or(0, |(t, _)| *t + 1);
                        let wait = (self.threads.timing().retry
                            * 2u32.saturating_pow(tries.min(6)))
                        .min(MAX_RETRY);
                        backoff.insert(thread.thread_id.clone(), (tries, at + wait));
                        next = Some(next.map_or(wait, |n: Duration| n.min(wait)));
                    }
                    Send::Failed(error) => {
                        tracing::warn!(thread = %thread.thread_id, %error,
                            "a bot's thread couldn't be started; it stays queued");
                        let tries = backoff.get(&thread.thread_id).map_or(0, |(t, _)| *t + 1);
                        let wait = (self.threads.timing().retry
                            * 2u32.saturating_pow(tries.min(6)))
                        .min(MAX_RETRY);
                        backoff.insert(thread.thread_id.clone(), (tries, at + wait));
                        next = Some(next.map_or(wait, |n: Duration| n.min(wait)));
                    }
                }
                continue;
            }
            if !thread.is_open() {
                // Settled already; only its result may still be owed (a crash
                // between settling and queueing it).
                if thread.owes_result() {
                    self.report(&thread, None);
                }
                continue;
            }
            // A brief that has gone out is no longer queued: the thread runs
            // until its row (or its transcript) says it ended. A row that never
            // arrives, goes stale, or reads `Idle` without this thread's own
            // outcome used to leave it on `Queued` for good (issue #408).
            if thread.status == BotThreadStatus::Queued {
                self.threads.update_thread(&thread.thread_id, |thread| {
                    thread.status = BotThreadStatus::Running;
                });
            }
            let row = sessions
                .iter()
                .find(|s| s.chat_id == thread.child_chat_id && s.device_id == chat.device_id);
            let Some(status) = status_of(&thread, row, now, started) else {
                continue;
            };
            if status.is_settled() {
                // A child hosted here wrote its turn into this very doc, so the
                // reply is there as the status says it ended. A child hosted on
                // another device has two channels to wait on (see
                // `settle_when_replied`), and the look comes back sooner.
                let hosted_here = chat.device_id == self.doc_host.device_id();
                // A session row may still carry the previous turn's outcome
                // while the current brief's turn has only been queued (a
                // reviewer thread re-briefed for the next stage before the old
                // turn settled). A settled status counts only once this brief's
                // own message exists and its outcome finished no earlier than
                // that message; remote transcripts may lag and use the catch-up
                // path below.
                if !self.outcome_belongs_to_brief(&thread, row, hosted_here) {
                    continue;
                }
                if !self.settle_when_replied(&thread, status, hosted_here, settling) {
                    let wait = self.threads.timing().retry;
                    next = Some(next.map_or(wait, |n: Duration| n.min(wait)));
                }
            } else if status != thread.status {
                self.threads.update_thread(&thread.thread_id, |thread| {
                    thread.status = status;
                });
            }
        }
        // A settle that no longer has a row (pruned, or settled elsewhere) owes
        // no wait: keep the map to the threads this store still holds.
        settling.retain(|thread_id, _| rows.iter().any(|row| &row.thread_id == thread_id));
        next
    }

    /// Whether this chat or any chat above it in its parent chain is archived.
    /// A bot thread hangs under its conversation, and a workflow reviewer can
    /// hang under the thread that did the work, so archiving an ancestor takes
    /// the thread off the screen too.
    fn archived_lineage(&self, chat: &zeron_proto::Chat) -> bool {
        if chat.archived {
            return true;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut parent = chat.parent_chat_id.clone();
        while let Some(id) = parent {
            if !seen.insert(id.clone()) {
                break;
            }
            let Ok(Some(row)) = self.workspace.chat(&id) else {
                break;
            };
            if row.archived {
                return true;
            }
            parent = row.parent_chat_id.clone();
        }
        false
    }

    /// Stop an archived thread's live run, then settle its row as Cancelled.
    /// The Interrupt goes through the command plane so it reaches a thread
    /// hosted on another device and pauses any sends queued behind the turn,
    /// rather than leaving the agent working invisibly behind the archive.
    async fn stop_archived_thread(&self, thread: &BotThread, chat: &zeron_proto::Chat) {
        if let Err(error) = self.doc_host.queue_command(
            &chat.id,
            zeron_doc::SessionCommandPayload::Interrupt {},
        ) {
            tracing::warn!(thread = %thread.thread_id, chat = %chat.id, %error,
                "an archived thread's run couldn't be interrupted");
        }
        self.settle(thread, BotThreadStatus::Cancelled);
    }

    /// Whether the child's transcript holds the thread's first message.
    fn in_transcript(&self, thread: &BotThread) -> bool {
        self.doc_host
            .open(&thread.child_chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_entries_shared().ok())
            .is_some_and(|entries| entries.iter().any(|entry| entry.id == thread.message_id))
    }

    /// Whether the brief has gone out: `sent_at` was written before the
    /// hand-over, so a row carrying it may still be one a crash interrupted.
    /// Two durable local records decide it — the child's transcript holds the
    /// message under the row's id, or this device's doc holds the command that
    /// carries it — and failing both, the claim is fresh enough that the write
    /// may still be in flight. The transcript alone is not enough once a thread
    /// can be hosted elsewhere: its rows come back over chat2, so a brief that
    /// went out can be missing here for a while.
    fn was_sent(&self, thread: &BotThread) -> bool {
        // A mesh thread's brief is the target's: it queued the one `Run` from
        // the receipt's intent, and its `sent_at` came from that receipt. This
        // supervisor only watches it; replaying `child_message` here would run
        // the work a second time.
        if thread.spawn_id.is_some() {
            return true;
        }
        if thread.sent_at.is_none() {
            return false;
        }
        if self.in_transcript(thread) || self.send_queued(thread) {
            return true;
        }
        // Claimed and unconfirmed: boot recovery may still be draining it. A
        // fresh claim (this process's own send, moments ago) waits for that;
        // an old one is a crash's, and is sent again.
        claim_is_live(thread.sent_at, Utc::now())
    }

    /// The `Run` command that carried `thread`'s message, as the child's
    /// ledger last left it — the brief, or the follow-up that reopened a
    /// settled row (issue #409). `None`: no command ever carried that message.
    /// When the thread's brief message entered its chat transcript, if it has
    /// entered it yet. An old turn's session outcome must not settle a newer
    /// brief whose message has not even been written to the transcript.
    fn brief_message_created_at(&self, thread: &BotThread) -> Option<i64> {
        let entries = self
            .doc_host
            .open(&thread.child_chat_id)
            .ok()?
            .doc()
            .read_entries_shared()
            .ok()?;
        entries
            .iter()
            .find(|entry| entry.id == thread.message_id)
            .map(|entry| entry.created_at)
    }

    /// Whether the session outcome a settled status was read from can belong
    /// to this brief rather than to a previous turn in the same chat.
    fn outcome_belongs_to_brief(
        &self,
        thread: &BotThread,
        row: Option<&zeron_proto::Session>,
        hosted_here: bool,
    ) -> bool {
        let Some(created_at) = self.brief_message_created_at(thread) else {
            return !hosted_here;
        };
        let Some(outcome) = row.and_then(|row| row.last_turn_outcome.as_ref()) else {
            return true;
        };
        let Some(message_at) =
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(created_at)
        else {
            return true;
        };
        outcome.finished_at >= message_at
    }

    fn brief_command(&self, thread: &BotThread) -> Option<zeron_doc::SessionCommandEntry> {
        use zeron_doc::SessionCommandPayload;
        self.doc_host
            .open(&thread.child_chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_commands().ok())
            .and_then(|commands| {
                commands.into_iter().rev().find(|command| {
                    matches!(&command.payload,
                        SessionCommandPayload::Run { message_id, .. }
                            if *message_id == thread.message_id)
                })
            })
    }

    /// Whether the child's doc already carries the thread's brief as a queued
    /// command: the durable record a send leaves on this device whatever device
    /// hosts the chat (the command plane's writes are local, and the host's
    /// execution is gated on the chat row, not on who queued it).
    ///
    /// Only a `Pending` command is still on its way
    /// ([`brief_standing`]); one already resolved is not a send in flight.
    fn send_queued(&self, thread: &BotThread) -> bool {
        matches!(
            brief_standing(self.brief_command(thread).as_ref()),
            BriefStanding::Pending
        )
    }

    /// Start the child's turn with the brief. A chat with a turn in flight is
    /// not interrupted: nothing starts here until it ends (which is also what
    /// rouses this supervisor).
    async fn send(&self, thread: &BotThread) -> Send {
        if self.sessions.turn_in_flight(&thread.child_chat_id) {
            return Send::Busy;
        }
        let chat = match self.workspace.chat(&thread.child_chat_id) {
            Ok(Some(chat)) => chat,
            Ok(None) => return Send::Failed("its chat is gone".into()),
            Err(error) => return Send::Failed(error.to_string()),
        };
        // No device check: a chat hosted elsewhere takes the same durable local
        // write (ADR 0030). `queue_command` puts the command in this doc and
        // hands it on — chat2's rows to the host's room, or the peer escort when
        // the rows are dark — and the host's drain is what runs it, gated on the
        // chat row's device rather than on where the command was written. That
        // is also the exactly-once story: the client-minted command id is
        // claimed in the host's processed ledger, so the doc row and the escort
        // arriving both is one execution.
        let prompt = child_message(thread);
        let Some(mut request) = self.doc_host.request_from_chat_row(&chat.id, &prompt) else {
            return Send::Failed("its chat has no run configuration".into());
        };
        // A thread that works on code gets a worktree of its own, materialized
        // by the host at drain time (the same durable path the composer uses);
        // a thread with no repository runs where the bot's conversation runs.
        if let Some(spec) = self.worktree_spec(&chat) {
            request.worktree = Some(spec);
        }
        // Marked sent *before* the hand-over: a crash in this window is decided
        // at boot from the child's transcript (see `look`), which is the only
        // way to send once without ever sending twice.
        self.threads.update_thread(&thread.thread_id, |row| {
            row.sent_at = Some(Utc::now());
        });
        match self.doc_host.queue_command(
            &chat.id,
            zeron_doc::SessionCommandPayload::Run {
                request,
                message_id: thread.message_id.clone(),
            },
        ) {
            Ok(_) => Send::Sent,
            Err(error) => {
                // It never reached the queue: the next look sends it again.
                self.threads.update_thread(&thread.thread_id, |row| {
                    row.sent_at = None;
                });
                Send::Failed(error.to_string())
            }
        }
    }

    /// The isolated worktree a thread should run in, when its parent's project
    /// is a git checkout: a fresh `zeron/<name>` branch off the parent's branch.
    fn worktree_spec(&self, chat: &zeron_proto::Chat) -> Option<zeron_proto::WorktreeSpec> {
        let space = chat
            .space_id
            .as_deref()
            .and_then(|id| self.workspace.space(id).ok().flatten())?;
        let is_git = space.git_detected
            || std::path::Path::new(&space.path).join(".git").exists();
        if !is_git {
            return None;
        }
        Some(zeron_proto::WorktreeSpec {
            repo_path: space.path.clone(),
            base: chat
                .branch
                .clone()
                .filter(|branch| !branch.trim().is_empty())
                .unwrap_or_else(|| "HEAD".to_string()),
            space_id: Some(space.id),
        })
    }

    /// Settle a child whose turn ended — once its transcript can be read.
    ///
    /// A child hosted here writes its turn into this very doc, so the reply is
    /// there the moment the status says the turn ended. A child hosted on
    /// another device is not: its turn-ended signal comes from the registry and
    /// its words come from chat2, two channels with no ordering between them,
    /// so reading now can find no reply and report an empty result. This waits
    /// for the chat to catch up (and for the brief to be in the transcript)
    /// before reading, and gives up after [`SETTLE_CATCH_UP`] so a transcript
    /// that never arrives cannot hold the thread — and its place in the bot's
    /// open threads — forever.
    fn settle_when_replied(
        &self,
        thread: &BotThread,
        status: BotThreadStatus,
        hosted_here: bool,
        settling: &mut HashMap<String, tokio::time::Instant>,
    ) -> bool {
        if hosted_here
            || (self.doc_host.chat_caught_up(&thread.child_chat_id) && self.in_transcript(thread))
        {
            settling.remove(&thread.thread_id);
            self.settle(thread, status);
            return true;
        }
        let at = tokio::time::Instant::now();
        let deadline = *settling
            .entry(thread.thread_id.clone())
            .or_insert(at + SETTLE_CATCH_UP);
        if at < deadline {
            return false;
        }
        settling.remove(&thread.thread_id);
        tracing::warn!(thread = %thread.thread_id, device = %thread.device_id,
            "a remote thread's transcript never caught up; settling on what is here");
        self.settle(thread, status);
        true
    }

    /// A child's turn ended: read what it said, mark the thread, and queue the
    /// bot's `[result for …]` turn — one change after the read, so a restart
    /// never separates "settled" from "reported".
    fn settle(&self, thread: &BotThread, status: BotThreadStatus) {
        // A turn that was stopped or failed may well have said nothing, and one
        // still writing has nothing final yet: only words that are there are
        // carried (the result body says where to look otherwise).
        let reply = read_reply(&self.doc_host, &thread.child_chat_id, &thread.message_id)
            .filter(|text| !text.trim().is_empty());
        let now = Utc::now();
        // The snapshot names the turn that actually settled. A row reopened
        // for a new brief carries a different message id, and an old turn's
        // settle must not mark that new row settled or report it as the new
        // brief's outcome.
        let applied = self
            .threads
            .update_thread(&thread.thread_id, |row| {
                if row.status.is_settled() || row.message_id != thread.message_id {
                    return false;
                }
                row.status = status;
                row.settled_at = Some(now);
                true
            })
            .unwrap_or(false);
        if !applied {
            return;
        }
        if let Some(settled) = self.threads.get(&thread.thread_id)
            && settled.message_id == thread.message_id
        {
            self.report(&settled, reply.as_deref());
            // A workflow thread that finishes its turn while its stage still
            // owes a deliverable (or carries an unspent exception) is woken
            // again with the exception brief, so a run cannot be stranded by
            // an implementer that ended in prose (issue #823). The watchdog
            // judges the turn this snapshot names, not whatever brief the row
            // points at now.
            if settled.status == BotThreadStatus::Completed {
                crate::rpc::workflows::workflow_thread_settled(
                    &self.doc_host,
                    &settled.child_chat_id,
                    &thread.message_id,
                );
            }
        }
    }

    /// Queue the bot's result turn for a settled thread, once.
    fn report(&self, thread: &BotThread, reply: Option<&str>) {
        if !thread.owes_result() {
            return;
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return;
        };
        let reply = match reply {
            Some(reply) => Some(reply.to_owned()),
            None => read_reply(&self.doc_host, &thread.child_chat_id, &thread.message_id),
        }
        .map(|reply| {
            crate::reply_images::rewrite_result_images(
                &self.doc_host,
                &self.workspace,
                &thread.child_chat_id,
                &thread.parent_chat_id,
                &reply,
            )
        });
        let body = zeron_proto::bot_thread::result_body(
            thread,
            reply.as_deref().filter(|r| !r.trim().is_empty()),
        );
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: thread.bot_id.clone(),
            chat_id: thread.parent_chat_id.clone(),
            label: TurnLabel::Result {
                about: thread.title.clone(),
            },
            body,
            reply_to: None,
            expectation_id: None,
        });
        // Marked reported with the turn's id: a crash before this line leaves
        // the thread owed (and the next look queues it again), a crash after
        // finds it reported and sends nothing more.
        self.threads.update_thread(&thread.thread_id, |row| {
            row.result_turn_id = Some(turn.id.clone());
        });
    }
}

enum Send {
    Sent,
    /// A turn is in flight in the child: try again shortly.
    Busy,
    /// It could not start; retried, never dropped.
    Failed(String),
}

/// A child's final words, read from its transcript under the thread's message
/// (empty when it wrote none, or when its transcript doesn't hold the brief).
///
/// The reply starts after the *latest* person's row, not merely after the
/// thread's brief: a steer lands a later row inside the same turn, and the
/// answer the bot needs is what followed it, not what came before (issue #409).
/// The thread's own message must be in the transcript — without it the thread
/// never went out, and there is nothing that could be its words.
fn read_reply(doc_host: &DocHost, chat_id: &str, message_id: &str) -> Option<String> {
    use zeron_doc::{MessagePart, MessageRole};
    let entries = doc_host
        .open(chat_id)
        .ok()
        .and_then(|handle| handle.doc().read_entries_shared().ok())?;
    let at = entries.iter().position(|entry| entry.id == message_id)?;
    let start = entries
        .iter()
        .rposition(|entry| entry.role == MessageRole::User)
        .filter(|last| *last >= at)
        .map_or(at + 1, |last| last + 1);
    let mut said = String::new();
    for entry in entries[start..]
        .iter()
        .filter(|e| e.role == MessageRole::Assistant)
    {
        let mut text: Vec<&str> = Vec::new();
        for part in &entry.parts {
            match part {
                MessagePart::Text { text: t, .. } => text.push(t),
                MessagePart::Error { message, .. } => text.push(message),
                // (The words after its last tool call are the reply.)
                MessagePart::Tool { .. } => text.clear(),
                _ => {}
            }
        }
        let text = text.join("\n\n").trim().to_owned();
        if !text.is_empty() {
            said = text;
        }
    }
    Some(said)
}

/// Whether a thread's brief has gone out: the supervisor's `was_sent`, or a
/// row that was continued under a later turn (issue #409). A continued row is
/// never sent its original brief again — `message_id` names the follow-up, and
/// replaying `child_message` would run the brief in its place.
fn brief_started(thread: &BotThread, was_sent: bool) -> bool {
    thread.is_open() && (thread.continued || was_sent)
}

/// What the command carrying a thread's message says about the turn it asked
/// for. The ledger is the only record of a send that never reached the child's
/// transcript, so it is what tells "still on its way" from "nothing will ever
/// start this" (issue #536).
#[derive(Debug, Clone, PartialEq, Eq)]
enum BriefStanding {
    /// No command carried the message: never sent.
    None,
    /// A queued command no drain has executed yet: the send may still start it.
    Pending,
    /// Resolved without running it (rejected, expired, superseded): nothing
    /// will start the turn. Carries the reason the engine recorded, if any.
    Dead(Option<String>),
    /// Stopped before it ran: the person's Stop, not a failure.
    Cancelled,
    /// It ran; the transcript and the session row speak for the turn now.
    Ran,
}

fn brief_standing(command: Option<&zeron_doc::SessionCommandEntry>) -> BriefStanding {
    use zeron_doc::SessionCommandStatus;
    let Some(command) = command else {
        return BriefStanding::None;
    };
    match command.status {
        SessionCommandStatus::Pending => BriefStanding::Pending,
        SessionCommandStatus::Rejected
        | SessionCommandStatus::Expired
        | SessionCommandStatus::Superseded => BriefStanding::Dead(command.resolution.clone()),
        SessionCommandStatus::Cancelled => BriefStanding::Cancelled,
        SessionCommandStatus::Applied => BriefStanding::Ran,
    }
}

/// What a child's session row says of its thread. `None`: nothing to go by (no
/// row yet, or one whose device went quiet), so it stands as it was.
///
/// `started` says the thread's brief has gone out (the supervisor's `was_sent`).
/// A started thread is never `Queued`: once it was dispatched it is running
/// until a row or its transcript says it ended, so a missing or stale row — or
/// an `Idle` row without an outcome of this thread's own — cannot leave the
/// chip on `Queued` (issue #408).
fn status_of(
    thread: &BotThread,
    row: Option<&zeron_proto::Session>,
    now: chrono::DateTime<Utc>,
    started: bool,
) -> Option<BotThreadStatus> {
    let Some(row) = row else {
        return started.then_some(running_or(thread));
    };
    if zeron_proto::view::session_stale(row, now) {
        return started.then_some(running_or(thread));
    }
    match row.status {
        SessionStatus::Working => Some(BotThreadStatus::Running),
        SessionStatus::AwaitingInput => Some(BotThreadStatus::AwaitingInput),
        SessionStatus::Errored => Some(BotThreadStatus::Failed),
        // Its turn ended into a wait of its own: not done, and its completion
        // is held back (a wait whose device went quiet says nothing).
        SessionStatus::Idle if row.waiting.is_some() => zeron_proto::view::waiting(Some(row), now)
            .map(|_| BotThreadStatus::Running),
        SessionStatus::Idle => {
            // The turn this thread started is the outcome that came after the
            // row was written (an older one is another turn's).
            let outcome = row
                .last_turn_outcome
                .filter(|outcome| outcome.finished_at > thread.created_at);
            if let Some(outcome) = outcome {
                return match outcome.status {
                    // Its engine stopped, and its next start goes on with it.
                    DoneStatus::Interrupted if outcome.resumes => None,
                    DoneStatus::Interrupted => Some(BotThreadStatus::Cancelled),
                    DoneStatus::Errored => Some(BotThreadStatus::Failed),
                    DoneStatus::Completed => Some(BotThreadStatus::Completed),
                };
            }
            // No outcome of its own here (an adopted session, or a row this
            // device only reads): a turn it was seen to run and finished
            // writing is done, and the reply is read. Never for a thread that
            // was continued (issue #409): its last completed turn is the
            // settled one before the follow-up, not the new turn's outcome.
            if started
                && !thread.continued
                && row.last_completed_turn.as_deref().is_some_and(|turn| !turn.is_empty())
            {
                return Some(BotThreadStatus::Completed);
            }
            None
        }
    }
}

/// A started thread's state when its row says nothing: running, unless it had
/// already moved past that (`AwaitingInput` is the child asking, which no row
/// contradicts). Never `Queued` — a brief that went out has been started.
fn running_or(thread: &BotThread) -> BotThreadStatus {
    match thread.status {
        BotThreadStatus::Queued => BotThreadStatus::Running,
        status => status,
    }
}

/// The child's own message, as the engine writes it: the bot's brief, then the
/// one thing the thread has to know about how its work returns.
pub fn child_message(thread: &BotThread) -> String {
    let mut message = format!(
        "{}\n\n{}\n",
        thread.brief.trim(),
        crate::bots::thread_brief_note()
    );
    if thread.spawn_id.is_some() {
        // A mesh thread's home is a copy taken at spawn (ADR 0084 §5). The
        // note is in the brief itself because the target queues this verbatim;
        // the target replaces it with the same note carrying its own facts —
        // the machine, when the copy was taken, and what it does not have.
        let note = crate::spawn_bundle::thread_note(&thread.device_id, &thread.created_at, &[]);
        message = crate::spawn_bundle::with_thread_note(&message, &note);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::{HarnessId, NativeTurnOutcome, Session};

    fn thread() -> BotThread {
        let now = Utc::now();
        BotThread {
            thread_id: "t-1".into(),
            bot_id: "ada".into(),
            parent_chat_id: "ada-chat".into(),
            parent_turn_id: "turn-1".into(),
            chip_chat_id: None,
            chip_turn_id: None,
            child_chat_id: "child".into(),
            device_id: "dev".into(),
            title: "the failing test".into(),
            brief: "fix the failing test".into(),
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            workspace: None,
            subbot_id: None,
            status: BotThreadStatus::Queued,
            message_id: "m-1".into(),
            continued: false,
            spawn_id: None,
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id: None,
        }
    }

    fn row(status: SessionStatus) -> Session {
        Session {
            chat_id: "child".into(),
            device_id: "dev".into(),
            status,
            started_at: None,
            updated_at: Utc::now(),
            last_completed_turn: None,
            last_turn_outcome: None,
            running_subagents: 0,
            background_tasks: vec![],
            waiting: None,
            blocked_on_wait: false,
            terminal_activity: None,
        }
    }

    fn outcome(status: DoneStatus, resumes: bool) -> NativeTurnOutcome {
        NativeTurnOutcome {
            status,
            finished_at: Utc::now(),
            resumes,
        }
    }

    #[test]
    fn a_running_child_reads_running_and_a_missing_row_says_nothing() {
        let thread = thread();
        let now = Utc::now();
        assert_eq!(status_of(&thread, None, now, false), None);
        assert_eq!(
            status_of(&thread, Some(&row(SessionStatus::Working)), now, false),
            Some(BotThreadStatus::Running)
        );
        assert_eq!(
            status_of(&thread, Some(&row(SessionStatus::AwaitingInput)), now, false),
            Some(BotThreadStatus::AwaitingInput)
        );
        assert_eq!(
            status_of(&thread, Some(&row(SessionStatus::Errored)), now, false),
            Some(BotThreadStatus::Failed)
        );
    }

    #[test]
    fn an_idle_child_is_done_only_once_its_turn_outcame_the_thread() {
        let mut thread = thread();
        thread.status = BotThreadStatus::Running;
        let now = Utc::now();
        let mut idle = row(SessionStatus::Idle);
        assert_eq!(status_of(&thread, Some(&idle), now, true), None, "nothing to go by yet");

        idle.last_turn_outcome = Some(outcome(DoneStatus::Completed, false));
        assert_eq!(
            status_of(&thread, Some(&idle), now, true),
            Some(BotThreadStatus::Completed)
        );

        // A stop the engine wrote before it went: next start resumes it.
        idle.last_turn_outcome = Some(outcome(DoneStatus::Interrupted, true));
        assert_eq!(status_of(&thread, Some(&idle), now, true), None);
        idle.last_turn_outcome = Some(outcome(DoneStatus::Interrupted, false));
        assert_eq!(
            status_of(&thread, Some(&idle), now, true),
            Some(BotThreadStatus::Cancelled)
        );
    }

    #[test]
    fn a_started_thread_never_reads_queued_when_its_row_is_missing_or_stale() {
        let mut thread = thread();
        thread.status = BotThreadStatus::Queued;
        thread.sent_at = Some(Utc::now());
        let now = Utc::now();
        // The brief went out and the row has not synced here: it is running,
        // not still queued (issue #408).
        assert_eq!(
            status_of(&thread, None, now, true),
            Some(BotThreadStatus::Running)
        );
        let mut stale = row(SessionStatus::Working);
        stale.updated_at = now - chrono::Duration::hours(2);
        assert_eq!(
            status_of(&thread, Some(&stale), now, true),
            Some(BotThreadStatus::Running)
        );
        // A row saying it asks is kept: no missing row contradicts it.
        thread.status = BotThreadStatus::AwaitingInput;
        assert_eq!(
            status_of(&thread, None, now, true),
            Some(BotThreadStatus::AwaitingInput)
        );
    }

    #[test]
    fn a_started_queued_thread_is_done_once_its_turn_has_completed() {
        let mut thread = thread();
        thread.status = BotThreadStatus::Queued;
        thread.sent_at = Some(Utc::now());
        let now = Utc::now();
        let mut idle = row(SessionStatus::Idle);
        idle.last_completed_turn = Some("turn-1".into());
        // The outcome landed before this row was written, so only the completed
        // turn says the thread ended; being queued no longer withholds it.
        idle.last_turn_outcome = None;
        assert_eq!(
            status_of(&thread, Some(&idle), now, true),
            Some(BotThreadStatus::Completed)
        );
    }

    fn command(
        status: zeron_doc::SessionCommandStatus,
        resolution: Option<&str>,
    ) -> zeron_doc::SessionCommandEntry {
        serde_json::from_value(serde_json::json!({
            "id": "c-1",
            "payload": {
                "kind": "run",
                "messageId": "m-1",
                "request": {
                    "prompt": "fix the failing test",
                    "model": null,
                    "reasoning": null,
                    "cwd": "/tmp",
                    "sandbox": "workspace-write",
                    "resume": null,
                },
            },
            "issuedBy": "dev",
            "issuedAt": 0,
            "status": status,
            "resolution": resolution,
        }))
        .expect("a command row")
    }

    #[test]
    fn a_resolved_send_is_never_read_as_still_on_its_way() {
        use zeron_doc::SessionCommandStatus as S;
        assert_eq!(brief_standing(None), BriefStanding::None);
        assert_eq!(
            brief_standing(Some(&command(S::Pending, None))),
            BriefStanding::Pending
        );
        // It ran: the transcript and session row speak for the turn.
        assert_eq!(
            brief_standing(Some(&command(S::Applied, None))),
            BriefStanding::Ran
        );
        // Issue #536: a worktree that could not be cut left this behind, and
        // reading it as "still queued" kept the thread running over an empty
        // chat until a person intervened.
        assert_eq!(
            brief_standing(Some(&command(
                S::Rejected,
                Some("git: fatal: invalid reference: HEAD")
            ))),
            BriefStanding::Dead(Some("git: fatal: invalid reference: HEAD".into()))
        );
        assert_eq!(
            brief_standing(Some(&command(S::Expired, None))),
            BriefStanding::Dead(None)
        );
        assert_eq!(
            brief_standing(Some(&command(S::Superseded, None))),
            BriefStanding::Dead(None)
        );
        assert_eq!(
            brief_standing(Some(&command(S::Cancelled, None))),
            BriefStanding::Cancelled
        );
    }

    #[test]
    fn a_claimed_send_is_believed_only_while_it_could_still_be_landing() {
        let now = Utc::now();
        // Never claimed: it has not been sent.
        assert!(!claim_is_live(None, now));
        // Claimed a moment ago: boot recovery may still be draining it.
        assert!(claim_is_live(Some(now - chrono::Duration::milliseconds(200)), now));
        // Claimed longer ago than the grace: a crash's claim, sent again.
        assert!(!claim_is_live(
            Some(now - CLAIM_GRACE - chrono::Duration::seconds(1)),
            now
        ));
    }

    #[test]
    fn a_store_keeps_its_rows_across_a_reopen_and_bounds_itself() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotThreads::open(dir.path());
        store.insert(thread());
        assert_eq!(store.of_bot("ada").len(), 1);
        assert_eq!(store.of_parent("ada-chat").len(), 1);
        assert_eq!(store.open_of_bot("ada"), 1);
        assert_eq!(BotThreads::open(dir.path()).of_child("child").unwrap().thread_id, "t-1");
    }

    #[test]
    fn the_children_message_carries_the_brief_and_the_build_rule() {
        // Issue #391: a subbot thread is handed the brief and the thread note, and
        // the note has to say that builds belong in this thread's folder — the
        // same rule the parent's prompt states at length, in one clause.
        let message = child_message(&thread());
        assert!(message.starts_with("fix the failing test"), "{message}");
        assert!(
            message.contains("Builds and test runs belong in that folder too"),
            "{message}"
        );
        assert!(
            message.contains("build output is per-checkout"),
            "{message}"
        );
        assert!(
            message.contains("waits on its lock and leaves this one cold"),
            "{message}"
        );
        assert!(message.contains("never a shared clone"), "{message}");
    }

    #[test]
    fn a_continued_thread_waits_for_its_own_turn_not_the_old_completed_one() {
        let mut thread = thread();
        thread.status = BotThreadStatus::Running;
        thread.continued = true;
        thread.created_at = Utc::now() - chrono::Duration::seconds(1);
        let now = Utc::now();
        let mut idle = row(SessionStatus::Idle);
        // The turn that completed before the follow-up is not its outcome.
        idle.last_completed_turn = Some("turn-before".into());
        assert_eq!(status_of(&thread, Some(&idle), now, true), None);
        // The follow-up's own outcome, after the reopen, settles it.
        idle.last_turn_outcome = Some(outcome(DoneStatus::Completed, false));
        assert_eq!(
            status_of(&thread, Some(&idle), now, true),
            Some(BotThreadStatus::Completed)
        );
    }

    #[test]
    fn a_continued_row_is_never_sent_its_original_brief_again() {
        let mut thread = thread();
        // A first brief the transcript does not hold yet is sent.
        assert!(!brief_started(&thread, false));
        assert!(brief_started(&thread, true));
        // A row continued under a follow-up's message id is never replayed,
        // even when its command is gone: that would run the wrong brief.
        thread.continued = true;
        assert!(brief_started(&thread, false));
    }

    #[test]
    fn a_settled_row_reopens_under_a_new_message_and_an_open_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotThreads::open(dir.path());
        // Open: nothing to reopen, and no row at all means no row.
        store.insert(thread());
        assert!(store.reopen("child", "m-2").is_none(), "an open thread stays as it is");
        assert!(store.reopen("nope", "m-2").is_none(), "a chat that is no thread");

        // Settled and reported: reopened under the follow-up's message, owing
        // a fresh result, its birth moved so `status_of` reads the new turn.
        let old_birth = store.of_child("child").unwrap().created_at;
        store.update_thread("t-1", |row| {
            row.status = BotThreadStatus::Completed;
            row.settled_at = Some(Utc::now());
            row.result_turn_id = Some("turn-old".into());
        });
        let reopened = store.reopen("child", "m-2").expect("a settled row reopens");
        // A started thread is never Queued (issue #408): the new turn is on
        // its way, so the row reads Running from the moment it reopens.
        assert_eq!(reopened.status, BotThreadStatus::Running);
        assert_eq!(reopened.message_id, "m-2");
        assert!(reopened.continued);
        assert!(reopened.settled_at.is_none());
        assert!(reopened.result_turn_id.is_none());
        assert!(!reopened.owes_result(), "open threads owe nothing yet");
        assert!(reopened.created_at > old_birth, "born again for the new turn");
        assert!(reopened.sent_at.is_some(), "a follow-up that is already sent");
    }

    #[test]
    fn an_unreadable_store_costs_the_rows_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bot-threads.json"), b"{ not json").unwrap();
        let store = BotThreads::open(dir.path());
        assert!(store.of_bot("ada").is_empty());
        assert_eq!(store.insert(thread()).thread_id, "t-1");
    }
}
