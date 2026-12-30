//! Tasks on the IPC: `StartTask`, `ListTasks` and `SetTaskStatus`.
//!
//! A task is the container around work a bot already hands to threads (issue
//! #47, ADR 0022). It is pure data: no method here starts, drives or supervises
//! anything — `StartTask` starts an ordinary thread through the same machinery
//! `SpawnBotThread` uses ([`super::bot_threads`]), and records which piece of
//! work that thread belongs to.
//!
//! The gate is the bot conversation's, the same one threads and automations use:
//! an agent caller works as **the bot whose conversation it is running in** (the
//! engine's own reading, never the caller's assertion), so a bot cannot start
//! tasks as another bot, read another bot's, or move another bot's status. A
//! child thread is not the bot's conversation, so it starts no tasks of its own
//! — the task's threads work; the conversation holds the container.
//!
//! The write order is chosen for what a crash leaves: the thread row is written
//! first (that is what the supervisor sends, so the work runs), then the
//! workflow run when one is attached, then the task row that links them. A crash
//! in the window leaves a thread that works and is simply not grouped yet; the
//! alternative — the container first — would leave a task that can never run.

use chrono::Utc;
use serde_json::json;
use zeron_proto::task::{Task, TaskIssue, TaskStatus, TaskThread};
use zeron_rpc::{RpcError, RpcReply};

use crate::tasks::{self, NewTask, TaskStore};
use crate::workflows::{NewRun, WorkflowRun};

use super::EngineRpc;

