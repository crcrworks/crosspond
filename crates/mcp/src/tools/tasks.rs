//! The bot's own tasks: `start_task` (open one unit of work with its thread),
//! `tasks` (what it holds) and `update_task` (move its status).
//!
//! A task is the container around work a bot already hands to threads (issue
//! #47, ADR 0022): the user-visible unit of work, which the sidepane lists per
//! bot. It is **pure data** — nothing here runs anything, and execution stays
//! exactly two things, a bot and a chat; the thread `start_task` starts is an
//! ordinary thread (`create_thread`'s machinery, the same limits, the same
//! `[result for …]` return).
//!
//! Two shapes matter to a bot choosing:
//!
//! - **A plain task has no workflow.** Simple research, a one-off
//!   investigation: start it, the thread finishes, close it `done`.
//! - **A workflow task freezes its acceptance criteria at the start.** Naming a
//!   `workflow` (`development`: implement → review → fix loop → merge-proposal →
//!   merge → done) requires the criteria, and the engine freezes them with the task: the
//!   goal agreed before the work started cannot quietly get easier. The task's
//!   thread walks the stages with `workflow_state` / `advance`.
//!
//! These tools are offered only in a bot's own conversation, never in a thread
//! it started: the conversation holds the container, and the thread does the
//! work.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const START_TASK: &str = "start_task";
pub(super) const TASKS: &str = "tasks";
pub(super) const UPDATE_TASK: &str = "update_task";

#[derive(Deserialize)]
pub(super) struct StartTaskArgs {
    /// What this unit of work is, in one line: the header the person sees.
    title: String,
    /// The whole task for the thread that does it (the same discipline
    /// `create_thread` asks for). `text` and `prompt` are accepted as aliases
    /// for the same reason `create_thread` takes them (issue #570).
    #[serde(alias = "text", alias = "prompt")]
    brief: String,
    /// `development` to walk a procedure, omitted for a plain task.
    workflow: Option<String>,
    /// The named route the run walks (`feature`, `tiny`, `bug-fix`, `perf`,
    /// `why`, `refactoring`, `swarm-race`, `prototype`, `spec`, `eval`,
    /// `visual-parity`), when the workflow declares paths
    /// (issue #419).
    path: Option<String>,
    /// The start node the starter names directly (issue #1206): the stage the
    /// run begins in (`implement`, `reproduce`, `observe`, …). Omitted is the
    /// path's entry or the template's own entry. A name the template does not
    /// declare is refused by name before any thread starts.
    #[serde(alias = "startNode", alias = "entry")]
    start: Option<String>,
    /// Required with a workflow: the acceptance criteria, frozen at the start.
    criteria: Option<Vec<String>>,
    /// The GitHub issue this task is linked to (issue #861): its URL
    /// (`https://github.com/owner/repo/issues/N`) or `owner/repo#N`.
    issue: Option<String>,
    /// One of the bot's linked projects (id, unique id prefix, or its name).
    project: Option<String>,
    /// An existing worktree of that project to work in, instead of cutting a
    /// fresh `zeron/<name>` one (issue #357): the `cwd` the earlier thread on
    /// this work reported, so a follow-up task continues on the branch that
    /// exists. The engine verifies it against the repository's own worktree
    /// list and refuses by name.
    worktree: Option<String>,
    /// Not offered in the schema and not used: the task's thread runs the
    /// subbot it is started as, so its model is that subbot's configuration
    /// (ADR 0054). Kept here so a caller that still names one reaches the
    /// engine's refusal by name instead of being dropped by serde.
    model: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct TasksArgs {
    /// One task's id, a unique id prefix, or its exact title (omit for all).
    task: Option<String>,
    /// Only the tasks still owed (open, in progress, waiting on the person).
    open: Option<bool>,
}

#[derive(Deserialize)]
pub(super) struct UpdateTaskArgs {
    /// The task: its id, a unique id prefix, or its exact title.
    task: String,
    /// `open`, `inProgress`, `waitingUser`, `done` or `cancelled`. Omit when
    /// only linking or clearing the task's issue.
    status: Option<String>,
    /// The GitHub issue to link (`https://github.com/owner/repo/issues/N` or
    /// `owner/repo#N`), or an empty string to clear it (issue #861). Omit to
    /// leave the link unchanged.
    issue: Option<String>,
}

impl Tools {
    /// Open one unit of work: a durable task with the thread doing it.
    pub(super) async fn start_task(&self, args: StartTaskArgs) -> anyhow::Result<Value> {
        let title = args.title.trim();
        anyhow::ensure!(
            !title.is_empty(),
            "a task needs a title: one line saying what the work is"
        );
        anyhow::ensure!(
            !args.brief.trim().is_empty(),
            "a task starts its thread: give it the brief — what to achieve, and how the thread will know it is done"
        );
        if args.workflow.is_some() {
            anyhow::ensure!(
                args.criteria
                    .as_ref()
                    .is_some_and(|criteria| criteria.iter().any(|c| !c.trim().is_empty())),
                "a task with a workflow needs its acceptance criteria: what makes this done, one item each — the engine freezes them with the task"
            );
        }
        let reply = self
            .zeron
            .call(
                methods::START_TASK,
                json!({
                    "title": title,
                    "brief": args.brief.trim(),
                    "workflow": args.workflow,
                    "path": args.path,
                    "start": args.start,
                    "criteria": args.criteria,
                    "issue": args.issue,
                    "project": args.project,
                    "worktree": args.worktree,
                    "model": args.model,
                }),
            )
            .await?;
        let task = reply.get("task").cloned().unwrap_or(Value::Null);
        let note = if task.get("workflow").is_some_and(|w| !w.is_null()) {
            "Started: the task and its thread, with the criteria frozen. The thread walks the workflow's stages itself (`workflow_state`, `advance`); its result comes back to this conversation as a `[result for …]` turn. Do not poll — end your turn, and close the task (`update_task`) when the work is done."
        } else {
            "Started: the task and its thread. Its result comes back to this conversation as a `[result for …]` turn, so end your turn when you have nothing else to do (do not poll). Close the task with `update_task` — `done` or `cancelled` — when it is settled; closing keeps its threads."
        };
        let mut result = json!({
            "task": task,
            "thread": reply.get("thread").cloned().unwrap_or(Value::Null),
            "run": reply.get("run").cloned().unwrap_or(Value::Null),
            "note": note,
        });
        if let Some(warning) = reply.get("warning").filter(|warning| !warning.is_null()) {
            result["warning"] = warning.clone();
        }
        Ok(result)
    }

