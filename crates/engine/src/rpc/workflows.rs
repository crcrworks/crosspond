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
use zeron_proto::workflow::WorkflowRun;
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
