//! Tasks: the durable container a bot groups its threads into (issue #47,
//! ADR 0022).
//!
//! A task is **pure data**. The engine's execution entities stay exactly two —
//! a bot and a chat — and this ledger runs nothing: no supervisor, no tick, no
//! state machine beyond the writes it refuses. What it keeps is the sentence a
//! bot's prose could not: *these threads are one piece of work, called this,
//! and it stands there*.
//!
//! One file, one lock, one atomic write (`tasks.json` under the profile's store
//! root, beside `bot-threads.json` and `workflows.json`): a write is a rename of
//! a complete file, so a reader finds either the old rows or the new ones and
//! never half of each (durability across a power cut is the same best effort the
//! neighbouring ledgers make — no `fsync`), and a refused write leaves both the file
//! and the in-memory rows as they were, so nobody is told a task moved that a
//! restart would not find.
//!
//! Two invariants are enforced here rather than by a caller:
//!
//! - **A task with a workflow freezes its criteria at creation.** The templates
//!   it may name are the bot's own (`<home>/workflows/*.yaml`) plus the seeded
//!   `development` (or the engine's own copy of it, issue #420)
//!   `development` ([`WorkflowTemplate`], ADR 0030); when one is named the
//!   criteria must be stated, and from then on no write may rewrite them: the
//!   goal agreed before the work started cannot quietly get easier. A
//!   workflowless task (simple research,
//!   a one-off investigation) needs none — there are no stages to judge it
//!   against.
//! - **Closing keeps the work.** `done` and `cancelled` end a task: its status
//!   does not move again, and its threads stay in the row (and in the thread
//!   ledger, and as chats) exactly as they were.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::task::{Task, TaskIssue, TaskStatus, TaskThread};

use crate::workflows::{TemplateLibrary, WorkflowRun, WorkflowStore, WorkflowTemplate};

/// Where a run stands, as the task that walks it cares (issue #339).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStanding {
    /// The run reached its workflow's terminal stage.
    Finished,
    /// The run cannot move until the person decides (`WorkflowAttention` with
    /// `for_person`).
    WaitingOnPerson,
    /// The run parked on an external fact the engine watches (`WorkflowWait`,
    /// issue #845): nobody human is being asked, and the engine will wake it.
    WaitingOnWait,
    /// Everything else: stages still to walk, and the exceptions the run's own
    /// thread answers.
    Working,
}

/// Read a run's standing off the ledger itself — the stage, and the exception
/// row the engine left when a step it could not take was the person's.
///
/// The answer is derived rather than stored, so a reboot that reads the run back
/// reaches the same conclusion the engine's last move did.
pub fn standing_of(run: &WorkflowRun) -> RunStanding {
    let template = crate::workflows::template_of(run);
    if template.is_finished(&run.stage) {
        return RunStanding::Finished;
    }
    if run.attention.as_ref().is_some_and(|row| row.for_person) {
        return RunStanding::WaitingOnPerson;
    }
    if run.open_wait().is_some() {
        return RunStanding::WaitingOnWait;
    }
    RunStanding::Working
}

/// Closed tasks kept in the ledger, per bot. A closed task's threads are the
/// real record; this only keeps the row long enough to answer "what did that
/// come to".
const KEEP_PER_BOT: usize = 50;
/// How long a closed task's row is kept at all.
const KEEP_CLOSED: chrono::Duration = chrono::Duration::days(90);

/// The longest title a task may carry (one line, a sidepane's header).
const MAX_TITLE: usize = 200;
/// What a caller giving the ledger a new task states.
#[derive(Debug, Clone, Default)]
pub struct NewTask {
    /// The id the caller minted (`task-…`): a task and its workflow run are
    /// named before either row exists.
    pub task_id: String,
    pub bot_id: String,
    pub parent_chat_id: String,
    pub parent_turn_id: Option<String>,
    pub title: String,
    /// The bundled workflow attached (`development`), or none: a plain task.
    pub workflow: Option<String>,
    /// The named route the run walks (issue #419), when the task named one:
    /// refused by name at `prepare` when the template does not declare it.
    pub path: Option<String>,
    /// The start node the starter names (issue #1206), when it names one:
    /// refused by name at `prepare` when the template does not declare it.
    pub start: Option<String>,
    /// The acceptance criteria, required with a workflow and frozen with it.
    pub criteria: Vec<String>,
    /// The GitHub issue the task is linked to at birth (issue #861), when one
    /// was named or the workflow just filed one.
    pub issue: Option<TaskIssue>,
    /// The threads it starts with (usually one, already written down by the
    /// caller, so a task never names a thread that does not exist).
    pub threads: Vec<TaskThread>,
    /// The workflow run walking it, when the caller has already opened it.
    pub workflow_run_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    tasks: Vec<Task>,
}

