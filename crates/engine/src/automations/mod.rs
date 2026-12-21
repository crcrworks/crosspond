//! Automations: "when condition X occurs, wake bot B with this prompt".
//!
//! A bot is not driven by the person (ADR 0004), and everything else that wakes
//! one is *another* thing happening: a thread finishing, a bot writing, a
//! mention. An automation is the bot's own standing wiring — a morning report,
//! "remind me tomorrow at 8", a webhook — and the whole of it is data plus one
//! engine tick (issue #31, ADR 0017).
//!
//! What lives here:
//!
//! - **the ledger** ([`AutomationStore`], `automations.json` under the profile's
//!   store root, beside `bot-turns.json`): the rows, and the runs they produced.
//!   Written before anything acts on it, so an engine that stops mid-flight
//!   finds the evidence on its next boot.
//! - **the tick** ([`Supervisor`]): one task, for the life of the engine, that
//!   fires what is due and starts runs. It is the only writer of a run's start.
//! - **the settle** ([`AutomationStore::settle`], run once before the tick
//!   fires anything): a restart never leaves a run ambiguous, and nothing is
//!   scheduled until every open run is decided.
//! - **the away guard** ([`Away`]): a person who has not written for
//!   [`AWAY_AFTER`] has their automations held, except the ones that opted out
//!   with `keep_running`.
//!
//! Firing is *only* an enqueue: onto the bot turn queue for `thread = main`,
//! and into a child thread (the machinery ADR 0006 already has, whose result
//! comes back as a `[result for …]` turn) for the default `thread = child`. The
//! obligation to deliver what a run found stays the bot's; nothing here tracks
//! a debt.

pub mod events;
mod schedule;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::automation::{
    Automation, AutomationRun, AutomationRunStatus, AutomationStatus, ExecutionThread, TriggerKind,
    WhenMissed,
};
use zeron_proto::TurnLabel;

use crate::bot_turns::NewTurn;
use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// How long a person's silence holds their automations: three days of not
/// writing, and the bot stops waking itself (unless the automation says
/// `keep_running`). Their next message lets them all go again.
pub const AWAY_AFTER: Duration = Duration::from_secs(72 * 60 * 60);

/// How often the tick looks when nothing else rouses it (tests shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub tick: Duration,
    /// The longest wait between looks, however far off the next slot is: a
    /// laptop waking from sleep has to notice quickly.
    pub max_sleep: Duration,
    /// The first wait before retrying a run that found its chat busy.
    pub retry: Duration,
    /// How long a claimed run may stay claimed before the settle takes it as a
    /// crash's (boot recovery drains a queued turn in milliseconds).
    pub claim_grace: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            max_sleep: Duration::from_secs(30),
            retry: Duration::from_secs(2),
            claim_grace: Duration::from_secs(15),
        }
    }
}

/// The longest a busy chat's run waits between tries.
const MAX_RETRY: Duration = Duration::from_secs(60);
/// Rows kept: an automation runs for years, so its runs are pruned rather than
/// its ledger. Recent ones are what the list and a settle read.
const KEEP_RUNS_PER_AUTOMATION: usize = 50;
/// A settled run older than this goes.
const KEEP_RUNS_FOR: chrono::Duration = chrono::Duration::days(30);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    automations: Vec<Automation>,
    runs: Vec<AutomationRun>,
    /// Events already fired or folded, by [`events::Event::key`]: the same
    /// event never fires twice, however often it is delivered.
    events: Vec<SeenEvent>,
}

/// One event this engine has already acted on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeenEvent {
    key: String,
    at: DateTime<Utc>,
}

/// How long an event's identity is remembered (a webhook's retries are minutes
/// apart; a month is generous and bounded).
const KEEP_EVENTS_FOR: chrono::Duration = chrono::Duration::days(30);
const KEEP_EVENTS: usize = 2_000;

