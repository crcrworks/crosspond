//! Turns that nothing is driving (issue #269). A run's harness reports its own
//! end, and a run that dies takes its stream with it — but a driver can hang
//! with its process alive, and a status row can outlive the run that set it.
//! Either way the chat sat in Loading with nothing coming, and the person's
//! Stop went nowhere.
//!
//! This is the backstop: once the engine is up (boot recovery has already run)
//! and then on a slow tick, every turn the engine thinks is in flight is
//! checked against what is actually running it.
//! A turn whose agent process is gone, or that has shown no sign of life past
//! the engine's patience, is settled as failed with a reason — the transcript,
//! the session row and (for a thread) the collaboration ledger all say what
//! became of it. A chat can never hang in Loading forever.
//!
//! This is not the liveness heartbeat ([`HEARTBEAT_CHECK`]) and not the
//! quiesce watchdog: those answer "is the engine alive" and "did the agent go
//! quiet mid-stream". This answers "is anything running this turn at all",
//! which is what a stop needs to be true before it can be honored.

use super::*;
use std::sync::atomic::Ordering;
use zeron_proto::collaboration::TurnFailureKind;

/// How long a turn may show no sign of life before it is settled as failed.
/// Generous on purpose: a real turn answers with something — reasoning, a
/// command, an input request — far sooner than this.
const TURN_SILENCE_MS: i64 = 45 * 60 * 1000;
/// The same, for a turn that says it has work open (a command running, a
/// question out, background subagents): real work can be quiet for a long
/// time, a hang can be quiet forever.
const TURN_WORK_SILENCE_MS: i64 = 3 * 60 * 60 * 1000;
/// How often the reconcile looks. Slow: the windows above are half-hours, and
/// every pass reads a process table.
const RECONCILE_TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// One turn the reconcile ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledTurn {
    pub chat_id: String,
    pub reason: String,
}

