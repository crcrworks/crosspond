//! A task's workflow position, from the chat walking it: `workflow_state`
//! (read, or start), `advance` (record a stage transition), `workflow_criteria`
//! (read, or freeze once) and `workflow_skill` (the procedure, a file in the
//! bot's home).
//!
//! Two of these are issue #87's primitives, and they are what makes a stage
//! mean something rather than a claim: `workflow_artifact` hands over the
//! deliverable the stage declares (the content itself, written to the run's own
//! directory) and `workflow_review` opens the reviewer subbot's thread on it —
//! `workflow_verdict` is that thread's one write (ADR 0046 §7-9, issue #240). A
//! stage can therefore refuse to move while its deliverable is missing, and a
//! judged stage refuses without a verdict from the thread the run says reviews
//! it: the implementer's thread is never offered the verdict at all.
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
/// What this bot can choose from: the seeded `development` and its own YAML
/// (issues #145, #420).
pub(super) const WORKFLOW_TEMPLATES: &str = "workflow_templates";
/// Hand over a stage's declared deliverable (issue #87).
pub(super) const WORKFLOW_ARTIFACT: &str = "workflow_artifact";
/// The reviewer subbot's thread on this stage (ADR 0046 §7-9, issue #240) —
/// opened and briefed by the engine since issue #301, so this is a read.
pub(super) const WORKFLOW_REVIEW: &str = "workflow_review";
/// The reviewer thread's one write (ADR 0046 §8, issue #240).
pub(super) const WORKFLOW_VERDICT: &str = "workflow_verdict";
/// Fan a stage out into independent child executions, and join them (issue #89).
pub(super) const WORKFLOW_FANOUT: &str = "workflow_fanout";
/// A fan-out child's own report to its parent (issue #89).
pub(super) const WORKFLOW_CHILD_REPORT: &str = "workflow_child_report";
/// A durable wait on an external fact, watched by the engine (issue #845).
pub(super) const WORKFLOW_WAIT: &str = "workflow_wait";
/// The agent's verified merge receipt for the `merge` stage (issue #844).
pub(super) const WORKFLOW_MERGE: &str = "workflow_merge";

/// How long `workflow_review` waits for the verdict, and how often it looks.
const VERDICT_WAIT: std::time::Duration = std::time::Duration::from_secs(180);
const VERDICT_POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// How long `workflow_fanout` action `join` waits for the children, and how
/// often it looks. Shorter than the verdict wait: a child is usually a turn, and
/// a parent that waited three minutes inside one tool call would look hung. A
/// join that times out is not a refusal — the children keep running and the
/// next call joins them.
const JOIN_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
const JOIN_POLL: std::time::Duration = std::time::Duration::from_millis(500);

const STILL_REVIEWING_NOTE: &str = "The reviewer's thread is still working — it was not abandoned, \
     and its verdict lands in the run. Read `workflow_state` again before you move: its \
     `unspentVerdict` is the answer, and `reviewRunning` says whether a review of this stage is \
     still out.";

/// What a chat that walks a task is told when it has no run yet.
const START_ONE_NOTE: &str = "This task has no workflow run. If you are following a procedure for this \
     task, start one (`workflow_state` action `start`) with the task's acceptance criteria — the \
     engine freezes them, and from then on it remembers the stage and the loop counts for you.";

/// What a chat that walks a run is told once the engine has one for it.
const POSITION_NOTE: &str = "Your task's position: `stage`, `history` (what moved it), `loopsView` \
     (each loop edge against the workflow's documented limit), `criteria` (frozen — read them before \
     judging done) and `nextStages` (the stages this workflow declares). Read the procedure with \
     `workflow_skill`. The engine takes the declared transitions itself: record the deliverable \
     (`workflow_artifact`) and it moves the run, opens a judged stage's review and wakes you on the \
     next stage — `advance` is for the exception, and for a decision the procedure leaves to you.";

/// Where a workflow lives, said to a chat that holds none (issue #299).
///
/// A plain chat used to be offered none of these tools at all, so an agent told
/// to walk a procedure had nothing to ask: it did the work, committed it, and
/// found out from its own tool list that no run existed. The position is the
/// question such a chat asks first, so it is offered there and answered with
/// the way to one — a bot's task, its conversation and the thread it starts —
/// rather than a silence or a run that chat could never move. The ordering is
/// said out loud because the dogfood's model read this answer, understood it,
/// and then did the work anyway before reporting it: "tell the person" is
/// something a turn can only do by ending.
const ELSEWHERE_NOTE: &str = "No workflow run is walked here. A run belongs to a bot's task: the \
     bot's own conversation opens one with `start_task`, and the thread that task starts walks it \
     (`workflow_artifact` hands over the stage's deliverable and the engine takes the declared \
     next step). This chat is neither a bot's conversation nor a thread it started — a plain chat, \
     or a shared collaboration thread, holds no task — so there is no position to read here and none \
     can be started from it. Say this to the person and end your turn \
     before doing the work a workflow would record: they can have their bot start the task. If they \
     later ask for the change in this chat anyway, it is plain work here — nothing records it, so \
     never report a stage, an artifact or a verdict as if a run existed.";