/// One file, one lock: the rows and the evidence are always changed together
/// (a run is written in the same write that moves its automation's slot).
#[derive(Clone)]
pub struct AutomationStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    /// Rung on every change: the tick waits on it instead of polling.
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
    /// Whether a restart's settle has finished. Nothing scheduled fires
    /// before it has: a firing while a run is still ambiguous would be a
    /// duplicate.
    ready: Arc<std::sync::atomic::AtomicBool>,
    /// The person's presence: one ledger, one place (the ledger decides what
    /// is held, so a caller cannot read a stale copy).
    away: Away,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AutomationStore {
    /// Open the ledger under a profile's store root. A file that cannot be read
    /// costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("automations.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "automations couldn't be read; starting over");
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
                ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                away: Away::open(store_root),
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

    /// Whether the boot settle has finished; nothing fires before it has.
    pub fn is_ready(&self) -> bool {
        self.inner.ready.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn set_ready(&self, ready: bool) {
        self.inner
            .ready
            .store(ready, std::sync::atomic::Ordering::SeqCst);
        self.inner.changed.send_modify(|n| *n += 1);
    }

    /// Every automation of one bot, oldest first.
    pub fn of_bot(&self, bot_id: &str) -> Vec<Automation> {
        lock(&self.inner.state)
            .automations
            .iter()
            .filter(|row| row.bot_id == bot_id)
            .cloned()
            .collect()
    }

    /// Every automation this device fires.
    pub fn all(&self) -> Vec<Automation> {
        lock(&self.inner.state).automations.clone()
    }

    pub fn get(&self, id: &str) -> Option<Automation> {
        lock(&self.inner.state)
            .automations
            .iter()
            .find(|row| row.id == id)
            .cloned()
    }

    /// One automation's runs, oldest first.
    pub fn runs_of(&self, automation_id: &str) -> Vec<AutomationRun> {
        lock(&self.inner.state)
            .runs
            .iter()
            .filter(|run| run.automation_id == automation_id)
            .cloned()
            .collect()
    }

    /// The runs written but not started yet (an event's, or a slot whose chat
    /// was busy): the tick starts them, oldest first.
    pub fn pending_runs(&self) -> Vec<AutomationRun> {
        lock(&self.inner.state)
            .runs
            .iter()
            .filter(|run| run.status == AutomationRunStatus::Pending)
            .cloned()
            .collect()
    }

    /// Whether this event has already been acted on.
    pub fn seen_event(&self, key: &str) -> bool {
        lock(&self.inner.state)
            .events
            .iter()
            .any(|seen| seen.key == key)
    }

    /// Remember an event's identity, in the same write that acted on it.
    fn record_event(&self, key: &str, at: DateTime<Utc>) {
        self.update(|state| {
            if !state.events.iter().any(|seen| seen.key == key) {
                state.events.push(SeenEvent {
                    key: key.to_string(),
                    at,
                });
            }
        });
    }

    /// The runs still open (pending or running), oldest first: the settle's
    /// work, and what the tick must not duplicate.
    pub fn open_runs(&self) -> Vec<AutomationRun> {
        lock(&self.inner.state)
            .runs
            .iter()
            .filter(|run| run.status.is_open())
            .cloned()
            .collect()
    }

    /// Write a new automation down, with its first slot. The slot is computed
    /// here (never by the caller) so the row and its `next_due_at` agree.
    pub fn insert(&self, mut row: Automation, now: DateTime<Utc>) -> Result<Automation, String> {
        schedule::validate(&row.trigger, now)?;
        row.next_due_at = schedule::next_due(&row.trigger, now)?;
        row.created_at = now;
        row.updated_at = now;
        Ok(self.update(|state| {
            state.automations.push(row.clone());
            row
        }))
    }

    /// Apply `change` to one automation and keep what it left on disk.
    pub fn update_automation<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Automation) -> T,
    ) -> Option<T> {
        self.update(|state| {
            let row = state.automations.iter_mut().find(|row| row.id == id)?;
            let out = change(row);
            row.updated_at = Utc::now();
            Some(out)
        })
    }

    /// Move each automation's anchor chat to the top-level room above it, and
    /// clear an anchor whose chat is gone so it reports in the bot home's
    /// activity instead of resurrecting a chat (issue #917, Unit 6). Idempotent:
    /// a row already pointing at its room (or already `None`) writes nothing.
    pub fn migrate_anchors(&self, resolve: &dyn Fn(&str) -> Option<String>) -> usize {
        let changes: Vec<(String, Option<String>)> = self
            .all()
            .into_iter()
            .filter_map(|row| {
                let anchor = row.chat_id.as_deref()?;
                let next = resolve(anchor);
                (next.as_deref() != Some(anchor)).then_some((row.id, next))
            })
            .collect();
        if changes.is_empty() {
            return 0;
        }
        let count = changes.len();
        let now = Utc::now();
        self.update(|state| {
            for (id, chat) in &changes {
                if let Some(row) = state.automations.iter_mut().find(|row| row.id == *id) {
                    row.chat_id = chat.clone();
                    row.updated_at = now;
                }
            }
            ()
        });
        count
    }

    /// Remove an automation, and settle its open runs as closed (a deleted
    /// automation's run has nobody to report to).
    pub fn remove(&self, id: &str) -> Option<Automation> {
        self.update(|state| {
            let index = state.automations.iter().position(|row| row.id == id)?;
            let removed = state.automations.remove(index);
            let now = Utc::now();
            for run in state
                .runs
                .iter_mut()
                .filter(|run| run.automation_id == id && run.status.is_open())
            {
                run.status = AutomationRunStatus::Closed;
                run.finished_at = Some(now);
                run.result = Some("its automation was deleted".into());
            }
            Some(removed)
        })
    }

    /// Write a run down (pending), in the same write that moves its
    /// automation's slot past it — so a restart between "the slot fired" and
    /// "the run started" finds the run rather than a ready slot.
    fn create_run(&self, automation_id: &str, run: AutomationRun, next_due_at: Option<DateTime<Utc>>) {
        self.update(|state| {
            if let Some(row) = state.automations.iter_mut().find(|row| row.id == automation_id) {
                row.next_due_at = next_due_at;
                row.last_fired_at = Some(run.created_at);
                row.updated_at = run.created_at;
            }
            state.runs.push(run);
        });
    }

    /// Write a run down without moving any automation's slot — the path a test
    /// (and an event, whose run covers no slot) takes.
    #[doc(hidden)]
    pub fn create_run_now(&self, automation_id: &str, run: AutomationRun) {
        self.create_run(automation_id, run, self.get(automation_id).and_then(|row| row.next_due_at));
    }

    /// Apply `change` to one run.
    fn update_run<T>(&self, id: &str, change: impl FnOnce(&mut AutomationRun) -> T) -> Option<T> {
        self.update(|state| {
            let run = state.runs.iter_mut().find(|run| run.id == id)?;
            Some(change(run))
        })
    }

    /// A run stopped or failed: settle it, and say whether it was the last
    /// open one of its automation (whose voice has nothing left to say).
    fn settle_run(&self, id: &str, status: AutomationRunStatus, result: Option<String>) {
        let now = Utc::now();
        self.update(|state| {
            let Some(run) = state.runs.iter_mut().find(|run| run.id == id) else {
                return;
            };
            run.status = status;
            run.finished_at = Some(now);
            if let Some(result) = result.clone() {
                run.result = Some(result);
            }
            let automation_id = run.automation_id.clone();
            let bot_id = run.bot_id.clone();
            if status == AutomationRunStatus::Completed
                && let Some(row) = state.automations.iter_mut().find(|row| row.id == automation_id)
            {
                row.last_success_at = Some(now);
                row.updated_at = now;
            }
            // A one-shot that has run deletes itself: the row went in with the
            // run that finished it, so the list never shows a dead reminder.
            let finished_one_shot = state
                .automations
                .iter()
                .find(|row| row.id == automation_id)
                .is_some_and(|row| row.trigger.kind() == TriggerKind::Once && row.next_due_at.is_none());
            if finished_one_shot {
                state.automations.retain(|row| row.id != automation_id);
                tracing::info!(automation = %automation_id, bot = %bot_id,
                    "a one-shot automation ran and removed itself");
            }
        });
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
                tracing::error!(%error, "automations weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }

    /// Decide what a restart left open, before anything fires again.
    ///
    /// - A run whose turn **is in its chat's transcript** was handed over: its
    ///   conversation has it, so the run is running (the chat's own turn will
    ///   end it) — never enqueued again.
    /// - A run whose turn is **not** there and whose claim has gone stale was
    ///   begun and lost: it is closed, so the next slot is decided afresh
    ///   (a `catch_up` one carries what this one never covered).
    /// - A run that had not been claimed waits, and is started again by the
    ///   tick, once — the same evidence rule the turn queue uses.
    ///
    /// Returns how many runs it decided. Called once at boot; the tick fires
    /// nothing until it has returned.
    pub async fn settle(&self, doc_host: &DocHost) -> usize {
        let now = Utc::now();
        let grace = self.timing().claim_grace;
        let mut decided = 0;
        for run in self.open_runs() {
            let in_transcript = doc_host
                .open(&run.chat_id)
                .ok()
                .and_then(|handle| handle.doc().read_entries_shared().ok())
                .is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        // The run's own message is the claim: a main-thread run
                        // hands over a turn under `turn_id`; a child run's is
                        // its thread's brief.
                        Some(entry.id.as_str()) == run.turn_id.as_deref()
                            || Some(entry.id.as_str()) == run.thread_id.as_deref()
                    })
                });
            if in_transcript {
                if run.status == AutomationRunStatus::Pending {
                    tracing::info!(run = %run.id, automation = %run.automation_id,
                        "an automation run was already in its chat: it stands as started");
                    self.update_run(&run.id, |row| {
                        row.status = AutomationRunStatus::Running;
                        row.started_at.get_or_insert(now);
                    });
                }
                decided += 1;
                continue;
            }
            let claimed = run.started_at.or(run.due_at);
            let fresh = claimed
                .and_then(|at| now.signed_duration_since(at).to_std().ok())
                .is_some_and(|age| age < grace);
            if fresh {
                // Boot recovery may still be draining it: not a crash's yet.
                continue;
            }
            if run.status == AutomationRunStatus::Running {
                tracing::warn!(run = %run.id, automation = %run.automation_id,
                    "an automation run the engine stopped in was closed; nothing here started it");
                self.settle_run(
                    &run.id,
                    AutomationRunStatus::Closed,
                    Some("the engine stopped before this run finished".into()),
                );
            } else {
                tracing::info!(run = %run.id, automation = %run.automation_id,
                    "an automation run was queued but never started: it waits to be started again");
            }
            decided += 1;
        }
        self.set_ready(true);
        decided
    }

    /// The person's presence marker.
    pub fn away(&self) -> &Away {
        &self.inner.away
    }

    /// What the list and the sidebar say of a row: paused, held by the away
    /// guard, blocked by a settle that has not finished, or active.
    pub fn status_of(&self, row: &Automation, now: DateTime<Utc>) -> AutomationStatus {
        if !self.is_ready() {
            return AutomationStatus::Blocked;
        }
        if row.paused {
            return AutomationStatus::Paused;
        }
        if self.inner.away.is_away(now) && !row.keep_running {
            return AutomationStatus::Held;
        }
        AutomationStatus::Active
    }

    /// Take an event in: fire the event automations it matches, one run each —
    /// and fold it into a run that is still open instead of starting a second
    /// one (issue #31: "events arriving mid-run fold into the pending run's
    /// reason"). The same event never fires twice, however often it is
    /// delivered.
    ///
    /// Runs are only *written* here; the tick hands them over, so an event that
    /// arrives mid-boot behind a settle waits for the settle like everything
    /// else.
    pub fn intake_event(
        &self,
        workspace: &WorkspaceHost,
        doc_host: &DocHost,
        device_id: &str,
        event: events::Event,
    ) -> events::Intake {
        let doc_host_turns = doc_host.bot_turns();
        let turns_ref = doc_host_turns.as_ref();
        let mut intake = events::Intake::default();
        let key = event.key();
        let now = Utc::now();
        let away = self.inner.away.is_away(now);
        let already = self.seen_event(&key);
        let open = self.open_runs();
        let mut acted = false;
        for row in self.all() {
            if row.device_id != device_id || !events::matches(&row, &event) {
                continue;
            }
            if already {
                intake.skipped.push(events::SkippedEvent {
                    automation_id: row.id.clone(),
                    reason: "that event already fired this automation".into(),
                });
                continue;
            }
            if row.paused {
                intake.skipped.push(events::SkippedEvent {
                    automation_id: row.id.clone(),
                    reason: "paused".into(),
                });
                continue;
            }
            if away && !row.keep_running {
                intake.skipped.push(events::SkippedEvent {
                    automation_id: row.id.clone(),
                    reason: "the person is away: automations are held".into(),
                });
                continue;
            }
            if let Some(run) = open
                .iter()
                .filter(|run| run.automation_id == row.id)
                .max_by_key(|run| run.created_at)
            {
                // An execution is already working on this automation: it is
                // told about the new event rather than run twice.
                let reason = run.reason.clone();
                let mut folded = run.clone();
                events::fold_into(&mut folded, &event);
                if folded.reason != reason {
                    self.update_run(&run.id, |row| row.reason = folded.reason.clone());
                    // A turn already queued carries the run's reason as its
                    // body: amending it is what makes the one execution cover
                    // the second event (a thread's brief cannot be amended, and
                    // its run reads the reason it was started with).
                    if let Some(turn_id) = run.turn_id.as_deref()
                        && let Some(turns) = turns_ref
                        && turns.amend(turn_id, &events::folded_line(&event))
                    {
                        tracing::info!(run = %run.id, turn = %turn_id,
                            "an event was folded into a turn that had not been delivered yet");
                    }
                    intake.folded.push(run.id.clone());
                    acted = true;
                }
                continue;
            }
            let chat_id = match answering_chat(workspace, device_id, &row) {
                Ok(Some((_bot, chat_id))) => chat_id,
                Ok(None) => {
                    intake.skipped.push(events::SkippedEvent {
                        automation_id: row.id.clone(),
                        reason: "its bot has no conversation here to answer in".into(),
                    });
                    continue;
                }
                Err(error) => {
                    intake.skipped.push(events::SkippedEvent {
                        automation_id: row.id.clone(),
                        reason: error,
                    });
                    continue;
                }
            };
            let run = AutomationRun {
                id: format!("automation-run-{}", crate::new_id()),
                automation_id: row.id.clone(),
                bot_id: row.bot_id.clone(),
                chat_id,
                status: AutomationRunStatus::Pending,
                reason: events::reason_for(&row, &event),
                due_at: None,
                created_at: now,
                started_at: None,
                finished_at: None,
                thread_id: None,
                thread_chat_id: None,
                turn_id: None,
                delivered: false,
                result: None,
            };
            let run_id = run.id.clone();
            self.update(|state| {
                state.runs.push(run);
                if let Some(stored) = state.automations.iter_mut().find(|stored| stored.id == row.id) {
                    stored.last_fired_at = Some(now);
                    stored.updated_at = now;
                }
            });
            intake.fired.push(run_id);
            acted = true;
        }
        if acted {
            self.record_event(&key, now);
        }
        intake
    }

    /// The next slot after `after` for an automation, or `None` when it has
    /// none left (an event's, or a one-shot that has fired).
    pub fn next_slot(&self, row: &Automation, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match row.trigger.kind() {
            TriggerKind::Event => None,
            TriggerKind::Once => row.next_due_at,
            TriggerKind::Recurring => schedule::next_due(&row.trigger, after).ok().flatten(),
        }
    }
}