/// The durable task ledger.
#[derive(Clone)]
pub struct TaskStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TaskStore {
    /// Open the ledger under a profile's store root. A file that cannot be read
    /// costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("tasks.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "tasks couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
            }),
        }
    }

    /// The file the ledger is written to: the same truth the tools read, and
    /// what a person (or a later sidepane) can open.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Every task, oldest first.
    pub fn all(&self) -> Vec<Task> {
        lock(&self.inner.state).tasks.clone()
    }

    pub fn get(&self, task_id: &str) -> Option<Task> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .find(|task| task.task_id == task_id)
            .cloned()
    }

    /// One bot's tasks, newest first — the list a sidepane draws under a bot.
    pub fn of_bot(&self, bot_id: &str, open_only: bool) -> Vec<Task> {
        let tasks = lock(&self.inner.state);
        let mut rows: Vec<Task> = tasks
            .tasks
            .iter()
            .filter(|task| task.bot_id == bot_id)
            .filter(|task| !open_only || task.is_open())
            .cloned()
            .collect();
        rows.sort_by_key(|task| std::cmp::Reverse(task.created_at));
        rows
    }

    /// The tasks one conversation holds (what a bot's own conversation reads).
    pub fn of_parent(&self, parent_chat_id: &str, open_only: bool) -> Vec<Task> {
        let tasks = lock(&self.inner.state);
        let mut rows: Vec<Task> = tasks
            .tasks
            .iter()
            .filter(|task| task.parent_chat_id == parent_chat_id)
            .filter(|task| !open_only || task.is_open())
            .cloned()
            .collect();
        rows.sort_by_key(|task| std::cmp::Reverse(task.created_at));
        rows
    }

    /// The task whose work is in `chat_id` — its newest one, when a chat was
    /// ever moved between tasks.
    pub fn of_chat(&self, chat_id: &str) -> Option<Task> {
        let tasks = lock(&self.inner.state);
        let mut rows: Vec<&Task> = tasks
            .tasks
            .iter()
            .filter(|task| task.holds_chat(chat_id))
            .collect();
        rows.sort_by_key(|task| std::cmp::Reverse(task.created_at));
        rows.first().map(|task| (*task).clone())
    }

    /// Close every open task tied to a chat that was archived.
    ///
    /// A task belongs to its parent conversation (`parent_chat_id`), holds the
    /// chat of each of its threads, and may walk a workflow run whose own chat,
    /// recorded role threads, or fan-out children are other chats of the same
    /// work. Archiving any of them closes the open task as `cancelled`; a task
    /// already `done` or `cancelled` is left exactly as it was. Only the chat /
    /// task / thread linkage decides this — the linked GitHub issue is not
    /// consulted.
    pub fn cancel_for_archived_chat(
        &self,
        chat_id: &str,
        workflows: Option<&WorkflowStore>,
        now: DateTime<Utc>,
    ) -> Result<Vec<Task>, String> {
        let chat_id = chat_id.to_string();
        self.update(move |state| {
            let mut moved = Vec::new();
            for task in &mut state.tasks {
                if task.status.is_closed() {
                    continue;
                }
                let run = workflows.and_then(|store| {
                    task.workflow_run_id
                        .as_deref()
                        .and_then(|id| store.get(id))
                        .or_else(|| store.of_task(&task.task_id))
                });
                if !task_tied_to_chat(task, &chat_id, run.as_ref()) {
                    continue;
                }
                task.status = TaskStatus::Cancelled;
                task.run_waiting = false;
                task.closed_at = Some(now);
                task.updated_at = now;
                moved.push(task.clone());
            }
            Ok(moved)
        })
    }

    /// One task by id, a unique id prefix, or its exact title (a bot that knows
    /// what it called the work should not have to have kept the id).
    ///
    /// `bot` narrows the search to one bot's tasks: the ledger holds every bot's
    /// containers, and a bot naming its own work must not resolve to — or be
    /// told about the ambiguity of — a row it cannot touch. Titles are the reason
    /// it matters: two bots may each have a task called "fix the importer", and
    /// each reads only its own.
    pub fn resolve(&self, named: &str, bot: Option<&str>) -> Result<Task, String> {
        let named = named.trim();
        if named.is_empty() {
            return Err("name the task: its id, a unique id prefix, or its title".into());
        }
        let tasks = lock(&self.inner.state);
        let mine = |task: &&Task| bot.map_or(true, |bot| task.bot_id == bot);
        if let Some(task) = tasks
            .tasks
            .iter()
            .filter(mine)
            .find(|task| task.task_id == named)
        {
            return Ok(task.clone());
        }
        let by_prefix: Vec<&Task> = tasks
            .tasks
            .iter()
            .filter(mine)
            .filter(|task| task.task_id.starts_with(named))
            .collect();
        match by_prefix.as_slice() {
            [only] => return Ok((*only).clone()),
            [] => {}
            many => {
                return Err(format!(
                    "`{named}` fits {} tasks: name one by its whole id",
                    many.len()
                ));
            }
        }
        let by_title: Vec<&Task> = tasks
            .tasks
            .iter()
            .filter(mine)
            .filter(|task| task.title.eq_ignore_ascii_case(named))
            .collect();
        match by_title.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(format!("no such task: {named}")),
            many => {
                let ids: Vec<&str> = many.iter().map(|task| task.task_id.as_str()).collect();
                Err(format!(
                    "{} tasks are called `{named}` ({}): name one by id",
                    many.len(),
                    ids.join(", ")
                ))
            }
        }
    }

    /// Write a new task down, with the thread(s) it starts with.
    ///
    /// A task that attaches a workflow must state its acceptance criteria: they
    /// are frozen here, at creation, and no later write may change them. A
    /// workflow this bot's templates do not offer (`templates`: its own YAML
    /// plus the engine's own `development`), an empty title, and a task with no thread are
    /// refused by name — a container with nothing in it is not a task, it is a
    /// note.
    /// `max_threads` is the resolved per-task cap (issue #406): the person's
    /// device setting or the bot's own override, never a constant read here —
    /// the ledger is told what it holds to, so a refusal names the number that
    /// is actually enforced.
    pub fn create(
        &self,
        new: NewTask,
        templates: &TemplateLibrary,
        max_threads: usize,
        now: DateTime<Utc>,
    ) -> Result<Task, String> {
        let prepared = prepare(&new, templates)?;
        let bot_id = new.bot_id.trim().to_string();
        if bot_id.is_empty() {
            return Err("a task belongs to a bot: which bot's work is this".into());
        }
        let parent_chat_id = new.parent_chat_id.trim().to_string();
        let title = prepared.title;
        let workflow = prepared.workflow.clone();
        // Frozen only when a workflow is attached: a plain task's criteria are a
        // note the bot may refine, and it has no stages to hold them to. The
        // workflow's goal is the one that cannot be rewritten.
        let frozen_at = workflow.is_some().then_some(now);
        let criteria = prepared.criteria;
        let mut threads = new.threads.clone();
        if threads.is_empty() {
            return Err(
                "a task holds the threads doing its work: start one (start_task starts the thread \
                 and the task together)"
                    .into(),
            );
        }
        if threads.len() > max_threads {
            return Err(format!(
                "a task holds at most {max_threads} threads: {} is several tasks",
                threads.len()
            ));
        }
        check_threads(&threads, max_threads)?;
        threads.shrink_to_fit();
        let task = Task {
            task_id: new.task_id.trim().to_string(),
            bot_id,
            parent_chat_id,
            parent_turn_id: new.parent_turn_id,
            title,
            status: TaskStatus::InProgress,
            workflow,
            workflow_run_id: new.workflow_run_id,
            criteria_frozen_at: frozen_at,
            criteria,
            run_waiting: false,
            issue: new.issue,
            threads,
            created_at: now,
            updated_at: now,
            closed_at: None,
        };
        self.update(move |state| {
            state.tasks.push(task.clone());
            Ok(task)
        })
    }

    /// Add a thread to an open task: the second thread of a fan-out, or one
    /// started later for the same work.
    /// `max_threads` is the resolved per-task cap (issue #406), as [`Self::create`]
    /// takes it.
    pub fn attach_thread(
        &self,
        task_id: &str,
        thread: TaskThread,
        max_threads: usize,
        now: DateTime<Utc>,
    ) -> Result<Task, String> {
        self.update(move |state| {
            let task = state
                .tasks
                .iter_mut()
                .find(|task| task.task_id == task_id)
                .ok_or_else(|| format!("no such task: {task_id}"))?;
            if task.status.is_closed() {
                return Err(format!(
                    "task {task_id} is {} and closed: it takes no more threads",
                    task.status.as_str()
                ));
            }
            if task.holds_chat(&thread.chat_id) {
                return Err(format!("chat {} is already this task's", thread.chat_id));
            }
            if task.threads.len() >= max_threads {
                return Err(format!(
                    "task {task_id} already holds {} threads (the limit is {max_threads}): that is \
                     several tasks",
                    task.threads.len()
                ));
            }
            task.threads.push(thread);
            task.updated_at = now;
            Ok(task.clone())
        })
    }

    /// Record the workflow run walking this task, once it is open.
    pub fn set_workflow_run(
        &self,
        task_id: &str,
        run_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Task, String> {
        let run_id = run_id.trim().to_string();
        self.update(move |state| {
            let task = state
                .tasks
                .iter_mut()
                .find(|task| task.task_id == task_id)
                .ok_or_else(|| format!("no such task: {task_id}"))?;
            if task.status.is_closed() {
                return Err(format!(
                    "task {task_id} is {} and closed: it walks no workflow",
                    task.status.as_str()
                ));
            }
            task.workflow_run_id = Some(run_id);
            task.updated_at = now;
            Ok(task.clone())
        })
    }

    /// Link, replace or clear a task's GitHub issue (issue #861). An explicit
    /// choice by the person or bot; it may change while the task is open.
    pub fn set_issue(
        &self,
        task_id: &str,
        issue: Option<TaskIssue>,
        now: DateTime<Utc>,
    ) -> Result<Task, String> {
        self.update(move |state| {
            let task = state
                .tasks
                .iter_mut()
                .find(|task| task.task_id == task_id)
                .ok_or_else(|| format!("no such task: {task_id}"))?;
            if task.status.is_closed() {
                return Err(format!(
                    "task {task_id} was closed as `{}`: a closed task does not move again",
                    task.status.as_str()
                ));
            }
            task.issue = issue;
            task.updated_at = now;
            Ok(task.clone())
        })
    }

    /// Record the issue a workflow filed or adopted for this task, without
    /// overwriting an issue already linked (issue #861): an explicit link is the
    /// person's or bot's word, and automatic derivation never clears it.
    pub fn record_issue(
        &self,
        task_id: &str,
        issue: TaskIssue,
        now: DateTime<Utc>,
    ) -> Result<Option<Task>, String> {
        self.update(move |state| {
            let Some(task) = state.tasks.iter_mut().find(|task| task.task_id == task_id) else {
                return Ok(None);
            };
            if task.issue.is_some() || task.status.is_closed() {
                return Ok(None);
            }
            task.issue = Some(issue);
            task.updated_at = now;
            Ok(Some(task.clone()))
        })
    }

    /// Move a task's status. `done` and `cancelled` close it — the row keeps its
    /// threads, and a closed task does not move again (reopening work is a new
    /// task; a status that flipped back and forth answers nothing).
    pub fn set_status(
        &self,
        task_id: &str,
        status: TaskStatus,
        now: DateTime<Utc>,
    ) -> Result<Task, String> {
        self.update(move |state| {
            let task = state
                .tasks
                .iter_mut()
                .find(|task| task.task_id == task_id)
                .ok_or_else(|| format!("no such task: {task_id}"))?;
            if task.status.is_closed() {
                return Err(format!(
                    "task {task_id} was closed as `{}`: a closed task does not move again (reopened \
                     work is a new task)",
                    task.status.as_str()
                ));
            }
            if task.status == status {
                return Err(format!(
                    "task {task_id} is already `{}`",
                    status.as_str()
                ));
            }
            task.status = status;
            // A status a caller states is the caller's word, not the run's
            // (issue #339): a later move of the run no longer reclaims it.
            task.run_waiting = false;
            if status.is_closed() {
                task.closed_at = Some(now);
            }
            task.updated_at = now;
            Ok(task.clone())
        })
    }

    /// Bring one task in line with the run it walks (issue #339): a run that
    /// reached its terminal stage closes the task, and a run waiting on a step
    /// only a person can take says so in the task's status.
    ///
    /// The call is made wherever the run's position can change — every move the
    /// engine takes, a hand-driven `advance`, and the boot that reads the ledger
    /// back — so no agent has to be awake to call `SetTaskStatus`, which is the
    /// whole of the dogfooding finding: a run in `done` beside a task left
    /// `inProgress` forever.
    ///
    /// Two statuses are never touched. A closed task stays closed: a task closed
    /// while its run is mid-stage is #247's case, and the ledger does not reopen
    /// work to argue with a person. A `waitingUser` the bot stated is the bot's
    /// word too, so only a wait the engine put there (`run_waiting`) is taken
    /// back.
    ///
    /// Returns the row when it moved, `None` when it already agreed with the run
    /// (or when the ledger is not keeping one of the run's tasks).
    pub fn reconcile_run(
        &self,
        run: &WorkflowRun,
        standing: RunStanding,
        now: DateTime<Utc>,
    ) -> Result<Option<Task>, String> {
        let task_id = run.task_id.clone();
        let workflow = Some(run.workflow.clone());
        let run_id = run.id.clone();
        self.update(move |state| {
            let Some(task) = state.tasks.iter_mut().find(|task| task.task_id == task_id) else {
                return Ok(None);
            };
            if task.workflow.as_deref() != workflow.as_deref() {
                return Ok(None);
            }
            task.workflow_run_id = Some(run_id);
            let mut status = None;
            let mut run_waiting = task.run_waiting;
            match standing {
                // A closed task is the person's word too: a task closed while
                // its run walks on is #247's case, and closing it as `done`
                // again would argue with the person who abandoned it.
                RunStanding::Finished if !task.status.is_closed() => {
                    status = Some(TaskStatus::Done);
                    run_waiting = false;
                }
                RunStanding::WaitingOnPerson => {
                    if task.status == TaskStatus::InProgress
                        || (task.status == TaskStatus::WaitingWorkflow && task.run_waiting)
                    {
                        status = Some(TaskStatus::WaitingUser);
                        run_waiting = true;
                    } else if task.status == TaskStatus::WaitingUser {
                        run_waiting = task.run_waiting;
                    }
                }
                RunStanding::WaitingOnWait => {
                    if task.status == TaskStatus::InProgress
                        || (task.status == TaskStatus::WaitingUser && task.run_waiting)
                    {
                        status = Some(TaskStatus::WaitingWorkflow);
                        run_waiting = true;
                    } else if task.status == TaskStatus::WaitingWorkflow {
                        run_waiting = task.run_waiting;
                    }
                }
                RunStanding::Working
                    if run_waiting
                        && matches!(
                            task.status,
                            TaskStatus::WaitingUser | TaskStatus::WaitingWorkflow
                        ) =>
                {
                    status = Some(TaskStatus::InProgress);
                    run_waiting = false;
                }
                _ => {}
            }
            task.run_waiting = run_waiting;
            let Some(status) = status else {
                return Ok(None);
            };
            task.status = status;
            if status.is_closed() {
                task.closed_at = Some(now);
            }
            task.updated_at = now;
            Ok(Some(task.clone()))
        })
    }

    /// Reconcile every open task that walks a workflow, once (issue #339): the
    /// boot's half of the rule, so a run that finished while the engine was
    /// down — or before this rule existed — is read back into its task rather
    /// than waiting for the next move that may never come. Returns how many
    /// rows moved.
    pub fn reconcile_open_tasks(
        &self,
        workflows: &WorkflowStore,
        now: DateTime<Utc>,
    ) -> Result<usize, String> {
        let open: Vec<Task> = self
            .all()
            .into_iter()
            .filter(|task| task.is_open() && task.workflow.is_some())
            .collect();
        let mut moved = 0;
        for task in open {
            let named = task
                .workflow_run_id
                .as_deref()
                .and_then(|id| workflows.get(id));
            let Some(run) = named.or_else(|| workflows.of_task(&task.task_id)) else {
                continue;
            };
            if self.reconcile_run(&run, standing_of(&run), now)?.is_some() {
                moved += 1;
            }
        }
        Ok(moved)
    }

    /// Apply a change under the ledger's one lock and write the whole state
    /// before the next caller sees it.
    fn update<T>(&self, change: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        let out = change(&mut next)?;
        prune(&mut next);
        self.write(&next)?;
        *state = next;
        Ok(out)
    }

    fn write(&self, state: &State) -> Result<(), String> {
        let path = &self.inner.path;
        let written = serde_json::to_vec(state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, path)
            });
        written.map_err(|error| {
            tracing::error!(%error, "tasks weren't saved");
            format!("the task ledger could not be saved: {error}")
        })
    }
}

