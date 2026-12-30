//! Workflows on the IPC: the thin machine layer under a skill-driven procedure
//! (issue #46, ADR 0021).
//!
//! Behaviour is the procedure file's (`crates/engine/workflows/development.md`,
//! seeded into a bot's home as `workflows/development.md` — issue #420); the
//! engine keeps the position — the stage, the loop counts, and the acceptance
//! criteria frozen at the start — in `workflows.json`, and the template declares
//! its transitions as data. The engine takes those steps itself (issue #301):
//! a stage's declared deliverables landing is what moves the run, and a judged
//! stage's reviewer is opened and briefed by the engine. The bot's context holds
//! the work; the orchestration is not its turn.
//!
//! The gate is the chat's own: an agent caller works as **the chat it is running
//! in**, and every read and write is scoped to that chat's runs, so one session
//! can neither read nor move another task's position. Threads own the work
//! (ADR 0020), so a bot's thread is where a task's run lives and is walked; the
//! conversation starts and walks its own only for the work it does itself. The
//! app and a peer device name the chat or the task themselves, which is how a
//! sidepane asks "what is this task in".
//!
//! Writes are validated by the ledger (`crate::workflows`), not by the caller: a
//! stage the workflow does not declare, a move out of a finished run, a move onto
//! the stage it is already in, and a second write of frozen criteria are refused
//! by name. Reading is free.

use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use serde_json::json;
use zeron_proto::bot_thread::{BotThread, BotThreadStatus, BotThreadWorkspace};
use zeron_proto::task::TaskThread;
use zeron_proto::workflow::{
    ChildOutcome, ChildStatus, Integration, JoinRule, MERGE_RECEIPT, PublicationStep,
    PublishAvailability, PublishDeclaration, PublishRetry, PublishStep, REVIEWER_ROLE, WaitKind,
    WaitSubject, Verdict, WorkflowChild, WorkflowFanOut, WorkflowPublication, WorkflowRun,
    WorkflowScore, WorkflowTemplate, WorkflowThread, WorkflowWait,
};
use zeron_rpc::{RpcError, RpcReply};

use crate::workflow_publish::{
    LocalIntegrationRequest, PublishFailure, PublishReceipt, PublishRequest, PublishRetryPolicy,
};

use crate::workflows::{
    self, NewChildSlot, NewRun, NewWait, TemplateLibrary, TransitionOn, WorkflowStore,
};

use super::EngineRpc;

/// What leaving a stage's publication gate did (issue #911): either every
/// declared step landed and the caller may move the run, or a rate-limited
/// `publish-pr` parked a durable retry wait and the move must wait for it.
enum PublishGate {
    Cleared,
    Parked { wait: WorkflowWait },
}

/// What parking a rate-limited publication did: either a retry wait was
/// recorded/rescheduled, or the failure stays an immediate refusal with its
/// ledger row handed back for the caller to record.
enum ParkOutcome {
    Parked { wait: WorkflowWait },
    NotParked(WorkflowPublication),
}

impl EngineRpc {
    /// `StartWorkflow {task?, chatId?, workflow?, criteria?, note?}` → the run.
    ///
    /// The run's **entry** stage may declare forge steps too (issue #362): an
    /// issue is filed when the task starts, not when a stage is left, so the
    /// steps the entry stage declares run here — before the run is written. A
    /// step the forge refuses refuses the start (the run is not opened, and the
    /// refusal names it), and `on_unavailable: skip` records the omission as a
    /// `publications` row on the new run and starts it anyway (ADR 0061).
    pub(super) async fn start_workflow(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            workflow: Option<String>,
            /// The named route the run walks (issue #419): `feature`, `tiny`,
            /// `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`,
            /// `prototype`, `spec`, `eval`, `visual-parity`. Omitted is
            /// the template's own default route; a name it does not declare is
            /// refused by name.
            #[serde(default)]
            path: Option<String>,
            /// The start node the starter names directly (issue #1206): the
            /// stage the run begins in. Omitted is the path's entry (or the
            /// template's own entry). A name the template does not declare is
            /// refused by name.
            #[serde(default, alias = "startNode", alias = "entry")]
            start: Option<String>,
            #[serde(default)]
            criteria: Option<Vec<String>>,
            #[serde(default)]
            note: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        // An agent walks its own chat's task: the chat is not the caller's to
        // choose, and an unnamed task is that chat.
        if let Some(calling) = super::bot_threads::calling_chat() {
            if let Some(store) = self.doc_host.workflows()
                && let Some(reviewed) = store.of_review(&calling)
            {
                return Err(RpcError::Failed(format!(
                    "this is run {}'s review thread: it starts no run of its own — read the run \
                     with `workflow_state`, read the evidence, and record the verdict you reach",
                    reviewed.id
                )));
            }
            if self
                .doc_host
                .workflows()
                .is_some_and(|store| store.child_of_chat(&calling).is_some())
            {
                return Err(RpcError::Failed(
                    "a fan-out child starts no run: it does the one brief it was built for and \
                     reports it with `workflow_child_report`"
                        .into(),
                ));
            }
            p.chat_id = Some(calling);
        }
        let store = self.workflow_store()?;
        // Read before `p.chat_id` is moved into the run. Resolve it now so a
        // home-relative `~` cwd is never persisted on the run (issue #1004).
        let raw_cwd = self.starting_cwd(p.chat_id.as_deref());
        let run_cwd = self.resolved_cwd_string(raw_cwd.as_deref()).map_err(|reason| {
            RpcError::Failed(format!(
                "the run's working folder could not be resolved: {reason}"
            ))
        })?;
        let has_project = p
            .chat_id
            .as_deref()
            .and_then(|chat| self.workspace.chat(chat).ok().flatten())
            .is_some_and(|row| row.space_id.is_some());
        let task_id = match p
            .task
            .as_deref()
            .map(str::trim)
            .filter(|task| !task.is_empty())
        {
            Some(task) => task.to_string(),
            None => match p.chat_id.as_deref() {
                Some(chat) => WorkflowRun::task_of(chat),
                None => {
                    return Err(RpcError::BadParams(
                        "a workflow run needs a task: the task id, or the chatId walking it".into(),
                    ));
                }
            },
        };
        // The template is resolved here, once, and frozen into the run: the
        // bot's own YAML if it wrote one under that id, the bundled one
        // otherwise (issue #145).
        let library = self.template_library(p.chat_id.as_deref());
        let named = p.workflow.as_deref().map(str::trim).unwrap_or_default();
        let template = if named.is_empty() {
            library
                .get(workflows::DEFAULT_WORKFLOW)
                .map(|entry| entry.template.clone())
                .ok_or_else(|| RpcError::Failed(library.unknown(workflows::DEFAULT_WORKFLOW)))?
        } else {
            library
                .get(named)
                .map(|entry| entry.template.clone())
                .ok_or_else(|| RpcError::Failed(library.unknown(named)))?
        };
        // Validate a directly named start stage before any forge step runs
        // (issue #1206): an unknown start must not file or adopt an issue before
        // the ledger refuses it.
        if let Some(named) = p
            .start
            .as_deref()
            .map(str::trim)
            .filter(|named| !named.is_empty())
            && template.stage_name(named).is_none()
        {
            return Err(RpcError::Failed(format!(
                "`{named}` is not a stage of the {} workflow: use {}",
                template.id,
                template.stages.join(", ")
            )));
        }
        // What the entry stage declares runs before the run exists: the task's
        // issue is filed from the words it is about to be started with, so a
        // start the forge refuses leaves no half-open run behind.
        let start_note = p.note.clone();
        let started = NewRun {
            task_id,
            chat_id: p.chat_id,
            // Where this run works is the turn's own working directory
            // (issue #297), not the chat row's: a bot's conversation row
            // is its home, and the run usually works elsewhere. The
            // row is the fallback for a caller with no live turn (the
            // app, a peer device), and the only truth a projectless
            // chat has.
            cwd: run_cwd,
            workflow: p.workflow.unwrap_or_default(),
            path: p.path,
            start: p.start,
            template: Some(template.clone()),
            criteria: p.criteria.unwrap_or_default(),
            note: p.note,
        };
        let publications =
            Box::pin(self.publish_start(&template, &started, start_note.as_deref())).await?;
        let run = store.start(started, Utc::now()).map_err(RpcError::Failed)?;
        let run = if publications.is_empty() {
            run
        } else {
            store
                .record_publications(&run.id, publications, Utc::now())
                .map_err(RpcError::Failed)?
        };
        // A task already in the ledger follows the issue the run filed or
        // adopted (issue #861): fill it only when no issue is linked, so an
        // explicit link is never overwritten.
        if let Some(issue) = run
            .published_issue()
            .and_then(|row| row.url.as_deref())
            .and_then(|url| zeron_proto::task::TaskIssue::parse(url).ok())
            && let Some(tasks) = self.doc_host.tasks()
            && let Err(error) = tasks.record_issue(&run.task_id, issue, Utc::now())
        {
            tracing::warn!(run = %run.id, %error, "the task's issue could not be recorded");
        }
        // An entry stage that is judged (development's `triage` gate, issue
        // #810) opens its review as soon as the run exists: the gate is the
        // first thing a run needs, not something the work chat has to ask for.
        let run = self.open_entry_review(&store, &run).await;
        tracing::info!(run = %run.id, task = %run.task_id, workflow = %run.workflow,
            stage = %run.stage, "a workflow run was started");
        let warning = self
            .publish_setup_warning(Some(&template), has_project, run.cwd.as_deref())
            .await;
        let mut reply = json!({ "run": self.workflow_view(&run) });
        if let Some(warning) = warning {
            reply["warning"] = json!(warning);
        }
        RpcReply::value(&reply)
    }