/// Keep the file bounded: a settled run older than a month goes, and each
/// automation keeps its most recent ones. Open runs always stay.
fn prune(state: &mut State) {
    let event_cutoff = Utc::now() - KEEP_EVENTS_FOR;
    state.events.retain(|seen| seen.at > event_cutoff);
    let excess = state.events.len().saturating_sub(KEEP_EVENTS);
    if excess > 0 {
        state.events.drain(..excess);
    }
    let cutoff = Utc::now() - KEEP_RUNS_FOR;
    state.runs.retain(|run| {
        run.status.is_open() || run.finished_at.is_none_or(|at| at > cutoff)
    });
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut keep: Vec<bool> = state
        .runs
        .iter()
        .rev()
        .map(|run| {
            if run.status.is_open() {
                return true;
            }
            let n = per.entry(run.automation_id.clone()).or_default();
            *n += 1;
            *n <= KEEP_RUNS_PER_AUTOMATION
        })
        .collect();
    keep.reverse();
    let mut keep = keep.into_iter();
    state.runs.retain(|_| keep.next().unwrap_or(true));
}

/// The away guard: whether the person has written recently enough for their
/// automations to fire.
///
/// The marker is the device's own file (`automation-away.json`), written when
/// the guard flips — that is what an engine reconfigure keeps, and what a
/// restart reads — while the *evidence* is read from the chats themselves (the
/// newest message in any of the person's conversations here), because that is
/// the only thing that cannot lie: a transcript the person writes in is a
/// person who is present.
#[derive(Clone)]
pub struct Away {
    path: PathBuf,
    /// The last moment the guard saw the person, durably: across a restart
    /// whose transcripts it could not read, this is what holds the line.
    seen: Arc<Mutex<Option<DateTime<Utc>>>>,
    notified: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AwayFile {
    last_seen_at: Option<DateTime<Utc>>,
    /// The person was told their automations are held (best-effort, once per
    /// away stretch).
    notified: bool,
}

impl Away {
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("automation-away.json");
        let file: AwayFile = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            seen: Arc::new(Mutex::new(file.last_seen_at)),
            notified: Arc::new(std::sync::atomic::AtomicBool::new(file.notified)),
        }
    }

    /// The last moment the person was seen, if the guard ever saw them.
    pub fn last_seen(&self) -> Option<DateTime<Utc>> {
        *lock(&self.seen)
    }

    /// Whether the person is away at `now`: nothing seen, or nothing for
    /// [`AWAY_AFTER`]. An engine that has never seen the person is *not*
    /// away — a fresh install's first automation should fire.
    pub fn is_away(&self, now: DateTime<Utc>) -> bool {
        match self.last_seen() {
            Some(at) => now.signed_duration_since(at)
                .to_std()
                .map(|silence| silence >= AWAY_AFTER)
                .unwrap_or(false),
            None => false,
        }
    }

    /// Take the newest person-message this pass saw (never moving backwards).
    /// Returns true when a held stretch just ended (the person wrote).
    #[doc(hidden)]
    pub fn observe(&self, at: Option<DateTime<Utc>>) -> bool {
        let Some(at) = at else {
            return false;
        };
        let mut seen = lock(&self.seen);
        if seen.is_some_and(|prev| prev >= at) {
            return false;
        }
        let was_away = seen
            .map(|prev| {
                at.signed_duration_since(prev)
                    .to_std()
                    .map(|silence| silence >= AWAY_AFTER)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        *seen = Some(at);
        let json = serde_json::to_vec(&AwayFile {
            last_seen_at: Some(at),
            notified: false,
        });
        if let Ok(bytes) = json {
            let tmp = self.path.with_extension("json.tmp");
            if let Err(error) = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &self.path)) {
                tracing::error!(%error, "the automation away marker wasn't saved");
            }
        }
        self.notified
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if was_away {
            tracing::info!(at = %at, "the person is back: held automations fire again");
        }
        was_away
    }

    /// Whether the "your automations are held" banner still has to go out.
    fn take_notice(&self) -> bool {
        !self
            .notified
            .swap(true, std::sync::atomic::Ordering::SeqCst)
    }
}