impl EngineRpc {
    /// `StartTask {botId?, parentChatId?, title, brief, workflow?, criteria?,
    /// project?, worktree?, subbot?, issue?}` → `{task, thread, run}`.
    ///
    /// Starts one thread with the brief and writes the task that holds it, in
    /// one call: a task without its thread is a note, and a thread without its
    /// task is work nobody grouped. When `workflow` is named, the run is opened
    /// with the task's id and the criteria are frozen — for the task and for the
    /// run — so the stages and the agreed goal belong to this piece of work from
    /// its first moment. A workflow this bot does not offer — its own
    /// `workflows/*.yaml` or the bundled one (ADR 0030) — and a workflow task
    /// with no criteria, are refused before any work exists.
    ///
    /// `worktree` names an existing checkout of the project the task's thread
    /// should work in — a follow-up on the branch an earlier task left — rather
    /// than cutting a fresh one (issue #357). It is verified against the
    /// repository's own worktree list by [`super::bot_threads`], the same gate
    /// `SpawnBotThread` uses.
    pub(super) async fn start_task(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            title: String,
            brief: String,
            #[serde(default)]
            workflow: Option<String>,
            /// The named route the task's run walks (issue #419): `feature`,
            /// `tiny`, `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`,
            /// `prototype`, `spec`, `eval`, `visual-parity`.
            /// Omitted is the template's own default route.
            #[serde(default)]
            path: Option<String>,
            /// The start node the starter names directly (issue #1206): the
            /// stage the run begins in. Omitted is the path's entry (or the
            /// template's own entry). A name the template does not declare is
            /// refused by name before any thread starts.
            #[serde(default, alias = "startNode", alias = "entry")]
            start: Option<String>,
            #[serde(default)]
            criteria: Option<Vec<String>>,
            /// The GitHub issue this task is linked to up front (issue #861):
            /// its URL or `owner/repo#N`. A workflow's `publish-issue` fills it
            /// when this is absent.
            #[serde(default)]
            issue: Option<String>,
            #[serde(default)]
            project: Option<String>,
            /// An existing worktree of that project to work in instead of a
            /// fresh `zeron/<name>` one (issue #357): the checkout an earlier
            /// thread of this work ended up in. Verified against the
            /// repository's own worktree list.
            #[serde(default)]
            worktree: Option<String>,
            // Gone with issue #243 (`SpawnBotThread` takes no model either): a
            // caller that still names one is refused, not quietly overridden.
            #[serde(default)]
            model: Option<String>,
            #[serde(default, alias = "chatId")]
            parent_chat_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        if p.model
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty())
        {
            return Err(RpcError::BadParams(
                "a task's thread no longer names a model: it runs the subbot it is started as, \
                 so set that subbot's model (ConfigureSubbot) and name the subbot"
                    .into(),
            ));
        }
        if p.title.trim().is_empty() {
            return Err(RpcError::BadParams(
                "a task needs a title: one line saying what the work is".into(),
            ));
        }
        // An agent starts a task as the bot whose conversation it is running in,
        // and the task belongs to that conversation. The app names the bot
        // itself, as it does for every other bot call.
        if let Some(calling) = super::bot_threads::calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            p.bot_id = Some(bot);
            p.parent_chat_id = Some(calling);
        }
        let Some(store) = self.doc_host.tasks() else {
            return Err(RpcError::Failed("the task ledger is not wired here".into()));
        };
        let linked_issue = match p
            .issue
            .as_deref()
            .map(str::trim)
            .filter(|issue| !issue.is_empty())
        {
            Some(raw) => Some(TaskIssue::parse(raw).map_err(RpcError::BadParams)?),
            None => None,
        };
        let (bot, parent) = self.thread_owner(p.bot_id, p.parent_chat_id)?;
        let task_id = format!("task-{}", crate::new_id());
        let mut new = NewTask {
            task_id: task_id.clone(),
            bot_id: bot.id.clone(),
            parent_chat_id: parent.id.clone(),
            parent_turn_id: None,
            title: p.title,
            workflow: p.workflow,
            path: p.path,
            start: p.start,
            criteria: p.criteria.unwrap_or_default(),
            issue: linked_issue,
            threads: Vec::new(),
            workflow_run_id: None,
        };
        // Validated before anything is written: no thread is started for a task
        // the ledger would refuse. The templates are this bot's own (issue
        // #145), so a workflow the bot wrote is as good as the bundled one.
        let templates =
            crate::workflows::TemplateLibrary::for_bot(&bot, &self.bot_store().home(&bot.id));
        let prepared = tasks::prepare(&new, &templates).map_err(RpcError::Failed)?;
        // Who does the work (ADR 0046 §5, issues #241, #310, #365 and #641):
        // the subbot this bot's binding puts on the entry stage's role
        // (`implementer` for the bundled workflow), else the bot itself. A
        // plain task names no workflow and so no role, and runs as it did.
        let entry_role = prepared.template.as_ref().and_then(|template| {
            let entry = prepared
                .start
                .as_deref()
                .and_then(|stage| template.stage_name(stage))
                .or_else(|| {
                    prepared
                        .path
                        .as_deref()
                        .and_then(|path| template.entry_of(Some(path)))
                })
                .unwrap_or(&template.entry);
            template.role_of(entry)
        }).map(str::to_string);
        // Resolved through the one chain (issue #387, issue #641): this bot's
        // own binding → the bot's thread model, with the acting subbot resolved
        // on its own axis first. The account's shared binding is only a birth
        // seed now, never a live layer. The resolved model travels to the
        // thread's row, and the thread runs as the subbot that chain named.
        let mut implements_model: Option<zeron_proto::BotBinding> = None;
        let mut implements_note: Option<String> = None;
        let implements = match entry_role.as_deref() {
            Some(role) => {
                let rows = self
                    .workspace
                    .read_subbots()
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let bindings = self
                    .workspace
                    .read_role_bindings()
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let resolved = crate::subbots::resolve_role(&rows, &bindings, &bot, role, None)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                implements_note = Some(resolved.explanation(role));
                implements_model = Some(resolved.binding);
                resolved.subbot
            }
            None => None,
        };
        // The work: an ordinary thread, written down durably, sent by its
        // supervisor. The task adopts it below.
        let mut thread = self
            .start_thread(
                &bot,
                &parent,
                p.brief.clone(),
                Some(prepared.title.clone()),
                p.project,
                // A task's thread is placed where its spawn says (issue #90);
                // a task names no device, so it is the parent's, as before.
                None,
                // The role's subbot, when the workflow's entry stage names one
                // this bot fills; the bot's own worker otherwise.
                implements.map(|subbot| subbot.id),
                // An existing worktree the caller named (issue #357): a
                // follow-up task on the work already in progress, rather than
                // a second checkout of the same branch.
                p.worktree,
                // A task's thread reports to the bot that started it; it is not
                // a mention's thread.
                None,
                // A workflow task appends its run's entry stage brief after the
                // run exists, so hold the first send until then (issue #823).
                prepared.workflow.is_some(),
            )
            .await?;
        // The thread runs on the model the role resolved to — this bot's
        // override, the account's default, or its thread model — so its row
        // says what the run uses rather than what a subbot would have chosen
        // (issue #387). The resolution is kept as the thread's own line.
        if let Some(binding) = implements_model.as_ref()
            && let Some(threads) = self.doc_host.bot_threads()
        {
            threads.update_thread(&thread.thread_id, |row| {
                row.harness = binding.harness;
                row.model = binding.model.clone();
                row.reasoning = binding.reasoning;
            });
            if let Some(row) = threads.of_child(&thread.child_chat_id) {
                thread = row;
            }
        }
        if let Some(note) = implements_note {
            tracing::info!(task = %task_id, %note, "the task's entry role resolved");
        }
        // The machine layer, when the task walks a workflow: one run, whose task
        // id is this task's. Its entry stage's forge steps run at birth (issue
        // #362), so an issue the run files or adopts can be linked on the task
        // (issue #861). A failure here releases the held thread row rather than
        // leaving it unsent.
        let started = async {
            match prepared.workflow {
                Some(ref workflow) => {
                    let workflows = self.doc_host.workflows().ok_or_else(|| {
                        RpcError::Failed("the workflow ledger is not wired here".into())
                    })?;
                    let template = prepared.template.as_ref().ok_or_else(|| {
                        RpcError::Failed("the workflow template is missing".into())
                    })?;
                    // The thread's own folder (issue #297): a task's thread is
                    // placed where its spawn says, and its run works there — the
                    // thread row is the only place that says where.
                    let raw_cwd = self
                        .workspace
                        .chat(&thread.child_chat_id)
                        .ok()
                        .flatten()
                        .and_then(|row| row.cwd);
                    // Persist the host-absolute folder, never the stored `~`
                    // spelling (issue #1004).
                    let cwd = self.resolved_cwd_string(raw_cwd.as_deref()).map_err(|reason| {
                        RpcError::Failed(format!(
                            "the run's working folder could not be resolved: {reason}"
                        ))
                    })?;
                    let note = format!("started as task `{}`", prepared.title);
                    let new_run = NewRun {
                        task_id: task_id.clone(),
                        chat_id: Some(thread.child_chat_id.clone()),
                        cwd,
                        workflow: workflow.clone(),
                        path: prepared.path.clone(),
                        start: prepared.start.clone(),
                        template: prepared.template.clone(),
                        criteria: prepared.criteria.clone(),
                        note: Some(note.clone()),
                    };
                    let publications = Box::pin(self.publish_start(
                        template,
                        &new_run,
                        Some(note.as_str()),
                    ))
                    .await?;
                    let now = Utc::now();
                    let run = workflows.start(new_run, now).map_err(RpcError::Failed)?;
                    let run = if publications.is_empty() {
                        run
                    } else {
                        workflows
                            .record_publications(&run.id, publications, now)
                            .map_err(RpcError::Failed)?
                    };
                    Ok::<Option<WorkflowRun>, RpcError>(Some(run))
                }
                None => Ok(None),
            }
        }
        .await;
        let run = match started {
            Ok(run) => run,
            Err(error) => {
                if let Some(threads) = self.doc_host.bot_threads() {
                    threads.release(&thread.thread_id);
                }
                return Err(error);
            }
        };
        // The host may have cut the thread's worktree before the row above was
        // read (a spawn the supervisor drained at once). Take that folder, so
        // the ledger names where the work happens rather than the clone it was
        // cut from. The drain stamps the same path in the other write order
        // (doc_host, ADR 0060, issue #317).
        let run = run.map(|run| {
            let row_cwd = self
                .workspace
                .chat(&thread.child_chat_id)
                .ok()
                .flatten()
                .and_then(|row| row.cwd);
            let in_worktree = row_cwd.as_deref().is_some_and(|cwd| {
                run.cwd.as_deref() != Some(cwd)
                    && crate::workspace_host::linked_worktree_root(std::path::Path::new(cwd))
                        .is_some()
            });
            if !in_worktree {
                return run;
            }
            let cwd = row_cwd.expect("in_worktree checked the row's cwd");
            match self
                .doc_host
                .workflows()
                .map(|store| store.set_cwd(&run.id, &cwd, Utc::now()))
            {
                Some(Ok(stamped)) => stamped,
                Some(Err(err)) => {
                    tracing::warn!(run = %run.id, error = %err, "workflow run cwd stamp failed");
                    run
                }
                None => run,
            }
        });
        // The entry stage's brief travels with the task's thread: the parent's
        // brief says what the work is, while the stage brief says what this
        // stage owes and how to hand it over (issue #823). It is computed from
        // the run, so it is appended here after the run exists — before the
        // thread row is returned, and the supervisor's send reads this row.
        if let Some(run) = run.as_ref() {
            let stage = crate::rpc::workflows::entry_stage_brief(run);
            let brief = format!("{}\n\n{}", p.brief.trim(), stage);
            if let Some(threads) = self.doc_host.bot_threads() {
                threads.update_thread(&thread.thread_id, |row| {
                    row.brief = brief.clone();
                });
            }
            thread.brief = brief;
        }
        // The row now carries everything its first turn needs: let the
        // supervisor send it.
        if let Some(threads) = self.doc_host.bot_threads() {
            threads.release(&thread.thread_id);
        }
        // A workflow that declares forge publish steps is starting without a
        // project in a folder that is not a GitHub checkout (issue #991): say
        // so in the reply, without refusing a legitimate local run.
        let warning = match run.as_ref() {
            Some(run) => {
                self.publish_setup_warning(
                    prepared.template.as_ref(),
                    thread.workspace.is_some(),
                    run.cwd.as_deref(),
                )
                .await
            }
            None => None,
        };
        // The container: both the thread and (when it walks one) the run.
        new.title = prepared.title;
        new.workflow = prepared.workflow;
        new.criteria = prepared.criteria;
        new.parent_turn_id = Some(thread.parent_turn_id.clone());
        new.threads = vec![TaskThread {
            thread_id: thread.thread_id.clone(),
            chat_id: thread.child_chat_id.clone(),
            added_at: Utc::now(),
        }];
        new.workflow_run_id = run.as_ref().map(|run| run.id.clone());
        // A workflow's `publish-issue` filed or adopted the task's issue at the
        // run's birth (issue #362): link it unless the caller named one
        // explicitly (issue #861: an explicit link is never overwritten).
        if new.issue.is_none() {
            new.issue = run
                .as_ref()
                .and_then(|run| run.published_issue())
                .and_then(|row| row.url.as_deref())
                .and_then(|url| TaskIssue::parse(url).ok());
        }
        // The per-task cap as this bot resolves it (issue #406): its own
        // override, else this device's, else the constant — and the refusal
        // names that number.
        let limits = self.resolved_thread_limits(&bot);
        let task = store
            .create(new, &templates, limits.max_per_task as usize, Utc::now())
            .map_err(RpcError::Failed)?;
        // An entry stage that is judged (development's `triage` gate, issue
        // #810) opens its review once the task row exists, so the reviewer
        // thread joins the task beside the implementer and reads the run's
        // checkout. The entry review waits for the drain to stamp the thread's
        // worktree on the run before building the reviewer (issue #959).
        let run = match run {
            Some(run) => Some(match self.doc_host.workflows() {
                Some(store) => self.open_entry_review(&store, &run).await,
                None => run,
            }),
            None => None,
        };
        let task = store.get(&task.task_id).unwrap_or(task);
        tracing::info!(task = %task.task_id, bot = %task.bot_id, thread = %thread.thread_id,
            workflow = task.workflow.as_deref().unwrap_or("none"),
            "a task was started");
        let mut reply = json!({
            "task": self.task_view(&task),
            "thread": thread,
            "run": run.as_ref().map(|run| self.workflow_view(run)),
        });
        if let Some(warning) = warning {
            reply["warning"] = json!(warning);
        }
        RpcReply::value(&reply)
    }

    /// `ListTasks {botId?, chatId?, open?}` → `{tasks}`, newest first: what a
    /// sidepane draws per bot — a workflow task carries its stage, a plain one
    /// its status.
    pub(super) fn list_tasks(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            /// Only the tasks still owed (open, in progress, waiting).
            #[serde(default)]
            open: bool,
        }
        let Some(store) = self.doc_host.tasks() else {
            return RpcReply::value(&json!({ "tasks": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads its own bot's tasks, whatever it named.
        if let Some(calling) = super::bot_threads::calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            p.bot_id = Some(bot);
            p.chat_id = None;
        }
        let listed: Vec<Task> = match (p.chat_id.as_deref(), p.bot_id.as_deref()) {
            (Some(chat_id), _) => store.of_parent(chat_id, p.open),
            (None, Some(bot_id)) => store.of_bot(bot_id, p.open),
            (None, None) => {
                let mut all = store.all();
                if p.open {
                    all.retain(Task::is_open);
                }
                all.sort_by_key(|task| std::cmp::Reverse(task.created_at));
                all
            }
        };
        let tasks: Vec<serde_json::Value> =
            listed.iter().map(|task| self.task_view(task)).collect();
        RpcReply::value(&json!({ "tasks": tasks }))
    }

    /// `SetTaskStatus {task, status}` → `{task}`: move the container along
    /// (`open`, `inProgress`, `waitingUser`, `done`, `cancelled`).
    ///
    /// Closing keeps the work: the row keeps every thread it held, and the
    /// threads (and their chats) are untouched. A closed task does not move
    /// again — reopened work is a new task, because a status that flips back and
    /// forth answers nothing.
    pub(super) fn set_task_status(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            task: String,
            status: String,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.task_store()?;
        // An agent moves only its own bot's tasks — resolved inside that bot's
        // rows, so a title another bot also uses is unambiguous, and a task of
        // another bot is "no such task" rather than a row it cannot touch.
        let calling = super::bot_threads::calling_chat();
        let scope = match &calling {
            Some(chat) => Some(self.bot_conversation(chat)?),
            None => None,
        };
        let task = store
            .resolve(&p.task, scope.as_deref())
            .map_err(RpcError::Failed)?;
        let status = TaskStatus::parse(&p.status).ok_or_else(|| {
            RpcError::BadParams(format!(
                "`{}` is not a task status: use open, inProgress, waitingUser, done or cancelled",
                p.status.trim()
            ))
        })?;
        let moved = store
            .set_status(&task.task_id, status, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(task = %moved.task_id, status = moved.status.as_str(),
            "a task's status moved");
        // Closing the task ends the run's wait for a person and its pending
        // workflow cards (issue #1041): the run keeps its history and position,
        // but a closed task's card must not stay answerable.
        if moved.status.is_closed()
            && let Some(workflows) = self.doc_host.workflows()
        {
            let run = moved
                .workflow_run_id
                .as_deref()
                .and_then(|id| workflows.get(id))
                .or_else(|| workflows.of_task(&moved.task_id));
            if let Some(run) = run {
                if let Err(error) = workflows.clear_attention(&run.id, Utc::now()) {
                    tracing::warn!(run = %run.id, task = %moved.task_id, %error,
                        "a closed task's workflow attention was not cleared");
                }
                self.doc_host
                    .cancel_workflow_input_requests(&run.id, zeron_proto::InputActor::system());
            }
        }
        RpcReply::value(&json!({ "task": self.task_view(&moved) }))
    }

    /// `SetTaskIssue {task, issue?}` → `{task}`: link, replace or clear a
    /// task's GitHub issue (issue #861). `issue` is a GitHub issue URL or
    /// `owner/repo#N`; absent/empty clears the link. An agent changes only its
    /// own bot's tasks.
    pub(super) fn set_task_issue(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            task: String,
            #[serde(default)]
            issue: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.task_store()?;
        let calling = super::bot_threads::calling_chat();
        let scope = match &calling {
            Some(chat) => Some(self.bot_conversation(chat)?),
            None => None,
        };
        let task = store
            .resolve(&p.task, scope.as_deref())
            .map_err(RpcError::Failed)?;
        let issue = match p
            .issue
            .as_deref()
            .map(str::trim)
            .filter(|issue| !issue.is_empty())
        {
            Some(raw) => Some(TaskIssue::parse(raw).map_err(RpcError::BadParams)?),
            None => None,
        };
        let moved = store
            .set_issue(&task.task_id, issue, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(task = %moved.task_id, issue = ?moved.issue.as_ref().map(|i| &i.url),
            "a task's issue moved");
        RpcReply::value(&json!({ "task": self.task_view(&moved) }))
    }

    pub(super) fn task_store(&self) -> Result<TaskStore, RpcError> {
        self.doc_host
            .tasks()
            .ok_or_else(|| RpcError::Failed("the task ledger is not wired here".into()))
    }

    /// The task as a caller reads it: its row, whether it is still owed, and —
    /// when it walks a workflow — its stage, the run itself, and where the run
    /// is (`null` for a plain task).
    pub(super) fn task_view(&self, task: &Task) -> serde_json::Value {
        let mut value = serde_json::to_value(task).unwrap_or_default();
        let run = task
            .workflow_run_id
            .as_deref()
            .and_then(|id| self.doc_host.workflows().and_then(|store| store.get(id)));
        let object = value.as_object_mut().expect("a task is an object");
        object.insert("open".into(), task.is_open().into());
        object.insert(
            "stage".into(),
            run.as_ref()
                .map(|run| serde_json::Value::from(run.stage.clone()))
                .unwrap_or(serde_json::Value::Null),
        );
        object.insert(
            "run".into(),
            run.as_ref()
                .map(|run| self.workflow_view(run))
                .unwrap_or(serde_json::Value::Null),
        );
        value
    }
}