    /// `GetWorkflowState {task? | chatId? | run?}` → `{run}` (null when none).
    ///
    /// A read, with one write it can bring about: a `confirm` run waiting for the
    /// person whose published pull request the person has merged is settled here
    /// (issue #354). The read is where the wait is noticed — `workflow_state` is
    /// what the run's own chat, the conversation that asked the person and the
    /// app all read — so a merge that happened while nothing was running is
    /// found the next time anybody looks. Nothing else about the read changes,
    /// and the write is the ledger's own: the person's verdict, recorded exactly
    /// as the app would record it.
    pub(super) async fn get_workflow_state(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            run: Option<String>,
        }
        let Some(store) = self.doc_host.workflows() else {
            return RpcReply::value(&json!({ "run": null }));
        };
        let p: Params = super::parse_params(params)?;
        let found = self.workflow_lookup(
            &store,
            p.run.as_deref(),
            p.task.as_deref(),
            p.chat_id.as_deref(),
        )?;
        match found {
            Some(run) => {
                let run = self.settle_merged_pull_request(&store, &run).await;
                RpcReply::value(&json!({ "run": self.workflow_view(&run) }))
            }
            None => RpcReply::value(&json!({ "run": null })),
        }
    }

    /// `WorkflowWait {action, run? | task? | chatId?, kind?, reason?, expect?,
    /// branch?, url?, head_oid?, source?, filters?, at?, expiresInSecs?,
    /// wait?}` — the agent's durable wait surface (issue #845).
    ///
    /// `start` declares a wait on the run's current stage visit, `status`
    /// reads the open waits and the watcher's last observation without asking
    /// the forge again, and `cancel` records why the wait was disarmed.
    pub(super) async fn workflow_wait(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            action: Option<String>,
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            wait: Option<String>,
            #[serde(default)]
            kind: Option<String>,
            #[serde(default)]
            reason: Option<String>,
            #[serde(default)]
            expect: Option<String>,
            #[serde(default)]
            branch: Option<String>,
            #[serde(default)]
            url: Option<String>,
            #[serde(default)]
            head_oid: Option<String>,
            #[serde(default)]
            source: Option<String>,
            #[serde(default)]
            filters: Option<Vec<zeron_proto::automation::EventFilter>>,
            #[serde(default)]
            at: Option<chrono::DateTime<chrono::Utc>>,
            #[serde(default)]
            time: Option<chrono::DateTime<chrono::Utc>>,
            #[serde(default)]
            expires_in_secs: Option<u64>,
        }
        const DEFAULT_WAIT_SECS: u64 = 2 * 60 * 60;
        const MAX_WAIT_SECS: u64 = 24 * 60 * 60;
        let p: Params = super::parse_params(params)?;
        let action = p
            .action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .unwrap_or("status")
            .to_ascii_lowercase();
        let store = self.workflow_store()?;
        match action.as_str() {
            "start" | "declare" | "add" => {
                let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                let kind =
                    WaitKind::parse(p.kind.as_deref().unwrap_or_default()).ok_or_else(|| {
                        RpcError::BadParams(format!(
                            "`{}` is not a wait kind: use {}",
                            p.kind.as_deref().unwrap_or_default().trim(),
                            "changeRequestCi (ci), changeRequestState, at, event or manual"
                        ))
                    })?;
                if kind == WaitKind::PublishRetry {
                    return Err(RpcError::BadParams(
                        "`publishRetry` is engine-managed: the publish gate declares it when a \
                         rate-limited `publish-pr` parks, and retries it automatically"
                            .into(),
                    ));
                }
                let default_expect = match kind {
                    WaitKind::ChangeRequestCi => "ci-passed",
                    WaitKind::ChangeRequestState => "merged",
                    WaitKind::At => "due",
                    WaitKind::Event => "event",
                    WaitKind::Manual => "manual",
                    WaitKind::PublishRetry => "published",
                };
                let expect = p
                    .expect
                    .as_deref()
                    .map(str::trim)
                    .filter(|expect| !expect.is_empty())
                    .unwrap_or(default_expect)
                    .to_ascii_lowercase();
                let allowed: &[&str] = match kind {
                    WaitKind::ChangeRequestCi => &["ci-passed", "ci-terminal", "ci-failed"],
                    WaitKind::ChangeRequestState => &["merged", "closed"],
                    WaitKind::At => &["due"],
                    WaitKind::Event | WaitKind::Manual | WaitKind::PublishRetry => &[],
                };
                if !allowed.is_empty() && !allowed.contains(&expect.as_str()) {
                    return Err(RpcError::BadParams(format!(
                        "`{expect}` is not an expect for {}: use {}",
                        kind.as_str(),
                        allowed.join(", ")
                    )));
                }
                let reason = p
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|reason| !reason.is_empty())
                    .ok_or_else(|| {
                        RpcError::BadParams(
                            "workflow_wait start needs a `reason`: why the run is parking".into(),
                        )
                    })?;
                let secs = p.expires_in_secs.unwrap_or(DEFAULT_WAIT_SECS);
                if secs == 0 || secs > MAX_WAIT_SECS {
                    return Err(RpcError::BadParams(format!(
                        "expiresInSecs must be between 1 and {MAX_WAIT_SECS} seconds (got {secs})"
                    )));
                }
                let now = Utc::now();
                let expires_at = Some(now + chrono::Duration::seconds(secs as i64));
                let raw_cwd = run
                    .cwd
                    .clone()
                    .filter(|cwd| !cwd.trim().is_empty())
                    .or_else(|| self.starting_cwd(run.chat_id.as_deref()));
                // Resolve before pinning HEAD or recording the wait, so a
                // legacy `~` run stores an absolute checkout and the watcher
                // reads the right HEAD (issue #1004).
                let cwd = self.resolved_cwd_string(raw_cwd.as_deref()).map_err(|reason| {
                    RpcError::Failed(format!(
                        "the run's working folder could not be resolved: {reason}"
                    ))
                })?;
                let branch = p
                    .branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|branch| !branch.is_empty())
                    .map(str::to_string);
                let url = p
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .map(str::to_string);
                let mut head_note = String::new();
                let subject = match kind {
                    WaitKind::ChangeRequestCi => {
                        let branch = branch.clone().ok_or_else(|| {
                            RpcError::BadParams(
                                "a changeRequestCi wait needs `branch`: the branch whose checks                                  to watch"
                                    .into(),
                            )
                        })?;
                        let head = match p
                            .head_oid
                            .as_deref()
                            .map(str::trim)
                            .filter(|head| !head.is_empty())
                        {
                            Some(head) => head.to_string(),
                            None => {
                                let path = cwd.as_deref().map(PathBuf::from).ok_or_else(|| {
                                    RpcError::Failed(
                                        "a changeRequestCi wait pins `head_oid`: none was given                                          and the run has no checkout path to read HEAD from"
                                            .into(),
                                    )
                                })?;
                                let head = self
                                    .repos
                                    .head_sha(&path)
                                    .await
                                    .map_err(|error| RpcError::Failed(error.to_string()))?
                                    .ok_or_else(|| {
                                        RpcError::Failed(format!(
                                            "a changeRequestCi wait pins `head_oid`: none was                                              given and {} has no readable HEAD commit",
                                            path.display()
                                        ))
                                    })?;
                                head_note =
                                    format!("Head pinned to {head} from the run's checkout HEAD. ");
                                head
                            }
                        };
                        WaitSubject {
                            cwd: cwd.clone(),
                            branch: Some(branch),
                            url: url.clone(),
                            head_oid: Some(head),
                            ..Default::default()
                        }
                    }
                    WaitKind::ChangeRequestState => {
                        let branch = branch.clone().ok_or_else(|| {
                            RpcError::BadParams(
                                "a changeRequestState wait needs `branch`: the branch whose                                  change request to watch"
                                    .into(),
                            )
                        })?;
                        WaitSubject {
                            cwd: cwd.clone(),
                            branch: Some(branch),
                            url: url.clone(),
                            head_oid: p
                                .head_oid
                                .as_deref()
                                .map(str::trim)
                                .filter(|head| !head.is_empty())
                                .map(str::to_string),
                            ..Default::default()
                        }
                    }
                    WaitKind::At => {
                        let time = p.at.or(p.time).ok_or_else(|| {
                            RpcError::BadParams(
                                "an `at` wait needs `at` (or `time`): the RFC 3339 instant that                                  is due"
                                    .into(),
                            )
                        })?;
                        WaitSubject {
                            cwd: cwd.clone(),
                            time: Some(time),
                            ..Default::default()
                        }
                    }
                    WaitKind::Event => WaitSubject {
                        cwd: cwd.clone(),
                        source: p
                            .source
                            .as_deref()
                            .map(str::trim)
                            .filter(|source| !source.is_empty())
                            .map(str::to_string),
                        filters: p.filters.unwrap_or_default(),
                        ..Default::default()
                    },
                    WaitKind::Manual => WaitSubject {
                        cwd: cwd.clone(),
                        ..Default::default()
                    },
                    WaitKind::PublishRetry => WaitSubject {
                        cwd: cwd.clone(),
                        ..Default::default()
                    },
                };
                let wait_id = format!("wait-{}", crate::new_id());
                let created_by = super::bot_threads::calling_chat().or_else(|| run.chat_id.clone());
                let (updated, wait) = store
                    .start_wait(
                        &run.id,
                        NewWait {
                            id: wait_id,
                            kind,
                            reason: reason.to_string(),
                            subject,
                            expect,
                            created_by,
                            expires_at,
                            publish_retry: None,
                        },
                        now,
                    )
                    .map_err(RpcError::Failed)?;
                if let Some(chat_id) = updated.chat_id.as_deref() {
                    self.sessions.refresh_workflow_wait(chat_id);
                }
                self.settle_task(&updated);
                tracing::info!(run = %run.id, wait = %wait.id, kind = %wait.kind.as_str(),
                    expect = %wait.expect, "a workflow wait was declared");
                RpcReply::value(&json!({
                    "wait": self.wait_view(&wait),
                    "run": self.workflow_view(&updated),
                    "note": format!(
                        "Declared. The engine watches it and wakes this run's chat once when it                          resolves or times out; end your turn and do not poll. {head_note}A                          second open wait on the same kind and subject is refused by name."
                    ),
                }))
            }
            "status" | "get" | "read" => {
                let Some(run) = self.workflow_lookup(
                    &store,
                    p.run.as_deref(),
                    p.task.as_deref(),
                    p.chat_id.as_deref(),
                )?
                else {
                    return RpcReply::value(&json!({
                        "wait": null,
                        "open": false,
                        "waits": [],
                        "lastObserved": null,
                        "run": null,
                    }));
                };
                let named = p
                    .wait
                    .as_deref()
                    .map(str::trim)
                    .filter(|wait| !wait.is_empty());
                let selected = match named {
                    Some(named) => run.wait_by_id(named).cloned(),
                    None => run
                        .open_wait()
                        .cloned()
                        .or_else(|| run.last_wait().cloned()),
                };
                let waits: Vec<serde_json::Value> =
                    run.open_waits().map(|wait| self.wait_view(wait)).collect();
                let wait_value = selected
                    .as_ref()
                    .map(|wait| self.wait_view(wait))
                    .unwrap_or(serde_json::Value::Null);
                let last_observed = selected.as_ref().and_then(|wait| {
                    self.workflow_waits
                        .as_ref()
                        .and_then(|waits| waits.observation(&wait.id))
                        .or_else(|| wait.last_observed.clone())
                });
                RpcReply::value(&json!({
                    "wait": wait_value,
                    "open": selected.as_ref().is_some_and(|wait| wait.status.is_open()),
                    "waits": waits,
                    "lastObserved": last_observed,
                    "run": self.workflow_view(&run),
                }))
            }
            "cancel" | "clear" => {
                let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                let reason = p
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|reason| !reason.is_empty())
                    .ok_or_else(|| {
                        RpcError::BadParams(
                            "workflow_wait cancel needs a `reason`: what disarms the wait".into(),
                        )
                    })?;
                let (updated, cancelled) = store
                    .cancel_waits(&run.id, p.wait.as_deref(), reason, Utc::now())
                    .map_err(RpcError::Failed)?;
                if let Some(chat_id) = updated.chat_id.as_deref() {
                    self.sessions.refresh_workflow_wait(chat_id);
                }
                self.settle_task(&updated);
                let cancelled: Vec<serde_json::Value> =
                    cancelled.iter().map(|wait| self.wait_view(wait)).collect();
                tracing::info!(run = %run.id, waits = cancelled.len(), "workflow wait cancelled");
                RpcReply::value(&json!({
                    "wait": cancelled.first().cloned().unwrap_or(serde_json::Value::Null),
                    "cancelled": cancelled,
                    "run": self.workflow_view(&updated),
                    "note": "Cancelled on the record and disarmed: no wake will fire for it.",
                }))
            }
            other => Err(RpcError::BadParams(format!(
                "`{other}` is not a workflow_wait action: use start, status or cancel"
            ))),
        }
    }

    /// One wait as a caller reads it: the watcher's cached observation is
    /// merged in without forcing a fresh provider call.
    fn wait_view(&self, wait: &WorkflowWait) -> serde_json::Value {
        let mut row = wait.clone();
        if row.status.is_open()
            && let Some(observed) = self
                .workflow_waits
                .as_ref()
                .and_then(|waits| waits.observation(&row.id))
        {
            row.last_observed = Some(observed);
        }
        serde_json::to_value(row).unwrap_or(serde_json::Value::Null)
    }

    /// `AdvanceWorkflow {run? | task?, stage, edge?, note?}` → the run.
    ///
    /// The stage it leaves may declare forge steps (issue #292): they run here,
    /// before the move, and a step the forge refuses refuses the move — so a
    /// run is in `review` only when its pull request exists, and its reviewer's
    /// verdict is on that pull request before the run walks past it.
    pub(super) async fn advance_workflow(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            stage: Option<String>,
            #[serde(default)]
            edge: Option<String>,
            #[serde(default)]
            note: Option<String>,
            /// The destination the parent work thread deposits with the engine
            /// for the current judged gate (issue #1206). It is held on the run
            /// and never shown to the reviewer: an `OK` verdict moves the run
            /// here, an `NG` returns the work to the parent. A deposit alone
            /// moves nothing.
            #[serde(default, alias = "destination", alias = "intended")]
            deposit: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        if let Some(destination) = p
            .deposit
            .as_deref()
            .map(str::trim)
            .filter(|destination| !destination.is_empty())
        {
            self.refuse_review_write(&store, "deposit a destination")?;
            let deposited = store
                .deposit_destination(&run.id, destination, Utc::now())
                .map_err(RpcError::Failed)?;
            return RpcReply::value(&json!({
                "run": self.workflow_view(&deposited),
                "deposited": deposited.destination,
                "note": "Destination deposited with the engine. The reviewer is not told it: it \
                         judges the criteria and the deliverables alone, and its OK moves the run \
                         to this stage while NG returns the work to you with its notes.",
            }));
        }
        let stage = p
            .stage
            .as_deref()
            .map(str::trim)
            .filter(|stage| !stage.is_empty())
            .ok_or_else(|| {
                RpcError::BadParams(
                    "advance needs the `stage` it moves to, or a `deposit` destination for the \
                     current gate"
                        .into(),
                )
            })?
            .to_string();
        // The engine already took this step when the write that allowed it
        // landed (issue #301), so a bot that follows the older procedure — read
        // the verdict, then `advance` — finds the run where it meant to put it.
        // The answer is the run, not a refusal, and the edge has to be the one
        // that was crossed: a bare "move it to the stage it is in" is still a
        // caller that has lost its place and is told so by the ledger.
        if let Some(crossed) = engine_crossed(&run, &stage, p.edge.as_deref()) {
            tracing::info!(run = %run.id, stage = %run.stage, edge = %crossed,
                "an advance asked for a step the engine had already taken");
            return RpcReply::value(&json!({
                "run": self.workflow_view(&run),
                "alreadyMoved": true,
                "note": format!(
                    "The engine took this step itself when stage `{}` became ready: the run is \
                     in `{}`, and the engine opens the next stage's review or wakes this chat \
                     when it is time. You do not need to move it — read `workflow_state`.",
                    crossed,
                    run.stage
                ),
            }));
        }
        // What the move would do, before anything is written to a forge: a move
        // that will be refused must not leave a pull request behind. `advance`
        // checks again under the lock and that answer is what moves the run.
        //
        // The one refusal that is not an error is the `confirm` gate, when the
        // pull request the run published has already been merged (issue #354):
        // then the move is the person's word, already given, and the settlement
        // below records it — the same write `RecordWorkflowVerdict` makes.
        let (planned, trigger) =
            match store.preview_advance_with_trigger(&run.id, &stage, p.edge.as_deref()) {
                Ok(planned) => planned,
                Err(refusal) => {
                let settled = self.settle_merged_pull_request(&store, &run).await;
                // Only the move the settlement actually made answers here: a
                // caller that asked for some other stage is owed the refusal it
                // was really given, not a success-shaped reply about a step it
                // did not name.
                if !settled.stage.eq_ignore_ascii_case(run.stage.trim())
                    && settled.stage.eq_ignore_ascii_case(stage.trim())
                {
                    let mut driven = Driven::default();
                    driven.from = Some(run.stage.clone());
                    driven.stage = Some(settled.stage.clone());
                    return RpcReply::value(&json!({
                        "run": self.workflow_view(&settled),
                        "transition": driven.view(),
                        "note": "The pull request this run published was merged, and that is the \
                                 person's decision: the run was settled on it instead of asking them \
                                 a second time to close the task. Read the run for the stage it is \
                                 in now.",
                    }));
                }
                return Err(RpcError::Failed(refusal));
                }
            };
        match Box::pin(self.publish_stage(
            &store,
            &planned,
            trigger,
            &stage,
            p.edge.as_deref(),
            p.note.as_deref(),
        ))
        .await?
        {
            PublishGate::Cleared => {}
            PublishGate::Parked { wait } => {
                let parked = store.get(&run.id).unwrap_or(planned);
                self.settle_task(&parked);
                return RpcReply::value(&json!({
                    "run": self.workflow_view(&parked),
                    "wait": self.wait_view(&wait),
                    "note": format!(
                        "`publish-pr` hit a forge rate limit; the engine parked durable wait {} \
                         and will retry automatically when the window passes — no `advance` is needed.",
                        wait.id
                    ),
                }));
            }
        }
        let advanced = store
            .advance(
                &run.id,
                &stage,
                p.edge.as_deref(),
                p.note.as_deref(),
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        tracing::info!(run = %advanced.id, task = %advanced.task_id, stage = %advanced.stage,
            "a workflow run advanced");
        // A hand-driven move still lands on a stage the engine tends: a judged
        // stage that is already complete opens its review now, so the caller
        // does not have to ask for it. The caller is awake, so its own chat is
        // not woken.
        let mut driven = Driven::default();
        let from = run.stage.clone();
        self.enter_stage(&store, &advanced, &from, false, &mut driven).await;
        let advanced = store.get(&advanced.id).unwrap_or(advanced);
        self.settle_task(&advanced);
        RpcReply::value(&json!({
            "run": self.workflow_view(&advanced),
            "transition": driven.view(),
        }))
    }

    /// `SetWorkflowCriteria {run? | task?, criteria}` → the run.
    pub(super) fn set_workflow_criteria(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            criteria: Vec<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let frozen = store
            .freeze_criteria(&run.id, &p.criteria, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(run = %frozen.id, task = %frozen.task_id, "workflow criteria were frozen");
        RpcReply::value(&json!({ "run": self.workflow_view(&frozen) }))
    }

    /// `RecordWorkflowArtifact {run? | task?, name, summary?, content}` → the
    /// run: hand over a stage's declared deliverable (issue #87).
    pub(super) async fn record_workflow_artifact(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            name: String,
            #[serde(default)]
            summary: Option<String>,
            content: String,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        // A review thread writes nothing: it reads the evidence and records the
        // one thing it was built to produce (its verdict).
        self.refuse_review_write(&store, "record a deliverable")?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let author = super::bot_threads::calling_chat()
            .or_else(|| run.chat_id.clone())
            .unwrap_or_else(|| run.task_id.clone());
        let recorded = store
            .record_artifact(
                &run.id,
                &p.name,
                p.summary.as_deref(),
                &p.content,
                &author,
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let artifact = recorded.artifacts.last().map(|artifact| {
            json!({
                "name": artifact.name,
                "stage": artifact.stage,
                "summary": artifact.summary,
                "file": artifact.file,
                "bytes": artifact.bytes,
                "at": artifact.at,
            })
        });
        tracing::info!(run = %recorded.id, stage = %recorded.stage, name = %p.name,
            "a workflow deliverable was recorded");
        // The stage's evidence may be complete now, and the next step is the
        // engine's to take (issue #301) — the caller records, it does not walk.
        let driven = self
            .drive(&store, &recorded, TransitionOn::Deliverables)
            .await;
        let run = store.get(&recorded.id).unwrap_or(recorded);
        RpcReply::value(&json!({
            "run": self.workflow_view(&run),
            "artifact": artifact,
            "transition": driven.view(),
            "note": if driven.acted() {
                "The engine took the step this deliverable completed: read the run for the stage it is in now."
            } else if driven.wait_id.is_some() {
                "Recorded. `publish-pr` hit a forge rate limit; the engine parked a durable retry wait and will finish the move automatically — no advance needed."
            } else if driven.waiting.is_some() {
                "Recorded. The engine could not take the next step and woke this run's chat about it."
            } else {
                "Recorded. The stage still owes the rest of its deliverables, or declares no step of its own."
            },
        }))
    }

    /// `RecordWorkflowMerge {run? | task?, url, head_oid?, method?}` → `{run,
    /// publication, artifact, transition}`: record the agent's verified merge
    /// receipt in the `merge` stage (issue #844).
    ///
    /// The agent has already merged with the checkout remote's own forge CLI.
    /// The engine does not re-ask the forge in this path; what it verifies is
    /// the ledger invariant: the run is in its merge stage, the verdict that
    /// entered it is the approval its `mergeMode` requires, this visit has no
    /// receipt yet, the URL is https and names the same repository as the
    /// checkout remote (forge-agnostic), a pinned head matches the checkout,
    /// and the URL does not contradict a covering `publish-pr` row. Only then
    /// does it write the `merge` publication row and the `merge-receipt`
    /// deliverable, which lets the stage hand over and the run reach `done`.
    pub(super) async fn record_workflow_merge(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            /// Required for `github-pr` (the merged change request URL);
            /// omitted for `local-ff`, where the engine performs the local
            /// rebase and fast-forward push itself (issue #1146).
            #[serde(default)]
            url: Option<String>,
            #[serde(default, alias = "head")]
            head_oid: Option<String>,
            /// Free-form merge method/CLI line for the ledger detail (`gh pr
            /// merge --merge`, `glab mr merge`, `merge-commit`, …).
            #[serde(default)]
            method: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        self.refuse_review_write(&store, "record a merge receipt")?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let template = workflows::template_of(&run);
        if template.is_finished(&run.stage) {
            return Err(RpcError::Failed(format!(
                "workflow run {} is in `{}`, which ends it: it accepts no merge receipt",
                run.id, run.stage
            )));
        }
        if !template.is_merge_stage(&run.stage) {
            return Err(RpcError::Failed(format!(
                "a merge receipt is recorded only in the merge stage, and run {} is in `{}`: \
                 the merge stage is the one whose contract produces `{MERGE_RECEIPT}`",
                run.id, run.stage
            )));
        }
        // The approval and duplicate checks are read here for a clear refusal
        // before the git checks, and re-checked under the ledger's lock by
        // `record_merge_receipt` so a race cannot record a receipt twice or
        // without its approval.
        run.merge_approval_verdict(&template)
            .map_err(RpcError::Failed)?;
        let visit = run.visit_of(&run.stage);
        if let Some(existing) = run.merge_receipt(&run.stage, visit) {
            return Err(RpcError::Failed(format!(
                "stage `{}` visit {visit} already has a merge receipt ({}): a second receipt \
                 for the same visit is refused",
                run.stage,
                existing.url.as_deref().unwrap_or("no url")
            )));
        }
        let raw_cwd = run
            .cwd
            .clone()
            .filter(|cwd| !cwd.trim().is_empty())
            .or_else(|| self.starting_cwd(run.chat_id.as_deref()))
            .ok_or_else(|| {
                RpcError::Failed(
                    "this run names no checkout, so its merge receipt URL cannot be verified \
                     against the repository it worked in"
                        .into(),
                )
            })?;
        // A legacy run may still store its checkout home-relative (`~` or a bot
        // home): resolve it before reading the remote and HEAD (issue #1004).
        let path = self
            .resolve_cwd(Some(&raw_cwd))
            .map_err(|reason| {
                RpcError::Failed(format!(
                    "the run's working folder `{raw_cwd}` could not be resolved: {reason}"
                ))
            })?
            .ok_or_else(|| {
                RpcError::Failed(
                    "this run names no checkout, so its merge receipt URL cannot be verified \
                     against the repository it worked in"
                        .into(),
                )
            })?;
        let integration = template.integration_for(run.path.as_deref());
        let (url, head_oid, method) = if integration == Integration::LocalFastForward {
            // PR-less landing (issue #1146): the engine rebases the work
            // branch onto the base branch and fast-forward pushes it, so there
            // is no change-request URL to verify; the engine's own receipt
            // pins the integrated head.
            let request = LocalIntegrationRequest {
                cwd: Some(path.clone()),
                run_id: run.id.clone(),
                workflow: run.workflow.clone(),
                stage: run.stage.clone(),
                visit,
            };
            let receipt = self.forge.integrate_local(request).await.map_err(|failure| {
                RpcError::Failed(format!(
                    "local integration in stage `{}` was refused: {failure} — the run stays in \
                     `{}` rather than recording a receipt for work that did not land",
                    run.stage, run.stage
                ))
            })?;
            (
                receipt.url,
                receipt.head_oid,
                Some(
                    p.method
                        .clone()
                        .filter(|method| !method.trim().is_empty())
                        .unwrap_or_else(|| "local-ff".to_string()),
                ),
            )
        } else {
            let resolver = crate::source_control::ChangeRequestResolver::new();
            let remote_url = resolver
                .checkout_remote_url(&path)
                .await
                .ok_or_else(|| {
                    RpcError::Failed(format!(
                        "the run's checkout `{}` has no readable Git remote, so its merge \
                         receipt URL cannot be matched to the repository this run worked in",
                        path.display()
                    ))
                })?;
            let url = resolver
                .validate_merge_url(p.url.as_deref().unwrap_or_default(), &remote_url)
                .await
                .map_err(RpcError::Failed)?;
            let checkout_head = self
                .repos
                .head_sha(&path)
                .await
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            let head_oid = p
                .head_oid
                .as_deref()
                .map(str::trim)
                .filter(|head| !head.is_empty())
                .map(str::to_string);
            if let Some(head) = head_oid.as_deref() {
                if !zeron_proto::change_request_assessment::valid_head_oid(head) {
                    return Err(RpcError::Failed(format!(
                        "the merge receipt's `head_oid` `{head}` is not a full 40-character commit \
                         hash"
                    )));
                }
                let known_head = checkout_head.as_deref().or_else(|| {
                    run.published_pull_request()
                        .and_then(|row| row.head_oid.as_deref())
                });
                if let Some(current) = known_head
                    && !head.eq_ignore_ascii_case(current)
                {
                    return Err(RpcError::Failed(format!(
                        "the merge receipt pins head `{head}`, but the run's checkout HEAD (or \
                         published head) is `{current}`: the merge must be of what the run \
                         actually reviewed — pin that head, or omit `head_oid`"
                    )));
                }
            }
            if let Some(row) = run.published_pull_request()
                && let Some(published_url) = row.url.as_deref()
                && published_url != url
            {
                let superseded = match (row.head_oid.as_deref(), checkout_head.as_deref()) {
                    (Some(row_head), Some(current)) => !row_head.eq_ignore_ascii_case(current),
                    _ => false,
                };
                if !superseded {
                    return Err(RpcError::Failed(format!(
                        "the merge receipt URL `{url}` contradicts the pull request this run \
                         published (`{published_url}`) for its covering head: what was merged must \
                         be what was reviewed — record the published URL, or a head the publication \
                         was superseded past"
                    )));
                }
            }
            (url, head_oid, p.method.clone())
        };
        let by = super::bot_threads::calling_chat().or_else(|| run.chat_id.clone());
        let recorded = store
            .record_merge_receipt(
                &run.id,
                &url,
                head_oid.as_deref(),
                method.as_deref(),
                by.as_deref(),
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let publication = recorded.publications.last().cloned().map(|row| {
            serde_json::to_value(row).unwrap_or(serde_json::Value::Null)
        });
        let artifact = recorded
            .artifacts
            .iter()
            .rev()
            .find(|artifact| {
                artifact.stage == run.stage
                    && artifact.visit == visit
                    && artifact.name.eq_ignore_ascii_case(MERGE_RECEIPT)
            })
            .map(|artifact| {
                json!({
                    "name": artifact.name,
                    "stage": artifact.stage,
                    "summary": artifact.summary,
                    "file": artifact.file,
                    "bytes": artifact.bytes,
                    "at": artifact.at,
                })
            });
        tracing::info!(run = %recorded.id, stage = %recorded.stage, url = %url,
            "a merge receipt was recorded");
        let driven = self
            .drive(&store, &recorded, TransitionOn::Deliverables)
            .await;
        let settled = store.get(&recorded.id).unwrap_or(recorded);
        RpcReply::value(&json!({
            "run": self.workflow_view(&settled),
            "publication": publication,
            "artifact": artifact,
            "transition": driven.view(),
            "note": if driven.acted() {
                "Recorded the engine-verified merge receipt, and the engine took the merge stage's step: read the run for the stage it is in now."
            } else if driven.wait_id.is_some() {
                "Recorded. The next publication hit a forge rate limit; the engine parked a durable retry wait and will finish the move automatically — no advance needed."
            } else if driven.waiting.is_some() {
                "Recorded, but the engine could not take the next step and woke this run's chat about it."
            } else {
                "Recorded the engine-verified merge receipt. The merge stage still owes its step."
            },
        }))
    }

    /// `StartWorkflowReview {run? | task?, subbot?}` → `{thread, run}`: open the
    /// reviewer subbot's thread on the stage the run is in (ADR 0046 §7-9,
    /// issue #240).
    ///
    /// The thread is a chat of the task — a child of the chat that did the work,
    /// running as the reviewer subbot with that actor's own read-only setting —
    /// and the ledger records it by role before its brief is sent, so a crash in
    /// the window is a brief to send once rather than a thread nothing speaks in.
    /// It persists across review rounds (a reviewer has to remember its own
    /// findings to verify a fix) and is fresh for another task: a later round or
    /// the next judged stage is a new brief in the same thread, and only a
    /// repeat request for a stage visit it was already sent is not sent again.
    ///
    /// The role's subbot is the caller's `subbot` when it names one; otherwise
    /// the subbot the account binds to its `reviewer` role (Settings → Bots,
    /// `SetRoleBinding`), and the bot's `worker` when the role is unbound — ADR
    /// 0046 §5's "an unassigned role falls back to `worker`". A binding this bot
    /// cannot run is refused by name rather than quietly worked by the worker.
    /// The implementer's thread is never offered the verdict, and this thread is
    /// offered nothing that moves or writes: separation is the session's
    /// construction, not a rule it is asked to follow.
    pub(super) async fn start_workflow_review(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            /// The subbot that reviews, by id, id prefix or name. Omitted
            /// resolves the role's binding (ADR 0046 §5).
            #[serde(default)]
            subbot: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        if let Some(calling) = super::bot_threads::calling_chat()
            && let Some(reviewed) = store.of_review(&calling)
        {
            return Err(RpcError::Failed(format!(
                "this is run {}'s review thread: it asks for no review of its own — read the run \
                 with `workflow_state` and record the verdict you reach",
                reviewed.id
            )));
        }
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        // Refused before a chat is made, so a refusal leaves no stray one.
        let template = workflows::template_of(&run);
        if !template.is_judged(&run.stage) {
            return Err(RpcError::Failed(format!(
                "stage `{}` declares no judgment: it hands its deliverables over and moves on",
                run.stage
            )));
        }
        let missing: Vec<&str> = template
            .produces(&run.stage)
            .iter()
            .map(String::as_str)
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(RpcError::Failed(format!(
                "stage `{}` has not handed over {}: record {} with `workflow_artifact` before a \
                 review is asked for",
                run.stage,
                missing.join(", "),
                if missing.len() == 1 { "it" } else { "them" }
            )));
        }
        if let Some(verdict) = run.unspent_verdict(&run.stage) {
            return Err(RpcError::Failed(format!(
                "stage `{}` already has a verdict ({}, {}): advance on it or work it — another \
                 review would judge the same work twice",
                run.stage,
                verdict.word(),
                verdict.id
            )));
        }
        match self.open_review(&store, &run, p.subbot.as_deref()).await? {
            ReviewOpen::AlreadyOpen { run, thread } => RpcReply::value(&json!({
                "thread": thread,
                "run": self.workflow_view(&run),
                "note": "This review thread is already open for the run's current stage: its \
                         verdict lands in this run and `workflow_state` reads it back.",
            })),
            ReviewOpen::Opened { run, thread } => RpcReply::value(&json!({
                "thread": thread,
                "run": self.workflow_view(&run),
                "note": "The review runs in the reviewer subbot's thread, a child of this one: \
                         read it back with `workflow_state`, and act on the verdict it records. \
                         The engine opens it itself when a judged stage's evidence is complete, \
                         so this path is for a caller that wants it explicitly.",
            })),
        }
    }

    /// `RecordWorkflowVerdict {verdict, reason, inputs?, run? | task?, judge?}`
    /// → the run: record a judgment of the stage the run is in (issue #87).
    ///
    /// An agent's verdict is recorded from the chat it was written in — never
    /// from a name it claims — and the ledger accepts it only from the run's
    /// `reviewer` thread (ADR 0046 §8). An app caller records the person's own
    /// verdict (`judge: "person"`), which is the escalation path and not an
    /// agent's.
    pub(super) async fn record_workflow_verdict(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            verdict: String,
            /// The named outcome the stage declares (issue #419): `fixed`,
            /// `no-change`, `budget-met`. A stage that declares outcomes is
            /// judged with one of them; a stage that declares none takes the
            /// three words it always has.
            #[serde(default)]
            outcome: Option<String>,
            reason: String,
            #[serde(default)]
            inputs: Vec<String>,
            /// The per-criterion results, when the reviewer scored a rubric
            /// (issue #144). Optional: a verdict given as one line stays valid.
            #[serde(default)]
            scores: Vec<WorkflowScore>,
            /// The person's own verdict, recorded by the app: the reviewing
            /// thread's identity is the chat for an agent, never its claim.
            #[serde(default)]
            judge: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let verdict = Verdict::parse(&p.verdict).ok_or_else(|| {
            RpcError::BadParams(format!(
                "`{}` is not a verdict: use advance, loopBack or escalate",
                p.verdict.trim()
            ))
        })?;
        let calling = super::bot_threads::calling_chat();
        let (run, judge, thread, subbot) = match calling.as_deref() {
            // An agent's verdict counts only from its own chat, and the ledger
            // refuses a chat that is not the run's reviewer thread — the work
            // chat by name.
            Some(calling) => {
                let subbot = self
                    .workspace
                    .chat(calling)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .and_then(|chat| chat.subbot_id);
                match store.of_review(calling) {
                    Some(reviewed) => (
                        reviewed,
                        calling.to_string(),
                        Some(calling.to_string()),
                        subbot,
                    ),
                    None => {
                        let run =
                            self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                        (run, calling.to_string(), Some(calling.to_string()), subbot)
                    }
                }
            }
            None => {
                let named_run = named(p.run.as_deref())
                    .or_else(|| named(p.task.as_deref()))
                    .ok_or_else(|| {
                        RpcError::BadParams(
                            "name the run a verdict is about: its id, a unique id prefix, or its \
                             task"
                                .into(),
                        )
                    })?;
                let run = store.resolve(named_run).map_err(RpcError::Failed)?;
                let judge = named(p.judge.as_deref()).unwrap_or("person").to_string();
                (run, judge, None, None)
            }
        };
        let judged = store
            .record_verdict(
                &run.id,
                verdict,
                p.outcome.as_deref(),
                &p.reason,
                &p.inputs,
                &p.scores,
                &judge,
                thread.as_deref(),
                subbot.as_deref(),
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let recorded = judged.verdicts.last().cloned();
        // The word the move is made on (issue #419): the named outcome when the
        // stage declares one, and the judgment's own word otherwise. A person's
        // bare `advance` on a `confirm` stage takes the move the reviewer
        // already routed (issue #810/#844: `review`'s `trivial` outcome still
        // enters `merge` after the person approves).
        let outcome = recorded
            .as_ref()
            .and_then(|row| row.outcome.clone())
            .or_else(|| {
                (thread.is_none() && verdict == Verdict::Advance)
                    .then(|| pending_person_outcome(&judged))
                    .flatten()
            });
        tracing::info!(run = %judged.id, stage = %judged.stage, judge = %judge,
            verdict = %recorded.as_ref().map(|row| row.word().to_string()).unwrap_or_default(),
            "a workflow verdict was recorded");
        // A verdict is a step's trigger (issue #301): `advance` and `loopBack`
        // are the template's declared transitions, and a named outcome is the
        // template's `on: outcome` route of that name (issue #419), so the
        // engine takes them. An `escalate` — named or bare — is a durable wait
        // for the person, and the run's chat is told when an agent was the one
        // who could not judge.
        let word = recorded.as_ref().map(|row| row.word().to_string());
        if thread.is_none()
            && let Some(word) = word.as_deref()
        {
            self.doc_host.close_workflow_input_requests(
                &judged.id,
                &judged.stage,
                word,
                zeron_proto::InputActor::human(Some(self.doc_host.device_id().to_string()), "app"),
            );
        }
        let moves = recorded.as_ref().is_some_and(|row| row.allows_a_move());
        let driven = match word.as_deref() {
            Some(_) if !moves => {
                let mut driven = Driven::default();
                if thread.is_some() {
                    // An escalated judgment is a question for the person
                    // (issue #353): the reviewer could not decide, so the
                    // conversation that started the work is the one told to
                    // ask them — not the worker, which has nothing to answer.
                    self.attention(
                        &store,
                        &judged,
                        &format!(
                            "the reviewer of stage `{}` escalated ({}): {} — the run does not \
                             move on an escalated verdict, and the person is the one who decides",
                            judged.stage,
                            word.as_deref().unwrap_or_default(),
                            p.reason.trim()
                        ),
                        true,
                        &mut driven,
                    );
                }
                driven
            }
            Some(word) if outcome.is_some() => {
                let chosen = outcome.as_deref().unwrap_or(word);
                self.drive_outcome(&store, &judged, chosen).await
            }
            Some("loopBack") => self.drive(&store, &judged, TransitionOn::LoopBack).await,
            _ => self.drive(&store, &judged, TransitionOn::Advance).await,
        };
        let run = store.get(&judged.id).unwrap_or(judged);
        RpcReply::value(&json!({
            "run": self.workflow_view(&run),
            "verdict": recorded,
            "transition": driven.view(),
        }))
    }

    /// The reviewer thread for the run's current stage, made if the run has
    /// none and briefed for this visit if it has not been (issue #240).
    ///
    /// The engine opens this itself when a judged stage's evidence is complete
    /// (issue #301): the reviewer's reading material is the frozen criteria and
    /// the stage's declared deliverables, both already data, so nothing about
    /// the judgment needs the parent bot's context. `StartWorkflowReview` is
    /// the same construction asked for explicitly by the app or a test.
    /// The bot a run's review thread runs under: the bot of the chat that did
    /// the work. Refused by name when the chat is gone or runs none, so the
    /// caller hears that before a chat is made.
    fn review_bot(&self, run: &WorkflowRun) -> Result<zeron_proto::Bot, RpcError> {
        let parent_chat_id = run.chat_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "run {} names no working chat: a review thread is opened beside the chat that \
                 did the work",
                run.id
            ))
        })?;
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| {
                RpcError::Failed(format!("chat {parent_chat_id} is gone: no work to review"))
            })?;
        let bot_id = parent.bot_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "chat {parent_chat_id} runs no bot: a review thread runs as one of its subbots"
            ))
        })?;
        self.workspace
            .bot(&bot_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))
    }

    /// Tend a run's entry stage as soon as it exists (issue #810): a judged
    /// entry (`triage`) has no deliverable to wait for, so its reviewer is
    /// opened and briefed before the work chat does anything else. A task
    /// started through `start_task` is written before its first drain cuts the
    /// worktree, so the reviewer waits for that checkout before it is built
    /// (issue #959).
    pub(super) async fn open_entry_review(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
    ) -> WorkflowRun {
        let current = store.get(&run.id).unwrap_or_else(|| run.clone());
        let template = workflows::template_of(&current);
        let current = if template.is_judged(&current.stage)
            && evidence_complete(&template, &current)
        {
            self.entry_checkout_ready(store, &current).await
        } else {
            current
        };
        let mut driven = Driven::default();
        self.enter_stage(store, &current, "", false, &mut driven).await;
        store.get(&current.id).unwrap_or(current)
    }

    /// Wait for the drain to cut the task thread's worktree before the entry
    /// review is opened. A failed materialization rejects the thread's Run, and
    /// a repository that cannot cut one (no commits, not git) is not waited on
    /// at all: both open the review in the run's current checkout rather than
    /// stranding `triage` (issue #959). A slow but successful `git worktree add`
    /// is not mistaken for failure.
    async fn entry_checkout_ready(&self, store: &WorkflowStore, run: &WorkflowRun) -> WorkflowRun {
        const POLL: std::time::Duration = std::time::Duration::from_millis(25);
        if !self.entry_worktree_pending(run).await {
            return run.clone();
        }
        let Some(chat_id) = run.chat_id.as_deref() else {
            return run.clone();
        };
        let Some(message_id) = self
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(chat_id))
            .map(|thread| thread.message_id)
        else {
            return run.clone();
        };
        loop {
            tokio::time::sleep(POLL).await;
            let current = store.get(&run.id).unwrap_or_else(|| run.clone());
            let still_shared = current
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
                .and_then(|cwd| self.resolve_cwd(Some(cwd)).ok().flatten())
                .is_some_and(|cwd| {
                    crate::workspace_host::linked_worktree_root(&cwd).is_none()
                });
            if !still_shared {
                return current;
            }
            if self.entry_run_failed(chat_id, &message_id) {
                tracing::warn!(run = %current.id, cwd = ?current.cwd,
                    "the task's worktree could not be materialized; opening the entry review in the run's current checkout");
                return current;
            }
        }
    }

    /// Whether the task thread's first Run has reached a terminal status
    /// without a worktree being stamped: the drain rejected it (materialization
    /// failed) or it expired/superseded/cancelled before running.
    fn entry_run_failed(&self, chat_id: &str, message_id: &str) -> bool {
        let Ok(handle) = self.doc_host.open(chat_id) else {
            return false;
        };
        let Ok(commands) = handle.doc().read_commands() else {
            return false;
        };
        commands.iter().any(|command| {
            matches!(
                &command.payload,
                zeron_doc::SessionCommandPayload::Run { message_id: id, .. } if id == message_id
            ) && command.status != zeron_doc::SessionCommandStatus::Pending
        })
    }

    /// Whether this run's task thread is a project checkout whose drain will cut
    /// a worktree: a git repository with a commit to branch from. Other checkouts
    /// never move at the drain, so waiting for them would only delay the review.
    async fn entry_worktree_pending(&self, run: &WorkflowRun) -> bool {
        let Some(raw_cwd) = run
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
        else {
            return false;
        };
        let Some(cwd) = self.resolve_cwd(Some(raw_cwd)).ok().flatten() else {
            return false;
        };
        if crate::workspace_host::linked_worktree_root(&cwd).is_some() {
            return false;
        }
        let Some(chat_id) = run.chat_id.as_deref() else {
            return false;
        };
        let Some(thread) = self
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(chat_id))
        else {
            return false;
        };
        let Some(workspace) = thread.workspace.as_ref() else {
            return false;
        };
        let Some(space) = self.workspace.space(&workspace.space_id).ok().flatten() else {
            return false;
        };
        let repo = std::path::Path::new(&space.path);
        if !(space.git_detected || repo.join(".git").exists()) {
            return false;
        }
        let base = self
            .workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .and_then(|row| row.branch)
            .filter(|branch| !branch.trim().is_empty())
            .unwrap_or_else(|| "HEAD".to_string());
        self.repos.resolves_to_commit(repo, &base).await.unwrap_or(false)
            || self.repos.resolves_to_commit(repo, "HEAD").await.unwrap_or(false)
    }

    async fn open_review(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        subbot: Option<&str>,
    ) -> Result<ReviewOpen, RpcError> {
        let template = workflows::template_of(run);
        if !template.is_judged(&run.stage) {
            return Err(RpcError::Failed(format!(
                "stage `{}` declares no judgment: it hands its deliverables over and moves on",
                run.stage
            )));
        }
        let missing: Vec<&str> = template
            .produces(&run.stage)
            .iter()
            .map(String::as_str)
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(RpcError::Failed(format!(
                "stage `{}` has not handed over {}: record {} with `workflow_artifact` before a \
                 review is asked for",
                run.stage,
                missing.join(", "),
                if missing.len() == 1 { "it" } else { "them" }
            )));
        }
        if let Some(verdict) = run.unspent_verdict(&run.stage) {
            return Err(RpcError::Failed(format!(
                "stage `{}` already has a verdict ({}, {}): advance on it or work it — another \
                 review would judge the same work twice",
                run.stage,
                verdict.word(),
                verdict.id
            )));
        }
        // A judged stage names the role that decides it (`decisionRole`, default
        // `reviewer`): a binding for that role supplies its subbot and model,
        // and an unbound decision role falls back to the reviewer role. One
        // decision thread persists per role across rounds and stages that name
        // the same role; a stage naming another role gets its own thread so its
        // model and identity can differ. A stage name is not enough — the loop
        // revisits `review` — so the brief is sent when the thread has not been
        // briefed for this stage's visit. A duplicate request is answered
        // without sending it twice.
        let decision_role = template.decision_role_of(&run.stage).to_string();
        if let Some(existing) = run.thread(&decision_role).cloned() {
            // The run's own chat is the work thread, whatever role the entry
            // stage recorded it under. A decision role that names that role
            // must never adopt the work chat as the judge: the ledger would
            // refuse every verdict from it. Refuse the collision by name here,
            // so the run records the refusal instead of stalling.
            if run.chat_id.as_deref() == Some(existing.chat_id.as_str()) {
                return Err(RpcError::Failed(format!(
                    "stage `{}` names `{decision_role}` as its decision role, but that is the \
                     run's work thread ({}) — the context that did the work cannot judge it: name \
                     a decision role other than the work role, or omit it for `reviewer`",
                    run.stage, existing.chat_id
                )));
            }
            // A caller that names a reviewer is answered about the thread the
            // run has: the role's binding is read at the first brief, and a
            // review thread is not swapped for another subbot mid-run — the
            // reviewer's memory of its own findings is the point of #240.
            if let Some(named) = subbot {
                let bot = self.review_bot(run)?;
                let resolved = self.resolve_subbot(&bot, Some(named))?;
                if existing.subbot_id.as_deref() != resolved.as_ref().map(|s| s.id.as_str()) {
                    return Err(RpcError::Failed(format!(
                        "run {} already reviews in thread {} as `{}`: a review thread is not \
                         swapped for another identity mid-run — the reviewer remembers the \
                         findings it has to verify",
                        run.id,
                        existing.chat_id,
                        existing.subbot_id.as_deref().unwrap_or("the bot itself")
                    )));
                }
            }
            // The run's checkout can move after the thread was first made
            // (a task's worktree is cut on the drain, issue #297): re-point the
            // reviewer's chat, branch, source context and thread workspace at
            // the checkout the work actually happened in before briefing it
            // again (issue #959).
            if let Some(cwd) = run
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
            {
                self.doc_host
                    .restamp_chat_checkout(&existing.chat_id, cwd, None)
                    .await;
            }
            // A decision-model thread never receives a chat brief: each stage
            // visit calls its provider's decision API with structured questions
            // and records the mapped verdict through the same ledger path. The
            // thread is a decision thread because its harness answers decisions
            // — asked of the harness, never of its id.
            let decision_binding = self
                .workspace
                .chat(&existing.chat_id)
                .ok()
                .flatten()
                .and_then(|chat| chat.config)
                .filter(|config| {
                    self.registry
                        .resolve(config.harness)
                        .is_ok_and(|harness| !harness.decision_providers().is_empty())
                })
                .map(|config| zeron_proto::BotBinding {
                    harness: config.harness,
                    model: config.model.clone(),
                    reasoning: config.reasoning,
                });
            if let Some(binding) = decision_binding {
                let judged = self
                    .decide_decision_review(
                        store,
                        run,
                        &decision_role,
                        &existing.chat_id,
                        existing.subbot_id.clone(),
                        &binding,
                    )
                    .await?;
                let existing_chat = existing.chat_id.clone();
                let thread = judged
                    .thread(&decision_role)
                    .cloned()
                    .unwrap_or(existing);
                tracing::info!(run = %judged.id, review = %existing_chat,
                    role = %decision_role, stage = %run.stage,
                    "the decision model judged the stage over its provider's API");
                return Ok(ReviewOpen::Opened {
                    run: judged,
                    thread,
                });
            }
            let stage = run.stage.as_str();
            let briefed = existing.briefed_stage.as_deref() == Some(stage)
                && existing.briefed_visit == Some(run.visit_of(stage));
            if briefed && existing.sent_at.is_some() {
                return Ok(ReviewOpen::AlreadyOpen {
                    run: run.clone(),
                    thread: existing,
                });
            }
            let message_id = self.send_review_brief(run, &existing)?;
            // A new round of the same thread: the reviewer is one chat and
            // one ledger thread across rounds — its memory of earlier
            // findings is the point — so its first-class row goes back to
            // queued with the new brief's message id rather than reporting
            // the next verdict as the old round's result.
            self.reopen_review_thread(run, &existing, &message_id);
            let run = store
                .mark_thread_sent_with_message(
                    &run.id,
                    &decision_role,
                    &message_id,
                    Utc::now(),
                )
                .map_err(RpcError::Failed)?;
            let thread = run.thread(&decision_role).cloned().unwrap_or(existing);
            tracing::info!(run = %run.id, review = %thread.chat_id, stage = %run.stage,
                role = %decision_role, "the decision thread was briefed for a new round");
            return Ok(ReviewOpen::Opened { run, thread });
        }
        let parent_chat_id = run.chat_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "run {} names no working chat: a review thread is opened beside the chat that \
                 did the work",
                run.id
            ))
        })?;
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| {
                RpcError::Failed(format!("chat {parent_chat_id} is gone: no work to review"))
            })?;
        let bot = self.review_bot(run)?;
        // Admission (issue #406, #453): a review thread is a thread of the
        // work's bot, so it passes the same check a spawned one does and counts
        // against that bot's open threads — one reading of the cap for every
        // path that starts a bot thread, rather than a second copy of the rule
        // here. It was a way round the cap before #406. (The per-turn cap it
        // also used to bypass is gone: it refused ordinary work, and the open
        // cap is what bounds a runaway loop.)
        if let Some(threads) = self.doc_host.bot_threads() {
            let limits = self.resolved_thread_limits(&bot);
            let pending_intents = self
                .doc_host
                .spawn_intents()
                .map(|intents| intents.pending_of_bot(&bot.id))
                .unwrap_or(0);
            crate::bot_thread_spawn::admit_thread(&threads, &bot, &limits, pending_intents)
                .map_err(|error| RpcError::Failed(error.to_string()))?;
        }
        // Who decides, and what it runs: the stage's decision role resolves
        // through the one chain (issue #387, issue #641) — this bot's own
        // binding → the bot's thread model, with the acting subbot on its own
        // axis — and a declared role with no binding falls back to `reviewer`.
        // A caller that names the subbot keeps it, and its own model
        // configuration decides.
        let (resolved_role, subbot, binding) =
            match subbot.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(named) => {
                    let subbot = self.resolve_subbot(&bot, Some(named))?;
                    let binding = crate::subbots::actor_binding(subbot.as_ref(), &bot, None)
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    (decision_role.clone(), subbot, binding)
                }
                None => {
                    let rows = self
                        .workspace
                        .read_subbots()
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    let bindings = self
                        .workspace
                        .read_role_bindings()
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    // Priority: an explicit per-stage decision role that this
                    // bot actually binds is the stage's own override (identity
                    // and model); otherwise the bot's dedicated decision model
                    // supplies the model, with the decision role's (or the
                    // reviewer's) identity; otherwise the existing role chain.
                    let stage_role = template
                        .declared_decision_role(&run.stage)
                        .map(str::trim)
                        .filter(|role| !role.eq_ignore_ascii_case(REVIEWER_ROLE));
                    let stage_bound = stage_role.is_some_and(|role| {
                        bindings
                            .iter()
                            .any(|binding| binding.overrides(&bot.id) && binding.answers(role))
                    });
                    if stage_bound {
                        let role = stage_role.expect("stage_bound implies a role");
                        let resolved =
                            crate::subbots::resolve_role(&rows, &bindings, &bot, role, None)
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                        tracing::info!(run = %run.id, declared = %decision_role, role = %role,
                            note = %resolved.explanation(role),
                            "the stage's decision role resolved");
                        (role.to_string(), resolved.subbot, resolved.binding)
                    } else {
                        let (answered, mut resolved) = crate::subbots::resolve_decision_role(
                            &rows,
                            &bindings,
                            &bot,
                            &decision_role,
                        )
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                        let mut source = resolved.explanation(&answered);
                        // The device-wide common Decision Model wins over every
                        // bot's legacy per-bot value. A legacy per-bot value is
                        // still honored while the common setting is unset, so
                        // existing rows keep deciding as they did.
                        let common_decision = self.registry.decision_model();
                        if let Some(decision) = common_decision
                            .as_ref()
                            .or(bot.decision_model.as_ref())
                        {
                            resolved.binding = crate::bots::effective_binding(decision, None);
                            source = format!(
                                "decision model → {}/{}",
                                resolved.binding.harness.as_str(),
                                resolved
                                    .binding
                                    .model
                                    .as_deref()
                                    .unwrap_or("(harness default)")
                            );
                        }
                        tracing::info!(run = %run.id, declared = %decision_role, role = %answered,
                            note = %source, "the decision role resolved");
                        (answered, resolved.subbot, resolved.binding)
                    }
                }
            };
        // A decision model this device cannot run is refused here, by name,
        // rather than opening a thread whose every turn would fail: the role
        // binding still names the model, and no unreachable fallback quietly
        // swaps it for another one.
        let resolved_harness = self.registry.resolve(binding.harness).map_err(|error| {
            RpcError::Failed(format!(
                "the `{resolved_role}` role decides stage `{}` with {} / {}, which this device \
                 cannot run: {error}",
                run.stage,
                binding.harness.as_str(),
                binding.model.as_deref().unwrap_or("(harness default)"),
            ))
        })?;
        // A decision model that needs an API key is refused before a review
        // chat is made, so a missing key leaves no stray thread behind. The key
        // asked for is the one the binding's own provider issues: a Jev binding
        // with no Jev key is refused naming Jev, never offered Gemini's.
        if resolved_harness.decision_needs_api_key() {
            // No model named means the catalog's default (Gemini's), the same
            // provider `decide_for` resolves it to.
            let model = binding
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .unwrap_or(zeron_proto::decision::decision_default_model());
            // A model no provider answers is refused by `decide_for`, by name;
            // only a known provider with no key is refused here.
            if let Some(provider) = zeron_proto::decision::decision_provider_for(model)
                && self.agent_accounts.decision_api_key(provider.id).is_none()
            {
                return Err(RpcError::Failed(format!(
                    "the `{resolved_role}` role decides stage `{}` with {} / {}, which needs an API \
                     key on this device: add one in Settings → Providers under Decision Model → {}",
                    run.stage,
                    binding.harness.as_str(),
                    binding.model.as_deref().unwrap_or("(harness default)"),
                    provider.label,
                )));
            }
        }
        let review_chat_id = crate::new_id();
        // The thread's construction is what makes it a reviewer: the subbot's
        // binding, the run's own checkout (a review reads the work where it was
        // done — the run's cwd, not the chat row's, which for a bot's
        // conversation is its home: issue #297), and the actor's own read-only
        // capability through the generic subbot setting — a reviewer that cannot
        // write is a capability, not a promise.
        let mut config = crate::bots::conversation_config(&binding);
        if crate::subbots::actor_read_only(subbot.as_ref()) {
            config.sandbox = zeron_proto::SandboxLevel::ReadOnly;
        }
        config.plan = false;
        let review_cwd = run.cwd.clone().or_else(|| parent.cwd.clone());
        self.workspace
            .create_chat_hosted(
                &review_chat_id,
                parent.space_id.as_deref(),
                Some(&parent.device_id),
                Some(&parent.device_id),
                Some(config),
                review_cwd.clone(),
                Some(parent_chat_id.clone()),
                Some(zeron_proto::ChildKind::Subagent),
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let built = (|| -> Result<(), RpcError> {
            self.workspace
                .set_chat_bot(&review_chat_id, &bot.id)
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            // Written only when a named subbot acts: the ledger records the
            // identity the thread runs as, so the verdict's identity check
            // compares subbots rather than trusting a chat id alone.
            self.workspace
                .set_chat_subbot(&review_chat_id, subbot.as_ref().map(|s| s.id.as_str()))
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            self.workspace
                .rename_chat(
                    &review_chat_id,
                    &format!("Review · {} · {}", run.stage, run.task_id),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            Ok(())
        })();
        if let Err(error) = built {
            let _ = self.workspace.delete_chat(&review_chat_id);
            return Err(error);
        }
        // Stamp the reviewer's branch and source context from its checkout now,
        // so the row is right before its first dispatch (and on the same
        // checkout the run works in — issue #959).
        if let Some(cwd) = review_cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
        {
            self.doc_host
                .restamp_chat_checkout(&review_chat_id, cwd, None)
                .await;
        }
        let assigned = match store.begin_review(
            &run.id,
            &review_chat_id,
            subbot.as_ref().map(|s| s.id.clone()),
            Utc::now(),
        ) {
            Ok(assigned) => assigned,
            Err(error) => {
                // Nothing was written to the ledger: the chat made for it would
                // be a session nobody asked for.
                let _ = self.workspace.delete_chat(&review_chat_id);
                return Err(RpcError::Failed(error));
            }
        };
        let thread = assigned
            .thread(&decision_role)
            .cloned()
            .ok_or_else(|| RpcError::Failed("the decision thread was not recorded".into()))?;
        if !resolved_harness.decision_providers().is_empty() {
            let judged = self
                .decide_decision_review(
                    store,
                    &assigned,
                    &decision_role,
                    &review_chat_id,
                    subbot.as_ref().map(|s| s.id.clone()),
                    &binding,
                )
                .await?;
            let thread = judged
                .thread(&decision_role)
                .cloned()
                .unwrap_or(thread);
            tracing::info!(run = %judged.id, review = %review_chat_id, role = %decision_role,
                resolvedRole = %resolved_role,
                harness = binding.harness.as_str(),
                model = binding.model.as_deref().unwrap_or("-"),
                stage = %judged.stage,
                "the decision model judged the stage over its provider's API");
            return Ok(ReviewOpen::Opened {
                run: judged,
                thread,
            });
        }
        let message_id = self.send_review_brief(&assigned, &thread)?;
        self.register_review_thread(
            &assigned,
            &parent,
            &bot,
            subbot.as_ref(),
            &binding,
            &review_chat_id,
            &message_id,
        );
        let run = store
            .mark_thread_sent_with_message(
                &assigned.id,
                &decision_role,
                &message_id,
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let thread = run.thread(&decision_role).cloned().unwrap_or(thread);
        tracing::info!(run = %run.id, review = %review_chat_id, role = %decision_role,
            resolvedRole = %resolved_role,
            subbot = subbot.as_ref().map_or("-", |s| s.id.as_str()),
            harness = binding.harness.as_str(),
            model = binding.model.as_deref().unwrap_or("-"),
            stage = %run.stage, "a workflow decision thread was opened");
        Ok(ReviewOpen::Opened { run, thread })
    }

    /// The stage the engine walks the run into next, by itself (issue #301):
    /// the template's declared transition for this trigger, taken when the
    /// ledger allows it, and then whatever the new stage needs — the reviewer
    /// opened and briefed, or the run's own chat woken with the stage brief.
    ///
    /// The stage it leaves may declare forge steps (issue #292): they run here,
    /// before the move, exactly as they do at a hand-called `advance` — so the
    /// engine's own `implement → review` lands only when the pull request
    /// exists. A step the forge refuses stops the move like any other refusal:
    /// the run stays, the attempt is a `publications` row, and the refusal is
    /// the exception the run's chat is woken about.
    ///
    /// A refused move is not an error of the call that triggered it: the write
    /// it made is still recorded, and the refusal is the exception the parent is
    /// woken about. The reply says what happened so a caller reads the position
    /// instead of needing a second one.
    async fn drive(&self, store: &WorkflowStore, run: &WorkflowRun, on: TransitionOn) -> Driven {
        let mut driven = Driven::default();
        let template = workflows::template_of(run);
        // A live fan-out moves its stage only through the join (issue #89): the
        // artifacts of a fan-out stage land while the children are still
        // running, so the evidence cannot be complete yet.
        if run.live_fanout().is_some() {
            return driven;
        }
        // A template that declares no transitions is walked by its bot, exactly
        // as every template was before issue #301: the engine opens nothing and
        // takes nothing, so a run on such a template cannot stall waiting for a
        // step nobody takes.
        if template.transitions.is_empty() {
            return driven;
        }
        // A deposited destination decides the judged gate's OK move (issue
        // #1206): the reviewer's brief never carried it, and `OK`/advance goes
        // to the stage the parent handed the engine. A declared transition to
        // that stage still supplies its edge and cap; otherwise the move is
        // dynamic.
        if on == TransitionOn::Advance
            && template.is_judged(&run.stage)
            && let Some(dest) = run
                .destination
                .as_deref()
                .and_then(|stage| template.stage_name(stage))
            && run
                .unspent_verdict(&run.stage)
                .is_some_and(|verdict| verdict.verdict == Verdict::Advance)
        {
            let step = template
                .transitions
                .iter()
                .find(|step| {
                    step.from.eq_ignore_ascii_case(&run.stage)
                        && step.to.eq_ignore_ascii_case(dest)
                        && template
                            .transition_candidates(
                                &run.stage,
                                step.on,
                                run.path.as_deref(),
                                step.outcome.as_deref(),
                            )
                            .iter()
                            .any(|candidate| std::ptr::eq(*candidate, *step))
                })
                .cloned()
                .unwrap_or_else(|| zeron_proto::workflow::WorkflowTransition {
                    from: run.stage.clone(),
                    on: TransitionOn::Advance,
                    outcome: None,
                    to: dest.to_string(),
                    edge: None,
                    path: None,
                    when: None,
                });
            self.take_step(store, run, &step, TransitionOn::Advance, None, &mut driven)
                .await;
            return driven;
        }
        // An NG (loopBack) with no declared return edge returns the work to
        // the parent stage with the reviewer's notes (issue #1206): the parent
        // thread then decides the next node dynamically.
        if on == TransitionOn::LoopBack
            && template.is_judged(&run.stage)
            && (run.destination.is_some()
                || matches!(
                    workflows::select_transition(&template, run, TransitionOn::LoopBack, None),
                    workflows::TransitionSelection::None
                ))
        {
            let parent = run
                .history
                .iter()
                .rev()
                .find(|step| {
                    step.to.eq_ignore_ascii_case(&run.stage) && step.from.is_some()
                })
                .and_then(|step| step.from.clone())
                .or_else(|| template.entry_of(run.path.as_deref()).map(str::to_string))
                .unwrap_or_else(|| template.entry.clone());
            let step = zeron_proto::workflow::WorkflowTransition {
                from: run.stage.clone(),
                on: TransitionOn::LoopBack,
                outcome: None,
                to: parent,
                edge: None,
                path: None,
                when: None,
            };
            self.take_step(store, run, &step, TransitionOn::LoopBack, None, &mut driven)
                .await;
            return driven;
        }
        if on == TransitionOn::Deliverables {
            // The trigger is the stage's whole handover, not one row of it: a
            // stage that still owes a deliverable has triggered nothing, and a
            // wake about it would be an exception reported for a step that is
            // merely half-written (a stage declaring two deliverables writes
            // them one call at a time).
            if !evidence_complete(&template, run) {
                return driven;
            }
            if template.is_judged(&run.stage) {
                match self.open_review(store, run, None).await {
                    Ok(opened) => {
                        driven.review_opened = true;
                        driven.stage = Some(opened.run().stage.clone());
                    }
                    Err(error) => {
                        self.attention(store, run, &error.to_string(), false, &mut driven)
                    }
                }
                return driven;
            }
        }
        match workflows::select_transition(&template, run, on, None) {
            workflows::TransitionSelection::None => {}
            workflows::TransitionSelection::Refused { reason, for_person } => {
                self.attention(store, run, &reason, for_person, &mut driven);
            }
            workflows::TransitionSelection::Take(chosen) => {
                self.take_step(
                    store,
                    run,
                    &chosen.step,
                    on,
                    chosen.note.as_deref(),
                    &mut driven,
                )
                .await;
            }
        }
        driven
    }

    /// Resolve a workflow approval card (issue #745): record the person's
    /// verdict through the same ledger path `RecordWorkflowVerdict` uses
    /// (`judge: "person"`) and drive the declared transition, so a `confirm`
    /// gate still requires the person's word and an escalated verdict still
    /// waits for it.
    pub(crate) async fn resolve_workflow_input(
        &self,
        run_id: &str,
        verdict: &str,
        reason: &str,
    ) -> Result<(), String> {
        let store = self.workflow_store().map_err(|err| err.to_string())?;
        let run = store
            .get(run_id)
            .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
        let word = match verdict {
            "advance" => zeron_proto::Verdict::Advance,
            "loopBack" => zeron_proto::Verdict::LoopBack,
            "escalate" => zeron_proto::Verdict::Escalate,
            other => return Err(format!("unknown workflow verdict `{other}`")),
        };
        let judged = store
            .record_verdict(
                &run.id,
                word,
                None,
                reason,
                &[],
                &[],
                "person",
                None,
                None,
                Utc::now(),
            )
            .map_err(|err| err)?;
        let mut driven = Driven::default();
        match word {
            zeron_proto::Verdict::Advance => {
                let recorded_outcome = judged
                    .verdicts
                    .last()
                    .filter(|verdict| verdict.is_person())
                    .and_then(|verdict| verdict.outcome.clone());
                if let Some(outcome) = recorded_outcome.or_else(|| pending_person_outcome(&judged))
                {
                    driven = self.drive_outcome(&store, &judged, &outcome).await;
                } else {
                    driven = self.drive(&store, &judged, TransitionOn::Advance).await;
                }
            }
            zeron_proto::Verdict::LoopBack => {
                driven = self.drive(&store, &judged, TransitionOn::LoopBack).await;
            }
            zeron_proto::Verdict::Escalate => {}
        }
        let _ = driven;
        let settled = store.get(&judged.id).unwrap_or(judged);
        self.settle_task(&settled);
        Ok(())
    }

    /// Take a declared transition the engine's own driver decided on (issue
    /// #301), including a named outcome's route (issue #419): publish the
    /// stage's forge steps first, then move the run and tend the stage it lands
    /// in. A step the ledger refuses is recorded as the run's attention instead
    /// of an error, because the write that allowed it already succeeded.
    async fn take_step(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        step: &zeron_proto::workflow::WorkflowTransition,
        _on: TransitionOn,
        note_override: Option<&str>,
        driven: &mut Driven,
    ) {
        let gate_on = step.on;
        let note = note_override
            .map(str::to_string)
            .unwrap_or_else(|| match gate_on {
                TransitionOn::LoopBack => format!("the engine sent it back to `{}`", step.to),
                _ => format!("the engine moved it to `{}`", step.to),
            });
        // The gate `advance` enforces is this gate too (issue #292): a move the
        // ledger would refuse publishes nothing, and a forge step that refuses
        // keeps the run where it is — the refusal is the exception below, not a
        // step that pretends to have happened. A preview refusal is `advance`'s
        // own refusal, so it falls through to be named there.
        //
        // The one exception is a `confirm` workflow's wait for the person
        // (issue #338): the reviewer certifying `merge-proposal` is the stage's
        // judgment, and the forge is where the person reads it before deciding.
        // When the only thing refusing the last move is that wait, the stage's
        // declared steps run now, carrying the reviewer's verdict; the person's
        // later move finds the row already published at this stage visit and
        // does not post a second, relabelled one.
        let planned = store.preview_advance(&run.id, &step.to, step.edge.as_deref());
        let awaiting_person = planned.is_err()
            && store
                .awaiting_person(&run.id, &step.to, step.edge.as_deref())
                .unwrap_or(false);
        if planned.is_ok() || awaiting_person {
            match Box::pin(self.publish_stage(
                store,
                run,
                gate_on,
                &step.to,
                step.edge.as_deref(),
                Some(&note),
            ))
            .await
            {
                Ok(PublishGate::Cleared) => {}
                Ok(PublishGate::Parked { wait }) => {
                    driven.waiting = Some(wait.reason.clone());
                    driven.wait_id = Some(wait.id.clone());
                    return;
                }
                Err(refusal) => {
                    let from = run.clone();
                    self.attention(store, &from, &refusal.to_string(), false, driven);
                    return;
                }
            }
        }
        match store.advance(
            &run.id,
            &step.to,
            step.edge.as_deref(),
            Some(&note),
            Utc::now(),
        ) {
            Ok(moved) => {
                tracing::info!(run = %moved.id, from = %run.stage, to = %moved.stage,
                    on = %gate_on.as_str(), "the engine took a declared transition");
                driven.from = Some(run.stage.clone());
                driven.edge = step.edge.clone();
                driven.stage = Some(moved.stage.clone());
                self.enter_stage(store, &moved, &run.stage, true, driven).await;
                // The task the run walks follows it (issue #339): a run that
                // just reached its terminal stage closes its task here, at the
                // step that made it so.
                let settled = store.get(&moved.id).unwrap_or(moved);
                self.settle_task(&settled);
            }
            Err(refusal) => {
                let from = run.clone();
                // A move the person has to make is theirs to hear about
                // (issue #353): the worker cannot take it, and waking it would
                // ask the wrong chat.
                let for_person = store
                    .awaits_the_person(&run.id, Some(&step.to), step.edge.as_deref())
                    .unwrap_or(false);
                self.attention(store, &from, &refusal, for_person, driven);
            }
        }
    }

    /// The engine's own step for a judgment that named one of a stage's declared
    /// outcomes (issue #419): the template's `on: outcome` route of that name,
    /// taken by the same gate an `advance` is. A name the template does not route
    /// is the ledger's to refuse when the verdict was recorded, so this is only
    /// reached for a name that has a route; an outcome that names no move at all
    /// (`escalate`) is a durable wait and takes nothing.
    async fn drive_outcome(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        outcome: &str,
    ) -> Driven {
        let mut driven = Driven::default();
        let template = workflows::template_of(run);
        if run.live_fanout().is_some() || template.transitions.is_empty() {
            return driven;
        }
        // A deposited destination wins over the named outcome on both the OK
        // (advance) and NG (loopBack) verdicts (issue #1206): the parent chose
        // where the gate moves, and the reviewer judged only the criteria and
        // diff. An NG returns to the parent stage even when the verdict also
        // named an outcome, rather than following that outcome's route.
        if run.destination.is_some()
            && let Some(verdict) = run.unspent_verdict(&run.stage)
        {
            match verdict.verdict {
                Verdict::Advance => {
                    return self.drive(store, run, TransitionOn::Advance).await;
                }
                Verdict::LoopBack => {
                    return self.drive(store, run, TransitionOn::LoopBack).await;
                }
                Verdict::Escalate => {}
            }
        }
        // An entry outcome may name a route (`visual-parity`): select that
        // path now, so its path-qualified gates and merge mode are in force for
        // a run that named no path at start (issue #810).
        let run = if run.path.is_none()
            && template.entry.eq_ignore_ascii_case(&run.stage)
            && template
                .path(outcome)
                .is_some_and(|path| path.entry.eq_ignore_ascii_case(&run.stage))
        {
            store
                .set_path(&run.id, outcome, Utc::now())
                .unwrap_or_else(|_| run.clone())
        } else {
            run.clone()
        };
        let template = workflows::template_of(&run);
        match workflows::select_transition(&template, &run, TransitionOn::Outcome, Some(outcome)) {
            workflows::TransitionSelection::None => {}
            workflows::TransitionSelection::Refused { reason, for_person } => {
                self.attention(store, &run, &reason, for_person, &mut driven);
            }
            workflows::TransitionSelection::Take(chosen) => {
                self.take_step(
                    store,
                    &run,
                    &chosen.step,
                    TransitionOn::Outcome,
                    chosen.note.as_deref(),
                    &mut driven,
                )
                .await;
            }
        }
        driven
    }

    /// Whatever the stage the run just entered needs, without moving it again:
    /// the reviewer opened when a judged stage's evidence is already complete
    /// (an advance may land there with a deliverable that carries over, or with
    /// none declared), and otherwise the run's own chat woken with the brief —
    /// only when the engine is the one that moved it, so a hand-driven advance
    /// does not talk to the caller that just made it.
    async fn enter_stage(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        from: &str,
        wake: bool,
        driven: &mut Driven,
    ) {
        let template = workflows::template_of(run);
        if template.transitions.is_empty() {
            // The bot walks this template (the compatibility path): it opens its
            // own review and takes its own steps, as before issue #301.
            return;
        }
        if template.is_finished(&run.stage) {
            // The move into `done` is a result the run's chat has to hear
            // (issue #578): on an `auto` template the engine takes it on the
            // reviewer's verdict, and without this wake the worker's last
            // instruction is the stage brief from before the merge. A
            // hand-driven move is answered by the caller that made it, so only
            // the engine's own step wakes anyone.
            if wake {
                match self.brief_completion(run) {
                    Ok(true) => driven.woke_chat = true,
                    Ok(false) => {}
                    Err(error) => self.attention(store, run, &error.to_string(), false, driven),
                }
            }
            return;
        }
        if run.live_fanout().is_some() {
            return;
        }
        if template.is_judged(&run.stage) && evidence_complete(&template, run) {
            match self.open_review(store, run, None).await {
                Ok(_) => driven.review_opened = true,
                Err(error) => self.attention(store, run, &error.to_string(), false, driven),
            }
            return;
        }
        if wake {
            match self.brief_run_chat(run, from) {
                Ok(true) => driven.woke_chat = true,
                Ok(false) => {}
                Err(error) => self.attention(store, run, &error.to_string(), false, driven),
            }
        }
    }

    /// Issue a generic approval card (issue #745) for a workflow decision
    /// that only the person can make: the `confirm` gate's last word or an
    /// escalated judgment. The ledger row and the transcript part are created
    /// together; resolving it records the person's verdict through
    /// [`Self::resolve_workflow_input`] (the `RecordWorkflowVerdict` route).
    fn issue_workflow_input(
        &self,
        run: &WorkflowRun,
        kind: zeron_proto::UserInputKind,
        reason: &str,
    ) {
        let Some(ledger) = self.doc_host.input_ledger() else {
            return;
        };
        let now = crate::now_ms();
        if ledger
            .pending_consumer(&run.id, Some(&run.stage), kind, now)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        let stating = self.stating_chat(run);
        let Some(target_chat) = run.chat_id.clone().or_else(|| stating.clone()) else {
            return;
        };
        let parent_chat = stating.filter(|parent| parent != &target_chat);
        let template = workflows::template_of(run);
        let (header, title, options) = match kind {
            zeron_proto::UserInputKind::WorkflowEscalate => (
                "Escalated workflow judgment",
                "Decide this escalated workflow review",
                vec!["Yes".to_string(), "No".to_string()],
            ),
            zeron_proto::UserInputKind::WorkflowForceAdvance => (
                "Force-advance workflow",
                "Force-advance this workflow?",
                vec!["Yes".to_string(), "No".to_string()],
            ),
            _ => (
                "Approve workflow completion",
                "Approve finishing this workflow?",
                vec!["Yes".to_string(), "No".to_string()],
            ),
        };
        let consumer = json!({
            "workflowRunId": run.id,
            "stage": run.stage,
            "workflow": template.id,
        });
        let q = zeron_proto::UserInputQuestion {
            id: crate::new_id(),
            header: header.to_string(),
            question: reason.trim().to_string(),
            options: options.clone(),
            multi_select: false,
            prefill: None,
            multiline: false,
            note: None,
            kind,
            metadata: Some(zeron_proto::InputRequestMetadata {
                source_chat_id: Some(target_chat.clone()),
                source_run_id: Some(run.id.clone()),
                parent_chat_id: parent_chat.clone(),
                target: Some(zeron_proto::InputTarget::new(
                    "workflow-run",
                    run.id.clone(),
                )),
                reason: Some(reason.trim().chars().take(2_000).collect()),
                requires_human: true,
                expires_at: Some(now + crate::input_ledger::DEFAULT_INPUT_TTL_MS),
                title: Some(title.to_string()),
                consumer: Some(consumer),
                actions: vec![
                    zeron_proto::InputAction::new("approve", "Yes", "approve"),
                    zeron_proto::InputAction::new("deny", "No", "deny"),
                ],
                ..Default::default()
            }),
        };
        let bot_id = self
            .workspace
            .chat(&target_chat)
            .ok()
            .flatten()
            .and_then(|chat| chat.bot_id);
        let record = crate::input_ledger::record_from_questions(
            crate::new_id(),
            target_chat.clone(),
            Some(run.id.clone()),
            parent_chat,
            bot_id,
            vec![q],
            now,
        );
        match ledger.register(record, now) {
            Ok((saved, _)) => {
                if let Some(store) = self.doc_host.workflows() {
                    let _ = store.link_attention_request(
                        &run.id,
                        &run.stage,
                        &saved.id,
                        chrono::Utc::now(),
                    );
                }
                if let Err(err) = self.doc_host.emit_input_request(&target_chat, &saved) {
                    tracing::warn!(run = %run.id, chat = %target_chat, %err,
                        "workflow approval card could not be written to the transcript");
                }
            }
            Err(err) => {
                tracing::warn!(run = %run.id, %err, "workflow approval card could not be registered");
            }
        }
    }

    /// Write down the exception and wake the chat that owes the next step about
    /// it — once per stage visit (issue #301): the row is durable, so a restart
    /// does not say the same thing twice, and a run that was already told stays
    /// told.
    ///
    /// Which chat that is depends on who owes the step (issue #353). A
    /// transition the run's own thread can take — a capped loop, a deliverable
    /// still owed, a forge step that refused — is the worker's, and it is woken
    /// as it always was. A step only a person can decide (an escalated verdict,
    /// a `confirm` workflow's wait for its last word) is not the worker's to
    /// answer: the chat that started the work is woken instead, so the bot the
    /// person talks to is the one that asks them.
    fn attention(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        reason: &str,
        for_person: bool,
        driven: &mut Driven,
    ) {
        driven.waiting = Some(reason.to_string());
        // One exception per stage visit, except that a person-only wait always
        // supersedes an earlier worker exception on the same stage: the owed
        // deliverable settle hook records a worker attention on a judged stage
        // (e.g. `merge-proposal`), and once the deliverable is recorded the
        // person's later gate is a different wait the task must stand for.
        if let Some(existing) = run.attention_at(&run.stage)
            && (!for_person || existing.for_person)
        {
            return;
        }
        if let Err(error) =
            store.note_attention(&run.id, &run.stage, reason, for_person, Utc::now())
        {
            tracing::warn!(run = %run.id, error = %error, "the run's attention was not recorded");
            return;
        }
        // The task the run walks says so too (issue #339): a wait that only the
        // person can end is not work in flight, and the sidepane must not draw
        // it as such. Read back rather than patched here, so the row the
        // reconcile reads is the one on disk.
        if let Some(noted) = store.get(&run.id) {
            self.settle_task(&noted);
        }
        if for_person {
            let template = workflows::template_of(run);
            let escalated = run
                .unspent_verdict(&run.stage)
                .is_some_and(|verdict| !verdict.allows_a_move());
            let exhausted = template.loops.iter().any(|looped| {
                looped.limit.is_some_and(|limit| run.loop_count(&looped.edge) >= limit)
                    && template.transitions.iter().any(|step| {
                        step.from.eq_ignore_ascii_case(&run.stage)
                            && step
                                .edge
                                .as_deref()
                                .is_some_and(|edge| edge.eq_ignore_ascii_case(&looped.edge))
                    })
            });
            let kind = if escalated {
                Some(zeron_proto::UserInputKind::WorkflowEscalate)
            } else if template.merge_mode_for(run.path.as_deref())
                == zeron_proto::workflow::MergeMode::Confirm
                && reason.contains("`confirm`")
            {
                Some(zeron_proto::UserInputKind::WorkflowConfirm)
            } else if exhausted {
                Some(zeron_proto::UserInputKind::WorkflowForceAdvance)
            } else {
                None
            };
            if let Some(kind) = kind {
                self.issue_workflow_input(run, kind, reason);
            }
        }
        let woke = match (for_person, self.stating_chat(run)) {
            // The chat that started the work is the run's own: there is no
            // second context, and the exception is the worker's to read.
            (true, Some(person)) if person != run.chat_id.clone().unwrap_or_default() => {
                let prompt = person_brief(run, reason);
                self.push_prompt_to(&person, &prompt)
                    .map(|woke| (woke, true))
            }
            _ => {
                let prompt = exception_brief(run, reason);
                self.push_prompt(run, &prompt).map(|woke| (woke, false))
            }
        };
        match woke {
            Ok((true, to_person)) => {
                driven.woke_chat = true;
                driven.woke_person = to_person;
            }
            Ok((false, _)) => {}
            Err(error) => {
                tracing::warn!(run = %run.id, error = %error, "the chat owing the step was not woken");
            }
        }
    }

    /// The chat that started the work this run walks (issue #353): the task's
    /// own `parent_chat_id` — the bot conversation a person talks to — where the
    /// run belongs to a task, and the calling chat where it was started bare
    /// (`chat:<id>`, the identity a chat's own run carries).
    fn stating_chat(&self, run: &WorkflowRun) -> Option<String> {
        if let Some(task) = self
            .doc_host
            .tasks()
            .and_then(|tasks| tasks.get(&run.task_id))
        {
            return Some(task.parent_chat_id);
        }
        let caller = run
            .task_id
            .strip_prefix("chat:")
            .map(str::to_string)
            .or_else(|| run.chat_id.clone())?;
        Some(caller)
    }

    /// Wake the run's own chat with the stage it was moved into (issue #301):
    /// the bot's context holds the work, not the orchestration, so a move out of
    /// its stage is one prompt about the new stage and nothing else.
    fn brief_run_chat(&self, run: &WorkflowRun, from: &str) -> Result<bool, RpcError> {
        let prompt = stage_brief(run, &workflows::template_of(run), from);
        self.push_prompt(run, &prompt)
    }

    /// Wake the run's own chat when the run has just reached its terminal stage
    /// (issue #578): the chat that did the work is the one that reports it, and
    /// it must not be left asking the person to approve a merge the engine has
    /// already made.
    fn brief_completion(&self, run: &WorkflowRun) -> Result<bool, RpcError> {
        let prompt = completion_brief(run, &workflows::template_of(run));
        self.push_prompt(run, &prompt)
    }

    /// Queue a prompt in the run's chat, as its next turn. Returns whether there
    /// was a chat to wake: a run recorded against a task id with no chat is
    /// walked by the app, and there is nobody to brief.
    fn push_prompt(&self, run: &WorkflowRun, prompt: &str) -> Result<bool, RpcError> {
        match run.chat_id.clone() {
            Some(chat_id) => self.push_prompt_to(&chat_id, prompt),
            None => Ok(false),
        }
    }

    /// Queue a prompt in one chat, as its next turn: the run's own thread or
    /// — for a step only a person can take (issue #353) — the conversation that
    /// started the work.
    ///
    /// A chat that is a bot's thread goes back to `queued` under the turn's
    /// message id (issue #375): a loop back is a new turn in a thread whose
    /// last one settled it `completed`, and a row left settled reads as Done
    /// in the task list while its chat is working. Reopened the way
    /// `reopen_review_thread` reopens the reviewer's row, the supervisor
    /// watches the new turn and settles it with that turn's result rather than
    /// reporting the old round's.
    fn push_prompt_to(&self, chat_id: &str, prompt: &str) -> Result<bool, RpcError> {
        let Some(request) = self.doc_host.request_from_chat_row(chat_id, prompt) else {
            return Ok(false);
        };
        let message_id = crate::new_id();
        self.doc_host
            .queue_command(
                chat_id,
                super::SessionCommandPayload::Run {
                    request,
                    message_id: message_id.clone(),
                },
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        self.reopen_briefed_thread(chat_id, &message_id);
        Ok(true)
    }

    /// A thread the engine is briefing again: its first-class row goes back to
    /// queued under the new turn's message id (issue #375). Only a settled row
    /// moves — a thread that never settled is already being watched — and a
    /// chat that is no thread at all (the bot's own conversation) has no row
    /// to reopen.
    fn reopen_briefed_thread(&self, chat_id: &str, message_id: &str) {
        let Some(threads) = self.doc_host.bot_threads() else {
            return;
        };
        threads.reopen(chat_id, message_id);
    }

    /// Where the transcript draws a run's threads' chips (issue #352): the
    /// conversation turn that started the task, which is where the person
    /// reads the work being handed out. A thread is parented to the chat that
    /// did the work — the implement → review edge (ADR 0062) — and that chat's
    /// turn is no message of the conversation's transcript, so the row carries
    /// the anchor beside its parent. A run walking a chat with no task of its
    /// own (`chat:<id>`) has no such turn: its threads keep the spawn's place.
    fn chip_anchor(&self, run: &WorkflowRun) -> Option<(String, String)> {
        let task = self.doc_host.tasks()?.get(&run.task_id)?;
        let turn = task.parent_turn_id.clone()?;
        Some((task.parent_chat_id.clone(), turn))
    }

    /// Write the review thread into the same first-class ledger a spawned
    /// thread lives in (issue #340): the row `ListBotThreads` answers with
    /// and the task's thread list joins, parented to the chat that did the
    /// work — that parent is the implement → review edge. The ledger's own
    /// bookkeeping stays `begin_review`'s. The row is born sent: the brief
    /// a thread's supervisor would send is the workflow's own
    /// (`send_review_brief`), whose message id it carries, so the
    /// supervisor only watches the turn's end and queues the
    /// `[result for …]` turn the way it does for any thread. And the task
    /// that holds the work holds the reviewer's chat too, so a task's
    /// detail reads implementer and reviewer as its threads.
    fn register_review_thread(
        &self,
        run: &WorkflowRun,
        parent: &zeron_proto::Chat,
        bot: &zeron_proto::Bot,
        subbot: Option<&zeron_proto::Subbot>,
        binding: &zeron_proto::BotBinding,
        review_chat_id: &str,
        message_id: &str,
    ) {
        let Some(threads) = self.doc_host.bot_threads() else {
            tracing::warn!(run = %run.id, review = %review_chat_id,
                "no bot-threads ledger: the review thread runs unlisted");
            return;
        };
        let now = Utc::now();
        // Where it ran, recorded as a spawned thread's is: the space the
        // work's chat stands in, and the run's own checkout for the folder
        // (a review reads the work where it was done, not the chat row's
        // home cwd — issue #297).
        let workspace = parent
            .space_id
            .as_deref()
            .and_then(|space_id| self.workspace.space(space_id).ok().flatten())
            .map(|space| BotThreadWorkspace {
                space_id: space.id.clone(),
                name: space.display_name().to_string(),
                path: run.cwd.clone().or_else(|| parent.cwd.clone()),
            });
        let anchor = self.chip_anchor(run);
        let thread = threads.insert(BotThread {
            thread_id: crate::new_id(),
            bot_id: bot.id.clone(),
            parent_chat_id: parent.id.clone(),
            parent_turn_id: crate::delegation::current_turn(
                &self.doc_host,
                Some(&self.sessions),
                &parent.id,
            ),
            chip_chat_id: anchor.as_ref().map(|(chat, _)| chat.clone()),
            chip_turn_id: anchor.map(|(_, turn)| turn),
            child_chat_id: review_chat_id.to_string(),
            device_id: parent.device_id.clone(),
            title: self.review_title(run),
            brief: self.review_brief(run),
            harness: binding.harness,
            model: binding.model.clone(),
            reasoning: binding.reasoning,
            workspace,
            subbot_id: subbot.map(|subbot| subbot.id.clone()),
            status: BotThreadStatus::Queued,
            message_id: message_id.to_string(),
            continued: false,
            spawn_id: None,
            sent_at: Some(now),
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id: None,
        });
        // The per-task cap as the work's bot resolves it (issue #406): its own
        // override, else this device's, then the constant.
        let max_per_task = self.resolved_thread_limits(bot).max_per_task as usize;
        if let Some(tasks) = self.doc_host.tasks()
            && let Err(error) = tasks.attach_thread(
                &run.task_id,
                TaskThread {
                    thread_id: thread.thread_id.clone(),
                    chat_id: review_chat_id.to_string(),
                    added_at: now,
                },
                max_per_task,
                now,
            )
        {
            // A run walking a chat with no task of its own (`chat:<id>`)
            // has no container to attach to; the thread is listed either
            // way, so the refusal is a note, not a failure.
            tracing::debug!(run = %run.id, task = %run.task_id, %error,
                "the review thread was not attached to a task");
        }
    }

    /// A briefed-again round of a run's standing review thread: the row
    /// goes back to queued under the new brief's message id — a row left
    /// settled would either report the next verdict as the old round's
    /// result or, with an old `created_at`, settle on the last turn's
    /// outcome before the new one runs. The chat's own title names the
    /// stage under review again too.
    fn reopen_review_thread(&self, run: &WorkflowRun, thread: &WorkflowThread, message_id: &str) {
        let title = self.review_title(run);
        if let Err(error) = self.workspace.rename_chat(&thread.chat_id, &title) {
            tracing::warn!(run = %run.id, review = %thread.chat_id, %error,
                "the review thread's chat could not be retitled for its new stage");
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return;
        };
        let Some(row) = threads.of_child(&thread.chat_id) else {
            // A review thread made before it was listed — or one whose row
            // was lost between the chat's and the row's writes — is listed on
            // this round's brief rather than running unseen for the run's
            // life.
            let healed = run.chat_id.as_deref().and_then(|chat_id| {
                let parent = self.workspace.chat(chat_id).ok().flatten()?;
                let bot = self.review_bot(run).ok()?;
                let (subbot, binding) = match thread
                    .subbot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    Some(id) => {
                        let subbot = self.resolve_subbot(&bot, Some(id)).ok()?;
                        let binding =
                            crate::subbots::actor_binding(subbot.as_ref(), &bot, None).ok()?;
                        (subbot, binding)
                    }
                    None => {
                        let rows = self.workspace.read_subbots().ok()?;
                        let bindings = self.workspace.read_role_bindings().ok()?;
                        let (_, resolved) = crate::subbots::resolve_decision_role(
                            &rows,
                            &bindings,
                            &bot,
                            &thread.role,
                        )
                        .ok()?;
                        (resolved.subbot, resolved.binding)
                    }
                };
                Some((parent, bot, subbot, binding))
            });
            let Some((parent, bot, subbot, binding)) = healed else {
                tracing::warn!(run = %run.id, review = %thread.chat_id,
                    "the review thread's first-class row could not be written");
                return;
            };
            self.register_review_thread(
                run,
                &parent,
                &bot,
                subbot.as_ref(),
                &binding,
                &thread.chat_id,
                message_id,
            );
            return;
        };
        let brief = self.review_brief(run);
        let turn = crate::delegation::current_turn(
            &self.doc_host,
            Some(&self.sessions),
            &row.parent_chat_id,
        );
        let anchor = self.chip_anchor(run);
        let now = Utc::now();
        threads.update_thread(&row.thread_id, |thread| {
            thread.status = BotThreadStatus::Queued;
            thread.message_id = message_id.to_string();
            thread.parent_turn_id = turn;
            // (The new round's chip stands where the row's does: the task's
            // starting turn has not moved.)
            thread.chip_chat_id = anchor.as_ref().map(|(chat, _)| chat.clone());
            thread.chip_turn_id = anchor.map(|(_, turn)| turn);
            thread.title = title;
            thread.brief = brief;
            thread.sent_at = Some(now);
            thread.created_at = now;
            thread.settled_at = None;
            thread.result_turn_id = None;
        });
    }

    /// The name the review thread's row and chat carry: the stage being
    /// judged and the task the work is for — its title where the run walks
    /// a real task, its id where it does not.
    fn review_title(&self, run: &WorkflowRun) -> String {
        let task = self
            .doc_host
            .tasks()
            .and_then(|tasks| tasks.get(&run.task_id))
            .map(|task| task.title)
            .unwrap_or_else(|| run.task_id.clone());
        format!("Review · {} · {}", run.stage, task)
    }

    /// The brief a review thread is sent: the frozen criteria, the deliverables
    /// it reads (with where their content lives), and the one call it makes.
    fn review_brief(&self, run: &WorkflowRun) -> String {
        let template = workflows::template_of(run);
        let root = self
            .doc_host
            .workflows()
            .map(|store| store.artifact_root())
            .unwrap_or_default();
        let mut prompt = String::new();
        prompt.push_str(&format!(
            "You are the reviewer thread for workflow run {} (`{}` workflow), stage `{}` \
             (visit {}).\n\n\
             This thread is yours and persists across this task's review rounds. You did not do \
             this work, and your only write in the run is the verdict below. Your memory does not \
             carry between tasks — this thread is the continuity, and each brief restates the \
             evidence for the stage under review. Read the deliverables in full — the whole file, \
             not its summary — then judge whether the stage is complete against the frozen \
             acceptance criteria.\n\n",
            run.id,
            run.workflow,
            run.stage,
            run.visit_of(&run.stage)
        ));
        prompt.push_str("Frozen acceptance criteria (agreed before the work started):\n");
        if run.criteria.is_empty() {
            prompt.push_str("- (none were frozen: say so in your reason, and escalate)\n");
        }
        for criterion in &run.criteria {
            prompt.push_str(&format!("- {criterion}\n"));
        }
        prompt.push_str(&format!(
            "\nDeliverables handed over (stage `{}` declares {}):\n",
            run.stage,
            if template.produces(&run.stage).is_empty() {
                "no deliverable of its own".to_string()
            } else {
                template.produces(&run.stage).join(", ")
            }
        ));
        if run.artifacts.is_empty() {
            prompt.push_str("- (the run has handed over nothing yet)\n");
        }
        for artifact in &run.artifacts {
            prompt.push_str(&format!(
                "- `{}` (stage `{}`): {}\n  file: {}\n",
                artifact.name,
                artifact.stage,
                if artifact.summary.trim().is_empty() {
                    "no summary"
                } else {
                    artifact.summary.trim()
                },
                root.join(&artifact.file).display()
            ));
        }
        prompt.push_str(
            "\nWhat a review is here: an attempt to break the change, and only proof counts. \
             Hold the report's intent up against the change: the question is not whether it is \
             tidy, it is whether it does the task and where it breaks. Look for the case the \
             criteria imply that the report never exercised, the boundary the change moved, the \
             state it assumed cannot happen, and any claim in the report the tree contradicts. \
             A finding is a finding only when a run proves it: the command, what it printed, and \
             what the criteria require instead. Rerun the verification the report says it ran — a \
             sentence saying it passed is not the pass. Drop what you could not reproduce (a \
             repro you could not run belongs in `reason` as a question, not as a scored failure); \
             `no verified findings` is a legitimate `advance`, and an inconclusive check is not \
             a pass. Judge the diff as well as the behaviour: the smallest change that meets the \
             criteria is the standard, so a line no criterion needs is a finding, while style, \
             naming and structure that would need a future change to matter are not this round's.\n",
        );
        let declared_outcomes = template.outcomes(&run.stage);
        let outcomes: Vec<&String> = declared_outcomes
            .iter()
            .filter(|outcome| {
                if template.entry.eq_ignore_ascii_case(&run.stage)
                    && let Some(frozen) = run.path.as_deref()
                    && let Some(route) = template.path(outcome.as_str())
                    && route.entry.eq_ignore_ascii_case(&run.stage)
                {
                    route.name.eq_ignore_ascii_case(frozen)
                } else {
                    true
                }
            })
            .collect();
        if !outcomes.is_empty() {
            let routes: Vec<String> = outcomes
                .iter()
                .map(|outcome| match template.outcome_transition_on_path(
                    &run.stage,
                    outcome.as_str(),
                    run.path.as_deref(),
                ) {
                    Some(step) => format!("{outcome} → {}", step.to),
                    None => (*outcome).clone(),
                })
                .collect();
            let concludes: Vec<String> = outcomes
                .iter()
                .filter(|outcome| {
                    template
                        .outcome_transition_on_path(
                            &run.stage,
                            outcome.as_str(),
                            run.path.as_deref(),
                        )
                        .is_some_and(|step| template.is_finished(&step.to))
                })
                .map(|outcome| (*outcome).clone())
                .collect();
            prompt.push_str(&format!(
                "\nThis stage is judged with one of its declared outcomes (issue #419): {}. \
                 Name one in `outcome` and the template routes it to that step{}.\
                 A word the stage does not declare is refused, and nothing moves.\n",
                routes.join(", "),
                if concludes.is_empty() {
                    String::new()
                } else {
                    format!(
                        " — `{}` ends the run, so a run that concludes there needs no merge \
                         proposal",
                        concludes.join("`, `")
                    )
                }
            ));
        }
        if let Some(note) = finishing_note(&template, &run.stage, run.path.as_deref(), true) {
            prompt.push('\n');
            prompt.push_str(&note);
        }
        prompt.push_str(
            "\nWhen you have read them, call `workflow_verdict` once:\n\
             - `verdict`: `OK` / `advance` (the stage is complete), `NG` / `loopBack` (it needs \
             another round, with your notes) or `escalate` (it cannot be judged here, or the \
             person has to decide);\n\
             - `outcome`: one of this stage's declared outcomes above, when it lists any;\n\
             - `reason`: what you checked and what you found, in your words;\n\
             - `inputs`: the deliverable names you judged;\n\
             - `scores`: one row per acceptance criterion you can judge — `criterion`, a `pass` \
             (true/false) or a 0-100 `score`, and a `note` saying what you found for it. Score \
             the criteria; do not flatten them into one sentence. Leave `scores` out only when \
             the criteria cannot be scored one by one, and say why in `reason`.\n\n\
             You may read the run itself with `workflow_state` (the stage, the frozen criteria, \
             the history) and the procedure with `workflow_skill`. Do not edit anything, do not \
             try to move the run, and do not record a verdict you did not reach by reading.",
        );
        prompt
    }

    /// The shared input and typed questions for one judged stage over the
    /// decision API. The three question types map onto the existing
    /// verdict contract: `choice` picks the stage's outcome (or the bare
    /// advance/loopBack/escalate verdict), `noul` says whether each frozen
    /// acceptance criterion holds, and `score` rates how fully it holds on a
    /// five-level rubric mapped to the ledger's 0-100 score.
    fn decision_input(&self, run: &WorkflowRun) -> String {
        let template = workflows::template_of(run);
        let root = self
            .doc_host
            .workflows()
            .map(|store| store.artifact_root())
            .unwrap_or_default();
        let mut input = String::new();
        input.push_str(&format!(
            "You are judging workflow run {} (`{}` workflow), stage `{}` (visit {}).\n\
             Decide whether the stage is complete against the frozen acceptance criteria.\n\n\
             Frozen acceptance criteria:\n",
            run.id,
            run.workflow,
            run.stage,
            run.visit_of(&run.stage)
        ));
        if run.criteria.is_empty() {
            input.push_str("- (none were frozen)\n");
        }
        for criterion in &run.criteria {
            input.push_str(&format!("- {criterion}\n"));
        }
        input.push_str(&format!(
            "\nDeliverables handed over (stage `{}` declares {}):\n",
            run.stage,
            if template.produces(&run.stage).is_empty() {
                "no deliverable of its own".to_string()
            } else {
                template.produces(&run.stage).join(", ")
            }
        ));
        if run.artifacts.is_empty() {
            input.push_str("- (the run has handed over nothing yet)\n");
        }
        // Keep the API request within its 262,144-token context window: a very
        // large deliverable is read up to a bounded share, not sent whole.
        const MAX_ARTIFACT_CHARS: usize = 60_000;
        for artifact in &run.artifacts {
            input.push_str(&format!(
                "\n- `{}` (stage `{}`): {}\n",
                artifact.name,
                artifact.stage,
                if artifact.summary.trim().is_empty() {
                    "no summary"
                } else {
                    artifact.summary.trim()
                }
            ));
            let path = root.join(&artifact.file);
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    let content: String = content.chars().take(MAX_ARTIFACT_CHARS).collect();
                    input.push_str("```\n");
                    input.push_str(&content);
                    if !content.ends_with('\n') {
                        input.push('\n');
                    }
                    input.push_str("```\n");
                }
                Err(error) => {
                    input.push_str(&format!("(content unreadable at {}: {error})\n", path.display()));
                }
            }
        }
        input
    }

    fn decision_questions(&self, run: &WorkflowRun) -> serde_json::Value {
        let template = workflows::template_of(run);
        let declared = template.outcomes(&run.stage);
        let mut options = serde_json::Map::new();
        if declared.is_empty() {
            options.insert(
                "advance".into(),
                json!("The stage's work is complete: advance to the next stage."),
            );
            options.insert(
                "loopBack".into(),
                json!("The work needs another round: loop back for a fix."),
            );
            options.insert(
                "escalate".into(),
                json!("The judgment cannot decide: escalate to the person."),
            );
        } else {
            for outcome in declared {
                let description = match template.outcome_transition_on_path(
                    &run.stage,
                    outcome.as_str(),
                    run.path.as_deref(),
                ) {
                    Some(step) => format!("Choose outcome `{outcome}`: routes to stage `{}`.", step.to),
                    None => format!("Choose outcome `{outcome}`."),
                };
                options.insert(outcome.clone(), json!(description));
            }
            // A judged stage that declares outcomes keeps the machine's bare
            // verdict triggers too when the template routes them: `loopBack`
            // (back to fix) and a bare `advance` are part of the same verdict
            // contract, so the Decision model must be able to choose them.
            let routes_bare = |on: TransitionOn| {
                template.transitions.iter().any(|step| {
                    step.from.eq_ignore_ascii_case(&run.stage) && step.on == on
                })
            };
            let already = |word: &str| {
                declared
                    .iter()
                    .any(|outcome| outcome.eq_ignore_ascii_case(word))
            };
            if routes_bare(TransitionOn::LoopBack) && !already("loopBack") {
                options.insert(
                    "loopBack".into(),
                    json!("Choose bare verdict `loopBack`: the work needs another round and the stage loops back."),
                );
            }
            if routes_bare(TransitionOn::Advance) && !already("advance") {
                options.insert(
                    "advance".into(),
                    json!("Choose bare verdict `advance`: the stage's work is complete and the stage advances."),
                );
            }
        }
        let mut questions = serde_json::Map::new();
        questions.insert(
            "verdict".into(),
            json!({
                "type": "choice",
                "instructions": format!(
                    "Which verdict or declared outcome applies to stage `{}` of workflow run {}?",
                    run.stage, run.id
                ),
                "criteria": serde_json::Value::Object(options),
            }),
        );
        for (index, criterion) in run.criteria.iter().enumerate() {
            questions.insert(
                format!("criterion_{index}_pass"),
                json!({
                    "type": "noul",
                    "instructions": format!(
                        "Does the delivered work satisfy this acceptance criterion? {criterion}"
                    ),
                    "criteria": {
                        "true_description": format!("The delivered work satisfies: {criterion}"),
                        "false_description": format!("The delivered work does not satisfy: {criterion}"),
                    },
                }),
            );
            questions.insert(
                format!("criterion_{index}_score"),
                json!({
                    "type": "score",
                    "instructions": format!(
                        "Rate how fully the delivered work satisfies this acceptance criterion: {criterion}"
                    ),
                    "criteria": [
                        "Does not meet the criterion at all.",
                        "Meets the criterion barely or only partly.",
                        "Meets the criterion with gaps.",
                        "Meets the criterion.",
                        "Exceeds the criterion fully.",
                    ],
                }),
            );
        }
        serde_json::Value::Object(questions)
    }

    fn decision_answer_choice(answer: &serde_json::Value) -> Option<String> {
        answer
            .get("choice")
            .and_then(serde_json::Value::as_str)
            .or_else(|| answer.get("value").and_then(serde_json::Value::as_str))
            .map(str::to_string)
    }

    fn decision_answer_noul(answer: &serde_json::Value) -> Option<f64> {
        answer
            .get("noul")
            .and_then(serde_json::Value::as_f64)
            .or_else(|| {
                answer
                    .get("pass")
                    .and_then(serde_json::Value::as_bool)
                    .map(|pass| if pass { 1.0 } else { 0.0 })
            })
            .or_else(|| answer.as_f64())
    }

    fn decision_answer_score(answer: &serde_json::Value) -> Option<f64> {
        answer
            .get("score")
            .and_then(serde_json::Value::as_f64)
            .or_else(|| answer.get("value").and_then(serde_json::Value::as_f64))
            .or_else(|| answer.as_f64())
    }

    /// Execute one judged stage on a decision model: call the Decisions API,
    /// map its answers through the existing verdict/outcome validation
    /// (`record_verdict`) and drive the transition a recorded verdict allows.
    async fn decide_decision_review(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        role: &str,
        review_chat_id: &str,
        subbot_id: Option<String>,
        binding: &zeron_proto::BotBinding,
    ) -> Result<WorkflowRun, RpcError> {
        let harness = self.registry.resolve(binding.harness).map_err(|error| {
            RpcError::Failed(format!(
                "the `{role}` role decides stage `{}` with {} / {}, which this device cannot run: {error}",
                run.stage,
                binding.harness.as_str(),
                binding.model.as_deref().unwrap_or("(harness default)"),
            ))
        })?;
        // The provider the binding names (no model named means the catalog's
        // default provider, Gemini's), and the judge as a refusal names it:
        // "TypeSafe AI Jev (jev-latest)" — a refusal must not blame Gemini.
        let model = binding.model.as_deref().unwrap_or_default().trim();
        let resolved_model = if model.is_empty() {
            zeron_proto::decision::decision_default_model()
        } else {
            model
        };
        let provider = zeron_proto::decision::decision_provider_for(resolved_model);
        let provider_label = provider
            .map(|provider| provider.label)
            .unwrap_or("the decision model");
        let key = provider.and_then(|provider| self.agent_accounts.decision_api_key(provider.id));
        let input = self.decision_input(run);
        let questions = self.decision_questions(run);
        let answers = harness
            .decide_for(key.as_deref(), binding.model.as_deref(), &input, questions)
            .await
            .map_err(|error| {
                RpcError::Failed(format!(
                    "{provider_label} could not judge stage `{}` of run {}: {error}",
                    run.stage, run.id
                ))
            })?;
        let Some(answers_obj) = answers.as_object() else {
            return Err(RpcError::Failed(format!(
                "{provider_label} returned malformed answers: expected a map by question id"
            )));
        };
        let verdict_answer = answers_obj
            .get("verdict")
            .or_else(|| {
                answers_obj
                    .values()
                    .find(|answer| answer.get("type").and_then(serde_json::Value::as_str) == Some("choice"))
            })
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "{provider_label} returned no answer for the stage verdict question"
                ))
            })?;
        let chosen = Self::decision_answer_choice(verdict_answer).ok_or_else(|| {
            RpcError::Failed(format!(
                "{provider_label}'s verdict answer names no choice"
            ))
        })?;
        let template = workflows::template_of(run);
        let declared = template.outcomes(&run.stage);
        let (verdict, outcome) = if declared.is_empty() {
            let verdict = Verdict::parse(&chosen).ok_or_else(|| {
                RpcError::Failed(format!(
                    "{provider_label} chose `{chosen}`, which is not a verdict: use advance, loopBack or escalate"
                ))
            })?;
            (verdict, None)
        } else if let Some(outcome) = declared
            .iter()
            .find(|known| known.eq_ignore_ascii_case(chosen.trim()))
            .cloned()
        {
            let verdict = Verdict::parse(&outcome).unwrap_or(Verdict::Advance);
            (verdict, Some(outcome))
        } else if let Some(verdict) = Verdict::parse(&chosen) {
            // A bare verdict (for example `loopBack` on a stage that declares
            // outcomes but also routes the loopBack trigger): record_verdict
            // validates whether the stage actually routes that bare trigger.
            (verdict, None)
        } else {
            return Err(RpcError::Failed(format!(
                "{provider_label} chose `{chosen}`, which is not an outcome or verdict of stage `{}`: it declares {} — a word the stage does not declare routes nowhere, and nothing was moved or counted",
                run.stage,
                declared.join(", ")
            )));
        };

        let mut scores: Vec<WorkflowScore> = Vec::new();
        let mut score_notes: Vec<String> = Vec::new();
        for (index, criterion) in run.criteria.iter().enumerate() {
            let pass_answer = answers_obj.get(&format!("criterion_{index}_pass"));
            let score_answer = answers_obj.get(&format!("criterion_{index}_score"));
            let pass = match pass_answer {
                Some(answer) => match Self::decision_answer_noul(answer) {
                    Some(probability) => Some(probability >= 0.5),
                    None => {
                        return Err(RpcError::Failed(format!(
                            "{provider_label}'s answer for criterion `{criterion}` has no pass probability or `noul`"
                        )));
                    }
                },
                None => None,
            };
            let score = match score_answer {
                Some(answer) => match Self::decision_answer_score(answer) {
                    Some(value) => {
                        // The five-level rubric is indexed 0..=4; map it into
                        // the ledger's 0-100 score. Both decision APIs report
                        // `score` as a position on the level indices, so this
                        // `0..=4 → 0..100` mapping is right for both only
                        // because this rubric has exactly five levels: a
                        // rubric with another level count must normalize by
                        // `levels - 1` here, where the rubric is built (the
                        // harness cannot know the rubric). A value already on
                        // the 0-100 scale is accepted when a peer returns it so.
                        let mapped = if (0.0..=4.0).contains(&value) {
                            value / 4.0 * 100.0
                        } else {
                            value
                        };
                        Some(mapped.round().clamp(0.0, 100.0) as u32)
                    }
                    None => {
                        return Err(RpcError::Failed(format!(
                            "{provider_label}'s answer for criterion `{criterion}` has no numeric `score`"
                        )));
                    }
                },
                None => None,
            };
            if pass.is_some() || score.is_some() {
                let mut note_bits = Vec::new();
                if let Some(probability) = pass_answer.and_then(Self::decision_answer_noul) {
                    note_bits.push(format!("P(pass)={probability:.2}"));
                }
                if let Some(value) = score_answer.and_then(Self::decision_answer_score) {
                    note_bits.push(format!("expected level {value:.2}"));
                }
                let note = note_bits.join(", ");
                let row = WorkflowScore {
                    criterion: criterion.clone(),
                    pass,
                    score,
                    note,
                };
                score_notes.push(format!(
                    "{criterion}: {} / score {}",
                    row.pass.map(|p| if p { "pass" } else { "fail" }).unwrap_or("-"),
                    row.score.map(|s| s.to_string()).unwrap_or_else(|| "-".into())
                ));
                scores.push(row);
            }
        }
        // The judge is named by its provider and the model that answered
        // (`decide_for` refuses a model no provider here offers, so the
        // binding's own is the one that did, whether pinned or the default).
        let judge = match provider {
            Some(provider) => {
                // A binding naming the provider alone sends the provider's
                // listed model, so the reason names that model, not the group.
                let answered = if model.is_empty() || model.eq_ignore_ascii_case(provider.id) {
                    provider.model
                } else {
                    model
                };
                format!("{} ({answered})", provider.label)
            }
            None => format!("the decision model ({model})"),
        };
        let reason = if score_notes.is_empty() {
            format!(
                "{judge} judged stage `{}`: chose `{}`.",
                run.stage, chosen
            )
        } else {
            format!(
                "{judge} judged stage `{}`: chose `{}`. {}",
                run.stage,
                chosen,
                score_notes.join("; ")
            )
        };
        let judged = store
            .record_verdict(
                &run.id,
                verdict,
                outcome.as_deref(),
                &reason,
                &[],
                &scores,
                review_chat_id,
                Some(review_chat_id),
                subbot_id.as_deref(),
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let judged = store
            .mark_thread_sent(
                &judged.id,
                role,
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let recorded = judged.verdicts.last().cloned();
        let word = recorded.as_ref().map(|row| row.word().to_string());
        let moves = recorded.as_ref().is_some_and(|row| row.allows_a_move());
        let mut driven = Driven::default();
        match word.as_deref() {
            Some(_) if !moves => {
                self.attention(
                    store,
                    &judged,
                    &format!(
                        "the reviewer of stage `{}` escalated ({}): {} — the run does not move on an escalated verdict, and the person is the one who decides",
                        judged.stage,
                        word.as_deref().unwrap_or_default(),
                        reason
                    ),
                    true,
                    &mut driven,
                );
                Ok(store.get(&judged.id).unwrap_or(judged))
            }
            Some(word) if outcome.is_some() => {
                let chosen = outcome.as_deref().unwrap_or(word).to_string();
                Box::pin(self.drive_outcome(store, &judged, &chosen)).await;
                Ok(store.get(&judged.id).unwrap_or(judged))
            }
            Some("loopBack") => {
                Box::pin(self.drive(store, &judged, TransitionOn::LoopBack)).await;
                Ok(store.get(&judged.id).unwrap_or(judged))
            }
            _ => {
                Box::pin(self.drive(store, &judged, TransitionOn::Advance)).await;
                Ok(store.get(&judged.id).unwrap_or(judged))
            }
        }
    }

    /// Queue the brief in the review thread's chat; the message id it goes
    /// out under is what the thread's first-class row carries, so a restart
    /// sends it once (issue #340).
    fn send_review_brief(
        &self,
        run: &WorkflowRun,
        thread: &WorkflowThread,
    ) -> Result<String, RpcError> {
        let prompt = self.review_brief(run);
        let Some(request) = self
            .doc_host
            .request_from_chat_row(&thread.chat_id, &prompt)
        else {
            return Err(RpcError::Failed(
                "the review thread has no run configuration: nothing can be sent to it".into(),
            ));
        };
        let message_id = crate::new_id();
        self.doc_host
            .queue_command(
                &thread.chat_id,
                super::SessionCommandPayload::Run {
                    request,
                    message_id: message_id.clone(),
                },
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        Ok(message_id)
    }

    /// Refuse a write from a run's review thread, by name: the thread exists to
    /// read the evidence and record the verdict, and its session is offered
    /// nothing that writes — this is the ledger's half of the same guarantee
    /// (ADR 0046 §8).
    fn refuse_review_write(&self, store: &WorkflowStore, action: &str) -> Result<(), RpcError> {
        let Some(calling) = super::bot_threads::calling_chat() else {
            return Ok(());
        };
        let Some(reviewed) = store.of_review(&calling) else {
            return Ok(());
        };
        Err(RpcError::Failed(format!(
            "this is run {}'s review thread: it reads the evidence and records the verdict — \
             {action} belongs to the thread that does the work",
            reviewed.id
        )))
    }

    /// `StartWorkflowFanOut {run? | task?, children, join?, quorum?}` →
    /// `{fanout, run}`: build independent child executions of the stage the run
    /// is in (issue #89).
    ///
    /// Every child is a chat of its own, built here rather than by the parent's
    /// prose: read-only unless the caller says otherwise, no bot, a child of the
    /// chat that did the work, stamped with `ZERON_WORKFLOW_CHILD=<child id>`.
    /// That marker offers the session the run's read tools and
    /// `workflow_child_report`, and none of the tools that move or write — so a
    /// child cannot certify or move the stage whose work it is doing.
    ///
    /// A child runs in the checkout its `cwd` names, or in the run's own —
    /// where the work is (issue #297) — or in the work chat's row when the run
    /// recorded none: parallel children that write can each have their own
    /// tree, which the caller makes itself (issue #143).
    ///
    /// Asking twice for the same stage and visit is not an error: the existing
    /// fan-out comes back, and only the briefs a crash left unsent go out, so a
    /// restart never duplicates a child that already ran.
    pub(super) async fn start_workflow_fanout(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ChildParams {
            label: String,
            brief: String,
            #[serde(default)]
            read_only: Option<bool>,
            /// The checkout this child runs in (issue #143): a path the caller
            /// named — a worktree it made itself, since creating one is its
            /// shell work and not the engine's. Omitted keeps the run's own
            /// (issue #297), or the work chat's row when the run recorded
            /// none: what every child got before.
            #[serde(default)]
            cwd: Option<String>,
            // A child no longer names a model (issue #243): it runs the work
            // chat's configuration. Refused rather than ignored, so a caller
            // that still asks for one hears it cannot have it.
            #[serde(default)]
            model: Option<String>,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            children: Vec<ChildParams>,
            #[serde(default)]
            join: Option<String>,
            #[serde(default)]
            quorum: Option<u32>,
        }
        let p: Params = super::parse_params(params)?;
        if let Some(child) = p.children.iter().find(|child| {
            child
                .model
                .as_deref()
                .is_some_and(|model| !model.trim().is_empty())
        }) {
            return Err(RpcError::BadParams(format!(
                "fan-out child {} no longer names a model: it runs this chat's model, and a \
                 subbot that decides its own is named when the stage's thread is started",
                child.label.trim()
            )));
        }
        let store = self.workflow_store()?;
        if let Some(calling) = super::bot_threads::calling_chat()
            && let Some(reviewed) = store.of_review(&calling)
        {
            return Err(RpcError::Failed(format!(
                "this is run {}'s review thread: it fans nothing out — read the evidence and \
                 record the verdict you reach",
                reviewed.id
            )));
        }
        if let Some(calling) = super::bot_threads::calling_chat()
            && store.child_of_chat(&calling).is_some()
        {
            return Err(RpcError::Failed(
                "a fan-out child fans nothing out: it does the one brief it was built for and \
                 reports it with `workflow_child_report`"
                    .into(),
            ));
        }
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let join = match p
            .join
            .as_deref()
            .map(str::trim)
            .filter(|join| !join.is_empty())
        {
            Some(named) => JoinRule::parse(named).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "`{named}` is not a join rule: use all, any or quorum"
                ))
            })?,
            None => JoinRule::All,
        };
        let quorum = p.quorum.unwrap_or(0);
        // Asking again for the same stage and visit: the same children, and only
        // the briefs that never went out are sent (a crash between the row and
        // the send). Nothing is built twice.
        if let Some(existing) = run.live_fanout().cloned() {
            for child in existing
                .children
                .iter()
                .filter(|child| child.sent_at.is_none())
            {
                self.send_child_brief(&run, &existing, child)?;
                store
                    .mark_child_sent(&run.id, &child.id, Utc::now())
                    .map_err(RpcError::Failed)?;
            }
            let run = store.get(&run.id).unwrap_or(run);
            return RpcReply::value(&json!({
                "fanout": fanout_view(&existing),
                "run": self.workflow_view(&run),
                "note": "This fan-out is already running: its children are the ones below. Read their outcomes with `workflow_state`, and join them with `workflow_fanout` action `join`.",
            }));
        }
        // Refused before a chat is made, so a refusal leaves no stray context.
        let template = workflows::template_of(&run);
        if !template.fans_out(&run.stage) {
            return Err(RpcError::Failed(format!(
                "stage `{}` does not fan out: the stages that do are {}",
                run.stage,
                template.fanout_stages().join(", ")
            )));
        }
        if p.children.len() < 2 {
            return Err(RpcError::BadParams(
                "a fan-out is at least two independent children: pass one `children` entry per \
                 child, each with its own `label` and `brief`"
                    .into(),
            ));
        }
        // The ledger's own bound, interpolated rather than written twice (the
        // `8` this used to say by hand): a fan-out child is a chat the engine
        // builds for a stage, not a bot thread, so the bot thread limits
        // (issue #406, #453) do not move it — they bound what a bot has open,
        // and this bounds one stage's children.
        if p.children.len() > workflows::FANOUT_CHILDREN {
            return Err(RpcError::BadParams(format!(
                "a fan-out has at most {} children and this one names {}: more is several \
                 stages",
                workflows::FANOUT_CHILDREN,
                p.children.len()
            )));
        }
        if join == JoinRule::Quorum && quorum == 0 {
            return Err(RpcError::BadParams(
                "a quorum join needs the number of successes it requires (`quorum`)".into(),
            ));
        }
        let mut labels: Vec<&str> = Vec::new();
        for child in &p.children {
            let label = child.label.trim();
            if label.is_empty() {
                return Err(RpcError::BadParams(
                    "every child needs a `label`: it is how the join names it".into(),
                ));
            }
            if labels.iter().any(|kept| kept.eq_ignore_ascii_case(label)) {
                return Err(RpcError::BadParams(format!(
                    "`{label}` is named twice: every child of a fan-out has its own label"
                )));
            }
            if child.brief.trim().is_empty() {
                return Err(RpcError::BadParams(format!(
                    "child `{label}` has no `brief`: what it is to do is what it is built for"
                )));
            }
            labels.push(label);
        }
        let parent_chat_id = run.chat_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "run {} names no working chat: a fan-out is built beside the chat that did the \
                 work",
                run.id
            ))
        })?;
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "chat {parent_chat_id} is gone: nothing to fan out from"
                ))
            })?;
        let inherited = parent.config.clone().unwrap_or(zeron_proto::ChatConfig {
            harness: zeron_proto::HarnessId::Mock,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            sandbox: zeron_proto::SandboxLevel::ReadOnly,
            access: Default::default(),
            plan: false,
        });
        let mut slots: Vec<NewChildSlot> = Vec::new();
        let mut made: Vec<String> = Vec::new();
        // Where a child that names no checkout runs: the run's own (issue
        // #297), then the work chat's row.
        let run_cwd = run.cwd.clone().or_else(|| parent.cwd.clone());
        // Two children that write need distinct checkouts (issue #143): a
        // writable child has to name its own `cwd`, and no two writers may
        // share one. Refused before a child chat exists so a refused fan-out
        // leaves nothing behind.
        let mut writer_cwds: Vec<String> = Vec::new();
        for child in &p.children {
            if child.read_only.unwrap_or(true) {
                continue;
            }
            let label = child.label.trim();
            let Some(cwd) = child
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
            else {
                return Err(RpcError::BadParams(format!(
                    "fan-out child `{label}` writes (`readOnly: false`) and names no `cwd`: give \
                     each writing child its own checkout (make a worktree and pass its path), \
                     because two writers in one tree are a race"
                )));
            };
            let normalized = cwd.trim_end_matches('/').to_string();
            if writer_cwds
                .iter()
                .any(|kept| kept.eq_ignore_ascii_case(&normalized))
            {
                return Err(RpcError::BadParams(format!(
                    "fan-out child `{label}` writes in `{cwd}`, which another writing child \
                     already uses: every writing child of a fan-out needs its own distinct `cwd`"
                )));
            }
            writer_cwds.push(normalized);
        }
        for child in &p.children {
            // Read-only by default: a child that may edit says so, and even then
            // it inherits the parent's sandbox rather than a wider one.
            let read_only = child.read_only.unwrap_or(true);
            let mut config = inherited.clone();
            config.sandbox = if read_only {
                zeron_proto::SandboxLevel::ReadOnly
            } else {
                inherited.sandbox
            };
            config.plan = false;
            let chat_id = crate::new_id();
            // Where this child runs: the checkout the caller named, or the
            // run's own — the same path every child got before (issue #143), so
            // omitting `cwd` is not a behavior change.
            let cwd = child
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
                .map(str::to_string)
                .or_else(|| run_cwd.clone());
            self.workspace
                .create_chat_hosted(
                    &chat_id,
                    parent.space_id.as_deref(),
                    Some(&parent.device_id),
                    Some(&parent.device_id),
                    Some(config),
                    cwd.clone(),
                    Some(parent_chat_id.clone()),
                    Some(zeron_proto::ChildKind::Subagent),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            // What the ledger keeps is where the child runs, not only what the
            // caller asked for: a projectless chat is moved to its own scratch
            // folder on creation, so the row is the truth (issue #143).
            let cwd = self
                .workspace
                .chat(&chat_id)
                .map_err(|error| RpcError::Failed(error.to_string()))?
                .and_then(|row| row.cwd)
                .or(cwd);
            self.workspace
                .rename_chat(
                    &chat_id,
                    &format!("Fan-out · {} · {}", run.stage, child.label.trim()),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            made.push(chat_id.clone());
            slots.push(NewChildSlot {
                label: child.label.trim().to_string(),
                chat_id,
                read_only,
                cwd,
                brief: child.brief.trim().to_string(),
            });
        }
        let now = Utc::now();
        let started = match store.begin_fanout(&run.id, slots, join, quorum, now) {
            Ok(started) => started,
            Err(error) => {
                // Nothing was written to the ledger: the chats made for it would
                // be sessions nobody asked for.
                for chat in &made {
                    let _ = self.workspace.delete_chat(chat);
                }
                return Err(RpcError::Failed(error));
            }
        };
        let fanout = started
            .live_fanout()
            .cloned()
            .ok_or_else(|| RpcError::Failed("the fan-out was not recorded".into()))?;
        let mut sent = started;
        for child in fanout.children.iter() {
            if let Err(error) = self.send_child_brief(&sent, &fanout, child) {
                return Err(error);
            }
            sent = store
                .mark_child_sent(&sent.id, &child.id, Utc::now())
                .map_err(RpcError::Failed)?;
        }
        tracing::info!(run = %sent.id, fanout = %fanout.id, stage = %fanout.stage,
            children = fanout.children.len(), "a workflow stage fanned out");
        RpcReply::value(&json!({
            "fanout": fanout_view(&fanout),
            "run": self.workflow_view(&sent),
            "note": "The children run in chats of their own, built for this stage: each is read-only unless you asked otherwise, and each reports with `workflow_child_report`. The stage does not move until they are joined with `workflow_fanout` action `join`.",
        }))
    }

    /// The brief a fan-out child is sent: its own slot in the fan-out, what it
    /// is to do, the frozen criteria, and the one call it makes.
    fn send_child_brief(
        &self,
        run: &WorkflowRun,
        fanout: &WorkflowFanOut,
        child: &WorkflowChild,
    ) -> Result<(), RpcError> {
        let root = self
            .doc_host
            .workflows()
            .map(|store| store.artifact_root())
            .unwrap_or_default();
        let mut prompt = String::new();
        prompt.push_str(&format!(
            "You are child `{}` (slot {} of {}) of a fan-out in workflow run {} (`{}` workflow), \
             stage `{}`.\n\n\
             This chat was built for that one brief and nothing else. You are one of several \
             independent children: none of the others sees your work, and you do not see theirs. \
             Do your own:\n\n{}\n\n",
            child.label,
            child.slot,
            fanout.children.len(),
            run.id,
            run.workflow,
            fanout.stage,
            child.brief
        ));
        if child.read_only {
            prompt.push_str(
                "This context is read-only by construction: you can read the repository and run \
                 nothing that changes it. Do not try to edit — the sandbox refuses it.\n\n",
            );
        }
        prompt.push_str("Frozen acceptance criteria (agreed before the work started):\n");
        if run.criteria.is_empty() {
            prompt.push_str("- (none were frozen)\n");
        }
        for criterion in &run.criteria {
            prompt.push_str(&format!("- {criterion}\n"));
        }
        prompt.push_str(&ledger_snapshot(run, &workflows::template_of(run)));
        if run.artifacts.is_empty() {
            prompt.push_str("\nDeliverables handed over so far: none yet.\n");
        } else {
            prompt.push_str("\nDeliverables handed over so far (read the files themselves):\n");
            for artifact in &run.artifacts {
                prompt.push_str(&format!(
                    "- `{}` (stage `{}`): {}\n  file: {}\n",
                    artifact.name,
                    artifact.stage,
                    if artifact.summary.trim().is_empty() {
                        "no summary"
                    } else {
                        artifact.summary.trim()
                    },
                    root.join(&artifact.file).display()
                ));
            }
        }
        prompt.push_str(
            "\nWhen you are done, call `workflow_child_report` once:\n\
             - `outcome`: `succeeded` (you produced the work), `failed` (you could not, and the \
             reason says what you hit) or `cancelled`;\n\
             - `status`: `pass` (nothing outstanding), `issues` (you found things the parent has to \
             read) or `blocked` (you could not finish);\n\
             - `findings`: what you found, one item each — the parent joins these without \
             re-reading your prose;\n\
             - `reason`: what you did or what stopped you, in your words;\n\
             - `content`: what you produced — the work itself, not a promise to write it. It is \
             written to the run's own directory and is the reference the join reads.\n\n\
             You may read the run with `workflow_state` and the procedure with `workflow_skill`. \
             You cannot move the run, record deliverables, judge it or fan it out: the parent \
             joins your report with the other children's.",
        );
        let Some(request) = self.doc_host.request_from_chat_row(&child.chat_id, &prompt) else {
            return Err(RpcError::Failed(
                "the child chat has no run configuration: nothing can be sent to it".into(),
            ));
        };
        self.doc_host
            .queue_command(
                &child.chat_id,
                super::SessionCommandPayload::Run {
                    request,
                    message_id: crate::new_id(),
                },
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        Ok(())
    }

    /// `RecordWorkflowChildOutcome {child?, outcome, reason?, content?}` →
    /// `{child, run}`: what one child of a fan-out ended with (issue #89).
    ///
    /// A child records its own, whatever it names. The chat walking the run may
    /// record `failed` or `cancelled` for a child that cannot report — a dead
    /// session must end in an explicit outcome, not a parent waiting forever —
    /// but never `succeeded` on a child's behalf: only the child says what it
    /// did.
    pub(super) fn record_workflow_child_outcome(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            child: Option<String>,
            outcome: String,
            #[serde(default)]
            reason: Option<String>,
            #[serde(default)]
            content: Option<String>,
            /// The structured verdict on the child's own work (issue #144):
            /// `pass`, `issues` or `blocked`. Optional.
            #[serde(default)]
            status: Option<String>,
            /// What it found, one item each. Optional, and kept only when it is
            /// given: a report of `succeeded` plus prose stays valid.
            #[serde(default)]
            findings: Vec<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let outcome = ChildOutcome::parse(&p.outcome).ok_or_else(|| {
            RpcError::BadParams(format!(
                "`{}` is not a child outcome: use succeeded, failed or cancelled",
                p.outcome.trim()
            ))
        })?;
        let status = match p.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(status) => Some(ChildStatus::parse(status).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "`{status}` is not a child status: use pass, issues or blocked"
                ))
            })?),
        };
        let calling = super::bot_threads::calling_chat();
        let (run, named) = match calling.as_deref() {
            Some(calling) => match store.child_of_chat(calling) {
                Some((run, child)) => {
                    // A child reports its own outcome; naming another is refused
                    // rather than quietly redirected.
                    if let Some(named) = named(p.child.as_deref())
                        && !slot_named(&child, named)
                    {
                        return Err(RpcError::Failed(format!(
                            "`{named}` is not this chat: a child reports its own outcome ({})",
                            child.label
                        )));
                    }
                    (run, child.id)
                }
                None => {
                    let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                    if outcome == ChildOutcome::Succeeded {
                        return Err(RpcError::Failed(
                            "only a child reports its own success: the chat walking the run may \
                             record that a child failed or was cancelled, and must let the child \
                             say what it produced"
                                .into(),
                        ));
                    }
                    let Some(child) = named(p.child.as_deref()) else {
                        return Err(RpcError::BadParams(
                            "name the `child` whose outcome this is: its label, its id or its chat"
                                .into(),
                        ));
                    };
                    (run, child.to_string())
                }
            },
            None => {
                let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                let Some(child) = named(p.child.as_deref()) else {
                    return Err(RpcError::BadParams(
                        "name the `child` whose outcome this is: its label, its id or its chat"
                            .into(),
                    ));
                };
                (run, child.to_string())
            }
        };
        let recorded = store
            .record_child_outcome(
                &run.id,
                &named,
                outcome,
                p.reason.as_deref(),
                p.content.as_deref(),
                status,
                &p.findings,
                calling.as_deref().unwrap_or("person"),
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let child = recorded
            .fanouts
            .iter()
            .rev()
            .find_map(|fanout| {
                fanout
                    .children
                    .iter()
                    .find(|child| slot_named(child, &named))
            })
            .cloned();
        tracing::info!(run = %recorded.id, child = %named, outcome = %outcome.as_str(),
            "a fan-out child outcome was recorded");
        RpcReply::value(&json!({
            "child": child,
            "run": self.workflow_view(&recorded),
            "note": "Recorded in the parent's run: the join reads it, and so does a restart. A child that stopped without the work is an outcome, not a silence.",
        }))
    }

    /// `JoinWorkflowFanOut {run? | task?}` → `{fanout, run}`: collect the
    /// children of the stage the run is in (issue #89).
    pub(super) async fn join_workflow_fanout(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let by = super::bot_threads::calling_chat().unwrap_or_else(|| "person".to_string());
        let joined = store
            .join_fanout(&run.id, &by, Utc::now())
            .map_err(RpcError::Failed)?;
        let fanout = joined
            .fanouts
            .iter()
            .rev()
            .find(|fanout| fanout.joined_at.is_some())
            .map(fanout_view);
        tracing::info!(run = %joined.id, stage = %joined.stage, "a workflow fan-out was joined");
        // A join can be the last thing the stage owes (issue #301): the engine
        // takes the step, and the fan-out's own deliverables were recorded
        // while the children ran. On a judged stage a verdict recorded while
        // the children were still running was held back by the live fan-out;
        // the join is what releases it, so the verdict's route is taken now
        // instead of leaving the stage dangling.
        let driven = self.drive_after_join(&store, &joined).await;
        let joined = store.get(&joined.id).unwrap_or(joined);
        RpcReply::value(&json!({
            "fanout": fanout,
            "transition": driven.view(),
            "run": self.workflow_view(&joined),
            "note": "Joined: every child has an outcome in the run now. Hand over what this stage declares, then move it — the stage does not move on an unjoined fan-out.",
        }))
    }

    /// Drive a stage after its fan-out closed (joined or abandoned). An
    /// unjudged stage hands over its deliverables; a judged stage whose
    /// verdict was already recorded while the fan-out was live takes the
    /// verdict's route now instead of opening another review and dangling.
    async fn drive_after_join(&self, store: &WorkflowStore, run: &WorkflowRun) -> Driven {
        let template = workflows::template_of(run);
        if template.is_judged(&run.stage)
            && let Some(verdict) = run.unspent_verdict(&run.stage).cloned()
        {
            if !verdict.allows_a_move() {
                return Driven::default();
            }
            if let Some(outcome) = verdict.outcome.as_deref() {
                return self.drive_outcome(store, run, outcome).await;
            }
            return match verdict.verdict {
                Verdict::LoopBack => self.drive(store, run, TransitionOn::LoopBack).await,
                _ => self.drive(store, run, TransitionOn::Advance).await,
            };
        }
        self.drive(store, run, TransitionOn::Deliverables).await
    }

    /// `AbandonWorkflowFanOut {run? | task?, reason}` → `{fanout, run}`: give up
    /// on the children of the stage the run is in, on the record (issue #89).
    pub(super) async fn abandon_workflow_fanout(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            run: Option<String>,
            #[serde(default)]
            task: Option<String>,
            reason: String,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let by = super::bot_threads::calling_chat().unwrap_or_else(|| "person".to_string());
        let abandoned = store
            .abandon_fanout(&run.id, &p.reason, &by, Utc::now())
            .map_err(RpcError::Failed)?;
        let fanout = abandoned
            .fanouts
            .iter()
            .rev()
            .find(|fanout| fanout.abandoned.is_some())
            .map(fanout_view);
        tracing::info!(run = %abandoned.id, stage = %abandoned.stage, "a workflow fan-out was abandoned");
        let driven = self.drive_after_join(&store, &abandoned).await;
        let abandoned = store.get(&abandoned.id).unwrap_or(abandoned);
        RpcReply::value(&json!({
            "fanout": fanout,
            "transition": driven.view(),
            "run": self.workflow_view(&abandoned),
            "note": "Abandoned on the record: the children still running are cancelled with your reason, and the stage may move on without their work. Say so in the note you advance with — an abandoned fan-out is a decision, not a success.",
        }))
    }

    /// `ListWorkflowRuns {chatId?, active?}` → `{runs}`.
    pub(super) fn list_workflow_runs(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            active: bool,
        }
        let Some(store) = self.doc_host.workflows() else {
            return RpcReply::value(&json!({ "runs": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent sees the runs of the chat it is in, whatever it named.
        if let Some(calling) = super::bot_threads::calling_chat() {
            p.chat_id = Some(calling);
        }
        let runs: Vec<serde_json::Value> = store
            .list(p.chat_id.as_deref(), p.active)
            .iter()
            .map(|run| self.workflow_view(run))
            .collect();
        RpcReply::value(&json!({ "runs": runs }))
    }

    /// `GetWorkflowSkill {workflow?}` → the bundled procedure as data.
    /// `GetWorkflowSkill {workflow?, chatId?}` → the procedure as data.
    pub(super) fn get_workflow_skill(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            workflow: Option<String>,
            /// Whose templates to read: the app names the bot's conversation, an
            /// agent caller always answers for its own chat.
            #[serde(default)]
            chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let named = p
            .workflow
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let chat = super::bot_threads::calling_chat().or(p.chat_id);
        let library = self.template_library(chat.as_deref());
        let entry = match named {
            Some(id) => library
                .get(id)
                .ok_or_else(|| RpcError::BadParams(library.unknown(id)))?,
            None => library
                .get(workflows::DEFAULT_WORKFLOW)
                .ok_or_else(|| RpcError::BadParams(library.unknown(workflows::DEFAULT_WORKFLOW)))?,
        };
        // A template whose procedure file is missing says so by name rather
        // than serving an empty document as if it were the procedure.
        if entry.skill.is_none() {
            return Err(RpcError::Failed(format!(
                "workflow `{}` has no procedure: {} is missing beside it",
                entry.template.id,
                entry.skill_file.as_deref().unwrap_or("its markdown")
            )));
        }
        RpcReply::value(&entry.skill_view())
    }

    /// `ListWorkflowTemplates {chatId?}` → `{templates, rejected}`: what this
    /// bot can choose from, and which of its files could not be offered
    /// (issue #145).
    pub(super) fn list_workflow_templates(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let chat = super::bot_threads::calling_chat().or(p.chat_id);
        RpcReply::value(&self.template_library(chat.as_deref()).view())
    }

    /// `ListWorkflowUpdates {}` → `{updates}`: the locally modified seeded
    /// `development` pairs across this device's bot homes (issue #849).
    pub(super) fn list_workflow_updates(
        &self,
        _params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let store = self.bot_store();
        let mut updates: Vec<workflows::WorkflowUpdate> = Vec::new();
        for bot in self.workspace.read_bots().unwrap_or_default() {
            let home = store.home(&bot.id);
            if home.is_dir() {
                updates.extend(workflows::list_updates(&home, &bot.id, &bot.name));
            }
        }
        for subbot in self
            .workspace
            .read_subbots()
            .unwrap_or_default()
            .into_iter()
            .filter(|subbot| !subbot.is_worker())
        {
            let home = store.home(&subbot.id);
            if home.is_dir() {
                updates.extend(workflows::list_updates(&home, &subbot.id, &subbot.name));
            }
        }
        updates.sort_by(|a, b| {
            a.bot_name
                .cmp(&b.bot_name)
                .then_with(|| a.bot_id.cmp(&b.bot_id))
                .then_with(|| a.template_id.cmp(&b.template_id))
        });
        RpcReply::value(&json!({ "updates": updates }))
    }

    /// The home of a bot or subbot this profile holds, by id. A write that
    /// names an unknown identity is refused rather than writing a folder.
    fn workflow_seed_home(&self, bot_id: &str) -> Result<PathBuf, RpcError> {
        let id = bot_id.trim();
        if id.is_empty() {
            return Err(RpcError::BadParams("a bot id is needed".into()));
        }
        let known = self
            .workspace
            .read_bots()
            .unwrap_or_default()
            .iter()
            .any(|bot| bot.id == id)
            || self
                .workspace
                .read_subbots()
                .unwrap_or_default()
                .iter()
                .any(|subbot| subbot.id == id && !subbot.is_worker());
        if !known {
            return Err(RpcError::Failed(format!("no bot or subbot `{id}`")));
        }
        Ok(self.bot_store().home(id))
    }

    /// `UpdateWorkflowSeed {botId, templateId?}` → `{updated}`: explicit
    /// overwrite of a bot's locally modified seeded workflow files with the
    /// bundled pair (issue #849).
    pub(super) fn update_workflow_seed(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            template_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let home = self.workflow_seed_home(&p.bot_id)?;
        let template = p
            .template_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(workflows::DEFAULT_WORKFLOW);
        let updated = workflows::update_seeded_workflow(&home, template)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        RpcReply::value(&json!({ "updated": updated }))
    }

    /// `KeepWorkflowSeed {botId, templateId?}` → `{kept}`: record "Keep mine"
    /// for the current bundled/local hashes (issue #849).
    pub(super) fn keep_workflow_seed(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            template_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let home = self.workflow_seed_home(&p.bot_id)?;
        let template = p
            .template_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(workflows::DEFAULT_WORKFLOW);
        workflows::keep_seeded_workflow(&home, template)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        RpcReply::value(&json!({ "kept": true }))
    }

    /// The templates the bot behind `chat` offers (issue #145): the bundled
    /// ones plus the YAML in its home, minus `development` when the bot has it
    /// turned off (issue #999). A caller with no chat, or a chat with no bot
    /// (the app assembling a run by hand), gets the engine's own copy.
    fn template_library(&self, chat: Option<&str>) -> TemplateLibrary {
        let bot = chat.and_then(|chat| {
            self.workspace
                .chat(chat)
                .ok()
                .flatten()
                .and_then(|chat| chat.bot_id)
        });
        match bot {
            Some(bot_id) => {
                let home = self.bot_store().home(&bot_id);
                match self.workspace.bot(&bot_id) {
                    Ok(Some(bot)) => TemplateLibrary::for_bot(&bot, &home),
                    _ => TemplateLibrary::for_bot_home(&home),
                }
            }
            None => TemplateLibrary::bundled(),
        }
    }

    /// Where a run that `chat_id` starts works (issue #297): the working
    /// directory the chat's live turn carries, which is what the run's
    /// `RunRequest` named. The chat row is the fallback — a caller with no turn
    /// of its own (the app, a peer device) has only that, and a projectless
    /// chat's row is the folder it was given.
    fn starting_cwd(&self, chat_id: Option<&str>) -> Option<String> {
        let chat_id = chat_id?;
        self.sessions
            .last_request(chat_id)
            .map(|request| request.cwd)
            .filter(|cwd| !cwd.trim().is_empty())
            .or_else(|| {
                self.workspace
                    .chat(chat_id)
                    .ok()
                    .flatten()
                    .and_then(|row| row.cwd)
                    .filter(|cwd| !cwd.trim().is_empty())
            })
    }

    /// Resolve a run's stored working folder the same way every other chat cwd
    /// is resolved (issues #991, #1004): a bot home, scratch folder or `~` path
    /// is host-relative and must be expanded before any path check or the
    /// forge/`git` sees it.
    pub(super) fn resolve_cwd(&self, cwd: Option<&str>) -> Result<Option<PathBuf>, String> {
        cwd.map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .map(|cwd| {
                crate::repos::resolve_chat_cwd(cwd, &self.repos.scratch_root()).map(PathBuf::from)
            })
            .transpose()
    }

    /// [`resolve_cwd`](Self::resolve_cwd) as the absolute spelling persisted on
    /// a run or a wait (issue #1004).
    pub(super) fn resolved_cwd_string(
        &self,
        cwd: Option<&str>,
    ) -> Result<Option<String>, String> {
        self.resolve_cwd(cwd)
            .map(|cwd| cwd.map(|path| path.to_string_lossy().into_owned()))
    }

    /// A non-blocking warning for a workflow that declares forge publish steps
    /// but is starting without a project in a folder that is not a GitHub
    /// checkout (issue #991): the steps will be skipped (`skipped/no-repo`), so
    /// the caller should hear it at start instead of discovering it when no
    /// issue or pull request appears. The run still starts — a local-only or
    /// research run is legitimate — so this is advice, never a refusal.
    pub(super) async fn publish_setup_warning(
        &self,
        template: Option<&WorkflowTemplate>,
        has_project: bool,
        cwd: Option<&str>,
    ) -> Option<String> {
        let template = template?;
        let declares_publish = template
            .contracts
            .iter()
            .any(|contract| !contract.publishes.is_empty());
        if !declares_publish || has_project {
            return None;
        }
        let resolved = match self.resolve_cwd(cwd) {
            Ok(Some(path)) => Some(path),
            _ => None,
        };
        if let Some(path) = resolved.as_deref() {
            let resolver = crate::source_control::ChangeRequestResolver::new();
            if resolver.repository_for_checkout(path).await.is_some() {
                return None;
            }
        }
        let where_it_works = cwd
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or("no folder");
        Some(format!(
            "workflow `{}` declares forge publish steps, but this task has no project and its \
             folder `{where_it_works}` is not a GitHub checkout: publish-issue / publish-pr \
             will be skipped (`skipped/no-repo`), so no issue or pull request will be opened. \
             Name or link a project whose remote is on github.com if this work should publish.",
            template.id
        ))
    }

    /// Run the forge steps a run's **entry** stage declares, before the run is
    /// written (issue #362).
    ///
    /// An issue is filed when the task starts, so the entry stage's steps
    /// cannot wait for a move — there is no stage to leave yet. The rows come
    /// back rather than being recorded here: the run they belong to is written
    /// by the caller, which then records them on it under the same lock. A step
    /// the forge refuses refuses the start, so a person is never told a task is
    /// filed when the forge never took it.
    pub(super) async fn publish_start(
        &self,
        template: &WorkflowTemplate,
        started: &NewRun,
        note: Option<&str>,
    ) -> Result<Vec<WorkflowPublication>, RpcError> {
        // Only the steps that belong to a start run here: a pull request or a
        // review is a stage's gate, and running one before the work exists
        // would publish nothing worth reading.
        // A start on a path begins where the path begins (issue #419), and a
        // start that names its stage directly begins there (issue #1206): the
        // issue is filed by that stage's `publish-issue`, not by the template's
        // own entry, which the run never visits.
        let start_stage = started
            .start
            .as_deref()
            .map(str::trim)
            .filter(|named| !named.is_empty())
            .and_then(|named| template.stage_name(named))
            .or_else(|| template.entry_of(started.path.as_deref()))
            .unwrap_or(&template.entry);
        let declarations: Vec<PublishDeclaration> = template
            .publishes(start_stage)
            .iter()
            .filter(|declared| declared.step.at_start())
            .map(|declared| PublishDeclaration {
                step: declared.step,
                on_unavailable: declared.on_unavailable,
            })
            .collect();
        if declarations.is_empty() {
            return Ok(Vec::new());
        }
        // The run as it will be written: what a step's text is composed from
        // (the frozen criteria, the workflow, the checkout). The id is the
        // store's to assign, so a placeholder that never reaches the ledger is
        // enough — the text does not depend on it beyond naming the run.
        let cwd = self.resolve_cwd(started.cwd.as_deref());
        // The stage the run will actually start in, spelled as the template
        // spells it; the issue's text and the draft history name that stage.
        let start_stage = start_stage.to_string();
        let draft = WorkflowRun {
            id: "workflow-start".to_string(),
            task_id: started.task_id.clone(),
            chat_id: started.chat_id.clone(),
            cwd: started.cwd.clone(),
            workflow: template.id.clone(),
            path: started.path.clone(),
            destination: None,
            template: Some(template.clone()),
            stage: start_stage.clone(),
            criteria: started.criteria.clone(),
            criteria_frozen_at: Some(Utc::now()),
            loops: Default::default(),
            // The entry step the run will be written with: an issue's title
            // comes from the criteria, and a start that named none has the
            // caller's note to fall back on.
            history: vec![zeron_proto::workflow::WorkflowStep {
                from: None,
                to: start_stage,
                edge: None,
                note: note
                    .map(str::trim)
                    .filter(|note| !note.is_empty())
                    .map(str::to_string),
                verdict: None,
                at: Utc::now(),
            }],
            artifacts: Vec::new(),
            verdicts: Vec::new(),
            threads: Vec::new(),
            fanouts: Vec::new(),
            publications: Vec::new(),
            attention: None,
            waits: Vec::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let by = super::bot_threads::calling_chat().or_else(|| started.chat_id.clone());
        let mut rows = Vec::new();
        for declared in declarations {
            let step = declared.step;
            let (title, body) = match step {
                PublishStep::Issue => crate::workflow_publish::issue_text(&draft, template),
                PublishStep::PullRequest => {
                    crate::workflow_publish::pull_request_text(&draft, template, &draft.stage)
                }
                // `post-review` posts the verdict the stage's move consumes,
                // and a run that has not started has none: the template's own
                // validation refuses it on stages that declare no judgment, and
                // a start is not one of them.
                PublishStep::Review => (draft.task_id.clone(), String::new()),
            };
            let now = Utc::now();
            let outcome = match &cwd {
                Ok(cwd) => {
                    let request = PublishRequest {
                        step,
                        cwd: cwd.clone(),
                        run_id: draft.id.clone(),
                        workflow: draft.workflow.clone(),
                        stage: draft.stage.clone(),
                        visit: 1,
                        title,
                        body,
                        // The run's own words, which is where an existing
                        // reference lives (issue #362): the criteria the
                        // person stated and the note the start carried — never
                        // the composed text above.
                        references: {
                            let mut references = started.criteria.clone();
                            if let Some(note) = note.map(str::trim).filter(|note| !note.is_empty())
                            {
                                references.push(note.to_string());
                            }
                            references
                        },
                        pull_request: None,
                    };
                    self.forge.publish(request).await
                }
                Err(reason) => Err(crate::workflow_publish::PublishFailure::Unavailable(
                    format!("the run's working folder could not be resolved: {reason}"),
                )),
            };
            let (row, failure) = match outcome {
                Ok(receipt) => (
                    WorkflowPublication {
                        step: PublicationStep::from(step),
                        stage: draft.stage.clone(),
                        visit: 1,
                        published: true,
                        skipped: false,
                        url: Some(receipt.url),
                        head_oid: receipt.head_oid,
                        number: receipt.number,
                        detail: receipt.detail,
                        by: by.clone(),
                        verdict: None,
                        at: now,
                    },
                    None,
                ),
                Err(crate::workflow_publish::PublishFailure::Unavailable(reason))
                    if declared.on_unavailable == PublishAvailability::Skip =>
                {
                    (
                        WorkflowPublication {
                            step: PublicationStep::from(step),
                            stage: draft.stage.clone(),
                            visit: 1,
                            published: false,
                            skipped: true,
                            url: None,
                            head_oid: None,
                            number: None,
                            detail: format!("skipped/no-repo: {reason}"),
                            by: by.clone(),
                            verdict: None,
                            at: now,
                        },
                        None,
                    )
                }
                Err(error) => {
                    let error = error.to_string();
                    (
                        WorkflowPublication {
                            step: PublicationStep::from(step),
                            stage: draft.stage.clone(),
                            visit: 1,
                            published: false,
                            skipped: false,
                            url: None,
                            head_oid: None,
                            number: None,
                            detail: error.clone(),
                            by: by.clone(),
                            verdict: None,
                            at: now,
                        },
                        Some(error),
                    )
                }
            };
            rows.push(row);
            if let Some(error) = failure {
                tracing::warn!(step = step.as_str(), %error,
                    "a workflow's start step was refused; the run was not started");
                return Err(RpcError::Failed(format!(
                    "`{}` on the entry stage `{}` was not published: {error} — the run was not \
                     started, so nothing records a task the forge does not have",
                    step.as_str(),
                    draft.stage
                )));
            }
        }
        Ok(rows)
    }

    /// Run the forge steps the stage the run is in declares, before the move
    /// they gate (issue #292).
    ///
    /// The steps are the template's, so which writes happen at which gate is
    /// data: `publish-pr` where the work becomes visible, `post-review` where a
    /// judgment is recorded. Each one is recorded in the ledger with the URL
    /// the forge answered, the chat whose move ran it and the verdict it
    /// carried — and a step the forge refuses is recorded too, then refuses the
    /// move, so the run cannot walk past a gate that did not happen.
    ///
    /// A run with no checkout, or one that is not a GitHub repository, has
    /// nowhere to publish to. What happens then is the template's word
    /// (`on_unavailable`, ADR 0061): `skip` (the default) records the omission
    /// and lets the stage move, `fail` refuses it like any other failed step.
    ///
    /// `on` and `to` are the move these steps gate: `publishes_on` skips a
    /// `publish-pr` on a conclusion outcome routed into the terminal stage
    /// (issue #419), while `post-review` still certifies the stage that judged
    /// it. Merge execution is no longer a publish step (issue #844): the agent
    /// merges in its `merge` stage and records the receipt with `workflow_merge`.
    async fn publish_stage(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        on: TransitionOn,
        to: &str,
        edge: Option<&str>,
        note: Option<&str>,
    ) -> Result<PublishGate, RpcError> {
        let template = crate::workflows::template_of(run);
        // A start-time step is the run's to file, not the stage's to leave
        // (issue #362): `StartWorkflow` already ran it, and running it again at
        // a gate would file a second issue beside the first.
        let declarations: Vec<PublishDeclaration> = template
            .publishes(&run.stage)
            .iter()
            .filter(|declared| !declared.step.at_start())
            .map(|declared| PublishDeclaration {
                step: declared.step,
                on_unavailable: declared.on_unavailable,
            })
            .collect();
        if declarations.is_empty() {
            return Ok(PublishGate::Cleared);
        }
        let visit = run.visit_of(&run.stage);
        let integration = template.integration_for(run.path.as_deref());
        let by = super::bot_threads::calling_chat();
        // The run as this gate currently sees it: a step that published has to
        // be visible to the next one (a stage that declares `publish-pr` and
        // `post-review` writes the review to the pull request the step before
        // it opened), so each recorded row replaces the snapshot.
        let mut current = run.clone();
        for declared in declarations {
            let step = declared.step;
            if !template.publishes_on(step, on, to) {
                continue;
            }
            // A step already published at this stage visit is what a retried
            // move reads back rather than writing to the forge twice.
            if current
                .publication(&current.stage, visit, PublicationStep::from(step))
                .is_some()
            {
                continue;
            }
            // The verdict the step carries is the one it publishes, not a
            // bare newest row: on a `confirm` stage the person's `advance` is
            // the merge decision, and the row must name the reviewer thread's
            // certification it stood on (issue #338).
            let verdict = current
                .published_verdict(&current.stage)
                .map(|verdict| verdict.id.clone());
            let outcome = match (integration, step) {
                // The local-ff strategy (issue #1146) keeps the same stage
                // contracts and gates, but opens no pull request to publish a
                // branch and no pull request to post a verdict to: both are
                // recorded as `Unavailable` rows so the template's
                // `on_unavailable` policy still decides whether that is fatal,
                // and the verdict stays in the durable ledger.
                (Integration::LocalFastForward, PublishStep::PullRequest) => {
                    Err(PublishFailure::Unavailable(
                        "local-ff integration opens no pull request: the work stays on its \
                         branch and is integrated when the run finishes"
                            .into(),
                    ))
                }
                (Integration::LocalFastForward, PublishStep::Review) => {
                    Err(PublishFailure::Unavailable(
                        "local-ff integration has no pull request to post a review to: the \
                         verdict is recorded in the workflow ledger"
                            .into(),
                    ))
                }
                _ => match self.publish_request(&current, &template, step, visit) {
                    Ok(request) => self.publish_with_retry(step, request).await,
                    Err(failure) => Err(failure),
                },
            };
            let now = Utc::now();
            let (row, failure) = match &outcome {
                Ok(receipt) => {
                    // The published pull request is the chat's own checkout
                    // source now: stamping it here puts the branch watch on the
                    // run's chat without waiting for another turn (issue #787).
                    if step == PublishStep::PullRequest
                        && let (Some(chat_id), Some(cwd)) = (
                            current.chat_id.as_deref(),
                            current
                                .cwd
                                .as_deref()
                                .map(str::trim)
                                .filter(|cwd| !cwd.is_empty()),
                        )
                    {
                        self.doc_host.stamp_source_context(chat_id, cwd).await;
                    }
                    (
                        WorkflowPublication {
                            step: PublicationStep::from(step),
                            stage: current.stage.clone(),
                            visit,
                            published: true,
                            skipped: false,
                            url: Some(receipt.url.clone()),
                            head_oid: receipt.head_oid.clone(),
                            number: receipt.number,
                            detail: receipt.detail.clone(),
                            by: by.clone(),
                            verdict: verdict.clone(),
                            at: now,
                        },
                        None,
                    )
                }
                Err(PublishFailure::Unavailable(reason))
                    if declared.on_unavailable == PublishAvailability::Skip =>
                {
                    // No forge to write to and the template says that is not a
                    // reason to stop: the move happens, and this row is how the
                    // ledger says the write did not (ADR 0061).
                    (
                        WorkflowPublication {
                            step: PublicationStep::from(step),
                            stage: current.stage.clone(),
                            visit,
                            published: false,
                            skipped: true,
                            url: None,
                            head_oid: None,
                            number: None,
                            detail: format!("skipped/no-repo: {reason}"),
                            by: by.clone(),
                            verdict: verdict.clone(),
                            at: now,
                        },
                        None,
                    )
                }
                Err(error) => {
                    let error = error.to_string();
                    (
                        WorkflowPublication {
                            step: PublicationStep::from(step),
                            stage: current.stage.clone(),
                            visit,
                            published: false,
                            skipped: false,
                            url: None,
                            head_oid: None,
                            number: None,
                            detail: error.clone(),
                            by: by.clone(),
                            verdict: verdict.clone(),
                            at: now,
                        },
                        Some(error),
                    )
                }
            };
            let row = if step == PublishStep::PullRequest
                && let Err(failure) = &outcome
            {
                let existing = current
                    .open_waits()
                    .find(|wait| {
                        wait.kind == WaitKind::PublishRetry
                            && wait.stage.eq_ignore_ascii_case(&current.stage)
                            && wait.visit == visit
                            && wait
                                .publish_retry
                                .as_ref()
                                .is_some_and(|retry| retry.step == step)
                    })
                    .cloned();
                match self.park_publish_failure(
                    store,
                    &current,
                    step,
                    visit,
                    failure,
                    row,
                    on,
                    to,
                    edge,
                    note,
                    now,
                    existing.as_ref(),
                )? {
                    ParkOutcome::Parked { wait, .. } => {
                        return Ok(PublishGate::Parked { wait });
                    }
                    ParkOutcome::NotParked(row) => row,
                }
            } else {
                row
            };
            let recorded = store
                .record_publication(&current.id, row, now)
                .map_err(RpcError::Failed)?;
            current = recorded;
            if let Some(error) = failure {
                tracing::warn!(run = %current.id, stage = %current.stage, step = step.as_str(),
                    %error, "a workflow's forge step was refused; the run stays where it is");
                return Err(RpcError::Failed(format!(
                    "`{}` on stage `{}` was not published: {error} — the run stays in `{}`, and \
                     the ledger records the attempt",
                    step.as_str(),
                    current.stage,
                    current.stage
                )));
            }
        }
        Ok(PublishGate::Cleared)
    }

    /// The injectable retry policy for a rate-limited `publish-pr` (issue #911).
    fn publish_retry_policy(&self) -> PublishRetryPolicy {
        *self
            .publish_retry_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Park one rate-limited `publish-pr` failure on a durable `publishRetry`
    /// wait, or hand the failed publication row back when no wait is warranted
    /// (not a rate limit, budget exhausted, or the window outlasts the
    /// deadline). One helper serves both the first failure and a scheduled
    /// retry's later failures (issue #911).
    #[allow(clippy::too_many_arguments)]
    fn park_publish_failure(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        step: PublishStep,
        _visit: u32,
        failure: &PublishFailure,
        row: WorkflowPublication,
        on: TransitionOn,
        to: &str,
        edge: Option<&str>,
        note: Option<&str>,
        now: chrono::DateTime<Utc>,
        existing: Option<&WorkflowWait>,
    ) -> Result<ParkOutcome, RpcError> {
        let Some(retry_after) = crate::workflow_publish::rate_limit_retry_after(failure, now)
        else {
            if let Some(wait) = existing {
                let evidence = format!(
                    "the automatic publish retry hit a non-rate-limit refusal: {}",
                    failure.reason()
                );
                let _ = store.close_wait(
                    &run.id,
                    &wait.id,
                    crate::workflows::WaitStatus::Failed,
                    &evidence,
                    now,
                );
            }
            return Ok(ParkOutcome::NotParked(row));
        };
        let policy = self.publish_retry_policy();
        let max_wait = chrono::Duration::from_std(policy.max_wait)
            .unwrap_or_else(|_| chrono::Duration::hours(1));
        let (attempt, deadline) = match existing {
            Some(wait) => (
                wait.publish_retry
                    .as_ref()
                    .map(|retry| retry.attempt.saturating_add(1))
                    .unwrap_or(1),
                wait.expires_at.unwrap_or(now + max_wait),
            ),
            None => (1, now + max_wait),
        };
        let remaining = deadline
            .signed_duration_since(now)
            .to_std()
            .unwrap_or(Duration::ZERO);
        let error = failure.to_string();
        let Some(delay) = policy.durable_delay(retry_after, attempt, remaining) else {
            if let Some(wait) = existing {
                let status = if attempt > policy.max_attempts {
                    crate::workflows::WaitStatus::Failed
                } else {
                    crate::workflows::WaitStatus::TimedOut
                };
                let evidence = format!(
                    "automatic publish retry stopped before attempt {attempt}: the rate-limit \
                     window {} ({}); the run stays in `{}` for a manual advance",
                    if attempt > policy.max_attempts {
                        "exhausted the retry budget".to_string()
                    } else {
                        format!("outlasts the wait deadline {}", deadline.to_rfc3339())
                    },
                    failure.reason(),
                    run.stage
                );
                let _ = store.close_wait(&run.id, &wait.id, status, &evidence, now);
            }
            return Ok(ParkOutcome::NotParked(row));
        };
        let retry_delay =
            chrono::Duration::from_std(delay).unwrap_or_else(|_| chrono::Duration::seconds(1));
        let retry_at = now + retry_delay;
        let reason = format!(
            "`{}` on `{}` hit a forge rate limit; automatic retry {} of {} scheduled for {} ({})",
            step.as_str(),
            run.stage,
            attempt,
            policy.max_attempts,
            retry_at.to_rfc3339(),
            error
        );
        let observed = format!(
            "rate-limited: {error}; automatic retry {}/{} due {}",
            attempt,
            policy.max_attempts,
            retry_at.to_rfc3339()
        );
        if let Some(wait) = existing {
            let recorded = store
                .record_publication(&run.id, row, now)
                .map_err(RpcError::Failed)?;
            let updated = store
                .reschedule_publish_wait(
                    &recorded.id,
                    &wait.id,
                    retry_at,
                    attempt,
                    &reason,
                    &observed,
                    now,
                )
                .map_err(RpcError::Failed)?;
            if let Some(chat_id) = updated.chat_id.as_deref() {
                self.sessions.refresh_workflow_wait(chat_id);
            }
            let wait = updated
                .wait_by_id(&wait.id)
                .cloned()
                .unwrap_or_else(|| wait.clone());
            self.settle_task(&updated);
            return Ok(ParkOutcome::Parked { wait });
        }
        let id = format!("wait-{}", crate::new_id());
        let cwd = self.resolved_cwd_string(run.cwd.as_deref()).map_err(|reason| {
            RpcError::Failed(format!(
                "the run's working folder could not be resolved: {reason}"
            ))
        })?;
        let new = NewWait {
            id,
            kind: WaitKind::PublishRetry,
            reason,
            expect: "published".into(),
            subject: WaitSubject {
                cwd,
                time: Some(retry_at),
                ..Default::default()
            },
            created_by: row.by.clone(),
            expires_at: Some(deadline),
            publish_retry: Some(PublishRetry {
                step,
                on,
                to: to.to_string(),
                edge: edge.map(str::to_string),
                note: note.map(str::to_string),
                attempt,
                by: row.by.clone(),
            }),
        };
        let (updated, wait) = store
            .record_publication_and_start_wait(&run.id, row, new, now)
            .map_err(RpcError::Failed)?;
        let _ = store.observe_wait(&updated.id, &wait.id, &observed, now);
        let updated = store.get(&updated.id).unwrap_or(updated);
        let wait = updated.wait_by_id(&wait.id).cloned().unwrap_or(wait);
        if let Some(chat_id) = updated.chat_id.as_deref() {
            self.sessions.refresh_workflow_wait(chat_id);
        }
        self.settle_task(&updated);
        Ok(ParkOutcome::Parked { wait })
    }

    /// Retry a rate-limited `publish-pr` when its durable wait comes due
    /// (issue #911): publish again; on success record the receipt, finish the
    /// gated move atomically with closing the wait, and wake the next stage;
    /// on another rate limit reschedule the same wait inside its deadline; on
    /// a permanent/exhausted failure close it and wake the chat with the
    /// refusal so a manual `advance` remains the fallback.
    pub(crate) async fn retry_publish_wait(
        &self,
        run_id: &str,
        wait_id: &str,
    ) -> Result<(), String> {
        let store = self.workflow_store().map_err(|error| error.to_string())?;
        let Some(run) = store.get(run_id) else {
            return Ok(());
        };
        let Some(wait) = run.wait_by_id(wait_id).cloned() else {
            return Ok(());
        };
        if !wait.status.is_open() || wait.kind != WaitKind::PublishRetry {
            return Ok(());
        }
        let Some(meta) = wait.publish_retry.clone() else {
            let _ = store.close_wait(
                &run.id,
                &wait.id,
                crate::workflows::WaitStatus::Failed,
                "publishRetry wait carries no gated move; it cannot be retried",
                Utc::now(),
            );
            return Ok(());
        };
        let visit = run.visit_of(&run.stage);
        if !run.stage.eq_ignore_ascii_case(&wait.stage) || visit != wait.visit {
            let _ = store.close_wait(
                &run.id,
                &wait.id,
                crate::workflows::WaitStatus::Superseded,
                "the run moved or re-entered the stage before the retry ran",
                Utc::now(),
            );
            return Ok(());
        }
        if run
            .publication(&wait.stage, wait.visit, PublicationStep::from(meta.step))
            .is_some()
        {
            let evidence = format!(
                "`{}` was already published for `{}` visit {}; finishing the move after the wait",
                meta.step.as_str(),
                wait.stage,
                visit
            );
            return self
                .resume_publish_retry(&store, &run, &wait, &meta, &evidence)
                .await;
        }
        let template = crate::workflows::template_of(&run);
        let now = Utc::now();
        let outcome = match self.publish_request(&run, &template, meta.step, visit) {
            Ok(request) => self.publish_with_retry(meta.step, request).await,
            Err(failure) => Err(failure),
        };
        match &outcome {
            Ok(receipt) => {
                if meta.step == PublishStep::PullRequest
                    && let (Some(chat_id), Some(cwd)) = (
                        run.chat_id.as_deref(),
                        run.cwd
                            .as_deref()
                            .map(str::trim)
                            .filter(|cwd| !cwd.is_empty()),
                    )
                {
                    self.doc_host.stamp_source_context(chat_id, cwd).await;
                }
                let verdict = run
                    .published_verdict(&run.stage)
                    .map(|verdict| verdict.id.clone());
                let row = WorkflowPublication {
                    step: PublicationStep::from(meta.step),
                    stage: run.stage.clone(),
                    visit,
                    published: true,
                    skipped: false,
                    url: Some(receipt.url.clone()),
                    head_oid: receipt.head_oid.clone(),
                    number: receipt.number,
                    detail: receipt.detail.clone(),
                    by: meta.by.clone(),
                    verdict,
                    at: now,
                };
                let recorded = store
                    .record_publication(&run.id, row, now)
                    .map_err(|error| error.to_string())?;
                let evidence = format!(
                    "rate-limit window passed: `{}` published {} on automatic retry {}",
                    meta.step.as_str(),
                    receipt.url,
                    meta.attempt
                );
                tracing::info!(run = %run.id, wait = %wait.id, stage = %run.stage,
                    step = meta.step.as_str(), attempt = meta.attempt,
                    "a rate-limited publish retry landed");
                self.resume_publish_retry(&store, &recorded, &wait, &meta, &evidence)
                    .await
            }
            Err(failure) => {
                let error = failure.to_string();
                let verdict = run
                    .published_verdict(&run.stage)
                    .map(|verdict| verdict.id.clone());
                let row = WorkflowPublication {
                    step: PublicationStep::from(meta.step),
                    stage: run.stage.clone(),
                    visit,
                    published: false,
                    skipped: false,
                    url: None,
                    head_oid: None,
                    number: None,
                    detail: error.clone(),
                    by: meta.by.clone(),
                    verdict,
                    at: now,
                };
                match self
                    .park_publish_failure(
                        &store,
                        &run,
                        meta.step,
                        visit,
                        failure,
                        row,
                        meta.on,
                        &meta.to,
                        meta.edge.as_deref(),
                        meta.note.as_deref(),
                        now,
                        Some(&wait),
                    )
                    .map_err(|error| error.to_string())?
                {
                    ParkOutcome::Parked { .. } => Ok(()),
                    ParkOutcome::NotParked(row) => {
                        let recorded = store
                            .record_publication(&run.id, row, now)
                            .map_err(|error| error.to_string())?;
                        let reason = format!(
                            "`{}` on stage `{}` was not published: {error} — the rate-limit \
                             retry is exhausted and the run stays in `{}`; fix the cause and \
                             move it with `advance` when the forge accepts writes",
                            meta.step.as_str(),
                            run.stage,
                            run.stage
                        );
                        let mut driven = Driven::default();
                        self.attention(&store, &recorded, &reason, false, &mut driven);
                        Ok(())
                    }
                }
            }
        }
    }

    /// After a retried `publish-pr` succeeded, run any remaining declared
    /// steps of the same gate and then take the gated move, closing the
    /// `publishRetry` wait as satisfied in the same ledger write (issue #911).
    async fn resume_publish_retry(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
        wait: &WorkflowWait,
        meta: &PublishRetry,
        evidence: &str,
    ) -> Result<(), String> {
        match self
            .publish_stage(
                store,
                run,
                meta.on,
                &meta.to,
                meta.edge.as_deref(),
                meta.note.as_deref(),
            )
            .await
        {
            Ok(PublishGate::Cleared) => {}
            Ok(PublishGate::Parked { .. }) => return Ok(()),
            Err(refusal) => {
                let reason = refusal.to_string();
                let now = Utc::now();
                let _ = store.close_wait(
                    &run.id,
                    &wait.id,
                    crate::workflows::WaitStatus::Failed,
                    &reason,
                    now,
                );
                let mut driven = Driven::default();
                self.attention(store, run, &reason, false, &mut driven);
                return Ok(());
            }
        }
        let now = Utc::now();
        match store.advance_after_wait(
            &run.id,
            &wait.id,
            evidence,
            &meta.to,
            meta.edge.as_deref(),
            meta.note.as_deref(),
            now,
        ) {
            Ok((moved, _closed)) => {
                tracing::info!(run = %moved.id, from = %run.stage, to = %moved.stage,
                    wait = %wait.id, "a publish retry wait closed and moved the run");
                let mut driven = Driven::default();
                self.enter_stage(store, &moved, &run.stage, true, &mut driven);
                let settled = store.get(&moved.id).unwrap_or(moved);
                self.settle_task(&settled);
                Ok(())
            }
            Err(refusal) => {
                let reason = format!(
                    "`{}` was published, but the gated move to `{}` was refused: {refusal}",
                    meta.step.as_str(),
                    meta.to
                );
                let _ = store.close_wait(
                    &run.id,
                    &wait.id,
                    crate::workflows::WaitStatus::Failed,
                    &reason,
                    now,
                );
                let mut driven = Driven::default();
                self.attention(store, run, &reason, false, &mut driven);
                Ok(())
            }
        }
    }

    /// Publish one step, retrying a transient 5xx/transport `publish-pr`
    /// failure with the short bounded budget (issue review), while leaving a
    /// rate limit to the durable wait (issue #911): a rate-limit window is
    /// minutes, not the ~450ms short retry. Push + open/adopt is idempotent at
    /// the forge, so retrying opens/updates one pull request rather than
    /// duplicating anything; other steps and permanent refusals fail fast.
    async fn publish_with_retry(
        &self,
        step: PublishStep,
        request: PublishRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        let policy = self.publish_retry_policy();
        let mut last = self.forge.publish(request.clone()).await;
        if step != PublishStep::PullRequest {
            return last;
        }
        for attempt in 1..policy.short_attempts.max(1) {
            let retry = match &last {
                Err(failure)
                    if crate::workflow_publish::rate_limit_retry_after(failure, Utc::now())
                        .is_none() =>
                {
                    matches!(
                        failure,
                        PublishFailure::Failed(reason) if transient_publish_failure(reason)
                    )
                }
                _ => false,
            };
            if !retry {
                break;
            }
            tracing::warn!(
                step = step.as_str(),
                attempt,
                "a transient `publish-pr` failure; retrying briefly"
            );
            if !policy.short_delay.is_zero() {
                tokio::time::sleep(policy.short_delay.saturating_mul(attempt as u32)).await;
            }
            last = self.forge.publish(request.clone()).await;
        }
        last
    }

    /// What one declared step asks the forge to write, composed from the run's
    /// own ledger record: the frozen criteria and the deliverables for a pull
    /// request, the reviewer's verdict for a review.
    fn publish_request(
        &self,
        run: &WorkflowRun,
        template: &WorkflowTemplate,
        step: PublishStep,
        visit: u32,
    ) -> Result<PublishRequest, crate::workflow_publish::PublishFailure> {
        let cwd = self
            .resolve_cwd(run.cwd.as_deref())
            .map_err(|reason| {
                crate::workflow_publish::PublishFailure::Unavailable(format!(
                    "the run's working folder could not be resolved: {reason}"
                ))
            })?;
        match step {
            PublishStep::Issue => {
                let (title, body) = crate::workflow_publish::issue_text(run, template);
                Ok(PublishRequest {
                    step,
                    cwd,
                    run_id: run.id.clone(),
                    workflow: run.workflow.clone(),
                    stage: run.stage.clone(),
                    visit,
                    title,
                    body,
                    // `publish-issue` never runs at a gate (it is the start's),
                    // and a reference can only be adopted at start: the words
                    // here are the run's, so a template that moved the step
                    // would still read them rather than the engine's text.
                    references: run.criteria.clone(),
                    pull_request: None,
                })
            }
            PublishStep::PullRequest => {
                let (title, mut body) =
                    crate::workflow_publish::pull_request_text(run, template, &run.stage);
                if let Some(store) = self.doc_host.workflows() {
                    body.push_str(&crate::workflow_publish::report_images_section(
                        run,
                        template,
                        &run.stage,
                        &store.artifact_root(),
                    ));
                }
                Ok(PublishRequest {
                    step,
                    cwd,
                    run_id: run.id.clone(),
                    workflow: run.workflow.clone(),
                    stage: run.stage.clone(),
                    visit,
                    title,
                    body,
                    references: Vec::new(),
                    pull_request: None,
                })
            }
            PublishStep::Review => {
                // `post-review` is the reviewer thread's certification (ADR
                // 0061 §6, issue #338): a person's `confirm` `advance` is the
                // merge decision and is not posted as the stage's review.
                let Some(verdict) = run.published_verdict(&run.stage) else {
                    return Err(crate::workflow_publish::PublishFailure::Failed(format!(
                        "stage `{}` declares `post-review` and this run has no unspent verdict \
                         for it: the review posts the judgment the move consumes, so the \
                         reviewer thread (or the person) has to record one first",
                        run.stage
                    )));
                };
                // No pull request to write to is "nowhere to publish", not a
                // forge failure: a run that skipped its `publish-pr` (no
                // repository) reaches here, and the template's policy decides
                // whether that stops the stage (ADR 0061).
                let Some(pull_request) = run.published_pull_request() else {
                    return Err(crate::workflow_publish::PublishFailure::Unavailable(
                        "this run has no published pull request, so there is nothing to post a \
                         review to: the stage that opens one declares `publish-pr` and runs it \
                         before this gate"
                            .into(),
                    ));
                };
                let body =
                    crate::workflow_publish::review_text(run, template, &run.stage, visit, verdict);
                Ok(PublishRequest {
                    step,
                    cwd,
                    run_id: run.id.clone(),
                    workflow: run.workflow.clone(),
                    stage: run.stage.clone(),
                    visit,
                    title: format!(
                        "{}: `{}` on `{}`",
                        template.title,
                        verdict.word(),
                        run.stage
                    ),
                    body,
                    references: Vec::new(),
                    pull_request: pull_request.url.clone(),
                })
            }
        }
    }

    fn workflow_store(&self) -> Result<WorkflowStore, RpcError> {
        self.doc_host
            .workflows()
            .ok_or_else(|| RpcError::Failed("the workflow ledger is not wired here".into()))
    }

    /// Settle a `confirm` run whose pull request the person merged (issue #354).
    ///
    /// A `confirm` workflow's last gate waits for a verdict the person recorded
    /// (ADR 0058). "I merged it" is that verdict already given: the person did
    /// the thing the run was waiting to be allowed to record, so asking them a
    /// second time whether the task may be closed is one question too many.
    /// The engine cannot read consent out of prose, but it can read the forge.
    ///
    /// With the `merge` stage (issue #844), the same settlement also records
    /// the merge receipt the forge read proves: when the person merged a
    /// `confirm` run's published pull request while the run waited at its gate,
    /// the engine records their verdict, moves the run into `merge`, records
    /// the receipt and hands over `merge-receipt`, so the run reaches `done`
    /// without an agent merge call; a run already in `merge` whose pull
    /// request the person merged is settled the same way with the approval
    /// verdict that entered the stage. A run with no published URL, or a
    /// forge that cannot answer, keeps waiting for the person's word exactly as
    /// before.
    ///
    /// Returns the run as it stands after the check; a settlement that could
    /// not be made leaves it where it was, and the refusal is logged rather
    /// than raised: this is an additional way the run can settle, never a new
    /// way for a read to fail.
    async fn settle_merged_pull_request(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
    ) -> WorkflowRun {
        let pending = match store.person_merge_pending(&run.id) {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(run = %run.id, %error, "a confirm run's pending merge was not read");
                None
            }
        };
        if let Some(pending) = pending {
            match self.forge.pull_request_merged(&pending.url).await {
                Ok(true) => {}
                Ok(false) => return run.clone(),
                Err(error) => {
                    tracing::debug!(run = %run.id, url = %pending.url, %error,
                        "a confirm run's pull request was not readable; the person's word still ends it");
                    return run.clone();
                }
            }
            let reason = format!(
                "the pull request {} this run published was merged: merging it is the person's \
                 decision, so the run is settled rather than asked to close it a second time",
                pending.url
            );
            let recorded = match store.record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                &reason,
                &[],
                &[],
                "person",
                None,
                None,
                Utc::now(),
            ) {
                Ok(recorded) => recorded,
                Err(error) => {
                    tracing::warn!(run = %run.id, %error,
                        "a merged pull request could not settle its confirm run");
                    return run.clone();
                }
            };
            tracing::info!(run = %recorded.id, url = %pending.url, stage = %pending.stage,
                "a merged pull request settled a confirm workflow run");
            let template = workflows::template_of(&recorded);
            if template.is_merge_stage(&pending.to) {
                // The person merged the pull request themselves: move into the
                // merge stage without waking the worker for a merge that is
                // already done, record the forge-verified receipt and hand the
                // stage over to `done`. The person's verdict is the approval
                // the receipt stands on.
                match Box::pin(self.publish_stage(
                    &store,
                    &recorded,
                    TransitionOn::Advance,
                    &pending.to,
                    pending.edge.as_deref(),
                    Some("the person merged the pull request; moved into the merge stage to record the receipt"),
                ))
                .await
                {
                    Ok(PublishGate::Cleared) | Ok(PublishGate::Parked { .. }) => {}
                    Err(error) => {
                        tracing::warn!(run = %recorded.id, %error,
                            "the merge stage's publication did not run for a settled run");
                    }
                }
                let moved = match store.advance(
                    &recorded.id,
                    &pending.to,
                    pending.edge.as_deref(),
                    Some("the person merged the pull request; moved into the merge stage to record the receipt"),
                    Utc::now(),
                ) {
                    Ok(moved) => moved,
                    Err(error) => {
                        tracing::warn!(run = %recorded.id, %error,
                            "a merged pull request could not move its confirm run into the merge stage");
                        self.settle_task(&recorded);
                        return recorded;
                    }
                };
                let settled = match store.record_merge_receipt(
                    &moved.id,
                    &pending.url,
                    None,
                    Some("person merged on the forge"),
                    None,
                    Utc::now(),
                ) {
                    Ok(settled) => {
                        let _ = self
                            .drive(&store, &settled, TransitionOn::Deliverables)
                            .await;
                        store.get(&settled.id).unwrap_or(settled)
                    }
                    Err(error) => {
                        tracing::warn!(run = %moved.id, %error,
                            "a merged pull request's merge receipt could not be recorded");
                        moved
                    }
                };
                self.doc_host.close_workflow_input_requests(
                    &recorded.id,
                    &pending.stage,
                    "advance",
                    zeron_proto::InputActor::human(
                        Some(self.doc_host.device_id().to_string()),
                        "app",
                    ),
                );
                self.settle_task(&settled);
                return settled;
            }
            // The declared move is the template's, exactly as the person's
            // hand-made verdict would take it — and once: a drive that cannot
            // move the run (a deliverable still owed, a forge step that
            // refused) records the exception it always records rather than
            // retrying here.
            let person_outcome = recorded
                .verdicts
                .last()
                .filter(|verdict| verdict.is_person())
                .and_then(|verdict| verdict.outcome.clone());
            if let Some(outcome) = person_outcome.or_else(|| pending_person_outcome(&recorded)) {
                self.drive_outcome(store, &recorded, &outcome).await;
            } else {
                self.drive(store, &recorded, TransitionOn::Advance).await;
            }
            self.doc_host.close_workflow_input_requests(
                &recorded.id,
                &pending.stage,
                "advance",
                zeron_proto::InputActor::human(
                    Some(self.doc_host.device_id().to_string()),
                    "app",
                ),
            );
            let settled = store.get(&recorded.id).unwrap_or(recorded);
            self.settle_task(&settled);
            return settled;
        }
        // A run already in its merge stage on `confirm`, its approval verdict
        // already spent entering it: if the person merged the published pull
        // request by hand, the forge read is the receipt and the run settles
        // to `done` without an agent merge call.
        let template = workflows::template_of(run);
        if template.is_merge_stage(&run.stage)
            && template.merge_mode_for(run.path.as_deref())
                == zeron_proto::workflow::MergeMode::Confirm
        {
            let visit = run.visit_of(&run.stage);
            if run.merge_receipt(&run.stage, visit).is_some() {
                return run.clone();
            }
            let Some(url) = run
                .published_pull_request()
                .and_then(|row| row.url.clone())
            else {
                return run.clone();
            };
            match self.forge.pull_request_merged(&url).await {
                Ok(true) => {}
                Ok(false) => return run.clone(),
                Err(error) => {
                    tracing::debug!(run = %run.id, url = %url, %error,
                        "a confirm run's merge stage could not read the pull request; waiting for the agent");
                    return run.clone();
                }
            }
            let settled = match store.record_merge_receipt(
                &run.id,
                &url,
                None,
                Some("person merged on the forge"),
                None,
                Utc::now(),
            ) {
                Ok(recorded) => {
                    let _ = self
                        .drive(store, &recorded, TransitionOn::Deliverables)
                        .await;
                    store.get(&recorded.id).unwrap_or(recorded)
                }
                Err(error) => {
                    tracing::warn!(run = %run.id, %error,
                        "a merge receipt could not be recorded from the forge's merged state");
                    run.clone()
                }
            };
            self.settle_task(&settled);
            return settled;
        }
        run.clone()
    }

    /// Bring the task a run walks in line with where the run now stands (issue
    /// #339). Called after every step the engine takes and after a hand-driven
    /// `advance`, so a run reaching its terminal stage closes its task and a run
    /// waiting on the person says so — no agent has to be awake to report it.
    ///
    /// A ledger that cannot write is logged and not thrown at the caller: the
    /// run has already moved, and refusing the reply would tell a bot its step
    /// failed when the step is on the record. The boot reconcile reads the same
    /// rows again, so a missed write is retried rather than lost.
    fn settle_task(&self, run: &WorkflowRun) {
        let Some(tasks) = self.doc_host.tasks() else {
            return;
        };
        match tasks.reconcile_run(run, crate::tasks::standing_of(run), Utc::now()) {
            Ok(Some(task)) => tracing::info!(run = %run.id, task = %task.task_id,
                stage = %run.stage, status = task.status.as_str(),
                "a task's status followed its run"),
            Ok(None) => {}
            Err(error) => tracing::warn!(run = %run.id, error = %error,
                "the task's status did not follow its run"),
        }
    }

    /// The run a read names: by id/prefix/task, or (for an agent) the caller's
    /// own chat. `None` when the caller named nothing and its chat has no run.
    fn workflow_lookup(
        &self,
        store: &WorkflowStore,
        run: Option<&str>,
        task: Option<&str>,
        chat_id: Option<&str>,
    ) -> Result<Option<WorkflowRun>, RpcError> {
        if let Some(calling) = super::bot_threads::calling_chat() {
            // The review thread reads the one run it reviews, and reads it
            // whatever it names: it has no position of its own to miss.
            if let Some(reviewed) = store.of_review(&calling) {
                return Ok(Some(reviewed));
            }
            // A fan-out child reads the run its stage belongs to — the parent
            // whose join its outcome feeds — and nothing else (issue #89).
            if let Some((run, _)) = store.child_of_chat(&calling) {
                return Ok(Some(run));
            }
            let found = match named(run).or_else(|| named(task)) {
                Some(named) => Some(store.resolve(named).map_err(RpcError::Failed)?),
                None => store.of_chat(&calling),
            };
            return match found {
                Some(run) => self.workflow_of_caller(run).map(Some),
                None => Ok(None),
            };
        }
        if let Some(named) = named(run).or_else(|| named(task)) {
            return store.resolve(named).map(Some).map_err(RpcError::Failed);
        }
        let found = match named(chat_id) {
            Some(chat) => store.of_chat(chat),
            None => store.list(None, true).into_iter().next(),
        };
        Ok(found)
    }

    /// The run a write names, with the same scope as a read. A write always
    /// names one: the engine refuses to guess which task is being moved.
    fn workflow_named(
        &self,
        store: &WorkflowStore,
        run: Option<&str>,
        task: Option<&str>,
    ) -> Result<WorkflowRun, RpcError> {
        if let Some(calling) = super::bot_threads::calling_chat() {
            // A review thread is not a work context: it reviews here and moves
            // nothing, so every write but the verdict is refused by name.
            if let Some(reviewed) = store.of_review(&calling) {
                return Err(RpcError::Failed(format!(
                    "this is run {}'s review thread: it moves nothing — read the run with \
                     `workflow_state` and record your verdict with `workflow_verdict`",
                    reviewed.id
                )));
            }
            if store.child_of_chat(&calling).is_some() {
                return Err(RpcError::Failed(
                    "a fan-out child moves nothing: read the run with `workflow_state` and \
                     record what you produced with `workflow_child_report`"
                        .into(),
                ));
            }
            let found = match named(run).or_else(|| named(task)) {
                Some(named) => store.resolve(named).map_err(RpcError::Failed)?,
                None => store.of_chat(&calling).ok_or_else(|| {
                    RpcError::Failed(
                        "this chat has no workflow run: start one (`workflow_state` action \
                         `start`) before recording its stages"
                            .into(),
                    )
                })?,
            };
            return self.workflow_of_caller(found);
        }
        let named_run = named(run).or_else(|| named(task)).ok_or_else(|| {
            RpcError::BadParams("name the run: its id, a unique id prefix, or its task".into())
        })?;
        store.resolve(named_run).map_err(RpcError::Failed)
    }

    /// One run an agent caller may touch: its own chat's, or it is refused by
    /// name. A run belongs to the chat that started it — that is its identity.
    fn workflow_of_caller(&self, run: WorkflowRun) -> Result<WorkflowRun, RpcError> {
        let Some(calling) = super::bot_threads::calling_chat() else {
            return Ok(run);
        };
        match run.chat_id.as_deref() {
            Some(chat) if chat == calling => Ok(run),
            _ => Err(RpcError::Failed(format!(
                "workflow run {} belongs to another task's chat: a run is walked by the chat \
                 that started it",
                run.id
            ))),
        }
    }

    /// The run as a caller reads it: its position, whether it is finished, the
    /// loop counts against the skill's documented limits, and the frozen
    /// criteria.
    pub(super) fn workflow_view(&self, run: &WorkflowRun) -> serde_json::Value {
        let template = workflows::template_of(run);
        let mut value = serde_json::to_value(run).unwrap_or_default();
        let object = value.as_object_mut().expect("a run is an object");
        object.insert("finished".into(), template.is_finished(&run.stage).into());
        object.insert("summary".into(), run.summary().into());
        object.insert("template".into(), template.view());
        // Every edge the workflow counts, including the ones not yet crossed:
        // a reader sees `review-fix` at 0 of 3 rather than a key that appears
        // only after the first round.
        let mut loops = serde_json::Map::new();
        for looped in &template.loops {
            let count = run.loop_count(&looped.edge);
            loops.insert(
                looped.edge.clone(),
                json!({
                    "count": count,
                    "limit": looped.limit,
                    "limitReached": looped.limit.is_some_and(|limit| count >= limit),
                    "onExhaust": looped.on_exhaust.as_ref().map(|exhaust| json!({
                        "edge": exhaust.edge,
                    })),
                }),
            );
        }
        // A row written before an edge was declared keeps its count visible.
        for (edge, count) in &run.loops {
            loops
                .entry(edge.clone())
                .or_insert_with(|| {
                    json!({ "count": count, "limit": null, "limitReached": false, "onExhaust": null })
                });
        }
        object.insert("loopsView".into(), loops.into());
        // Issue #87: what this stage declared it would produce, and which of
        // those the run has not handed over yet — the work chat reads `owed` to
        // know what it must still deliver before asking for a move.
        let produces = template.produces(&run.stage).to_vec();
        let owed: Vec<&str> = produces
            .iter()
            .map(String::as_str)
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        let mut contract = json!({
            "stage": run.stage,
            "produces": produces,
            "judged": template.is_judged(&run.stage),
            // Issue #419: the named outcomes this stage's judgment may use, so
            // a reviewer names one rather than meeting the refusal.
            "outcomes": template.outcomes(&run.stage),
            // Issue #578: when completing this stage is the run's last move,
            // who says the word that finishes it — so a reader does not have to
            // combine `mergeMode` with the transition table itself.
            "decides": template
                .finishing_mode(&run.stage, run.path.as_deref())
                .map(|mode| match mode {
                    zeron_proto::workflow::MergeMode::Auto => "reviewer",
                    zeron_proto::workflow::MergeMode::Confirm => "person",
                }),
            // Issue #292: what the engine writes to the forge when this stage
            // is left, and what the gate does when there is nowhere to publish
            // to (ADR 0061) — so a reader sees the gate rather than meeting it
            // in a refusal.
            "publishes": template
                .publishes(&run.stage)
                .iter()
                .map(|declared| json!({
                    "step": declared.step.as_str(),
                    "onUnavailable": declared.on_unavailable.as_str(),
                }))
                .collect::<Vec<serde_json::Value>>(),
        });
        // A workflow that names no role has no key to show: only the bundled
        // template names roles, and a YAML one stays exactly as its author
        // wrote it.
        if let Some(role) = template.role_of(&run.stage) {
            contract["role"] = json!(role);
        }
        // The role that decides a judged stage, so a reader sees which
        // per-bot binding (a dedicated decision model, or the reviewer
        // fallback) will judge it.
        if template.is_judged(&run.stage) {
            contract["decisionRole"] = json!(template.decision_role_of(&run.stage));
        }
        object.insert("contract".into(), contract);
        object.insert("owed".into(), json!(owed));
        // The task's issue, when the run filed or adopted one (issue #362):
        // its own field because it is the task's address in the person's forge,
        // not one of many forge writes — a reader should not have to scan
        // `publications` for it.
        object.insert(
            "issue".into(),
            serde_json::to_value(run.published_issue()).unwrap_or(serde_json::Value::Null),
        );
        object.insert(
            "unspentVerdict".into(),
            serde_json::to_value(run.unspent_verdict(&run.stage)).unwrap_or_default(),
        );
        // Issue #240: the threads this task's run reviews in, by role, and
        // whether a review of the current stage is still out. The thread
        // outlives a verdict — it takes the next round — so its existence is
        // not the answer: it is running when it was briefed for this stage's
        // visit and no verdict for that visit has been recorded yet.
        let decision_role = template.decision_role_of(&run.stage);
        let review_running = run.thread(decision_role).is_some_and(|thread| {
            // The run's own chat is its work thread, never a review thread,
            // even when a template names the work role as its decision role.
            run.chat_id.as_deref() != Some(thread.chat_id.as_str())
                && thread.sent_at.is_some()
                && thread.briefed_stage.as_deref() == Some(run.stage.as_str())
                && thread.briefed_visit == Some(run.visit_of(&run.stage))
                && run.unspent_verdict(&run.stage).is_none()
        });
        object.insert("reviewRunning".into(), json!(review_running));
        // Issue #89: the children this stage fanned out, the rule the join
        // collects them on, and whether the stage may fan out at all — the same
        // data `advance` refuses on, so a reader sees the debt rather than
        // discovering it in a refusal.
        object.insert(
            "fanout".into(),
            run.live_fanout()
                .map(fanout_view)
                .unwrap_or(serde_json::Value::Null),
        );
        // Issue #845: the durable waits on the run, with `wait` naming the
        // first open one so the common single-wait read stays a row like
        // `attention`. `waits` keeps the full trace (closed evidence included)
        // and `openWaits` is the concurrent open set.
        let waits: Vec<serde_json::Value> =
            run.waits.iter().map(|wait| self.wait_view(wait)).collect();
        let open_waits: Vec<serde_json::Value> =
            run.open_waits().map(|wait| self.wait_view(wait)).collect();
        object.insert(
            "wait".into(),
            open_waits
                .first()
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        );
        object.insert("waits".into(), json!(waits));
        object.insert("openWaits".into(), json!(open_waits));
        object.insert("fanoutStages".into(), json!(template.fanout_stages()));
        // The named route this run walks (issue #419): read back so a caller
        // knows which stages it may occupy, and `nextStages` filters by it.
        object.insert(
            "pathView".into(),
            match run.path.as_deref().and_then(|name| template.path(name)) {
                Some(path) => {
                    let mut view = json!({
                        "name": path.name,
                        "entry": path.entry,
                        "stages": path.stages,
                    });
                    if let Some(mode) = path.merge_mode {
                        view["mergeMode"] = json!(mode.as_str());
                    }
                    view
                }
                None => serde_json::Value::Null,
            },
        );
        object.insert("paths".into(), json!(template.path_names()));
        // The deposited destination is the parent's word for the engine, not
        // the reviewer's input (issue #1206): a review thread never sees it.
        let reviewer_viewing = super::bot_threads::calling_chat().is_some_and(|calling| {
            run.thread_of_chat(&calling).is_some_and(|thread| {
                run.chat_id.as_deref() != Some(thread.chat_id.as_str())
            })
        });
        if reviewer_viewing {
            object.remove("destination");
        } else {
            object.insert("destination".into(), json!(run.destination));
        }
        object.insert(
            "nextStages".into(),
            if template.is_finished(&run.stage) {
                json!([])
            } else {
                template
                    .next_stages_on(run.path.as_deref(), &run.stage)
                    .into_iter()
                    .map(serde_json::Value::from)
                    .collect::<Vec<serde_json::Value>>()
                    .into()
            },
        );
        value
    }
}

/// Whether a forge failure reads as a transient transport/provider condition
/// worth a bounded automatic retry for `publish-pr`, rather than a refusal of
/// the request itself (a detached HEAD, a default branch, a conflict, an auth
/// error). The classification is deliberately narrow: retrying a permanent
/// refusal would only delay the failure the caller has to fix.
fn transient_publish_failure(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    [
        "timed out",
        "timeout",
        "rate limit",
        "secondary rate",
        "temporarily unavailable",
        "temporary failure",
        "transient",
        "try again",
        "502",
        "503",
        "504",
        "connection reset",
        "connection refused",
        "connection aborted",
        "broken pipe",
        "server error",
        "bad gateway",
        "service unavailable",
        "http 5",
    ]
    .iter()
    .any(|needle| reason.contains(needle))
}

/// A caller-supplied name, trimmed; `None` for an empty one.
fn named(named: Option<&str>) -> Option<&str> {
    named.map(str::trim).filter(|named| !named.is_empty())
}

/// Whether a caller's `named` is this child: its id, its chat, or its label.
fn slot_named(child: &WorkflowChild, named: &str) -> bool {
    child.id == named || child.chat_id == named || child.label.eq_ignore_ascii_case(named)
}

/// A fan-out as a caller reads it: the rule it joins on, every child with its
/// identity and outcome, and what the join is still waiting for (issue #89).
fn fanout_view(fanout: &WorkflowFanOut) -> serde_json::Value {
    json!({
        "id": fanout.id,
        "stage": fanout.stage,
        "visit": fanout.visit,
        "join": fanout.join.as_str(),
        "quorum": fanout.quorum,
        "open": fanout.open(),
        "joinedAt": fanout.joined_at,
        "abandoned": fanout.abandoned,
        "satisfied": fanout.satisfied(),
        "succeeded": fanout.succeeded(),
        "waitingOn": fanout.running().iter().map(|child| child.label.clone())
            .collect::<Vec<String>>(),
        "failed": fanout.failed().iter().map(|child| child.label.clone())
            .collect::<Vec<String>>(),
        "children": fanout.children.iter().map(|child| json!({
            "id": child.id,
            "slot": child.slot,
            "label": child.label,
            "chatId": child.chat_id,
            "readOnly": child.read_only,
            "cwd": child.cwd,
            "brief": child.brief,
            "startedAt": child.started_at,
            "sentAt": child.sent_at,
            "running": child.running(),
            "outcome": child.outcome,
        })).collect::<Vec<serde_json::Value>>(),
    })
}

/// What `open_review` did: the review was already running for this stage visit,
/// or this call opened or re-briefed it.
enum ReviewOpen {
    AlreadyOpen {
        run: WorkflowRun,
        thread: WorkflowThread,
    },
    Opened {
        run: WorkflowRun,
        thread: WorkflowThread,
    },
}

impl ReviewOpen {
    fn run(&self) -> &WorkflowRun {
        match self {
            ReviewOpen::AlreadyOpen { run, .. } | ReviewOpen::Opened { run, .. } => run,
        }
    }
}

/// What the engine did on its own after a write it watches (issue #301): the
/// step it took, the review it opened, or the exception it woke the run's chat
/// about. The reply carries it, so a caller reads the position rather than
/// inferring it and asking again.
#[derive(Debug, Default)]
struct Driven {
    /// The stage the run is in after the engine's step, when it took one.
    stage: Option<String>,
    /// The stage it left.
    from: Option<String>,
    /// The edge it crossed, when the transition named one.
    edge: Option<String>,
    review_opened: bool,
    woke_chat: bool,
    /// Whether the chat the woken one was is the conversation that started the
    /// work rather than the run's own thread (issue #353): a step only a person
    /// can take is theirs to hear about.
    woke_person: bool,
    /// Why the engine could not take the step it wanted: the exception.
    waiting: Option<String>,
    /// The durable wait a rate-limited `publish-pr` parked on (issue #911):
    /// the move will be taken automatically when it resolves.
    wait_id: Option<String>,
}

impl Driven {
    fn view(&self) -> serde_json::Value {
        json!({
            "stage": self.stage,
            "from": self.from,
            "edge": self.edge,
            "reviewOpened": self.review_opened,
            "wokeChat": self.woke_chat,
            "wokePerson": self.woke_person,
            "waiting": self.waiting,
            "wait": self.wait_id,
        })
    }

    /// Whether the engine moved the run or opened its review: the caller's own
    /// `advance` is then a no-op, and the reply says so.
    fn acted(&self) -> bool {
        self.stage.is_some() || self.review_opened
    }
}

/// Whether the stage has handed over everything it declares: the trigger for
/// the engine's own next step. A stage that declares nothing is complete as
/// soon as it is entered, which is what makes a judged stage with no
/// deliverable of its own open its review on entry.
fn evidence_complete(
    template: &zeron_proto::workflow::WorkflowTemplate,
    run: &WorkflowRun,
) -> bool {
    template
        .produces(&run.stage)
        .iter()
        .all(|name| run.owed_artifact(&run.stage, name).is_some())
}

/// The sentence a stage's brief carries when a move out of that stage ends the
/// run (issue #578): which word finishes, who says it, and what that means for
/// the merge. It is generated from the frozen template's transitions and
/// `mergeMode`, so the words the bot reads at the stage are the words the gate
/// enforces — and a branching stage names only the outcome that concludes.
///
/// `reviewer` is true for the reviewer's brief, where "your verdict" is the
/// thing that moves the run; the worker's brief says "the judgment on this
/// stage", because the judgment is not its own to give.
fn finishing_note(
    template: &zeron_proto::workflow::WorkflowTemplate,
    stage: &str,
    path: Option<&str>,
    reviewer: bool,
) -> Option<String> {
    let mode = template.finishing_mode(stage, path)?;
    let terminal = template.terminal.trim();
    let transitions = template.finishing_transitions(stage, path);
    let routes: Vec<String> = transitions
        .iter()
        .map(|step| match step.on {
            zeron_proto::workflow::TransitionOn::Outcome => format!(
                "the outcome `{}`",
                step.outcome.as_deref().unwrap_or("(unnamed)")
            ),
            _ => "`advance`".to_string(),
        })
        .collect();
    let merge_targets: Vec<&str> = transitions
        .iter()
        .filter(|step| template.is_merge_stage(&step.to))
        .map(|step| step.to.as_str())
        .collect();
    let merges = !merge_targets.is_empty();
    let integration = template.integration_for(path);
    let phrase = if merges {
        "finishes this stage's approval"
    } else {
        "ends the run"
    };
    let only = match routes.as_slice() {
        [one] => format!("Only {one} {phrase}."),
        many => format!("Only these moves {phrase}: {}.", many.join(", ")),
    };
    let when = if routes.len() == 1 {
        "When it is taken"
    } else {
        "When one of them is taken"
    };
    let actor = if reviewer {
        "A verdict on this stage can take one of those moves."
    } else {
        "The judgment on this stage can take one of those moves (or the stage completes \
         it, when it is not judged)."
    };
    Some(match mode {
        zeron_proto::workflow::MergeMode::Auto => {
            let closing = if let Some(merge_stage) = merge_targets.first() {
                match integration {
                    Integration::GitHubPullRequest => format!(
                        "{when}, the engine moves it to `{merge_stage}` — the agent merges with \
                         the checkout remote's forge CLI (after waiting for green CI with \
                         `workflow_wait` when checks apply) and records the verified receipt with \
                         `workflow_merge`, which hands over `merge-receipt` and moves the run to \
                         `{terminal}`"
                    ),
                    Integration::LocalFastForward => format!(
                        "{when}, the engine moves it to `{merge_stage}`, where `workflow_merge` \
                         has the engine rebase the work branch onto the default branch and \
                         fast-forward push it (no pull request) and records `merge-receipt`, \
                         which moves the run to `{terminal}`"
                    ),
                }
            } else {
                format!(
                    "{when}, the engine moves it to `{terminal}`: this template declares no \
                     merge stage, so the run ends on what it handed over"
                )
            };
            let landing = if merges {
                format!(
                    "otherwise the run reaches `{terminal}` when the verified merge receipt is \
                     recorded."
                )
            } else {
                format!("otherwise the run is `{terminal}` when the move lands.")
            };
            format!(
                "**Who finishes:** this template declares `mergeMode: auto`. {only} {actor} \
                 {closing}. No person's approval is needed — an `auto` \
                 run is not waiting for one, so do not stop and ask the person to approve or \
                 merge it. A stage merely awaiting human approval is not a reason to `escalate` \
                 here; there is no such wait. Every other move out of this stage continues the \
                 walk. If a declared forge step is refused, the engine records the refusal and \
                 wakes the chat that owes the next step; {landing}\n"
            )
        }
        zeron_proto::workflow::MergeMode::Confirm => {
            let destination = merge_targets.first().copied().unwrap_or(terminal);
            if reviewer {
                format!(
                    "**Who finishes:** this template declares `mergeMode: confirm`. {only} \
                     Taking it certifies the stage but does not finish the run: the move into \
                     `{destination}` waits for the person's own verdict, recorded from the app \
                     (`RecordWorkflowVerdict`, `judge: \"person\"`). Record the verdict the \
                     stage earns; the engine wakes the conversation that started the work to \
                     ask the person. Do not `escalate` merely because that verdict is required — \
                     `advance` is what certifies the stage and starts the wait. Every other move \
                     out of this stage continues the walk.\n"
                )
            } else {
                let decision = if merges {
                    match integration {
                        Integration::GitHubPullRequest => {
                            "approve it (their verdict moves the run into the merge stage, where \
                             the agent merges and records the receipt), ask for another round, or \
                             stop"
                        }
                        Integration::LocalFastForward => {
                            "approve it (their verdict moves the run into the merge stage, where \
                             the engine rebases and fast-forward pushes the work locally and \
                             records the receipt), ask for another round, or stop"
                        }
                    }
                } else {
                    "accept the work, ask for another round, or stop"
                };
                format!(
                    "**Who finishes:** this template declares `mergeMode: confirm`. {only} If \
                     the judgment takes one of them, the run waits for the person's own verdict, \
                     recorded from the app (`RecordWorkflowVerdict`, `judge: \"person\"`). Ask \
                     the person to decide — {decision} — and do not move the run yourself; their \
                     word is the only one that gate counts. Every other move out of this stage \
                     continues the walk.\n"
                )
            }
        }
    })
}

/// The brief the run's own chat gets when the run reaches its terminal stage
/// (issue #578). It names the ledger row for the merge — the URL, or the reason
/// the declared step skipped — and says the run is done, so the worker reports
/// it instead of asking the person for a decision that no longer exists.
fn completion_brief(
    run: &WorkflowRun,
    template: &zeron_proto::workflow::WorkflowTemplate,
) -> String {
    let mut prompt = format!(
        "Workflow run {} (`{}` workflow) has reached its terminal stage `{}` (visit {}) and is \
         done.\n\n",
        run.id,
        run.workflow,
        run.stage,
        run.visit_of(&run.stage)
    );
    if let Some(step) = run.history.last() {
        prompt.push_str(&format!(
            "The step it crossed: `{}` → `{}`",
            step.from.as_deref().unwrap_or("?"),
            step.to
        ));
        if let Some(edge) = step.edge.as_deref() {
            prompt.push_str(&format!(" on edge `{edge}`"));
        }
        prompt.push_str(".\n");
    }
    let local = template.integration_for(run.path.as_deref()) == Integration::LocalFastForward;
    match run
        .publications
        .iter()
        .rev()
        .find(|row| row.step == PublicationStep::Merge)
    {
        Some(row) if row.published => {
            let landed = if local {
                "The engine integrated the work locally and recorded the merge receipt"
            } else {
                "The merge receipt is on the record"
            };
            prompt.push_str(&format!(
                "{landed}: {}\n",
                row.url.as_deref().unwrap_or(row.detail.as_str())
            ))
        }
        Some(row) => prompt.push_str(&format!(
            "The merge receipt did not land: {}\n",
            row.detail
        )),
        None => prompt.push_str(
            "No merge receipt was recorded for this run: the run ended on a conclusion with \
             nothing to merge, or this template declares no merge stage.\n",
        ),
    }
    let where_the_work_is = if local {
        "the integrated default branch"
    } else {
        "the pull request"
    };
    prompt.push_str(&format!(
        "\nThe run is done (`{}`, terminal stage `{}`). Report it in your own words — the result \
         and where the work is ({where_the_work_is}, or the artifact the run handed over) — and do \
         not ask the person to approve or merge what the engine has already finished. Read \
         `workflow_state` if you need the ledger's exact rows; do not move the run again.",
        template.title, template.terminal
    ));
    prompt
}

/// The compact ledger snapshot handed to every non-reviewer work node (issue
/// #1206): purpose, acceptance criteria, the route so far with its intent and
/// decisions, and the gates not yet passed. The reviewer is deliberately never
/// given it — its brief carries only the criteria and the diff.
fn ledger_snapshot(
    run: &WorkflowRun,
    template: &zeron_proto::workflow::WorkflowTemplate,
) -> String {
    let mut out = String::new();
    out.push_str("\n### Ledger snapshot (compact)\n");
    out.push_str(&format!("- Purpose: `{}` workflow, task `{}`\n", run.workflow, run.task_id));
    out.push_str("- Acceptance criteria:\n");
    if run.criteria.is_empty() {
        out.push_str("  - (none were frozen)\n");
    } else {
        for criterion in &run.criteria {
            out.push_str(&format!("  - {criterion}\n"));
        }
    }
    out.push_str("- Route so far (intent and decisions):\n");
    if run.history.is_empty() {
        out.push_str("  - (no steps yet)\n");
    } else {
        for step in &run.history {
            out.push_str(&format!(
                "  - {} -> {}{}{}\n",
                step.from.as_deref().unwrap_or("start"),
                step.to,
                step.edge
                    .as_deref()
                    .map(|edge| format!(" (edge `{edge}`)"))
                    .unwrap_or_default(),
                step.note
                    .as_deref()
                    .map(|note| format!(": {}", note.trim()))
                    .unwrap_or_default()
            ));
        }
        for verdict in &run.verdicts {
            out.push_str(&format!(
                "  - verdict on `{}`: {} ({}): {}\n",
                verdict.stage,
                verdict.word(),
                verdict.id,
                verdict.reason.trim()
            ));
        }
    }
    out.push_str("- Gates not yet passed:\n");
    let mut any_gate = false;
    for stage in &template.stages {
        if !template.is_judged(stage) {
            continue;
        }
        if !template.path_includes(run.path.as_deref(), stage) {
            continue;
        }
        if stage.eq_ignore_ascii_case(&run.stage) && run.unspent_verdict(&run.stage).is_some() {
            continue;
        }
        if template.is_finished(stage) {
            continue;
        }
        // A judged stage the run has already left is a gate it passed: its
        // verdict or route is in the history, and listing it again would say
        // the gate still lies ahead. A stage revisited after a loop is not
        // passed for the current visit.
        let last_entry = run
            .history
            .iter()
            .rposition(|step| step.to.eq_ignore_ascii_case(stage));
        let last_leave = run.history.iter().rposition(|step| {
            step.from
                .as_deref()
                .is_some_and(|from| from.eq_ignore_ascii_case(stage))
        });
        if let (Some(leave), entry) = (last_leave, last_entry)
            && entry.is_none_or(|entry| leave > entry)
        {
            continue;
        }
        any_gate = true;
        out.push_str(&format!(
            "  - `{stage}` (judged{}{})\n",
            if template.is_merge_stage(stage) { ", merge" } else { "" },
            if template.is_merge_stage(stage) {
                format!(
                    ", mergeMode: {}",
                    template.merge_mode_for(run.path.as_deref()).as_str()
                )
            } else {
                String::new()
            }
        ));
    }
    if !any_gate {
        out.push_str("  - (none)\n");
    }
    out
}

/// The brief the run's own chat gets when the engine moves the run out of its
/// stage (issue #301): the stage it is in now, what that stage hands over, and
/// what the judgment that sent it here found. Nothing about the orchestration —
/// the bot's context holds the work.
fn stage_brief(
    run: &WorkflowRun,
    template: &zeron_proto::workflow::WorkflowTemplate,
    from: &str,
) -> String {
    stage_brief_from(run, template, Some(from))
}

/// The entry stage's brief, for a workflow task started by `start_task`: there
/// was no move into the entry stage, so the header says where the run starts
/// rather than naming a previous stage.
pub(crate) fn entry_stage_brief(run: &WorkflowRun) -> String {
    let template = workflows::template_of(run);
    stage_brief_from(run, &template, None)
}

fn stage_brief_from(
    run: &WorkflowRun,
    template: &zeron_proto::workflow::WorkflowTemplate,
    from: Option<&str>,
) -> String {
    let mut prompt = String::new();
    match from {
        Some(from) => {
            prompt.push_str(&format!(
                "The engine moved workflow run {} (`{}` workflow) from `{}` into stage `{}` (visit {}).\n\n",
                run.id,
                run.workflow,
                from,
                run.stage,
                run.visit_of(&run.stage)
            ));
            if let Some(step) = run.history.last() {
                prompt.push_str(&format!("The step it crossed: `{from}` → `{}`", step.to));
                if let Some(edge) = step.edge.as_deref() {
                    prompt.push_str(&format!(" on edge `{edge}`"));
                }
                prompt.push('\n');
            }
        }
        None => {
            prompt.push_str(&format!(
                "Workflow run {} (`{}` workflow) starts in stage `{}` (visit {}).\n\n",
                run.id,
                run.workflow,
                run.stage,
                run.visit_of(&run.stage)
            ));
        }
    }
    prompt.push_str(&ledger_snapshot(run, template));
    // The judgment that sent the run here is the actionable part of the move: a
    // `loopBack` says what to fix, an `advance` says why the round passed.
    if let Some(from) = from
        && template.is_judged(from)
        && let Some(verdict) = run
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.stage == from)
    {
        prompt.push_str(&format!(
            "\nThe verdict on `{from}`: {} ({}).\n",
            verdict.word(),
            verdict.id
        ));
        if !verdict.reason.trim().is_empty() {
            prompt.push_str(&format!("What it found: {}\n", verdict.reason.trim()));
        }
        if !verdict.scores.is_empty() {
            prompt.push_str("Per criterion:\n");
            for score in &verdict.scores {
                let graded = score
                    .pass
                    .map(|pass| {
                        if pass {
                            "pass".to_string()
                        } else {
                            "fail".to_string()
                        }
                    })
                    .or_else(|| score.score.map(|score| format!("{score}/100")))
                    .unwrap_or_else(|| "not scored".to_string());
                prompt.push_str(&format!(
                    "- {}: {graded}{}\n",
                    score.criterion,
                    if score.note.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", score.note.trim())
                    }
                ));
            }
        }
    }
    if template.is_merge_stage(&run.stage) {
        if template.integration_for(run.path.as_deref()) == Integration::LocalFastForward {
            prompt.push_str(&format!(
                "\nThis is the `{}` stage: the approval verdict that entered it is on the \
                 ledger. This run uses `integration: local-ff` (no pull request): hand over \
                 `{MERGE_RECEIPT}` by calling `workflow_merge` once with `method: \"local-ff\"` \
                 and no `url`. The engine rebases the work branch onto the checkout's default \
                 branch and fast-forward pushes it, and records the receipt that moves the run \
                 to `{}`. Do not run `git rebase` or `git push` by hand, and do not call \
                 `advance`: `workflow_merge` is the handover.\n",
                run.stage, template.terminal
            ));
            return prompt;
        }
        prompt.push_str(&format!(
            "\nThis is the `{}` stage: the approval verdict that entered it is on the ledger. \
             Hand over `{MERGE_RECEIPT}` by performing the merge and recording it with \
             `workflow_merge`.\n\n\
             Before merging, make sure the change is safe to merge:\n\
             - Check the checkout's remote (`git remote -v`): use the forge CLI that matches \
               it, not habit — `gh` for GitHub (`gh pr merge`), `glab` for GitLab \
               (`glab mr merge`), `tea` for Forgejo, or plain `git` where that is the forge's \
               way. You are allowed and expected to merge here; the engine no longer does it.\n\
             - If CI checks apply, wait for this head's checks to be green with `workflow_wait` \
               (`action: \"start\"`, `kind: \"changeRequestCi\"`, `expect: \"ci-passed\"`, the \
               branch and the commit `headOid`, with a `reason`) and end your turn; the engine \
               wakes you once with the observed result. Do not merge on red CI, and do not hold \
               a turn open polling `gh pr checks`. If the wake reports a failure or moved head, \
               fix it through a `fix` round and declare a fresh wait on the new head. If the \
               checks are already green, merge now.\n\
             - Already merged is success: the person may have merged it by hand. Do not merge \
               twice; record the receipt for the merged change request.\n\n\
             After the merge succeeds, call `workflow_merge` once with `url` (the merged change \
             request URL — https, in this run's repository), `head_oid` (the commit you merged, \
             matching the checkout HEAD) and `method` (a short line naming the CLI/method you \
             used). The engine verifies the approval verdict, this stage, the repository URL, \
             the pinned head and any published pull request row before it records the receipt \
             and the `merge-receipt` deliverable; recording it hands the stage over and the run \
             moves to `{}`.\n",
            run.stage, template.terminal
        ));
        prompt.push_str(
            "\nDo not call `advance` for this stage: `workflow_merge` is the handover, and the \
             engine takes the step itself.",
        );
        return prompt;
    }
    let produces = template.produces(&run.stage);
    prompt.push_str(&format!(
        "\nThis stage hands over {}: ",
        if produces.is_empty() {
            "nothing of its own".to_string()
        } else {
            produces.join(", ")
        }
    ));
    if produces.is_empty() {
        prompt.push_str(
            "do the work the procedure names for it, in your own context, and stop when it is \
             done: the stage declares no deliverable of its own to hand over.\n",
        );
    } else {
        prompt.push_str(
            "do the work in your own context and write the whole of it with `workflow_artifact`, \
             naming it as above (one call per deliverable).\n",
        );
    }
    if let Some(note) = finishing_note(template, &run.stage, run.path.as_deref(), false) {
        prompt.push('\n');
        prompt.push_str(&note);
    }
    if template.is_judged(&run.stage) {
        prompt.push_str(
            "\nTo choose where this judged gate moves on its OK, deposit that destination with \
             `advance` (`deposit: \"<stage>\"`): it moves nothing now, the reviewer is not told \
             it, its OK moves the run there, and its NG returns the work to you with its notes. \
             A deposit is refused on the run's entry stage, where there is no earlier work stage \
             to return an NG to.",
        );
    }
    if template.is_judged(&run.stage) {
        prompt.push_str(
            "\nThe engine takes the next step itself: it sends the run to the next stage the \
             template declares when this stage's deliverables are recorded, and it opens and \
             briefs the reviewer for a judged stage. Do not ask for a review and do not call \
             `advance` to move the run — the one `advance` call this stage asks of you is the \
             `deposit` above, which moves nothing. The position is read back with \
             `workflow_state`, and the engine wakes you only when it cannot take the step (a \
             loop cap, an escalated verdict, or a wait the template declares for the person).",
        );
    } else {
        prompt.push_str(
            "\nThe engine takes the next step itself: it sends the run to the next stage the \
             template declares when this stage's deliverables are recorded, and it opens and \
             briefs the reviewer for a judged stage. Do not ask for a review and do not call \
             `advance` — the position is read back with `workflow_state`, and the engine wakes \
             you only when it cannot take the step (a loop cap, an escalated verdict, or a wait \
             the template declares for the person).",
        );
    }
    prompt
}