/// Fires what is due, starts what was queued, and ends what finished. One task,
/// for the life of the engine.
#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) automations: AutomationStore,
    pub(crate) doc_host: DocHost,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) sessions: SessionsEngine,
    pub(crate) data_dir: PathBuf,
    pub(crate) viewport_focus: crate::desktop_notify::ViewportFocus,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        // A restart never proceeds in an ambiguous state: the settle decides
        // every open run first, and only then may anything fire.
        let decided = self.automations.settle(&self.doc_host).await;
        if decided > 0 {
            tracing::info!(decided, "automation runs decided at boot");
        }
        let mut changed = self.automations.inner.changed.subscribe();
        let mut backoff: HashMap<String, (u32, tokio::time::Instant)> = HashMap::new();
        loop {
            changed.borrow_and_update();
            let next = self.look(&mut backoff).await;
            let timing = self.automations.timing();
            // Look at the next slot when it is sooner than a check, and check
            // at least every `max_sleep` so a machine that slept through a slot
            // notices it as soon as it wakes.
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

    /// One look: the person's presence, what finished, and what is due.
    /// Returns how long it may sleep, when that is sooner than a tick.
    async fn look(
        &self,
        backoff: &mut HashMap<String, (u32, tokio::time::Instant)>,
    ) -> Option<Duration> {
        let now = Utc::now();
        self.observe_person(now);
        self.end_started_runs(now);
        let Some(next) = self.fire_due(now, backoff).await else {
            return None;
        };
        let wait = next
            .signed_duration_since(now)
            .to_std()
            .unwrap_or_default();
        Some(wait)
    }

    /// Whether the person is away, and the news that they came back. Reads the
    /// chats they own here for their newest message; a transcript is the one
    /// record of them that machinery cannot write.
    fn observe_person(&self, now: DateTime<Utc>) {
        let mut newest: Option<DateTime<Utc>> = None;
        let chats = self.workspace.watch_chats();
        for chat in chats.borrow().iter() {
            // (A bot's own conversation is machinery's, not the person's.)
            if chat.bot_id.is_some() || chat.device_id != self.doc_host.device_id() {
                continue;
            }
            let Some(at) = chat.last_message_at else {
                continue;
            };
            newest = Some(newest.map_or(at, |have| have.max(at)));
        }
        self.automations.away().observe(newest);
        if self.automations.away().is_away(now) && self.automations.away().take_notice() {
            // Best-effort, once: the marker is the authority, the banner is
            // a courtesy.
            let outcome = crate::desktop_notify::post_asked(
                &self.data_dir,
                &self.viewport_focus,
                "Crosspond",
                "Your automations are paused while you are away. They resume when you write.",
                None,
            );
            tracing::info!(outcome, "the away banner was asked for");
        }
    }

    /// Close the runs whose work is over, from the chats' own rows — the same
    /// evidence the thread and delegation supervisors use.
    fn end_started_runs(&self, now: DateTime<Utc>) {
        let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
        for run in self.automations.open_runs() {
            if run.status != AutomationRunStatus::Running {
                continue;
            }
            let Some(chat_id) = run.thread_chat_id.clone().or_else(|| match run.thread_id {
                // (A child run's chat is its thread's; the thread row says so.)
                Some(_) => None,
                None => Some(run.chat_id.clone()),
            }) else {
                continue;
            };
            let row = sessions
                .iter()
                .find(|s| s.chat_id == chat_id);
            let Some(row) = row else {
                continue;
            };
            if zeron_proto::view::session_stale(row, now) {
                continue;
            }
            let status = if row.waiting.is_some() {
                // A question of its own: not done while that waits.
                None
            } else {
                match row.status {
                    zeron_proto::SessionStatus::Working
                    | zeron_proto::SessionStatus::AwaitingInput => None,
                    zeron_proto::SessionStatus::Errored => Some(AutomationRunStatus::Failed),
                    zeron_proto::SessionStatus::Idle => Some(AutomationRunStatus::Completed),
                }
            };
            let Some(status) = status else {
                continue;
            };
            self.automations.update_run(&run.id, |run| {
                run.status = status;
                run.finished_at = Some(now);
                run.result = Some(match status {
                    AutomationRunStatus::Completed => "ran".into(),
                    _ => "failed".into(),
                });
            });
            if status == AutomationRunStatus::Completed {
                self.automations.update_automation(&run.automation_id, |row| {
                    row.last_success_at = Some(now);
                });
                self.one_shot_finished(&run);
            }
        }
    }

    /// A one-shot's run came back: the row said it ran, and now it goes.
    fn one_shot_finished(&self, run: &AutomationRun) {
        let Some(row) = self.automations.get(&run.automation_id) else {
            return;
        };
        if row.trigger.kind() != TriggerKind::Once || row.next_due_at.is_some() {
            return;
        }
        // The card the ADR promises: a one-shot ends as "ran" in the
        // conversation, posted before the row goes (the card carries the row's
        // id and its last state).
        post_card_changed(&self.doc_host, &self.workspace, &row, "ran");
        self.automations.remove(&row.id);
        tracing::info!(automation = %row.id, bot = %row.bot_id,
            "a one-shot automation ran and removed itself");
    }

    /// Fire every armed automation whose slot has come. Returns the earliest
    /// slot still ahead.
    async fn fire_due(
        &self,
        now: DateTime<Utc>,
        backoff: &mut HashMap<String, (u32, tokio::time::Instant)>,
    ) -> Option<DateTime<Utc>> {
        let away = self.automations.away().is_away(now);
        let mut soonest: Option<DateTime<Utc>> = None;
        for row in self.automations.all() {
            if row.device_id != self.doc_host.device_id() {
                continue;
            }
            let Some(due) = row.next_due_at else {
                continue;
            };
            let firing = row.status().is_firing() && (!away || row.keep_running);
            if !firing {
                // Held or paused: the slot stays where it is, so letting it go
                // resumes from the same place (the list says why it is held).
                continue;
            }
            if due > now {
                soonest = Some(soonest.map_or(due, |have| have.min(due)));
                continue;
            }
            // A busy chat's run keeps its place: nothing fires into a chat
            // that is mid-turn, and the retry is bounded.
            let at = tokio::time::Instant::now();
            if let Some((_, next)) = backoff.get(&row.id)
                && *next > at
            {
                soonest = Some(soonest.map_or(now, |have| have.min(now)));
                continue;
            }
            match self.fire(&row, due, now) {
                Fired::Fired => {
                    if let Some(next) = self.automations.get(&row.id).and_then(|row| row.next_due_at) {
                        soonest = Some(soonest.map_or(next, |have| have.min(next)));
                    }
                }
                Fired::Busy => {
                    let tries = backoff.get(&row.id).map_or(0, |(t, _)| *t + 1);
                    let wait = (self.automations.timing().retry
                        * 2u32.saturating_pow(tries.min(6)))
                    .min(MAX_RETRY);
                    backoff.insert(row.id.clone(), (tries, at + wait));
                    soonest = Some(soonest.map_or(now, |have| have.min(now)));
                }
                Fired::Gone => {
                    backoff.remove(&row.id);
                }
            }
        }
        if let Some(run) = self
            .automations
            .pending_runs()
            .into_iter()
            .find(|run| !backoff.contains_key(&run_automation_key(run)))
        {
            match self.start_run(&run).await {
                Fired::Fired => {}
                Fired::Busy => {
                    let key = run_automation_key(&run);
                    let tries = backoff.get(&key).map_or(0, |(t, _)| *t + 1);
                    let wait = (self.automations.timing().retry
                        * 2u32.saturating_pow(tries.min(6)))
                    .min(MAX_RETRY);
                    backoff.insert(key, (tries, tokio::time::Instant::now() + wait));
                    soonest = Some(soonest.map_or(now, |have| have.min(now)));
                }
                Fired::Gone => {}
            }
        }
        soonest
    }



    /// Fire one row: decide the reason and **write the run down** (with the
    /// slot it moves). The hand-over is [`Self::start_run`]'s, in the same pass
    /// — a crash between the two leaves a pending run, which the next boot
    /// starts once rather than a slot that looks unfired.
    fn fire(&self, row: &Automation, due: DateTime<Utc>, now: DateTime<Utc>) -> Fired {
        let chat_id = match answering_chat(&self.workspace, self.doc_host.device_id(), row) {
            Ok(Some((_bot, chat_id))) => chat_id,
            Ok(None) => return Fired::Gone,
            Err(_) => return Fired::Busy,
        };
        let late = schedule::is_late(due, now);
        let fire_slot = row.trigger.kind() != TriggerKind::Once;
        // A missed slot: the declared policy decides whether it fires at all.
        if late && row.when_missed == WhenMissed::Skip {
            let mut next = None;
            if fire_slot {
                next = self.automations.next_slot(row, now);
            }
            self.automations.create_run(
                &row.id,
                self.skipped_run(row, &chat_id, due, now),
                next,
            );
            tracing::info!(automation = %row.id, due = %due,
                "an automation's slot was missed and its policy is to let it go");
            return Fired::Fired;
        }
        let next_due = if fire_slot {
            // (Computed from *now*, not from the missed slot: a machine that
            // was off for a week fires once, not seven times.)
            self.automations.next_slot(row, now)
        } else {
            None
        };
        let run = self.new_run(row, &chat_id, due, now, late);
        self.automations.create_run(&row.id, run, next_due);
        Fired::Fired
    }

    fn skipped_run(
        &self,
        row: &Automation,
        chat_id: &str,
        due: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> AutomationRun {
        AutomationRun {
            id: format!("automation-run-{}", crate::new_id()),
            automation_id: row.id.clone(),
            bot_id: row.bot_id.clone(),
            chat_id: chat_id.to_string(),
            status: AutomationRunStatus::Skipped,
            reason: format!(
                "the slot at {} was missed by more than {} minutes, and this automation lets a \
                 missed slot go",
                due.to_rfc3339(),
                zeron_proto::MISSED_GRACE_MINUTES
            ),
            due_at: Some(due),
            created_at: now,
            started_at: None,
            finished_at: Some(now),
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: Some("missed; the policy is to skip".into()),
        }
    }

    /// The run's row: *why* it fired, as facts, decided here rather than left
    /// for the bot to infer.
    fn new_run(
        &self,
        row: &Automation,
        chat_id: &str,
        due: DateTime<Utc>,
        now: DateTime<Utc>,
        late: bool,
    ) -> AutomationRun {
        let reason = reason_text(row, due, now, late);
        AutomationRun {
            id: format!("automation-run-{}", crate::new_id()),
            automation_id: row.id.clone(),
            bot_id: row.bot_id.clone(),
            chat_id: chat_id.to_string(),
            status: AutomationRunStatus::Pending,
            reason,
            due_at: Some(due),
            created_at: now,
            started_at: None,
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        }
    }

    /// Hand one written run over: a child thread (the default) or the bot's own
    /// conversation. Marked started *before* the hand-over, so a crash in the
    /// window is decided at the next boot from the transcript.
    async fn start_run(&self, run: &AutomationRun) -> Fired {
        let Some(row) = self.automations.get(&run.automation_id) else {
            // Its automation went: nothing to wake, and nobody to report to.
            self.automations.settle_run(
                &run.id,
                AutomationRunStatus::Closed,
                Some("its automation was deleted".into()),
            );
            return Fired::Gone;
        };
        match row.thread {
            ExecutionThread::Child => self.start_child(&row, run).await,
            ExecutionThread::Main => self.start_turn(&row, run).await,
        }
    }

    /// A child thread of the bot's conversation: its own work, and its result
    /// comes back as a `[result for …]` turn (ADR 0006).
    async fn start_child(&self, row: &Automation, run: &AutomationRun) -> Fired {
        if self.doc_host.bot_threads().is_none() {
            tracing::warn!(automation = %row.id, "the bot thread store is not wired here");
            return Fired::Busy;
        }
        let body = run.reason.clone();
        let title = format!("{} — {}", row.name, run.due_at.map_or_else(
            || "now".to_string(),
            |at| at.format("%Y-%m-%d %H:%M").to_string(),
        ));
        let spawned = match crate::bot_thread_spawn::spawn_thread(
            &self.workspace,
            &self.doc_host,
            &self.sessions,
            &row.bot_id,
            &run.chat_id,
            &body,
            Some(&title),
            // An automation's thread runs what its bot runs: the standing
            // wiring names a prompt, not a model of its own.
            None,
        ) {
            Ok(thread) => thread,
            Err(error) => {
                tracing::warn!(automation = %row.id, bot = %row.bot_id, %error,
                    "an automation's thread could not be started; it will be tried again");
                return Fired::Busy;
            }
        };
        self.automations.update_run(&run.id, |run| {
            run.status = AutomationRunStatus::Running;
            run.started_at = Some(Utc::now());
            run.thread_id = Some(spawned.thread_id.clone());
            run.thread_chat_id = Some(spawned.child_chat_id.clone());
        });
        Fired::Fired
    }

    /// The bot's own conversation: a turn on the durable queue, labelled with
    /// the automation's name.
    async fn start_turn(&self, row: &Automation, run: &AutomationRun) -> Fired {
        let Some(turns) = self.doc_host.bot_turns() else {
            tracing::warn!(automation = %row.id, "the bot turn queue is not wired here");
            return Fired::Busy;
        };
        let turn = turns.enqueue(NewTurn {
            bot_id: row.bot_id.clone(),
            chat_id: run.chat_id.clone(),
            label: TurnLabel::Automation {
                name: row.name.clone(),
            },
            body: run.reason.clone(),
            reply_to: None,
            expectation_id: None,
        });
        self.automations.update_run(&run.id, |run| {
            run.status = AutomationRunStatus::Running;
            run.started_at = Some(Utc::now());
            run.turn_id = Some(turn.id.clone());
        });
        Fired::Fired
    }


}


enum Fired {
    /// It fired (or the slot was deliberately skipped): the slot moved.
    Fired,
    /// Not now: try again shortly.
    Busy,
    /// It can never fire as it stands (its bot or conversation is gone).
    Gone,
}

/// Post the card that says an automation was made, in the conversation it was
/// made from (the person's, or the bot's own): a `system` row carrying one
/// [`zeron_doc::MessagePart::Automation`] seam, so the card's pause and delete
/// act on the row itself. The row's id is derived from the automation's, so a
/// retried post writes one card.
pub fn post_card(
    doc_host: &DocHost,
    workspace: &WorkspaceHost,
    chat_id: &str,
    row: &Automation,
    card: &str,
) {
    let _ = workspace;
    post_card_in(doc_host, chat_id, row, card);
}

/// Repost an automation's card with a new state (`automation`, `paused`,
/// `ran`), in the conversation it was made in — what a pause from the card or
/// the sidebar says. The conversation keeps a truthful record of a row the
/// person changed, and it is that conversation's row that changes (issue #268).
///
/// A row with no anchor, or whose chat is gone, posts nowhere: falling back to
/// another chat would put a card in a conversation the row has nothing to do
/// with. The row's own state on the Dashboard and the ledger's runs are the
/// record there.
pub fn post_card_changed(
    doc_host: &DocHost,
    workspace: &WorkspaceHost,
    row: &Automation,
    card: &str,
) {
    let Some(chat_id) = row
        .chat_id
        .clone()
        .filter(|chat_id| matches!(workspace.chat(chat_id), Ok(Some(_))))
    else {
        return;
    };
    post_card_in(doc_host, &chat_id, row, card);
}

/// The card itself, in one chat. One automation keeps one row there: a card
/// already posted says its new state in place (issue #268: "one automation,
/// one row, everywhere it is listed"), and only the first post appends.
fn post_card_in(doc_host: &DocHost, chat_id: &str, row: &Automation, card: &str) {
    let handle = match doc_host.open(chat_id) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(automation = %row.id, chat = %chat_id, %error,
                "an automation's card has no chat to go in");
            return;
        }
    };
    let id = entry_id(row, card);
    match handle.doc().set_automation_card(&id, card) {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(automation = %row.id, chat = %chat_id, %error,
                "an automation's card couldn't be updated: posting it anew");
        }
    }
    let entry = card_entry(row, card, Utc::now().timestamp_millis(), &doc_host.device_id());
    if let Err(error) = handle.doc().push_message(&entry) {
        tracing::warn!(automation = %row.id, chat = %chat_id, %error,
            "an automation's card couldn't be posted");
    }
}