const ACT_ON_VERDICT_NOTE: &str = "The engine spends this verdict: `advance` moves the run to the \
     stage the template declares (`merge-proposal`, then `merge`, or `done` from the last judged \
     stage) and `loopBack` sends it back to `fix` — and its reason is what the next round fixes. \
     `escalate` moves nothing and wakes this chat: say what needs the person's decision and ask. \
     On a stage whose `advance` ends the run or enters the `merge` stage, the template's \
     `mergeMode` decides who says the last word: `auto` (the default) takes the reviewer's \
     `advance` as the approval and moves the run into `merge`, where the agent merges with the \
     checkout remote's forge CLI and records `workflow_merge`; `confirm` takes it as certification \
     only, and the run waits for the person's own verdict recorded from the app \
     (`RecordWorkflowVerdict`, `judge: \"person\"`) — merging the pull request is that word, read \
     off the forge. In `merge` the agent (not the engine) merges and records the receipt; on \
     `auto` never ask the person to approve a merge the mode already approved.";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowStateArgs {
    /// `get` (default) or `start`.
    action: Option<String>,
    /// For `start`: the bundled workflow (`development` when omitted).
    workflow: Option<String>,
    /// For `start`: the named route the run walks (`feature`, `tiny`,
    /// `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`, `prototype`,
    /// `spec`, `eval`, `visual-parity`), when the workflow
    /// declares paths (issue #419).
    path: Option<String>,
    /// For `start`: the start node the starter names directly (issue #1206):
    /// the stage the run begins in (`implement`, `reproduce`, `observe`, …).
    /// Omitted is the path's entry or the template's own entry. A name the
    /// template does not declare is refused by name.
    #[serde(alias = "startNode", alias = "entry")]
    start: Option<String>,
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
    /// The stage it moves to (`review`, `fix`, `merge-proposal`, `merge`, `done`).
    /// Omitted when `deposit` names the destination of the current judged gate.
    stage: Option<String>,
    /// The destination to deposit with the engine for the current judged gate
    /// (issue #1206). The reviewer never sees it: its `OK` moves the run here,
    /// its `NG` returns the work to the parent. A deposit alone moves nothing.
    #[serde(alias = "destination", alias = "intended")]
    deposit: Option<String>,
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

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowTemplatesArgs {
    /// Which bot's templates to list, when not this chat's bot. The engine
    /// pins an agent caller to its own chat's bot, so this is for a person's
    /// client; leaving it out is what an agent does.
    chat_id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowArtifactArgs {
    /// The deliverable's name, as the stage's contract declares it
    /// (`implementation-report`, `fix-report`, `merge-proposal`; the merge
    /// stage's `merge-receipt` is written by `workflow_merge`).
    name: String,
    /// The deliverable itself: the report, the proposal, the evidence.
    content: String,
    /// One line about what it covers, for a reader choosing what to read.
    summary: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowReviewArgs {
    /// The subbot that reviews, by id, id prefix or name (ADR 0046 §5).
    /// Omitted resolves the role's binding: a subbot named `reviewer`, and the
    /// bot's `worker` when it has none.
    subbot: Option<String>,
}

/// One child of a fan-out, as the parent asks for it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct FanoutChildArgs {
    /// How the join names this child (`verifier-a`): unique within the fan-out.
    label: String,
    /// The one thing this child does, self-contained: it is a different context
    /// and sees none of the others' work.
    brief: String,
    /// Read-only by construction (default `true`): a reviewer cannot edit what
    /// it is checking. A child that must produce work says `false` and inherits
    /// the parent's sandbox.
    read_only: Option<bool>,
    /// The checkout this child runs in: the path of a worktree the caller made
    /// for it (`git worktree add`), so parallel children that write cannot tread
    /// on each other. Omitted, it runs in this chat's cwd, as before.
    cwd: Option<String>,
    /// Not offered in the schema and not used: a child runs this chat's
    /// configuration (issue #243). Kept here so a caller that still names one
    /// reaches the engine's refusal by name instead of being dropped by serde —
    /// a silently ignored model is the answer ADR 0054 rules out.
    model: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowFanoutArgs {
    /// `start` (default), `join`, `record` or `abandon`.
    action: Option<String>,
    /// For `start`: the children, two or more, each with its own label and brief.
    children: Option<Vec<FanoutChildArgs>>,
    /// For `start`: `all` (default), `any` or `quorum`.
    join: Option<String>,
    /// For `start` with `join: "quorum"`: how many successes it takes.
    quorum: Option<u32>,
    /// For `record`: the child whose outcome this is — its label, its id or its
    /// chat. Only a child that cannot report for itself: the parent cannot say
    /// a child succeeded.
    child: Option<String>,
    /// For `record`: `failed` or `cancelled` (`succeeded` is the child's own).
    outcome: Option<String>,
    /// For `record` and `abandon`: why. For `record` it is required: the join
    /// hands the reason to whoever reads the run next.
    reason: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowMergeArgs {
    /// The merged change request URL (https, in the checkout's repository).
    /// Required for `integration: github-pr`; omitted for `local-ff`, where
    /// the engine performs the local rebase and fast-forward push itself.
    #[serde(default)]
    url: Option<String>,
    /// The commit head that was merged, pinned to the checkout HEAD when given.
    #[serde(alias = "head")]
    head_oid: Option<String>,
    /// A short line naming the CLI/method used (`gh pr merge`, `glab mr merge`,
    /// `merge-commit`), recorded in the ledger detail.
    method: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowWaitArgs {
    /// `start` (default? no: `status` is the read), `status` or `cancel`.
    action: Option<String>,
    /// For `start`: `changeRequestCi`, `changeRequestState`, `at`, `event` or
    /// `manual` (short aliases `ci`, `state`, `time` also accepted).
    kind: Option<String>,
    /// For `start`/`cancel`: why the run is parking, or why it is disarmed.
    reason: Option<String>,
    /// For `start`: the named outcome (`ci-passed`, `ci-terminal`,
    /// `ci-failed`, `merged`, `closed`, `due`, `event`, `manual`).
    expect: Option<String>,
    /// For change-request kinds: the branch to watch.
    branch: Option<String>,
    /// For change-request kinds: the request URL, when known.
    url: Option<String>,
    /// For CI kinds: the head commit to pin (defaults to the run checkout's
    /// HEAD at declaration).
    #[serde(alias = "head")]
    head_oid: Option<String>,
    /// For `event`: the intake source (`ci`, `deploy`, …).
    source: Option<String>,
    /// For `event`: declarative filters, all of which must match.
    filters: Option<Vec<zeron_proto::automation::EventFilter>>,
    /// For `at`: the RFC 3339 instant that is due.
    at: Option<String>,
    /// For `at`: alias for `at`.
    time: Option<String>,
    /// For `start`: how long before the wait times out (default 7200, max
    /// 86400).
    expires_in_secs: Option<u64>,
    /// For `status`/`cancel`: a specific wait id or prefix (omitted: the open
    /// wait, or all open waits on cancel).
    wait: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowChildReportArgs {
    /// `succeeded`, `failed` or `cancelled`.
    outcome: String,
    /// `pass`, `issues` or `blocked`: the structured verdict on your own work.
    status: Option<String>,
    /// What you found, one item each: the parent joins these without
    /// re-reading your prose.
    findings: Option<Vec<String>>,
    /// What you did, or what stopped you.
    reason: Option<String>,
    /// What you produced: the work itself, not a promise to write it.
    content: Option<String>,
}

/// One criterion's result in a verdict (issue #144).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowScoreArgs {
    /// The acceptance criterion this row scores.
    criterion: String,
    /// Pass or fail, for a criterion that is a condition.
    pass: Option<bool>,
    /// A grade from 0 to 100, for a rubric that scores rather than passes.
    score: Option<u32>,
    /// What you found for this criterion.
    note: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowVerdictArgs {
    /// `advance` (or `OK`), `loopBack` (or `NG`), or `escalate`.
    verdict: String,
    /// The named outcome the stage declares (`no-change`, `budget-met`), for a
    /// judged stage whose contract lists `outcomes`. A name the stage does not
    /// declare is refused by name, nothing moved.
    outcome: Option<String>,
    /// What you checked and what you found, in your words.
    reason: String,
    /// The deliverable names this verdict rests on.
    inputs: Option<Vec<String>>,
    /// One row per acceptance criterion you judged.
    scores: Option<Vec<WorkflowScoreArgs>>,
}

impl Tools {
    /// Boxed for the same reason `workflow_templates` is: `Tools::call` is the
    /// widest frame in this crate, and a handler built inline inside it puts
    /// its future's whole size on that frame before `Box::pin` can move it to
    /// the heap. This one grew when a chat with no task was offered it (issue
    /// #299), and a workflow walk — which calls it at every stage — ran the
    /// test's 2 MB thread out of stack.
    pub(super) fn workflow_state(
        &self,
        args: WorkflowStateArgs,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Value>> + Send + '_>>
    {
        Box::pin(async move {
            let action = args
                .action
                .as_deref()
                .map(str::trim)
                .filter(|action| !action.is_empty())
                .unwrap_or("get")
                .to_ascii_lowercase();
            match action.as_str() {
                "get" | "read" | "state" => self.read_workflow_state().await,
                "start" | "begin" | "open" => {
                    self.start_workflow(
                        args.workflow,
                        args.path,
                        args.start,
                        args.criteria,
                        args.task,
                        args.note,
                    )
                    .await
                }
                other => anyhow::bail!("unknown action `{other}`: use `get` or `start`"),
            }
        })
    }

    async fn read_workflow_state(&self) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(methods::GET_WORKFLOW_STATE, json!({}))
            .await?;
        let run = reply.get("run").cloned().unwrap_or(Value::Null);
        Ok(json!({
            "run": run,
            "note": self.workflow_note(!run.is_null()),
        }))
    }

    /// The note under `run`: what this chat is to do with the answer.
    ///
    /// A chat that walks a task starts one when there is none, and reads its
    /// position once there is. Any other chat is told where a workflow lives
    /// (issue #299): it is offered the read side of the tool for exactly that
    /// answer, and saying "start one" there would be a run it cannot move.
    fn workflow_note(&self, has_run: bool) -> &'static str {
        if has_run {
            POSITION_NOTE
        } else if self.zeron.origin().bot_workspace {
            START_ONE_NOTE
        } else {
            ELSEWHERE_NOTE
        }
    }

    async fn start_workflow(
        &self,
        workflow: Option<String>,
        path: Option<String>,
        start: Option<String>,
        criteria: Option<Vec<String>>,
        task: Option<String>,
        note: Option<String>,
    ) -> anyhow::Result<Value> {
        // A run is walked by the chat that starts it, and only where a bot's
        // work happens is the surface to walk it offered (ADR 0020/0021). A
        // plain chat that started one would hold a position it is handed no
        // tool to move, so it is told where a workflow lives instead (issue
        // #299). The review thread and the fan-out child keep the engine's own
        // refusal, which names the run they read.
        let origin = self.zeron.origin();
        anyhow::ensure!(
            origin.bot_workspace
                || origin.workflow_review.is_some()
                || origin.workflow_child.is_some(),
            ELSEWHERE_NOTE
        );
        let reply = self
            .zeron
            .call(
                methods::START_WORKFLOW,
                json!({
                    "workflow": workflow,
                    "path": path,
                    "start": start,
                    "criteria": criteria,
                    "task": task,
                    "note": note,
                }),
            )
            .await?;
        let warning = reply
            .get("warning")
            .filter(|warning| !warning.is_null())
            .cloned();
        let mut result = json!({
            "run": reply.get("run").cloned().unwrap_or(reply),
            "note": "Started, and its acceptance criteria are frozen with it. Work now: the engine keeps the stage, so a restart reads it back. `advance` when a stage is really done, and read the procedure with `workflow_skill` if you have not.",
        });
        if let Some(warning) = warning {
            result["warning"] = warning;
        }
        Ok(result)
    }

    pub(super) async fn advance_workflow(
        &self,
        args: WorkflowAdvanceArgs,
    ) -> anyhow::Result<Value> {
        let stage = args.stage.as_deref().map(str::trim).unwrap_or_default();
        let deposit = args.deposit.as_deref().map(str::trim).unwrap_or_default();
        anyhow::ensure!(
            !stage.is_empty() || !deposit.is_empty(),
            "advance needs the `stage` it moves to (the ones the workflow declares are in `workflow_state`), or a `deposit` destination for the current judged gate"
        );
        let reply = self
            .zeron
            .call(
                methods::ADVANCE_WORKFLOW,
                json!({
                    "stage": if stage.is_empty() { None } else { Some(stage) },
                    "edge": args.edge,
                    "note": args.note,
                    "deposit": if deposit.is_empty() { None } else { Some(deposit) },
                }),
            )
            .await?;
        let run = reply.get("run").cloned().unwrap_or(reply.clone());
        let note = reply
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or(
                "Recorded. The machine keeps the position and counts the loop edge you named (a \
                 capped edge is refused once its limit is reached: three `review-fix` rounds, then \
                 the loop is exhausted); it does not judge the move — the template's \
                 transitions do, and a refused step is recorded as the run's attention.",
            )
            .to_string();
        Ok(json!({
            "run": run,
            "alreadyMoved": reply.get("alreadyMoved").cloned().unwrap_or(Value::Bool(false)),
            "transition": reply.get("transition").cloned().unwrap_or(Value::Null),
            "note": note,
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
            "note": "The procedure as data — a file in your home you can edit: read it before you start, and follow it stage by stage. Your position lives in the engine (`workflow_state`), never in your memory of this conversation.",
        }))
    }

    /// What this bot can choose from, and which of its files could not be
    /// offered (issue #145). Reading is free: a bot that wrote a template reads
    /// it back the same way it reads the bundled one, and a file that did not
    /// load is named with its reason instead of silently missing.
    ///
    /// Boxed rather than written as an `async fn`, because `Tools::call`'s own
    /// frame is the widest in this crate (one dispatch over every tool) and a
    /// debug build materialises each arm's future in it: a workflow walk makes
    /// many tool calls, and the tests that walk one run out of stack when the
    /// dispatcher grows. Boxing here keeps this tool's layout out of it.
    pub(super) fn workflow_templates(
        &self,
        args: Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Value>> + Send + '_>>
    {
        Box::pin(async move {
            let args: WorkflowTemplatesArgs = super::parse(args).map_err(anyhow::Error::msg)?;
            let reply = self
                .zeron
                .call(
                    methods::LIST_WORKFLOW_TEMPLATES,
                    json!({ "chatId": args.chat_id }),
                )
                .await?;
            Ok(json!({
                "templates": reply["templates"],
                "rejected": reply["rejected"],
                "note": "The workflows this bot can attach to a task: every `workflows/<id>.yaml` in its home, plus `development` (seeded into your home; `bundled` says when the engine's copy answered instead) when this bot's settings offer it. Each one lists its `stages`, its counted `loops` (edge and limit) and its `contracts` (what each stage produces, whether leaving it is judged, whether it fans out). Read a procedure with `workflow_skill`, then attach the workflow by id in `workflow_state` → `start`. An entry under `rejected` is a file that is there but did not load — its `error` says what to fix.",
            }))
        })
    }

    /// Hand over the deliverable the current stage declares (issue #87).
    pub(super) async fn workflow_artifact(
        &self,
        args: WorkflowArtifactArgs,
    ) -> anyhow::Result<Value> {
        let name = args.name.trim();
        anyhow::ensure!(
            !name.is_empty(),
            "workflow_artifact needs the deliverable's `name`: what this stage declares it hands over \
             (see `workflow_state` → `contract.produces`)"
        );
        anyhow::ensure!(
            !args.content.trim().is_empty(),
            "workflow_artifact needs the deliverable itself in `content`: the report, the proposal, \
             the evidence — not a promise to write it"
        );
        let reply = self
            .zeron
            .call(
                methods::RECORD_WORKFLOW_ARTIFACT,
                json!({
                    "name": name,
                    "summary": args.summary,
                    "content": args.content,
                }),
            )
            .await?;
        let note = reply
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or(
                "Handed over: the content is written to the run's own directory under this run, so \
                 the next stage and the judging context read the artifact itself. A stage's \
                 declared deliverable is recorded once — a second write of the same name on the \
                 same stage is refused, because it is what crossed the boundary, not a scratchpad.",
            )
            .to_string();
        Ok(json!({
            "artifact": reply.get("artifact").cloned().unwrap_or(Value::Null),
            "run": reply.get("run").cloned().unwrap_or(Value::Null),
            "transition": reply.get("transition").cloned().unwrap_or(Value::Null),
            "note": note,
        }))
    }

    /// The reviewer subbot's thread on the stage the run is in, and its verdict
    /// (ADR 0046 §7-9, issue #240).
    ///
    /// The engine opens this thread itself when a judged stage's deliverables
    /// are in (issue #301), so the ordinary path never reaches this tool: a bot
    /// that calls it is asking after a review that is already reading, and gets
    /// that thread back with a note rather than a second one.
    pub(super) async fn workflow_review(
        &self,
        args: WorkflowReviewArgs,
    ) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(
                methods::START_WORKFLOW_REVIEW,
                json!({ "subbot": args.subbot }),
            )
            .await?;
        let thread = reply.get("thread").cloned().unwrap_or(Value::Null);
        // The stage the review was asked for is the run's stage, not the
        // thread row's: the row describes who reviews, the run describes what
        // is under review (issue #240).
        let stage = reply
            .get("run")
            .and_then(|run| run.get("stage"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let note = reply
            .get("note")
            .and_then(Value::as_str)
            .filter(|note| !note.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| STILL_REVIEWING_NOTE.to_string());
        // The verdict lands in the run, not in this conversation: wait for it
        // rather than end the turn guessing. The wait is bounded — a review
        // that has not finished is read again with `workflow_state`, and its
        // thread is in `thread` either way.
        let deadline = std::time::Instant::now() + VERDICT_WAIT;
        while std::time::Instant::now() < deadline {
            let state = self
                .zeron
                .call(methods::GET_WORKFLOW_STATE, json!({}))
                .await?;
            let run = state.get("run").cloned().unwrap_or(Value::Null);
            if let Some(verdict) = run
                .get("unspentVerdict")
                .filter(|verdict| !verdict.is_null())
                .filter(|verdict| verdict.get("stage").and_then(Value::as_str) == Some(&stage))
            {
                return Ok(json!({
                    "thread": thread,
                    "verdict": verdict,
                    "verdictKind": verdict.get("verdict").cloned().unwrap_or(Value::Null),
                    "run": run,
                    "note": ACT_ON_VERDICT_NOTE,
                }));
            }
            // A stage that is no longer the one reviewed did not move on this
            // call's account: say what the run says now. Only a stage the
            // reply actually named can be compared.
            if !stage.is_empty()
                && run
                    .get("stage")
                    .and_then(Value::as_str)
                    .is_some_and(|now| !now.eq_ignore_ascii_case(&stage))
            {
                return Ok(json!({
                    "thread": thread,
                    "verdict": Value::Null,
                    "run": run,
                    "note": "The run is no longer in the stage this review was asked for: read `workflow_state` before acting.",
                }));
            }
            tokio::time::sleep(VERDICT_POLL).await;
        }
        Ok(json!({
            "thread": thread,
            "verdict": Value::Null,
            "run": Value::Null,
            "note": note,
        }))
    }

    /// Fan the stage the run is in out into independent children, and join
    /// them (issue #89).
    pub(super) async fn workflow_fanout(&self, args: WorkflowFanoutArgs) -> anyhow::Result<Value> {
        match args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .unwrap_or("start")
        {
            "start" => {
                let children = args.children.unwrap_or_default();
                anyhow::ensure!(
                    children.len() >= 2,
                    "workflow_fanout action `start` needs two or more independent `children`, each \
                     with its own `label` and `brief` — one child is just this stage, done once"
                );
                let mut named = Vec::new();
                for child in &children {
                    anyhow::ensure!(
                        !child.label.trim().is_empty() && !child.brief.trim().is_empty(),
                        "every fan-out child needs a `label` (how the join names it) and a `brief` \
                         (what it is to do): a child without a brief has nothing to be independent \
                         about"
                    );
                    named.push(json!({
                        "label": child.label.trim(),
                        "brief": child.brief,
                        "readOnly": child.read_only.unwrap_or(true),
                        "cwd": child
                            .cwd
                            .as_deref()
                            .map(str::trim)
                            .filter(|cwd| !cwd.is_empty()),
                        "model": child.model,
                    }));
                }
                let reply = self
                    .zeron
                    .call(
                        methods::START_WORKFLOW_FAN_OUT,
                        json!({
                            "children": named,
                            "join": args.join,
                            "quorum": args.quorum,
                        }),
                    )
                    .await?;
                Ok(json!({
                    "fanout": reply.get("fanout").cloned().unwrap_or(Value::Null),
                    "run": reply.get("run").cloned().unwrap_or(Value::Null),
                    "note": reply.get("note").cloned().unwrap_or_else(|| json!(
                        "The children run in chats of their own, built for this stage and read-only \
                         unless you said otherwise. Do your own work while they run, then `join` \
                         them: the stage does not move on an unjoined fan-out."
                    )),
                }))
            }
            "join" => {
                // Wait for the children rather than guess: a join called the
                // instant after `start` would only ever refuse. The wait is
                // bounded, and a timeout leaves them running for the next call.
                let deadline = std::time::Instant::now() + JOIN_WAIT;
                let mut timed_out = true;
                while std::time::Instant::now() < deadline {
                    let state = self
                        .zeron
                        .call(methods::GET_WORKFLOW_STATE, json!({}))
                        .await?;
                    let fanout = state
                        .get("run")
                        .and_then(|run| run.get("fanout"))
                        .filter(|fanout| !fanout.is_null());
                    let open = fanout
                        .and_then(|fanout| fanout.get("open").and_then(Value::as_bool));
                    // The join answers now — waiting longer would only delay a
                    // refusal it can already state (a failed child, or a rule
                    // that cannot be met), or a join whose rule is already
                    // satisfied under `any`/`quorum` while a child still runs.
                    let running = fanout
                        .and_then(|fanout| fanout.get("waitingOn").and_then(Value::as_array))
                        .map(|waiting| !waiting.is_empty())
                        .unwrap_or(false);
                    let satisfied = fanout
                        .and_then(|fanout| fanout.get("satisfied").and_then(Value::as_bool))
                        .unwrap_or(false);
                    if open != Some(true) || !running || satisfied {
                        timed_out = false;
                        break;
                    }
                    tokio::time::sleep(JOIN_POLL).await;
                }
                match self
                    .zeron
                    .call(methods::JOIN_WORKFLOW_FAN_OUT, json!({}))
                    .await
                {
                    Ok(reply) => Ok(json!({
                        "joined": true,
                        "fanout": reply.get("fanout").cloned().unwrap_or(Value::Null),
                        "run": reply.get("run").cloned().unwrap_or(Value::Null),
                        "note": reply.get("note").cloned().unwrap_or(Value::Null),
                    })),
                    Err(error) => Ok(json!({
                        "joined": false,
                        "fanout": Value::Null,
                        "run": Value::Null,
                        "waited": !timed_out,
                        "refusal": format!("{error:#}"),
                        "note": "Not joined, and the run says why above: a child that will not \
                                 report is recorded as failed or cancelled with `action: \"record\"` \
                                 and its `child`, `outcome` and `reason`, and children you have \
                                 given up on are abandoned on the record with `action: \"abandon\"` \
                                 and a reason. Do not move the stage past an unjoined fan-out.",
                    })),
                }
            }
            // The child that cannot report for itself: a dead session, a broken
            // sandbox. The ledger lets the parent record that, and only that —
            // `succeeded` is the child's own word, so a parent cannot write it.
            "record" => {
                let child = args
                    .child
                    .as_deref()
                    .map(str::trim)
                    .filter(|child| !child.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "workflow_fanout action `record` needs the `child` whose outcome this \
                             is — its label, its id or its chat (`workflow_state` → `fanout` \
                             lists them)"
                        )
                    })?;
                let outcome = args
                    .outcome
                    .as_deref()
                    .map(str::trim)
                    .filter(|outcome| !outcome.is_empty())
                    .unwrap_or("failed")
                    .to_ascii_lowercase();
                anyhow::ensure!(
                    outcome == "failed" || outcome == "cancelled",
                    "workflow_fanout action `record` writes down that a child failed or was \
                     cancelled: `succeeded` is the child's own report, because a parent saying its \
                     child succeeded is exactly the claim this tool exists to keep out of the run"
                );
                let reason = args
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|reason| !reason.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "workflow_fanout action `record` needs a `reason`: what stopped the \
                             child, in your words — the join reads it, and so does a restart"
                        )
                    })?;
                let reply = self
                    .zeron
                    .call(
                        methods::RECORD_WORKFLOW_CHILD_OUTCOME,
                        json!({ "child": child, "outcome": outcome, "reason": reason }),
                    )
                    .await?;
                Ok(json!({
                    "child": reply.get("child").cloned().unwrap_or(Value::Null),
                    "run": reply.get("run").cloned().unwrap_or(Value::Null),
                    "note": "Recorded against that child's row in the run: the join reads it, and a child that already ended keeps that outcome. Record only a child that cannot report for itself — one that is still working is a join you are waiting on, not a failure.",
                }))
            }
            "abandon" => {
                let reason = args
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|reason| !reason.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "workflow_fanout action `abandon` needs a `reason`: the children stop \
                             on the record, and a silent abandonment is the silence the ledger \
                             exists to prevent"
                        )
                    })?;
                let reply = self
                    .zeron
                    .call(methods::ABANDON_WORKFLOW_FAN_OUT, json!({ "reason": reason }))
                    .await?;
                Ok(json!({
                    "fanout": reply.get("fanout").cloned().unwrap_or(Value::Null),
                    "run": reply.get("run").cloned().unwrap_or(Value::Null),
                    "note": reply.get("note").cloned().unwrap_or(Value::Null),
                }))
            }
            other => anyhow::bail!(
                "`{other}` is not a fan-out action: use `start`, `join`, `record` or `abandon`"
            ),
        }
    }

    /// The agent's verified merge receipt (issue #844): after merging with the
    /// checkout remote's forge CLI in the `merge` stage, record the merged
    /// change request URL (and pinned head) so the engine can verify it and
    /// hand over `merge-receipt`.
    pub(super) async fn workflow_merge(&self, args: WorkflowMergeArgs) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(
                methods::WORKFLOW_MERGE,
                json!({
                    "url": args.url,
                    "headOid": args.head_oid,
                    "method": args.method,
                }),
            )
            .await?;
        Ok(json!({
            "run": reply.get("run").cloned().unwrap_or(Value::Null),
            "publication": reply.get("publication").cloned().unwrap_or(Value::Null),
            "artifact": reply.get("artifact").cloned().unwrap_or(Value::Null),
            "transition": reply.get("transition").cloned().unwrap_or(Value::Null),
            "note": reply.get("note").cloned().unwrap_or(Value::Null),
        }))
    }

    /// A durable wait on an external fact (issue #845): declare it, read its
    /// status from the watcher's cache, or cancel it on the record.
    pub(super) async fn workflow_wait(&self, args: WorkflowWaitArgs) -> anyhow::Result<Value> {
        let action = args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .unwrap_or("status")
            .to_ascii_lowercase();
        match action.as_str() {
            "start" | "declare" | "add" => {
                anyhow::ensure!(
                    args.kind
                        .as_deref()
                        .is_some_and(|kind| !kind.trim().is_empty()),
                    "workflow_wait start needs a `kind`: `changeRequestCi` (`ci`), `changeRequestState`, `at`, `event` or `manual`"
                );
                anyhow::ensure!(
                    args.reason
                        .as_deref()
                        .is_some_and(|reason| !reason.trim().is_empty()),
                    "workflow_wait start needs a `reason`: what the run is parking on, in your words — it is shown in `workflow_state` and the chat's waiting label"
                );
            }
            "cancel" | "clear" => {
                anyhow::ensure!(
                    args.reason
                        .as_deref()
                        .is_some_and(|reason| !reason.trim().is_empty()),
                    "workflow_wait cancel needs a `reason`: what disarms the wait"
                );
            }
            "status" | "get" | "read" => {}
            other => anyhow::bail!(
                "`{other}` is not a workflow_wait action: use start, status or cancel"
            ),
        }
        let reply = self
            .zeron
            .call(
                methods::WORKFLOW_WAIT,
                json!({
                    "action": action,
                    "kind": args.kind,
                    "reason": args.reason,
                    "expect": args.expect,
                    "branch": args.branch,
                    "url": args.url,
                    "headOid": args.head_oid,
                    "source": args.source,
                    "filters": args.filters,
                    "at": args.at,
                    "time": args.time,
                    "expiresInSecs": args.expires_in_secs,
                    "wait": args.wait,
                }),
            )
            .await?;
        let mut value = reply;
        if action == "status" || action == "get" || action == "read" {
            if let Some(object) = value.as_object_mut() {
                object.entry("note").or_insert_with(|| {
                    json!(
                        "The open wait and the watcher's last observation, read from the engine's                          cache (no fresh forge call). End your turn after `start`; the engine wakes                          this chat once when the wait resolves, fails, is superseded, is cancelled                          or times out."
                    )
                });
            }
        }
        Ok(value)
    }

    /// A fan-out child's report to the parent whose join it feeds (issue #89).
    pub(super) async fn workflow_child_report(
        &self,
        args: WorkflowChildReportArgs,
    ) -> anyhow::Result<Value> {
        let outcome = args.outcome.trim();
        anyhow::ensure!(
            matches!(
                outcome.to_ascii_lowercase().as_str(),
                "succeeded" | "failed" | "cancelled"
            ),
            "workflow_child_report needs `outcome`: `succeeded` (you produced the work), `failed` \
             (you could not) or `cancelled`"
        );
        anyhow::ensure!(
            args.reason.as_deref().is_some_and(|reason| !reason.trim().is_empty())
                || outcome.eq_ignore_ascii_case("succeeded"),
            "workflow_child_report needs `reason` when you did not succeed: say what you hit. Your \
             parent joins it with the other children's reports"
        );
        let status = match args
            .status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
        {
            None => None,
            Some(status) => Some(
                ["pass", "issues", "blocked"]
                    .into_iter()
                    .find(|known| known.eq_ignore_ascii_case(status))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "`{status}` is not a child status: use `pass` (nothing outstanding), \
                             `issues` (you found things the parent has to read) or `blocked` (you \
                             could not finish)"
                        )
                    })?,
            ),
        };
        let reply = self
            .zeron
            .call(
                methods::RECORD_WORKFLOW_CHILD_OUTCOME,
                json!({
                    "outcome": outcome,
                    "status": status,
                    "findings": args.findings.unwrap_or_default(),
                    "reason": args.reason,
                    "content": args.content,
                }),
            )
            .await?;
        Ok(json!({
            "child": reply.get("child").cloned().unwrap_or(Value::Null),
            "run": reply.get("run").cloned().unwrap_or(Value::Null),
            "note": "Recorded against your child row in the parent's run: the join reads it, and so does a restart. This was your one write — the parent joins it with the other children's and moves the stage.",
        }))
    }

    /// The reviewer thread's one write (ADR 0046 §8, issue #240).
    pub(super) async fn workflow_verdict(
        &self,
        args: WorkflowVerdictArgs,
    ) -> anyhow::Result<Value> {
        let verdict = args.verdict.trim();
        anyhow::ensure!(
            !verdict.is_empty(),
            "workflow_verdict needs `verdict`: `advance`, `loopBack` or `escalate`"
        );
        anyhow::ensure!(
            !args.reason.trim().is_empty(),
            "workflow_verdict needs `reason`: what you checked and what you found. A verdict without \
             one is a claim, and this tool exists so the verdict can be read afterwards"
        );
        let scores: Vec<Value> = args
            .scores
            .unwrap_or_default()
            .into_iter()
            .map(|score| {
                let criterion = score.criterion.trim().to_string();
                anyhow::ensure!(
                    !criterion.is_empty(),
                    "a score needs `criterion`: which acceptance criterion it is about"
                );
                anyhow::ensure!(
                    score.pass.is_some() || score.score.is_some(),
                    "the score for `{criterion}` needs `pass` (true/false) or `score` (0-100)"
                );
                Ok(json!({
                    "criterion": criterion,
                    "pass": score.pass,
                    "score": score.score,
                    "note": score.note.unwrap_or_default(),
                }))
            })
            .collect::<anyhow::Result<_>>()?;
        let reply = self
            .zeron
            .call(
                methods::RECORD_WORKFLOW_VERDICT,
                json!({
                    "verdict": verdict,
                    "outcome": args.outcome,
                    "reason": args.reason,
                    "inputs": args.inputs.unwrap_or_default(),
                    "scores": scores,
                }),
            )
            .await?;
        let run = reply.get("run").cloned().unwrap_or(Value::Null);
        let finished = run
            .get("finished")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let note = match reply.get("transition").and_then(|step| step.get("stage")) {
            Some(stage) if !stage.is_null() && finished => format!(
                "Recorded, with this review thread and the subbot it runs as as the identity that \
                 produced it. The engine took the step the verdict allowed and the run is `done` \
                 in `{}`. On `confirm` the person's own verdict is what allowed the move. The \
                 verdict is spent by the move it allowed — a later round is a new review.",
                stage.as_str().unwrap_or_default()
            ),
            Some(stage) if !stage.is_null() => format!(
                "Recorded, with this review thread and the subbot it runs as as the identity that \
                 produced it. The engine took the step it allowed: the run is in `{}` now, and the \
                 stage's own brief went to the chat that does the work. `advance` lets a judged \
                 stage leave, `loopBack` sends it round again, `escalate` stops the walk for the \
                 person to decide. The verdict is spent by the move it allowed — a later round is a \
                 new review.",
                stage.as_str().unwrap_or_default()
            ),
            _ => "Recorded, with this review thread and the subbot it runs as as the identity that \
                  produced it. `advance` lets this stage leave, `loopBack` sends it round again, \
                  `escalate` stops the walk for the person to decide. The verdict is spent by the \
                  move it allowed — a later round is a new review."
                .to_string(),
        };
        Ok(json!({
            "verdict": reply.get("verdict").cloned().unwrap_or(Value::Null),
            "run": run,
            "transition": reply.get("transition").cloned().unwrap_or(Value::Null),
            "note": note,
        }))
    }
}