/// The brief the run's own chat gets when the engine could not take the step
/// it wanted (issue #301): what the ledger refused, and what is left to decide.
fn exception_brief(run: &WorkflowRun, reason: &str) -> String {
    format!(
        "Workflow run {} (`{}` workflow) stopped in stage `{}` (visit {}) — the engine could not \
         take the next step itself:\n\n{reason}\n\n\
         This is the exception path: the engine walks the happy path, and wakes you only when a \
         step is yours to take. Read the run with `workflow_state` (the stage, the verdicts, what \
         it still owes, and this exception), then do one of:\n\
         - record the deliverable the stage is waiting on, and the engine takes the step;\n\
         - take the decision yourself when the workflow leaves it to you, with `advance` (and the \
         edge the procedure names);\n\
         - tell the person what needs their word, and wait for it — an escalated verdict and a \
         capped loop wait for them, not for you.",
        run.id,
        run.workflow,
        run.stage,
        run.visit_of(&run.stage)
    ) + &ledger_snapshot(run, &workflows::template_of(run))
}

/// A workflow thread's turn settled `completed`: if the run is still in a
/// stage that owes a deliverable or carries an unspent exception, wake the
/// run's own thread with the exception brief so the run cannot be stranded by
/// a turn that ended in prose. This is the settle-time half of the workflow's
/// "the engine takes the step" path (issue #823).
///
/// The hook is called from the bot-thread supervisor after a `completed`
/// settle. It only re-wakes the run's own working chat, and only for the
/// worker's own debt (a person-wait stays with the person).
pub(crate) fn workflow_thread_settled(
    doc_host: &crate::doc_host::DocHost,
    chat_id: &str,
    settled_message_id: &str,
) {
    let Some(store) = doc_host.workflows() else {
        return;
    };
    // The decision thread's settle watchdog: a turn that ends `completed`
    // without recording its verdict leaves the run waiting on a judgment nobody
    // is producing. Re-wake that thread once per brief with a reminder that
    // names the stage and the one call it still owes. The settled turn has to
    // be the turn carrying the current brief: an earlier stage's turn settling
    // after a re-brief must not nudge the new stage before its own brief runs.
    if let Some(run) = store.of_review(chat_id) {
        let template = workflows::template_of(&run);
        if template.is_finished(&run.stage) || !template.is_judged(&run.stage) {
            return;
        }
        let stage = run.stage.clone();
        let visit = run.visit_of(&stage);
        let Some(thread) = run.thread_of_chat(chat_id).cloned() else {
            return;
        };
        if thread.brief_message_id.as_deref() != Some(settled_message_id)
            || thread.briefed_stage.as_deref() != Some(stage.as_str())
            || thread.briefed_visit != Some(visit)
            || run.unspent_verdict(&stage).is_some()
            || (thread.nudged_stage.as_deref() == Some(stage.as_str())
                && thread.nudged_visit == Some(visit))
        {
            return;
        }
        let prompt = review_watchdog_brief(&run, &stage, visit);
        let Some(request) = doc_host.request_from_chat_row(chat_id, &prompt) else {
            return;
        };
        let message_id = crate::new_id();
        match doc_host.queue_command(
            chat_id,
            super::SessionCommandPayload::Run {
                request,
                message_id: message_id.clone(),
            },
        ) {
            Ok(_) => {
                if let Err(error) =
                    store.mark_thread_nudged(&run.id, &thread.role, Utc::now())
                {
                    tracing::warn!(run = %run.id, error = %error,
                        "the reviewer watchdog nudge could not be recorded");
                }
                if let Some(threads) = doc_host.bot_threads() {
                    threads.reopen(chat_id, &message_id);
                }
                tracing::info!(run = %run.id, stage = %stage, chat = chat_id,
                    "a settled reviewer thread was re-woken without a verdict");
            }
            Err(error) => {
                tracing::warn!(run = %run.id, chat = chat_id, %error,
                    "the reviewer watchdog could not wake its thread");
            }
        }
        return;
    }
    let Some(run) = store.for_thread(chat_id) else {
        return;
    };
    // Fan-out children are not the chat that owes a stage's deliverables; the
    // worker thread is the run's own chat.
    if run.chat_id.as_deref() != Some(chat_id) {
        return;
    }
    let template = workflows::template_of(&run);
    if template.is_finished(&run.stage) {
        return;
    }
    let missing: Vec<&str> = template
        .produces(&run.stage)
        .iter()
        .map(String::as_str)
        .filter(|name| run.owed_artifact(&run.stage, name).is_none())
        .collect();
    let existing = run.attention_at(&run.stage).cloned();
    if missing.is_empty() && existing.is_none() {
        return;
    }
    // A wait only the person can answer is theirs; re-waking the worker would
    // ask the wrong context to take it.
    if existing
        .as_ref()
        .is_some_and(|attention| attention.for_person)
    {
        return;
    }
    let reason = if missing.is_empty() {
        existing
            .as_ref()
            .map(|attention| attention.reason.clone())
            .unwrap_or_default()
    } else {
        let tool = if template.is_merge_stage(&run.stage) {
            "`workflow_merge` (after merging with the checkout remote's forge CLI)"
        } else {
            "`workflow_artifact`"
        };
        format!(
            "stage `{}` still owes {}: the thread finished its turn without handing {} over with \
             {tool} (see `workflow_state` → `owed`).",
            run.stage,
            missing.join(", "),
            if missing.len() == 1 { "it" } else { "them" }
        )
    };
    let run = if existing.is_none() {
        let noted = match store.note_attention(&run.id, &run.stage, &reason, false, Utc::now()) {
            Ok(noted) => noted,
            Err(error) => {
                tracing::warn!(run = %run.id, error = %error,
                    "the unspent workflow stage could not be recorded");
                return;
            }
        };
        if let Some(tasks) = doc_host.tasks() {
            match tasks.reconcile_run(&noted, crate::tasks::standing_of(&noted), Utc::now()) {
                Ok(Some(task)) => tracing::info!(run = %noted.id, task = %task.task_id,
                    stage = %noted.stage, status = task.status.as_str(),
                    "a task's status followed its run"),
                Ok(None) => {}
                Err(error) => tracing::warn!(run = %noted.id, error = %error,
                    "the task's status did not follow its run"),
            }
        }
        noted
    } else {
        run
    };
    let Some(chat_id) = run.chat_id.clone() else {
        return;
    };
    let prompt = exception_brief(&run, &reason);
    let Some(request) = doc_host.request_from_chat_row(&chat_id, &prompt) else {
        return;
    };
    let message_id = crate::new_id();
    match doc_host.queue_command(
        &chat_id,
        super::SessionCommandPayload::Run {
            request,
            message_id: message_id.clone(),
        },
    ) {
        Ok(_) => {
            if let Some(threads) = doc_host.bot_threads() {
                threads.reopen(&chat_id, &message_id);
            }
            tracing::info!(run = %run.id, stage = %run.stage, chat = %chat_id,
                "a settled workflow thread was re-woken for its unspent stage");
        }
        Err(error) => {
            tracing::warn!(run = %run.id, chat = %chat_id, %error,
                "the unspent workflow stage could not wake its thread");
        }
    }
}