/// The card's entry id: the automation, so its card is one row however many
/// times its state moves (each change rewrites that row), and two automations
/// of one conversation each keep theirs.
pub fn entry_id(row: &Automation, card: &str) -> String {
    let _ = card;
    format!("automation-card-{}", row.id)
}

/// The card row: a `system` entry whose only part is the seam (the same shape
/// a bot's mention answer takes — nothing in the transcript claims the person
/// said it).
pub fn card_entry(
    row: &Automation,
    card: &str,
    created_at: i64,
    device_id: &str,
) -> zeron_doc::SessionMessageEntry {
    zeron_doc::SessionMessageEntry {
        answers: None,
        speaker_bot_id: Some(row.bot_id.clone()),
        reply_to: None,
        id: entry_id(row, card),
        role: zeron_doc::MessageRole::System,
        parts: vec![zeron_doc::MessagePart::Automation {
            id: entry_id(row, card),
            automation_id: row.id.clone(),
            bot_id: row.bot_id.clone(),
            name: row.name.clone(),
            trigger: row.trigger.summary(),
            card: card.to_string(),
        }],
        created_at,
        device_id: device_id.to_owned(),
        status: Some(zeron_doc::MessageStatus::Complete),
        continuation_of: None,
        duration_ms: None,
    }
}