/// A request that has been validated: the title as it will be stored, the
/// bundled workflow it attaches, and the criteria that will be frozen with it.
///
/// `StartTask` validates with this *before* it starts a thread, so a workflow
/// the bot's templates do not offer (or a workflow task with no criteria) is
/// refused before any work exists rather than after.
#[derive(Debug, Clone, Default)]
pub struct Prepared {
    pub title: String,
    /// The workflow's canonical id (`development`, or a file stem).
    pub workflow: Option<String>,
    /// The named route's canonical spelling (issue #419), when the task named
    /// one the template declares.
    pub path: Option<String>,
    /// The named start node's canonical spelling (issue #1206), when the
    /// task named one the template declares.
    pub start: Option<String>,
    /// The template itself, frozen into the run when the task starts one: the
    /// copy is taken once, here, so the thread and the run agree (issue #145).
    pub template: Option<WorkflowTemplate>,
    pub criteria: Vec<String>,
}

/// Validate what a caller states, without writing anything.
///
/// `templates` is what the task's bot offers (the seeded `development`, the
/// engine's own copy of it, plus the YAML in
/// its home): a workflow id it does not offer is refused by name before any
/// work exists.
pub fn prepare(new: &NewTask, templates: &TemplateLibrary) -> Result<Prepared, String> {
    if new.task_id.trim().is_empty() {
        return Err("a task needs an id the engine minted (task-…)".into());
    }
    let title: String = new.title.trim().chars().take(MAX_TITLE).collect();
    if title.is_empty() {
        return Err("a task needs a title: one line saying what the work is".into());
    }
    let (workflow, template) = match new
        .workflow
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
            Some(id) => {
                let entry = templates.get(id).ok_or_else(|| templates.unknown(id))?;
            (
                Some(entry.template.id.clone()),
                Some(entry.template.clone()),
            )
            }
            None => (None, None),
        };
    // The named route (issue #419): a path the template does not declare, or one
    // named without a workflow, is refused by name before any work exists.
    let path = match new
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        Some(named) => {
            let Some(template) = template.as_ref() else {
                return Err(format!(
                    "`{named}` is a path of a workflow and this task names none: name the \
                     workflow it belongs to, or start it without a path"
                ));
            };
            let declared = template.path_names();
            Some(
                template
                    .path_name(named)
                    .ok_or_else(|| {
                        if declared.is_empty() {
                            format!(
                                "`{named}` is not a path of the {} workflow: it declares none, so \
                                 a task walks its stages ({})",
                                template.id,
                                template.stages.join(", ")
                            )
                        } else {
                            format!(
                                "`{named}` is not a path of the {} workflow: it declares {}",
                                template.id,
                                declared.join(", ")
                            )
                        }
                    })?
                    .to_string(),
            )
        }
        None => None,
    };
    // The named start node (issue #1206): the starter names where the run
    // begins rather than routing through a triage gate. Refused by name before
    // any work exists when the template does not declare the stage.
    let start = match new
        .start
        .as_deref()
        .map(str::trim)
        .filter(|stage| !stage.is_empty())
    {
        Some(named) => {
            let Some(template) = template.as_ref() else {
                return Err(format!(
                    "`{named}` is a stage of a workflow and this task names none: name the \
                     workflow it belongs to, or start it without a start stage"
                ));
            };
            Some(
                template
                    .stage_name(named)
                    .ok_or_else(|| {
                        format!(
                            "`{named}` is not a stage of the {} workflow: use {}",
                            template.id,
                            template.stages.join(", ")
                        )
                    })?
                    .to_string(),
            )
        }
        None => None,
    };
    let criteria = clean_criteria(&new.criteria);
    if workflow.is_some() && criteria.is_empty() {
        return Err(
            "a task with a workflow needs its acceptance criteria: what makes this done, one per \
             item — they are frozen with the task and never rewritten"
                .into(),
        );
    }
    Ok(Prepared {
        title,
        workflow,
        path,
        start,
        template,
        criteria,
    })
}