/// The reminder a reviewer thread gets when its turn settled `completed`
/// without recording the verdict the judged stage is waiting on.
fn review_watchdog_brief(run: &WorkflowRun, stage: &str, visit: u32) -> String {
    let template = workflows::template_of(run);
    let outcomes: Vec<&str> = template
        .outcomes(stage)
        .iter()
        .map(String::as_str)
        .filter(|outcome| {
            if template.entry.eq_ignore_ascii_case(stage)
                && let Some(frozen) = run.path.as_deref()
                && let Some(route) = template.path(outcome)
                && route.entry.eq_ignore_ascii_case(stage)
            {
                route.name.eq_ignore_ascii_case(frozen)
            } else {
                true
            }
        })
        .collect();
    format!(
        "You are the reviewer thread for workflow run {} (`{}` workflow), stage `{stage}` \
         (visit {visit}). Your turn settled `completed` without recording a verdict for this \
         stage, so the run is still waiting on its judgment.\n\n\
         Read the deliverables and the frozen criteria again (the earlier brief has their \
         paths; `workflow_state` returns them too), then call `workflow_verdict` once with your \
         `verdict`, `reason`, `inputs` and `scores`{}. Do not edit anything and do not move the \
         run yourself — the verdict is the one thing this thread writes.",
        run.id,
        run.workflow,
        if outcomes.is_empty() {
            String::new()
        } else {
            format!(
                ", naming one of this stage's declared outcomes ({})",
                outcomes.join(", ")
            )
        }
    )
}