impl SessionsEngine {
    /// Run the reconcile forever: a pass as soon as the engine is up, then one
    /// per tick, holding the engine weakly: the task dies with it.
    pub(crate) fn track_turn_reconcile(&self) {
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            // The first pass comes before the first sleep: a chat left loading
            // across a restart settles now, not a tick later.
            loop {
                let Some(inner) = inner.upgrade() else { break };
                let sessions = SessionsEngine { inner };
                for settled in sessions.reconcile_turns() {
                    tracing::warn!(
                        chat = %settled.chat_id,
                        reason = %settled.reason,
                        "settled a turn nothing was running (issue #269)"
                    );
                }
                tokio::time::sleep(RECONCILE_TICK).await;
            }
        });
    }

    /// One pass with the shipped windows.
    pub fn reconcile_turns(&self) -> Vec<SettledTurn> {
        self.reconcile_turns_with(TURN_SILENCE_MS, TURN_WORK_SILENCE_MS)
    }

    /// One pass with the windows given (tests drive these).
    pub(crate) fn reconcile_turns_with(&self, silence_ms: i64, work_ms: i64) -> Vec<SettledTurn> {
        let now = crate::now_ms();
        let mut settled = Vec::new();
        // Snapshot under the lock; act outside it.
        struct Live {
            chat_id: String,
            activity: i64,
            pid: Option<u32>,
            engine_tx: mpsc::UnboundedSender<AgentEvent>,
            token: tokio_util::sync::CancellationToken,
            busy: bool,
        }
        let live: Vec<Live> = lock(&self.inner.runs)
            .iter()
            .map(|(chat_id, run)| {
                let session = lock(&self.inner.statuses).get(chat_id).cloned();
                let busy = run.open_tools.load(Ordering::Acquire) > 0
                    || run.turn.background_live()
                    || session.as_ref().is_some_and(|s| is_active(s) && s.status == SessionStatus::AwaitingInput);
                Live {
                    chat_id: chat_id.clone(),
                    activity: run.last_activity.load(Ordering::Acquire),
                    pid: run.turn.agent_pid(),
                    engine_tx: run.engine_tx.clone(),
                    token: run.interrupt_token.clone(),
                    busy,
                }
            })
            .filter(|live| self.turn_in_flight(&live.chat_id))
            .collect();
        for run in live {
            let reason = match run.pid {
                // A process table says it plainly: nothing will ever finish
                // this turn.
                Some(pid) if zeron_harness::process::live(pid) == Some(false) => Some(format!(
                    "the agent process that ran this turn (pid {pid}) is gone — settled as failed"
                )),
                _ => {
                    let quiet = now - run.activity;
                    let window = if run.busy { work_ms } else { silence_ms };
                    (quiet >= window).then(|| {
                        format!(
                            "no sign of life from the agent for {} minutes — settled as failed",
                            quiet / 60_000
                        )
                    })
                }
            };
            let Some(reason) = reason else { continue };
            // The turn's own end, delivered the way the harness's would be:
            // the entry is stamped, the journal closes, the session settles.
            let _ = run.engine_tx.send(AgentEvent::Done {
                status: DoneStatus::Errored,
                result: None,
                error: Some(reason.clone()),
                session_id: None,
            });
            // … and the runtime goes with it, so a hung driver cannot hold the
            // process (or the chat's lease) after its turn is over.
            run.token.cancel();
            self.note_collaboration_turn_failure(&run.chat_id, TurnFailureKind::Failed, &reason);
            settled.push(SettledTurn {
                chat_id: run.chat_id,
                reason,
            });
        }
        // A row still reading as in flight with nothing running it: its run
        // died without settling and left the chat loading.
        let orphans: Vec<String> = {
            let runs = lock(&self.inner.runs);
            lock(&self.inner.statuses)
                .iter()
                .filter(|(chat_id, session)| {
                    is_active(session)
                        && !runs.contains_key(*chat_id)
                        && now - session.updated_at.timestamp_millis() >= silence_ms
                })
                .map(|(chat_id, _)| chat_id.clone())
                .collect()
        };
        for chat_id in orphans {
            let reason =
                "the turn's run is gone and nothing is running it — settled as failed".to_owned();
            if self.settle_abandoned_turn(
                &chat_id,
                DoneStatus::Errored,
                Some(TurnFailureKind::Failed),
                &reason,
            ) {
                settled.push(SettledTurn { chat_id, reason });
            }
        }
        settled
    }

    /// A Stop that found nothing to tear down still ends what the chat shows:
    /// a row left reading as working with no run behind it settles now (issue
    /// #269). True for the call that settled it.
    ///
    /// Not every caller of this is a person's Stop — a config restart, a
    /// deleted space and a shutdown tear down too — so this settles the row
    /// and leaves the thread's word to the person's Stop, written where it is
    /// issued ([`Self::note_collaboration_stop`]).
    pub fn settle_stopped_turn(&self, chat_id: &str) -> bool {
        if lock(&self.inner.runs).contains_key(chat_id) || !self.turn_in_flight(chat_id) {
            return false;
        }
        self.settle_abandoned_turn(
            chat_id,
            DoneStatus::Interrupted,
            None,
            "the turn was stopped, and nothing was left running it",
        )
    }

    /// Settle a turn with no run left to settle it: publish its end, stamp
    /// whatever stream was left open, leave the reason in the transcript, and
    /// put the session row to Idle. `kind` writes the turn's end on the
    /// collaboration thread it speaks in, when the caller knows it ended
    /// without a hand-off.
    fn settle_abandoned_turn(
        &self,
        chat_id: &str,
        status: DoneStatus,
        kind: Option<TurnFailureKind>,
        note: &str,
    ) -> bool {
        if !self.turn_in_flight(chat_id) {
            return false;
        }
        let Ok(handle) = self.doc_handle(chat_id) else {
            return false;
        };
        // Same order as a boot recovery: the Done first (so a watcher never
        // sees Idle before the end), then the entry's stamp.
        let done = AgentEvent::Done {
            status,
            result: None,
            error: Some(note.to_owned()),
            session_id: None,
        };
        self.inner.publish(chat_id, &done);
        let Ok(stamped) = handle.mark_abandoned_streams(note) else {
            return false;
        };
        if stamped.is_empty() {
            let entries = handle.doc().read_entries().unwrap_or_default();
            if let Some(last) = entries.iter().rev().find(|e| e.role == MessageRole::User) {
                match self.inner.doc_host() {
                    Some(host) => {
                        let _ = host.note_turn_failure(chat_id, &last.id, note);
                    }
                    None => {
                        let _ = handle.push_turn_failure_note(&last.id, note, None);
                    }
                }
            }
        }
        // Failed reads as failed on the row, not as a finished turn.
        let settled = match status {
            DoneStatus::Errored => SessionStatus::Errored,
            _ => SessionStatus::Idle,
        };
        self.inner
            .set_status_with_completion(chat_id, settled, false, None, Some(status));
        if let Some(kind) = kind {
            self.note_collaboration_turn_failure(chat_id, kind, note);
        }
        true
    }

    /// When `chat_id` speaks in a collaboration thread, write down that its
    /// turn ended without a hand-off (issue #269): the thread says what
    /// became of it instead of reading as running. Elsewhere, nothing.
    pub(crate) fn note_collaboration_turn_failure(
        &self,
        chat_id: &str,
        kind: TurnFailureKind,
        reason: &str,
    ) {
        let Some(host) = self.inner.doc_host() else {
            return;
        };
        let Some(store) = host.collaborations() else {
            return;
        };
        if store.is_migrated_chat(chat_id) {
            return;
        }
        if store
            .note_chat_turn_failure(chat_id, kind, reason)
            .is_some()
        {
            tracing::info!(
                chat = %chat_id,
                kind = kind.as_str(),
                "a collaboration turn ended without a hand-off"
            );
        }
    }
}