/// The bot a row's runs wake, and the chat they report into: a run handed to a
/// bot that is gone, archived, or hosted elsewhere would wait for nothing.
///
/// The chat is the one the automation was made in when that is still one of the
/// bot's user-facing chats on this device (issue #268); otherwise an existing
/// user-facing chat of the bot (legacy conversation when live, else newest).
/// No chat means nothing to fire into (issue #699 retired the hidden inbox).
///
/// `Ok(None)` is "it can no longer fire" (the drop rules the turn queue
/// applies to a chat the person closed); `Err` is a read that failed, which is
/// retried rather than dropped.
fn answering_chat(
    workspace: &WorkspaceHost,
    device_id: &str,
    row: &Automation,
) -> Result<Option<(zeron_proto::Bot, String)>, String> {
    let bot = match workspace.bot(&row.bot_id) {
        Ok(Some(bot)) => bot,
        Ok(None) => {
            tracing::warn!(automation = %row.id, bot = %row.bot_id,
                "an automation's bot is gone: it fires nothing until the bot is back");
            return Ok(None);
        }
        Err(error) => {
            tracing::warn!(automation = %row.id, %error, "an automation's bot couldn't be read");
            return Err(error.to_string());
        }
    };
    if bot.is_archived() {
        tracing::info!(automation = %row.id, bot = %bot.id,
            "an automation's bot is archived: it fires nothing");
        return Ok(None);
    }
    // The conversation it was made in is where it works (issue #268): its runs
    // report there, and a child thread is that chat's. A chat that is gone,
    // archived, on another device, or no longer a chat of this bot falls through
    // to an existing user-facing chat of the bot below.
    if let Some(anchor) = row.chat_id.clone()
        && let Ok(Some(chat)) = workspace.chat(&anchor)
        && chat.is_bot_user_chat_of(&bot)
        && chat.device_id == device_id
        && !chat.archived
    {
        return Ok(Some((bot, anchor)));
    }
    // Nothing more specific to report to: an existing user-facing chat of the
    // bot (its legacy conversation when live, else the newest); a bot with no
    // chat fires nothing rather than opening one (issue #699).
    let chat_id = match crate::bots::addressed_chat(workspace, &bot) {
        Ok(Some(chat_id)) => chat_id,
        Ok(None) => {
            tracing::info!(automation = %row.id, bot = %bot.id,
                "an automation's bot has no chat to run in: it fires nothing");
            return Ok(None);
        }
        Err(error) => {
            tracing::warn!(automation = %row.id, bot = %bot.id, %error,
                "an automation's chat could not be found");
            return Err(error.to_string());
        }
    };
    let chat = match workspace.chat(&chat_id) {
        Ok(Some(chat)) => chat,
        Ok(None) => {
            tracing::info!(automation = %row.id, chat = %chat_id,
                "an automation's conversation is gone");
            return Ok(None);
        }
        Err(error) => {
            tracing::warn!(automation = %row.id, %error,
                "an automation's conversation couldn't be read");
            return Err(error.to_string());
        }
    };
    if chat.device_id != device_id {
        tracing::info!(automation = %row.id, chat = %chat_id, device = %chat.device_id,
            "an automation's conversation moved to another device");
        return Ok(None);
    }
    if chat.archived {
        // The person put the conversation away: waking it would answer a
        // conversation they closed (the turn queue's rule too).
        tracing::info!(automation = %row.id, chat = %chat_id,
            "an automation's conversation is archived: it fires nothing");
        return Ok(None);
    }
    Ok(Some((bot, chat_id)))
}

