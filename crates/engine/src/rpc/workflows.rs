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

use chrono::Utc;
use serde_json::json;
use zeron_proto::workflow::{Verdict, WorkflowJudgment, WorkflowRun};
use zeron_rpc::{RpcError, RpcReply};

use crate::workflows::{self, NewRun, WorkflowStore, WorkflowTemplate};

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
            if self
                .doc_host
                .workflows()
                .is_some_and(|store| store.of_judge(&calling).is_some())
            {
                return Err(RpcError::Failed(
                    "a judging context starts no run: it judges the one it was built for".into(),
                ));
            }
            p.chat_id = Some(calling);
        }
        let store = self.workflow_store()?;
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
        let run = store
            .start(
                NewRun {
                    task_id,
                    chat_id: p.chat_id,
                    workflow: p.workflow.unwrap_or_default(),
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
    pub(super) fn advance_workflow(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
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
        // A judging context writes nothing: it reads the deliverables and
        // records the one thing it was built to produce (its verdict).
        if let Some(calling) = super::bot_threads::calling_chat()
            && store.of_judge(&calling).is_some()
        {
            return Err(RpcError::Failed(
                "a judging context writes no deliverables: read them, and record your verdict \
                 with `workflow_verdict`"
                    .into(),
            ));
        }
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

    /// `StartWorkflowJudgment {run? | task?}` → `{judgment, run}`: build the
    /// separate context that judges the stage the run is in (issue #87).
    ///
    /// The chat is made here — read-only, no bot, child of the chat that did the
    /// work — and marked as this run's judging context, so its session is offered
    /// the read tools and the verdict and nothing that writes. That is the
    /// separation: a work chat is refused a verdict on its own run by the
    /// ledger, and the judge is refused everything else here.
    pub(super) async fn start_workflow_judgment(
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
        if let Some(calling) = super::bot_threads::calling_chat()
            && store.of_judge(&calling).is_some()
        {
            return Err(RpcError::Failed(
                "a judging context asks for no judgment of its own: read the run with \
                 `workflow_state` and record the verdict you reach"
                    .into(),
            ));
        }
        let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
        let now = Utc::now();
        // Asking twice is not an error: the same judgment is returned, and its
        // brief is sent if a crash left the row without one.
        if let Some(existing) = run.live_judgment() && run.unspent_verdict(&run.stage).is_none() {
            let existing = existing.clone();
            if existing.sent_at.is_none() {
                self.send_judgment_brief(&run, &existing)?;
                store
                    .mark_judgment_sent(&run.id, Utc::now())
                    .map_err(RpcError::Failed)?;
            }
            let run = store.get(&run.id).unwrap_or(run);
            return RpcReply::value(&json!({
                "judgment": existing,
                "run": self.workflow_view(&run),
                "note": "This judgment is already running: its verdict lands in this run and `workflow_state` reads it back.",
            }));
        }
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
            .copied()
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(RpcError::Failed(format!(
                "stage `{}` has not handed over {}: record {} with `workflow_artifact` before a \
                 judgment is asked for",
                run.stage,
                missing.join(", "),
                if missing.len() == 1 { "it" } else { "them" }
            )));
        }
        let parent_chat_id = run.chat_id.clone().ok_or_else(|| {
            RpcError::Failed(format!(
                "run {} names no working chat: a judgment is built beside the chat that did the \
                 work",
                run.id
            ))
        })?;
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| {
                RpcError::Failed(format!("chat {parent_chat_id} is gone: no work to judge"))
            })?;
        let judge_chat_id = crate::new_id();
        // The same agent and model that did the work, in a chat of its own: what
        // changes is not the model but the construction — no bot, read-only
        // sandbox, supervised access, and a session marker that offers the judge
        // its two tools. The editing ability is gone by configuration, not by
        // asking the model to refrain.
        let mut config = parent.config.clone().unwrap_or(zeron_proto::ChatConfig {
            harness: zeron_proto::HarnessId::Mock,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            sandbox: zeron_proto::SandboxLevel::ReadOnly,
            access: zeron_proto::AccessMode::Supervised,
            plan: false,
        });
        config.sandbox = zeron_proto::SandboxLevel::ReadOnly;
        config.access = zeron_proto::AccessMode::Supervised;
        config.plan = false;
        self.workspace
            .create_chat_hosted(
                &judge_chat_id,
                parent.space_id.as_deref(),
                Some(&parent.device_id),
                Some(&parent.device_id),
                Some(config),
                parent.cwd.clone(),
                Some(parent_chat_id.clone()),
                Some(zeron_proto::ChildKind::Subagent),
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        self.workspace
            .rename_chat(
                &judge_chat_id,
                &format!("Judgment · {} · {}", run.stage, run.task_id),
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let assigned = match store.begin_judgment(&run.id, &judge_chat_id, now) {
            Ok(assigned) => assigned,
            Err(error) => {
                // Nothing was written to the ledger: the chat made for it would
                // be a session nobody asked for.
                let _ = self.workspace.delete_chat(&judge_chat_id);
                return Err(RpcError::Failed(error));
            }
        };
        let judgment = assigned
            .judgment
            .clone()
            .ok_or_else(|| RpcError::Failed("the judgment was not recorded".into()))?;
        if let Err(error) = self.send_judgment_brief(&assigned, &judgment) {
            return Err(error);
        }
        let run = store
            .mark_judgment_sent(&assigned.id, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(run = %run.id, judge = %judge_chat_id, stage = %judgment.stage,
            "a workflow judgment was started in its own context");
        RpcReply::value(&json!({
            "judgment": judgment,
            "run": self.workflow_view(&run),
            "note": "The judgment runs in a chat of its own, built read-only for this stage: read it back with `workflow_state`, and act on the verdict it records.",
        }))
    }

    /// `RecordWorkflowVerdict {verdict, reason, inputs?, run? | task?, judge?}`
    /// → the run: record a judgment of the stage the run is in (issue #87).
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
            /// The person's own verdict, recorded by the app: the judging
            /// context's identity is the chat for an agent, never its claim.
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
        let (run, judge) = match calling.as_deref() {
            // A judging context judges the one run it was built for, whatever
            // it names — and cannot name another.
            Some(calling) => match store.of_judge(calling) {
                Some(judged) => (judged, calling.to_string()),
                None => {
                    let run = self.workflow_named(&store, p.run.as_deref(), p.task.as_deref())?;
                    (run, calling.to_string())
                }
            },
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
                (run, judge)
            }
        };
        let judged = store
            .record_verdict(
                &run.id,
                verdict,
                &p.reason,
                &p.inputs,
                &judge,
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

    /// The brief a judging chat is sent: the frozen criteria, the deliverables
    /// it judges (with where their content lives), and the one call it makes.
    fn send_judgment_brief(
        &self,
        run: &WorkflowRun,
        judgment: &WorkflowJudgment,
    ) -> Result<(), RpcError> {
        let template = workflows::template_of(run);
        let root = self
            .doc_host
            .workflows()
            .map(|store| store.artifact_root())
            .unwrap_or_default();
        let mut prompt = String::new();
        prompt.push_str(&format!(
            "You are the judgment context for workflow run {} (`{}` workflow), stage `{}`.\n\n\
             This chat was built for that judgment alone. You did not do this work and you \
             cannot change it: the sandbox is read-only and your only write is the verdict \
             below. Read the deliverables in full — the whole file, not its summary — then judge \
             whether the stage is complete against the frozen acceptance criteria.\n\n",
            run.id, run.workflow, judgment.stage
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
            judgment.stage,
            if template.produces(&judgment.stage).is_empty() {
                "no deliverable of its own".to_string()
            } else {
                template.produces(&judgment.stage).join(", ")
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
             - `inputs`: the deliverable names you judged.\n\n\
             You may read the run itself with `workflow_state` (the stage, the frozen criteria, \
             the history) and the procedure with `workflow_skill`. Do not edit anything, do not \
             try to move the run, and do not record a verdict you did not reach by reading.",
        );
        let Some(request) = self
            .doc_host
            .request_from_chat_row(&judgment.chat_id, &prompt)
        else {
            return Err(RpcError::Failed(
                "the judging chat has no run configuration: nothing can be sent to it".into(),
            ));
        };
        self.doc_host
            .queue_command(
                &judgment.chat_id,
                super::SessionCommandPayload::Run {
                    request,
                    message_id: crate::new_id(),
                },
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        Ok(())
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
    pub(super) fn get_workflow_skill(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            workflow: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let named = p.workflow.as_deref().map(str::trim).filter(|id| !id.is_empty());
        let template = match named {
            Some(id) => WorkflowTemplate::get(id).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "no such workflow `{id}`: this engine bundles {}",
                    workflows::TEMPLATES
                        .iter()
                        .map(|template| template.id)
                        .collect::<Vec<&str>>()
                        .join(", ")
                ))
            })?,
            None => WorkflowTemplate::default_template(),
        };
        RpcReply::value(&template.skill_view())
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
            // The judging context reads the one run it judges, and reads it
            // whatever it names: it has no position of its own to miss.
            if let Some(judging) = store.of_judge(&calling) {
                return Ok(Some(judging));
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
            // A judging context is not a work context: it judges here and moves
            // nothing, so every write but the verdict is refused by name.
            if store.of_judge(&calling).is_some() {
                return Err(RpcError::Failed(
                    "a judging context moves nothing: read the run with `workflow_state` and \
                     record your verdict with `workflow_verdict`"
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
        for looped in template.loops {
            let count = run.loop_count(looped.edge);
            loops.insert(
                looped.edge.to_string(),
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
        let contract = template.contract(&run.stage);
        let owed: Vec<&str> = template
            .produces(&run.stage)
            .iter()
            .copied()
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        object.insert(
            "contract".into(),
            json!({
                "stage": run.stage,
                "produces": contract.map(|contract| contract.produces).unwrap_or(&[]),
                "judged": template.is_judged(&run.stage),
            }),
        );
        object.insert("owed".into(), json!(owed));
        object.insert(
            "unspentVerdict".into(),
            serde_json::to_value(run.unspent_verdict(&run.stage)).unwrap_or_default(),
        );
        object.insert(
            "judgmentRunning".into(),
            json!(run.live_judgment().is_some()),
        );
        object.insert(
            "nextStages".into(),
            if template.is_finished(&run.stage) {
                json!([])
            } else {
                template
                    .stages
                    .iter()
                    .filter(|stage| !stage.eq_ignore_ascii_case(&run.stage))
                    .map(|stage| serde_json::Value::from(*stage))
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