/// The brief the conversation that started the work gets when the run has
/// stopped for a person's decision (issue #353): the stage, the verdict that
/// brought it there, and where to read the work — so the bot can ask its own
/// person instead of the worker being woken to answer something that was never
/// its call.
fn person_brief(run: &WorkflowRun, reason: &str) -> String {
    let mut prompt = format!(
        "Workflow run {} (`{}` workflow) is waiting for the person's decision in stage `{}` \
         (visit {}).\n\n{reason}\n\n",
        run.id,
        run.workflow,
        run.stage,
        run.visit_of(&run.stage)
    );
    // The judgment that is waiting on the person is what they decide on, so it
    // travels with the wake rather than making the bot ask the ledger for it.
    if let Some(verdict) = run.published_verdict(&run.stage)
        && let Some(thread_id) = verdict.thread.as_ref()
    {
        prompt.push_str(&format!(
            "The judgment that brought it here: `{}` by {} in thread {thread_id}\n",
            verdict.word(),
            verdict.judge
        ));
        if !verdict.reason.trim().is_empty() {
            prompt.push_str(&format!(
                "What the reviewer found: {}\n",
                verdict.reason.trim()
            ));
        }
        if !verdict.scores.is_empty() {
            prompt.push_str("Per criterion:\n");
            for score in &verdict.scores {
                let graded = score
                    .pass
                    .map(|pass| {
                        if pass {
                            "pass".to_string()
                        } else {
                            "fail".to_string()
                        }
                    })
                    .or_else(|| score.score.map(|score| format!("{score}/100")))
                    .unwrap_or_else(|| "not scored".to_string());
                prompt.push_str(&format!("- {}: {graded}\n", score.criterion));
            }
        }
    }
    // Where the work is, when the run's own gate already wrote it there: the
    // review a `confirm` proposal posted is the thing the person reads.
    if let Some(url) = run
        .publications
        .iter()
        .rev()
        .find_map(|row| row.url.clone().or_else(|| Some(row.detail.clone())))
    {
        prompt.push_str(&format!("Where the work is: {url}\n"));
    }
    prompt.push_str(
        "\nThis is not the worker's to take and no advance of yours will move it: the engine \
         only counts the person's own verdict, recorded from the app (`judge: \"person\"`). \
         Ask the person in your own words what they want — merge it, ask for another round, or \
         stop the task — and do not call `advance` for them. Merging the pull request *is* their \
         answer (ADR 0065): when they tell you to merge, do it, and read the run with \
         `workflow_state` — the engine records their verdict off the forge and moves the run on \
         (into the merge stage when the template has one), so never ask them again whether \
         the task may be closed.",
    );
    prompt
}