/// A pending run's slot in the tick's backoff map.
fn run_automation_key(run: &AutomationRun) -> String {
    run.automation_id.clone()
}

/// What a run is told, as facts: the slot it covers, whether it is late, and —
/// for a catch-up — what the last successful run left uncovered.
///
/// This is the whole of the recovery context. The engine does not guess what
/// happened while it was off; it says when it last knew things were covered and
/// how long ago that was, and the prompt asks the run to cover everything since.
pub fn reason_text(row: &Automation, due: DateTime<Utc>, now: DateTime<Utc>, late: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("Automation: {}", row.name));
    lines.push(format!("Due: {}", due.to_rfc3339()));
    lines.push(format!("Now: {}", now.to_rfc3339()));
    match row.trigger.kind() {
        TriggerKind::Recurring => {
            lines.push(format!("Schedule: {}", row.trigger.summary()));
        }
        TriggerKind::Once => {
            lines.push("Schedule: once".to_string());
        }
        TriggerKind::Event => {
            lines.push(format!("Trigger: {}", row.trigger.summary()));
        }
    }
    if late {
        let minutes = now.signed_duration_since(due).num_minutes();
        if row.when_missed == WhenMissed::CatchUp {
            match row.last_success_at {
                Some(last) => {
                    lines.push(format!(
                        "This slot is {minutes} minutes late, past the {} minute on-time window. \
                         The last run that finished successfully did so at {}. Cover everything \
                         that happened between then and now — not just what this slot would have \
                         covered.",
                        zeron_proto::MISSED_GRACE_MINUTES,
                        last.to_rfc3339()
                    ));
                }
                None => {
                    lines.push(format!(
                        "This slot is {minutes} minutes late, past the {} minute on-time window, \
                         and no run of this automation has succeeded yet. Cover everything that \
                         happened since the automation was created ({}).",
                        zeron_proto::MISSED_GRACE_MINUTES,
                        row.created_at.to_rfc3339()
                    ));
                }
            }
        } else {
            lines.push(format!(
                "This slot is {minutes} minutes late, past the {} minute on-time window.",
                zeron_proto::MISSED_GRACE_MINUTES
            ));
        }
    }
    lines.push(String::new());
    lines.push(row.prompt.clone());
    lines.join("\n")
}