    /// The tasks this bot holds, newest first: the sidepane's list, as the bot
    /// reads it — status for every one, and the stage of a workflow task.
    pub(super) async fn list_tasks(&self, args: TasksArgs) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(methods::LIST_TASKS, json!({ "open": args.open.unwrap_or(false) }))
            .await?;
        let mut tasks = reply["tasks"].as_array().cloned().unwrap_or_default();
        if let Some(named) = args.task.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            tasks.retain(|task| {
                let id = task["taskId"].as_str().unwrap_or_default();
                let title = task["title"].as_str().unwrap_or_default();
                id == named || id.starts_with(named) || title.eq_ignore_ascii_case(named)
            });
            anyhow::ensure!(!tasks.is_empty(), "no task {named:?} of yours");
        }
        Ok(json!({
            "tasks": tasks,
            "note": "Each task: its id, title, status, the threads doing it, and — for a workflow task — its stage and run. A closed task (`done`/`cancelled`) keeps its threads; it does not move again, so reopened work is a new task.",
        }))
    }

    /// Move a task's status and/or its GitHub issue link; `done` and
    /// `cancelled` close it.
    pub(super) async fn move_task(&self, args: UpdateTaskArgs) -> anyhow::Result<Value> {
        let task = args.task.trim();
        anyhow::ensure!(!task.is_empty(), "name the task: its id, or its title");
        anyhow::ensure!(
            args.status.is_some() || args.issue.is_some(),
            "say what changes: a status (open, inProgress, waitingUser, done, cancelled) or an issue"
        );
        let mut changed: Option<Value> = None;
        if let Some(raw) = args.status.as_deref() {
            let status = raw.trim();
            anyhow::ensure!(
                !status.is_empty(),
                "say the status it moves to: open, inProgress, waitingUser, done or cancelled"
            );
            let reply = self
                .zeron
                .call(
                    methods::SET_TASK_STATUS,
                    json!({ "task": task, "status": status }),
                )
                .await?;
            changed = Some(reply.get("task").cloned().unwrap_or(reply));
        }
        if let Some(raw) = args.issue.as_deref() {
            let issue = raw.trim();
            // (An empty string clears the link; absent leaves it alone.)
            let reply = self
                .zeron
                .call(
                    methods::SET_TASK_ISSUE,
                    json!({ "task": task, "issue": issue }),
                )
                .await?;
            changed = Some(reply.get("task").cloned().unwrap_or(reply));
        }
        Ok(json!({
            "task": changed.unwrap_or(Value::Null),
            "note": "Recorded in the ledger. A status of `done` or `cancelled` closes the task and keeps its threads; a closed task does not move again.",
        }))
    }
}