/// The threads a task may hold: at least one, at most `max_threads` (the
/// resolved per-task cap, issue #406), each once.
fn check_threads(threads: &[TaskThread], max_threads: usize) -> Result<(), String> {
    if threads.is_empty() {
        return Err(
            "a task holds the threads doing its work: start one (start_task starts the thread \
             and the task together)"
                .into(),
        );
    }
    if threads.len() > max_threads {
        return Err(format!(
            "a task holds at most {max_threads} threads: {} is several tasks",
            threads.len()
        ));
    }
    let mut seen: Vec<&str> = Vec::new();
    for thread in threads {
        if seen.contains(&thread.chat_id.as_str()) {
            return Err(format!(
                "chat {} is named twice: a task holds each thread once",
                thread.chat_id
            ));
        }
        seen.push(&thread.chat_id);
    }
    Ok(())
}

/// Whether archiving `chat_id` ends this task's container: it is the task's
/// parent conversation, one of the task's held threads, or a chat the task's
/// workflow run works in (the run itself, a role thread, or a fan-out child).
fn task_tied_to_chat(task: &Task, chat_id: &str, run: Option<&WorkflowRun>) -> bool {
    task.parent_chat_id == chat_id
        || task.holds_chat(chat_id)
        || run.is_some_and(|run| run_touches_chat(run, chat_id))
}

fn run_touches_chat(run: &WorkflowRun, chat_id: &str) -> bool {
    run.chat_id.as_deref() == Some(chat_id)
        || run.thread_of_chat(chat_id).is_some()
        || run.child_of_chat(chat_id).is_some()
}

