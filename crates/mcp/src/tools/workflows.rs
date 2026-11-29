//! A task's workflow position, from the chat walking it: `workflow_state`
//! (read, or start), `advance` (record a stage transition), `workflow_criteria`
//! (read, or freeze once) and `workflow_skill` (the bundled procedure).
//!
//! The shape is deliberate (issue #46, ADR 0021): **behaviour lives in the
//! skill, state lives in the machine**. The skill markdown says how to
//! implement, review and fix; the engine keeps the three things a model loses
//! across a restart — the stage, the loop counts, and the acceptance criteria
//! frozen at the start — so nothing here asks the model to remember its
//! position. There is no transition graph to follow: the bot chooses the next
//! stage by reading the skill, and every write is validated (a stage the
//! workflow declares, a run that has not finished, criteria written once).
//!
//! Where a bot works — its own conversation and the threads it started — the
//! tools are offered (the engine marks such a session with
//! `ZERON_BOT_WORKSPACE`), and each call is pinned to the chat the agent is
//! running in: a session reads and moves only its own task.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const WORKFLOW_STATE: &str = "workflow_state";
pub(super) const WORKFLOW_ADVANCE: &str = "advance";
pub(super) const WORKFLOW_CRITERIA: &str = "workflow_criteria";
pub(super) const WORKFLOW_SKILL: &str = "workflow_skill";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowStateArgs {
    /// `get` (default) or `start`.
    action: Option<String>,
    /// For `start`: the bundled workflow (`development` when omitted).
    workflow: Option<String>,
    /// For `start`: the acceptance criteria, which the engine freezes.
    criteria: Option<Vec<String>>,
    /// For `start`: a task name of your own (`chat:<this chat>` when omitted).
    task: Option<String>,
    /// For `start`: one line about why the work is starting now.
    note: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowAdvanceArgs {
    /// The stage it moves to (`review`, `fix`, `merge-proposal`, `done`).
    stage: String,
    /// The loop edge it crosses, when the move is a loop (`review-fix`,
    /// `fix-review`): this is what the machine counts, so a fix round is never
    /// reset by a restart. A capped edge is refused past its limit — `review-fix`
    /// can be crossed three times, and the fourth is an exhausted loop, not
    /// another round.
    edge: Option<String>,
    /// One line about why it moved: what was done, what the review found.
    note: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowCriteriaArgs {
    /// `read` (default) or `set`.
    action: Option<String>,
    /// For `set`: what makes the task done, one item each. Accepted once.
    criteria: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowSkillArgs {
    /// The workflow to read the procedure of (`development` when omitted).
    workflow: Option<String>,
}

impl Tools {
    pub(super) async fn workflow_state(&self, args: WorkflowStateArgs) -> anyhow::Result<Value> {
        let action = args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .unwrap_or("get")
            .to_ascii_lowercase();
        match action.as_str() {
            "get" | "read" | "state" => self.read_workflow_state().await,
            "start" | "begin" | "open" => self
                .start_workflow(
                    args.workflow,
                    args.criteria,
                    args.task,
                    args.note,
                )
                .await,
            other => anyhow::bail!("unknown action `{other}`: use `get` or `start`"),
        }
    }

    async fn read_workflow_state(&self) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(methods::GET_WORKFLOW_STATE, json!({}))
            .await?;
        let run = reply.get("run").cloned().unwrap_or(Value::Null);
        Ok(json!({
            "run": run,
            "note": if run.is_null() {
                "This task has no workflow run. If you are following a procedure for this task, start one (`workflow_state` action `start`) with the task's acceptance criteria — the engine freezes them, and from then on it remembers the stage and the loop counts for you."
            } else {
                "Your task's position: `stage`, `history` (what moved it), `loopsView` (each loop edge against the workflow's documented limit), `criteria` (frozen — read them before judging done) and `nextStages` (the stages this workflow declares). Read the procedure with `workflow_skill` and record every move with `advance`."
            },
        }))
    }

    async fn start_workflow(
        &self,
        workflow: Option<String>,
        criteria: Option<Vec<String>>,
        task: Option<String>,
        note: Option<String>,
    ) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(
                methods::START_WORKFLOW,
                json!({
                    "workflow": workflow,
                    "criteria": criteria,
                    "task": task,
                    "note": note,
                }),
            )
            .await?;
        Ok(json!({
            "run": reply.get("run").cloned().unwrap_or(reply),
            "note": "Started, and its acceptance criteria are frozen with it. Work now: the engine keeps the stage, so a restart reads it back. `advance` when a stage is really done, and read the procedure with `workflow_skill` if you have not.",
        }))
    }

    pub(super) async fn advance_workflow(
        &self,
        args: WorkflowAdvanceArgs,
    ) -> anyhow::Result<Value> {
        let stage = args.stage.trim();
        anyhow::ensure!(
            !stage.is_empty(),
            "advance needs the `stage` it moves to (the ones the workflow declares are in `workflow_state`)"
        );
        let reply = self
            .zeron
            .call(
                methods::ADVANCE_WORKFLOW,
                json!({
                    "stage": stage,
                    "edge": args.edge,
                    "note": args.note,
                }),
            )
            .await?;
        Ok(json!({
            "run": reply.get("run").cloned().unwrap_or(reply),
            "note": "Recorded. The machine keeps the position and counts the loop edge you named (a capped edge is refused once its limit is reached: three `review-fix` rounds, then the loop is exhausted); it does not judge the move — the skill does.",
        }))
    }

    pub(super) async fn workflow_criteria(
        &self,
        args: WorkflowCriteriaArgs,
    ) -> anyhow::Result<Value> {
        let action = args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .unwrap_or("read")
            .to_ascii_lowercase();
        match action.as_str() {
            "read" | "get" => {
                let reply = self
                    .zeron
                    .call(methods::GET_WORKFLOW_STATE, json!({}))
                    .await?;
                let run = reply.get("run").cloned().unwrap_or(Value::Null);
                let criteria = run
                    .get("criteria")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                Ok(json!({
                    "criteria": criteria,
                    "frozen": run.get("criteriaFrozenAt").is_some_and(|at| !at.is_null()),
                    "stage": run.get("stage").cloned().unwrap_or(Value::Null),
                    "note": if run.is_null() {
                        "No run yet: start one (`workflow_state` action `start`) and its criteria are frozen with it."
                    } else {
                        "The criteria as they were agreed before the work started. They are the standard of done for every stage."
                    },
                }))
            }
            "set" | "freeze" | "write" => {
                let criteria = args.criteria.unwrap_or_default();
                let reply = self
                    .zeron
                    .call(methods::SET_WORKFLOW_CRITERIA, json!({ "criteria": criteria }))
                    .await?;
                Ok(json!({
                    "run": reply.get("run").cloned().unwrap_or(reply),
                    "note": "Frozen. The engine accepts this write once: a later `set` is refused, because a changed goal is a new task, not a rewrite of this one.",
                }))
            }
            other => anyhow::bail!("unknown action `{other}`: use `read` or `set`"),
        }
    }

    pub(super) async fn workflow_skill(&self, args: WorkflowSkillArgs) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(
                methods::GET_WORKFLOW_SKILL,
                json!({ "workflow": args.workflow }),
            )
            .await?;
        Ok(json!({
            "workflow": reply,
            "note": "The procedure as bundled data: read it before you start, and follow it stage by stage. Your position lives in the engine (`workflow_state`), never in your memory of this conversation.",
        }))
    }
}
