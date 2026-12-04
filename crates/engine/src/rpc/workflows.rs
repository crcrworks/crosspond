//! Workflows on the IPC: the thin machine layer under a skill-driven procedure
//! (issue #46, ADR 0021).
//!
//! Behaviour is the bundled skill's (`crates/engine/skills/development.md`); the
//! engine keeps only the position — the stage, the loop counts, and the
//! acceptance criteria frozen at the start — in `workflows.json`. There is no
//! YAML compiler and no transition graph: the bot decides where to go next by
//! following the skill, and calls here to record it.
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

use chrono::Utc;
use serde_json::json;
use zeron_proto::workflow::{
    ChildOutcome, ChildStatus, JoinRule, PublishAvailability, PublishStep, REVIEWER_ROLE, Verdict,
    WorkflowChild, WorkflowFanOut, WorkflowPublication, WorkflowRun, WorkflowScore,
    WorkflowTemplate, WorkflowThread,
};
use zeron_rpc::{RpcError, RpcReply};

use crate::workflow_publish::PublishRequest;

use crate::workflows::{self, NewChildSlot, NewRun, TemplateLibrary, WorkflowStore};

use super::EngineRpc;

impl EngineRpc {
    /// `StartWorkflow {task?, chatId?, workflow?, criteria?, note?}` → the run.
    pub(super) fn start_workflow(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            task: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            workflow: Option<String>,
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
        // Read before `p.chat_id` is moved into the run.
        let run_cwd = self.starting_cwd(p.chat_id.as_deref());
        let task_id = match p.task.as_deref().map(str::trim).filter(|task| !task.is_empty()) {
            Some(task) => task.to_string(),
            None => match p.chat_id.as_deref() {
                Some(chat) => WorkflowRun::task_of(chat),
                None => {
                    return Err(RpcError::BadParams(
                        "a workflow run needs a task: the task id, or the chatId walking it"
                            .into(),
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
            Some(
                library
                    .get(workflows::DEFAULT_WORKFLOW)
                    .map(|entry| entry.template.clone())
                    .unwrap_or_else(workflows::development_template),
            )
        } else {
            Some(
                library
                    .get(named)
                    .map(|entry| entry.template.clone())
                    .ok_or_else(|| RpcError::Failed(library.unknown(named)))?,
            )
        };
        let run = store
            .start(
                NewRun {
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
                    template,
                    criteria: p.criteria.unwrap_or_default(),
                    note: p.note,
                },
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        tracing::info!(run = %run.id, task = %run.task_id, workflow = %run.workflow,
            stage = %run.stage, "a workflow run was started");
        RpcReply::value(&json!({ "run": self.workflow_view(&run) }))
    }

    /// `GetWorkflowState {task? | chatId? | run?}` → `{run}` (null when none).
    pub(super) fn get_workflow_state(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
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
        let found = self.workflow_lookup(&store, p.run.as_deref(), p.task.as_deref(), p.chat_id.as_deref())?;
        match found {
            Some(run) => RpcReply::value(&json!({ "run": self.workflow_view(&run) })),
            None => RpcReply::value(&json!({ "run": null })),
        }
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
            stage: String,
            #[serde(default)]
            edge: Option<String>,
            #[serde(default)]
            note: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.workflow_store()?;
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        // What the move would do, before anything is written to a forge: a move
        // that will be refused must not leave a pull request behind. `advance`
        // checks again under the lock and that answer is what moves the run.
        let planned = store
            .preview_advance(&run.id, &p.stage, p.edge.as_deref())
            .map_err(RpcError::Failed)?;
        Box::pin(self.publish_stage(&store, &planned)).await?;
        let advanced = store
            .advance(&run.id, &p.stage, p.edge.as_deref(), p.note.as_deref(), Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(run = %advanced.id, task = %advanced.task_id, stage = %advanced.stage,
            "a workflow run advanced");
        RpcReply::value(&json!({ "run": self.workflow_view(&advanced) }))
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
    pub(super) fn record_workflow_artifact(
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
        RpcReply::value(&json!({
            "run": self.workflow_view(&recorded),
            "artifact": artifact,
        }))
    }

    /// `StartWorkflowReview {run? | task?, subbot?}` → `{thread, run}`: open the
    /// reviewer subbot's thread on the stage the run is in (ADR 0046 §7-9,
    /// issue #240).
    ///
    /// The thread is a chat of the task — a child of the chat that did the work,
    /// running as the reviewer subbot, read-only and supervised by construction —
    /// and the ledger records it by role before its brief is sent, so a crash in
    /// the window is a brief to send once rather than a thread nothing speaks in.
    /// It persists across review rounds (a reviewer has to remember its own
    /// findings to verify a fix) and is fresh for another task: a later round or
    /// the next judged stage is a new brief in the same thread, and only a
    /// repeat request for a stage visit it was already sent is not sent again.
    ///
    /// The role's subbot is the caller's `subbot` when it names one; otherwise
    /// the subbot the bot binds to its `reviewer` role for this run's workflow —
    /// the template's own binding first, then the bot-wide fallback (`SetBotRole`
    /// in the sidepane) — and the bot's `worker` when neither is assigned — ADR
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
                verdict.verdict.as_str(),
                verdict.id
            )));
        }
        // One review thread per run (issue #240): the same thread takes the
        // next round and the next judged stage. A stage name is not enough —
        // the loop revisits `review` — so the brief is sent when the thread has
        // not been briefed for this stage's visit. A duplicate request for a
        // visit it has is answered without sending it twice.
        if let Some(existing) = run.thread(REVIEWER_ROLE).cloned() {
            let stage = run.stage.as_str();
            let briefed = existing.briefed_stage.as_deref() == Some(stage)
                && existing.briefed_visit == Some(run.visit_of(stage));
            if !briefed || existing.sent_at.is_none() {
                self.send_review_brief(&run, &existing)?;
                let run = store
                    .mark_thread_sent(&run.id, REVIEWER_ROLE, Utc::now())
                    .map_err(RpcError::Failed)?;
                let thread = run.thread(REVIEWER_ROLE).cloned().unwrap_or(existing);
                tracing::info!(run = %run.id, review = %thread.chat_id, stage = %run.stage,
                    "the review thread was briefed for a new round");
                return RpcReply::value(&json!({
                    "thread": thread,
                    "run": self.workflow_view(&run),
                    "note": "This review thread was briefed for the run's current stage: its verdict lands in this run and `workflow_state` reads it back.",
                }));
            }
            return RpcReply::value(&json!({
                "thread": existing,
                "run": self.workflow_view(&run),
                "note": "This review thread is already open for the run's current stage: its verdict lands in this run and `workflow_state` reads it back.",
            }));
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
                RpcError::Failed(format!(
                    "chat {parent_chat_id} is gone: no work to review"
                ))
            })?;
        let bot_id = parent.bot_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "chat {parent_chat_id} runs no bot: a review thread runs as one of its subbots"
            ))
        })?;
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        // Who reviews (ADR 0046 §5, issues #241 and #310): the subbot the caller
        // named, else the one this bot binds to the `reviewer` role in this run's
        // workflow — the template's own binding first, then the bot-wide fallback
        // — else its `worker`. The binding is the bot's own row, so the role and
        // the sidebar agree; naming the worker is the same binding as leaving the
        // role unassigned.
        let role_subbot = if p.subbot.is_none() {
            let rows = self
                .workspace
                .read_subbots()
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            crate::subbots::role(&rows, &bot, Some(run.workflow.as_str()), REVIEWER_ROLE)
                .map_err(|error| RpcError::Failed(error.to_string()))?
                .map(|subbot| subbot.id)
        } else {
            None
        };
        let subbot = self
            .resolve_subbot(&bot, p.subbot.as_deref().or(role_subbot.as_deref()))?;
        let binding = crate::subbots::binding(&subbot, &bot)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let review_chat_id = crate::new_id();
        // The thread's construction is what makes it a reviewer: the subbot's
        // binding, the run's own checkout (a review reads the work where it was
        // done — the run's cwd, not the chat row's, which for a bot's
        // conversation is its home: issue #297), and read-only, supervised
        // access whatever the subbot's row says — a reviewer that cannot write
        // is a capability, not a promise.
        let mut config = crate::bots::conversation_config(&binding);
        config.sandbox = zeron_proto::SandboxLevel::ReadOnly;
        config.access = zeron_proto::AccessMode::Supervised;
        config.plan = false;
        self.workspace
            .create_chat_hosted(
                &review_chat_id,
                parent.space_id.as_deref(),
                Some(&parent.device_id),
                Some(&parent.device_id),
                Some(config),
                run.cwd.clone().or_else(|| parent.cwd.clone()),
                Some(parent_chat_id.clone()),
                Some(zeron_proto::ChildKind::Subagent),
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let built = (|| -> Result<(), RpcError> {
            self.workspace
                .set_chat_bot(&review_chat_id, &bot.id)
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            // Written even for the `worker`: the ledger records the identity
            // the thread runs as, so the verdict's identity check compares
            // subbots rather than trusting a chat id alone.
            self.workspace
                .set_chat_subbot(&review_chat_id, Some(&subbot.id))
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
        let assigned = match store.begin_review(
            &run.id,
            &review_chat_id,
            Some(subbot.id.clone()),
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
            .thread(REVIEWER_ROLE)
            .cloned()
            .ok_or_else(|| RpcError::Failed("the review thread was not recorded".into()))?;
        if let Err(error) = self.send_review_brief(&assigned, &thread) {
            return Err(error);
        }
        let run = store
            .mark_thread_sent(&assigned.id, REVIEWER_ROLE, Utc::now())
            .map_err(RpcError::Failed)?;
        let thread = run.thread(REVIEWER_ROLE).cloned().unwrap_or(thread);
        tracing::info!(run = %run.id, review = %review_chat_id, subbot = %subbot.id,
            stage = %run.stage, "a workflow review was opened in the reviewer subbot's thread");
        RpcReply::value(&json!({
            "thread": thread,
            "run": self.workflow_view(&run),
            "note": "The review runs in the reviewer subbot's thread, read-only and a child of this one: read it back with `workflow_state`, and act on the verdict it records.",
        }))
    }

    /// `RecordWorkflowVerdict {verdict, reason, inputs?, run? | task?, judge?}`
    /// → the run: record a judgment of the stage the run is in (issue #87).
    ///
    /// An agent's verdict is recorded from the chat it was written in — never
    /// from a name it claims — and the ledger accepts it only from the run's
    /// `reviewer` thread (ADR 0046 §8). An app caller records the person's own
    /// verdict (`judge: "person"`), which is the escalation path and not an
    /// agent's.
    pub(super) fn record_workflow_verdict(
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
                        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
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
        tracing::info!(run = %judged.id, stage = %judged.stage, judge = %judge,
            verdict = %verdict.as_str(), "a workflow verdict was recorded");
        RpcReply::value(&json!({
            "run": self.workflow_view(&judged),
            "verdict": recorded,
        }))
    }

    /// The brief a review thread is sent: the frozen criteria, the deliverables
    /// it reads (with where their content lives), and the one call it makes.
    fn send_review_brief(
        &self,
        run: &WorkflowRun,
        thread: &WorkflowThread,
    ) -> Result<(), RpcError> {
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
             this work and you cannot change it: the sandbox is read-only and your only write is \
             the verdict below. Your memory does not carry between tasks — this thread is the \
             continuity, and each brief restates the evidence for the stage under review. Read \
             the deliverables in full — the whole file, not its summary — then judge whether the \
             stage is complete against the frozen acceptance criteria.\n\n",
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
            "\nWhen you have read them, call `workflow_verdict` once:\n\
             - `verdict`: `advance` (the stage is complete), `loopBack` (it needs another round) \
             or `escalate` (it cannot be judged here, or the person has to decide);\n\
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
        let Some(request) = self.doc_host.request_from_chat_row(&thread.chat_id, &prompt) else {
            return Err(RpcError::Failed(
                "the review thread has no run configuration: nothing can be sent to it".into(),
            ));
        };
        self.doc_host
            .queue_command(
                &thread.chat_id,
                super::SessionCommandPayload::Run {
                    request,
                    message_id: crate::new_id(),
                },
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        Ok(())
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
        if let Some(child) = p
            .children
            .iter()
            .find(|child| child.model.as_deref().is_some_and(|model| !model.trim().is_empty()))
        {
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
        let join = match p.join.as_deref().map(str::trim).filter(|join| !join.is_empty()) {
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
            for child in existing.children.iter().filter(|child| child.sent_at.is_none()) {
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
        if p.children.len() > 8 {
            return Err(RpcError::BadParams(format!(
                "a fan-out has at most 8 children and this one names {}: more is several stages",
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
                RpcError::Failed(format!("chat {parent_chat_id} is gone: nothing to fan out from"))
            })?;
        let inherited = parent.config.clone().unwrap_or(zeron_proto::ChatConfig {
            harness: zeron_proto::HarnessId::Mock,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            sandbox: zeron_proto::SandboxLevel::ReadOnly,
            access: zeron_proto::AccessMode::Supervised,
            plan: false,
        });
        let mut slots: Vec<NewChildSlot> = Vec::new();
        let mut made: Vec<String> = Vec::new();
        // Where a child that names no checkout runs: the run's own (issue
        // #297), then the work chat's row.
        let run_cwd = run.cwd.clone().or_else(|| parent.cwd.clone());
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
            config.access = zeron_proto::AccessMode::Supervised;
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
    pub(super) fn join_workflow_fanout(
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
        RpcReply::value(&json!({
            "fanout": fanout,
            "run": self.workflow_view(&joined),
            "note": "Joined: every child has an outcome in the run now. Hand over what this stage declares, then move it — the stage does not move on an unjoined fan-out.",
        }))
    }

    /// `AbandonWorkflowFanOut {run? | task?, reason}` → `{fanout, run}`: give up
    /// on the children of the stage the run is in, on the record (issue #89).
    pub(super) fn abandon_workflow_fanout(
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
        let fanout = abandoned.fanouts.iter().rev().find(|fanout| fanout.abandoned.is_some()).map(fanout_view);
        tracing::info!(run = %abandoned.id, stage = %abandoned.stage, "a workflow fan-out was abandoned");
        RpcReply::value(&json!({
            "fanout": fanout,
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
    pub(super) fn get_workflow_skill(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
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
        let named = p.workflow.as_deref().map(str::trim).filter(|id| !id.is_empty());
        let chat = super::bot_threads::calling_chat().or(p.chat_id);
        let library = self.template_library(chat.as_deref());
        let entry = match named {
            Some(id) => library
                .get(id)
                .ok_or_else(|| RpcError::BadParams(library.unknown(id)))?,
            None => library.get(workflows::DEFAULT_WORKFLOW).ok_or_else(|| {
                RpcError::Failed("the bundled development template is missing".into())
            })?,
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

    /// The templates the bot behind `chat` offers (issue #145): the bundled
    /// ones plus the YAML in its home. A caller with no chat, or a chat with no
    /// bot (the app assembling a run by hand), gets the bundled ones.
    fn template_library(&self, chat: Option<&str>) -> TemplateLibrary {
        let bot = chat.and_then(|chat| {
            self.workspace
                .chat(chat)
                .ok()
                .flatten()
                .and_then(|chat| chat.bot_id)
        });
        match bot {
            Some(bot_id) => TemplateLibrary::for_bot_home(&self.bot_store().home(&bot_id)),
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
    /// (`on_unavailable`, ADR 0060): `skip` (the default) records the omission
    /// and lets the stage move, `fail` refuses it like any other failed step.
    async fn publish_stage(
        &self,
        store: &WorkflowStore,
        run: &WorkflowRun,
    ) -> Result<(), RpcError> {
        let template = crate::workflows::template_of(run);
        let declarations = template.publishes(&run.stage).to_vec();
        if declarations.is_empty() {
            return Ok(());
        }
        let visit = run.visit_of(&run.stage);
        let by = super::bot_threads::calling_chat();
        // The run as this gate currently sees it: a step that published has to
        // be visible to the next one (a stage that declares `publish-pr` and
        // `post-review` writes the review to the pull request the step before
        // it opened), so each recorded row replaces the snapshot.
        let mut current = run.clone();
        for declared in declarations {
            let step = declared.step;
            // A step already published at this stage visit is what a retried
            // move reads back rather than writing to the forge twice.
            if current.publication(&current.stage, visit, step).is_some() {
                continue;
            }
            let verdict = current
                .unspent_verdict(&current.stage)
                .map(|verdict| verdict.id.clone());
            let outcome = match self.publish_request(&current, &template, step, visit) {
                Ok(request) => self.forge.publish(request).await,
                Err(failure) => Err(failure),
            };
            let now = Utc::now();
            let (row, failure) = match outcome {
                Ok(receipt) => (
                    WorkflowPublication {
                        step,
                        stage: current.stage.clone(),
                        visit,
                        published: true,
                        skipped: false,
                        url: Some(receipt.url),
                        detail: receipt.detail,
                        by: by.clone(),
                        verdict,
                        at: now,
                    },
                    None,
                ),
                Err(crate::workflow_publish::PublishFailure::Unavailable(reason))
                    if declared.on_unavailable == PublishAvailability::Skip =>
                {
                    // No forge to write to and the template says that is not a
                    // reason to stop: the move happens, and this row is how the
                    // ledger says the write did not (ADR 0060).
                    (
                        WorkflowPublication {
                            step,
                            stage: current.stage.clone(),
                            visit,
                            published: false,
                            skipped: true,
                            url: None,
                            detail: format!("skipped/no-repo: {reason}"),
                            by: by.clone(),
                            verdict,
                            at: now,
                        },
                        None,
                    )
                }
                Err(error) => {
                    let error = error.to_string();
                    (
                        WorkflowPublication {
                            step,
                            stage: current.stage.clone(),
                            visit,
                            published: false,
                            skipped: false,
                            url: None,
                            detail: error.clone(),
                            by: by.clone(),
                            verdict,
                            at: now,
                        },
                        Some(error),
                    )
                }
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
        Ok(())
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
        let cwd = run
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .map(PathBuf::from);
        match step {
            PublishStep::PullRequest => {
                let (title, body) =
                    crate::workflow_publish::pull_request_text(run, template, &run.stage);
                Ok(PublishRequest {
                    step,
                    cwd,
                    run_id: run.id.clone(),
                    workflow: run.workflow.clone(),
                    stage: run.stage.clone(),
                    visit,
                    title,
                    body,
                    pull_request: None,
                })
            }
            PublishStep::Review => {
                let Some(verdict) = run.unspent_verdict(&run.stage) else {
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
                // whether that stops the stage (ADR 0060).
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
                        verdict.verdict.as_str(),
                        run.stage
                    ),
                    body,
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
                }),
            );
        }
        // A row written before an edge was declared keeps its count visible.
        for (edge, count) in &run.loops {
            loops.entry(edge.clone()).or_insert_with(|| {
                json!({ "count": count, "limit": null, "limitReached": false })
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
            // Issue #292: what the engine writes to the forge when this stage
            // is left, and what the gate does when there is nowhere to publish
            // to (ADR 0060) — so a reader sees the gate rather than meeting it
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
        object.insert("contract".into(), contract);
        object.insert("owed".into(), json!(owed));
        object.insert(
            "unspentVerdict".into(),
            serde_json::to_value(run.unspent_verdict(&run.stage)).unwrap_or_default(),
        );
        // Issue #240: the threads this task's run reviews in, by role, and
        // whether a review of the current stage is still out. The thread
        // outlives a verdict — it takes the next round — so its existence is
        // not the answer: it is running when it was briefed for this stage's
        // visit and no verdict for that visit has been recorded yet.
        let review_running = run.thread(REVIEWER_ROLE).is_some_and(|thread| {
            thread.sent_at.is_some()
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
            run.live_fanout().map(fanout_view).unwrap_or(serde_json::Value::Null),
        );
        object.insert("fanoutStages".into(), json!(template.fanout_stages()));
        object.insert(
            "nextStages".into(),
            if template.is_finished(&run.stage) {
                json!([])
            } else {
                template
                    .stages
                    .iter()
                    .filter(|stage| !stage.eq_ignore_ascii_case(&run.stage))
                    .map(|stage| serde_json::Value::from(stage.clone()))
                    .collect::<Vec<serde_json::Value>>()
                    .into()
            },
        );
        value
    }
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