/// Trimmed, non-empty, bounded: what a criterion may be (the same shape the
/// workflow ledger freezes).
fn clean_criteria(criteria: &[String]) -> Vec<String> {
    criteria
        .iter()
        .map(|criterion| criterion.trim())
        .filter(|criterion| !criterion.is_empty())
        .take(50)
        .map(|criterion| criterion.chars().take(500).collect::<String>())
        .collect()
}

/// Keep the ledger bounded: an open task is never pruned (it is work the bot
/// still owes), and a closed one goes with age, and per bot past
/// [`KEEP_PER_BOT`].
fn prune(state: &mut State) {
    let cutoff = Utc::now() - KEEP_CLOSED;
    state
        .tasks
        .retain(|task| task.is_open() || task.closed_at.is_none_or(|closed| closed > cutoff));
    let mut kept: HashMap<String, usize> = HashMap::new();
    let mut keep: Vec<bool> = state
        .tasks
        .iter()
        .rev()
        .map(|task| {
            if task.is_open() {
                return true;
            }
            let n = kept.entry(task.bot_id.clone()).or_default();
            *n += 1;
            *n <= KEEP_PER_BOT
        })
        .collect();
    keep.reverse();
    let mut keep = keep.into_iter();
    state.tasks.retain(|_| keep.next().unwrap_or(true));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::NewRun;
    use zeron_proto::task::MAX_THREADS;

    /// The store as the bundled templates see it: what these tests' tasks
    /// attach (`development`), with no bot home to read (issue #145).
    fn create(store: &TaskStore, new: NewTask, now: DateTime<Utc>) -> Result<Task, String> {
        store.create(new, &TemplateLibrary::bundled(), MAX_THREADS, now)
    }

    fn thread(chat: &str) -> TaskThread {
        TaskThread {
            thread_id: format!("t-{chat}"),
            chat_id: chat.into(),
            added_at: Utc::now(),
        }
    }

    fn new_task(title: &str) -> NewTask {
        NewTask {
            task_id: format!("task-{}", crate::new_id()),
            bot_id: "ada".into(),
            parent_chat_id: "ada-chat".into(),
            parent_turn_id: Some("turn-1".into()),
            title: title.into(),
            workflow: None,
            path: None,
            start: None,
            criteria: vec![],
            issue: None,
            threads: vec![thread("child-1")],
            workflow_run_id: None,
        }
    }

    #[test]
    fn a_workflowless_task_is_written_down_with_its_thread_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let task = create(&store, new_task("investigate the flaky test"), Utc::now()).unwrap();
        assert_eq!(task.status, TaskStatus::InProgress);
        assert!(!task.has_workflow());
        assert!(!task.criteria_frozen());
        assert_eq!(task.current_chat(), Some("child-1"));
        assert!(store.path().ends_with("tasks.json"));
        // A restart finds the same row, its thread and its status.
        let reopened = TaskStore::open(dir.path());
        let back = reopened.get(&task.task_id).unwrap();
        assert_eq!(back, task);
        assert_eq!(reopened.of_bot("ada", true).len(), 1);
        assert_eq!(reopened.of_parent("ada-chat", false).len(), 1);
        assert_eq!(reopened.of_chat("child-1").unwrap().task_id, task.task_id);
    }

    #[test]
    fn a_task_with_a_workflow_freezes_its_criteria_and_refuses_a_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let mut new = new_task("fix the invoice import");
        new.workflow = Some("development".into());
        new.workflow_run_id = Some("workflow-1".into());
        let refused = create(&store, new.clone(), now).unwrap_err();
        assert!(refused.contains("acceptance criteria"), "{refused}");

        new.criteria = vec!["the importer accepts the sample file".into()];
        let task = create(&store, new, now).unwrap();
        assert!(task.has_workflow());
        assert!(task.criteria_frozen());
        assert_eq!(task.criteria.len(), 1);
        assert_eq!(task.workflow.as_deref(), Some("development"));
        assert_eq!(task.workflow_run_id.as_deref(), Some("workflow-1"));

        // Frozen: the ledger has no write that could change them, and the stored
        // row is the same words after a restart.
        let back = TaskStore::open(dir.path()).get(&task.task_id).unwrap();
        assert_eq!(back.criteria, task.criteria);
        assert_eq!(back.criteria_frozen_at, task.criteria_frozen_at);
    }

    #[test]
    fn an_unknown_workflow_and_an_empty_task_are_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let mut new = new_task("ship it");
        new.workflow = Some("release-train".into());
        new.criteria = vec!["done".into()];
        let refused = create(&store, new, now).unwrap_err();
        assert!(
            refused.contains("no such workflow `release-train`"),
            "{refused}"
        );
        assert!(refused.contains("development"));

        let refused = create(
            &store,
            NewTask {
                title: "  ".into(),
                ..new_task("x")
            },
            now,
        )
            .unwrap_err();
        assert!(refused.contains("needs a title"), "{refused}");

        let refused = create(
            &store,
            NewTask {
                threads: vec![],
                ..new_task("x")
            },
            now,
        )
            .unwrap_err();
        assert!(refused.contains("holds the threads"), "{refused}");

        let refused = create(
            &store,
            NewTask {
                threads: vec![thread("c"), thread("c")],
                ..new_task("x")
            },
            now,
        )
        .unwrap_err();
        assert!(refused.contains("named twice"), "{refused}");
    }

    #[test]
    fn an_explicit_issue_is_kept_and_an_automatic_one_never_overwrites_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let issue = TaskIssue::parse("acme/crosspond#861").unwrap();
        let explicit = TaskIssue::parse("https://github.com/acme/crosspond/issues/900").unwrap();
        let mut new = new_task("fix the invoice import");
        new.issue = Some(issue.clone());
        let task = create(&store, new, now).unwrap();
        assert_eq!(task.issue.as_ref(), Some(&issue));
        // A workflow's automatic issue does not replace the linked one.
        let unchanged = store
            .record_issue(&task.task_id, explicit.clone(), now)
            .unwrap();
        assert!(unchanged.is_none());
        assert_eq!(
            store.get(&task.task_id).unwrap().issue.as_ref(),
            Some(&issue),
            "the explicit link stays"
        );
        // It may be replaced or cleared explicitly while the task is open.
        let replaced = store
            .set_issue(&task.task_id, Some(explicit.clone()), now)
            .unwrap();
        assert_eq!(replaced.issue.as_ref(), Some(&explicit));
        let cleared = store.set_issue(&task.task_id, None, now).unwrap();
        assert!(cleared.issue.is_none());
        // An automatic issue fills an absent link once.
        let filled = store
            .record_issue(&task.task_id, issue.clone(), now)
            .unwrap()
            .expect("filled");
        assert_eq!(filled.issue.as_ref(), Some(&issue));
        // A closed task refuses explicit links; automatic filling leaves it be.
        store
            .set_status(&task.task_id, TaskStatus::Done, now)
            .unwrap();
        let refused = store
            .set_issue(&task.task_id, Some(explicit.clone()), now)
            .unwrap_err();
        assert!(refused.contains("closed"), "{refused}");
        assert!(
            store
                .record_issue(&task.task_id, explicit, now)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn closing_a_task_keeps_its_threads_and_a_closed_task_does_not_move() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let task = create(&store, new_task("fix the parser"), now).unwrap();
        store
            .attach_thread(&task.task_id, thread("child-2"), MAX_THREADS, now)
            .unwrap();
        let closed = store
            .set_status(&task.task_id, TaskStatus::Done, now)
            .unwrap();
        assert_eq!(closed.status, TaskStatus::Done);
        assert!(!closed.is_open());
        assert!(closed.closed_at.is_some());
        assert_eq!(
            closed.threads.len(),
            2,
            "closing keeps the work: {closed:?}"
        );
        // The row and its threads are on disk as they were.
        let back = TaskStore::open(dir.path()).get(&task.task_id).unwrap();
        assert_eq!(back.threads.len(), 2);
        assert_eq!(back.status, TaskStatus::Done);

        // A closed task takes no move and no more threads.
        let refused = store
            .set_status(&task.task_id, TaskStatus::InProgress, now)
            .unwrap_err();
        assert!(refused.contains("does not move again"), "{refused}");
        let refused = store
            .attach_thread(&task.task_id, thread("child-3"), MAX_THREADS, now)
            .unwrap_err();
        assert!(refused.contains("closed"), "{refused}");
    }

    #[test]
    fn an_open_task_moves_between_waiting_states_and_refuses_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let task = create(&store, new_task("ask about the schema"), now).unwrap();
        let waiting = store
            .set_status(&task.task_id, TaskStatus::WaitingUser, now)
            .unwrap();
        assert_eq!(waiting.status, TaskStatus::WaitingUser);
        assert!(waiting.closed_at.is_none());
        let refused = store
            .set_status(&task.task_id, TaskStatus::WaitingUser, now)
            .unwrap_err();
        assert!(refused.contains("already"), "{refused}");
        let back = store
            .set_status(&task.task_id, TaskStatus::InProgress, now)
            .unwrap();
        assert_eq!(back.status, TaskStatus::InProgress);
    }

    #[test]
    fn a_task_resolves_by_id_prefix_and_title() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let task = create(&store, new_task("fix the invoice import"), Utc::now()).unwrap();
        assert_eq!(
            store.resolve(&task.task_id, None).unwrap().task_id,
            task.task_id
        );
        assert_eq!(
            store.resolve(&task.task_id[..12], None).unwrap().task_id,
            task.task_id
        );
        assert_eq!(
            store
                .resolve("Fix the Invoice Import", None)
                .unwrap()
                .task_id,
            task.task_id
        );
        assert!(store.resolve("nothing like it", None).is_err());
        assert!(store.resolve("", None).is_err());

        // A second bot's task of the same name is not this bot's, and does not
        // make the name ambiguous for either of them (issue #47 review).
        let mut other = new_task("fix the invoice import");
        other.bot_id = "bee".into();
        other.parent_chat_id = "bee-chat".into();
        other.threads = vec![thread("child-9")];
        let bee = create(&store, other, Utc::now()).unwrap();
        assert_eq!(
            store
                .resolve("fix the invoice import", Some("ada"))
                .unwrap()
                .task_id,
            task.task_id
        );
        assert_eq!(
            store
                .resolve("fix the invoice import", Some("bee"))
                .unwrap()
                .task_id,
            bee.task_id
        );
        assert!(
            store.resolve(&bee.task_id, Some("ada")).is_err(),
            "not this bot's id either"
        );
        assert_eq!(
            store.resolve(&bee.task_id, None).unwrap().task_id,
            bee.task_id
        );
    }

    #[test]
    fn a_task_holds_a_bounded_number_of_threads_each_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let task = create(&store, new_task("fan out"), now).unwrap();
        // Each thread once: the same chat twice is one thread, not two.
        let twice = store
            .attach_thread(&task.task_id, thread("child-1"), MAX_THREADS, now)
            .unwrap_err();
        assert!(twice.contains("already this task's"), "{twice}");
        // Up to the limit, then no more.
        for n in 2..=MAX_THREADS as u32 {
            store
                .attach_thread(
                    &task.task_id,
                    thread(&format!("child-{n}")),
                    MAX_THREADS,
                    now,
                )
                .unwrap();
        }
        assert_eq!(store.get(&task.task_id).unwrap().threads.len(), MAX_THREADS);
        let refused = store
            .attach_thread(&task.task_id, thread("child-more"), MAX_THREADS, now)
            .unwrap_err();
        assert!(refused.contains("the limit is"), "{refused}");
        assert_eq!(store.get(&task.task_id).unwrap().threads.len(), MAX_THREADS);
    }

    /// A resolved per-task cap that is not the constant is the one enforced
    /// (issue #406): the ledger is told the number, so the refusal names it and
    /// the task holds exactly that many.
    #[test]
    fn a_task_holds_the_resolved_cap_that_is_not_the_constant() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        // A task created under a tighter cap than the built-in one.
        let task = store
            .create(
                new_task("a narrower fan-out"),
                &TemplateLibrary::bundled(),
                2,
                now,
            )
            .unwrap();
        store
            .attach_thread(&task.task_id, thread("child-2"), 2, now)
            .unwrap();
        let refused = store
            .attach_thread(&task.task_id, thread("child-3"), 2, now)
            .unwrap_err();
        assert!(refused.contains("the limit is 2"), "{refused}");
        assert_eq!(store.get(&task.task_id).unwrap().threads.len(), 2);
        // And a wider one holds more than the constant did.
        let wide = store
            .create(
                new_task("a wider fan-out"),
                &TemplateLibrary::bundled(),
                MAX_THREADS + 4,
                now,
            )
            .unwrap();
        for n in 1..=MAX_THREADS as u32 + 3 {
            store
                .attach_thread(
                    &wide.task_id,
                    thread(&format!("wide-{n}")),
                    MAX_THREADS + 4,
                    now,
                )
                .unwrap();
        }
        assert_eq!(
            store.get(&wide.task_id).unwrap().threads.len(),
            MAX_THREADS + 4,
            "a raised cap is the one enforced"
        );
    }

    /// A two-step template with nothing to hand over and nobody to judge it:
    /// these tests are about the task's status, not about the walk's gates.
    const SHORT_YAML: &str = "\
title: Short
entry: draft
terminal: shipped
mergeMode: auto
stages:
  - draft
  - mid
  - shipped