/// The bot-facing prompt that says what an automation is, for the identity
/// prompt of a bot that holds any (appended by `BotStore::prompt`).
pub fn automation_discipline() -> &'static str {
    "## Automations\n\n\
     An `[automation: …]` turn is one of your own automations firing: a standing\n\
     thing you and the person set up to wake you at a time or on an event. Its\n\
     body says when it was due, whether it ran late, what it covers, and the\n\
     goal you wrote for yourself. Do that work and answer your person in your\n\
     own voice — the label is machinery, not something anyone said.\n\n\
     To set one up, use the `automation` tool: one-shot reminders, recurring\n\
     reports and event triggers are the same row with a different trigger.\n\
     Write the prompt as a goal for your future self (what to do and how you\n\
     will know it is done), not as a recipe of tool calls.\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::Trigger;

    fn row(when_missed: WhenMissed) -> Automation {
        let now = Utc::now();
        Automation {
            id: "a1".into(),
            bot_id: "ada".into(),
            name: "morning report".into(),
            prompt: "Report yesterday's commits.".into(),
            chat_id: None,
            trigger: Trigger::Recurring {
                cron: "0 7 * * *".into(),
                timezone: "Asia/Tokyo".into(),
            },
            when_missed,
            thread: ExecutionThread::Child,
            keep_running: false,
            model: None,
            reasoning: None,
            device_id: "d1".into(),
            paused: false,
            next_due_at: Some(now),
            last_fired_at: None,
            last_success_at: Some(now - chrono::Duration::hours(30)),
            created_at: now - chrono::Duration::days(5),
            updated_at: now,
        }
    }

    #[test]
    fn a_catch_up_reason_says_when_the_last_run_covered_through() {
        let now = Utc::now();
        let row = row(WhenMissed::CatchUp);
        let due = now - chrono::Duration::hours(3);
        let reason = reason_text(&row, due, now, true);
        assert!(reason.contains("Automation: morning report"));
        assert!(reason.contains("minutes late"), "{reason}");
        assert!(
            reason.contains("last run that finished successfully did so at"),
            "{reason}"
        );
        assert!(reason.contains("Cover everything that happened between then and now"));
        assert!(reason.contains(&row.last_success_at.unwrap().to_rfc3339()));
        // The goal is at the end, after the facts.
        assert!(reason.trim_end().ends_with("Report yesterday's commits."));
    }

    #[test]
    fn a_skip_reason_says_it_is_late_and_nothing_more() {
        let now = Utc::now();
        let row = row(WhenMissed::Skip);
        let reason = reason_text(&row, now - chrono::Duration::hours(3), now, true);
        assert!(reason.contains("minutes late"));
        assert!(!reason.contains("Cover everything"));
        assert!(reason.contains("Report yesterday's commits."));
    }

    #[test]
    fn an_on_time_run_says_nothing_about_missing() {
        let now = Utc::now();
        let row = row(WhenMissed::CatchUp);
        let reason = reason_text(&row, now, now, false);
        assert!(!reason.contains("late"), "{reason}");
        assert!(!reason.contains("Cover everything"));
        assert!(reason.contains("every day at 07:00 (Asia/Tokyo)"));
    }

    #[test]
    fn the_card_row_is_a_system_entry_carrying_the_row_it_acts_on() {
        let row = row(WhenMissed::Skip);
        let entry = card_entry(&row, "automation", 1_700_000_000_000, "here");
        // The id is the automation's alone: one automation keeps one card, and
        // each change rewrites that card (`post_card_in`).
        assert_eq!(entry.id, "automation-card-a1");
        assert_eq!(entry.role, zeron_doc::MessageRole::System);
        match &entry.parts[0] {
            zeron_doc::MessagePart::Automation {
                automation_id,
                name,
                trigger,
                card,
                ..
            } => {
                assert_eq!(automation_id, "a1");
                assert_eq!(name, "morning report");
                assert_eq!(trigger, "every day at 07:00 (Asia/Tokyo)");
                assert_eq!(card, "automation");
            }
            other => panic!("not a card: {other:?}"),
        }
    }

    #[test]
    fn the_away_guard_holds_after_three_days_and_an_unseen_person_is_not_away() {
        let dir = tempfile::tempdir().unwrap();
        let away = Away::open(dir.path());
        let now = Utc::now();
        // Never seen: a fresh install's automation should fire.
        assert!(!away.is_away(now));
        away.observe(Some(now - chrono::Duration::hours(80)));
        assert!(away.is_away(now));
        // The person wrote: it lets go again, and the marker kept it.
        assert!(away.observe(Some(now - chrono::Duration::minutes(1))));
        assert!(!away.is_away(now));
        let reopened = Away::open(dir.path());
        assert!(!reopened.is_away(now));
        assert!(reopened.last_seen().is_some());
        // An older message never moves the marker backwards.
        assert!(!away.observe(Some(now - chrono::Duration::hours(90))));
        assert!(!away.is_away(now));
    }

    #[test]
    fn a_one_shot_removes_itself_once_its_run_finished() {
        let dir = tempfile::tempdir().unwrap();
        let store = AutomationStore::open(dir.path());
        let now = Utc::now();
        let mut one = row(WhenMissed::Skip);
        one.trigger = Trigger::Once {
            at: now + chrono::Duration::hours(1),
            timezone: None,
        };
        let stored = store.insert(one, now).unwrap();
        assert_eq!(store.of_bot("ada").len(), 1);
        // Its slot fired: the row has nothing left, and its run came back.
        let run = |id: &str, automation_id: &str| AutomationRun {
            id: id.into(),
            automation_id: automation_id.into(),
            bot_id: "ada".into(),
            chat_id: "ada-chat".into(),
            status: AutomationRunStatus::Running,
            reason: "due".into(),
            due_at: Some(now),
            created_at: now,
            started_at: Some(now),
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        };
        store.create_run(&stored.id, run("run-1", &stored.id), None);
        assert!(store.get(&stored.id).unwrap().is_finished());
        store.settle_run("run-1", AutomationRunStatus::Completed, Some("ran".into()));
        assert!(store.get(&stored.id).is_none(), "a finished one-shot goes");
        // A recurring one stays.
        let recurring = store.insert(row(WhenMissed::Skip), now).unwrap();
        store.create_run(&recurring.id, run("run-2", &recurring.id), None);
        store.settle_run("run-2", AutomationRunStatus::Completed, None);
        assert!(store.get(&recurring.id).is_some());
    }

    #[test]
    fn a_run_is_written_with_the_slot_it_moves() {
        let dir = tempfile::tempdir().unwrap();
        let store = AutomationStore::open(dir.path());
        let now = Utc::now();
        let stored = store.insert(row(WhenMissed::Skip), now).unwrap();
        let run = AutomationRun {
            id: "run-1".into(),
            automation_id: stored.id.clone(),
            bot_id: stored.bot_id.clone(),
            chat_id: "ada-chat".into(),
            status: AutomationRunStatus::Pending,
            reason: "due".into(),
            due_at: stored.next_due_at,
            created_at: now,
            started_at: None,
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        };
        let next = store.next_slot(&stored, now);
        store.create_run(&stored.id, run, next);
        let row = store.get(&stored.id).unwrap();
        assert_eq!(row.next_due_at, next);
        assert!(row.last_fired_at.is_some());
        assert_eq!(store.runs_of(&stored.id).len(), 1);
        assert_eq!(store.open_runs().len(), 1);
        // Reopening the file finds both: the run and the moved slot.
        let reopened = AutomationStore::open(dir.path());
        assert_eq!(reopened.runs_of(&stored.id).len(), 1);
        assert_eq!(reopened.get(&stored.id).unwrap().next_due_at, next);
    }

    #[test]
    fn deleting_an_automation_closes_its_open_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = AutomationStore::open(dir.path());
        let now = Utc::now();
        let stored = store.insert(row(WhenMissed::Skip), now).unwrap();
        let run = AutomationRun {
            id: "run-1".into(),
            automation_id: stored.id.clone(),
            bot_id: stored.bot_id.clone(),
            chat_id: "ada-chat".into(),
            status: AutomationRunStatus::Running,
            reason: "due".into(),
            due_at: stored.next_due_at,
            created_at: now,
            started_at: Some(now),
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        };
        store.create_run(&stored.id, run, None);
        assert!(store.remove(&stored.id).is_some());
        assert!(store.get(&stored.id).is_none());
        assert!(store.open_runs().is_empty());
    }
}