/// The named outcome a `confirm` stage's pending reviewer verdict routed to
/// (issue #810): the person's bare `advance` is the last word on that move, not
/// a fresh choice of the bare `advance` transition. `published_verdict`
/// prefers the reviewer's verdict over the person's answer while the reviewer's
/// verdict is unspent.
fn pending_person_outcome(run: &WorkflowRun) -> Option<String> {
    run.published_verdict(&run.stage)
        .filter(|verdict| !verdict.is_person())
        .and_then(|verdict| verdict.outcome.clone())
}

/// The edge the run crossed into the stage it is in now, when an `advance` asks
/// for exactly that step again (issue #301).
///
/// A caller following the procedure reads a verdict and then asks to move the
/// stage the verdict allowed; the engine took that step when the verdict landed.
/// Answering with the position keeps that caller correct without a second write,
/// and the edge has to be named and match — a bare "move it to the stage it is
/// in" is still a caller that has lost its place, and the ledger says so.
fn engine_crossed(run: &WorkflowRun, stage: &str, edge: Option<&str>) -> Option<String> {
    let step = run.history.last()?;
    if !run.stage.eq_ignore_ascii_case(stage.trim())
        || !step.to.eq_ignore_ascii_case(run.stage.as_str())
    {
        return None;
    }
    let crossed = step.edge.as_deref()?.trim().to_ascii_lowercase();
    let asked = edge?.trim().to_ascii_lowercase();
    (asked == crossed).then_some(crossed)
}