";

    fn short_templates(dir: &Path) -> TemplateLibrary {
        let home = dir.join("home");
        let workflows = home.join("workflows");
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(workflows.join("short.yaml"), SHORT_YAML).unwrap();
        TemplateLibrary::for_bot_home(&home)
    }

    /// A workflow task on a run the ledger can drive: what a reconcile reads.
    fn walking(store: &TaskStore, dir: &Path, now: DateTime<Utc>) -> (Task, WorkflowStore, String) {
        let templates = short_templates(dir);
        let workflows = WorkflowStore::open(dir);
        let minted = format!("task-{}", crate::new_id());
        let run = workflows
            .start(
                NewRun {
                    task_id: minted.clone(),
                    chat_id: Some(format!("child-{minted}")),
                    cwd: None,
                    workflow: "short".into(),
                    path: None,
                    start: None,
                    template: templates.get("short").map(|entry| entry.template.clone()),
                    criteria: vec!["tests pass".into()],
                    note: None,
                },
                now,
            )
            .unwrap();
        let mut new = new_task("fix the importer");
        new.task_id = run.task_id.clone();
        new.workflow = Some("short".into());
        new.criteria = vec!["tests pass".into()];
        new.workflow_run_id = Some(run.id.clone());
        let task = store.create(new, &templates, MAX_THREADS, now).unwrap();
        (task, workflows, run.id)
    }

    /// A run that reached its terminal stage closes the task that walks it, and
    /// a task closed while its run was still walking is the person's word — the
    /// ledger does not reopen it (issue #339, #247).
    #[test]
    fn a_finished_run_closes_its_task_and_never_reopens_a_closed_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let (task, workflows, run_id) = walking(&store, dir.path(), now);

        // A run still walking leaves the task in flight.
        let walking_on = workflows.advance(&run_id, "mid", None, None, now).unwrap();
        assert_eq!(
            store
                .reconcile_run(&walking_on, standing_of(&walking_on), now)
                .unwrap(),
            None,
            "a run still walking leaves an in-progress task alone"
        );
        // The run finishes; the task follows, once, with the stage it finished
        // in.
        let run = workflows
            .advance(&run_id, "shipped", None, None, now)
            .unwrap();
        assert!(crate::workflows::template_of(&run).is_finished(&run.stage));
        let closed = store
            .reconcile_run(&run, standing_of(&run), now)
            .unwrap()
            .expect("the task moved");
        assert_eq!(closed.status, TaskStatus::Done);
        assert!(closed.closed_at.is_some());
        assert!(!closed.run_waiting);
        // It is on disk, and the same write twice is not a second close.
        assert_eq!(
            TaskStore::open(dir.path())
                .get(&task.task_id)
                .unwrap()
                .status,
            TaskStatus::Done
        );
        assert_eq!(
            store.reconcile_run(&run, standing_of(&run), now).unwrap(),
            None
        );

        // A task closed while its run was mid-stage stays closed: the run's
        // later moves do not reopen what the person ended.
        let (other, workflows, other_run) = walking(&store, dir.path(), now);
        store
            .set_status(&other.task_id, TaskStatus::Cancelled, now)
            .unwrap();
        let mid = workflows
            .advance(&other_run, "mid", None, None, now)
            .unwrap();
        assert_eq!(
            store.reconcile_run(&mid, standing_of(&mid), now).unwrap(),
            None
        );
        let done = workflows
            .advance(&other_run, "shipped", None, None, now)
            .unwrap();
        assert_eq!(
            store.reconcile_run(&done, standing_of(&done), now).unwrap(),
            None
        );
        assert_eq!(
            store.get(&other.task_id).unwrap().status,
            TaskStatus::Cancelled
        );
    }

    /// A step only the person can take stands the task `waitingUser`, and the
    /// engine takes that wait back when the run walks again — but only a wait it
    /// put there (issue #339).
    #[test]
    fn a_persons_wait_stands_the_task_waiting_user_until_the_run_walks_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let (task, workflows, run_id) = walking(&store, dir.path(), now);
        assert!(!task.run_waiting, "a fresh task's status is the bot's word");
        let waiting = workflows
            .note_attention(&run_id, "draft", "the person decides", true, now)
            .unwrap();
        let row = store
            .reconcile_run(&waiting, standing_of(&waiting), now)
            .unwrap()
            .expect("the task moved");
        assert_eq!(row.status, TaskStatus::WaitingUser);
        assert!(row.run_waiting);
        assert!(row.is_open(), "waiting for the person is still owed");

        // The move the person's word allowed: the wait is spent, so the work is
        // in flight again.
        let moving = workflows.advance(&run_id, "mid", None, None, now).unwrap();
        assert!(moving.attention.is_none(), "a move clears the wait");
        let row = store
            .reconcile_run(&moving, standing_of(&moving), now)
            .unwrap()
            .expect("the task moved back");
        assert_eq!(row.status, TaskStatus::InProgress);
        assert!(!row.run_waiting);

        // A wait that is the worker's (a forge step that refused, a deliverable
        // still owed) is not the person's: the task keeps working.
        let worker_attention = workflows
            .note_attention(&run_id, "mid", "the deliverable is still owed", false, now)
            .unwrap();
        assert_eq!(
            standing_of(&worker_attention),
            RunStanding::Working,
            "only the person's wait stands the task waiting"
        );
        assert_eq!(
            store
                .reconcile_run(&worker_attention, standing_of(&worker_attention), now)
                .unwrap(),
            None
        );

        // A `waitingUser` the bot stated is the bot's word: a run walking on
        // does not take it back.
        let (other, workflows, other_run) = walking(&store, dir.path(), now);
        store
            .set_status(&other.task_id, TaskStatus::WaitingUser, now)
            .unwrap();
        let moved = workflows
            .advance(&other_run, "mid", None, None, now)
            .unwrap();
        assert_eq!(
            store
                .reconcile_run(&moved, standing_of(&moved), now)
                .unwrap(),
            None
        );
        assert_eq!(
            store.get(&other.task_id).unwrap().status,
            TaskStatus::WaitingUser
        );
    }

    /// Issue #845: an open workflow wait is its own standing — not the
    /// person's wait and not plain work in flight — and the task follows it
    /// back to working when the wait closes.
    #[test]
    fn a_workflow_wait_stands_the_task_waiting_workflow_distinct_from_person() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let (task, workflows, run_id) = walking(&store, dir.path(), now);
        let (run, wait) = workflows
            .start_wait(
                &run_id,
                crate::workflows::NewWait {
                    id: "wait-1".into(),
                    kind: crate::workflows::WaitKind::ChangeRequestCi,
                    reason: "waiting for CI on the head".into(),
                    subject: crate::workflows::WaitSubject {
                        branch: Some("feature/x".into()),
                        head_oid: Some("aaaa".into()),
                        ..Default::default()
                    },
                    expect: "ci-passed".into(),
                    created_by: None,
                    expires_at: None,
                    publish_retry: None,
                },
                now,
            )
            .unwrap();
        assert_eq!(standing_of(&run), RunStanding::WaitingOnWait);
        let row = store
            .reconcile_run(&run, standing_of(&run), now)
            .unwrap()
            .expect("the task moved");
        assert_eq!(row.status, TaskStatus::WaitingWorkflow);
        assert!(row.run_waiting);
        assert_ne!(row.status, TaskStatus::WaitingUser);
        assert_eq!(
            TaskStatus::parse("waitingWorkflow"),
            Some(TaskStatus::WaitingWorkflow)
        );

        let closed = workflows
            .close_wait(
                &run_id,
                &wait.id,
                crate::workflows::WaitStatus::Satisfied,
                "CI passed",
                now,
            )
            .unwrap()
            .expect("closed once")
            .0;
        assert_eq!(standing_of(&closed), RunStanding::Working);
        let row = store
            .reconcile_run(&closed, standing_of(&closed), now)
            .unwrap()
            .expect("the task moved back");
        assert_eq!(row.status, TaskStatus::InProgress);
        assert!(!row.run_waiting);
        assert_eq!(task.task_id, row.task_id);
    }

    /// The boot's half (issue #339): every open workflow task is read against
    /// its run once, so a run that finished while the engine was down — or
    /// before this rule existed — is closed in its task.
    #[test]
    fn a_boot_reconciles_every_open_task_with_its_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let (task, workflows, run_id) = walking(&store, dir.path(), now);
        // A plain task is not read against any run.
        let plain = create(&store, new_task("investigate"), now).unwrap();
        // The run finished while nothing was listening (the ledger is the only
        // writer of its own row).
        workflows.advance(&run_id, "mid", None, None, now).unwrap();
        workflows
            .advance(&run_id, "shipped", None, None, now)
            .unwrap();
        assert_eq!(
            store.get(&task.task_id).unwrap().status,
            TaskStatus::InProgress
        );

        // A restart, reading both ledgers off disk, closes it.
        let reopened = TaskStore::open(dir.path());
        let moved = reopened
            .reconcile_open_tasks(&WorkflowStore::open(dir.path()), now)
            .unwrap();
        assert_eq!(moved, 1, "one workflow task, the plain one untouched");
        assert_eq!(
            reopened.get(&task.task_id).unwrap().status,
            TaskStatus::Done
        );
        assert_eq!(
            reopened.get(&plain.task_id).unwrap().status,
            TaskStatus::InProgress
        );
        // And running it again is not another close.
        assert_eq!(
            reopened
                .reconcile_open_tasks(&WorkflowStore::open(dir.path()), now)
                .unwrap(),
            0
        );
    }

    #[test]
    fn archiving_a_chat_cancels_only_the_open_tasks_it_is_tied_to() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let open = create(&store, new_task("open"), now).unwrap();
        let done_new = NewTask {
            threads: vec![thread("child-done")],
            ..new_task("done")
        };
        let done = create(&store, done_new, now).unwrap();
        let done = store
            .set_status(&done.task_id, TaskStatus::Done, now)
            .unwrap();
        let cancelled_new = NewTask {
            threads: vec![thread("child-cancelled")],
            ..new_task("cancelled")
        };
        let cancelled = create(&store, cancelled_new, now).unwrap();
        let cancelled = store
            .set_status(&cancelled.task_id, TaskStatus::Cancelled, now)
            .unwrap();
        let other_new = NewTask {
            parent_chat_id: "other-chat".into(),
            threads: vec![thread("other-child")],
            ..new_task("other parent")
        };
        let other = create(&store, other_new, now).unwrap();

        let later = now + chrono::Duration::seconds(5);
        let moved = store
            .cancel_for_archived_chat("ada-chat", None, later)
            .unwrap();
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert_eq!(moved[0].task_id, open.task_id);
        let open_after = store.get(&open.task_id).unwrap();
        assert_eq!(open_after.status, TaskStatus::Cancelled);
        assert_eq!(open_after.closed_at, Some(later));
        assert_eq!(open_after.updated_at, later);
        assert_eq!(store.get(&done.task_id).unwrap(), done);
        assert_eq!(store.get(&cancelled.task_id).unwrap(), cancelled);
        assert_eq!(store.get(&other.task_id).unwrap(), other);

        // A held child chat is the other tie: archiving it closes its task
        // without touching a sibling task under the same parent.
        let child_task_new = NewTask {
            threads: vec![thread("task-child")],
            ..new_task("child archive")
        };
        let child_task = create(&store, child_task_new, later).unwrap();
        let sibling_new = NewTask {
            threads: vec![thread("sibling-child")],
            ..new_task("sibling")
        };
        let sibling = create(&store, sibling_new, later).unwrap();
        let moved = store
            .cancel_for_archived_chat("task-child", None, later)
            .unwrap();
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert_eq!(moved[0].task_id, child_task.task_id);
        let stored = TaskStore::open(dir.path());
        assert_eq!(
            stored.get(&child_task.task_id).unwrap().status,
            TaskStatus::Cancelled
        );
        assert_eq!(
            stored.get(&sibling.task_id).unwrap().status,
            TaskStatus::InProgress
        );
    }

    #[test]
    fn a_workflow_runs_threads_and_fanout_children_tie_their_task_to_the_chat() {
        use zeron_proto::workflow::{JoinRule, WorkflowChild, WorkflowFanOut, WorkflowThread};

        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path());
        let now = Utc::now();
        let task = create(&store, new_task("workflow task"), now).unwrap();
        let mut run = WorkflowRun {
            id: "workflow-1".into(),
            task_id: task.task_id.clone(),
            chat_id: Some("run-chat".into()),
            cwd: None,
            workflow: "development".into(),
            path: None,
            destination: None,
            template: None,
            stage: "review".into(),
            criteria: vec![],
            criteria_frozen_at: None,
            loops: Default::default(),
            history: vec![],
            artifacts: vec![],
            verdicts: vec![],
            threads: vec![WorkflowThread {
                role: "reviewer".into(),
                chat_id: "review-chat".into(),
                subbot_id: None,
                started_at: now,
                sent_at: None,
                briefed_stage: None,
                briefed_visit: None,
                nudged_stage: None,
                nudged_visit: None,
                brief_message_id: None,
            }],
            fanouts: vec![WorkflowFanOut {
                id: "fanout-1".into(),
                stage: "review".into(),
                visit: 1,
                join: JoinRule::All,
                quorum: 0,
                children: vec![WorkflowChild {
                    id: "child-1".into(),
                    slot: 1,
                    label: "verifier".into(),
                    chat_id: "fanout-chat".into(),
                    read_only: true,
                    cwd: None,
                    brief: "check it".into(),
                    started_at: now,
                    sent_at: None,
                    outcome: None,
                }],
                joined_at: None,
                abandoned: None,
                started_at: now,
            }],
            publications: vec![],
            attention: None,
            waits: vec![],
            created_at: now,
            updated_at: now,
        };
        for chat in ["run-chat", "review-chat", "fanout-chat"] {
            assert!(
                task_tied_to_chat(&task, chat, Some(&run)),
                "the run ties the task to {chat}"
            );
        }
        assert!(!task_tied_to_chat(&task, "unrelated-chat", Some(&run)));
        run.threads.clear();
        run.fanouts.clear();
        assert!(task_tied_to_chat(&task, "run-chat", Some(&run)));
        assert!(!task_tied_to_chat(&task, "review-chat", Some(&run)));
    }
}
