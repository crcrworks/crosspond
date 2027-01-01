//! The tool catalog and its dispatch.
//!
//! Every tool is a thin composition of engine reads/writes from
//! [`Crosspond`]; the only logic that lives here is argument resolution (chat
//! by prefix, project by path), sender attribution, and the "how do I
//! deliver a message to a chat in this state" choice the composer makes
//! for humans.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeron_doc::{SessionCommandPayload, TranscriptWindow};
use zeron_rpc::methods;
use zeron_proto::{
    AccessMode, Chat, ChatConfig, HarnessId, ReasoningLevel, RunRequest, SandboxLevel, Session, SessionStatus,
    Space, UserInputAnswer,
};

use crate::transcript::{RenderOptions, RenderedMessage, render_entries};
use crate::zeron::{Delegation, HarnessInfo, TranscriptFollow, TurnOutcome, Crosspond, session_for, short};
use crate::Origin;

mod automations;
mod declarations;
mod bot_threads;
mod bots_admin;
mod browser;
mod commitments;
mod commands;
mod desktop;
mod memory;
mod delegation;
mod mcp_servers;
mod vault_secret;
mod privileged_command;
mod plugins;
mod tasks;
mod themes;
mod workflows;
pub use plugins::ListedTool;
use automations::{AUTOMATION, AUTOMATION_RUNS, AUTOMATIONS};
use bot_threads::{
    BOT_THREAD_STATUS, CREATE_THREAD, NEW_BOT_CONVERSATION, NewBotConversationArgs,
};
use commitments::{
    COMMITMENT, COMMITMENTS, CommitmentArgs, CommitmentListArgs,
};
use bots_admin::{
    APPLY_PRESET, CONFIGURE_BOT_CAPABILITIES, CONFIGURE_BOT_MODEL, CONFIGURE_PRESET,
    CONFIGURE_SUBBOT, CREATE_BOT as CREATE_BOT_TOOL, CREATE_PRESET, CREATE_SUBBOT,
    DELETE_BOT as DELETE_BOT_TOOL, DELETE_PRESET, DUPLICATE_PRESET, GET_SUBBOT, LINK_BOT_PROJECT,
    LIST_BOT_MODELS, LIST_PRESETS, LIST_ROLE_BINDINGS, LIST_SHARED_SKILLS, LIST_SUBBOTS,
    PREVIEW_PRESET_APPLY, READ_BOT_MODEL_DEFAULT, READ_BOT_SETTINGS, RENAME_BOT,
    SET_BOT_MODEL_DEFAULT_TOOL, SET_ROLE_BINDING, UNLINK_BOT_PROJECT,
};
use memory::{MEMORY_SEARCH, MemorySearchArgs};
use tasks::{
    START_TASK, TASKS, UPDATE_TASK, StartTaskArgs, TasksArgs, UpdateTaskArgs,
};
use workflows::{
    WORKFLOW_ADVANCE, WORKFLOW_ARTIFACT, WORKFLOW_CHILD_REPORT, WORKFLOW_CRITERIA, WORKFLOW_FANOUT,
    WORKFLOW_MERGE, WORKFLOW_REVIEW, WORKFLOW_SKILL, WORKFLOW_STATE, WORKFLOW_TEMPLATES,
    WORKFLOW_VERDICT, WORKFLOW_WAIT, WorkflowAdvanceArgs, WorkflowArtifactArgs,
    WorkflowChildReportArgs, WorkflowCriteriaArgs, WorkflowFanoutArgs, WorkflowMergeArgs,
    WorkflowReviewArgs, WorkflowSkillArgs, WorkflowStateArgs, WorkflowVerdictArgs,
    WorkflowWaitArgs,
};
pub(crate) use plugins::is_plugin_tool_name;

/// Default and ceiling for the blocking waits.
const MAX_BATCH: usize = 32;
/// Cloud runs these agents (every built-in one): a Cloud chat's harness, the
/// first the default. Mirrors `zeron_proto::CLOUD_HARNESSES`.
const CLOUD_HARNESSES: &[HarnessId] = &[
    HarnessId::ClaudeCode,
    HarnessId::Codex,
    HarnessId::Cursor,
    HarnessId::Devin,
    HarnessId::Grok,
    HarnessId::Hermes,
    HarnessId::Fx,
    HarnessId::Pi,
    HarnessId::Opencode,
    HarnessId::Antigravity,
    HarnessId::Muse,
];
/// Default length of a blocking wait, in seconds. A wait is a poll, not a
/// session: the caller is a model turn that can end and be woken by the
/// thread's own result, and most waits that run long end in "not yet".
/// Measured over 32 bot threads (issue #390), the median `wait_for_turn` was
/// 420 s and one call could be most of a turn — so the default is short enough
/// to be a poll, and a caller that really wants one long wait passes
/// `timeout_secs` up to [`MAX_WAIT_SECS`].
const DEFAULT_WAIT_SECS: u64 = 90;
const DEFAULT_WAIT: Duration = Duration::from_secs(DEFAULT_WAIT_SECS);
/// A device seen this recently is online (the app's sidebar says the same).
const ONLINE_SECS: i64 = 70;
/// The longest a caller may ask a blocking wait to last, in seconds.
const MAX_WAIT_SECS: u64 = 3600;
const MAX_WAIT: Duration = Duration::from_secs(MAX_WAIT_SECS);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

pub struct Tools {
    zeron: Arc<Crosspond>,
    // Remember successful sends on this MCP connection so wait_for_turn after
    // wait:false also waits for a newly created chat with no session row yet.
    pending_turns: tokio::sync::Mutex<HashMap<String, Arc<PendingTurn>>>,
    /// Which plugin tools the client was last shown ([`Self::list_all`],
    /// [`Self::watch_plugin_tools`]).
    plugins: plugins::PluginState,
    /// Each device's folder after this chat's last command there.
    command_state: commands::CommandState,
}

/// How long a wait has been open, in one short word (`12m`, `3h`, `2d`).
fn elapsed(minutes: i64) -> String {
    let minutes = minutes.max(0);
    match minutes {
        0 => "just now".to_string(),
        m if m < 60 => format!("{m}m"),
        m if m < 60 * 24 => format!("{}h", m / 60),
        m => format!("{}d", m / (60 * 24)),
    }
}

fn chat_key_schema(extra: Value) -> Value {
    let mut properties = json!({
        "chat": {
            "type": "string",
            "description": "Chat id, unique id prefix, or exact title."
        }
    });
    if let (Some(base), Some(more)) = (properties.as_object_mut(), extra.as_object()) {
        for (k, v) in more {
            base.insert(k.clone(), v.clone());
        }
    }
    json!({ "type": "object", "properties": properties, "required": ["chat"] })
}

const DEVICE_STATS: &str = "device_stats";

fn device_schema() -> Value {
    json!({ "type": "string", "description": "Host device id or exact name. Omit for the local engine." })
}

/// A bot's own tool: ranked search over its `memory/` topic files. Offered only
/// in a bot's conversation (there is no bot whose memory a plain chat would
/// search), and described with the division the prompt states: `MEMORY.md` is
/// the index, the topic files are the knowledge.
const MEMORY_SEARCH_DESCRIPTION: &str = "Search your own memory (`memory/` topic files): ranked passages and file paths, for words or partial substrings (Japanese too). `MEMORY.md` is the index of what you know and stays short — the bodies live in `memory/`, one topic per file. This only reads: write or rewrite the topic files with your file tools (and list them in `MEMORY.md`), then they are searchable at once. Read the whole file when the snippet is not enough.";

const AUTOMATION_DESCRIPTION: &str = "A standing wiring: when a schedule comes round, at one moment, or when an event arrives, wake yourself with a prompt. Use `create` for a reminder (`kind: once`, `at`), a recurring report (`kind: recurring`, `cron` + `timezone`), or a trigger on something outside (`kind: event`, `source` + `filters`). The `prompt` is written for your future self — a run with none of this conversation — so make it a goal (what to do and how you will know it is done) and link state instead of describing it. A run works in a thread of its own by default and comes back to this conversation as a `[result for …]` turn. `pause`, `resume` and `delete` act on one by name or id; `list` shows what you hold.";

const AUTOMATIONS_DESCRIPTION: &str = "The automations you hold: what each fires on (in words), its state (active, paused, held while the person is away, or blocked), when it fires next, and what its last run came to.";

const AUTOMATION_RUNS_DESCRIPTION: &str = "What one automation actually did: one execution each, newest first, with the reason it fired (as facts: the slot, whether it was late, what a catch-up covers), its status and its outcome.";

const COMMITMENT_DESCRIPTION: &str = "A durable obligation you still owe, kept in the engine's ledger rather than in prose. Bots do not make bare promises: when future work has a shape, use that object — an `automation` for a future run, `create_thread` for work to do now, a task or a decision — and do not write a commitment for it. Create one only for an otherwise unstructured obligation that would otherwise be forgotten: `create` with `title`, optional `description`, `checkAt` (RFC 3339, when the watchdog should look; an hour from now if omitted) and typed `refs` to what it depends on (a thread, an automation, a task, a chat, a turn, a message, or an external reference). When a check comes due and nothing is closing it, the engine wakes you with an `[owed]` turn carrying its facts. `update` moves `checkAt` or says `waitingUser` (you cannot move without the person); `close` needs a resolution — `done`, `cancelled`, or `superseded` when another object now carries it.";

const COMMITMENTS_DESCRIPTION: &str = "What you owe: open obligations from the engine's ledger, soonest check first — each with its status (pending, inProgress, waitingUser), check time, whether it is due, what it depends on, and how many `[owed]` wakes it has raised. Closed rows are shown only with `includeClosed`.";

/// The thin machine layer under a skill-driven procedure (issue #46, ADR 0021):
/// behaviour is the skill's, position is the engine's. The description says the
/// division so a bot never treats the stage as something it remembers.
const WORKFLOW_STATE_DESCRIPTION: &str = "Where this task stands in its workflow. The engine keeps the position — the stage, each loop edge's count, and the criteria frozen at start — so a restart reads it back. `action: get` answers with the stage, the history, `loopsView` (each loop edge against its limit), the criteria, `issue` (the task's issue, once filed) and `publications` (the forge writes — issue, pull request, reviews and the verified merge receipt — with their URLs, pinned heads, and steps skipped for want of a forge). `action: start` opens a run at the entry stage with the criteria you pass frozen with it (`development`: implement → review → fix loop (3 rounds) → merge-proposal → merge → done) and files the issue: do not run `gh issue create`; name one (`#292`, `owner/repo#292`, its URL) in the criteria or `note` to have it adopted. A refused start writes no run; no forge, no issue, and the run starts. Start once per task: a task already running is refused by name. Do not start a run until its criteria are confirmed: if you cannot restate them without guessing or the request has more than one plausible reading, ask the person in the conversation first. Read the procedure with `workflow_skill`: the engine takes the declared transitions itself. A chat that holds no task (a plain chat, a collaboration thread) gets this too: a run belongs to a bot's task, which its conversation opens with `start_task` and its thread walks — so ask before doing work a workflow would record; `action: start` there is refused.";

const WORKFLOW_ADVANCE_DESCRIPTION: &str = "Record the stage you are moving to. The machine counts loop traversals (name the edge) and validates the move: a declared stage, an unfinished run, not the stage it is in. The template's transitions judge it and the engine takes them — a step it took answers `alreadyMoved`, so `advance` is for one it did not. For a judged gate the parent may deposit the intended destination instead of naming a stage (`deposit`): the reviewer never sees it, its OK moves the run there, and its NG returns the work to the parent with its notes. The stage may publish at its gate (`publish-pr`, `post-review`): a refused step refuses the move; a run with no forge skips unless `on_unavailable: fail`. `note` is history.";

const WORKFLOW_CRITERIA_DESCRIPTION: &str = "The acceptance criteria, as frozen when this task's run started. They are the standard of done for every stage, so read them before judging. `action: set` freezes them, for a run that started without any: the engine accepts that write once and refuses it afterwards, because a changed goal is a new task, not a rewrite of this one.";

const WORKFLOW_SKILL_DESCRIPTION: &str = "A workflow's procedure: the stages, what each requires, the fix-round limit and what to do at it. `development` is seeded into your home as `workflows/development.yaml` (implement → review → fix loop → merge-proposal → merge → done); every workflow lives there with its procedure beside it; `workflow_templates` lists them. Read it before the first move of a task, then hand over each stage's deliverable with `workflow_artifact` (or `workflow_merge` for `merge-receipt`) and stop — the engine takes the declared step.";
const WORKFLOW_TEMPLATES_DESCRIPTION: &str = "The workflows this bot can attach to a task: `development` (seeded into your home as `workflows/development.yaml`; `bundled` when the engine's copy answered) when this bot offers it, plus every `workflows/<id>.yaml` in its home — workflows are data here, so a pstack-style method is a file rather than engine code. A bot whose settings turn Development off does not list it and cannot start it. Each template answers with its stages, its counted loop edges (with their limit) and its per-stage contracts (`produces`, `judged`, `fanout`). A file that does not load appears under `rejected` with its reason, never offered.";

const WORKFLOW_ARTIFACT_DESCRIPTION: &str = "Hand over what this stage declares it produces, as content rather than as a sentence about it: `implementation-report` while you implement, `fix-report` while you fix. The engine writes the content to the run's own directory and records it in the ledger, and the stage then refuses to move while a declared deliverable is missing — naming the one it is owed. Write the artifact you would want the next stage to read and the reviewer to check: what changed, where, how it was verified, what is still open, with links to the branch, the diff, the test run. `workflow_state` → `owed` lists what the stage still needs. One deliverable per stage and name: a second write of the same one is refused, and a name the stage does not declare is refused by name.";

const WORKFLOW_MERGE_DESCRIPTION: &str = "Record the engine-verified merge receipt in the `merge` stage (issue #844): after merging with the forge CLI that matches the checkout's remote (`gh`, `glab`, `tea`, plain `git`), pass `url` (the merged change request, https in this run's repository), optional `head_oid` (the commit merged; must match the checkout HEAD) and optional `method` (which CLI/method). With `integration: local-ff` there is no pull request: omit `url` and call this once with `method: \"local-ff\"` — the engine itself rebases the branch onto the default branch and fast-forward pushes it. The engine verifies that the run is in `merge`, the verdict that entered it is the approval its `mergeMode` requires, there is no receipt for this visit yet, and for a pull request the URL names the same repository as the checkout remote and does not contradict a covering `publish-pr` row; it then records the `merge` publication and `merge-receipt` deliverable and moves the run to `done`. A refusal writes nothing and names the failed check. Already merged is success.";

const WORKFLOW_REVIEW_DESCRIPTION: &str = "Open this stage's review thread now — the engine opens it itself when a judged stage's evidence is complete. The thread is the reviewer subbot's: a child of this task following that actor's own read-only setting and normal conversation configuration, given the frozen criteria and deliverables as evidence (never your transcript); its one write in the run is the verdict. It persists across rounds. `subbot` names the reviewer (id, id prefix or name); omitted resolves the role's subbot, else the bot itself. Cannot review your own stage, and has no write tools. A missing deliverable is refused by name; an open review for the stage is returned rather than started twice. The template's `mergeMode` decides whether the reviewer's verdict (`auto`) or the person (`confirm`) is the approval that enters the merge stage.";

const WORKFLOW_VERDICT_DESCRIPTION: &str = "The verdict on the stage this review thread was opened for. `verdict` is `advance` (complete against the frozen criteria), `loopBack` (another round) or `escalate` (not judgeable here, or the person decides); a stage that lists `outcomes` also takes `outcome`, one of its declared names, which routes the next step. When a move out of this stage ends the run or enters the `merge` stage, the template's `mergeMode` says who says that word: on `auto` the reviewer's verdict or outcome approves and moves the run into `merge` (where the agent merges and records `workflow_merge`); on `confirm` it certifies the stage and the run waits for the person's own verdict before entering `merge`. Read the deliverables in full first: they are files, not their summaries. `reason` says what you checked and found; `inputs` names the deliverables it rests on; `scores` is one row per criterion (`criterion`, `pass` or a 0-100 `score`, `note`). Leave `scores` out only when the criteria cannot be scored one by one, and say why. A verdict counts only from the run's recorded review thread; one from the chat that did the work is refused by name.";

const WORKFLOW_FANOUT_DESCRIPTION: &str = "Fan this stage out into independent children that run in chats of their own, then join them. `action: start` with two or more `children` (each a `label` and a self-contained `brief`) builds one chat per child — read-only by construction unless the child says `readOnly: false`, a child of this chat, no bot, marked as a fan-out child — and sends it that one brief. A child's `cwd` names the checkout it runs in (make the worktree yourself); omitted, it runs in this chat's cwd. That is for work that is genuinely parallel: several implementations to compare, or independent verification by contexts that wrote none of what they read. The children do not see each other, and `join` is `all` (default), `any`, or `quorum` with a number. `action: join` waits a bounded time for the children and then collects them: it refuses while a child is still running (naming it) and while the rule is unsatisfied (naming the ones that failed), so the stage cannot move on an unjoined fan-out. `action: record` with a `child` (label, id or chat), `outcome` (`failed` or `cancelled`) and a `reason` writes down a child that cannot report for itself — a dead session is an outcome, not a silence to wait on — and you cannot record `succeeded` for it: only the child says what it produced. `action: abandon` with a `reason` gives up on the remaining children on the record — the running ones are cancelled with it — and is a decision to state in your `advance` note, never a success. One fan-out per stage visit: asking again returns the same children, and only briefs a crash left unsent are sent again. Asking again for the same stage and visit returns the children already built.";

const WORKFLOW_WAIT_DESCRIPTION: &str = "A durable wait on an external fact that outlives your turn (issue #845): the engine watches the condition, records the outcome with evidence, and wakes this run's chat exactly once when it resolves, fails, is superseded or times out. `action`: `start` declares one in the current stage (give `kind`, `reason`, and `expect`), `status` reads the open wait(s) and the watcher's last observation from its cache without asking the forge, `cancel` records why it is disarmed. `kind`: `changeRequestCi` pins `branch` + `headOid` (defaults to the run checkout's HEAD, stated in the reply) and `expect` is `ci-passed`, `ci-terminal` or `ci-failed` — a green check on another head never satisfies it (a head change supersedes the wait and wakes you), and `NoChecks`/`Unknown` never satisfy `ci-passed`; `changeRequestState` watches `branch` for `merged`/`closed`; `at` fires at `at`/`time` (RFC 3339, `expect: due`); `event` matches `source` + `filters` on an intake event; `manual` clears only on cancel. `expiresInSecs` sets the timeout (default 2h, max 24h) and a timeout wakes you with the last observed state. Multiple waits may be open on different subjects (small cap); a second on the same kind + subject is refused by name. After `start`, end your turn — do not poll the forge.";

const WORKFLOW_CHILD_REPORT_DESCRIPTION: &str = "Report what you produced to the parent whose fan-out you are one child of. Call it once, when the work is done or stopped: `outcome` is `succeeded` (you produced the work), `failed` (you could not) or `cancelled`; `status` is `pass` (nothing outstanding), `issues` (you found things the parent has to read) or `blocked` (you could not finish); `findings` lists what you found, one item each, so the parent joins them without re-reading your prose; `reason` says what you did or what stopped you; `content` is the work itself — the change, the findings, the evidence — not a promise to write it. The engine writes it to the parent run's own directory and records it against your child row, and the parent's join reads it with the other children's reports. This is your one write: you cannot move the run, record deliverables, judge it or fan it out — the parent joins and moves, and independence is what makes your report worth reading.";

/// A bot's own tool: hand heavy work to a thread of its own. Offered only in a
/// bot's conversation (a plain chat has no bot to report back to), and
/// described with the boundary and brief discipline the engine states in the
/// bot's prompt (issue 67, #985: light questions and clarifying questions stay
/// in the conversation; a thread is for work heavy enough to warrant one).
const CREATE_THREAD_DESCRIPTION: &str = "Start a thread of your own only when the work is heavy enough to warrant one, rather than for conversation: a thread owns code or file changes; repository, source or multi-file investigation and diagnosis; running commands and verification (tests, logs, builds); creating or changing an artifact; long-running research beyond a quick factual lookup; and anything long-running or potentially long-running. Keep light questions, consultation, clarifying questions, quick factual answers, decisions and thinking with the person, coordination, and auditing and synthesising what a thread returns in your own conversation. Start one thread per independent task: do not split a task into a thread per step, and do not move the conversation itself into a thread. Give the whole task in `brief`: one paragraph, usually under 100 words, saying what to achieve and how you will know it is done — link the issue, file or branch instead of copying it, and leave the approach to the thread. Start the thread first and say so after when the work needs one: this call is the turn's first act, and a turn that ends with a line saying it is looking into it, and no call behind it, has started nothing — the person waits on work that does not exist. If the request is ambiguous or needs clarifying, ask in the conversation first instead of starting a thread. Then end your turn when you have nothing else to do: it runs in the background on this device, and you get its result back as a turn labelled `[result for …]` to audit and pass on. Name a `project` (one of your linked projects, as your prompt lists them) when the work belongs to a repository: the thread then runs in that checkout instead of your home. A repository URL you do not have yet is intake first: clone it into your home's `repos/`, register it with `add_project`, then name that project — the `development` skill's §0 is the procedure — because naming it is what gives the thread a worktree of its own. A small follow-up on work a thread already did is not a new thread: `send_message` it to that same thread. When a fresh thread must continue the same branch, name its `worktree` (the earlier thread's `cwd`, from `get_chat`) rather than letting a second checkout be cut. What the thread runs is the `subbot` it runs as (leave it out to run as the bot itself, with your threads model); a subbot carries its own model configuration, so name the subbot rather than a model. A few threads open at once is the bound (it is what this device or this bot allows): a thread that finishes gives its slot back, so start as many in a turn as you have room for, and what is refused says why. Only a bot's own conversation starts threads — the thread it starts cannot start another of its own. Name a `device` (from `list_devices`) only when the work has to run on another of your person's computers — the files or the checkout are there: the thread then runs on that machine, in a worktree of its own there, and its result still comes back to this conversation. Leave it out and the thread runs here. An offline device, a phone or a Cloud machine is refused now rather than queued, so pick one that is online or keep the work here.";


/// A bot opening a top-level conversation of its own (issue #455, ADR 0086).
/// A named `chatId` retries idempotently; there is no count or daily cap.
const NEW_BOT_CONVERSATION_DESCRIPTION: &str = "Open a top-level conversation of your own, as you. Not a thread.";

/// A bot's unit of work: the container the sidepane lists (issue #47, ADR 0022).
const START_TASK_DESCRIPTION: &str = "Start one unit of work: a task — the container the person sees, which holds the thread that does the work. Use it instead of `create_thread` when the work is one thing the person asked for and will want to see settled (an investigation, a fix, a feature, research); wrap code changes and PR work in a task even with one thread (a plain task is fine), while read-only checks stay plain threads. Name `issue` (its URL or `owner/repo#N`) to link the GitHub issue on the task, and PRs from the task's threads are aggregated on the task row; a workflow's `publish-issue` fills the task's issue when omitted and none was named. The task carries its title and status, groups its thread(s), and, when `workflow` is named, freezes the acceptance criteria you pass and starts the task's run at the workflow's entry stage. `development` walks implement → review → fix loop (three rounds at most) → merge-proposal → merge (the agent merges and records `workflow_merge`) → done, and its thread records each move; with no workflow the task is plain (simple research, a one-off): no stages, no frozen goal. Put the whole task in `brief` — one paragraph, link state instead of copying it — and name a `project` when the work belongs to a repository; a repository URL is not a project yet, so do the intake first (`workflow_skill` for `development`, §0: clone into your home's `repos/`, `add_project`, then name it) — the thread gets the worktree and the clone stays a source. A small follow-up on work a thread already did is not a new task: `send_message` it to that same thread. When a fresh task must continue the same branch, name its `worktree` (the earlier thread's `cwd`, from `get_chat`) rather than letting a second checkout be cut. Choose the `workflow` that fits the work — read `workflow_templates` first, since your person can write methods too (`workflows/<id>.yaml` in your home are yours) — and let their explicit choice override yours; with no workflow the task is plain, with no stages and no frozen goal. Do not start a workflow when you cannot restate its acceptance criteria without guessing, or when the request has more than one plausible reading: confirm the criteria with the person in the conversation first. The thread runs in the background and its result comes back as a `[result for …]` turn; end your turn rather than polling, and close the task with `update_task` when it is settled.";
const TASKS_DESCRIPTION: &str = "The tasks you hold: one unit of work each, newest first — its id, title, status (open, inProgress, waitingUser, done, cancelled), the threads doing it, and for a workflow task its stage and run. `open` shows only the ones still owed. This is what the person's sidepane lists under you; read it to answer \"what is still running\" without guessing from memory.";
const UPDATE_TASK_DESCRIPTION: &str = "Move a task's status and/or its GitHub issue link: `inProgress` while work is running, `waitingUser` when it is blocked on the person (a question, a decision, an approval), `done` or `cancelled` to close it. Closing keeps every thread the task held — it ends the container, not the work — and a closed task does not move again (reopened work is a new task). `issue` links the task to a GitHub issue (its URL or `owner/repo#N`; an empty string clears it) — keep PR/issue work in a Task even with one thread; read-only single threads stay Threads. Name the task by its id, a unique id prefix, or its exact title.";

/// The tools a run speaking for `origin` is offered: the catalog, the
/// delegation adaptation, and the filter that hands each tool only to the
/// identity it belongs to.
///
/// `Tools::list` is this for the server's own origin. The engine reads the
/// same list to know what a session was handed, so a harness that freezes its
/// MCP tool list at session start can be caught holding an older one (issue
/// #99) — one filter, not two that drift.
pub fn offered(origin: &Origin) -> Vec<ToolDef> {
    let in_chat = origin.chat_id.is_some();
    // The bot whose own conversation this is. A collaboration thread's run
    // speaks as a member (issue #159) but holds no bot's own *authority* there:
    // the thread grants a voice, not a bot's own conversation, so the tools
    // that act on that conversation (writing into another bot's mail, starting
    // threads, tasks, automations) need it.
    let bot = origin_bot_id(origin);
    let own = bot.filter(|_| origin.collaboration.is_none());
    // Replies are different: a question asked in the thread is answered in the
    // thread (ADR 0027, issue #159), so the expectation tools are not authority
    // over the bot's own conversation — they are the answering path for the
    // member whose turn it is.
    let replies = own.is_some() || origin.collaboration.is_some();
    let bot_workspace = origin.bot_workspace;
    let workflow_review = is_workflow_review(origin);
    let workflow_child = is_workflow_child(origin);
    let waits = origin.chat_id.is_some() && origin.waits_on_background;
    let delegation = match origin.chat_id {
        Some(_) => origin.delegation,
        None => Delegation::Off,
    };
    // The 21 plugin/template/theme authoring tools are opt-in per bot (issue
    // #659): Settings always keeps them, and every other bot only gets the
    // categories its profile enables. Core tools are unaffected.
    let settings_bot = bot == Some(zeron_proto::SETTINGS_BOT_ID);
    let allows_category = |category: zeron_proto::ZeronToolCategory| {
        settings_bot || origin.tool_profile.allows(category)
    };
    let mut tools = catalog();
    delegation::adapt(&mut tools, delegation);
    // An oversized declaration is handed over compactly, for every harness
    // (issue #509; Antigravity also drops one it finds too large, issue #107):
    // after the delegation adaptation, so the declaration measured describes
    // the adapted schema, not the default one.
    declarations::adapt(&mut tools, origin.harness, delegation);
    let mut tools: Vec<ToolDef> = tools
        .into_iter()
        .filter(|tool| match tool.name {
            // The waits under a mail a bot sent are that bot's business: its
            // own conversation reads, declines and cancels them, and the engine
            // scopes every call to that conversation. In a collaboration thread
            // the same ledger answers the question in place (ADR 0027, issue
            // #159), so the same tools are the member's answering path there.
            LIST_BOTS | MESSAGE_BOT => own.is_some(),
            REPLY_EXPECTATIONS | DECLINE_REPLY | CANCEL_REPLY => replies,
            // Collaboration threads (issue #159): opening one is a bot's own
            // act in its own conversation; speaking, declining and closing
            // happen in the shared chat, whose run speaks as the member whose
            // turn it is.
            START_COLLABORATION => own.is_some(),
            COLLABORATION_SAY | COLLABORATION_DECLINE | COLLABORATION_CLOSE => {
                origin.collaboration.is_some()
            }
            COLLABORATIONS => own.is_some() || origin.collaboration.is_some(),
            SHOW_VISUAL | SHOW_IMAGE => in_chat,
            // A GUI machine belongs to the work, and work is a thread's (ADR
            // 0006): offered in a thread of a bot's workspace — the chat that
            // walks a task — and not in the bot's own conversation, which
            // coordinates rather than does (issue #412).
            desktop::DESKTOP => bot_workspace && own.is_none() && in_chat,
            // Crosspond's own browser tabs (issue #472): the pages the app
            // shows, worked one step at a time. Offered in a bot's own
            // conversation and its threads (issue #1040); a review thread and a
            // fan-out child read nothing and act on nothing of the window.
            browser::BROWSER => bot_workspace && in_chat && !workflow_review && !workflow_child,
            WAIT_ON_BACKGROUND => waits,
            // A thread reports back to a bot: only a bot's own
            // conversation can start one (ADR 0006), and any bot may list the
            // subbots it can run there.
            CREATE_THREAD | BOT_THREAD_STATUS | MEMORY_SEARCH | LIST_SUBBOTS => own.is_some(),
            // A bot opens a top-level conversation of its own (issue #455):
            // the same authority as a thread — a bot's own conversation with
            // its person, not a thread it started and not a collaboration. A
            // delegated child is not that conversation: its reply goes to the
            // parent that delegated to it, not to a person.
            NEW_BOT_CONVERSATION => own.is_some() && delegation != Delegation::Child,
            // A task is a container the bot's own conversation holds: the
            // thread it starts does the work, but the container is not the
            // thread's (issue #47, ADR 0022). Offered only where the engine
            // stamps the bot's identity, exactly like `create_thread`.
            START_TASK | TASKS | UPDATE_TASK => own.is_some(),
            // An automation wakes a bot: only a bot's own conversation
            // holds them (ADR 0017).
            AUTOMATION | AUTOMATIONS | AUTOMATION_RUNS => own.is_some(),
            // A commitment is a bot's own debt: only its conversation owes
            // one (ADR 0018).
            COMMITMENT | COMMITMENTS => own.is_some(),
            // A workflow position belongs to the chat walking the task
            // (ADR 0020: threads own the work): offered in a bot's own
            // conversation and in a thread it started, which is where the
            // task's stages are actually recorded (issue #46, ADR 0021).
            // The review thread reads the same position (ADR 0046 §7-9,
            // issue #240) but may record nothing but the verdict, so it gets
            // the read tools and the verdict and none of the writes. The
            // implementer's thread is not offered the verdict at all.
            // A fan-out child reads the run it works for and reports its own
            // outcome; it is refused the writes, the fan-out and the verdict
            // (issue #89), so several children cannot move one stage.
            // The read side a chat with no task can still use is the question
            // "where do I stand" — offered in every chat so it is answered
            // rather than missing (issue #299): a chat that is not where work
            // happens reads it, and is told where a workflow is walked instead
            // of finding out after the work that no run recorded it. The
            // procedure and the templates are for choosing and walking one, so
            // they stay where one can be walked.
            WORKFLOW_STATE => in_chat || bot_workspace || workflow_review || workflow_child,
            WORKFLOW_SKILL | WORKFLOW_TEMPLATES => {
                bot_workspace || workflow_review || workflow_child
            }
            WORKFLOW_ADVANCE | WORKFLOW_CRITERIA | WORKFLOW_ARTIFACT | WORKFLOW_REVIEW
            | WORKFLOW_FANOUT | WORKFLOW_WAIT | WORKFLOW_MERGE => bot_workspace,
            WORKFLOW_VERDICT => workflow_review,
            WORKFLOW_CHILD_REPORT => workflow_child,
            // Plugin, template and theme authoring tools are optional
            // categories (issue #659): off by default to keep every request's
            // declaration surface small, and opted into per bot.
            plugins::CREATE_PLUGIN | plugins::LIST_PLUGINS | plugins::PLUGIN_STATUS
            | plugins::INSTALL_PLUGIN | plugins::UPDATE_PLUGIN | plugins::EXPORT_PLUGIN
            | plugins::DESCRIBE_ELEMENTS => {
                allows_category(zeron_proto::ZeronToolCategory::Plugins)
            }
            plugins::LIST_TEMPLATES | plugins::CREATE_TEMPLATE | plugins::USE_TEMPLATE
            | plugins::TEMPLATE_STATUS | plugins::DELETE_TEMPLATE | plugins::DESCRIBE_APP
            | plugins::EXPORT_TEMPLATE | plugins::IMPORT_TEMPLATE => {
                allows_category(zeron_proto::ZeronToolCategory::Templates)
            }
            themes::LIST_THEMES | themes::GET_THEME | themes::CREATE_THEME
            | themes::UPDATE_THEME | themes::DELETE_THEME | themes::USE_THEME => {
                allows_category(zeron_proto::ZeronToolCategory::Themes)
            }
            // Making and configuring bots is the settings bot's job, not
            // every bot's (design 3.9): offered only in its conversation,
            // and the engine refuses any other caller as well.
            CREATE_BOT_TOOL | CONFIGURE_BOT_MODEL | CONFIGURE_BOT_CAPABILITIES | RENAME_BOT
            | DELETE_BOT_TOOL | READ_BOT_MODEL_DEFAULT | SET_BOT_MODEL_DEFAULT_TOOL
            | CREATE_SUBBOT | CONFIGURE_SUBBOT | SET_ROLE_BINDING | LIST_ROLE_BINDINGS
            | GET_SUBBOT | LINK_BOT_PROJECT | UNLINK_BOT_PROJECT | LIST_BOT_MODELS
            | READ_BOT_SETTINGS | LIST_PRESETS | CREATE_PRESET | CONFIGURE_PRESET
            | DUPLICATE_PRESET | DELETE_PRESET | PREVIEW_PRESET_APPLY | APPLY_PRESET => {
                own == Some(zeron_proto::SETTINGS_BOT_ID)
            }
            _ => true,
        })
        .collect();
    // The harness sheds declarations until the whole surface fits its budget
    // (issue #282), largest first — so the surface is fitted the same way, in
    // words rather than tools, once the filter has decided which tools this
    // run is offered: a tool filtered out costs the surface nothing.
    declarations::fit_surface(&mut tools, origin.harness);
    tools
}

/// The tool surface on demand (issue #271).
///
/// A bot used to burn tool calls discovering how to call the tools: devin's
/// `mcp_list_tools` wrote this server's (complete) listing to an overflow file
/// and showed the model a truncated view, so the bot read and grepped that
/// file for declarations — and, because a context-dependent tool is filtered
/// out of its own list by design, concluded the collaboration tools were
/// missing. This answers the same question in one small reply: the names
/// here, the names that belong to another context and where, or one tool's
/// full declaration.
const DESCRIBE_TOOL: &str = "describe_tool";

const DESCRIBE_TOOL_DESCRIPTION: &str = "Your tool surface, on demand and small, so a truncated tool listing costs nothing: with no `name`, `tools` is every tool this chat is offered and `elsewhere` names the built-in tools that exist but belong to another context (a collaboration thread, a bot's own conversation, its task's review thread, the settings bot), each with where it appears; with a `name`, that tool's full description and input schema, and where it appears when this chat is not offered it. Reach for it when your instructions name a tool your tool list seems to lack, or when you need one schema — never re-list tools or search files for one.";

/// Where a built-in tool appears, when this run's context is not offered it
/// (issue #271). `None` when the name is offered here, or is no tool this
/// server knows (a caller then answers `unknown tool` as before).
///
/// The rules mirror the arms of [`offered`]'s filter;
/// `every_filtered_tool_says_where_it_appears` fails when an arm is filtered
/// without one.
pub(crate) fn appears_elsewhere(name: &str, origin: &Origin) -> Option<&'static str> {
    if offered(origin).iter().any(|tool| tool.name == name) {
        return None;
    }
    appears_rule(name)
}

fn appears_rule(name: &str) -> Option<&'static str> {
    if !catalog().iter().any(|tool| tool.name == name) {
        return None;
    }
    Some(match name {
        LIST_BOTS | MESSAGE_BOT | START_COLLABORATION | CREATE_THREAD | BOT_THREAD_STATUS
        | LIST_SUBBOTS | MEMORY_SEARCH | START_TASK | TASKS | UPDATE_TASK | NEW_BOT_CONVERSATION | AUTOMATION | AUTOMATIONS | AUTOMATION_RUNS
        | COMMITMENT | COMMITMENTS => IN_BOT_CONVERSATION,
        COLLABORATION_SAY | COLLABORATION_DECLINE | COLLABORATION_CLOSE => IN_COLLABORATION,
        COLLABORATIONS | REPLY_EXPECTATIONS | DECLINE_REPLY | CANCEL_REPLY => {
            IN_BOT_OR_COLLABORATION
        }
        SHOW_VISUAL | SHOW_IMAGE => IN_LAUNCHED_CHAT,
        WAIT_ON_BACKGROUND => IN_WAITING_CHAT,
        WORKFLOW_ADVANCE | WORKFLOW_CRITERIA | WORKFLOW_ARTIFACT | WORKFLOW_REVIEW
        | WORKFLOW_FANOUT | WORKFLOW_WAIT | WORKFLOW_MERGE => IN_BOT_WORKSPACE,
        WORKFLOW_STATE => IN_ANY_CHAT,
        WORKFLOW_SKILL | WORKFLOW_TEMPLATES => IN_BOT_WORKSPACE_OR_REVIEW,
        desktop::DESKTOP => IN_A_THREAD,
        browser::BROWSER => IN_BOT_WORKSPACE,
        plugins::CREATE_PLUGIN | plugins::LIST_PLUGINS | plugins::PLUGIN_STATUS
        | plugins::INSTALL_PLUGIN | plugins::UPDATE_PLUGIN | plugins::EXPORT_PLUGIN
        | plugins::DESCRIBE_ELEMENTS => IN_PLUGIN_TOOLS,
        plugins::LIST_TEMPLATES | plugins::CREATE_TEMPLATE | plugins::USE_TEMPLATE
        | plugins::TEMPLATE_STATUS | plugins::DELETE_TEMPLATE | plugins::DESCRIBE_APP
        | plugins::EXPORT_TEMPLATE | plugins::IMPORT_TEMPLATE => IN_TEMPLATE_TOOLS,
        themes::LIST_THEMES | themes::GET_THEME | themes::CREATE_THEME
        | themes::UPDATE_THEME | themes::DELETE_THEME | themes::USE_THEME => {
            IN_THEME_TOOLS
        }
        WORKFLOW_VERDICT => IN_REVIEW_THREAD,
        WORKFLOW_CHILD_REPORT => IN_FANOUT_CHILD,
        CREATE_BOT_TOOL | CONFIGURE_BOT_MODEL | CONFIGURE_BOT_CAPABILITIES | RENAME_BOT
        | DELETE_BOT_TOOL | READ_BOT_MODEL_DEFAULT | SET_BOT_MODEL_DEFAULT_TOOL
        | CREATE_SUBBOT | CONFIGURE_SUBBOT | SET_ROLE_BINDING | LIST_ROLE_BINDINGS
        | GET_SUBBOT | LINK_BOT_PROJECT | UNLINK_BOT_PROJECT | LIST_BOT_MODELS
        | READ_BOT_SETTINGS | LIST_PRESETS | CREATE_PRESET | CONFIGURE_PRESET
        | DUPLICATE_PRESET | DELETE_PRESET | PREVIEW_PRESET_APPLY | APPLY_PRESET => {
            IN_SETTINGS_BOT
        }
        _ => return None,
    })
}

const IN_BOT_CONVERSATION: &str = "in a bot's own conversation with its person — not a thread it started, not a collaboration thread, and not a plain chat";
const IN_COLLABORATION: &str = "inside a collaboration thread, for the member whose turn it is — it is not in your own conversation's list, and that is not a missing tool; `start_collaboration` opens one from your own conversation";
const IN_BOT_OR_COLLABORATION: &str = "in a bot's own conversation, and in a collaboration thread when the question was put there";
const IN_LAUNCHED_CHAT: &str = "in a chat Crosspond launched (this server speaks for no chat to show into)";
const IN_WAITING_CHAT: &str = "in a chat whose runtime brings its agent back after background work ends";
const IN_A_THREAD: &str = "in a thread of a bot's workspace — where a task's work is done, rather than the bot's own conversation, which coordinates it";
const IN_BOT_WORKSPACE: &str = "in a bot's own conversation or a thread of its task (a plain chat holds no task)";
const IN_ANY_CHAT: &str = "in any chat Crosspond launched — one that holds no task reads it to be told where a workflow is walked; only a hand-started server speaks for no chat";
const IN_BOT_WORKSPACE_OR_REVIEW: &str = "where a task's run is read: a bot's own conversation, its task's thread, the task's review thread, or a fan-out child";
const IN_REVIEW_THREAD: &str = "in the task's review thread, which `workflow_review` opens (the thread that did the work cannot record a verdict)";
const IN_FANOUT_CHILD: &str = "in a fan-out child chat, which reports to the parent whose `workflow_fanout` started it";
const IN_SETTINGS_BOT: &str = "in the settings bot's own conversation, which alone creates and configures bots";
const IN_PLUGIN_TOOLS: &str = "when this bot's Crosspond tool profile enables the `plugins` category — Settings always has it, and `configure_bot_capabilities` turns it on for another bot";
const IN_TEMPLATE_TOOLS: &str = "when this bot's Crosspond tool profile enables the `templates` category — Settings always has it, and `configure_bot_capabilities` turns it on for another bot";
const IN_THEME_TOOLS: &str = "when this bot's Crosspond tool profile enables the `themes` category — Settings always has it, and `configure_bot_capabilities` turns it on for another bot";

/// The bot a run speaks as: the engine stamps it only for a bot's own
/// conversation, and an empty id is nobody.
fn origin_bot_id(origin: &Origin) -> Option<&str> {
    origin.bot_id.as_deref().filter(|bot| !bot.is_empty())
}

fn is_workflow_child(origin: &Origin) -> bool {
    origin
        .workflow_child
        .as_deref()
        .is_some_and(|child| !child.is_empty())
}

fn is_workflow_review(origin: &Origin) -> bool {
    origin
        .workflow_review
        .as_deref()
        .is_some_and(|run| !run.is_empty())
}

/// The settings surface's subbot tools (ADR 0046, issue #306), beside the bot
/// tools they complete: a bot that develops is a bot whose roles are bound.
fn subbot_tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: CREATE_SUBBOT,
            description: CREATE_SUBBOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "What the person will call it: one or two words (`Reviewer`, `Test Runner`). One line — line breaks are collapsed to spaces." },
                    "description": { "type": "string", "description": "When to use it, in the person's words — one sentence, one line (`Reviews a diff, never the author`). A parent bot reads it beside the name to decide where work belongs, so say what it is for, not that it exists; line breaks are collapsed to spaces." },
                    "scope": { "type": "string", "description": "`own` (default) for one bot's subbot — it answers only for that bot; `shared` for one every bot may bind, with one identity and one memory." },
                    "owner": { "type": "string", "description": "The bot an `own` subbot answers for: its id or exact name. Required for `own`." },
                    "harness": { "type": "string", "description": "The agent it runs on, when it should not run the bot's own (see list_models). Names no harness means it inherits the bot's binding." },
                    "model": { "type": "string", "description": "A model id the harness declares; requires `harness`." },
                    "reasoning": { "type": "string", "description": "An effort level the model offers; requires `harness`." },
                    "memory": { "type": "string", "description": "`off` (none, the default), `inherit` (the bot's own memory), or `own` (a memory of its own)." },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "Shared skill ids (list_shared_skills) it holds; the bot's own set is the ceiling." },
                    "mcpServers": { "type": "array", "items": { "type": "string" }, "description": "MCP server ids it may use; the bot must hold them too." },
                    "readOnly": { "type": "boolean", "description": "A reviewer that cannot write. Default false." }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: CONFIGURE_SUBBOT,
            description: CONFIGURE_SUBBOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subbot": { "type": "string", "description": "The subbot to change: its id or unique name (or the legacy `worker` alias for the bot itself, to change its threads model)." },
                    "bot": { "type": "string", "description": "For a bare `worker`: the bot whose worker it is, by id or exact name." },
                    "name": { "type": "string", "description": "A new display name: one line, line breaks collapsed to spaces." },
                    "description": { "type": "string", "description": "When to use it, one sentence and one line (line breaks are collapsed to spaces). Omit to keep the one it has." },
                    "clearDescription": { "type": "boolean", "description": "Take the description away, without touching anything else." },
                    "harness": { "type": "string", "description": "Give it a model of its own: the agent it runs on (see list_models). Omit harness, model and reasoning together to keep the one it has." },
                    "model": { "type": "string", "description": "A model id the harness declares; requires `harness`." },
                    "reasoning": { "type": "string", "description": "An effort level the model offers; requires `harness`." },
                    "inheritModel": { "type": "boolean", "description": "Hand it back to the bot's model: the bot's binding on every turn. Omit harness, model and reasoning with it." },
                    "memory": { "type": "string", "description": "`off` (none, the default), `inherit` or `own`." },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "The shared skills it holds, whole list; empty detaches all." },
                    "mcpServers": { "type": "array", "items": { "type": "string" }, "description": "The MCP servers it may use, whole list; empty detaches all." },
                    "readOnly": { "type": "boolean", "description": "Whether it may only read." }
                },
                "required": ["subbot"]
            }),
        },
        ToolDef {
            name: SET_ROLE_BINDING,
            description: SET_ROLE_BINDING_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "role": { "type": "string", "description": "The role, one word, as the workflow template names it — `implementer`, `reviewer`, …" },
                    "bot": { "type": "string", "description": "The bot this binding is for, by id or exact name. Omit for the account-level seed copied onto new bots at birth; existing bots are never re-bound by it." },
                    "subbot": { "type": "string", "description": "The subbot that fills it: its id or unique name, or `worker` (the bot itself) to clear it. Omit to keep the identity; `clearSubbot` takes it away explicitly." },
                    "harness": { "type": "string", "description": "Give the role a model: the agent it runs on (see list_models), with `model` and `reasoning`." },
                    "model": { "type": "string", "description": "A model id that agent declares; requires `harness`." },
                    "reasoning": { "type": "string", "description": "An effort level the model offers; requires `harness`." },
                    "clearSubbot": { "type": "boolean", "description": "Take the identity away without touching the model the role runs." },
                    "clearModel": { "type": "boolean", "description": "Hand the model back to the layer below (the bot's thread model) without touching who acts." }
                },
                "required": ["role"]
            }),
        },
        ToolDef {
            name: LIST_ROLE_BINDINGS,
            description: LIST_ROLE_BINDINGS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "A bot whose view to read, by id or exact name. Omit for the account-level seed bindings." }
                }
            }),
        },
        ToolDef {
            name: LIST_SUBBOTS,
            description: LIST_SUBBOTS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "A bot whose list to read, by id or name. Omitted is the caller's." }
                }
            }),
        },
        ToolDef {
            name: GET_SUBBOT,
            description: GET_SUBBOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subbot": { "type": "string", "description": "The subbot's id or unique name." },
                    "bot": { "type": "string", "description": "Qualifies a bare `worker`, or scopes the lookup to one bot by id or exact name." }
                },
                "required": ["subbot"]
            }),
        },
    ]
}

/// The settings surface's preset tools (issue #640): a recipe for a bot's
/// backend, threads setting and workflow role bindings. Creating/duplicating
/// and applying one; the preview tool exists so a person sees the difference
/// before anything changes.
fn preset_tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: LIST_PRESETS,
            description: "List saved preset recipes: id, name, description, declared backend, threads, tool profile and role bindings, and whether it is bundled with Crosspond. Read-only.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: CREATE_PRESET,
            description: "Create a preset recipe: it declares only the items you give it — the bot's main model (`backend`), its `threads` setting (`{model?}`), its optional Crosspond tool profile (`toolProfile`: `{profile?, categories?}`), and workflow role bindings (`roles`: `{role, subbotId?, model?}`). Applying it later overwrites only these declared items and leaves everything else alone.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Its display name, one line." },
                    "description": { "type": "string", "description": "One line saying what the recipe is for." },
                    "backend": { "type": "object", "description": "The bot's main model to declare: `{harness, model?, reasoning?}`. Omit to leave the bot's backend untouched when applied." },
                    "threads": { "type": "object", "description": "The bot's Threads setting to declare: `{model?: {harness, model?, reasoning?}}`. Omit to leave the bot's threads setting untouched when applied." },
                    "toolProfile": { "type": "object", "description": "The optional Crosspond tool categories to declare: `{profile?: \"default\"|\"full\", categories?: [\"plugins\"|\"templates\"|\"themes\"]}`. Omit to leave the bot's profile untouched." },
                    "roles": { "type": "array", "items": { "type": "object" }, "description": "Workflow role bindings to declare: `{role, subbotId?, model?: {harness, model?, reasoning?}}`. Roles not listed are untouched when applied." }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: CONFIGURE_PRESET,
            description: "Edit a preset: named fields change, omitted fields stay, clear flags (`clearDescription`, `clearBackend`, `clearThreads`, `clearToolProfile`) undeclare an item, and `roles` replaces the whole declared role list (empty clears it). Every preset is edited in place, including the Default one every new bot is born from (issue #1081).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "description": "The preset's id, unique id prefix or exact name." },
                    "name": { "type": "string", "description": "A new display name." },
                    "description": { "type": "string", "description": "New description; omit to keep it." },
                    "clearDescription": { "type": "boolean", "description": "Take the description away." },
                    "backend": { "type": "object", "description": "Declare/modify the main model `{harness, model?, reasoning?}`." },
                    "clearBackend": { "type": "boolean", "description": "Undeclare the main model." },
                    "threads": { "type": "object", "description": "Declare/modify the Threads setting `{model?}`." },
                    "clearThreads": { "type": "boolean", "description": "Undeclare the Threads setting." },
                    "toolProfile": { "type": "object", "description": "Declare/modify the Crosspond tool profile `{profile?, categories?}`." },
                    "clearToolProfile": { "type": "boolean", "description": "Undeclare the tool profile." },
                    "roles": { "type": "array", "items": { "type": "object" }, "description": "The whole declared role list `{role, subbotId?, model?}`; empty undeclares every role." }
                },
                "required": ["preset"]
            }),
        },
        ToolDef {
            name: DUPLICATE_PRESET,
            description: "Copy a preset into a new editable one, keeping its declared items. Use it for a second recipe from Default or another preset; every preset is edited in place (issue #1081).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "description": "The source preset: id, unique id prefix or exact name." },
                    "name": { "type": "string", "description": "Name for the copy; omitted adds ' copy'." }
                },
                "required": ["preset"]
            }),
        },
        ToolDef {
            name: DELETE_PRESET,
            description: "Delete a preset row. The Default preset cannot be deleted — it is what every new bot starts from, so edit it instead. Bots already configured by it keep their settings.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "description": "The preset to delete: id, unique id prefix or exact name." }
                },
                "required": ["preset"]
            }),
        },
        ToolDef {
            name: PREVIEW_PRESET_APPLY,
            description: "Preview applying a preset to a bot without writing anything: returns each declared item (backend, threads, toolProfile, or roles), whether it changes (`changed`/`status`), and its before/after value. Undeclared items do not appear because they will not be touched. Call this first and show the difference before apply_preset.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "description": "The preset to preview: id, unique id prefix or exact name." },
                    "bot": { "type": "string", "description": "The bot it would be applied to: id or exact name." }
                },
                "required": ["preset", "bot"]
            }),
        },
        ToolDef {
            name: APPLY_PRESET,
            description: "Apply a preset to an existing bot: overwrites exactly the items the preset declares (backend, threads, toolProfile, each named role) and leaves every undeclared item and unnamed role untouched. Preview with preview_preset_apply and show the person the difference first; all checks run before any write.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "description": "The preset to apply: id, unique id prefix or exact name." },
                    "bot": { "type": "string", "description": "The bot to apply it to: id or exact name." }
                },
                "required": ["preset", "bot"]
            }),
        },
    ]
}

fn catalog() -> Vec<ToolDef> {
    let mut tools = vec![
        ToolDef {
            name: "whoami",
            description: "Which chat and device this server speaks for, plus the engine's workspace mode. Call this first when you need to know your own chat id.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: DESCRIBE_TOOL,
            description: DESCRIBE_TOOL_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "The tool to describe, exactly as a listing or your instructions name it. Omit it for the names only." }
                }
            }),
        },
        ToolDef {
            name: "list_devices",
            description: "Devices in this workspace (the local engine's device is flagged). Chats and projects are hosted on a device. `online`: seen in the last 70 s (always true for this one); run_command reaches any online device.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: DEVICE_STATS,
            description: "One device's machine stats, asked live of that device (local when omitted): OS (name, version, kernel, architecture), CPU (model, physical and logical cores), memory (total and available bytes), storage (the volumes holding Crosspond's data and the home folder, plus every local volume: mount point, filesystem, total/available/used bytes), GPU names where the platform says them cheaply, uptime, load average (Unix), battery, and the Crosspond engine version. Any field is null when that machine can't say. Another device answers within about 5 s, or the error says it's offline (with when it was last seen) or its Crosspond is too old. Reports are cached for 5 s.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: "list_projects",
            description: "Projects: folders on specific devices. Filter by device (id or name); omit for all projects. Use ids when names or paths repeat.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: ADD_PROJECT,
            description: ADD_PROJECT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path of an existing folder on this device." },
                    "url": { "type": "string", "description": "GitHub repository URL (https://github.com/owner/repo or owner/repo) to clone/reuse and register." },
                    "bot": { "type": "string", "description": "Bot to link to the project; omit for the calling bot. Only Settings may name another bot." }
                }
            }),
        },
        ToolDef {
            name: "list_harnesses",
            description: "Agent harnesses (claude-code, codex, cursor, …) on the chosen device (local when omitted). `connected` = installed, enabled and not known to be signed out: those are the providers you can delegate to, whichever provider you are. `signedIn` is null when the login state is unknown.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: "list_models",
            description: "Models a harness offers on the chosen device (local engine when omitted). Model ids are harness-specific strings; pass one to create_chat.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "harness": { "type": "string", "description": "Harness id, e.g. claude-code or codex." },
                    "device": device_schema()
                },
                "required": ["harness"]
            }),
        },
        ToolDef {
            name: "list_chats",
            description: "Chats with project, device, harness/model, sidebar status, and last activity. Status is working, waiting (its turn ended into waiting on work that wakes it: waitingOn says what), awaitingInput (needs input), completed (unseen result), errored, or idle. statusStale marks expired live reports; terminalActivity explains OSC 7501 reports. sessionStatus is native execution state. Newest activity first.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Only chats in this project (id, path, or name)." },
                    "device": { "type": "string", "description": "Only chats hosted on this device (id or name)." },
                    "include_archived": { "type": "boolean", "default": false },
                    "parent": { "type": "string", "description": "Only chats created by this chat (id, prefix, or title) — e.g. your own id to list the chats you spawned." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 }
                }
            }),
        },
        ToolDef {
            name: "get_chat",
            description: "One chat's metadata, live status, and any question its agent is currently blocked on.",
            input_schema: chat_key_schema(json!({})),
        },
        ToolDef {
            name: "create_chat",
            description: "Create a child of your chat to delegate work to (kind subagent, the default when you speak from a chat or pass parent: listed under that chat's Subagents and in its transcript's subagent block), a side chat (kind side: only when the person should treat it as a side conversation of their own), or a standalone session (kind chat, no parent). In a bot's own conversation this is not how heavy work is handed off: use `create_thread`, because only a thread has a row and wakes the bot with a `[result for …]` turn; a child chat made here reports nothing. Any connected provider works (see list_harnesses), whichever provider you run on. Delegation is one level deep: a chat that has a parent cannot create chats. With cloud, the chat runs on a Cloud machine of its own (any built-in agent), from a Cloud chat or a project with a GitHub repository. Select a project and/or device; catalogs are validated on that host. Optionally send a first prompt and wait for the reply. For parallel delegation use create_chats, or launch with wait=false and wait only after all chats have started.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["subagent", "side", "chat"], "description": "subagent (default with a parent or origin chat): delegated work, listed under the parent's Subagents. side: a side conversation for the person, needs a parent or origin. chat: standalone, no parent allowed. Omitted: subagent with a parent/origin, chat otherwise." },
                    "project": { "type": "string", "description": "Project id, path, or name. Belongs to a specific device; when device is supplied, search only there. Optional." },
                    "device": { "type": "string", "description": "Host device (id or name). With project, it must own that project. Without either, use the local engine." },
                    "parent": { "type": "string", "description": "Parent chat to record (id, prefix, or title). Defaults to the chat you are speaking from." },
                    "harness": { "type": "string", "description": "Harness id (see list_harnesses with the chosen device). Prefers a connected provider, claude-code first." },
                    "model": { "type": "string", "description": "Model id from list_models on the chosen device. Omit for the harness default." },
                    "reasoning": { "type": "string", "description": "Reasoning level the model supports (e.g. low, medium, high, max)." },
                    "sandbox": { "type": "string", "enum": ["read-only", "workspace-write", "danger-full-access"], "default": "workspace-write", "description": "Never wider than the sandbox of the chat you are speaking from: more is lowered to it (accessCapped)." },
                    "access": { "type": "string", "enum": ["supervised", "auto-accept-edits", "auto", "full-access"], "description": "What the agent may do without asking: supervised asks before commands and file changes, auto-accept-edits applies edits and asks before the rest, auto lets the agent's own reviewer (Claude Code's auto mode, Codex's auto-review) approve safe actions and ask about the rest, full-access asks nothing. Questions go to the person in the chat. Must be one of the harness's accessModes (list_harnesses). Defaults to the access of the chat you are speaking from, and never exceeds it: more is lowered to it (the reply's accessCapped says so)." },
                    "plan": { "type": "boolean", "default": false, "description": "Plan mode: explore and propose a plan before changing anything. Only for harnesses with supportsPlan." },
                    "title": { "type": "string", "description": "Sidebar title. Otherwise the engine titles it from the first exchange." },
                    "branch": { "type": "string", "description": "Branch label to record on the chat." },
                    "cwd": { "type": "string", "description": "Working directory override (an existing worktree path). Defaults to the project folder." },
                    "cloud": { "type": "boolean", "default": false, "description": "Run on a Cloud machine of its own (cloning the project's GitHub repository) instead of the project's device. From a Cloud chat, the child clones the same repository; without cloud it shares this machine, unless device or project names another of the person's devices." },
                    "prompt": { "type": "string", "description": "First message to send right away." },
                    "wait": { "type": "boolean", "default": false, "description": "With prompt: block until the first turn finishes and return the reply." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECS, "default": DEFAULT_WAIT_SECS, "description": "Seconds a wait blocks (a poll, not a session)." }
                }
            }),
        },
        ToolDef {
            name: "read_chat",
            description: "Read a chat's transcript as plain messages (newest window by default). Tool calls are summarized one per line.",
            input_schema: chat_key_schema(json!({
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 40, "description": "How many messages, counted from the newest." },
                "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Skip this many newest messages (paging backwards)." },
                "include_reasoning": { "type": "boolean", "default": false },
                "include_tools": { "type": "boolean", "default": true }
            })),
        },
        ToolDef {
            name: "send_message",
            description: "Send a message to a chat. Messages are attributed to your chat. mode 'auto' starts a turn when the chat is idle, steers a running turn through its live mailbox (at the next supported input boundary without interrupting the agent). Use mode 'queue' only to explicitly hold a message for later. With wait=true, blocks until the turn finishes and returns the assistant's reply. For parallel work use send_messages, or send to all chats with wait=false before waiting.",
            input_schema: chat_key_schema(json!({
                "text": { "type": "string" },
                "mode": { "type": "string", "enum": ["auto", "run", "steer", "queue"], "default": "auto" },
                "notice": { "type": "boolean", "default": false, "description": "A one-way note: no reply is asked for, and it does not reopen a settled thread. Use it for an acknowledgement; don't acknowledge a thread's result with an ordinary message." },
                "wait": { "type": "boolean", "default": false },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECS, "default": DEFAULT_WAIT_SECS, "description": "Seconds a wait blocks (a poll, not a session)." }
            })),
        },
        ToolDef {
            name: "wait_for_turn",
            description: "Block until a chat's turn settles: completed, awaitingInput, interrupted, errored, or timedOut. Keep it short (default 90 s): it is a poll, and ending your turn is how a thread tells you its result. Native pendingInput can be answered with respond_to_input; terminalActivity input must be handled in its terminal. Stale/offline activity is not completion. Returns assistant replies when available.",
            input_schema: chat_key_schema(json!({
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECS, "default": DEFAULT_WAIT_SECS, "description": "Seconds to wait (a poll)." }
            })),
        },
        ToolDef {
            name: "interrupt_chat",
            description: "Stop the chat's running turn.",
            input_schema: chat_key_schema(json!({})),
        },
        ToolDef {
            name: "respond_to_input",
            description: "Answer a question the chat's agent is blocked on (see get_chat / wait_for_turn pendingInput). Labels are the option strings, or free text for open questions.",
            input_schema: chat_key_schema(json!({
                "request_id": { "type": "string", "description": "The pending request id. Defaults to the chat's current pending question." },
                "answers": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question_id": { "type": "string" },
                            "labels": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["question_id", "labels"]
                    }
                }
            })),
        },
        ToolDef {
            name: LIST_BOTS,
            description: LIST_BOTS_DESCRIPTION,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: MESSAGE_BOT,
            description: MESSAGE_BOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot to write to: its id, a unique id prefix, or its exact name." },
                    "name": { "type": "string", "description": "The bot's exact name, when its id is unknown (refused if two bots share it)." },
                    "chat": { "type": "string", "description": "Which of that bot's chats this lands in: its id, a unique id prefix, or its exact title. A one-to-one delegation works in the target's chat — name it once, reuse it; a new id makes that chat. Omitted: the pair's chat, else the one chat it has." },
                    "text": { "type": "string", "description": "What to say, in your own words." },
                    "reply": { "type": "boolean", "default": false, "description": "Set when this answers a `[message from …]` you were woken with: the other bot reads it as your reply, and its answer can come back to you." },
                    "expects_reply": { "type": "boolean", "default": false, "description": "Set when this asks for an answer. The wait becomes a durable row (the person sees `waiting for Bo · 12m`), the recipient's turn says how to answer or decline it, and a quiet wait is raised back to you as an `[owed]` turn." },
                    "expectation_id": { "type": "string", "description": "With `reply: true`: the id from a `[reply requested: …]` block, or from `reply_expectations`. Closes exactly that wait; without it a reply closes the one open wait between you two, if there is exactly one." }
                },
                "required": ["text"]
            }),
        },
        ToolDef {
            name: START_COLLABORATION,
            description: START_COLLABORATION_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "What the thread is about, as the person would title it (it names the chat in their thread list)." },
                    "brief": { "type": "string", "description": "The work, in one paragraph: what you are asking and what a good outcome looks like. The members read this first." },
                    "members": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "bot": { "type": "string", "description": "The bot to invite: its id, a unique id prefix, or its exact name." },
                                "botId": { "type": "string", "description": "The bot's id, when `bot` is not used." },
                                "name": { "type": "string", "description": "The bot's exact name, when its id is unknown." }
                            }
                        },
                        "description": "The bots to invite (not you: you host the thread)."
                    },
                    "outcomeMode": {
                        "type": "string",
                        "enum": ["input", "passthrough"],
                        "default": "input",
                        "description": "What the outcome is for. `input` (the default): closing wakes you with the thread's last words to integrate and report yourself. `passthrough`: the outcome IS the answer — a pure delegation, where the other bot owns the question — so closing posts your last words to the person in this conversation, attributed to the thread, and no turn of yours follows."
                    }
                },
                "required": ["title", "members"]
            }),
        },
        ToolDef {
            name: COLLABORATION_SAY,
            description: COLLABORATION_SAY_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "The member this turn is for: its id, a unique id prefix, or its exact name." },
                    "text": { "type": "string", "description": "Optional, and normally left out: what you say is your turn's final message. A short addressed note to go with the hand-off, for the rare case that needs one." },
                    "expects_reply": { "type": "boolean", "default": false, "description": "Set when this turn asks that member for an answer: the wait becomes a durable row (the person sees `waiting for Pond · 12m`), its turn says how to answer or decline, and a quiet wait is raised back to you as an `[owed]` turn." },
                    "reply": { "type": "boolean", "default": false, "description": "Set when this turn answers a `[reply requested: …]` from the member you address: it closes that wait once, and the asker reads it here in the thread." },
                    "expectation_id": { "type": "string", "description": "With `reply: true`: the id from the `[reply requested: …]` block. Without it the answer closes the one open wait that member has on you in this thread." },
                    "collaboration_id": { "type": "string", "description": "The thread, when you are not calling from the shared chat itself." }
                },
                "required": ["to"]
            }),
        },
        ToolDef {
            name: COLLABORATION_DECLINE,
            description: COLLABORATION_DECLINE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "Why you will not join; the host reads it." },
                    "collaboration_id": { "type": "string", "description": "The thread, when you are not calling from the shared chat itself." }
                }
            }),
        },
        ToolDef {
            name: COLLABORATION_CLOSE,
            description: COLLABORATION_CLOSE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "How it ended, in your words: carried to your own conversation with the outcome." },
                    "collaboration_id": { "type": "string", "description": "The thread, when you are not calling from the shared chat itself (only its host may close it)." }
                }
            }),
        },
        ToolDef {
            name: COLLABORATIONS,
            description: COLLABORATIONS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "open_only": { "type": "boolean", "default": true, "description": "Only threads still taking turns." },
                    "bot_id": { "type": "string", "description": "Only threads this bot is a member of (defaults to none: every thread here)." }
                }
            }),
        },
        ToolDef {
            name: REPLY_EXPECTATIONS,
            description: REPLY_EXPECTATIONS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "include_closed": { "type": "boolean", "default": false, "description": "Include waits that already ended, with how each ended (answered, declined, cancelled, undeliverable)." },
                    "limit": { "type": "integer", "description": "How many rows to return, newest first (default 50)." }
                }
            }),
        },
        ToolDef {
            name: DECLINE_REPLY,
            description: DECLINE_REPLY_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "expectation_id": { "type": "string", "description": "The id from the `[reply requested: …]` block of the question you were asked." },
                    "reason": { "type": "string", "description": "Why you will not answer, in your own words: the asking bot reads it." }
                },
                "required": ["expectation_id"]
            }),
        },
        ToolDef {
            name: CANCEL_REPLY,
            description: CANCEL_REPLY_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "expectation_id": { "type": "string", "description": "The wait's id: pass it whole, or a unique prefix (reply_expectations shows them all)." }
                },
                "required": ["expectation_id"]
            }),
        },
        ToolDef {
            name: "archive_chat",
            description: "Archive a chat (hide it from the active sidebar list); pass archived=false to restore. Use it to tidy up chats you created.",
            input_schema: chat_key_schema(json!({
                "archived": { "type": "boolean", "default": true }
            })),
        },
        ToolDef {
            name: MEMORY_SEARCH,
            description: MEMORY_SEARCH_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for in your memory topics; quoted phrases match as a phrase." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "How many passages to return (default 10)." }
                },
                "required": ["query"]
            }),
        },
        ToolDef {
            name: AUTOMATION,
            description: AUTOMATION_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "list", "pause", "resume", "delete"],
                        "description": "What to do: `create` a standing wiring, `list` yours, `pause`/`resume` one, or `delete` one."
                    },
                    "automation": { "type": "string", "description": "For pause/resume/delete: the automation's id, a unique id prefix, or its exact name (see the `automations` tool)." },
                    "name": { "type": "string", "description": "For create: what the person will see it called (`morning report`, `dentist reminder`)." },
                    "prompt": { "type": "string", "description": "For create: the goal for your future self when it fires — what to do and how you will know it is done. Your future self has none of this conversation, so link state rather than describing it, and write a goal, not a list of tool calls." },
                    "kind": { "type": "string", "enum": ["once", "recurring", "event"], "description": "For create: `once` (a reminder at one moment), `recurring` (a cron schedule), `event` (something outside happening). Defaults to whichever of `cron`/`source` was given, else `once`." },
                    "at": { "type": "string", "description": "For once: when. RFC 3339 (`2026-12-01T08:00:00+09:00`) or a date and time (`2026-12-01 08:00`, `tomorrow at 8:00`) read in `timezone` (UTC if none)." },
                    "timezone": { "type": "string", "description": "An IANA zone (`Asia/Tokyo`). Set it whenever the person gave a local time: an automation fires at the hour they meant, across clock changes." },
                    "cron": { "type": "string", "description": "For recurring: five fields, minute first — `0 7 * * *` is every day at 07:00, `*/30 * * * *` every half hour, `0 9 * * MON` Mondays at 09:00." },
                    "source": { "type": "string", "description": "For event: which intake this listens on (`mail`, `ci`)." },
                    "filters": { "type": "array", "description": "For event: declarative filters, all of which must match. Each is `{ field, is }` or `{ field, contains }`.", "items": { "type": "object", "properties": { "field": { "type": "string" }, "is": { "type": "string" }, "contains": { "type": "string" } }, "required": ["field"] } },
                    "whenMissed": { "type": "string", "enum": ["skip", "catchUp"], "description": "What to do about a slot the engine was off for, past 15 minutes late: `catchUp` fires once and tells you what the last successful run covered (the default for one-shot reminders, which should not be silently lost); `skip` lets it go (the default for periodic reports)." },
                    "thread": { "type": "string", "enum": ["child", "main"], "description": "Where the run works: `child` (default) starts a thread of your own and its result comes back as a `[result for …]` turn; `main` wakes this conversation, for a run that needs its context." },
                    "keepRunning": { "type": "boolean", "description": "Fire even while the person has not written for three days (automations are held then, so a bot does not talk to an empty room)." }
                },
                "required": ["action"]
            }),
        },
        ToolDef {
            name: AUTOMATIONS,
            description: AUTOMATIONS_DESCRIPTION,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: AUTOMATION_RUNS,
            description: AUTOMATION_RUNS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "automation": { "type": "string", "description": "The automation's id, a unique id prefix, or its exact name." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "How many runs to return (default 10), newest first." }
                },
                "required": ["automation"]
            }),
        },
        ToolDef {
            name: COMMITMENT,
            description: COMMITMENT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "update", "close"],
                        "description": "What to do: `create` an obligation with no automation, thread or task to carry it; `update` an open one; `close` it with a resolution."
                    },
                    "commitment": { "type": "string", "description": "For update/close: the commitment's id, a unique id prefix, or its exact title (see `commitments`)." },
                    "title": { "type": "string", "description": "For create: what is owed, in one line (`the vendor's reply on the invoice`)." },
                    "description": { "type": "string", "description": "For create/update: the detail your future self needs — what done looks like, and what it waits on." },
                    "checkAt": { "type": "string", "description": "For create/update: when the watchdog should look next, RFC 3339 (`2026-12-01T08:00:00Z`). Not a time you hope it is done — the next moment it is worth checking. Default: an hour after creation." },
                    "status": { "type": "string", "enum": ["pending", "inProgress", "waitingUser"], "description": "For update: `inProgress` while you work on it, `waitingUser` when you cannot move without the person. Closing is `close`, not a status." },
                    "resolution": { "type": "string", "enum": ["done", "cancelled", "superseded"], "description": "For close: `done` (you did it), `cancelled` (it will not happen), `superseded` (an automation, thread, task or decision carries it now)." },
                    "note": { "type": "string", "description": "For close: why, in one line — kept as the audit trail with the resolution." },
                    "refs": { "type": "array", "description": "Typed dependencies, so the engine can read them: `{\"kind\":\"thread\",\"threadId\":…,\"chatId\":…}`, `{\"kind\":\"automation\",\"automationId\":…}`, `{\"kind\":\"task\",\"taskId\":…}`, `{\"kind\":\"chat\",\"chatId\":…}`, `{\"kind\":\"turn\",\"chatId\":…,\"turnId\":…}`, `{\"kind\":\"message\",\"chatId\":…,\"messageId\":…}`, `{\"kind\":\"external\",\"source\":…,\"reference\":…}`.", "items": { "type": "object" } },
                    "sourceChatId": { "type": "string", "description": "Where it was raised, when that is not this conversation." },
                    "sourceThreadId": { "type": "string", "description": "The thread it was raised in, when that is not a chat." }
                },
                "required": ["action"]
            }),
        },
        ToolDef {
            name: COMMITMENTS,
            description: COMMITMENTS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "inProgress", "waitingUser", "done", "cancelled"], "description": "Only rows in this state." },
                    "includeClosed": { "type": "boolean", "description": "Include rows already closed (done/cancelled), newest check first." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "How many rows to return (default 50)." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_STATE,
            description: WORKFLOW_STATE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["get", "start"], "description": "`get` (default): the stage this task is in, its loop counts and its frozen criteria. `start`: open a run — the engine writes it at the workflow's entry stage and freezes the criteria you pass." },
                    "workflow": { "type": "string", "description": "For start: the workflow id — `development` (implement → review → fix loop → merge-proposal → merge → done) when omitted, or one this bot offers (see `workflow_templates`). It is copied into the run, so a later edit to its YAML does not move this run." },
                    "path": { "type": "string", "description": "For start: the named route the run walks (`feature`, `tiny`, `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`, `prototype`, `spec`, `eval`, `visual-parity`: see `workflow_templates` → `paths`). It starts where the route starts; undeclared is refused by name." },
                    "start": { "type": "string", "description": "For start: the start node the starter names directly (`implement`, `reproduce`, `observe`, …): the stage the run begins in. Omitted is the path's entry or the template's own entry; undeclared is refused by name." },
                    "criteria": { "type": "array", "items": { "type": "string" }, "description": "For start: the task's acceptance criteria as the person stated them, one item each. They are frozen with the run and never rewritten." },
                    "task": { "type": "string", "description": "For start: a task name of your own. Omit it and the task is this chat." },
                    "note": { "type": "string", "description": "For start: one line about why the work starts now." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_ADVANCE,
            description: WORKFLOW_ADVANCE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "stage": { "type": "string", "description": "The stage it moves to: one the workflow declares (see `workflow_state` → `nextStages`, or `workflow_skill`). Omitted when `deposit` names the destination of the current judged gate." },
                    "deposit": { "type": "string", "description": "The destination to deposit with the engine for the current judged gate: the reviewer never sees it; its OK moves the run here, its NG returns the work to you with its notes. A deposit alone moves nothing." },
                    "edge": { "type": "string", "description": "The loop edge the move crosses (`review-fix`, `fix-review`, …): this is what the machine counts, so a fix round survives a restart. Omit it for a straight move." },
                    "note": { "type": "string", "description": "One line about why it moved — what was done, what the review found. Kept in the run's history." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_CRITERIA,
            description: WORKFLOW_CRITERIA_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "set"], "description": "`read` (default): the criteria this run froze. `set`: freeze them now, when the run started without any — accepted once." },
                    "criteria": { "type": "array", "items": { "type": "string" }, "description": "For set: what makes this task done, one item each." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_SKILL,
            description: WORKFLOW_SKILL_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workflow": { "type": "string", "description": "The workflow's id (`development` when omitted). See `workflow_templates` for what this bot offers." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_TEMPLATES,
            description: WORKFLOW_TEMPLATES_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "chatId": { "type": "string", "description": "Whose templates to list. Leave it out: an agent caller always answers for its own chat's bot." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_ARTIFACT,
            description: WORKFLOW_ARTIFACT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "The deliverable the stage declares: `implementation-report` while implementing, `fix-report` while fixing (see `workflow_state` → `contract.produces`)." },
                    "content": { "type": "string", "description": "The deliverable itself — the whole report, the proposal, the evidence, with links to the branch, diff and test run." },
                    "summary": { "type": "string", "description": "One line about what it covers, for a reader choosing what to read in full." }
                },
                "required": ["name", "content"]
            }),
        },
        ToolDef {
            name: WORKFLOW_MERGE,
            description: WORKFLOW_MERGE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "The merged change request URL (https, in this run's repository); omit for local-ff." },
                    "headOid": { "type": "string", "description": "The commit you merged; when given it must match the checkout HEAD." },
                    "method": { "type": "string", "description": "A short line naming the forge CLI/method used." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_REVIEW,
            description: WORKFLOW_REVIEW_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subbot": { "type": "string", "description": "The subbot that reviews, by id, a unique id prefix, or its name (`list_subbots`). Omitted resolves the role: a subbot named `reviewer`, and this bot's `worker` when it has none." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_VERDICT,
            description: WORKFLOW_VERDICT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "verdict": { "type": "string", "enum": ["advance", "loopBack", "escalate"], "description": "`advance`: the stage is complete. `loopBack`: it needs another round. `escalate`: it cannot be judged here, or the person has to decide." },
                    "outcome": { "type": "string", "description": "A name the stage declares (`contract.outcomes`, e.g. `no-change`); the template routes it to its next step. Undeclared is refused by name." },
                    "reason": { "type": "string", "description": "What you checked and what you found, in your words — the judgment a person reads afterwards." },
                    "inputs": { "type": "array", "items": { "type": "string" }, "description": "The deliverable names this verdict rests on." },
                    "scores": { "type": "array", "description": "The rubric: one row per acceptance criterion you judged, so what was scored is in the ledger rather than only in `reason`.", "items": { "type": "object", "properties": { "criterion": { "type": "string", "description": "The acceptance criterion this row scores." }, "pass": { "type": "boolean", "description": "Pass or fail, for a criterion that is a condition." }, "score": { "type": "integer", "description": "A grade from 0 to 100, for a rubric that scores rather than passes." }, "note": { "type": "string", "description": "What you found for this criterion." } }, "required": ["criterion"] } }
                },
                "required": ["verdict", "reason"]
            }),
        },
        ToolDef {
            name: WORKFLOW_FANOUT,
            description: WORKFLOW_FANOUT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "join", "record", "abandon"], "description": "`start` (default): build the children and send them their briefs. `join`: collect them once they have reported. `record`: write down that one child failed or was cancelled, for a child that cannot report for itself. `abandon`: give up on the rest on the record, with a reason." },
                    "children": { "type": "array", "description": "For start: two or more independent children, each with its own `label` (how the join names it) and `brief` (what it is to do, self-contained — it sees none of the others' work).", "items": { "type": "object", "properties": { "label": { "type": "string", "description": "Unique within the fan-out, e.g. `verifier-a`." }, "brief": { "type": "string", "description": "The one thing this child does, self-contained." }, "readOnly": { "type": "boolean", "description": "Default true: a read-only child cannot edit what it checks. `false` lets it edit within this chat's sandbox — for parallel implementation, not for review." }, "cwd": { "type": "string", "description": "The checkout this child runs in, e.g. a worktree you made for it with `git worktree add`. Omitted: this chat's cwd, as before." } }, "required": ["label", "brief"] } },
                    "join": { "type": "string", "enum": ["all", "any", "quorum"], "description": "For start: how the children must end for the stage to move. `all` (default): every child succeeded. `any`: one success is enough. `quorum`: `quorum` successes are." },
                    "quorum": { "type": "integer", "description": "For start with `join: \"quorum\"`: how many children must succeed." },
                    "child": { "type": "string", "description": "For record: the child whose outcome this is — its label (as `workflow_state` → `fanout` lists it), its id or its chat." },
                    "outcome": { "type": "string", "enum": ["failed", "cancelled"], "description": "For record: `failed` (it could not do the work) or `cancelled` (it stopped). `succeeded` is the child's own report, never the parent's." },
                    "reason": { "type": "string", "description": "For record and abandon: why. For record it is required — what stopped the child, in your words." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_WAIT,
            description: WORKFLOW_WAIT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "status", "cancel"], "description": "`status` (default): read the open wait(s) and watcher cache. `start`: declare a wait. `cancel`: disarm it with a reason." },
                    "kind": { "type": "string", "enum": ["changeRequestCi", "changeRequestState", "at", "event", "manual"], "description": "For start: what condition the engine watches. `ci` is an alias for `changeRequestCi`." },
                    "reason": { "type": "string", "description": "For start/cancel: why the run is parking, or why the wait is disarmed." },
                    "expect": { "type": "string", "description": "For start: the named outcome (`ci-passed`, `ci-terminal`, `ci-failed`, `merged`, `closed`, `due`, `event`, `manual`)." },
                    "branch": { "type": "string", "description": "For change-request kinds: the branch whose change request to watch." },
                    "url": { "type": "string", "description": "For change-request kinds: the request URL, when known." },
                    "headOid": { "type": "string", "description": "For CI kinds: the head commit to pin; defaults to the run checkout's HEAD." },
                    "source": { "type": "string", "description": "For event: the intake source to match (`ci`, `deploy`, …)." },
                    "filters": { "type": "array", "description": "For event: declarative filters, all of which must match.", "items": { "type": "object", "properties": { "field": { "type": "string" }, "is": { "type": "string" }, "contains": { "type": "string" } }, "required": ["field"] } },
                    "at": { "type": "string", "description": "For at: the RFC 3339 instant that is due." },
                    "expiresInSecs": { "type": "integer", "minimum": 1, "maximum": 86400, "description": "How long before the wait times out (default 7200, max 86400)." },
                    "wait": { "type": "string", "description": "For status/cancel: a specific wait id or prefix; omitted reads the open wait and cancel clears all open waits." }
                }
            }),
        },
        ToolDef {
            name: WORKFLOW_CHILD_REPORT,
            description: WORKFLOW_CHILD_REPORT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "outcome": { "type": "string", "enum": ["succeeded", "failed", "cancelled"], "description": "`succeeded`: you produced the work. `failed`: you could not. `cancelled`: you stopped on instruction." },
                    "status": { "type": "string", "enum": ["pass", "issues", "blocked"], "description": "The structured verdict on your work: `pass` (nothing outstanding), `issues` (you found things the parent has to read) or `blocked` (you could not finish)." },
                    "findings": { "type": "array", "items": { "type": "string" }, "description": "What you found, one item each — the parent joins these without re-reading your prose." },
                    "reason": { "type": "string", "description": "What you did, or what stopped you. Required unless you succeeded." },
                    "content": { "type": "string", "description": "What you produced: the work itself, written to the parent run's directory." }
                },
                "required": ["outcome"]
            }),
        },
        ToolDef {
            name: "create_thread",
            description: CREATE_THREAD_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "brief": { "type": "string", "description": "The whole task, one paragraph: what to achieve and how you will know it is done. Link existing state instead of copying it." },
                    "title": { "type": "string", "description": "What the thread is called in this conversation's strip. Otherwise its brief's first line." },
                    "project": { "type": "string", "description": "One of your linked projects (its id, or its name as your prompt lists it): the thread then works in that checkout instead of your home. Code work belongs in a checkout; leave it out to work here." },
                    "worktree": { "type": "string", "description": "An existing worktree of that project to work in, instead of cutting a fresh `zeron/<name>` one: the `cwd` a chat on the same work reported (`get_chat`) — so a follow-up continues on the branch that exists. The engine verifies it against the repository's own worktree list, and refuses a path that is not one of that project's worktrees. Leave it out to cut a fresh worktree; continuing small follow-ups in the thread that did the work (`send_message`) is usually better than a new thread at all." },
                    "device": { "type": "string", "description": "One of your person's other computers (`list_devices`, its id or name), when the work has to happen on that machine — the files are there, or the checkout is. The thread then runs there (its own worktree is made there) and its result still comes back here. Leave it out to run on this device. A device that is offline, a phone or a Cloud machine is refused now, not queued." },
                    "subbot": { "type": "string", "description": "The identity this thread runs as: a named subbot (its id or name) — your own or a shared one. Leave it out (or name the legacy `worker`) to run as the bot itself. A subbot has its own model configuration, memory and folder, and is never wider than you: an unknown subbot, one that is retired, another bot's own, and one whose home is on another device are each refused by name. A subbot decides what it runs." }
                },
                "required": ["brief"]
            }),
        },
        ToolDef {
            name: START_TASK,
            description: START_TASK_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "What this unit of work is, in one line: the header the person sees in their list." },
                    "brief": { "type": "string", "description": "The whole task for the thread, one paragraph: what to achieve and how it will know it is done. Link state instead of copying it." },
                    "workflow": { "type": "string", "description": "`development` to walk a procedure (implement → review → fix loop → merge-proposal → merge → done), or an id this bot offers (`workflow_templates`) — the template is copied into the task's run. Omit it for a plain task with no stages." },
                    "path": { "type": "string", "description": "The named route the run walks (`feature`, `tiny`, `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`, `prototype`, `spec`, `eval`, `visual-parity`: `workflow_templates` → `paths`). It starts where the route starts; an undeclared name is refused." },
                    "start": { "type": "string", "description": "The start node the starter names directly (`implement`, `reproduce`, `observe`, …): the stage the run begins in. Omitted is the path's entry or the template's own entry; an undeclared name is refused by name." },
                    "criteria": { "type": "array", "items": { "type": "string" }, "description": "The acceptance criteria as the person stated them, one item each. Required with a workflow: the engine freezes them with the task and never rewrites them." },
                    "issue": { "type": "string", "description": "The GitHub issue this task works on: its URL (`https://github.com/owner/repo/issues/N`) or `owner/repo#N`. A workflow's `publish-issue` fills it when omitted." },
                    "project": { "type": "string", "description": "One of your linked projects (its id, or its name as your prompt lists it): the task's thread works in that checkout instead of your home." },
                    "worktree": { "type": "string", "description": "An existing worktree of that project to work in, instead of cutting a fresh `zeron/<name>` one: the `cwd` the earlier thread on this work reported (`get_chat`), so the task continues on the branch that exists. Verified against the repository's own worktree list and refused by name otherwise." },
                },
                "required": ["title", "brief"]
            }),
        },
        ToolDef {
            name: TASKS,
            description: TASKS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "One task: its id, a unique id prefix, or its exact title. Omit for all of them." },
                    "open": { "type": "boolean", "description": "Only the tasks still owed (not closed as done or cancelled)." }
                }
            }),
        },
        ToolDef {
            name: UPDATE_TASK,
            description: UPDATE_TASK_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "The task: its id, a unique id prefix, or its exact title." },
                    "status": { "type": "string", "enum": ["open", "inProgress", "waitingUser", "done", "cancelled"], "description": "Where it stands now. `done` and `cancelled` close it and keep its threads." },
                    "issue": { "type": "string", "description": "Link the task to a GitHub issue (its URL or `owner/repo#N`), or an empty string to clear the link. Omit to leave it unchanged." }
                },
                "required": ["task"]
            }),
        },
        ToolDef {
            name: NEW_BOT_CONVERSATION,
            description: NEW_BOT_CONVERSATION_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Its name; omitted, the engine names it." },
                    "chatId": { "type": "string", "description": "Its id: a retry returns this chat." }
                }
            }),
        },
        ToolDef {
            name: CREATE_BOT_TOOL,
            description: CREATE_BOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "What the person will call it: one or two words, as they said it." },
                    "purpose": { "type": "string", "description": "What the bot is for, in the person's words. This becomes the new bot's instructions (`BOTS.md`), so write it as an instruction to that bot. Omit it only when the person gave none." },
                    "harness": { "type": "string", "description": "The agent it runs on (see list_models / list_harnesses), e.g. claude-code or codex. Omit it to take the Default preset's backend (or the shared bot default)." },
                    "preset": { "type": "string", "description": "A preset (list_presets) to apply instead of Default at birth: all its declared items apply to the new bot." },
                    "model": { "type": "string", "description": "A model id that harness declares, when the person named one or the work clearly requires one — never guess an id. Omit it and the bot pins no model: a new bot copies the device's shared bot default (see read_bot_model_default) into its own binding at creation, and afterwards the harness's own default applies." },
                    "reasoning": { "type": "string", "description": "An effort level the model offers. Omit it to pin no effort: the shared bot default's effort is copied in at creation, or the harness's own applies afterwards." },
                    "projects": { "type": "array", "items": { "type": "string" }, "description": "Projects its threads may work in: ids (list_projects), a folder's absolute path, or a GitHub repository URL (https://github.com/owner/repo or owner/repo), which is registered/cloned and linked in the same breath (see add_project). Omit for a bot that works in its home." },
                    "deviceId": { "type": "string", "description": "The engine that should own the new bot. Bot creation over MCP is local-only: omit it, or name this engine's own device; a bot owned by another computer is created there." }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: READ_BOT_MODEL_DEFAULT,
            description: READ_BOT_MODEL_DEFAULT_DESCRIPTION,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: LIST_BOT_MODELS,
            description: LIST_BOT_MODELS_DESCRIPTION,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: READ_BOT_SETTINGS,
            description: READ_BOT_SETTINGS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot's id, prefix or exact name; omitted is Settings itself." },
                    "includeAvailable": { "type": "boolean", "description": "Default false (light read); true also lists the device's shared skills and MCP servers." }
                }
            }),
        },
        ToolDef {
            name: LINK_BOT_PROJECT,
            description: LINK_BOT_PROJECT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot to link, by id or exact name." },
                    "project": { "type": "string", "description": "Project id, unique id prefix, or exact name (`list_projects`)." },
                    "role": { "type": "string", "description": "What the bot is to this project, one short line; omit to clear the role." }
                },
                "required": ["bot", "project"]
            }),
        },
        ToolDef {
            name: UNLINK_BOT_PROJECT,
            description: UNLINK_BOT_PROJECT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot to unlink, by id or exact name." },
                    "project": { "type": "string", "description": "Project id, unique id prefix, or exact name." }
                },
                "required": ["bot", "project"]
            }),
        },
        ToolDef {
            name: SET_BOT_MODEL_DEFAULT_TOOL,
            description: SET_BOT_MODEL_DEFAULT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "harness": { "type": "string", "description": "The agent every unpinned bot runs on (see list_models). Required unless `clear` is true." },
                    "model": { "type": "string", "description": "A model id that harness declares; omit/empty to pin a harness with no model. Never guess an id." },
                    "reasoning": { "type": "string", "description": "An effort level that harness/model declares." },
                    "clear": { "type": "boolean", "description": "Remove the shared default entirely (no backend). Refused together with harness/model/reasoning." }
                }
            }),
        },
        ToolDef {
            name: CONFIGURE_BOT_MODEL,
            description: CONFIGURE_BOT_MODEL_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot's id, a unique id prefix, or its exact name. Omit it for yourself (the settings bot)." },
                    "harness": { "type": "string", "description": "The agent it should run on. Omit it to read the current binding and change nothing." },
                    "model": { "type": "string", "description": "A model id that harness declares; omit it to pin no model, so a bot at birth takes the device's shared bot default (see read_bot_model_default) and later its harness's own default applies." },
                    "reasoning": { "type": "string", "description": "An effort level the model offers." },
                    "includeAvailable": { "type": "boolean", "description": "Default true; false leaves the device-wide skill and MCP server listings out of the read reply." }
                }
            }),
        },
        ToolDef {
            name: CONFIGURE_BOT_CAPABILITIES,
            description: CONFIGURE_BOT_CAPABILITIES_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot's id, a unique id prefix, or its exact name. Omit it for yourself (the settings bot)." },
                    "skills": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The shared skill library ids (list_shared_skills) this bot may use — the whole set, not an addition. Omit it to leave the skills alone; pass an empty list to detach every shared skill."
                    },
                    "mcpServers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The MCP server ids (list_mcp_servers) this bot may use — the whole set. Omit it to leave the servers alone; pass an empty list to detach every one."
                    },
                    "toolProfile": {
                        "type": ["string", "object"],
                        "description": "`default` (core tools only), `full` (also the 21 plugin/template/theme tools), or `{profile?, categories?}`. Omit to leave unchanged."
                    },
                    "toolCategories": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["plugins", "templates", "themes"] },
                        "description": "Optional Crosspond tool categories this bot may use — the whole set. Omit to leave unchanged; empty clears them."
                    },
                    "includeAvailable": { "type": "boolean", "description": "Default true; false leaves the device-wide skill and MCP server listings out of the read reply." }
                }
            }),
        },
        ToolDef {
            name: LIST_SHARED_SKILLS,
            description: LIST_SHARED_SKILLS_DESCRIPTION,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: RENAME_BOT,
            description: RENAME_BOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot's id, a unique id prefix, or its exact name. Omit it for yourself (the settings bot)." },
                    "name": { "type": "string", "description": "What the person will now call it: one or two words, as they said it. Its id and home stay." }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: DELETE_BOT_TOOL,
            description: DELETE_BOT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot to delete: its id, a unique id prefix, or its exact name." }
                },
                "required": ["bot"]
            }),
        },
    ];
    tools.extend(subbot_tools());
    tools.extend(preset_tools());
    for (name, single, description) in [
        (
            "create_chats",
            "create_chat",
            "Create multiple chats concurrently: subagents of your chat by default, or side/standalone chats (kind per request, as create_chat). Put each chat's prompt in its request to start all work together. Prefer this for parallel delegation, including harnesses that execute tool calls sequentially. In a bot's own conversation, heavy work is a thread: use `create_thread` (or `start_task`) rather than an implicit child chat here, which reports nothing. Each request has create_chat arguments; wait defaults to false. Results preserve request order and include per-request errors; successful requests are not rolled back.",
        ),
        (
            "send_messages",
            "send_message",
            "Send messages to multiple independent chats concurrently. Prefer this to delegate parallel work to existing chats. Each request has send_message arguments; wait defaults to false. If wait=true, requests still run concurrently. Results preserve request order and include per-request errors; successful sends are not rolled back. Do not include dependent messages to the same chat.",
        ),
    ] {
        let item_schema = tools
            .iter()
            .find(|tool| tool.name == single)
            .unwrap()
            .input_schema
            .clone();
        tools.push(ToolDef {
            name, description,
            input_schema: json!({
                "type": "object",
                "properties": {"requests": {"type": "array", "minItems": 1, "maxItems": MAX_BATCH, "items": item_schema}},
                "required": ["requests"],
            }),
        });
    }
    tools.push(ToolDef {
        name: SHOW_VISUAL,
        description: SHOW_VISUAL_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "script": {
                    "type": "string",
                    "description": "The Luau visual script: setup at the top level, ending with `return function() return ui.column { ... } end`."
                },
                "title": { "type": "string", "description": "Short name for the visual." },
                "assets": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Files the script uses, by the name it uses them: { \"prism.glb\": \"models/prism.glb\", \"sky.hdr\": \"/tmp/sky.hdr\" }. Paths are on this machine, relative to your working directory. glTF models (.glb, or .gltf with everything embedded), PNG, JPEG, WebP, and Radiance .hdr images; at most 16 files, 8 MB each, 10 MB together."
                }
            },
            "required": ["script", "title"]
        }),
    });
    tools.push(ToolDef {
        name: SHOW_IMAGE,
        description: SHOW_IMAGE_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "The image file on this machine, absolute or relative to your working directory."
                }
            },
            "required": ["path"]
        }),
    });
    tools.push(ToolDef {
        name: WAIT_ON_BACKGROUND,
        description: WAIT_ON_BACKGROUND_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": 20,
                    "description": "The background tasks' ids, as your tools reported them."
                },
                "waiting": {
                    "type": "boolean",
                    "description": "false takes the marks back. Default true."
                }
            },
            "required": ["task_ids"]
        }),
    });
    tools.extend(plugins::catalog());
    tools.extend(themes::catalog());
    tools.extend(commands::catalog());
    tools.extend(desktop::catalog());
    tools.extend(browser::catalog());
    tools.extend(mcp_servers::catalog());
    tools.extend(vault_secret::catalog());
    tools.extend(privileged_command::catalog());
    tools
}

/// Shows a page in the CALLING chat, so it is offered only to an agent that
/// Crosspond launched (`ZERON_CHAT_ID` set).
const SHOW_VISUAL: &str = "show_visual";

/// Shows an image file in the CALLING chat; offered like `show_visual`.
const SHOW_IMAGE: &str = "show_image";

/// Says what the CALLING chat's agent waits on after its turn; offered like
/// `show_visual`.
const WAIT_ON_BACKGROUND: &str = "wait_on_background";

/// Who else is here, and writing to one: offered only to a bot's own
/// conversation (`ZERON_BOT_ID` set), the one place with an identity to sign
/// with and somewhere for an answer to come back to.
const LIST_BOTS: &str = "list_bots";

const ADD_PROJECT: &str = "add_project";

const ADD_PROJECT_DESCRIPTION: &str = "\
Add a project on this device: either a folder (`path`, absolute and already existing) or a GitHub \
repository URL (`url`: https://github.com/owner/repo or owner/repo). A URL is cloned once (an \
existing clone/project of the same repository is reused, never duplicated per bot), registered, \
and linked to the target bot in one call; other hosts or invalid URLs fail visibly. A folder that \
already is a project is answered with that project, `alreadyRegistered: true`; a URL is too. A \
bot's own conversation that adds one gets it linked in the same call, and the settings bot may \
name another `bot` to link. Removing a project, moving one, Cloud projects, and linking or \
unlinking an existing project stay the person's in Crosspond, except Settings may link or unlink \
from its own conversation. Tell the person the project's name and folder after adding it; never \
call this to re-add a project already on their list.";
const MESSAGE_BOT: &str = "message_bot";

/// The waits under bot mail (issue #79): what the sender is still waiting on,
/// and the two ways to end one.
const START_COLLABORATION: &str = "start_collaboration";
const COLLABORATION_SAY: &str = "collaboration_say";
const COLLABORATION_DECLINE: &str = "collaboration_decline";
const COLLABORATION_CLOSE: &str = "collaboration_close";
const COLLABORATIONS: &str = "collaborations";

const REPLY_EXPECTATIONS: &str = "reply_expectations";
const DECLINE_REPLY: &str = "decline_reply";
const CANCEL_REPLY: &str = "cancel_reply";

const CREATE_BOT_DESCRIPTION: &str = "\
Create a Crosspond bot: its name, what it is for (its instructions), the agent it runs on, an \
optional model and effort, and the projects its threads may work in. A new bot is born from the \
device's **Default** preset unless you name another `preset` (list_presets): the recipe's declared \
items — backend, threads and workflow roles — apply, plus the account's role seeds for the rest. \
It appears in the sidebar at once with a conversation of its own; the engine writes its home \
folder and opens it with one greeting turn it answers itself. Leave `model` and `reasoning` out \
unless the person named them: a bot that pins no model copies the device's shared bot default \
(read_bot_model_default) at birth, and afterwards its harness's own default applies. Confirm the \
name and purpose with the person in their words first, and never create a second bot to correct \
the first.";

const READ_BOT_MODEL_DEFAULT_DESCRIPTION: &str = "\
The device's shared bot default: the harness, model and effort a newly created bot whose binding pins \
no model receives at birth (Settings → Bots → Bot default model), copied into its own row. Existing \
bots are never re-resolved through it (issue #641). `set: false` means no shared default is stored and \
a new unpinned bot keeps its own binding; `set: true` with a null model means the default pins a \
harness and lets that harness choose the model. Change it with set_bot_model_default.";

const SET_BOT_MODEL_DEFAULT_DESCRIPTION: &str = "\
Set or clear the device's shared bot default (the binding a new bot pinning no model starts with): \
`harness` plus a model/effort that harness declares (the engine refuses an undeclared one by name), \
or `clear: true` to remove it. Existing bots are untouched; new bots copy it at birth.";

const CONFIGURE_BOT_MODEL_DESCRIPTION: &str = "\
Read or change the model a bot runs on: its harness, an optional model id, an optional effort level. \
Without `harness` it only reads, and answers the current binding and settings (pass \
`includeAvailable: false` to leave the device-wide skill and MCP lists out of the reply). A change \
applies to the bot and to its conversation at once, so its next turn is the new one. A binding with \
no model pins nothing: the bot's harness's own default applies (the device's shared bot default, see \
read_bot_model_default, is copied in only at creation). Only what the harness declares is accepted \
(see list_models): never guess a model id, and report a refusal as it is.";

const CONFIGURE_BOT_CAPABILITIES_DESCRIPTION: &str = "\
Read which skills, MCP servers and optional Crosspond tool categories a bot holds, or change them. \
Each set is per bot and written whole: what you pass replaces that set, so pass everything the bot \
should keep. Without `skills`, `mcpServers`, `toolProfile` and `toolCategories` it only reads; \
pass `includeAvailable: false` to leave the device-wide lists out of the reply. The 21 plugin, \
template and theme authoring tools are off by default on every bot except Settings; enable them \
with `toolProfile` `full` (or `default` to turn them off) or `toolCategories` naming any of \
`plugins`, `templates`, `themes`. A bot's skills are a shared library a person maintains (see \
list_shared_skills) plus whatever it keeps privately in its own folder, and its MCP servers are \
registered once for the device and attached per bot (see list_mcp_servers): attaching one is what \
gives that bot those tools, and a bot with none attached has no external MCP tools at all. Say what \
the bot actually got — `skills.missing`, `skills.shadowed` and `mcpServers.effective` say what a \
run would really hold. Never put a token, key or password in this call: a server is authorized \
where it is registered, and a bot never carries a secret.";

const LIST_SHARED_SKILLS_DESCRIPTION: &str = "\
The shared skill library on this device: each entry's id, the name and description its SKILL.md \
declares, and the file it lives in. These are definitions only — a bot uses one when \
configure_bot_capabilities attaches it. Read-only.";

const RENAME_BOT_DESCRIPTION: &str = "\
Rename a bot: what the person calls it, in the sidebar and in messages. Its id, its conversation and \
its home folder stay as they are. Rename only a bot the person named, in their own words: a rename \
changes nothing the bot does, so there is nothing to warn about unless they expected otherwise.";

const DELETE_BOT_DESCRIPTION: &str = "\
Delete a bot's row: its place in the sidebar goes, while its conversation and its home folder on disk \
stay. Only after the person confirms in this conversation, in their own words, which bot — repeat the \
name back first. The settings bot itself cannot be deleted.";

const CREATE_SUBBOT_DESCRIPTION: &str = "\
Create a subbot: an identity a bot's threads may run as, one of the roles a workflow fills \
(implementer, reviewer, …). `own` (the default) answers only for the bot named in `owner`; `shared` \
may be bound by any bot. Say in `description` when to use it, in the person's words: it is the line \
the bot reads beside the name when it decides which specialist a piece of work belongs to. It runs the bot's own model unless a harness is named, keeps no memory unless \
`memory` says otherwise, and its skills and MCP servers are clamped to the bot's at run time — `readOnly` narrows further, which is what a reviewer wants. \
Binding it to a role is `set_role_binding`; confirm the name and what it is for with the \
person before making it, and never make a second subbot to correct the first.";

const CONFIGURE_SUBBOT_DESCRIPTION: &str = "\
Change a subbot: its name, description (`clearDescription` takes it away), model (harness/model/\
reasoning, or `inheritModel`), memory policy, skills, MCP servers or readOnly. Only named \
fields change. A running thread keeps its identity; the next runs this. Its skills and servers \
stay clamped to the bot's. Naming the legacy `worker` alias configures the bot's threads model \
instead; readOnly belongs to a named subbot.";

const SET_ROLE_BINDING_DESCRIPTION: &str = "\
Say who fills a workflow role (`implementer`, `reviewer`, …) and what it runs. Without `bot` the \
answer is the account's; with `bot` it is that bot's override. Identity (`subbot`) and model \
(`harness`/`model`/`reasoning`) are separate. Naming none (and no clear flag) only reads. \
`clearSubbot` / `clearModel` clear explicitly; naming `worker` (the bot itself) clears identity. \
No model runs the bot's thread model; no subbot runs as the bot itself. Read before changing.";

const LIST_ROLE_BINDINGS_DESCRIPTION: &str = "\
Read workflow-role bindings (id, subbot, model, templates) without changing anything. Without `bot` \
it is the account-level seeds copied onto new bots at birth; with `bot` each role also shows that \
bot's own binding and what a run resolves to (`resolved`, `resolvedError`) from that bot's row alone. \
Omitted fields mean inherited, not cleared.";

const GET_SUBBOT_DESCRIPTION: &str = "\
Read one named subbot's row (id, name, description, scope, owner, device, model, memory, skills, \
MCP servers, readOnly, retired) by id or unique name. Read-only.";

const LIST_SUBBOTS_DESCRIPTION: &str = "\
A bot's named subbots, own then shared (id, name, description, scope, owner, device, model, \
memory, skills, MCP servers, readOnly, retired). Omitted `bot`: the caller's list, or Settings' \
profile.";

const LIST_BOTS_DESCRIPTION: &str = "\
The other Crosspond bots in this workspace: id (the address), name, whether it is archived (an \
archived bot takes no turns), and whether its turns run on this device (mail reaches only those). \
The person reads every bot-to-bot exchange.";

const LIST_BOT_MODELS_DESCRIPTION: &str = "\
Every bot's model binding in one light read: id, name, archived, deviceId, backend and `pinned` \
(whether it pins its own model). No skill library or MCP server snapshot is included; a bot with \
pinned:false lets its harness choose (the shared bot default was copied only at birth).";

const READ_BOT_SETTINGS_DESCRIPTION: &str = "\
One bot's configuration, light by default: binding, threads (the model for threads running \
as the bot itself), toolProfile (which optional plugin/template/theme categories it is offered), \
projects, threadLimits (bot overrides, device defaults and resolved numbers), \
sendMode (bot, device and resolved), archived/archivedAt, skills and MCP servers it holds. Thread limits, send mode and archive are read-only here — they are the \
person's settings and change only in Crosspond's Settings. `includeAvailable`: true adds the \
device-wide skill and MCP server lists; false (default) omits them.";

const LINK_BOT_PROJECT_DESCRIPTION: &str = "\
Link an existing project (`list_projects`) to a bot so its threads may work in that checkout. Only \
the settings bot's conversation may do this; other bots cannot. Linking widens where the bot's \
threads run, so confirm the bot and project with the person first. Idempotent: linking again updates \
the role. Threads already running keep their folder.";

const UNLINK_BOT_PROJECT_DESCRIPTION: &str = "\
Remove a project link from a bot. Only the settings bot's conversation may do this; it takes away \
where new threads of that bot may work. Confirm with the person first. Threads already running keep \
their folder and recorded workspace; only new threads lose the choice.";

const MESSAGE_BOT_DESCRIPTION: &str = "\
Write to one other bot, in your own words, in one of **its** chats: how a bot hands work to one \
bot. A one-to-one delegation defaults to this, not to a collaboration thread. With no `chat`, \
this opens a new user-facing chat of the target bot and returns its `chatId`; keep that `chatId` \
and pass it as `chat` on every follow-up so the work continues in one chat rather than a new one \
per message. Naming `chat` uses an existing chat of the target bot (a new id with `createChat` \
makes it). The request lands there, that bot's own turn runs in it, and \
its answer comes back to you as a turn starting `[reply from …]`. A collaboration thread is for \
what genuinely involves more than one bot, or the person following along: shared context, \
coordination, a discussion several read — `start_collaboration` opens one; it is not the transport \
for work you hand to a single bot, and there is no hidden background inbox. The person \
reads it (it shows in both chats), and the bot is woken with it as a `[message from …]` \
turn. This returns at once and does NOT wait for an answer: the answer arrives later, as a new turn \
of yours starting `[reply from …]` (or `[undelivered to …]` if it could not be delivered). Carry on \
with your own turn; never poll or wait for the reply. Answering a `[message from …]` you were given: \
pass `reply: true` so the other bot reads it as your reply. Keep it short: the recipient is a bot, and what the person needs to know \
belongs in your own answer to them.";

const START_COLLABORATION_DESCRIPTION: &str = "\
Open a collaboration thread: one shared conversation, with you as its host, that you invite several \
bots into — or one bot and the person — so they can coordinate, share context and be read in one \
place. This is not how you hand work to one bot: a one-to-one delegation is `message_bot` into a \
chat of that bot (`chat`), where it replies as a \
`[reply from …]` turn and you continue in the same chat. Use a thread when the work genuinely \
involves more than one other bot, when the person should follow the exchange as it happens, or when \
the shared transcript itself is the point. The thread \
is a chat of its \
own (the person sees it under your conversation, reads every word, and can write in it), each member \
runs with its own identity and model there, and nothing is copied into anyone's conversation. Name \
the `members` to invite (ids or exact names; `list_bots` shows them) and put the work in `brief`: the \
whole ask, one paragraph, links instead of copies. You are woken with their answers as \
`[collaboration from …]` turns; when it is settled, say so in your own conversation and close the \
thread with `collaboration_close`.

Decide `outcomeMode` when you open it, because it decides what the close does: leave it at \
`input` (or omit it) when the outcome is material for work you go on with — you are woken, you read \
what came back, and you tell the person yourself. Pass `passthrough` for a pure delegation, where \
you opened the thread because another bot owns the question and the thread's answer *is* the \
person's answer: closing then puts your last words in this conversation as your own closing report, \
attributed to the thread, and no turn of yours runs after it — so say the whole answer in the thread \
before you close. Neither mode leaves the person uninformed when a thread dies: a declined invitation \
and a thread that ends without an outcome wake you to report what happened.";

const COLLABORATION_SAY_DESCRIPTION: &str = "\
Hand this collaboration thread's turn to one named member: the next ask, a finding you have just \
written, the answer it is waiting for. Naming exactly one member is the whole rule — it is what wakes \
that bot and what stops two bots talking past each other into a loop — so a turn you do not address to \
anyone does not exist.

What you say is your turn's own final message, exactly as in any other chat: write the report, the \
finding or the answer as normal output, and stop there. This call is the hand-off, not the message. \
`text` is optional and normally left out — pass it only for a short note that member must read as an \
addressed message inside your turn (a pointer it must not miss). Never repeat in `text` what your final \
message says, and never add a closing line announcing the hand-off: the words are read once, from your \
turn, and a second bubble is noise.

Questions between members live here, not in `message_bot`: pass `expects_reply: true` when your turn \
asks for an answer (the wait becomes a row the person sees, and the member's turn says how to answer \
or decline it), and `reply: true` — with the `expectation_id` from its `[reply requested: …]` block — \
when your turn is the answer: your final message is the answer, and the call closes the wait as it \
hands the turn back. A reply asked for in the thread is answered in the thread; \
`message_bot` would write into that bot's own conversation, which is what this thread exists to keep \
apart.

Use `collaboration_close` when the thread is settled, not silence.";

const COLLABORATION_DECLINE_DESCRIPTION: &str = "\
Decline this collaboration thread's invitation: you will not join, or you are leaving before taking \
part. Say why in `reason` — the host reads it as a `[invite declined by …]` turn and can ask someone \
else. A decline is a turn; silence leaves the host waiting. If you are already a member and the work \
is done, this is not yours to close: say what you found and let the host close it.";

const COLLABORATION_CLOSE_DESCRIPTION: &str = "\
Close this collaboration thread, as its host, when the work it exists for is settled: say how it \
ended in the thread first (that answer is your synthesis), then close it with the `reason`. The \
shared chat is archived so no further turn is delivered there, and its membership stays on record. \
Closing does not leave the person to find the thread: your OWN conversation is woken with how it \
ended, why, and the thread's last words, as a `[collaboration closed: …]` turn — report the outcome there, \
where they are reading. A thread you opened with `outcomeMode: passthrough` works the other way \
round: there is no turn after the close, because your last words from the thread are posted into your \
conversation for the person, attributed to the thread — so the answer has to be complete in the \
thread before you close it. Only close it once no member is still owed an answer.";

const COLLABORATIONS_DESCRIPTION: &str = "\
The collaboration threads this device knows: id, title, the shared chat, its host and members (who \
is invited, a member, or declined), whether it is paused by the turn breaker, and how many bot turns \
it has taken since the person last wrote. Read it before opening one — a thread on this work may \
already exist — and to find the host's threads that are still open.";

const REPLY_EXPECTATIONS_DESCRIPTION: &str = "\
The questions you asked other bots that are still waiting on an answer: the expectation id, the bot \
asked, what it was about, how long ago, and when it was last raised back to you. A wait ends as \
`answered`, `declined` (the other bot said it will not answer), `cancelled` (you closed it) or \
`undeliverable` (the message never reached it). Only waits you hold are listed — in your own \
conversation, and in a collaboration thread the ones you asked there. Read this when the person asks \
what you are waiting on, or before phoning an answer back.";

const DECLINE_REPLY_DESCRIPTION: &str = "\
Say you will not answer a question another bot put to you: the one your turn shows as \
`[reply requested: …]`. Pass its id, and in your own words why — the asking bot reads the reason, \
as a `[declined by …]` turn. Declining is honest and closes the wait; silence does not, and the \
other bot (and the person) would go on expecting an answer you already decided not to give. Answer \
with `collaboration_say` (`reply: true`) when the question was asked in a thread, and with \
`message_bot` (`reply: true`) when it arrived as mail in your own conversation.";

const CANCEL_REPLY_DESCRIPTION: &str = "\
Close a reply expectation of your own: you no longer need the answer to a question you asked. The \
wait stops being raised back to you and leaves the person's waiting row. The other bot is not told, \
and nothing was owed to it. Use it when the answer stopped mattering (the work moved on, you found \
out another way), not to hurry the other bot along.";

#[derive(Deserialize)]
struct MessageBotArgs {
    #[serde(default)]
    bot: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    text: String,
    /// This is the answer to a `[message from …]` that woke it.
    #[serde(default)]
    reply: bool,
    /// This message needs an answer: the wait becomes a durable row.
    #[serde(default)]
    expects_reply: bool,
    /// The wait an answer closes.
    #[serde(default)]
    expectation_id: Option<String>,
    /// The recipient's chat this lands in (issue #470): one of the target
    /// bot's user-facing chats. Omitted, a non-reply opens a new chat of the
    /// target (issue #699); a reply goes back to the chat the question came
    /// from.
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
}

#[derive(Deserialize)]
struct StartCollaborationArgs {
    title: String,
    #[serde(default)]
    brief: String,
    members: Vec<CollaborationMemberArg>,
    /// `input` (the default) or `passthrough` (issue #303): what the outcome
    /// is for, declared at open time because only the opener knows. The schema
    /// declares it `outcomeMode` and the prose uses that spelling, so both it
    /// and the struct's own name are read: a declaration silently dropped here
    /// would give the host the relay turn the mode exists to remove.
    #[serde(default, alias = "outcomeMode")]
    outcome_mode: Option<String>,
}

#[derive(Deserialize)]
struct CollaborationMemberArg {
    #[serde(default)]
    bot: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// `describe_tool`: one tool by name, or the names alone (issue #271).
#[derive(Default, Deserialize)]
struct DescribeToolArgs {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct CollaborationSayArgs {
    to: String,
    /// Normally absent: the turn's final message is what the thread reads.
    #[serde(default)]
    text: String,
    #[serde(default)]
    collaboration_id: Option<String>,
    /// This turn asks the addressee for an answer.
    #[serde(default)]
    expects_reply: bool,
    /// This turn is the answer to the addressee's `[reply requested: …]`.
    #[serde(default)]
    reply: bool,
    /// The wait `reply` closes.
    #[serde(default)]
    expectation_id: Option<String>,
}

#[derive(Deserialize)]
struct CollaborationDeclineArgs {
    #[serde(default)]
    reason: String,
    #[serde(default)]
    collaboration_id: Option<String>,
}

#[derive(Deserialize)]
struct CollaborationCloseArgs {
    #[serde(default)]
    collaboration_id: Option<String>,
    /// Why the thread ended, in the host's words: carried to its conversation.
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct CollaborationsArgs {
    #[serde(default)]
    open_only: Option<bool>,
    #[serde(default)]
    bot_id: Option<String>,
}

#[derive(Deserialize)]
struct ReplyExpectationsArgs {
    #[serde(default)]
    include_closed: bool,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct DeclineReplyArgs {
    expectation_id: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct CancelReplyArgs {
    expectation_id: String,
}

const WAIT_ON_BACKGROUND_DESCRIPTION: &str = "\
Say that you'll wait on background work you started, so this chat reads as waiting (not finished) \
after your turn ends, until that work ends and you're woken to carry on. Pass the ids your tools \
gave the background tasks (a background command says the id it runs under). Use it for work you'll \
come back to: a test run, a build, a long check. Never for something you leave running on purpose \
(a dev server, a file watcher): nothing is coming, and the chat would look busy. Background agents \
you started are waited on already. `waiting: false` takes a mark back. It doesn't stop or change \
the work. Refused where your runtime doesn't wake you when background work ends: wait for the work \
inside your turn instead.";

const SHOW_IMAGE_DESCRIPTION: &str = "\
Show an image file (a screenshot, a rendered chart or diagram, a photo) inline in this chat, above \
your final text reply; call it before writing that reply, once per image, in the order they should \
appear. PNG, JPEG, WebP, or GIF, at most 10 MB and 4096 pixels on a side. Crosspond copies the file \
into the chat, so it stays visible after the file changes or is deleted. The reader \
already sees the image, so the reply should not announce or describe it: add only what the image \
doesn't show.";

const SHOW_VISUAL_DESCRIPTION: &str = "\
Show an interactive visual (chart, table, dashboard, diagram, simulation, 3D view) inline in this \
chat, above your final text reply; call it before writing that reply. Use it when a visual says more \
than prose. The reader already sees it, so the reply should not announce, locate, or restate it: add \
only what the visual doesn't say. To show an image file as it is (a screenshot, a photo), use \
show_image instead.\n\
\n\
A visual is a Luau script (Lua 5.1 plus `+=`, `continue`, and `if` expressions). Crosspond runs it in a \
sandbox (no I/O or network; math.random is seeded, so data is the same on every render) and renders \
what it returns with Crosspond's own native interface. Build data and state at the top level, then return \
a view function. Crosspond calls the view again after every handler, so handlers just assign to state:\n\
\n\
local s = ui.state { metric = \"p95\" }\n\
local data = { { region = \"us-east\", p95 = 182, p99 = 240 }, { region = \"eu-west\", p95 = 140, p99 = 210 } }\n\
return function()\n\
  return ui.column { gap = 16,\n\
    ui.text { \"Latency by region\", size = \"lg\", weight = 600 },\n\
    ui.tabs { options = { \"p95\", \"p99\" }, value = s.metric, on_change = function(v) s.metric = v end },\n\
    ui.chart { type = \"bar\", height = 220, unit = \"ms\",\n\
      x = ui.map(data, function(d) return d.region end),\n\
      series = { { name = s.metric, values = ui.map(data, function(d) return d[s.metric] end) } } },\n\
  }\n\
end\n\
\n\
Crosspond runs the script before showing it (setup, render, every draw, and each tab, toggle, slider, and \
button once) and returns the first error with its line; fix it and call again.\n\
\n\
Nodes are props tables: children are the array part, strings are plain text, nil and false children \
are skipped, and lists of nodes flatten (so ui.map results can be children). Unknown props are errors.\n\
- ui.column { gap = 8, align = \"start|center|end\", ... }, ui.row { gap = 12, align, justify = \
\"start|center|end|between\", wrap = true, ... }, ui.grid { columns = 3, gap = 16, ... }. Any node \
takes width = px or grow = true inside a row (sliders, charts, tables, canvases, and scenes fill a \
row's spare width by default), and key = \"name\" to keep its hover or camera when the tree changes \
shape. A row or column with on_click = function() end is clickable; hover = true gives \
it the hover wash.\n\
- ui.text { \"plain \", ui.span { \"bold\", weight = 600, color = \"accent\", mono = true }, size = \
\"xs|sm|body|lg|xl|2xl\", weight = 400-700, color, mono, italic, align, truncate }, or ui.text \"string\".\n\
- ui.stat { value = \"182 ms\", label = \"p95 latency\", delta = \"-12%\", tone = \"success\" }: a headline \
figure over a muted label; tone colors the delta.\n\
- ui.table { columns = { \"Region\", { label = \"p95\", align = \"end\" } }, rows = { { \"us-east\", 182 }, \
... } }: laid out like a markdown table (bold header, hairline row rules), numbers right-aligned; cells \
are strings, numbers, or nodes.\n\
- ui.chart { type = \"bar|line|area|scatter\", height = 220, x = { labels }, series = { { name, values = \
{ ... }, color } }, stacked, horizontal (bar), min, max, unit = \"ms\", prefix = \"$\", decimals, legend }. \
Scatter series take points = { { x, y }, ... } (x_unit, x_decimals). Axes, gridlines, the legend, and a \
hover readout are built in.\n\
- ui.rule {} is a hairline divider; ui.space { size = 16 }; ui.link { label, url = \"https://...\" } \
opens like a chat link.\n\
- Controls: ui.tabs { options = { ... }, value, on_change = function(option) end }, ui.toggle { label, \
value = bool, on_change = function(on) end }, ui.slider { label, value, min, max, step, unit, on_change \
= function(n) end }, ui.button { label, on_click = function() end, primary = bool }.\n\
- ui.canvas { height = 240, draw = function(g, w, h, t) ... end, animate = bool, on_click = \
function(x, y) end }: 2D drawing in pixels, origin top-left, w = the reply column's width. \
g:line(x1, y1, x2, y2, { color, width, dash }), g:polyline(pts, { color, width }), g:polygon(pts, \
{ fill, stroke, width }), g:rect(x, y, w, h, { fill, stroke, radius }), g:circle(x, y, r, { fill, \
stroke }), g:arc(x, y, r, a0, a1, { color } or { fill, inner = radius } for pie and donut sectors; \
radians clockwise from 3 o'clock), g:text(x, y, str, { size, color, weight, align = \
\"start|center|end\", baseline = \"top|middle|bottom\", mono }). pts are { x1, y1, x2, y2, ... } or \
{ { x, y }, ... }. g.pointer is { x, y, down } while the pointer is over the canvas (draw hover \
effects with it); t is seconds, and animate = true redraws every frame while visible.\n\
- ui.scene { height = 320, draw = function(s, t) ... end, orbit = true, spin = 0.3 (turntable \
radians per second), camera = { yaw = 0.6, pitch = 0.45, zoom = 1 }, animate = bool }: real 3D, y up, \
rendered on the GPU with depth, soft shadows from a key light, and bloom. Crosspond frames the camera on \
your geometry and the reader drags to orbit. Solids (box, sphere, cylinder, surface, mesh) take \
material props: roughness (0 mirror to 1 matte), metal (0-1), glow (emits its color and blooms; \
use for lamps, beams, highlights), glass = true (refracts what's behind it; ior = 1.5, dispersion \
= 0-1 splits it into a rainbow, as a prism does). Build real forms from several primitives (legs, \
tops, rims), not single boxes, and give materials so surfaces read as wood, metal, or glass. s:box { at = { x, y, z }, size = { w, h, d } or n, color }, s:sphere { at, radius, color }, \
s:cylinder { at (base center), radius, height, color }, s:surface { x = { min, max }, z = { min, max }, \
f = function(x, z) return y end or values = { { ... } }, detail = 32, colors = { \"chart1\", \"chart3\" } \
(a ramp by height), wire = bool }, s:mesh { vertices = { { x, y, z }, ... }, faces = { { 1, 2, 3 }, ... }, \
color }, s:line(a, b, { color, width }), s:path(points, { color, width }), s:point(at, { radius, \
color, hint = \"shown on hover\" }), s:label(at, text, { color, size }), s:grid { size = 10, step = 1 }, \
s:axes { size = 1, labels = { \"x\", \"y\", \"z\" } }. Physical colors may be \"#rrggbb\" in scenes \
(a material's own color: gold, glass, wood), and only there.\n\
- Assets: pass real files in show_visual's assets (name -> path) and scripts use them by name. \
s:model { asset = \"prism.glb\", at, rotate = { x, y, z } degrees, scale, fit = 2 (center it and size \
its longest side), color and material props override the model's own } draws a glTF model with its \
materials and textures. Solids take texture = \"wood.jpg\" (multiplied by color; mesh takes uvs = { { u, v \
}, ... } per vertex). s:environment { asset = \"studio.hdr\", intensity = 1, background = false } lights \
the scene from an equirectangular image (an HDR is best) that metal and glass reflect and glass bends; \
background = true also draws it behind the scene. s:sprite { at, size = 48 (pixels), color, glow = 1, \
asset = \"flare.png\" } adds a camera-facing light (a flare or glint; a soft round glow without an \
asset) that blooms. ui.shader takes textures = { \"rock.jpg\", ... } as iTexture0-iTexture3 \
(repeating, mipmapped). Find or make assets with your own tools (download, convert KTX2 or EXR to PNG \
or HDR) before calling.\n\
- ui.shader { height = 360, code = [[ GLSL ]], buffers = { [[ GLSL ]], ... }, inputs = { speed = \
s.speed }, blend = \"alpha|light|opaque\", bloom = 0-3, orbit = bool, spin, camera = { yaw, pitch, \
zoom }, animate = true }: GPU shaders for what geometry can't express: raymarched SDFs and \
fractals, light and optics (beams, refraction, dispersion), volumes, fluids, particles, generative \
art. Write each pass as on Shadertoy: void mainImage(out vec4 fragColor, in vec2 fragCoord), with \
iResolution (vec3: width and height in pixels, then the display's pixel density), iTime, \
iTimeDelta, iFrame, iMouse (pixels from the bottom-left; xy where the pointer is, zw where it went \
down while it's held, negative otherwise), iCamera (vec4 yaw, pitch, zoom, 0; orbit = true lets the reader drag \
it), every inputs name as a float (bind them to state so sliders and toggles drive the shader), \
iNoise (a tiling 256x256 random RGBA texture), and iChannel0-iChannel3 with iChannelResolution: \
buffers run first, in order, each into a float texture that every pass reads as iChannel<i> (an \
earlier buffer's current frame; a buffer's own previous frame), for multi-pass work like blur, \
trails, accumulation, and simulation. The shader sits on the chat, never in a box: don't paint a \
background, vignette, or floor color. By default (blend = \"light\") the output is emitted light: \
brightness is opacity and black is clear, right for beams, glows, sparks, and light through glass. \
For solid shaded objects (fractals, SDF bodies) set blend = \"alpha\" and write alpha 0 where the ray \
misses. bloom = 0.6-1.5 adds a soft glow around bright light. \
The width varies with the reader (a phone is about 350px wide, often narrower than the shader is \
tall): scale the scene by min(iResolution.x, iResolution.y), not one axis, and keep the subject \
centered with room on both sides, so it fits and stays centered at any aspect. \
GLSL errors come back with the pass and line number.\n\
- Helpers: ui.scale(d0, d1, r0, r1) returns a mapping function; ui.ticks(lo, hi, n); ui.fmt(n, { unit, \
prefix, decimals }) groups digits; ui.map(list, function(v, i) end); ui.range(a, b, step); ui.clamp; \
ui.lerp; ui.series(i) is \"chart<i>\"; ui.color(token, alpha); ui.mix(a, b, t). print(...) output comes \
back to you.\n\
\n\
Colors are theme tokens, never hex or color names (except scene materials): text; muted (labels, axes, captions); faint \
(tertiary notes); accent (the one thing to notice); on-accent (text on an accent mark); success, \
warning, danger (status only); border (hairlines, gridlines); chart1, chart2, chart3, chart4, \
chart5, chart6 (series, in order; \
chart1 is the accent). They follow the reader's theme, light or dark, on frosted glass or an opaque \
surface, so never assume a background color.\n\
\n\
Hover must not move the page. A visual sits in a transcript, so anything you show only while the \
pointer is on something (a custom readout, a detail line, a hint, a row's or canvas's hover state) must \
not change the visual's height, or everything under it jumps as the pointer crosses it. Reserve its \
space at rest (a placeholder or an empty line of the same height, e.g. ui.text { s.picked or \" \" }), \
or draw it where it takes no layout space (inside a ui.canvas with g.pointer, or a scene point's hint). \
Don't add or remove nodes, or lengthen text onto another line, on hover. ui.chart's hover readout \
never changes the chart's height.\n\
\n\
Style, enforced: layout nodes have no fill, border, shadow, padding, or font props. A visual is part \
of the reply, not a widget, so lay content directly on the chat with type, spacing, and alignment: no \
cards, tiles, boxed panels, banners, or canvas backgrounds. Stats are a row of plain ui.stat figures; \
a chart is a plain heading, then the chart; separate sections with gap or one ui.rule. Text renders \
in Crosspond's interface font at the reader's text size: body for most text, sm and xs for labels and \
notes, lg and xl for headings, 2xl for a headline figure. The width is the reply column (about 720px, \
as narrow as 360px), so lay out fluidly with grow, wrap, and grid, and give charts, canvases, and \
scenes heights of 160-420px.";

/// Read `show_visual`'s asset files (paths relative to the agent's working
/// directory), base64-encoded by name for the engine.
async fn read_visual_assets(
    assets: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<serde_json::Map<String, Value>> {
    use base64::Engine as _;
    use zeron_proto::{
        VISUAL_MAX_ASSET_BYTES as MAX_ASSET_BYTES, VISUAL_MAX_ASSETS as MAX_ASSETS,
        VISUAL_MAX_TOTAL_ASSET_BYTES as MAX_TOTAL_ASSET_BYTES,
        valid_visual_asset_name as valid_name,
    };
    anyhow::ensure!(
        assets.len() <= MAX_ASSETS,
        "a visual takes at most {MAX_ASSETS} assets"
    );
    let mut out = serde_json::Map::new();
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    for (name, path) in assets {
        anyhow::ensure!(
            valid_name(name),
            "asset name '{name}' must be a plain file name (letters, digits, '.', '-', '_')"
        );
        // Stored as files, and file systems often ignore case.
        anyhow::ensure!(
            seen.insert(name.to_ascii_lowercase()),
            "asset names must differ by more than case ('{name}')"
        );
        let metadata = tokio::fs::metadata(path)
            .await
            .with_context(|| format!("asset '{name}': can't read {path}"))?;
        anyhow::ensure!(metadata.is_file(), "asset '{name}': {path} is not a file");
        anyhow::ensure!(
            metadata.len() <= MAX_ASSET_BYTES as u64,
            "asset '{name}' is over {} MB",
            MAX_ASSET_BYTES / (1024 * 1024)
        );
        // Bounded however the file changes (or lies about its size).
        let mut bytes = Vec::new();
        {
            use tokio::io::AsyncReadExt as _;
            tokio::fs::File::open(path)
                .await
                .with_context(|| format!("asset '{name}': can't read {path}"))?
                .take(MAX_ASSET_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .with_context(|| format!("asset '{name}': can't read {path}"))?;
        }
        anyhow::ensure!(
            bytes.len() <= MAX_ASSET_BYTES,
            "asset '{name}' is over {} MB",
            MAX_ASSET_BYTES / (1024 * 1024)
        );
        total += bytes.len();
        anyhow::ensure!(
            total <= MAX_TOTAL_ASSET_BYTES,
            "a visual's assets total at most {} MB",
            MAX_TOTAL_ASSET_BYTES / (1024 * 1024)
        );
        out.insert(
            name.clone(),
            Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
        );
    }
    Ok(out)
}

/// Read `show_image`'s file (a path relative to the agent's working
/// directory), bounded however the file changes (or lies about its size).
async fn read_image(path: &str) -> anyhow::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;
    use zeron_proto::IMAGE_MAX_BYTES;
    let too_large = || anyhow::anyhow!("{path} is over {} MB", IMAGE_MAX_BYTES / (1024 * 1024));
    let metadata = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("can't read {path}"))?;
    anyhow::ensure!(metadata.is_file(), "{path} is not a file");
    if metadata.len() > IMAGE_MAX_BYTES as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .with_context(|| format!("can't read {path}"))?
        .take(IMAGE_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .with_context(|| format!("can't read {path}"))?;
    if bytes.len() > IMAGE_MAX_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

// ---- argument shapes ---------------------------------------------------------

#[derive(Deserialize)]
struct ShowImageArgs {
    path: String,
}

#[derive(Deserialize)]
struct WaitOnBackgroundArgs {
    task_ids: Vec<String>,
    #[serde(default)]
    waiting: Option<bool>,
}

#[derive(Deserialize)]
struct ShowVisualArgs {
    script: String,
    title: String,
    #[serde(default)]
    assets: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BatchArgs {
    requests: Vec<Value>,
}

#[derive(Deserialize)]
struct ChatArgs {
    chat: String,
}

#[derive(Deserialize)]
struct ListModelsArgs {
    harness: String,
    device: Option<String>,
}

#[derive(Deserialize, Default)]
struct ListChatsArgs {
    project: Option<String>,
    device: Option<String>,
    #[serde(default)]
    include_archived: bool,
    parent: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ChatKind {
    Chat,
    Side,
    Subagent,
}

/// Whether this `create_chat` would make an untracked child chat out of a
/// bot's own conversation's work (issue #570). Such a child is in no
/// `BotThread` row, so nothing queues its result turn. A side conversation is
/// the person's, a standalone session is a top-level chat, a named parent and
/// a collaboration thread are not the bot's own conversation, and each keeps
/// the path it had.
fn untracked_bot_child_chat(origin: &Origin, kind: ChatKind, explicit_parent: bool) -> bool {
    origin_bot_id(origin).is_some()
        && origin.collaboration.is_none()
        && !explicit_parent
        && kind == ChatKind::Subagent
}

#[derive(Deserialize, Default)]
struct DeviceArgs {
    device: Option<String>,
}

/// `add_project {path | url, bot?}`: the folder to register on this device
/// (issue #304), or a GitHub repository URL to clone/reuse and register, with
/// an optional bot to link it to (the settings conversation may name another
/// bot; any other caller links its own bot).
#[derive(Deserialize)]
struct AddProjectArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default, alias = "repositoryUrl", alias = "repository", alias = "repo")]
    url: Option<String>,
    #[serde(default, alias = "botId")]
    bot: Option<String>,
}

/// Where a turn's replies start: the message that began it, whose id the
/// sender chose. Replies are matched by position after it, not by time
/// (`createdAt` is stamped on the host's clock, which can run behind the
/// caller's when the chat lives on another device), and knowing it takes no
/// read of the transcript, so nothing about the transcript can hold up a send.
#[derive(Clone, Default)]
struct TurnStart {
    after_message: Option<String>,
}

impl TurnStart {
    fn window(&self) -> TranscriptWindow {
        match &self.after_message {
            Some(id) => TranscriptWindow::after(id.clone(), REPLIES_WINDOW),
            None => TranscriptWindow::tail(REPLIES_WINDOW),
        }
    }
}

/// The most entries a wait reports as a turn's replies.
const REPLIES_WINDOW: usize = 500;
/// How long a finished turn's wait keeps trying a transcript it can't read.
const FOLLOW_GRACE: Duration = Duration::from_secs(30);

/// What [`Tools::deliver`] did: the tool's receipt, and the id the message
/// will have in the transcript.
struct Delivered {
    receipt: Value,
    message_id: String,
}

#[derive(Clone)]
struct PendingTurn {
    baseline: Option<Session>,
    start: TurnStart,
}

#[derive(Deserialize, Default)]
struct CreateChatArgs {
    kind: Option<ChatKind>,
    project: Option<String>,
    device: Option<String>,
    parent: Option<String>,
    harness: Option<String>,
    model: Option<String>,
    reasoning: Option<String>,
    sandbox: Option<String>,
    access: Option<String>,
    #[serde(default)]
    plan: bool,
    title: Option<String>,
    branch: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    cloud: bool,
    prompt: Option<String>,
    #[serde(default)]
    wait: bool,
    mode: Option<delegation::Mode>,
    #[serde(default)]
    wake: delegation::Wake,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct ReadChatArgs {
    chat: String,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    include_reasoning: bool,
    include_tools: Option<bool>,
}

#[derive(Deserialize)]
struct SendArgs {
    chat: String,
    #[serde(alias = "message", alias = "prompt")]
    text: String,
    mode: Option<String>,
    #[serde(default)]
    wait: bool,
    /// A one-way note: read, but no reply is asked for. Sent to a settled
    /// thread it does not reopen that thread (issue #593).
    #[serde(default)]
    notice: bool,
    #[serde(default)]
    wake: delegation::Wake,
    /// The person asked for it, or it can't be done otherwise
    /// ([`Tools::ensure_within_reach`]).
    #[serde(default)]
    peer: bool,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct WaitArgs {
    chat: String,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct ActArgs {
    chat: String,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct ArchiveArgs {
    chat: String,
    archived: Option<bool>,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct RespondArgs {
    chat: String,
    request_id: Option<String>,
    #[serde(default)]
    answers: Vec<AnswerArg>,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct AnswerArg {
    question_id: String,
    labels: Vec<String>,
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))
}

fn wait_duration(secs: Option<u64>) -> Duration {
    secs.map(Duration::from_secs)
        .unwrap_or(DEFAULT_WAIT)
        .min(MAX_WAIT)
}

#[cfg(test)]
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

fn parse_enum<T: serde::de::DeserializeOwned>(what: &str, raw: &str) -> Result<T, String> {
    serde_json::from_value(Value::String(raw.trim().to_owned()))
        .map_err(|_| format!("unknown {what}: {raw:?}"))
}

// ---- summaries ---------------------------------------------------------------

/// Live posture of one chat as the tools report it.
fn status_of(session: Option<&Session>) -> (String, Option<i64>) {
    let Some(session) = session else {
        return ("idle".into(), None);
    };
    let age = chrono::Utc::now() - session.updated_at;
    let label = match zeron_proto::view::effective_indicator(Some(session), chrono::Utc::now()) {
        zeron_proto::view::Indicator::Working => "working",
        zeron_proto::view::Indicator::AwaitingInput => "awaitingInput",
        zeron_proto::view::Indicator::Errored => "errored",
        zeron_proto::view::Indicator::None => "idle",
    };
    (label.into(), Some(age.num_seconds().max(0)))
}

fn summarize_chat(chat: &Chat, spaces: &[Space], sessions: &[Session]) -> Value {
    let space = chat
        .space_id
        .as_deref()
        .and_then(|id| spaces.iter().find(|s| s.id == id));
    let session = session_for(sessions, chat);
    let (_, status_age) = status_of(session.as_ref());
    let now = chrono::Utc::now();
    let status = zeron_proto::view::display_status(chat, session.as_ref(), now);
    json!({
        "id": chat.id,
        "title": chat.title,
        "project": space.map(|s| json!({
            "id": s.id,
            "name": s.display_name(),
            "path": s.path,
        })),
        "deviceId": chat.device_id,
        "cwd": chat.cwd.clone().or_else(|| space.map(|s| s.path.clone())),
        "branch": chat.branch,
        "harness": chat.config.as_ref().map(|c| c.harness),
        "model": chat.config.as_ref().and_then(|c| c.model.clone()),
        "reasoning": chat.config.as_ref().and_then(|c| c.reasoning),
        "archived": chat.archived,
        "parentChatId": chat.parent_chat_id,
        "childKind": chat.child_kind,
        "status": status,
        "sessionStatus": session.as_ref().map(|s| s.status),
        "statusStale": session.as_ref().is_some_and(|s| zeron_proto::view::session_stale(s, now)),
        "lastTurnOutcome": session.as_ref().and_then(|s| s.last_turn_outcome),
        "terminalActivity": session.as_ref().and_then(|s| s.terminal_activity.as_ref()),
        "waitingOn": zeron_proto::view::waiting(session.as_ref(), now).map(|w| &w.on),
        "statusAgeSecs": status_age,
        "lastMessageAt": chat.last_message_at,
        "lastMessagePreview": chat.last_message_preview,
        "createdAt": chat.created_at,
    })
}

// ---- dispatch ----------------------------------------------------------------

impl Tools {
    pub fn new(zeron: Arc<Crosspond>) -> Self {
        Self {
            zeron,
            pending_turns: Default::default(),
            plugins: Default::default(),
            command_state: Default::default(),
        }
    }

    /// Whether the host launched this server's agent without its own
    /// subagent tools, so `initialize` says to delegate through chats.
    pub fn side_chats_only(&self) -> bool {
        self.zeron.origin().side_chats_only
    }

    /// Where oversized tool results are persisted whole.
    pub fn output_dir(&self) -> std::path::PathBuf {
        self.zeron.output_dir()
    }

    /// The chat this server speaks for, or `local` for a hand-run server.
    pub fn chat_id(&self) -> String {
        self.zeron
            .origin()
            .chat_id
            .clone()
            .unwrap_or_else(|| "local".to_owned())
    }

    /// The harness this server was injected into, when the engine launched it:
    /// `initialize` names the runtime's own delegation tools where Crosspond
    /// cannot launch that harness without them (issue #283).
    pub fn harness(&self) -> Option<zeron_proto::HarnessId> {
        self.zeron.origin().harness
    }

    /// Whether this run speaks from a bot's own conversation: only it is
    /// offered `create_thread` and `start_task` (issue #283 names the way out).
    pub fn bot_conversation(&self) -> bool {
        let origin = self.zeron.origin();
        origin.bot_id.is_some() && origin.collaboration.is_none()
    }

    /// How this server's agent works with others: only a chat's has anyone
    /// to be woken as.
    pub fn delegation(&self) -> Delegation {
        let origin = self.zeron.origin();
        match origin.chat_id {
            Some(_) => origin.delegation,
            None => Delegation::Off,
        }
    }

    /// Whether this server's agent is offered `wait_on_background`: a
    /// chat's, on a runtime that wakes it as background work ends.
    pub fn waits_on_background(&self) -> bool {
        let origin = self.zeron.origin();
        origin.chat_id.is_some() && origin.waits_on_background
    }

    pub fn list(&self) -> Vec<ToolDef> {
        offered(self.zeron.origin())
    }

    pub fn has(&self, name: &str) -> bool {
        self.list().iter().any(|t| t.name == name)
    }

    /// Where a built-in tool appears, when this server's context is not offered
    /// it (issue #271): what a refused call answers with, so a filtered tool
    /// never reads as a missing feature.
    pub fn appears_elsewhere(&self, name: &str) -> Option<&'static str> {
        appears_elsewhere(name, self.zeron.origin())
    }

    /// `Ok` is the tool's structured result; `Err` is a message the model
    /// should read (surfaced as `isError`, never as a protocol error).
    pub async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        // (Boxed: one frame held every tool's future, and the largest of them
        // set how deep a debug build's 2 MB test thread went.)
        let result = match name {
            "whoami" => self.whoami().await,
            DESCRIBE_TOOL => self.describe_tool(parse(args)?).await,
            CREATE_THREAD => Box::pin(self.create_thread(parse(args)?)).await,
            NEW_BOT_CONVERSATION => {
                Box::pin(self.new_bot_conversation(parse::<NewBotConversationArgs>(args)?)).await
            }
            BOT_THREAD_STATUS => Box::pin(self.bot_thread_status(parse(args)?)).await,
            START_TASK => Box::pin(self.start_task(parse::<StartTaskArgs>(args)?)).await,
            TASKS => Box::pin(self.list_tasks(parse::<TasksArgs>(args)?)).await,
            UPDATE_TASK => Box::pin(self.move_task(parse::<UpdateTaskArgs>(args)?)).await,
            MEMORY_SEARCH => Box::pin(self.memory_search(parse::<MemorySearchArgs>(args)?)).await,
            AUTOMATION => Box::pin(self.automation(parse(args)?)).await,
            // The list of what the bot holds, with no action to name: the
            // schema declares no properties, so reading it is the whole tool.
            AUTOMATIONS => Box::pin(self.list_automations()).await,
            AUTOMATION_RUNS => Box::pin(self.automation_runs(parse(args)?)).await,
            COMMITMENT => Box::pin(self.commitment(parse::<CommitmentArgs>(args)?)).await,
            COMMITMENTS => {
                Box::pin(self.list_commitments(parse::<CommitmentListArgs>(args)?)).await
            }
            WORKFLOW_STATE => self.workflow_state(parse::<WorkflowStateArgs>(args)?).await,
            WORKFLOW_ADVANCE => {
                Box::pin(self.advance_workflow(parse::<WorkflowAdvanceArgs>(args)?)).await
            }
            WORKFLOW_CRITERIA => {
                Box::pin(self.workflow_criteria(parse::<WorkflowCriteriaArgs>(args)?)).await
            }
            WORKFLOW_SKILL => {
                Box::pin(self.workflow_skill(parse::<WorkflowSkillArgs>(args)?)).await
            }
            WORKFLOW_TEMPLATES => self.workflow_templates(args).await,
            WORKFLOW_ARTIFACT => {
                Box::pin(self.workflow_artifact(parse::<WorkflowArtifactArgs>(args)?)).await
            }
            WORKFLOW_MERGE => {
                Box::pin(self.workflow_merge(parse::<WorkflowMergeArgs>(args)?)).await
            }
            WORKFLOW_REVIEW => {
                Box::pin(self.workflow_review(parse::<WorkflowReviewArgs>(args)?)).await
            }
            WORKFLOW_VERDICT => {
                Box::pin(self.workflow_verdict(parse::<WorkflowVerdictArgs>(args)?)).await
            }
            WORKFLOW_FANOUT => {
                Box::pin(self.workflow_fanout(parse::<WorkflowFanoutArgs>(args)?)).await
            }
            WORKFLOW_WAIT => {
                Box::pin(self.workflow_wait(parse::<WorkflowWaitArgs>(args)?)).await
            }
            WORKFLOW_CHILD_REPORT => {
                Box::pin(self.workflow_child_report(parse::<WorkflowChildReportArgs>(args)?)).await
            }
            "list_devices" => self.list_devices().await,
            DEVICE_STATS => self.device_stats(parse(args)?).await,
            "list_projects" => self.list_projects(parse(args)?).await,
            ADD_PROJECT => self.add_project(parse(args)?).await,
            "list_harnesses" => self.list_harnesses(parse(args)?).await,
            "list_models" => self.list_models(parse(args)?).await,
            "list_chats" => Box::pin(self.list_chats(parse(args)?)).await,
            "get_chat" => Box::pin(self.get_chat(parse(args)?)).await,
            "create_chat" => Box::pin(self.create_chat(parse(args)?, 0)).await,
            "create_chats" => Box::pin(self.batch(parse(args)?, true)).await,
            "send_messages" => Box::pin(self.batch(parse(args)?, false)).await,
            "read_chat" => self.read_chat(parse(args)?).await,
            "send_message" => Box::pin(self.send_message(parse(args)?, 0)).await,
            "wait_for_turn" => Box::pin(self.wait_for_turn(parse(args)?)).await,
            "interrupt_chat" => self.interrupt_chat(parse(args)?).await,
            "respond_to_input" => self.respond_to_input(parse(args)?).await,
            "archive_chat" => self.archive_chat(parse(args)?).await,
            LIST_BOTS => self.list_bots().await,
            MESSAGE_BOT => self.message_bot(parse(args)?).await,
            START_COLLABORATION => self.start_collaboration(parse(args)?).await,
            COLLABORATION_SAY => self.collaboration_say(parse(args)?).await,
            COLLABORATION_DECLINE => self.collaboration_decline(parse(args)?).await,
            COLLABORATION_CLOSE => self.collaboration_close(parse(args)?).await,
            COLLABORATIONS => self.collaborations(parse(args)?).await,
            REPLY_EXPECTATIONS => self.reply_expectations(parse(args)?).await,
            DECLINE_REPLY => self.decline_reply(parse(args)?).await,
            CANCEL_REPLY => self.cancel_reply(parse(args)?).await,
            CREATE_BOT_TOOL => self.create_bot(parse(args)?).await,
            READ_BOT_MODEL_DEFAULT => self.read_bot_model_default().await,
            SET_BOT_MODEL_DEFAULT_TOOL => self.set_bot_model_default(parse(args)?).await,
            CONFIGURE_BOT_MODEL => self.configure_bot_model(parse(args)?).await,
            CONFIGURE_BOT_CAPABILITIES => self.configure_bot_capabilities(parse(args)?).await,
            LIST_SHARED_SKILLS => self.list_shared_skills().await,
            RENAME_BOT => self.rename_bot(parse(args)?).await,
            DELETE_BOT_TOOL => self.delete_bot(parse(args)?).await,
            CREATE_SUBBOT => self.create_subbot(parse(args)?).await,
            CONFIGURE_SUBBOT => self.configure_subbot(parse(args)?).await,
            SET_ROLE_BINDING => self.set_role_binding(parse(args)?).await,
            LIST_ROLE_BINDINGS => self.list_role_bindings(parse(args)?).await,
            LIST_SUBBOTS => self.list_subbots(parse(args)?).await,
            GET_SUBBOT => self.get_subbot(parse(args)?).await,
            LINK_BOT_PROJECT => self.link_bot_project(parse(args)?).await,
            UNLINK_BOT_PROJECT => self.unlink_bot_project(parse(args)?).await,
            LIST_BOT_MODELS => self.list_bot_models().await,
            READ_BOT_SETTINGS => self.read_bot_settings(parse(args)?).await,
            LIST_PRESETS => self.list_presets().await,
            CREATE_PRESET => self.create_preset(parse(args)?).await,
            CONFIGURE_PRESET => self.configure_preset(parse(args)?).await,
            DUPLICATE_PRESET => self.duplicate_preset(parse(args)?).await,
            DELETE_PRESET => self.delete_preset(parse(args)?).await,
            PREVIEW_PRESET_APPLY => self.preview_preset_apply(parse(args)?).await,
            APPLY_PRESET => self.apply_preset(parse(args)?).await,
            delegation::TASK_STATUS if self.has(name) => self.task_status(parse(args)?).await,
            delegation::CANCEL_TASK if self.has(name) => self.cancel_task(parse(args)?).await,
            SHOW_VISUAL => self.show_visual(parse(args)?).await,
            SHOW_IMAGE => self.show_image(parse(args)?).await,
            WAIT_ON_BACKGROUND => self.wait_on_background(parse(args)?).await,
            plugins::CREATE_PLUGIN => return self.create_plugin(args).await,
            plugins::LIST_PLUGINS => return self.list_plugins().await,
            plugins::DESCRIBE_ELEMENTS => return self.describe_elements().await,
            plugins::PLUGIN_STATUS => return self.plugin_status(args).await,
            plugins::INSTALL_PLUGIN => return self.install_plugin(args).await,
            plugins::UPDATE_PLUGIN => return self.update_plugin(args).await,
            plugins::EXPORT_PLUGIN => return self.export_plugin(args).await,
            plugins::LIST_TEMPLATES
            | plugins::CREATE_TEMPLATE
            | plugins::USE_TEMPLATE
            | plugins::TEMPLATE_STATUS
            | plugins::DELETE_TEMPLATE
            | plugins::DESCRIBE_APP => {
                return self.templates(name, args).await;
            }
            plugins::EXPORT_TEMPLATE | plugins::IMPORT_TEMPLATE => {
                return self.template_packages(name, args).await;
            }
            command if commands::NAMES.contains(&command) => {
                return self.commands(command, args).await;
            }
            desktop::DESKTOP => Box::pin(self.desktop(args)).await,
            browser::BROWSER => Box::pin(self.browser(args)).await,
            theme if themes::NAMES.contains(&theme) => {
                return self.themes(theme, args).await;
            }
            tool if mcp_servers::NAMES.contains(&tool) => {
                return self.mcp_servers(tool, args).await;
            }
            tool if vault_secret::NAMES.contains(&tool) => {
                return self.vault_secret(tool, args).await;
            }
            tool if privileged_command::NAMES.contains(&tool) => {
                return self.privileged_command(tool, args).await;
            }
            plugin if is_plugin_tool_name(plugin) => {
                return self.call_plugin_tool(plugin, args).await;
            }
            other => return Err(format!("unknown tool: {other}")),
        };
        result.map_err(|e| format!("{e:#}"))
    }

    /// Poll every request together, including its optional wait. A waiting
    /// first chat must not prevent subsequent chats from receiving their work.
    async fn batch(&self, args: BatchArgs, create: bool) -> anyhow::Result<Value> {
        anyhow::ensure!(
            (1..=MAX_BATCH).contains(&args.requests.len()),
            "requests must contain between 1 and {MAX_BATCH} items"
        );
        let results = futures::future::join_all(args.requests.into_iter().enumerate().map(
            |(index, args)| async move {
                let result = if create {
                    match serde_json::from_value(args) {
                        Ok(args) => Box::pin(self.create_chat(args, index)).await,
                        Err(error) => Err(error.into()),
                    }
                } else {
                    match serde_json::from_value(args) {
                        Ok(args) => Box::pin(self.send_message(args, index)).await,
                        Err(error) => Err(error.into()),
                    }
                };
                match result {
                    Ok(result) => json!({"index": index, "isError": false, "result": result}),
                    Err(error) => {
                        json!({"index": index, "isError": true, "error": error.to_string()})
                    }
                }
            },
        ))
        .await;
        Ok(json!({"results": results}))
    }

    async fn whoami(&self) -> anyhow::Result<Value> {
        let origin = self.zeron.origin().clone();
        let local_device = self.zeron.local_device_id().await?;
        let engine = self.zeron.engine_info().await.unwrap_or(Value::Null);
        let chat = match origin.chat_id.as_deref() {
            Some(id) => match self.zeron.resolve_chat(id).await {
                Ok(chat) => {
                    let (spaces, sessions) =
                        tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
                    summarize_chat(&chat, &spaces, &sessions)
                }
                Err(_) => json!({ "id": id }),
            },
            None => Value::Null,
        };
        Ok(json!({
            "chat": chat,
            "originDeviceId": origin.device_id,
            "localDeviceId": local_device,
            "workspaceScope": engine.get("workspaceScope").cloned().unwrap_or(Value::Null),
            "note": if origin.chat_id.is_some() {
                "Messages you send are attributed to this chat; it cannot message itself."
            } else {
                "Not running inside a chat: messages are sent without attribution."
            },
        }))
    }

    /// The tool surface on demand: the names here, the built-in tools that
    /// belong to another context and where, or one tool's full declaration
    /// (issue #271: a harness truncates a long listing, and a bot must never
    /// have to hunt files for a schema).
    async fn describe_tool(&self, args: DescribeToolArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin().clone();
        let here = self.list_all().await;
        let name = args.name.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let Some(name) = name else {
            let names: Vec<&str> = here.iter().map(|tool| tool.name.as_str()).collect();
            let elsewhere: Vec<Value> = catalog()
                .iter()
                .filter_map(|tool| {
                    let appears = appears_elsewhere(tool.name, &origin)?;
                    Some(json!({ "name": tool.name, "appears": appears }))
                })
                .collect();
            return Ok(json!({
                "tools": names,
                "count": names.len(),
                "elsewhere": elsewhere,
                "note": "`tools` is every tool this chat is offered, complete. `elsewhere` lists the built-in tools that exist but belong to another context, with where each appears: a tool your instructions name and `tools` lacks is one of those, never a missing feature. Pass a `name` for one tool's full description and input schema."
            }));
        };
        if let Some(tool) = here.iter().find(|tool| tool.name == name) {
            return Ok(json!({
                "name": tool.name,
                "offered": true,
                "description": tool.description,
                "inputSchema": tool.input_schema,
            }));
        }
        if let Some(tool) = catalog().into_iter().find(|tool| tool.name == name) {
            let appears = appears_elsewhere(name, &origin)
                .unwrap_or("in another context than this one");
            return Ok(json!({
                "name": tool.name,
                "offered": false,
                "appears": appears,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "note": "Not offered in this chat, so a call here is refused: it appears where `appears` says. Here is its whole declaration — nothing is missing, and there is nothing to look up anywhere else."
            }));
        }
        Err(anyhow!(
            "no tool named `{name}`: `describe_tool` with no name lists every tool this chat is offered, and where the others appear"
        ))
    }

    async fn list_devices(&self) -> anyhow::Result<Value> {
        let (devices, local) =
            tokio::try_join!(self.zeron.devices(), self.zeron.local_device_id())?;
        let now = chrono::Utc::now();
        Ok(json!({
            "devices": devices.iter().map(|d| json!({
                "id": d.id,
                "name": d.name,
                "platform": d.platform,
                "local": d.id == local,
                "online": d.id == local
                    || d.last_seen_at.is_some_and(|at| now - at <= chrono::Duration::seconds(ONLINE_SECS)),
                "lastSeenAt": d.last_seen_at,
                "version": d.version,
            })).collect::<Vec<_>>()
        }))
    }

    /// The chosen device's machine stats (`DeviceStats`, routed by
    /// `targetDeviceId`). The engine words a remote failure (offline, too
    /// old, no answer); only this engine lacking the method is said here.
    async fn device_stats(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let (devices, local) =
            tokio::try_join!(self.zeron.devices(), self.zeron.local_device_id())?;
        let device = self.zeron.resolve_device_id(args.device.as_deref()).await?;
        let mut params = json!({});
        if device != local {
            params["targetDeviceId"] = json!(device);
        }
        let stats = match self
            .zeron
            .call_rpc(zeron_rpc::methods::DEVICE_STATS, params)
            .await
        {
            Ok(stats) => stats,
            Err(zeron_rpc::RpcError::UnknownMethod(_)) => anyhow::bail!(
                "This device's running Crosspond is too old to report stats: update Crosspond and restart it"
            ),
            Err(error) => anyhow::bail!("{error}"),
        };
        let name = devices.iter().find(|d| d.id == device).map(|d| d.name.clone());
        Ok(json!({
            "device": { "id": device, "name": name, "local": device == local },
            "stats": stats,
        }))
    }

    async fn list_projects(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let (mut spaces, devices) = tokio::try_join!(self.zeron.spaces(), self.zeron.devices())?;
        if let Some(device) = args.device.as_deref() {
            let device = self.zeron.resolve_device_id(Some(device)).await?;
            spaces.retain(|s| s.device_id == device);
        }
        let device_name = |id: &str| devices.iter().find(|d| d.id == id).map(|d| d.name.clone());
        Ok(json!({
            "projects": spaces.iter().map(|s| json!({
                "id": s.id,
                "name": s.display_name(),
                "path": s.path,
                "deviceId": s.device_id,
                "deviceName": device_name(&s.device_id),
                "git": s.git_detected,
                // Which chat's agent registered it, when an agent did (issue
                // #304): absent for the person's own projects.
                "createdByChatId": s.created_by_chat_id,
            })).collect::<Vec<_>>()
        }))
    }

    /// `add_project {path | url, bot?}`: register a folder on this device as a
    /// project (ADR 0057, issue #304), or register a GitHub repository URL by
    /// cloning/reusing it. The engine's agent gate checks the folder and stamps
    /// the calling chat as its provenance; a folder or repository that is
    /// already a project answers with that project instead of failing, so a
    /// person asking for one already on their list is served in the same words.
    async fn add_project(&self, args: AddProjectArgs) -> anyhow::Result<Value> {
        let path_arg = args
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty());
        let looks_like_url = |text: &str| {
            text.contains("://")
                || text.starts_with("git@")
                || (text.matches('/').count() == 1
                    && !text.starts_with('/')
                    && !text.starts_with('~')
                    && !text.starts_with('.')
                    && !text.contains('\\')
                    && !text.chars().any(char::is_whitespace))
        };
        let url = args
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                path_arg
                    .filter(|path| {
                        !std::path::Path::new(path).is_absolute() && looks_like_url(path)
                    })
                    .map(str::to_owned)
            });
        if let Some(url) = url {
            let mut params = json!({ "url": url });
            if let Some(bot) = args
                .bot
                .as_deref()
                .map(str::trim)
                .filter(|bot| !bot.is_empty())
            {
                params["bot"] = json!(bot);
            }
            let added = self
                .zeron
                .call_rpc(zeron_rpc::methods::REGISTER_PROJECT, params)
                .await
                .map_err(|error| match error {
                    zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                        "This device's running Crosspond is too old to add a project from a repository URL: update Crosspond and restart it"
                    ),
                    other => anyhow!("{other}"),
                })?;
            return Ok(added);
        }
        let path = path_arg.map(str::to_owned).unwrap_or_default();
        anyhow::ensure!(
            !path.is_empty(),
            "A project names a folder or a GitHub repository URL: pass the absolute path of an existing directory, or `url` (https://github.com/owner/repo or owner/repo)"
        );
        let path = match std::path::Path::new(&path).is_absolute() {
            true => path,
            false => anyhow::bail!(
                "{path} is not an absolute path: a project names an existing directory on this device"
            ),
        };
        let local = self.zeron.local_device_id().await?;
        let project = |space: &zeron_proto::Space| {
            json!({
                "id": space.id,
                "name": space.display_name(),
                "path": space.path,
                "deviceId": space.device_id,
                "createdByChatId": space.created_by_chat_id,
            })
        };
        // Already a project here: answer it, do not register a second row.
        let spaces = self.zeron.spaces().await?;
        let key = |folder: &str| {
            let trimmed = folder.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() || trimmed.ends_with(':') {
                folder.to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        if let Some(existing) = spaces
            .iter()
            .find(|s| s.device_id == local && key(&s.path) == key(&path))
        {
            return Ok(json!({
                "project": project(existing),
                "alreadyRegistered": true,
                "note": "It is already a project here: use its id, or the person sees it in their list.",
            }));
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.zeron
            .call_rpc(
                zeron_rpc::methods::MUTATE,
                json!({
                    "op": "createSpace",
                    "spaceId": id,
                    "deviceId": local,
                    "path": path,
                    "gitDetected": false,
                }),
            )
            .await
            .map_err(|error| anyhow!("{error}"))?;
        let mut spaces = self.zeron.spaces().await?;
        // The registration is written by the engine's own doc and a read right
        // after it can still see the previous snapshot: the bot was told "the
        // list has not caught up" and had to call `list_projects` to win a race
        // it should never see (dogfood, issue #317). The row exists, so wait the
        // few milliseconds it takes to read back rather than answering with an
        // error that is not one.
        let mut made = None;
        for _ in 0..40 {
            made = spaces.iter().find(|s| s.id == id).cloned();
            if made.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            spaces = self.zeron.spaces().await?;
        }
        let made = made.ok_or_else(|| anyhow!("the engine registered the project but its row is not readable yet: try list_projects"))?;
        Ok(json!({
            "project": project(&made),
            "alreadyRegistered": false,
            "note": "Added. It is in the person's project list now; tell them its name and folder.",
        }))
    }

    async fn list_harnesses(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let device = match args.device.as_deref() {
            Some(key) => Some(self.zeron.resolve_device_id(Some(key)).await?),
            None => None,
        };
        let harnesses = self.zeron.harnesses_on(device.as_deref()).await?;
        Ok(json!({
            "harnesses": harnesses.iter().map(|h| json!({
                "id": h.id,
                "name": h.name,
                "available": h.available(),
                "connected": h.connected(),
                "signedIn": h.signed_in,
                "installed": h.installed,
                "steersMidTurn": h.steers_mid_turn(),
                "reasoningLevels": h.reasoning_levels,
                "accessModes": h.access_modes,
                "supportsPlan": h.supports_plan,
            })).collect::<Vec<_>>()
        }))
    }

    async fn list_models(&self, args: ListModelsArgs) -> anyhow::Result<Value> {
        let harness: HarnessId =
            parse_enum("harness", &args.harness).map_err(anyhow::Error::msg)?;
        let device = match args.device.as_deref() {
            Some(key) => Some(self.zeron.resolve_device_id(Some(key)).await?),
            None => None,
        };
        let models = self.zeron.models_on(harness, device.as_deref()).await?;
        Ok(json!({
            "harness": harness,
            "models": models.iter().map(|m| json!({
                "id": m.id,
                "label": m.label,
                "description": m.description,
                "reasoningLevels": m.reasoning_levels,
            })).collect::<Vec<_>>()
        }))
    }

    async fn list_chats(&self, args: ListChatsArgs) -> anyhow::Result<Value> {
        let (mut chats, spaces, sessions) = tokio::try_join!(
            self.zeron.chats(),
            self.zeron.spaces(),
            self.zeron.sessions()
        )?;
        if let Some(project) = args.project.as_deref() {
            let (space, _) = self
                .zeron
                .resolve_target(Some(project), args.device.as_deref())
                .await?;
            let space = space.expect("project provided");
            chats.retain(|c| c.space_id.as_deref() == Some(space.id.as_str()));
        }
        if args.device.is_some() {
            let device = self.zeron.resolve_device_id(args.device.as_deref()).await?;
            chats.retain(|c| c.device_id == device);
        }
        if !args.include_archived {
            chats.retain(|c| !c.archived);
        }
        if let Some(parent) = args.parent.as_deref() {
            let parent = self.zeron.resolve_chat(parent).await?;
            chats.retain(|c| c.parent_chat_id.as_deref() == Some(parent.id.as_str()));
        }
        chats.sort_by(|a, b| {
            let a_at = a.last_message_at.unwrap_or(a.created_at);
            let b_at = b.last_message_at.unwrap_or(b.created_at);
            b_at.cmp(&a_at)
        });
        let total = chats.len();
        let limit = args.limit.unwrap_or(50).clamp(1, 500);
        Ok(json!({
            "total": total,
            "chats": chats.iter().take(limit)
                .map(|c| summarize_chat(c, &spaces, &sessions))
                .collect::<Vec<_>>()
        }))
    }

    async fn get_chat(&self, args: ChatArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let (spaces, sessions) = tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
        let mut summary = summarize_chat(&chat, &spaces, &sessions);
        // The chat's facts don't depend on reaching its host.
        match self
            .zeron
            .window_of(&chat, TranscriptWindow::tail(1))
            .await
        {
            Ok(view) => {
                let rendered = render_entries(&view.entries, RenderOptions::default());
                summary["messageCount"] = json!(view.info.total);
                summary["pendingInput"] = if summary["statusStale"] == true {
                    Value::Null
                } else {
                    json!(view.info.pending_input)
                };
                summary["lastMessage"] = rendered.last().map(|m| json!(m)).unwrap_or(Value::Null);
            }
            Err(error) => summary["transcriptError"] = json!(format!("{error:#}")),
        }
        Ok(summary)
    }

    /// `index`: its place in the call.
    async fn create_chat(&self, args: CreateChatArgs, index: usize) -> anyhow::Result<Value> {
        // Parent: the explicit `parent` argument, else the chat this server
        // speaks for. Resolved so a prefix/title works and a typo fails loud.
        let explicit_parent = args
            .parent
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        anyhow::ensure!(
            args.kind != Some(ChatKind::Chat) || explicit_parent.is_none(),
            "kind chat cannot have a parent"
        );
        let parent_chat_id = if args.kind == Some(ChatKind::Chat) {
            None
        } else {
            match explicit_parent {
                Some(key) => Some(self.zeron.resolve_chat(key).await?.id),
                None => self.zeron.origin().chat_id.clone(),
            }
            // A hidden voice orchestrator creates top-level sessions.
            .filter(|parent| !zeron_proto::voice::is_orchestrator_chat(parent))
        };
        anyhow::ensure!(
            !matches!(args.kind, Some(ChatKind::Side | ChatKind::Subagent)) || parent_chat_id.is_some(),
            "kind {} requires a parent or origin chat",
            if args.kind == Some(ChatKind::Side) { "side" } else { "subagent" }
        );
        // A child is a subagent unless asked for as a side chat: delegated
        // work lists under its parent's Subagents, not its side chats.
        let kind = match (args.kind, parent_chat_id.is_some()) {
            (_, false) => ChatKind::Chat,
            (Some(ChatKind::Side), true) => ChatKind::Side,
            (_, true) => ChatKind::Subagent,
        };
        // A bot's own conversation does not delegate into an ordinary child
        // chat: that child is in no thread row, so its end queues no result
        // turn and the bot has to poll instead. Work belongs in `create_thread`
        // (issue #570). A side conversation is still the person's, and a
        // standalone session is a new place they talk to the bot.
        if untracked_bot_child_chat(self.zeron.origin(), kind, explicit_parent.is_some()) {
            anyhow::bail!(
                "A bot's own conversation does not start child chats: work that needs a thread belongs in `create_thread`, whose result comes back as a `[result for …]` turn. A child chat made here reports nothing. Use `kind: \"side\"` only for a side conversation of the person's, or `new_bot_conversation` for a new conversation of your own."
            );
        }

        // Delegation is one level deep: a chat that has a parent never
        // creates chats, and a new chat's parent is a top-level chat.
        // The calling chat's sandbox and access cap the new one's: a
        // supervised or sandboxed agent must not hand its work to one that
        // asks nothing (the engine caps it again: rpc/agent_gate.rs).
        let mut ceiling = AccessMode::FullAccess;
        let mut sandbox_ceiling = SandboxLevel::DangerFullAccess;
        let mut own: Option<Chat> = None;
        if let Some(origin) = self.zeron.origin().chat_id.as_deref()
            && !zeron_proto::voice::is_orchestrator_chat(origin)
        {
            let origin = self.zeron.resolve_chat(origin).await?;
            anyhow::ensure!(
                origin.parent_chat_id.is_none(),
                "A delegated chat can't create chats of its own. Do the work in this chat, or ask the chat that started you."
            );
            if let Some(config) = &origin.config {
                ceiling = config.access;
                sandbox_ceiling = config.sandbox;
            }
            own = Some(origin);
        }
        if let Some(parent) = parent_chat_id.as_deref() {
            let parent = self.zeron.resolve_chat(parent).await?;
            anyhow::ensure!(
                parent.parent_chat_id.is_none(),
                "{} is itself a delegated chat: only top-level chats have side chats.",
                parent.title.as_deref().unwrap_or(&parent.id)
            );
        }
        let (space, device_id) = self
            .zeron
            .resolve_target(args.project.as_deref(), args.device.as_deref())
            .await?;
        // Delegated with no place named, it works where its parent does, as a
        // subagent of the agent's own would: an empty folder of its own has
        // none of what it was asked about.
        let inherited = own
            .filter(|_| kind == ChatKind::Subagent && self.delegation() == Delegation::Parent)
            .filter(|own| {
                args.project.is_none() && !args.cloud && own.device_id == device_id && parent_chat_id.as_deref() == Some(own.id.as_str())
            });
        let space = match inherited.as_ref().and_then(|own| own.space_id.as_deref()) {
            Some(id) if space.is_none() => {
                self.zeron.spaces().await?.into_iter().find(|s| s.id == id)
            }
            _ => space,
        };
        let harnesses = self.zeron.harnesses_on(Some(&device_id)).await?;
        let harness = match args.harness.as_deref() {
            // Cloud runs its own agents, with your Cloud accounts.
            Some(raw) if args.cloud => {
                let id: HarnessId = parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
                anyhow::ensure!(
                    CLOUD_HARNESSES.contains(&id),
                    "Cloud doesn't run {raw}: it runs the built-in agents only"
                );
                id
            }
            None if args.cloud => CLOUD_HARNESSES[0],
            Some(raw) => {
                let id: HarnessId = parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
                anyhow::ensure!(
                    harnesses.iter().any(|h| h.id == id && h.available()),
                    "harness {raw} is not available on device {device_id} (see list_harnesses with device)"
                );
                id
            }
            None => default_harness(&harnesses).with_context(|| format!("device {device_id}"))?,
        };
        // A Cloud machine's catalog is checked when it runs, not here.
        if let Some(model) = args.model.as_deref().filter(|_| !args.cloud) {
            let models = self.zeron.models_on(harness, Some(&device_id)).await?;
            anyhow::ensure!(
                models.iter().any(|m| m.id == model),
                "model {model:?} is not offered by {harness:?} on device {device_id}; available: {}",
                models
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let reasoning: Option<ReasoningLevel> = match args.reasoning.as_deref() {
            Some(raw) => Some(parse_enum("reasoning level", raw).map_err(anyhow::Error::msg)?),
            None => None,
        };
        let asked_sandbox: SandboxLevel = match args.sandbox.as_deref() {
            Some(raw) => parse_enum("sandbox", raw).map_err(anyhow::Error::msg)?,
            None => SandboxLevel::WorkspaceWrite,
        };
        // Unasked, it inherits: the broadest of the agent's own modes that is
        // no wider than this chat's.
        let modes = harnesses
            .iter()
            .find(|h| h.id == harness)
            .filter(|_| !args.cloud)
            .map(|info| info.access_modes.as_slice())
            .unwrap_or_default();
        let asked_access: AccessMode = match args.access.as_deref() {
            Some(raw) => parse_enum("access", raw).map_err(anyhow::Error::msg)?,
            None => delegation::inherited_access(ceiling, modes),
        };
        // Never more than this chat's own: lowered, and the reply says so.
        let (sandbox, access, capped) =
            zeron_proto::cap_access((asked_sandbox, asked_access), (sandbox_ceiling, ceiling));
        let capped = capped.then(|| {
            format!(
                "This chat runs {} in a {} sandbox, so the new chat runs with no more: {}, {} sandbox (asked {}, {}).",
                ceiling.label(),
                sandbox_ceiling.label(),
                access.label(),
                sandbox.label(),
                asked_access.label(),
                asked_sandbox.label(),
            )
        });
        // A Cloud machine's catalog is checked when it runs, not here; an
        // engine predating modes lists none and runs with full access.
        if let Some(info) = harnesses.iter().find(|h| h.id == harness).filter(|_| !args.cloud) {
            let modes = &info.access_modes;
            anyhow::ensure!(
                access.is_full_access() || modes.contains(&access),
                "{harness:?} on device {device_id} cannot run {} (accessModes: {})",
                access.label(),
                modes.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ")
            );
            anyhow::ensure!(
                !args.plan || info.supports_plan,
                "{harness:?} on device {device_id} has no plan mode"
            );
        }
        let config = ChatConfig {
            harness,
            model: args.model.clone(),
            reasoning,
            model_options: Default::default(),
            sandbox,
            access,
            plan: args.plan,
        };

        let chat_id = uuid::Uuid::new_v4().to_string();
        let mut mutate = json!({
            "op": "createChat",
            "chatId": chat_id,
            "deviceId": device_id,
            "config": config,
        });
        if let Some(space) = &space {
            mutate["spaceId"] = json!(space.id);
        }
        if let Some(parent) = &parent_chat_id {
            mutate["parentChatId"] = json!(parent);
            mutate["childKind"] = json!(match kind {
                ChatKind::Side => zeron_proto::ChildKind::Side,
                _ => zeron_proto::ChildKind::Subagent,
            });
        }
        if let Some(branch) = args
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            mutate["branch"] = json!(branch);
        }
        let mut cwd = args
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .or_else(|| inherited.as_ref().and_then(|own| own.cwd.clone()));
        // A projectless chat runs in its own scratch folder on a host that
        // creates them; naming it here keeps createChat and the first run
        // in agreement.
        if space.is_none()
            && cwd.is_none()
            && !args.cloud
            && self.zeron.devices().await?.iter().any(|d| {
                d.id == device_id
                    && d.capabilities
                        .iter()
                        .any(|c| c == zeron_proto::capabilities::PROJECTLESS_SCRATCH_V1)
            })
        {
            cwd = Some(zeron_proto::projectless::scratch_cwd(
                &chat_id,
                chrono::Utc::now(),
            ));
        }
        if let Some(cwd) = &cwd {
            mutate["cwd"] = json!(cwd);
        }
        if args.cloud {
            mutate["cloud"] = json!(true);
        }
        let created = self.zeron.mutate(mutate).await?;
        // A Cloud chat's machine and checkout come back from the engine.
        let (device_id, cwd) = if args.cloud {
            (
                created["deviceId"]
                    .as_str()
                    .map(str::to_owned)
                    .context("the engine didn't name the Cloud machine")?,
                created["cwd"].as_str().map(str::to_owned).or(cwd),
            )
        } else {
            (device_id, cwd)
        };
        if let Some(title) = args
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            self.zeron
                .mutate(json!({ "op": "renameChat", "chatId": chat_id, "title": title }))
                .await?;
        }

        Box::pin(self.note_handed(index, &chat_id, args.title.as_deref(), false)).await;

        let signed_out = harnesses
            .iter()
            .find(|h| h.id == harness)
            .is_some_and(|h| h.signed_in == Some(false));
        let mut result = json!({
            "chatId": chat_id,
            "kind": kind,
            "deviceId": device_id,
            "project": space.as_ref().map(|s| json!({ "id": s.id, "name": s.display_name(), "path": s.path })),
            "harness": harness,
            "model": args.model,
            "reasoning": reasoning,
            "title": args.title,
            "parentChatId": parent_chat_id,
        });
        if let Some(capped) = &capped {
            result["accessCapped"] = json!(capped);
        }
        if signed_out {
            result["warning"] = json!(format!(
                "{harness:?} does not look signed in on this device, so its first turn may fail. Pick a connected harness (list_harnesses) if it does."
            ));
        }
        if let Some(prompt) = args.prompt.filter(|p| !p.trim().is_empty()) {
            // The row may not have folded into WatchChats yet; build the
            // chat locally from what we just wrote rather than re-reading.
            let chat = Chat {
                bot_chat_kind: None,
                subbot_id: None,
                id: chat_id.clone(),
                device_id: device_id.clone(),
                title: args.title.clone(),
                summary: None,
                archived: false,
                cwd: cwd.clone(),
                branch: args.branch.clone(),
                checkout_id: None,
                source_context: None,
                config: Some(config),
                last_message_preview: None,
                last_message_at: None,
                created_at: chrono::Utc::now(),
                harness_session_id: None,
                harness_session_cwd: None,
                harness_session_harness: None,
                parent_chat_id: parent_chat_id.clone(),
                child_kind: match kind {
                    ChatKind::Side => Some(zeron_proto::ChildKind::Side),
                    ChatKind::Subagent => Some(zeron_proto::ChildKind::Subagent),
                    ChatKind::Chat => None,
                },
                space_id: space.as_ref().map(|s| s.id.clone()),
                last_seen_at: None,
                room_gen: None,
                unread_count: 0,
                unread_from: None,
                sleep: None,
            bot_id: None,
            title_auto: None,
            bot_chat_number: None,
            created_by_chat_id: None,
            };
            let wait = args.wait || args.mode == Some(delegation::Mode::Wait);
            let message_id = uuid::Uuid::new_v4().to_string();
            // Recorded before it's sent: a turn that ends at once is seen.
            let task =
                Box::pin(self.delegate(&chat, &message_id, wait, args.wake, args.title.as_deref())).await?;
            let delivered =
                Box::pin(self.deliver(&chat, space.as_ref(), &harnesses, None, prompt, "run", message_id)).await;
            let delivered = self.sent_or_discard(task.as_ref(), delivered).await?;
            result["sent"] = delivered.receipt;
            if let Some(task) = &task {
                task.describe(&mut result, wait);
            }
            let pending = Arc::new(PendingTurn {
                baseline: None,
                start: TurnStart {
                    after_message: Some(delivered.message_id),
                },
            });
            self.pending_turns
                .lock()
                .await
                .insert(chat.id.clone(), pending.clone());
            if wait {
                let turn = self
                    .await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                    .await;
                if let Some(task) = &task {
                    self.after_wait(task, turn.as_ref().ok(), &mut result).await;
                }
                result["turn"] = turn?;
            }
        }
        Ok(result)
    }

    async fn read_chat(&self, args: ReadChatArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let limit = args.limit.unwrap_or(40).clamp(1, 500);
        let view = self
            .zeron
            .window_of(
                &chat,
                TranscriptWindow {
                    limit,
                    offset: args.offset,
                    after: None,
                },
            )
            .await?;
        let rendered = render_entries(
            &view.entries,
            RenderOptions {
                include_reasoning: args.include_reasoning,
                include_tools: args.include_tools.unwrap_or(true),
            },
        );
        let total = view.info.total;
        let start = view.info.start;
        Ok(json!({
            "chatId": chat.id,
            "title": chat.title,
            "total": total,
            "returned": rendered.len(),
            "olderRemaining": start,
            "newerSkipped": total - start - view.entries.len(),
            "pendingInput": view.info.pending_input,
            "messages": rendered,
        }))
    }

    /// `index`: its place in the call.
    async fn send_message(&self, args: SendArgs, index: usize) -> anyhow::Result<Value> {
        let text = args.text.trim();
        if text.is_empty() {
            anyhow::bail!("text is empty");
        }
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        if self.zeron.origin().chat_id.as_deref() == Some(chat.id.as_str()) {
            anyhow::bail!(
                "refusing to send a message to your own chat ({})",
                short(&chat.id)
            );
        }
        let (spaces, sessions) = tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
        // Only a chat with no harness of its own needs its host's catalog:
        // the others are delivered through the doc, host reachable or not.
        let harnesses = if chat.config.is_some() {
            Vec::new()
        } else {
            self.zeron.harnesses_on(Some(&chat.device_id)).await?
        };
        let space = chat
            .space_id
            .as_deref()
            .and_then(|id| spaces.iter().find(|s| s.id == id));
        let baseline = session_for(&sessions, &chat);
        self.ensure_within_reach(&chat, args.peer).await?;
        // (`async` and `wait` say how to wait, as create_chat's mode does.)
        let (mode, wait) = match args.mode.as_deref().unwrap_or("auto") {
            "async" => ("auto", false),
            "wait" => ("auto", true),
            mode => (mode, args.wait),
        };
        let body = self.attribute(&chat, text, args.notice).await;
        let mut result = json!({
            "chatId": chat.id,
            "title": chat.title,
        });
        let message_id = uuid::Uuid::new_v4().to_string();
        let child = self.is_delegate(&chat);
        // A held message takes its row's id, so it's recorded once it has one.
        let mut task = if child && mode != "queue" {
            self.delegate(&chat, &message_id, wait, args.wake, chat.title.as_deref())
                .await?
        } else {
            None
        };
        let delivered = self
            .deliver(&chat, space, &harnesses, baseline.as_ref(), body, mode, message_id)
            .await;
        let delivered = self.sent_or_discard(task.as_ref(), delivered).await?;
        if child && task.is_none() {
            task = self
                .delegate(&chat, &delivered.message_id, wait, args.wake, chat.title.as_deref())
                .await?;
        }
        Box::pin(self.note_handed(index, &chat.id, None, true)).await;
        result["sent"] = delivered.receipt;
        if let Some(task) = &task {
            task.describe(&mut result, wait);
        }
        let pending = Arc::new(PendingTurn {
            baseline,
            start: TurnStart {
                after_message: Some(delivered.message_id),
            },
        });
        self.pending_turns
            .lock()
            .await
            .insert(chat.id.clone(), pending.clone());
        if wait {
            // The message is on its way: not being able to watch the turn
            // must not read as not having sent it.
            let turn = self
                .await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                .await;
            if let Some(task) = &task {
                self.after_wait(task, turn.as_ref().ok(), &mut result).await;
            }
            result["turn"] = turn.unwrap_or_else(|error| {
                json!({
                    "outcome": "unknown",
                    "followError": format!("{error:#}"),
                    "replies": [],
                })
            });
        }
        Ok(result)
    }

    async fn wait_for_turn(&self, args: WaitArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let pending = self.pending_turns.lock().await.get(&chat.id).cloned();
        let turn = match pending {
            Some(pending) => {
                self.await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                    .await?
            }
            None => {
                self.await_turn(
                    &chat,
                    None,
                    false,
                    wait_duration(args.timeout_secs),
                    TurnStart::default(),
                )
                .await?
            }
        };
        self.acknowledge_turn(&chat, &turn).await;
        Ok(json!({ "chatId": chat.id, "title": chat.title, "turn": turn }))
    }

    async fn archive_chat(&self, args: ArchiveArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let archived = args.archived.unwrap_or(true);
        if archived {
            self.acknowledge_turn(&chat, &json!({ "outcome": "interrupted" })).await;
        }
        self.zeron
            .mutate(json!({ "op": "setChatArchived", "chatId": chat.id, "archived": archived }))
            .await?;
        Ok(json!({ "chatId": chat.id, "title": chat.title, "archived": archived }))
    }

    /// The other bots here, as a sender needs them: an address and whether it
    /// can be reached from this device.
    async fn list_bots(&self) -> anyhow::Result<Value> {
        let listed = self
            .zeron
            .call_rpc(methods::LIST_BOTS, json!({}))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to list bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let me = self.zeron.origin().bot_id.clone();
        let mut bots = listed["bots"].as_array().cloned().unwrap_or_default();
        bots.retain(|bot| bot["id"].as_str() != me.as_deref());
        Ok(json!({ "bots": bots }))
    }

    /// Write to another bot. The engine signs it with the calling chat's bot
    /// (`ZERON_BOT_ID`), so nothing here says who is writing; what it refuses
    /// comes back as this tool's error, which the sender reads inside its own
    /// turn.
    async fn message_bot(&self, args: MessageBotArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin();
        let me = origin
            .bot_id
            .clone()
            .context("message_bot only works from a bot's own conversation")?;
        anyhow::ensure!(!args.text.trim().is_empty(), "a bot message needs text");
        let mut params = json!({
            "text": args.text,
            "fromChatId": origin.chat_id.clone().unwrap_or_default(),
        });
        if let Some(bot) = args.bot.as_deref().filter(|b| !b.trim().is_empty()) {
            params["bot"] = json!(bot);
        }
        if let Some(bot_id) = args.bot_id.as_deref().filter(|b| !b.trim().is_empty()) {
            params["botId"] = json!(bot_id);
        }
        if let Some(name) = args.name.as_deref().filter(|n| !n.trim().is_empty()) {
            params["name"] = json!(name);
        }
        if args.bot.is_none() && args.bot_id.is_none() && args.name.is_none() {
            anyhow::bail!("name the bot to write to (list_bots shows them)");
        }
        if args.reply {
            params["reply"] = json!(true);
        }
        if args.expects_reply {
            params["expectsReply"] = json!(true);
        }
        if let Some(id) = args
            .expectation_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            params["expectationId"] = json!(id);
        }
        let chat = args
            .chat
            .as_deref()
            .or(args.chat_id.as_deref())
            .map(str::trim)
            .filter(|chat| !chat.is_empty());
        if let Some(chat) = chat {
            // Naming a chat id that is not there yet makes it as that bot's own
            // chat (issue #470): a delegation's first message, or a fresh task
            // in its own chat.
            params["chat"] = json!(chat);
            params["createChat"] = json!(true);
        }
        let sent = self
            .zeron
            .call_rpc(methods::MESSAGE_BOT, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to message bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let note = if args.reply {
            if sent["expectationClosed"].is_string() {
                "Queued, and that closes the wait you were answering. Don't wait for another \
                 answer: carry on with your own work."
            } else {
                "Queued. It reads as your reply; no open wait between you two was closed by it, so \
                 pass `expectationId` next time (the `[reply requested: …]` block names it)."
            }
        } else if args.expects_reply && sent["expectationId"].is_string() {
            "Queued, and the wait is on the ledger. Its answer comes back to you later as a turn \
             starting `[reply from …]`; if it goes quiet, you are woken with `[owed]`. Don't wait \
             inside this turn."
        } else {
            "Queued. It goes to that bot's next turn in the chat `chatId` names (with no `chat`, \
             that is a new chat it opened — keep this `chatId` and pass it as `chat` on \
             follow-ups); its answer, if it writes one, comes back to you later as a turn starting \
             `[reply from …]`. Don't wait for \
             it, and pass that same `chat` on a follow-up so the work continues in it."
        };
        Ok(json!({
            "botId": sent["botId"],
            "chatId": sent["chatId"],
            "delivered": "queued",
            "expectationId": sent["expectationId"],
            "waitClosed": sent["expectationClosed"],
            "note": note,
            "me": me,
        }))
    }

    /// Open a collaboration thread and invite bots into it. The engine signs
    /// the host as this conversation's bot, so nothing here says who is
    /// opening it; the new chat is the conversation's child, on its device and
    /// in its project.
    async fn start_collaboration(&self, args: StartCollaborationArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin();
        anyhow::ensure!(
            origin.collaboration.is_none(),
            "start_collaboration only works from a bot's own conversation"
        );
        anyhow::ensure!(!args.title.trim().is_empty(), "a collaboration needs a title");
        anyhow::ensure!(
            !args.members.is_empty(),
            "name at least one bot to invite (list_bots shows them)"
        );
        // One string per name, so a model may use whichever it read.
        let members: Vec<Value> = args
            .members
            .iter()
            .map(|member| {
                let mut named = serde_json::Map::new();
                if let Some(bot) = member.bot.as_deref().filter(|b| !b.trim().is_empty()) {
                    named.insert("bot".into(), json!(bot));
                }
                if let Some(bot_id) = member.bot_id.as_deref().filter(|b| !b.trim().is_empty()) {
                    named.insert("botId".into(), json!(bot_id));
                }
                if let Some(name) = member.name.as_deref().filter(|n| !n.trim().is_empty()) {
                    named.insert("name".into(), json!(name));
                }
                Value::Object(named)
            })
            .collect();
        let sent = self
            .zeron
            .call_rpc(
                methods::START_COLLABORATION,
                {
                    let mut params = json!({
                        "title": args.title,
                        "brief": args.brief,
                        "members": members,
                    });
                    // The outcome's role is the opener's call (issue #303); the
                    // engine reads it once and refuses an unknown one.
                    if let Some(mode) = args
                        .outcome_mode
                        .as_deref()
                        .map(str::trim)
                        .filter(|mode| !mode.is_empty())
                    {
                        params["outcomeMode"] = json!(mode);
                    }
                    params
                },
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for collaboration threads: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "id": sent["id"],
            "chatId": sent["chatId"],
            "collaboration": sent["collaboration"],
            "invited": sent["invited"],
            "outcomeMode": sent["collaboration"]["outcomeMode"],
            "note": "Opened. The invited bots were woken in the shared thread with your brief; \
                     their answers come back to you as `[collaboration from …]` turns. Carry on \
                     with your own work — don't poll — and close the thread with \
                     `collaboration_close` when it is settled.",
        }))
    }

    /// Hand the turn to one member in a collaboration thread. The engine takes
    /// the speaker from the ledger (whose turn it is), never from this call.
    /// `text` is normally absent (issue #254): what the member said is its own
    /// turn's final message, and this call only addresses and hands over.
    async fn collaboration_say(&self, args: CollaborationSayArgs) -> anyhow::Result<Value> {
        anyhow::ensure!(!args.to.trim().is_empty(), "name the member this turn is for");
        let mut params = json!({ "to": args.to });
        if !args.text.trim().is_empty() {
            params["text"] = json!(args.text);
        }
        if let Some(id) = args.collaboration_id.as_deref().filter(|id| !id.trim().is_empty()) {
            params["collaborationId"] = json!(id);
        }
        if args.expects_reply {
            params["expectsReply"] = json!(true);
        }
        if args.reply {
            params["reply"] = json!(true);
        }
        if let Some(id) = args.expectation_id.as_deref().filter(|id| !id.trim().is_empty()) {
            params["expectationId"] = json!(id);
        }
        let sent = self
            .zeron
            .call_rpc(methods::COLLABORATION_SAY, params)
            .await
            .map_err(|error| anyhow!("{error}"))?;
        Ok(json!({
            "turnId": sent["turnId"],
            "botId": sent["botId"],
            "botName": sent["botName"],
            "chatId": sent["chatId"],
            "botTurns": sent["botTurns"],
            "turnBudget": sent["turnBudget"],
            "expectationId": sent["expectationId"],
            "expectationClosed": sent["expectationClosed"],
            "alreadyClosed": sent["alreadyClosed"],
            "note": "Addressed: that member is woken in this thread once your turn ends, and it \
                     reads what you said as your final message. Don't wait here — write what is \
                     still yours to say and end your turn.",
        }))
    }

    /// Decline this thread's invitation: a turn for the host, not silence.
    async fn collaboration_decline(&self, args: CollaborationDeclineArgs) -> anyhow::Result<Value> {
        let mut params = json!({ "reason": args.reason });
        if let Some(id) = args.collaboration_id.as_deref().filter(|id| !id.trim().is_empty()) {
            params["collaborationId"] = json!(id);
        }
        let sent = self
            .zeron
            .call_rpc(methods::DECLINE_COLLABORATION, params)
            .await
            .map_err(|error| anyhow!("{error}"))?;
        Ok(json!({
            "collaboration": sent["collaboration"],
            "hostTold": sent["hostTold"],
            "note": "Declined, and the host was told as a turn. Say in your own conversation why \
                     you did not take it, if the person should know.",
        }))
    }

    /// Close the thread, as its host.
    async fn collaboration_close(&self, args: CollaborationCloseArgs) -> anyhow::Result<Value> {
        let mut params = json!({});
        if let Some(id) = args.collaboration_id.as_deref().filter(|id| !id.trim().is_empty()) {
            params["collaborationId"] = json!(id);
        }
        if !args.reason.trim().is_empty() {
            params["reason"] = json!(args.reason.trim());
        }
        let sent = self
            .zeron
            .call_rpc(methods::CLOSE_COLLABORATION, params)
            .await
            .map_err(|error| anyhow!("{error}"))?;
        Ok(json!({
            "collaboration": sent["collaboration"],
            "hostTold": sent["hostTold"],
            "note": "Closed and archived. Your own conversation is woken with how it ended and \
                     the thread's last words, so the report to the person happens there — they \
                     do not read the thread.",
        }))
    }

    /// The collaboration threads this device knows.
    async fn collaborations(&self, args: CollaborationsArgs) -> anyhow::Result<Value> {
        let open_only = args.open_only.unwrap_or(true);
        let bot_id = args
            .bot_id
            .or_else(|| self.zeron.origin().bot_id.clone())
            .filter(|id| !id.trim().is_empty());
        let mut params = json!({ "openOnly": open_only });
        if let Some(bot_id) = bot_id {
            params["botId"] = json!(bot_id);
        }
        let listed = self
            .zeron
            .call_rpc(methods::LIST_COLLABORATIONS, params)
            .await
            .map_err(|error| anyhow!("{error}"))?;
        Ok(listed)
    }

    /// The waits this conversation is holding: what it asked and has no answer
    /// to yet, with the id, the bot, and how long each has waited.
    async fn reply_expectations(&self, args: ReplyExpectationsArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin();
        origin
            .bot_id
            .clone()
            .context("reply_expectations only works from a bot's own conversation")?;
        let mut params = json!({ "limit": args.limit.unwrap_or(50) });
        if args.include_closed {
            params["includeClosed"] = json!(true);
        }
        let listed = self
            .zeron
            .call_rpc(methods::LIST_REPLY_EXPECTATIONS, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to track reply expectations: \
                     update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let names = self.bot_names().await;
        let now = chrono::Utc::now();
        let rows: Vec<Value> = listed["expectations"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|row| {
                let recipient = row["recipientBotId"].as_str().unwrap_or_default();
                let to = names
                    .get(recipient)
                    .cloned()
                    .unwrap_or_else(|| recipient.to_string());
                let minutes = row["createdAt"]
                    .as_str()
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| {
                        now.signed_duration_since(at.with_timezone(&chrono::Utc))
                            .num_minutes()
                            .max(0)
                    })
                    .unwrap_or(0);
                json!({
                    "id": row["id"],
                    "to": to,
                    "toBotId": recipient,
                    "subject": zeron_proto::reply_expectation::preview(
                        row["subject"].as_str().unwrap_or_default()
                    ),
                    "status": row["status"],
                    "askedAt": row["createdAt"],
                    "waiting": elapsed(minutes),
                    "waitingMinutes": minutes,
                    "lastRaisedAt": row["wake"]["lastWakeAt"],
                    "raisedCount": row["wake"]["count"],
                    "checkAt": row["checkAt"],
                    "endedAs": row["closing"]["resolution"],
                    "endedBecause": row["closing"]["note"],
                })
            })
            .collect();
        Ok(json!({
            "expectations": rows,
            "note": "These are the questions you asked and are still waiting on. Don't wait inside \
                     a turn for any of them: an answer arrives as a `[reply from …]` turn, a \
                     decline as `[declined by …]`, and a quiet wait as `[owed]`. Close one you no \
                     longer need with `cancel_reply`.",
        }))
    }

    /// Say this conversation will not answer a question put to it.
    async fn decline_reply(&self, args: DeclineReplyArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin();
        let me = origin
            .bot_id
            .clone()
            .context("decline_reply only works from a bot's own conversation")?;
        let mut params = json!({
            "expectationId": args.expectation_id,
            "fromChatId": origin.chat_id.clone().unwrap_or_default(),
        });
        if let Some(reason) = args.reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            params["reason"] = json!(reason);
        }
        let closed = self
            .zeron
            .call_rpc(methods::DECLINE_REPLY, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to decline replies: update \
                     Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let already = closed["alreadyClosed"] == json!(true);
        Ok(json!({
            "expectationId": closed["expectation"]["id"],
            "status": closed["expectation"]["status"],
            "senderTold": closed["senderTold"],
            "note": if already {
                "That wait was already closed; nothing changed."
            } else if closed["senderTold"] == json!(true) {
                "Declined. The bot that asked is told, and the person sees the wait end."
            } else {
                "Declined. The bot that asked could not be told just now, but the wait is closed \
                 on the ledger."
            },
            "me": me,
        }))
    }

    /// Close a wait of this conversation's own: the answer stopped mattering.
    async fn cancel_reply(&self, args: CancelReplyArgs) -> anyhow::Result<Value> {
        let origin = self.zeron.origin();
        let me = origin
            .bot_id
            .clone()
            .context("cancel_reply only works from a bot's own conversation")?;
        let cancelled = self
            .zeron
            .call_rpc(
                methods::CANCEL_REPLY,
                json!({
                    "expectationId": args.expectation_id,
                    "fromChatId": origin.chat_id.clone().unwrap_or_default(),
                }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to cancel replies: update \
                     Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "expectationId": cancelled["expectation"]["id"],
            "status": cancelled["expectation"]["status"],
            "alreadyClosed": cancelled["alreadyClosed"],
            "note": "Cancelled: it stops being raised back to you and leaves the waiting row. The \
                     other bot is not told; if it answers anyway, that turn still reaches you.",
            "me": me,
        }))
    }

    /// Ids to names, for rows that name a bot: one list, best effort — a row
    /// with an unresolved id still reads (it shows the id).
    async fn bot_names(&self) -> std::collections::HashMap<String, String> {
        let listed = match self.zeron.call_rpc(methods::LIST_BOTS, json!({})).await {
            Ok(listed) => listed,
            Err(_) => return Default::default(),
        };
        listed["bots"]
            .as_array()
            .map(|bots| {
                bots.iter()
                    .filter_map(|bot| {
                        Some((
                            bot["id"].as_str()?.to_string(),
                            bot["name"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn show_visual(&self, args: ShowVisualArgs) -> anyhow::Result<Value> {
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("show_visual only works from an agent Crosspond launched in a chat")?;
        let assets = read_visual_assets(&args.assets).await?;
        let shown = self
            .zeron
            .call(
                zeron_rpc::methods::PUBLISH_VISUAL,
                json!({
                    "chatId": chat_id,
                    "title": args.title,
                    "script": args.script,
                    "assets": assets,
                }),
            )
            .await?;
        Ok(json!({
            "visual": shown,
            "message": "Shown to the reader above your reply. Don't mention or describe the visual; reply with only what it doesn't already say.",
        }))
    }

    async fn show_image(&self, args: ShowImageArgs) -> anyhow::Result<Value> {
        use base64::Engine as _;
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("show_image only works from an agent Crosspond launched in a chat")?;
        let bytes = read_image(&args.path).await?;
        let name = std::path::Path::new(&args.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let shown = self
            .zeron
            .call(
                zeron_rpc::methods::PUBLISH_IMAGE,
                json!({
                    "chatId": chat_id,
                    "name": name,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
            )
            .await?;
        Ok(json!({
            "image": shown,
            "message": "Shown to the reader above your reply. Don't mention or describe the image; reply with only what it doesn't already show.",
        }))
    }

    async fn wait_on_background(&self, args: WaitOnBackgroundArgs) -> anyhow::Result<Value> {
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("wait_on_background only works from an agent Crosspond launched in a chat")?;
        let waiting = args.waiting.unwrap_or(true);
        let marked = self
            .zeron
            .call(
                zeron_rpc::methods::AWAIT_BACKGROUND,
                json!({ "chatId": chat_id, "taskIds": args.task_ids, "waiting": waiting }),
            )
            .await?;
        let none_matched = marked["matched"].as_array().is_none_or(Vec::is_empty);
        let message = if none_matched {
            "None of those are running background tasks of yours now (they may have ended): nothing is waited on."
        } else if waiting {
            "This chat reads as waiting on that work after your turn, until it ends and you're woken."
        } else {
            "No longer waited on."
        };
        Ok(json!({
            "matched": marked["matched"],
            "unmatched": marked["unmatched"],
            "message": message,
        }))
    }

    async fn interrupt_chat(&self, args: ActArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let command_id = self
            .zeron
            .queue_command(&chat.id, &SessionCommandPayload::Interrupt {})
            .await?;
        // (Its own doing: nothing to tell it of.)
        self.acknowledge_turn(&chat, &json!({ "outcome": "interrupted" })).await;
        Ok(json!({ "chatId": chat.id, "commandId": command_id }))
    }

    async fn respond_to_input(&self, args: RespondArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let request_id = match args.request_id {
            Some(id) => id,
            None => self
                .zeron
                .window_of(&chat, TranscriptWindow::tail(1))
                .await?
                .info
                .pending_input
                .map(|p| p.request_id)
                .ok_or_else(|| {
                    anyhow::anyhow!("chat {} has no pending question", short(&chat.id))
                })?,
        };
        if args.answers.is_empty() {
            anyhow::bail!("answers is empty");
        }
        let answers = args
            .answers
            .into_iter()
            .map(|a| UserInputAnswer {
                question_id: a.question_id,
                labels: a.labels,
            })
            .collect();
        let command_id = self
            .zeron
            .queue_command(
                &chat.id,
                &SessionCommandPayload::RespondInput {
                    request_id: request_id.clone(),
                    answers,
                
                    actor: None,
                    grant: None,
                },
            )
            .await?;
        Ok(json!({ "chatId": chat.id, "requestId": request_id, "commandId": command_id }))
    }

    // ---- shared pieces -------------------------------------------------------

    /// Prefix the sender's identity when this server speaks for a chat, so
    /// the receiving agent (and the human reading that transcript) can tell
    /// an agent-to-agent message from a typed one. Reply instructions always
    /// use the full id: display prefixes need not uniquely identify a chat.
    async fn attribute(&self, target: &Chat, text: &str, notice: bool) -> String {
        let Some(origin_id) = self.zeron.origin().chat_id.as_deref() else {
            return text.to_owned();
        };
        if origin_id == target.id {
            return text.to_owned();
        }
        let title = match self.zeron.resolve_chat(origin_id).await {
            Ok(chat) => chat.title,
            Err(_) => None,
        };
        let label = match title {
            Some(title) if !title.trim().is_empty() => {
                format!("{} ({})", title.trim(), short(origin_id))
            }
            _ => short(origin_id).to_owned(),
        };
        if notice {
            zeron_proto::agent_messages::notice_message(&label, origin_id, text)
        } else {
            zeron_proto::agent_messages::agent_message(&label, origin_id, text)
        }
    }

    /// Pick and perform the delivery the composer would. The message is
    /// `new_message_id` (a held one takes its row's id instead).
    #[allow(clippy::too_many_arguments)]
    async fn deliver(
        &self,
        chat: &Chat,
        space: Option<&Space>,
        harnesses: &[HarnessInfo],
        session: Option<&Session>,
        text: String,
        mode: &str,
        new_message_id: String,
    ) -> anyhow::Result<Delivered> {
        let harness = chat
            .config
            .as_ref()
            .map(|c| c.harness)
            .map_or_else(|| default_harness(harnesses), Ok)?;
        let (status, _) = status_of(session);
        // A quiet tool call can outlive the UI's stale-status window. Route
        // through steering and let the host decide whether a live run exists.
        let live = session.map(|s| s.status).unwrap_or(SessionStatus::Idle);
        let chosen = match mode {
            "auto" => match live {
                SessionStatus::Idle | SessionStatus::Errored => "run",
                SessionStatus::Working => "steer",
                SessionStatus::AwaitingInput => anyhow::bail!(
                    "chat {} is waiting for an answer; use respond_to_input (or mode 'queue' to hold this message for after the turn)",
                    short(&chat.id)
                ),
            },
            "run" | "steer" | "queue" => mode,
            other => anyhow::bail!("unknown mode {other:?}; expected auto, run, steer, or queue"),
        };
        let (id, message_id) = match chosen {
            "run" => {
                let config = chat.config.clone();
                let cwd = chat
                    .cwd
                    .clone()
                    .or_else(|| space.map(|s| s.path.clone()))
                    .unwrap_or_else(|| "~".into());
                let request = RunRequest {
                    reply_to: None,
                    mcp: None,
                    prompt: text,
                    harness: Some(harness),
                    model: config.as_ref().and_then(|c| c.model.clone()),
                    reasoning: config.as_ref().and_then(|c| c.reasoning),
                    model_options: config
                        .as_ref()
                        .map(|c| c.model_options.clone())
                        .unwrap_or_default(),
                    cwd,
                    sandbox: config
                        .as_ref()
                        .map(|c| c.sandbox)
                        .unwrap_or(SandboxLevel::WorkspaceWrite),
                    auto_approve: false,
                    access: config.as_ref().map(|c| c.access).unwrap_or_default(),
                    plan: config.as_ref().is_some_and(|c| c.plan),
                    code_mode: false,
                    zeron_mcp_only: false,
                    resume: None,
                    attachments: Vec::new(),
                    worktree: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                };
                let id = self
                    .zeron
                    .queue_command(
                        &chat.id,
                        &SessionCommandPayload::Run {
                            request,
                            message_id: new_message_id.clone(),
                        },
                    )
                    .await?;
                (id, new_message_id)
            }
            "steer" => {
                let id = self
                    .zeron
                    .queue_command(
                        &chat.id,
                        &SessionCommandPayload::Steer {
                            prompt: text,
                            message_id: Some(new_message_id.clone()),
                        },
                    )
                    .await?;
                (id, new_message_id)
            }
            // A held message keeps its row's id when it's sent.
            _ => {
                let id = self.zeron.queue_message(&chat.id, &text).await?;
                (id.clone(), id)
            }
        };
        Ok(Delivered {
            receipt: json!({
                "delivery": chosen,
                "id": id,
                "chatStatusAtSend": status,
            }),
            message_id,
        })
    }

    async fn await_pending_turn(
        &self,
        chat: &Chat,
        pending: Arc<PendingTurn>,
        timeout: Duration,
    ) -> anyhow::Result<Value> {
        let turn = self
            .await_turn(
                chat,
                pending.baseline.as_ref(),
                true,
                timeout,
                pending.start.clone(),
            )
            .await?;
        if turn["timedOut"] == false {
            let mut turns = self.pending_turns.lock().await;
            // A concurrent send may already have installed a newer baseline.
            if turns
                .get(&chat.id)
                .is_some_and(|p| Arc::ptr_eq(p, &pending))
            {
                turns.remove(&chat.id);
            }
        }
        Ok(turn)
    }

    /// Wait, then report the outcome with the assistant messages that
    /// are not in `start`'s baseline.
    async fn await_turn(
        &self,
        chat: &Chat,
        baseline: Option<&Session>,
        expect_turn: bool,
        timeout: Duration,
        start: TurnStart,
    ) -> anyhow::Result<Value> {
        let deadline = Instant::now() + timeout;
        let (mut outcome, session) = self
            .zeron
            .wait_for_turn(chat, baseline, expect_turn, timeout)
            .await?;
        // Registry session updates can arrive before the separate transcript
        // doc: follow it until the reply lands, inside the same deadline.
        let mut pending_input = None;
        let mut replies: Vec<RenderedMessage> = Vec::new();
        let mut follow = None;
        let mut transcript_error: Option<String> = None;
        let mut failing_since: Option<Instant> = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if outcome == TurnOutcome::Completed && expect_turn && transcript_error.is_none() {
                    outcome = TurnOutcome::TimedOut;
                }
                break;
            }
            let next = tokio::time::timeout(remaining, async {
                if follow.is_none() {
                    follow = Some(
                        self.zeron
                            .follow_transcript(&chat.id, Some(&chat.device_id), start.window())
                            .await?,
                    );
                }
                match follow.as_mut() {
                    Some(follow) => follow.next().await,
                    None => Ok(()),
                }
            })
            .await;
            match next {
                Err(_) => continue, // Out of time: the top of the loop settles it.
                Ok(Err(error)) => {
                    // A stream that ends after reading fine is a lifecycle
                    // boundary (the same contract as the UI's): attach again.
                    if follow.take().is_some_and(|f: TranscriptFollow| f.opened()) {
                        tokio::time::sleep(Duration::from_millis(300).min(remaining)).await;
                        continue;
                    }
                    // Not the send's failure. Say so if it doesn't come back.
                    transcript_error = Some(format!("{error:#}"));
                    let since = *failing_since.get_or_insert_with(Instant::now);
                    if !expect_turn
                        || outcome != TurnOutcome::Completed
                        || since.elapsed() >= FOLLOW_GRACE
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300).min(remaining)).await;
                    continue;
                }
                Ok(Ok(())) => {
                    transcript_error = None;
                    failing_since = None;
                }
            }
            let Some(view) = follow.as_ref().map(|f| f.view()) else {
                continue;
            };
            pending_input = view.info.pending_input.map(|p| json!(p));
            replies = render_entries(&view.entries, RenderOptions::default())
                .into_iter()
                .filter(|m| m.role == zeron_doc::MessageRole::Assistant)
                .collect();
            if !expect_turn
                || outcome != TurnOutcome::Completed
                || replies
                    .iter()
                    .any(|m| m.status != Some(zeron_doc::MessageStatus::Streaming))
            {
                break;
            }
        }
        let now = chrono::Utc::now();
        let status = zeron_proto::view::display_status(chat, session.as_ref(), now);
        let stale = session
            .as_ref()
            .is_some_and(|s| zeron_proto::view::session_stale(s, now));
        let mut turn = json!({
            "outcome": outcome,
            "status": status,
            "sessionStatus": session.as_ref().map(|s| s.status),
            "lastTurnOutcome": session.as_ref().and_then(|s| s.last_turn_outcome),
            "statusStale": stale,
            "terminalActivity": session.as_ref().and_then(|s| s.terminal_activity.as_ref()),
            "timedOut": outcome == TurnOutcome::TimedOut,
            "pendingInput": if stale { None } else { pending_input },
            "replies": replies,
        });
        if let Some(error) = transcript_error {
            turn["transcriptError"] = json!(error);
        }
        Ok(turn)
    }
}

/// claude-code when it is ready here, else the first ready harness — a
/// provider that is installed but signed out only when nothing else is.
fn default_harness(harnesses: &[HarnessInfo]) -> anyhow::Result<HarnessId> {
    let real = |h: &&HarnessInfo| h.id != HarnessId::Mock;
    harnesses
        .iter()
        .find(|h| h.id == HarnessId::ClaudeCode && h.connected())
        .or_else(|| harnesses.iter().filter(real).find(|h| h.connected()))
        .or_else(|| {
            harnesses
                .iter()
                .find(|h| h.id == HarnessId::ClaudeCode && h.available())
        })
        .or_else(|| {
            harnesses
                .iter()
                .find(|h| h.available() && h.id != HarnessId::Mock)
        })
        .map(|h| h.id)
        .ok_or_else(|| {
            anyhow::anyhow!("no harness is available on this device (see list_harnesses)")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zeron::Origin;
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::sync::Mutex;
    use zeron_rpc::{RpcError, RpcReply, RpcService, memory_client, methods};

    /// Issue #470: `message_bot` describes one-to-one delegation as the target
    /// bot's own chat, and leaves collaboration threads to what involves several
    /// bots or the person.
    #[test]
    fn the_mail_description_makes_one_to_one_delegation_a_chat() {
        assert!(
            MESSAGE_BOT_DESCRIPTION.contains("A one-to-one delegation defaults to this, not to a \
             collaboration thread"),
            "{MESSAGE_BOT_DESCRIPTION}"
        );
        assert!(
            MESSAGE_BOT_DESCRIPTION.contains("pass it as `chat` on every follow-up"),
            "follow-ups reuse the chat: {MESSAGE_BOT_DESCRIPTION}"
        );
        assert!(
            MESSAGE_BOT_DESCRIPTION.contains("With no `chat`, this opens a new user-facing chat"),
            "the default opens a new chat: {MESSAGE_BOT_DESCRIPTION}"
        );
        assert!(
            START_COLLABORATION_DESCRIPTION.contains("This is not how you hand work to one bot"),
            "{START_COLLABORATION_DESCRIPTION}"
        );
        assert!(
            START_COLLABORATION_DESCRIPTION.contains("more than one other bot"),
            "the thread keeps its multi-party role: {START_COLLABORATION_DESCRIPTION}"
        );
        assert!(
            !START_COLLABORATION_DESCRIPTION.contains("the default for anything"),
            "the thread is no longer the default transport: {START_COLLABORATION_DESCRIPTION}"
        );
    }

    /// Issue #470: the schema offers the target bot's chat, and the flag that
    /// makes the first one — so a caller can spawn or reuse it deliberately.
    #[test]
    fn the_mail_schema_offers_the_target_bots_chat() {
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.name == MESSAGE_BOT)
            .expect("the tool is in the catalog");
        let properties = &tool.input_schema["properties"];
        assert!(properties.get("chat").is_some(), "the schema names chat: {properties}");
    }

    /// Issue #303: what a collaboration's outcome is *for* is the opener's
    /// declaration — the tool says which mode fits which reason, and the schema
    /// keeps the two names a model may pass.
    #[test]
    fn the_open_description_says_what_the_outcome_is_for() {
        assert!(
            START_COLLABORATION_DESCRIPTION.contains("pure delegation"),
            "{START_COLLABORATION_DESCRIPTION}"
        );
        assert!(
            START_COLLABORATION_DESCRIPTION.contains("no turn of yours runs after it"),
            "{START_COLLABORATION_DESCRIPTION}"
        );
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.name == START_COLLABORATION)
            .expect("the tool is in the catalog");
        let mode = &tool.input_schema["properties"]["outcomeMode"];
        assert_eq!(mode["enum"], json!(["input", "passthrough"]), "{mode}");
        assert_eq!(mode["default"], json!("input"), "{mode}");
        assert!(
            !tool.input_schema["required"]
                .as_array()
                .unwrap_or(&Vec::new())
                .iter()
                .any(|field| field == "outcomeMode"),
            "the declaration is optional: {}",
            tool.input_schema
        );
    }

    /// The declaration reaches the engine under the name the schema declares
    /// (issue #303): a host that follows its own tool declaration must not have
    /// the mode silently dropped, or it gets the relay turn it asked to avoid.
    #[tokio::test]
    async fn opening_a_collaboration_carries_the_outcome_mode_it_was_given() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
    async fn open(
        tools: &Tools,
        world: &Arc<World>,
        extra: Option<(&str, serde_json::Value)>,
    ) -> (Value, Vec<Value>) {
        let mut args = json!({ "title": "check the invoices", "members": [{ "bot": "bo" }] });
        if let Some((key, value)) = extra {
            args[key] = value;
        }
        let reply = tools.call(START_COLLABORATION, args).await.expect("opened");
        let sent: Vec<Value> = world
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == methods::START_COLLABORATION)
            .map(|(_, params)| params.clone())
            .collect();
        (reply, sent)
    }

    let (reply, sent) = open(&tools, &world, Some(("outcomeMode", json!("passthrough")))).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["outcomeMode"], json!("passthrough"), "{}", sent[0]);
    assert_eq!(reply["outcomeMode"], json!("passthrough"), "{reply}");

    // The struct's own spelling works too: one name is enough, but not the
    // only one a caller may have read.
    let (snake, sent) = open(&tools, &world, Some(("outcome_mode", json!("input")))).await;
    assert_eq!(sent[1]["outcomeMode"], json!("input"), "{}", sent[1]);
    assert_eq!(snake["outcomeMode"], json!("input"), "{snake}");

    // Left out, the declaration is not sent at all: the engine's default is
    // `input`, and the tool does not invent one.
    let (default, sent) = open(&tools, &world, None).await;
    assert_eq!(sent[2].get("outcomeMode"), None, "{}", sent[2]);
    assert_eq!(default["outcomeMode"], json!("input"), "{default}");
    }

    /// Two devices with distinct catalogs and repeated project paths, plus
    /// two chats with a two-message transcript. Writes are recorded for assertions.
    #[derive(Default)]
    struct World {
        writes: Mutex<Vec<(String, Value)>>,
        /// Which chat each request became (`NoteHanded`).
        handed: Mutex<Vec<Value>>,
        dispatch_barrier: Option<tokio::sync::Barrier>,
        beta_parent: Option<String>,
        /// Adds two more chats below Beta: Beta → Gamma → Delta.
        deep: bool,
        /// `ListAgentAccounts` reply; absent = the method is unknown.
        accounts: Option<Value>,
        remote_accounts: Option<Value>,
        beta_remote: bool,
        /// `dev-remote` is asleep: every read addressed to it fails, the way
        /// a dial to a sleeping Cloud machine does.
        remote_dark: bool,
        extra_chats: Vec<Value>,
        catalog_error: Option<&'static str>,
        reads: Mutex<Vec<(String, Value)>>,
        /// Rows `add_project` registered: `WatchSpaces` serves the fixture plus
        /// these, so a second call sees the project the first one made.
        added: Mutex<Vec<Value>>,
        /// `DeviceStats` reply; absent = an engine without the method.
        stats: Option<Value>,
        /// `GetBotModelDefault` reply's `backend`; absent = no default set.
        bot_default: Option<Value>,
        /// The engine is reviewing a judged stage: a review thread exists and
        /// has already recorded a verdict for `review` (issue #240).
        reviewing: bool,
    }

    fn stream(item: Value) -> RpcReply {
        RpcReply::Stream(futures::stream::iter(vec![item]).boxed())
    }

    #[async_trait]
    impl RpcService for World {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            if matches!(
                method,
                methods::LIST_HARNESSES | methods::LIST_MODELS | methods::LIST_AGENT_ACCOUNTS
            ) {
                self.reads
                    .lock()
                    .unwrap()
                    .push((method.into(), params.clone()));
                if self.catalog_error == Some(method) {
                    return Err(RpcError::Failed("catalog unavailable".into()));
                }
            }
            let remote = params["targetDeviceId"] == "dev-remote";
            if remote && self.remote_dark && method != methods::LIST_HARNESSES {
                self.reads
                    .lock()
                    .unwrap()
                    .push((method.into(), params.clone()));
                return Err(RpcError::Transport(
                    "peer dev-remote: device is offline (no recent presence)".into(),
                ));
            }
            Ok(match method {
                methods::LOCAL_DEVICE => RpcReply::Value(json!({ "deviceId": "dev-local" })),
                methods::ENGINE_INFO => RpcReply::Value(json!({
                    "deviceId": "dev-local", "workspaceScope": "local"
                })),
                methods::WATCH_DEVICES => stream(json!([{
                    "id": "dev-local", "name": "Laptop", "platform": "linux",
                    "lastSeenAt": null
                }, {"id": "dev-remote", "name": "Worker", "platform": "linux", "lastSeenAt": null}])),
                methods::WATCH_SPACES => {
                    let mut spaces = json!([{
                        "id": "space-1", "deviceId": "dev-local", "path": "/repo/comet",
                        "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                    }, {
                        "id": "space-remote", "deviceId": "dev-remote", "path": "/repo/comet",
                        "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                    }, {
                        "id": "space-unique", "deviceId": "dev-remote", "path": "/repo/unique",
                        "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                    }]);
                    for row in self.added.lock().unwrap().iter() {
                        spaces.as_array_mut().unwrap().push(row.clone());
                    }
                    stream(spaces)
                }
                methods::WATCH_CHATS => {
                    let mut chats = json!([
                    {
                        "id": "chat-alpha-1", "deviceId": "dev-local", "title": "Alpha",
                        "archived": false, "spaceId": "space-1",
                        "config": { "harness": "claude-code", "model": "opus", "reasoning": null, "sandbox": "workspace-write" },
                        "createdAt": "2026-09-01T00:00:00Z"
                    },
                    {
                        "id": "chat-beta-2", "deviceId": if self.beta_remote { "dev-remote" } else { "dev-local" }, "title": "Beta",
                        "parentChatId": self.beta_parent,
                        "archived": false, "spaceId": "space-1",
                        "createdAt": "2026-09-02T00:00:00Z"
                    }
                    ]);
                    if self.deep {
                        for (id, title, parent) in [
                            ("chat-gamma-3", "Gamma", "chat-beta-2"),
                            ("chat-delta-4", "Delta", "chat-gamma-3"),
                        ] {
                            chats.as_array_mut().unwrap().push(json!({
                                "id": id, "deviceId": "dev-local", "title": title,
                                "parentChatId": parent, "archived": false, "spaceId": "space-1",
                                "createdAt": "2026-09-03T00:00:00Z"
                            }));
                        }
                    }
                    chats
                        .as_array_mut()
                        .unwrap()
                        .extend(self.extra_chats.clone());
                    stream(chats)
                }
                methods::LIST_AGENT_ACCOUNTS if remote && self.remote_accounts.is_some() => {
                    RpcReply::Value(self.remote_accounts.clone().unwrap())
                }
                methods::LIST_AGENT_ACCOUNTS if self.accounts.is_some() && !remote => {
                    RpcReply::Value(self.accounts.clone().unwrap())
                }
                methods::WATCH_SESSIONS => stream(json!([])),
                methods::REGISTER_DELEGATED_TASK => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "taskId": format!("task-{}", params["childChatId"].as_str().unwrap()),
                        "parentChatId": params["chatId"], "parentTurnId": "turn",
                        "childChatId": params["childChatId"], "targetDeviceId": "dev-local",
                        "messageId": params["messageId"], "harness": "claude-code", "title": "T",
                        "mode": params["mode"], "status": "queued",
                        "createdAt": "2026-09-01T00:00:00Z", "updatedAt": "2026-09-01T00:00:00Z",
                    }))
                }
                methods::NOTE_HANDED => {
                    self.handed.lock().unwrap().push(params.clone());
                    RpcReply::Value(json!({ "ok": true }))
                }
                methods::MEMORY_SEARCH => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "hits": [{
                            "botId": params["botId"],
                            "path": "pond.md",
                            "file": "/home/ada/memory/pond.md",
                            "snippet": "It lives in ~/dev/pond.",
                            "score": -1.5,
                        }],
                        "topics": ["deploys.md", "pond.md"],
                    }))
                }
                methods::LIST_BOTS => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    let include = params["includeBackend"] == json!(true);
                    let mut bots = json!([
                        { "id": "ada", "name": "Ada", "archived": false, "deviceId": "dev-local", "local": true },
                        { "id": "bo", "name": "Bo", "archived": false, "deviceId": "dev-local", "local": true },
                        { "id": "cy", "name": "Cy", "archived": true, "deviceId": "dev-local", "local": true },
                    ]);
                    if include {
                        let rows = bots.as_array_mut().unwrap();
                        rows[0]["backend"] = json!({ "harness": "mock", "model": "mock-1", "reasoning": null });
                        rows[0]["pinned"] = json!(true);
                        rows[1]["backend"] = json!({ "harness": "mock", "model": null, "reasoning": null });
                        rows[1]["pinned"] = json!(false);
                        rows[2]["backend"] = json!({ "harness": "mock", "model": "mock-1", "reasoning": null });
                        rows[2]["pinned"] = json!(true);
                    }
                    RpcReply::Value(json!({ "bots": bots }))
                }
                methods::LIST_ROLE_BINDINGS => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "roles": [{
                        "role": "implementer",
                        "subbotId": "sub-reviewer",
                        "model": null,
                        "templates": ["development"],
                    }] }))
                }
                methods::LINK_BOT_PROJECT | methods::UNLINK_BOT_PROJECT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    let linked = method == methods::LINK_BOT_PROJECT;
                    RpcReply::Value(json!({
                        "id": params["botId"],
                        "projects": if linked {
                            json!([{
                                "spaceId": "space-1",
                                "role": params.get("role").cloned().unwrap_or(Value::Null),
                            }])
                        } else {
                            json!([])
                        },
                    }))
                }
                methods::LIST_SUBBOTS => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "subbots": [
                    { "id": "sub-reviewer", "name": "Tester", "scope": "own",
                      "description": "Reviews a diff, never the author.",
                      "ownerBotId": "ada", "skills": ["review"], "readOnly": true,
                      "mcpServers": [], "doneAt": null },
                    { "id": "sub-worker", "name": "Worker", "scope": "own",
                      "ownerBotId": "ada", "skills": [], "readOnly": false,
                      "mcpServers": [], "doneAt": null },
                    ]}))
                }
                methods::CREATE_SUBBOT | methods::CONFIGURE_SUBBOT | methods::SET_ROLE_BINDING => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    match method {
                        methods::CREATE_SUBBOT => RpcReply::Value(json!({
                            "id": params["subbotId"], "name": params["name"],
                            "description": params["description"],
                            "scope": params["scope"], "ownerBotId": params["ownerBotId"],
                            "model": params["model"], "skills": params["skills"],
                            "readOnly": params["readOnly"],
                        })),
                        // (The account's list, keyed by role alone: no bot is
                        // named, because a role is the same job whichever bot's
                        // workflow runs it — issue #365.)
                        methods::SET_ROLE_BINDING => RpcReply::Value(json!({
                            "roles": if params.get("subbot").is_some() {
                                json!([{
                                    "role": params["role"],
                                    "subbotId": params["subbot"],
                                    "templates": ["development"],
                                }])
                            } else {
                                json!([])
                            },
                        })),
                        _ => RpcReply::Value(json!({
                            "id": params["subbotId"], "name": params["name"],
                            "skills": params["skills"],
                        })),
                    }
                }
                methods::MESSAGE_BOT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "turnId": "bot-turn-1",
                        // As the engine resolves it: an id, whatever the call named.
                        "botId": if params["name"] == "Bo" { "bo" } else { "ada" },
                        "chatId": "bo-chat",
                        "expectationId": params["expectsReply"]
                            .as_bool()
                            .map(|open| if open { json!("reply-expectation-1") } else { json!(null) })
                            .unwrap_or(json!(params["expectationId"])),
                        "expectationClosed": if params["reply"] == json!(true) {
                            json!("reply-expectation-1")
                        } else {
                            json!(null)
                        },
                    }))
                }
                methods::LIST_REPLY_EXPECTATIONS => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    let open = params["includeClosed"] != json!(true);
                    let mut rows = vec![json!({
                        "id": "reply-expectation-1",
                        "senderBotId": "ada",
                        "senderChatId": "ada-chat",
                        "recipientBotId": "bo",
                        "recipientChatId": "bo-chat",
                        "messageTurnId": "bot-turn-1",
                        "subject": "the pond test is red\ncan you look",
                        "status": "pending",
                        "checkAt": "2026-09-01T00:30:00Z",
                        "wake": { "count": 1, "lastWakeAt": "2026-09-01T00:30:00Z", "lastWakeTurnId": "bot-turn-4" },
                        "createdAt": "2026-09-01T00:00:00Z",
                        "updatedAt": "2026-09-01T00:30:00Z"
                    })];
                    if !open {
                        rows.push(json!({
                            "id": "reply-expectation-2",
                            "senderBotId": "ada",
                            "senderChatId": "ada-chat",
                            "recipientBotId": "cy",
                            "recipientChatId": "cy-chat",
                            "messageTurnId": "bot-turn-2",
                            "subject": "the deploy window",
                            "status": "declined",
                            "checkAt": "2026-09-01T01:00:00Z",
                            "closing": { "resolution": "declined", "note": "not my area", "at": "2026-09-01T00:10:00Z" },
                            "wake": { "count": 0, "lastWakeAt": null, "lastWakeTurnId": null },
                            "createdAt": "2026-09-01T00:05:00Z",
                            "updatedAt": "2026-09-01T00:10:00Z"
                        }));
                    }
                    RpcReply::Value(json!({ "expectations": rows }))
                }
                methods::DECLINE_REPLY | methods::CANCEL_REPLY => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    let declined = method == methods::DECLINE_REPLY;
                    RpcReply::Value(json!({
                        "expectation": {
                            "id": params["expectationId"],
                            "status": if declined { "declined" } else { "cancelled" },
                        },
                        "alreadyClosed": false,
                        "senderTold": declined,
                    }))
                }
                methods::UPDATE_DELEGATED_TASK => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "ok": params["taskId"] != "nope" }))
                }
                methods::NEW_BOT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": "bot-new",
                        "name": params["name"],
                        "deviceId": "dev-local",
                        "backend": {
                            "harness": params["harness"],
                            "model": params["model"],
                        },
                        "conversationChatId": "bot-new-chat",
                    }))
                }
                // The device's shared bot default, read-only: `backend` absent
                // when none is set, exactly as the engine answers (issue #85).
                methods::GET_BOT_MODEL_DEFAULT => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "backend": self.bot_default.clone() }))
                }
                methods::SET_BOT_MODEL_DEFAULT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "backend": params["backend"] }))
                }
                // The engine answers for whichever bot was named, and says
                // whether it is the settings bot (the one a delete refuses).
                methods::BOT_SETTINGS => {
                    self.reads.lock().unwrap().push((method.into(), params.clone()));
                    let key = params["bot"].as_str().unwrap_or("settings");
                    let (id, name) = match key {
                        "settings" => ("settings", "Settings"),
                        "ada" => ("ada", "Ada"),
                        other => (other, other),
                    };
                    let include = params
                        .get("includeAvailable")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let mut skills = json!({
                        "attached": [],
                        "private": [],
                        "missing": [],
                        "shadowed": [],
                    });
                    let mut mcp = json!({
                        "attached": [],
                        "missing": [],
                        "effective": [],
                    });
                    if include {
                        skills["available"] = json!([]);
                        skills["root"] = json!("/tmp/skills");
                        mcp["available"] = json!([]);
                        mcp["native"] = json!([]);
                    }
                    RpcReply::Value(json!({
                        "id": id,
                        "name": name,
                        "archived": false,
                        "archivedAt": null,
                        "local": true,
                        "settings": id == "settings",
                        "backend": { "harness": "mock", "model": "mock-1" },
                        "threads": { "model": null },
                        "toolProfile": { "profile": "default", "categories": [] },
                        "conversationChatId": format!("{id}-chat"),
                        "projects": [],
                        "threadLimits": {
                            "bot": { "openPerBot": 2 },
                            "device": { "openPerBot": 4, "maxPerTask": 10 },
                            "resolved": { "openPerBot": 2, "maxPerTask": 10 },
                        },
                        "sendMode": {
                            "bot": "steer",
                            "device": "queue",
                            "resolved": "steer",
                        },
                        "skills": skills,
                        "mcpServers": mcp,
                    }))
                }
                methods::RENAME_BOT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": params["botId"],
                        "name": params["name"],
                    }))
                }
                methods::SET_BOT_BINDING => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": params["botId"],
                        "backend": params["backend"],
                    }))
                }
                methods::SET_BOT_TOOL_PROFILE => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": params["botId"],
                        "toolProfile": {
                            "profile": params.get("profile").and_then(Value::as_str).unwrap_or("default"),
                            "categories": params.get("categories").cloned().unwrap_or(json!([])),
                        },
                    }))
                }
                methods::SET_BOT_THREADS => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": params["botId"],
                        "threads": {
                            "model": if params.get("clearModel") == Some(&json!(true)) {
                                Value::Null
                            } else {
                                params.get("model").cloned().unwrap_or(Value::Null)
                            },
                        },
                    }))
                }
                methods::DELETE_BOT => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "deleted": true }))
                }
                methods::NEW_BOT_CONVERSATION => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        // The engine pins the bot to the calling conversation;
                        // the tool never sends one.
                        "chatId": params["chatId"].as_str().map(str::to_owned)
                            .unwrap_or_else(|| "chat-ada-2".to_string()),
                        "created": params.get("chatId").is_none_or(|id| id.is_null()),
                    }))
                }
                methods::SPAWN_BOT_THREAD => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "threadId": "thread-1",
                        "botId": params["botId"],
                        "parentChatId": "chat-alpha-1",
                        "parentTurnId": "turn",
                        "childChatId": "chat-child-9",
                        "deviceId": "dev-local",
                        "title": params["title"].as_str().unwrap_or("a thread"),
                        "brief": params["brief"],
                        "harness": "claude-code",
                        "status": "queued",
                        "messageId": "m-1",
                        "createdAt": "2026-09-01T00:00:00Z",
                        "updatedAt": "2026-09-01T00:00:00Z",
                    }))
                }
                methods::LIST_BOT_THREADS => RpcReply::Value(json!({ "threads": [{
                    "threadId": "thread-1", "botId": "ada", "parentChatId": "chat-alpha-1",
                    "parentTurnId": "turn", "childChatId": "chat-child-9", "deviceId": "dev-local",
                    "title": "the failing test", "brief": "fix it", "harness": "claude-code",
                    "status": "running", "messageId": "m-1",
                    "createdAt": "2026-09-01T00:00:00Z", "updatedAt": "2026-09-01T00:00:00Z",
                }] })),
                methods::LIST_DELEGATED_TASKS => RpcReply::Value(json!([{
                    "taskId": "t1", "parentChatId": "chat-alpha-1", "parentTurnId": "turn",
                    "childChatId": "chat-beta-2", "targetDeviceId": "dev-remote", "messageId": "m",
                    "harness": "codex", "title": "Beta", "mode": "async", "status": "running",
                    "createdAt": "2026-09-01T00:00:00Z", "updatedAt": "2026-09-01T00:00:00Z",
                    "cohort": "open", "unreachable": true,
                }])),
                methods::LIST_HARNESSES if remote => RpcReply::Value(json!([
                    {"id":"codex", "name":"Remote Codex", "installed":true},
                    {"id":"cursor", "name":"Disabled Cursor", "installed":true, "enabled":false}
                ])),
                methods::LIST_HARNESSES => RpcReply::Value(json!([
                    { "id": "claude-code", "name": "Claude Code", "supportsSteering": true,
                      "steeringMode": "step-boundary", "reasoningLevels": [], "installed": true, "enabled": true,
                      "accessModes": ["supervised", "auto-accept-edits", "full-access"], "supportsPlan": true },
                    { "id": "codex", "name": "Codex", "supportsSteering": true,
                      "steeringMode": "turn-boundary", "reasoningLevels": [], "installed": false, "enabled": true }
                ])),
                methods::LIST_MODELS if remote => RpcReply::Value(json!([
                    {"id":"remote-model", "label":"Remote model"}
                ])),
                methods::LIST_MODELS => RpcReply::Value(json!([
                    { "id": "opus", "label": "Opus" }, { "id": "sonnet", "label": "Sonnet" }
                ])),
                methods::WATCH_DOC_MESSAGES => stream(json!({ "reset": [
                    { "id": "u1", "role": "user", "createdAt": 1, "deviceId": "dev-local",
                      "parts": [{ "kind": "text", "id": "t", "text": "hi" }] },
                    { "id": "a1", "role": "assistant", "createdAt": 2, "deviceId": "dev-local",
                      "status": "complete",
                      "parts": [{ "kind": "text", "id": "t", "text": "hello back" }] }
                ]})),
                methods::PUBLISH_VISUAL => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                    RpcReply::Value(json!({ "id": "v:1", "title": params["title"] }))
                }
                methods::PUBLISH_IMAGE => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                    RpcReply::Value(json!({ "id": "img:1", "name": params["name"] }))
                }
                methods::REGISTER_PROJECT => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "project": {
                            "id": "space-url",
                            "name": "rocket",
                            "path": "/repo/rocket",
                            "deviceId": "dev-local",
                            "githubRepo": "acme/rocket",
                            "createdByChatId": "chat-alpha-1",
                        },
                        "alreadyRegistered": false,
                        "cloned": true,
                        "linkedBotId": params.get("bot").cloned().unwrap_or(Value::Null),
                    }))
                }
                methods::MUTATE | methods::QUEUE_COMMAND | methods::QUEUE_MESSAGE => {
                    if method == methods::MUTATE && params["op"] == "createSpace" {
                        // A registered project answers `WatchSpaces` at once, with
                        // the provenance the engine stamps (the calling chat).
                        self.added.lock().unwrap().push(json!({
                            "id": params["spaceId"], "deviceId": params["deviceId"],
                            "path": params["path"], "gitDetected": params["gitDetected"],
                            "createdByChatId": "chat-alpha-1",
                            "createdAt": "2026-09-05T00:00:00Z",
                        }));
                    }
                    // A Cloud chat gets a machine of its own from the engine.
                    let cloud_create = method == methods::MUTATE
                        && params["op"] == "createChat"
                        && params["cloud"] == true;
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params));
                    if cloud_create {
                        return Ok(RpcReply::Value(json!({
                            "ok": true, "deviceId": "cloud-child", "cwd": "/home/user/app",
                        })));
                    }
                    if method == methods::QUEUE_COMMAND
                        && let Some(barrier) = &self.dispatch_barrier
                    {
                        // No dispatch can finish until both chats have work.
                        // A sequential batch deadlocks here, before any waits.
                        barrier.wait().await;
                    }
                    RpcReply::Value(json!({ "commandId": "cmd-1", "id": "q-1" }))
                }
                methods::DEVICE_STATS if self.stats.is_some() => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(self.stats.clone().unwrap_or_default())
                }
                methods::REQUEST_VAULT_SECRET => {
                    let service = params["service"].as_str().unwrap_or("chat");
                    let label = params["label"].as_str().unwrap_or("Secret");
                    RpcReply::Value(json!({
                        "request": {
                            "id": "vault-req-1",
                            "chatId": "chat-alpha-1",
                            "kind": "vault_secret",
                            "status": "pending",
                            "service": service,
                            "secretKind": params["kind"].as_str().unwrap_or("api_key"),
                            "label": label,
                            "reason": params["reason"],
                            "requiresHuman": true,
                        }
                    }))
                }
                methods::GET_VAULT_SECRET_REQUEST => RpcReply::Value(json!({
                    "request": {
                        "id": params["requestId"].clone(),
                        "kind": "vault_secret",
                        "status": "answered",
                        "vaultSecretRef": "chat-input-vault-req-1",
                    },
                    "status": "answered",
                    "vaultSecretRef": "chat-input-vault-req-1",
                })),
                methods::REQUEST_PRIVILEGED_COMMAND => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "request": {
                            "id": "sudo-req-1",
                            "chatId": "chat-alpha-1",
                            "kind": "privileged_command",
                            "status": "pending",
                            "command": params["command"],
                            "cwd": params["cwd"],
                            "reason": params["reason"],
                            "requiresHuman": true,
                        }
                    }))
                }
                methods::GET_PRIVILEGED_COMMAND_REQUEST => RpcReply::Value(json!({
                    "request": {
                        "id": params["requestId"].clone(),
                        "kind": "privileged_command",
                        "status": "answered",
                        "result": {
                            "exitCode": 0,
                            "output": "restarted nginx\n",
                            "timedOut": false,
                        },
                    },
                    "status": "answered",
                })),
                methods::LIST_AUTOMATIONS => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "automations": [] }))
                }
                methods::CREATE_AUTOMATION => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": "automation-1",
                        "botId": "ada",
                        "name": params["name"],
                        "prompt": params["prompt"],
                        "trigger": params["trigger"],
                        "state": "active",
                        "createdAt": "2026-12-01T07:00:00Z",
                    }))
                }
                methods::LIST_COMMITMENTS => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "commitments": [] }))
                }
                methods::CREATE_COMMITMENT | methods::UPDATE_COMMITMENT | methods::CLOSE_COMMITMENT => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "id": "commitment-1",
                        "botId": "ada",
                        "title": params["title"],
                        "status": if method == methods::CLOSE_COMMITMENT { "done" } else { "pending" },
                        "checkAt": "2026-12-01T08:00:00Z",
                        "createdAt": "2026-12-01T07:00:00Z",
                        "updatedAt": "2026-12-01T07:00:00Z",
                    }))
                }
                methods::GET_WORKFLOW_STATE
                | methods::GET_WORKFLOW_SKILL
                | methods::LIST_WORKFLOW_TEMPLATES => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    if method == methods::GET_WORKFLOW_SKILL {
                        RpcReply::Value(json!({
                            "id": "development",
                            "stages": ["implement", "review", "fix", "merge-proposal", "merge", "done"],
                            "skill": "# Development workflow",
                        }))
                    } else if method == methods::LIST_WORKFLOW_TEMPLATES {
                        RpcReply::Value(json!({
                            "templates": [{
                                "id": "development",
                                "title": "Development",
                                "entry": "implement",
                                "terminal": "done",
                                "stages": ["implement", "review", "fix", "merge-proposal", "merge", "done"],
                                "loops": [{ "edge": "review-fix", "limit": 3 }],
                                "contracts": [{
                                    "stage": "implement",
                                    "produces": ["implementation-report"],
                                    "judged": false,
                                    "fanout": true,
                                }],
                                "skillFile": "development.md",
                                "hasSkill": true,
                                "bundled": true,
                            }],
                            "rejected": [],
                        }))
                    } else if self.reviewing {
                        RpcReply::Value(json!({ "run": {
                            "stage": "review",
                            "unspentVerdict": {
                                "id": "verdict-1",
                                "stage": "review",
                                "verdict": "advance",
                                "reason": "read the report and checked every criterion",
                            },
                        }}))
                    } else {
                        RpcReply::Value(json!({ "run": serde_json::Value::Null }))
                    }
                }
                methods::START_WORKFLOW
                | methods::ADVANCE_WORKFLOW
                | methods::SET_WORKFLOW_CRITERIA
                | methods::RECORD_WORKFLOW_ARTIFACT
                | methods::WORKFLOW_MERGE
                | methods::START_WORKFLOW_REVIEW
                | methods::RECORD_WORKFLOW_VERDICT
                | methods::START_WORKFLOW_FAN_OUT
                | methods::RECORD_WORKFLOW_CHILD_OUTCOME
                | methods::JOIN_WORKFLOW_FAN_OUT
                | methods::ABANDON_WORKFLOW_FAN_OUT => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    if method == methods::START_WORKFLOW_REVIEW && self.reviewing {
                        return Ok(RpcReply::Value(json!({
                            "thread": {
                                "role": "reviewer",
                                "chatId": "chat-review",
                                "subbotId": "reviewer",
                                "startedAt": "2026-12-01T07:00:00Z",
                                "sentAt": "2026-12-01T07:00:00Z",
                                "briefedStage": "review",
                                "briefedVisit": 1,
                            },
                            "run": { "stage": "review", "unspentVerdict": null },
                            "note": "The review runs in the reviewer subbot's thread.",
                        })));
                    }
                    let artifact = json!({
                        "name": params["name"],
                        "stage": "implement",
                        "summary": params["summary"],
                        "file": "workflow-1/implement-v1-implementation-report.md",
                        "bytes": 13,
                        "at": "2026-12-01T07:00:00Z",
                    });
                    RpcReply::Value(json!({
                        "id": "workflow-1",
                        "taskId": "chat:chat-ada",
                        "chatId": "chat-ada",
                        "workflow": "development",
                        "stage": match method {
                            methods::ADVANCE_WORKFLOW => params["stage"].clone(),
                            _ => json!("implement"),
                        },
                        "criteria": params["criteria"].clone(),
                        "createdAt": "2026-12-01T07:00:00Z",
                        "updatedAt": "2026-12-01T07:00:00Z",
                        "artifact": artifact,
                        "judgment": {
                            "id": "judgment-1",
                            "stage": "review",
                            "chatId": "chat-judge",
                            "startedAt": "2026-12-01T07:00:00Z",
                        },
                    }))
                }
                methods::START_TASK => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({
                        "task": {
                            "taskId": "task-1",
                            "botId": "ada",
                            "parentChatId": "chat-alpha-1",
                            "title": params["title"],
                            "status": "inProgress",
                            "workflow": params["workflow"],
                            "criteria": params["criteria"].clone(),
                            "criteriaFrozenAt": params["workflow"]
                                .as_str()
                                .map(|_| json!("2026-12-01T07:00:00Z"))
                                .unwrap_or(serde_json::Value::Null),
                            "threads": [{
                                "threadId": "thread-1",
                                "chatId": "chat-child-9",
                                "addedAt": "2026-12-01T07:00:00Z",
                            }],
                            "open": true,
                            "stage": params["workflow"]
                                .as_str()
                                .map(|_| json!("implement"))
                                .unwrap_or(serde_json::Value::Null),
                            "createdAt": "2026-12-01T07:00:00Z",
                            "updatedAt": "2026-12-01T07:00:00Z",
                        },
                        "thread": {
                            "threadId": "thread-1",
                            "botId": "ada",
                            "parentChatId": "chat-alpha-1",
                            "parentTurnId": "turn",
                            "childChatId": "chat-child-9",
                            "deviceId": "dev-local",
                            "title": params["title"],
                            "brief": params["brief"],
                            "harness": "claude-code",
                            "status": "queued",
                            "messageId": "m-1",
                            "createdAt": "2026-12-01T07:00:00Z",
                            "updatedAt": "2026-12-01T07:00:00Z",
                        },
                        "run": params["workflow"].as_str().map(|workflow| json!({
                            "id": "run-1",
                            "taskId": "task-1",
                            "chatId": "chat-child-9",
                            "workflow": workflow,
                            "stage": "implement",
                        })),
                    }))
                }
                methods::LIST_TASKS => RpcReply::Value(json!({ "tasks": [
                    {
                        "taskId": "task-1", "botId": "ada", "parentChatId": "chat-alpha-1",
                        "title": "fix the invoice import", "status": "inProgress",
                        "workflow": "development", "criteria": ["the importer accepts the sample"],
                        "threads": [], "open": true, "stage": "implement",
                        "createdAt": "2026-12-01T07:00:00Z", "updatedAt": "2026-12-01T07:00:00Z",
                    },
                    {
                        "taskId": "task-2", "botId": "ada", "parentChatId": "chat-alpha-1",
                        "title": "audit the importer", "status": "done",
                        "criteria": [], "threads": [], "open": false,
                        "createdAt": "2026-12-01T06:00:00Z", "updatedAt": "2026-12-01T06:00:00Z",
                    },
                ] })),
                methods::SET_TASK_STATUS => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "task": {
                        "taskId": "task-1",
                        "botId": "ada",
                        "parentChatId": "chat-alpha-1",
                        "title": "fix the invoice import",
                        "status": params["status"],
                        "threads": [{ "threadId": "thread-1", "chatId": "chat-child-9",
                                      "addedAt": "2026-12-01T07:00:00Z" }],
                        "open": !matches!(params["status"].as_str(), Some("done" | "cancelled")),
                        "closedAt": match params["status"].as_str() {
                            Some("done" | "cancelled") => json!("2026-12-01T08:00:00Z"),
                            _ => serde_json::Value::Null,
                        },
                        "createdAt": "2026-12-01T07:00:00Z",
                        "updatedAt": "2026-12-01T08:00:00Z",
                    } }))
                }
                methods::SET_TASK_ISSUE => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    let issue = params["issue"].as_str().filter(|v| !v.trim().is_empty());
                    RpcReply::Value(json!({ "task": {
                        "taskId": "task-1",
                        "botId": "ada",
                        "parentChatId": "chat-alpha-1",
                        "title": "fix the invoice import",
                        "status": "inProgress",
                        "issue": issue.map(|url| json!({ "url": url, "number": 861 })),
                        "threads": [],
                        "open": true,
                        "createdAt": "2026-12-01T07:00:00Z",
                        "updatedAt": "2026-12-01T08:00:00Z",
                    } }))
                }
                methods::START_COLLABORATION => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                    RpcReply::Value(json!({
                        "id": "collaboration-1",
                        "chatId": "collab-chat",
                        "collaboration": {
                            "id": "collaboration-1",
                            "title": params["title"],
                            "chatId": "collab-chat",
                            // The engine echoes the stored mode (issue #303).
                            "outcomeMode": match params["outcomeMode"].as_str() {
                                Some(mode) => json!(mode),
                                None => json!("input"),
                            },
                        },
                        "invited": [],
                    }))
                }
                other => return Err(RpcError::UnknownMethod(other.into())),
            })
        }
    }

    fn tools(world: Arc<World>, origin: Origin) -> Tools {
        let client = memory_client(world);
        Tools::new(Arc::new(Crosspond::with_client(client, origin)))
    }

    /// The client a real run's MCP server speaks through: the engine's RPC
    /// behind `zeron_rpc::agent_service`, which is what the agent token
    /// reaches (`crates/engine/src/sessions.rs` builds it the same way). A
    /// tool test that skips this one passes on calls production refuses.
    fn agent_tools(world: Arc<World>, origin: Origin) -> Tools {
        let chat = origin
            .chat_id
            .clone()
            .expect("an agent connection names its chat");
        let client = memory_client(zeron_rpc::agent_service(world, chat));
        Tools::new(Arc::new(Crosspond::with_client(client, origin)))
    }

    #[tokio::test]
    async fn create_thread_presents_threads_as_the_place_for_heavy_work() {
        let def = catalog()
            .into_iter()
            .find(|d| d.name == "create_thread")
            .expect("listed in a bot's conversation");
        let text = def.description;
        // Issue #985: a thread is for heavy work, not for every conversation.
        assert!(
            text.contains("only when the work is heavy enough to warrant one"),
            "{text}"
        );
        assert!(!text.contains("default place for work"), "{text}");
        for owned in [
            "code or file changes",
            "multi-file investigation and diagnosis",
            "verification (tests, logs, builds)",
            "creating or changing an artifact",
            "long-running research beyond a quick factual lookup",
            "long-running",
        ] {
            assert!(text.contains(owned), "{owned}: {text}");
        }
        for kept in [
            "light questions",
            "clarifying questions",
            "quick factual answers",
            "decisions and thinking",
            "auditing and synthesising",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        // Ambiguity stays in the conversation until clarified.
        assert!(
            text.contains("ask in the conversation first instead of starting a thread"),
            "{text}"
        );
        // One independent task per thread, not one per step.
        assert!(text.contains("one thread per independent task"), "{text}");
        assert!(
            text.contains("do not split a task into a thread per step"),
            "{text}"
        );
        // The brief discipline and the result return are preserved.
        assert!(text.contains("usually under 100 words"), "{text}");
        assert!(text.contains("leave the approach to the thread"), "{text}");
        assert!(text.contains("[result for …]"), "{text}");
    }

    #[tokio::test]
    async fn start_task_confirms_ambiguous_criteria_before_a_workflow() {
        let def = catalog()
            .into_iter()
            .find(|d| d.name == "start_task")
            .expect("listed in a bot's conversation");
        let text = def.description;
        assert!(
            text.contains("Do not start a workflow when you cannot restate its acceptance criteria without guessing"),
            "{text}"
        );
        assert!(text.contains("more than one plausible reading"), "{text}");
        assert!(
            text.contains("confirm the criteria with the person in the conversation first"),
            "{text}"
        );
    }

    /// The automation tools reach a bot's own conversation through the same
    /// filter every injected MCP server passes (issue #99). A listing that
    /// carried `automations` and `automation_runs` without `automation` let a
    /// bot report creation as unimplemented, so the creating tool is asserted
    /// beside the two read ones, and the three never appear where a bot's
    /// conversation is not.
    #[tokio::test]
    async fn a_bot_conversation_is_offered_the_automation_tools() {
        let world = Arc::new(World::default());
        let bot = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let listed: Vec<&str> = bot.list().iter().map(|def| def.name).collect();
        for name in [AUTOMATION, AUTOMATIONS, AUTOMATION_RUNS] {
            assert!(listed.contains(&name), "{name} missing from {listed:?}");
        }
        // A plain chat holds no automations, so none of the three is offered
        // there — and no read tool is ever offered without the one that
        // creates.
        let plain = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-plain".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let listed: Vec<&str> = plain.list().iter().map(|def| def.name).collect();
        for name in [AUTOMATION, AUTOMATIONS, AUTOMATION_RUNS] {
            assert!(!listed.contains(&name), "{name} in a plain chat: {listed:?}");
        }
        // A thread the bot started has the workspace but not the bot's own
        // authority (ADR 0008): the workflow, never the automations.
        let thread = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-thread".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        assert!(
            !thread.list().iter().any(|def| def.name == AUTOMATION),
            "a thread speaks for nobody, so it creates no automations"
        );
    }

    /// A bot actually creates one through the tool it is offered (issue #99,
    /// acceptance 2 and 5): the call reaches the engine as `CreateAutomation`
    /// with the one-shot trigger the caller meant, and names no bot — the
    /// Collaboration threads (issue #159): opening one is a bot's own act, and
    /// speaking in one is the shared chat's — the thread grants a voice, not the
    /// bot's own authority, so the tools of a bot's own conversation are not
    /// offered inside it. The reply-expectation tools are the exception, and
    /// they are the point of ADR 0027 inside a thread: a question asked there is
    /// answered there, so the member's turn can read, answer, decline and
    /// cancel waits without either bot writing into the other's conversation.
    #[tokio::test]
    async fn a_collaboration_thread_is_offered_addressing_not_a_bots_own_authority() {
        let world = Arc::new(World::default());
        let own = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let listed: Vec<&str> = own.list().iter().map(|def| def.name).collect();
        for name in [START_COLLABORATION, COLLABORATIONS, MESSAGE_BOT, CREATE_THREAD] {
            assert!(listed.contains(&name), "{name} missing from a bot's conversation: {listed:?}");
        }
        assert!(!listed.contains(&COLLABORATION_SAY), "{listed:?}");

        // In the shared thread a member speaks, declines and (as host) closes;
        // it does not open another thread, mail another bot, or hold tasks and
        // automations — those need its own conversation.
        let shared = agent_tools(
            world,
            Origin {
                bot_id: Some("bo".into()),
                chat_id: Some("collab-chat".into()),
                device_id: Some("dev-local".into()),
                collaboration: Some("collaboration-1".into()),
                ..Default::default()
            },
        );
        let listed: Vec<&str> = shared.list().iter().map(|def| def.name).collect();
        for name in [
            COLLABORATION_SAY,
            COLLABORATION_DECLINE,
            COLLABORATION_CLOSE,
            COLLABORATIONS,
            // A question between members is asked and answered in the thread
            // itself (ADR 0027, issue #159): no `message_bot` needed, and none
            // offered — that would cross into the other bot's conversation.
            REPLY_EXPECTATIONS,
            DECLINE_REPLY,
            CANCEL_REPLY,
        ] {
            assert!(listed.contains(&name), "{name} missing from a collaboration: {listed:?}");
        }
        for name in [
            START_COLLABORATION,
            MESSAGE_BOT,
            LIST_BOTS,
            CREATE_THREAD,
            NEW_BOT_CONVERSATION,
            START_TASK,
            TASKS,
            AUTOMATION,
            COMMITMENTS,
            WORKFLOW_ADVANCE,
        ] {
            assert!(!listed.contains(&name), "{name} in a collaboration: {listed:?}");
        }
    }

    /// engine pins that to the conversation.
    #[tokio::test]
    async fn a_bot_creates_a_one_shot_automation() {
        let world = Arc::new(World::default());
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let answer = tools
            .call(
                AUTOMATION,
                json!({
                    "action": "create",
                    "name": "standup reminder",
                    "prompt": "Remind the person to post their standup, and say what you did \
                               yesterday from the day's commits.",
                    "at": "2026-12-01T09:00:00Z",
                    "timezone": "Asia/Tokyo",
                }),
            )
            .await
            .expect("a bot's conversation creates one");
        assert_eq!(answer["automation"]["name"], "standup reminder");
        assert!(
            answer["note"].as_str().unwrap_or_default().contains("Made."),
            "{answer}"
        );
        let writes = world.writes.lock().unwrap();
        let (_, params) = writes
            .iter()
            .find(|(method, _)| method == methods::CREATE_AUTOMATION)
            .expect("CreateAutomation reached the engine");
        assert!(params.get("botId").is_none(), "the engine pins the bot: {params}");
        assert!(params.get("chatId").is_none(), "the engine pins the chat: {params}");
        assert_eq!(params["trigger"]["kind"], "once");
        assert_eq!(params["trigger"]["timezone"], "Asia/Tokyo");
    }

    #[tokio::test]
    async fn catalog_is_well_formed() {
        let defs = catalog();
        let mut names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), defs.len(), "tool names must be unique");
        for def in &defs {
            assert_eq!(def.input_schema["type"], "object", "{}", def.name);
            assert!(!def.description.is_empty());
        }
    }

    /// `automations` takes no arguments: the list is the whole tool, and it was
    /// dispatched through `automation` (whose `action` is required), so a call
    /// that named nothing failed before it read anything.
    #[tokio::test]
    async fn automations_lists_what_the_bot_holds_with_no_arguments() {
        let def = catalog()
            .into_iter()
            .find(|d| d.name == AUTOMATIONS)
            .expect("listed");
        assert!(
            def.input_schema.get("required").is_none(),
            "nothing to name: {}",
            def.input_schema
        );
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let answer = tools.call(AUTOMATIONS, json!({})).await.expect("the list");
        assert_eq!(answer["automations"], json!([]));
        assert!(
            answer["note"]
                .as_str()
                .unwrap_or_default()
                .contains("No automations yet"),
            "{answer}"
        );
        // A bot whose harness froze the tool list at session start sees the
        // reads without `automation` (issue #99): the note names that as the
        // session's stale tools, never as a missing feature.
        let note = answer["note"].as_str().unwrap_or_default();
        assert!(
            note.contains("tool list has `automations` but no `automation`")
                && note.contains("out of date"),
            "{note}"
        );
        let reads = world.reads.lock().unwrap();
        assert!(
            reads
                .iter()
                .any(|(method, _)| method == methods::LIST_AUTOMATIONS),
            "it read the list: {reads:?}"
        );
    }

    /// A bot's obligations: offered only in a bot's own conversation, and the
    /// three actions go to the engine as what the caller meant (a create names
    /// no bot — the engine pins it to the conversation's).
    #[tokio::test]
    async fn a_bot_grows_moves_and_closes_one_commitment() {
        let world = Arc::new(World::default());
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(
            tools.list().iter().any(|def| def.name == COMMITMENTS),
            "a bot's conversation is offered its ledger"
        );

        let made = tools
            .call(
                COMMITMENT,
                json!({
                    "action": "create",
                    "title": "the vendor's reply",
                    "description": "the invoice thread's answer",
                    "checkAt": "2026-12-01T08:00:00Z",
                    "refs": [
                        { "kind": "external", "source": "mail", "reference": "invoice-42" }
                    ],
                }),
            )
            .await
            .expect("create");
        assert_eq!(made["commitment"]["id"], "commitment-1");

        let moved = tools
            .call(
                COMMITMENT,
                json!({
                    "action": "update",
                    "commitment": "commitment-1",
                    "status": "waitingUser",
                    "checkAt": "2026-12-02T08:00:00Z",
                }),
            )
            .await
            .expect("update");
        assert_eq!(moved["commitment"]["status"], "pending", "{moved}");

        let closed = tools
            .call(
                COMMITMENT,
                json!({
                    "action": "close",
                    "commitment": "the vendor's reply",
                    "resolution": "done",
                    "note": "answered in the thread",
                }),
            )
            .await
            .expect("close");
        assert_eq!(closed["commitment"]["status"], "done", "{closed}");

        let writes = world.writes.lock().unwrap().clone();
        let by_method = |method: &str| {
            writes
                .iter()
                .find(|(name, _)| name == method)
                .map(|(_, params)| params.clone())
                .unwrap_or_else(|| panic!("no {method} call: {writes:?}"))
        };
        let created = by_method(methods::CREATE_COMMITMENT);
        assert_eq!(created["title"], "the vendor's reply");
        assert_eq!(created["checkAt"], "2026-12-01T08:00:00Z");
        assert_eq!(created["refs"][0]["reference"], "invoice-42");
        assert!(created["botId"].is_null(), "the engine pins the bot: {created}");
        let updated = by_method(methods::UPDATE_COMMITMENT);
        assert_eq!(updated["commitmentId"], "commitment-1");
        assert_eq!(updated["status"], "waitingUser");
        let done = by_method(methods::CLOSE_COMMITMENT);
        assert_eq!(done["commitmentId"], "the vendor's reply");
        assert_eq!(done["resolution"], "done");
        assert_eq!(done["note"], "answered in the thread");
    }

    /// Closing is not a status and not a sentence: without a resolution the
    /// tool refuses before it writes anything.
    #[tokio::test]
    async fn a_close_without_a_resolution_writes_nothing() {
        let world = Arc::new(World::default());
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let refused = tools
            .call(
                COMMITMENT,
                json!({ "action": "close", "commitment": "the vendor's reply" }),
            )
            .await
            .expect_err("a close needs a resolution");
        assert!(
            refused.to_string().contains("resolution"),
            "the refusal says what is missing: {refused}"
        );
        assert!(world.writes.lock().unwrap().is_empty());
    }

    /// The ledger is what a bot owes, so a plain chat's agent is offered none
    /// of it — and an empty list says so rather than reading as success.
    #[tokio::test]
    async fn commitments_lists_what_the_bot_owes_with_no_arguments() {
        let def = catalog()
            .into_iter()
            .find(|d| d.name == COMMITMENTS)
            .expect("listed");
        assert!(
            def.input_schema.get("required").is_none(),
            "nothing to name: {}",
            def.input_schema
        );
        let world = Arc::new(World::default());
        let plain = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-plain".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(
            !plain.list().iter().any(|def| def.name == COMMITMENT
                || def.name == COMMITMENTS),
            "an obligation has an owner, and this conversation has no bot"
        );
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let answer = tools.call(COMMITMENTS, json!({})).await.expect("the list");
        assert_eq!(answer["commitments"], json!([]));
        assert!(
            answer["note"]
                .as_str()
                .unwrap_or_default()
                .contains("Nothing owed"),
            "{answer}"
        );
        let reads = world.reads.lock().unwrap();
        assert!(
            reads
                .iter()
                .any(|(method, _)| method == methods::LIST_COMMITMENTS),
            "it read the ledger: {reads:?}"
        );
        assert_eq!(
            reads
                .iter()
                .find(|(method, _)| method == methods::LIST_COMMITMENTS)
                .map(|(_, params)| params.clone())
                .expect("the read")
                ["includeClosed"],
            json!(false)
        );
    }

    /// A chat that holds no task is told where a workflow lives instead of the
    /// question being absent (issue #299). The #296 dogfood's plain chat did the
    /// work and committed it before it noticed from its own tool list that no
    /// run existed: the position is offered there so the answer is "a bot's
    /// task, its conversation and the thread it starts", and starting one from
    /// a chat that could never move it is refused by the same words rather than
    /// opening a run nothing can advance.
    #[tokio::test]
    async fn a_chat_that_holds_no_task_is_told_where_a_workflow_lives() {
        let world = Arc::new(World::default());
        let plain = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-plain".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let nowhere = plain.call(WORKFLOW_STATE, json!({})).await.expect("state");
        assert!(nowhere["run"].is_null(), "{nowhere}");
        let note = nowhere["note"].as_str().unwrap_or_default();
        assert!(note.contains("start_task"), "{nowhere}");
        assert!(note.contains("bot's task"), "{nowhere}");
        assert!(
            !note.contains("start one"),
            "a chat that cannot start a run is not told to start one: {nowhere}"
        );

        let refused = plain
            .call(
                WORKFLOW_STATE,
                json!({ "action": "start", "criteria": ["tests pass"] }),
            )
            .await
            .expect_err("a chat that holds no task starts no run");
        assert!(refused.contains("start_task"), "{refused}");
        assert!(
            !world
                .writes
                .lock()
                .unwrap()
                .iter()
                .any(|(method, _)| method == methods::START_WORKFLOW),
            "the refusal never reached the engine's ledger"
        );

        // A chat that walks a task keeps the answer it had: no run is start one.
        let walking = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let none = walking.call(WORKFLOW_STATE, json!({})).await.expect("state");
        assert!(
            none["note"].as_str().unwrap_or_default().contains("start one"),
            "{none}"
        );
    }

    /// A task's workflow position: the three write tools and the skill reach
    /// the engine methods, a bot's conversation and a thread it started are
    /// offered them (the thread without the bot's authority), a plain chat is
    /// not, and an advance without a stage refuses before it writes.
    #[tokio::test]
    async fn a_task_walks_its_workflow_through_the_tools() {
        let world = Arc::new(World::default());
        let plain = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-plain".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        // A plain chat holds no task, but the question is answered instead of
        // the tool being absent (issue #299): it is offered the position so it
        // can say where a workflow is walked, and nothing that would record a
        // stage it has no surface to move. The answer itself is
        // `a_chat_that_holds_no_task_is_told_where_a_workflow_lives`.
        assert!(
            plain.has(WORKFLOW_STATE),
            "a chat with no task is still told where a workflow lives"
        );
        for name in [
            WORKFLOW_ADVANCE,
            WORKFLOW_CRITERIA,
            WORKFLOW_ARTIFACT,
            WORKFLOW_REVIEW,
            WORKFLOW_SKILL,
            WORKFLOW_TEMPLATES,
        ] {
            assert!(
                !plain.has(name),
                "a plain chat holds no task, so it is offered no {name}"
            );
        }
        // The bot's conversation.
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        for name in [
            WORKFLOW_STATE,
            WORKFLOW_ADVANCE,
            WORKFLOW_CRITERIA,
            WORKFLOW_SKILL,
            WORKFLOW_TEMPLATES,
        ] {
            assert!(tools.list().iter().any(|def| def.name == name), "{name}");
        }
        // A thread the bot started: no bot id (it sends as nobody, ADR 0008),
        // but the work — and so the task's workflow — is there.
        let thread = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-thread".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        for name in [
            WORKFLOW_STATE,
            WORKFLOW_ADVANCE,
            WORKFLOW_CRITERIA,
            WORKFLOW_SKILL,
            WORKFLOW_ARTIFACT,
            WORKFLOW_REVIEW,
        ] {
            assert!(thread.list().iter().any(|def| def.name == name), "{name}");
        }
        assert!(
            !thread.list().iter().any(|def| def.name == WORKFLOW_VERDICT),
            "a work chat is not offered the verdict: judging is another context's job"
        );
        assert!(
            !thread.list().iter().any(|def| def.name == CREATE_THREAD),
            "a thread still starts none of its own: the workflow marker grants no authority"
        );

        // The reviewer subbot's thread (ADR 0046 §7-9, issue #240): the same
        // run's read side and the verdict, and none of the writes.
        let review = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-review".into()),
                device_id: Some("dev-local".into()),
                workflow_review: Some("workflow-1".into()),
                ..Default::default()
            },
        );
        for name in [WORKFLOW_STATE, WORKFLOW_SKILL, WORKFLOW_VERDICT] {
            assert!(review.list().iter().any(|def| def.name == name), "{name}");
        }
        for name in [
            WORKFLOW_ADVANCE,
            WORKFLOW_CRITERIA,
            WORKFLOW_ARTIFACT,
            WORKFLOW_REVIEW,
        ] {
            assert!(
                !review.list().iter().any(|def| def.name == name),
                "a review thread writes nothing but the verdict: {name}"
            );
        }

        // A stage that fans out (issue #89): the work chat is offered the
        // tool, and the child the engine builds is offered its report and the
        // read side, and nothing that moves or judges the run.
        assert!(thread.has(WORKFLOW_FANOUT), "the work chat fans out");
        let child = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-child".into()),
                device_id: Some("dev-local".into()),
                workflow_child: Some("child-1".into()),
                ..Default::default()
            },
        );
        for name in [WORKFLOW_STATE, WORKFLOW_SKILL, WORKFLOW_CHILD_REPORT] {
            assert!(child.list().iter().any(|def| def.name == name), "a child gets {name}");
        }
        for name in [
            WORKFLOW_ADVANCE,
            WORKFLOW_CRITERIA,
            WORKFLOW_ARTIFACT,
            WORKFLOW_REVIEW,
            WORKFLOW_FANOUT,
            WORKFLOW_VERDICT,
        ] {
            assert!(
                !child.list().iter().any(|def| def.name == name),
                "a child moves nothing: {name}"
            );
        }
        assert!(
            !plain.list().iter().any(|def| def.name == WORKFLOW_CHILD_REPORT),
            "only a chat built as a fan-out child reports one"
        );

        let read = tools
            .call(WORKFLOW_STATE, json!({}))
            .await
            .expect("the state");
        assert!(read["run"].is_null(), "{read}");
        assert!(
            read["note"]
                .as_str()
                .unwrap_or_default()
                .contains("no workflow run"),
            "{read}"
        );

        let started = tools
            .call(
                WORKFLOW_STATE,
                json!({ "action": "start", "criteria": ["tests pass"] }),
            )
            .await
            .expect("start");
        assert_eq!(started["run"]["stage"], "implement", "{started}");

        let advanced = tools
            .call(
                WORKFLOW_ADVANCE,
                json!({ "stage": "review", "edge": "implement-review", "note": "done" }),
            )
            .await
            .expect("advance");
        assert_eq!(advanced["run"]["stage"], "review", "{advanced}");

        let refused = tools
            .call(WORKFLOW_ADVANCE, json!({}))
            .await
            .expect_err("advance needs a stage");
        assert!(refused.to_string().contains("stage"), "{refused}");

        let criteria = tools
            .call(WORKFLOW_CRITERIA, json!({}))
            .await
            .expect("criteria");
        assert!(criteria["criteria"].is_array(), "{criteria}");
        tools
            .call(WORKFLOW_CRITERIA, json!({ "action": "set", "criteria": ["tests pass"] }))
            .await
            .expect("freeze");

        let skill = tools.call(WORKFLOW_SKILL, json!({})).await.expect("skill");
        assert_eq!(skill["workflow"]["stages"][0], "implement", "{skill}");

        // Choosing a workflow is informed (issue #145): the list is the engine
        // method's answer, and the note says how to use it.
        let listed = tools
            .call(WORKFLOW_TEMPLATES, json!({}))
            .await
            .expect("templates");
        assert_eq!(listed["templates"][0]["id"], "development", "{listed}");
        assert_eq!(listed["rejected"], json!([]), "{listed}");
        assert!(
            listed["note"]
                .as_str()
                .unwrap_or_default()
                .contains("workflow_state"),
            "{listed}"
        );
        assert!(
            !plain.has(WORKFLOW_TEMPLATES),
            "a plain chat walks no workflow, so it is offered no templates"
        );

        // The two primitives reach their own methods (issue #87), and a verdict
        // from this chat is the engine's to refuse, not this crate's to hide.
        let handed = tools
            .call(
                WORKFLOW_ARTIFACT,
                json!({ "name": "implementation-report", "content": "what changed" }),
            )
            .await
            .expect("artifact");
        assert_eq!(handed["artifact"]["name"], "implementation-report", "{handed}");
        let refused = tools
            .call(WORKFLOW_ARTIFACT, json!({ "name": "implementation-report" }))
            .await
            .expect_err("a deliverable needs its content");
        assert!(refused.to_string().contains("content"), "{refused}");
        let refused = review
            .call(WORKFLOW_VERDICT, json!({ "verdict": "advance" }))
            .await
            .expect_err("a verdict needs its reason");
        assert!(refused.to_string().contains("reason"), "{refused}");

        // The fan-out tools (issue #89): children are named, not implied.
        let refused = tools
            .call(
                WORKFLOW_FANOUT,
                json!({ "action": "start", "children": [{ "label": "a", "brief": "look" }] }),
            )
            .await
            .expect_err("one child is just the stage");
        assert!(refused.to_string().contains("two or more"), "{refused}");
        let fanned = tools
            .call(
                WORKFLOW_FANOUT,
                json!({
                    "action": "start",
                    "children": [
                        {
                            "label": "verifier-a",
                            "brief": "check the diff",
                            "cwd": "/tmp/arena-143/candidate-a",
                        },
                        { "label": "verifier-b", "brief": "run the suite", "cwd": "  " },
                    ],
                }),
            )
            .await
            .expect("fan out");
        assert!(fanned["fanout"].is_null() || fanned["fanout"]["open"].is_boolean(), "{fanned}");
        let refused = tools
            .call(WORKFLOW_FANOUT, json!({ "action": "abandon" }))
            .await
            .expect_err("abandoning needs its reason");
        assert!(refused.to_string().contains("reason"), "{refused}");
        let joined = tools
            .call(WORKFLOW_FANOUT, json!({ "action": "join" }))
            .await
            .expect("join");
        assert_eq!(joined["joined"], true, "{joined}");

        // A child that still names a `model` is the real engine's to refuse by
        // name (ADR 0054, issue #243) — so this boundary has to hand it over
        // rather than drop it: a serde field this struct lacks would make the
        // refusal unreachable. This engine is a mock and accepts it.
        tools
            .call(
                WORKFLOW_FANOUT,
                json!({
                    "action": "start",
                    "children": [
                        { "label": "verifier-a", "brief": "check the diff", "model": "review" },
                        { "label": "verifier-b", "brief": "run the suite" },
                    ],
                }),
            )
            .await
            .expect("the mock engine takes what it is sent");

        // The parent records a child that cannot report for itself. The join
        // and advance refusals, the skill and ADR 0028 all tell this chat to do
        // it, so the chat's own tool list has to be able to: `record` is the
        // same tool, and it cannot say the child succeeded.
        let refused = tools
            .call(
                WORKFLOW_FANOUT,
                json!({
                    "action": "record",
                    "child": "verifier-b",
                    "outcome": "succeeded",
                    "reason": "it looked fine from here",
                }),
            )
            .await
            .expect_err("a parent does not report a child's success");
        assert!(refused.to_string().contains("child's own report"), "{refused}");
        let refused = tools
            .call(
                WORKFLOW_FANOUT,
                json!({ "action": "record", "child": "verifier-b", "outcome": "failed" }),
            )
            .await
            .expect_err("a recorded outcome needs its reason");
        assert!(refused.to_string().contains("reason"), "{refused}");
        let refused = tools
            .call(
                WORKFLOW_FANOUT,
                json!({ "action": "record", "outcome": "cancelled", "reason": "the session died" }),
            )
            .await
            .expect_err("recording names the child it is about");
        assert!(refused.to_string().contains("child"), "{refused}");
        tools
            .call(
                WORKFLOW_FANOUT,
                json!({
                    "action": "record",
                    "child": "verifier-b",
                    "outcome": "cancelled",
                    "reason": "the session died",
                }),
            )
            .await
            .expect("the parent records a child that cannot report");
        let reported = child
            .call(
                WORKFLOW_CHILD_REPORT,
                json!({ "outcome": "succeeded", "reason": "checked it", "content": "no findings" }),
            )
            .await
            .expect("a child reports");
        assert!(reported.get("run").is_some(), "{reported}");
        let refused = child
            .call(WORKFLOW_CHILD_REPORT, json!({ "outcome": "failed" }))
            .await
            .expect_err("a failure needs its reason");
        assert!(refused.to_string().contains("reason"), "{refused}");

        let writes = world.writes.lock().unwrap().clone();
        let by_method = |method: &str| {
            writes
                .iter()
                .find(|(name, _)| name == method)
                .map(|(_, params)| params.clone())
                .unwrap_or_else(|| panic!("no {method} call: {writes:?}"))
        };
        assert_eq!(by_method(methods::START_WORKFLOW)["criteria"][0], "tests pass");
        assert_eq!(by_method(methods::ADVANCE_WORKFLOW)["stage"], "review");
        assert_eq!(
            by_method(methods::ADVANCE_WORKFLOW)["edge"],
            "implement-review"
        );
        assert_eq!(by_method(methods::SET_WORKFLOW_CRITERIA)["criteria"][0], "tests pass");
        assert_eq!(
            by_method(methods::RECORD_WORKFLOW_ARTIFACT)["name"],
            "implementation-report"
        );
        assert_eq!(
            by_method(methods::RECORD_WORKFLOW_ARTIFACT)["content"],
            "what changed"
        );
        assert_eq!(
            by_method(methods::START_WORKFLOW_FAN_OUT)["children"][0]["label"],
            "verifier-a"
        );
        assert_eq!(
            by_method(methods::START_WORKFLOW_FAN_OUT)["children"][0]["readOnly"],
            json!(true),
            "a child is read-only unless the caller says otherwise"
        );
        // The checkout a child runs in is the path the caller named; a blank one
        // is no path at all, so the engine keeps the work chat's (issue #143).
        assert_eq!(
            by_method(methods::START_WORKFLOW_FAN_OUT)["children"][0]["cwd"],
            "/tmp/arena-143/candidate-a"
        );
        assert_eq!(
            by_method(methods::START_WORKFLOW_FAN_OUT)["children"][1]["cwd"],
            json!(null)
        );
        // The name a parent still asks for travels, so the engine can refuse it
        // by name instead of the fan-out quietly running on this chat's model.
        let named = writes
            .iter()
            .rev()
            .find(|(method, _)| method == methods::START_WORKFLOW_FAN_OUT)
            .map(|(_, params)| params.clone())
            .expect("the second start");
        assert_eq!(
            named["children"][0]["model"], "review",
            "a named model is the engine's to refuse, not this crate's to drop"
        );
        let reported = writes
            .iter()
            .filter(|(method, _)| method == methods::RECORD_WORKFLOW_CHILD_OUTCOME)
            .map(|(_, params)| params)
            .find(|params| params["outcome"] == "succeeded")
            .unwrap_or_else(|| panic!("the child never reported: {writes:?}"));
        assert_eq!(reported["child"], serde_json::Value::Null);
        let recorded = writes
            .iter()
            .filter(|(method, _)| method == methods::RECORD_WORKFLOW_CHILD_OUTCOME)
            .map(|(_, params)| params)
            .find(|params| params["outcome"] == "cancelled")
            .unwrap_or_else(|| panic!("the parent did not record the failed child: {writes:?}"));
        assert_eq!(recorded["child"], "verifier-b");
        assert_eq!(recorded["reason"], "the session died");
        assert!(writes
            .iter()
            .any(|(method, _)| method == methods::JOIN_WORKFLOW_FAN_OUT));
        let reads = world.reads.lock().unwrap();
        assert!(
            reads.iter().any(|(method, _)| method == methods::GET_WORKFLOW_STATE),
            "it read the state: {reads:?}"
        );
        assert!(
            reads.iter().any(|(method, _)| method == methods::GET_WORKFLOW_SKILL),
            "it read the bundled skill: {reads:?}"
        );
    }

    /// Issue #306: the settings bot makes subbots, configures them and binds a
    /// bot's workflow roles — and no other bot's conversation is offered any of
    /// it, nor the app's surface (the engine gates the same way).
    #[tokio::test]
    async fn the_settings_bot_makes_subbots_and_binds_roles_and_no_one_else_does() {
        let world = Arc::new(World::default());
        let tools = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("settings".into()),
                chat_id: Some("settings-chat".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let settings_only = [CREATE_SUBBOT, CONFIGURE_SUBBOT, SET_ROLE_BINDING];
        for name in settings_only {
            assert!(tools.has(name), "{name}");
        }
        let other = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("ada-chat".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        for name in settings_only {
            assert!(!other.has(name), "another bot is not Settings: {name}");
        }

        // Issue #443: `list_subbots` reads what a bot can run, and a bot's own
        // conversation reads its own list without naming itself.
        assert!(tools.has(LIST_SUBBOTS));
        assert!(other.has(LIST_SUBBOTS), "any bot reads its subbots");
        other
            .call(LIST_SUBBOTS, json!({}))
            .await
            .expect("the calling bot's own subbots");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::LIST_SUBBOTS)
                .unwrap_or_else(|| panic!("ListSubbots was not called: {reads:?}"));
            assert_eq!(params["botId"], json!("ada"), "{params}");
        }
        // The settings bot names no bot and reads the profile's rows, as before.
        tools
            .call(LIST_SUBBOTS, json!({}))
            .await
            .expect("the profile's subbots");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::LIST_SUBBOTS)
                .expect("ListSubbots");
            assert!(params.get("botId").is_none(), "{params}");
        }

        // A reviewer for Ada, holding the review skill.
        let made = tools
            .call(
                CREATE_SUBBOT,
                json!({
                    "name": "Reviewer",
                    "owner": "Ada",
                    "description": "Reviews a diff, never the author.",
                    "readOnly": true,
                    "skills": ["review"],
                }),
            )
            .await
            .expect("create_subbot");
        assert_eq!(made["subbot"]["name"], json!("Reviewer"));
        assert_eq!(made["subbot"]["ownerBotId"], json!("ada"));
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .find(|(method, _)| method == methods::CREATE_SUBBOT)
                .expect("CreateSubbot");
            assert!(
                uuid::Uuid::parse_str(params["subbotId"].as_str().unwrap_or_default()).is_ok(),
                "the tool mints the id the engine reads: {params}"
            );
            assert_eq!(params["scope"], json!("own"));
            assert_eq!(params["readOnly"], json!(true));
            assert_eq!(
                params["description"],
                json!("Reviews a diff, never the author."),
                "the description reaches the engine (issue #452)"
            );
        }
        // An own subbot names its owner; a model of its own names its harness.
        let error = tools
            .call(CREATE_SUBBOT, json!({ "name": "Ghost" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("owner"), "{error}");
        let error = tools
            .call(CREATE_SUBBOT, json!({ "name": "Ghost", "owner": "Ada", "model": "opus" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("harness"), "{error}");
        let error = tools
            .call(CREATE_SUBBOT, json!({ "name": "Ghost", "owner": "Ada", "scope": "some" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("scope"), "{error}");

        // A name is how this surface is spoken to, so a second one is refused
        // here with the row that already answers to it.
        let error = tools
            .call(CREATE_SUBBOT, json!({ "name": "tester", "owner": "Ada" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");

        // Configure by the name the person uses: the tool resolves it to the id.
        tools
            .call(
                CONFIGURE_SUBBOT,
                json!({
                    "subbot": "Tester",
                    "description": "Checks a patch.",
                    "readOnly": false,
                }),
            )
            .await
            .expect("configure_subbot");
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .find(|(method, _)| method == methods::CONFIGURE_SUBBOT)
                .expect("ConfigureSubbot");
            assert_eq!(params["subbotId"], json!("sub-reviewer"));
            assert_eq!(params["description"], json!("Checks a patch."));
            assert_eq!(params["readOnly"], json!(false));
        }
        let error = tools
            .call(CONFIGURE_SUBBOT, json!({ "subbot": "Tester" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("nothing to change"), "{error}");

        // A model left out is the model it keeps, so handing it back to the
        // bot's own is a thing to ask for rather than to omit (issue #306).
        tools
            .call(CONFIGURE_SUBBOT, json!({ "subbot": "Tester", "inheritModel": true }))
            .await
            .expect("inherit the bot's model");
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .rev()
                .find(|(method, _)| method == methods::CONFIGURE_SUBBOT)
                .expect("ConfigureSubbot");
            assert_eq!(params["model"], json!({ "inheritParent": true }), "{params}");
        }
        let error = tools
            .call(
                CONFIGURE_SUBBOT,
                json!({ "subbot": "Tester", "inheritModel": true, "harness": "mock" }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("two things"), "{error}");

        // Renaming is the create rule: a name another row answers to is refused
        // with that row, and its own name (any case) is not a collision.
        let error = tools
            .call(CONFIGURE_SUBBOT, json!({ "subbot": "Tester", "name": "Worker" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        tools
            .call(CONFIGURE_SUBBOT, json!({ "subbot": "Tester", "name": "tester" }))
            .await
            .expect("its own name, in another case");

        // Naming the legacy `worker` alias configures the bot's own threads
        // model instead of a subbot row (issue #639). Bot-level read-only was
        // removed: the alias refuses a readOnly request rather than routing it.
        let refused = tools
            .call(
                CONFIGURE_SUBBOT,
                json!({ "subbot": "Ada:worker", "readOnly": true }),
            )
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("named subbot"), "{refused}");
        tools
            .call(
                CONFIGURE_SUBBOT,
                json!({
                    "subbot": "Ada:worker",
                    "harness": "mock",
                    "model": "mock-narrow",
                }),
            )
            .await
            .expect("configure the bot's threads model through the legacy alias");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes
                .iter()
                .rev()
                .find(|(method, _)| method == methods::SET_BOT_THREADS)
                .expect("SetBotThreads");
            assert_eq!(method, methods::SET_BOT_THREADS);
            assert_eq!(params["botId"], json!("ada"), "{params}");
            assert_eq!(params["model"]["model"], json!("mock-narrow"), "{params}");
            assert!(params.get("readOnly").is_none(), "{params}");
        }

        // Bind a role by the name the person uses; naming a bot's `worker` (its
        // own or another's) is the unbound role, since the worker is what an
        // unbound role already runs.
        let bound = tools
            .call(
                SET_ROLE_BINDING,
                json!({ "role": "implementer", "subbot": "Tester" }),
            )
            .await
            .expect("set_role_binding");
        assert_eq!(bound["roles"][0]["subbotId"], json!("sub-reviewer"));
        // The reserved name is read without case here too (issue #443): a
        // `WORKER` binding is the unbound role, not a subbot lookup that could
        // find a row named `Worker`.
        for worker in ["Ada:worker", "worker", "Worker", "WORKER"] {
            tools
                .call(
                    SET_ROLE_BINDING,
                    json!({ "role": "implementer", "subbot": worker }),
                )
                .await
                .unwrap_or_else(|error| panic!("clear a role with {worker}: {error}"));
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .rev()
                .find(|(method, _)| method == methods::SET_ROLE_BINDING)
                .expect("SetRoleBinding");
            assert!(params.get("subbot").is_none(), "{worker}: {params}");
            assert_eq!(
                params["clearSubbot"],
                json!(true),
                "naming a worker clears explicitly: {worker}: {params}"
            );
        }
        let error = tools
            .call(
                SET_ROLE_BINDING,
                json!({ "role": "reviewer", "subbot": "Nobody" }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no such subbot"), "{error}");

        // Issue #608: a role-only call changes nothing and reads the roles
        // instead of silently clearing the identity; clearing needs the flag.
        {
            let writes_before = world.writes.lock().unwrap().len();
            let read_only = tools
                .call(SET_ROLE_BINDING, json!({ "role": "implementer" }))
                .await
                .expect("role-only call reads");
            assert_eq!(read_only["roles"][0]["subbotId"], json!("sub-reviewer"), "{read_only}");
            assert!(
                read_only["note"].as_str().unwrap_or_default().contains("Nothing changed"),
                "{read_only}"
            );
            assert_eq!(
                world.writes.lock().unwrap().len(),
                writes_before,
                "role-only call must not write"
            );
            let reads = world.reads.lock().unwrap();
            assert!(
                reads.iter().rev().any(|(method, _)| method == methods::LIST_ROLE_BINDINGS),
                "role-only call reads through ListRoleBindings: {reads:?}"
            );
        }
        // The explicit role-binding read tool, account and one-bot views.
        let listed = tools
            .call(LIST_ROLE_BINDINGS, json!({}))
            .await
            .expect("list_role_bindings");
        assert_eq!(listed["roles"][0]["role"], json!("implementer"), "{listed}");
        let by_bot = tools
            .call(LIST_ROLE_BINDINGS, json!({ "bot": "Ada" }))
            .await
            .expect("list_role_bindings for one bot");
        assert_eq!(by_bot["roles"][0]["subbotId"], json!("sub-reviewer"), "{by_bot}");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::LIST_ROLE_BINDINGS)
                .expect("ListRoleBindings");
            assert_eq!(params["bot"], json!("ada"), "{params}");
        }
        // Explicit clearModel only sends that flag and leaves identity alone.
        tools
            .call(SET_ROLE_BINDING, json!({ "role": "implementer", "clearModel": true }))
            .await
            .expect("clear model explicitly");
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .rev()
                .find(|(method, _)| method == methods::SET_ROLE_BINDING)
                .expect("SetRoleBinding");
            assert_eq!(params["clearModel"], json!(true), "{params}");
            assert!(params.get("clearSubbot").is_none(), "{params}");
        }
        let error = tools
            .call(
                SET_ROLE_BINDING,
                json!({ "role": "implementer", "subbot": "Tester", "clearSubbot": true }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("two things"), "{error}");

        // And the list, for one bot.
        let listed = tools
            .call(LIST_SUBBOTS, json!({ "bot": "Ada" }))
            .await
            .expect("list_subbots");
        assert_eq!(listed["subbots"][0]["id"], json!("sub-reviewer"));

        // Issue #609: one subbot by id/name, from Settings. The legacy `worker`
        // alias is the bot itself, not a subbot row (issue #639).
        for (args, expected) in [
            (json!({ "subbot": "Tester", "bot": "Ada" }), "sub-reviewer"),
            (json!({ "subbot": "sub-reviewer" }), "sub-reviewer"),
        ] {
            let single = tools.call(GET_SUBBOT, args.clone()).await.expect("get_subbot");
            assert_eq!(single["subbot"]["id"], json!(expected), "{args}: {single}");
            assert!(single.get("subbots").is_none(), "one row, not the list: {single}");
        }
        let alias = tools
            .call(GET_SUBBOT, json!({ "subbot": "worker", "bot": "Ada" }))
            .await
            .unwrap_err();
        assert!(alias.to_string().contains("legacy alias"), "{alias}");
        let error = tools
            .call(GET_SUBBOT, json!({ "subbot": "Nobody", "bot": "Ada" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no such subbot"), "{error}");
    }

    /// Issue #240: the review tool waits for the verdict of the stage the run
    /// is in. The thread row says who reviews, not what is under review — read
    /// from the wrong one, every verdict looked like a stage that had moved.
    #[tokio::test]
    async fn a_review_returns_the_verdict_of_the_stage_the_run_is_in() {
        let world = Arc::new(World {
            reviewing: true,
            ..Default::default()
        });
        let tools = agent_tools(
            world,
            Origin {
                chat_id: Some("chat-thread".into()),
                device_id: Some("dev-local".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let reply = tools
            .call(WORKFLOW_REVIEW, json!({}))
            .await
            .expect("a review");
        assert_eq!(reply["thread"]["chatId"], "chat-review");
        assert_eq!(reply["verdict"]["stage"], "review");
        assert_eq!(reply["verdictKind"], "advance");
        assert!(
            reply["note"]
                .as_str()
                .unwrap_or_default()
                .contains("advance"),
            "{reply}"
        );
    }

    /// The settings bot's tools: offered only in its own conversation, and
    /// wired to the engine calls that gate on the same thing.
    #[tokio::test]
    async fn the_settings_bot_makes_configures_renames_and_deletes_bots_and_no_one_else_does() {
        let world = Arc::new(World::default());
        // Every other bot's conversation, and a plain chat: not a settings
        // surface (the engine refuses those callers too).
        for origin in [
            Origin {
                chat_id: Some("ada-chat".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
            origin("chat-alpha-1"),
        ] {
            let tools = agent_tools(world.clone(), origin);
            for name in [
                CREATE_BOT_TOOL,
                READ_BOT_MODEL_DEFAULT,
                SET_BOT_MODEL_DEFAULT_TOOL,
                CONFIGURE_BOT_MODEL,
                CONFIGURE_BOT_CAPABILITIES,
                RENAME_BOT,
                DELETE_BOT_TOOL,
            ] {
                assert!(!tools.has(name), "{name} is the settings bot's");
            }
        }

        let settings = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("settings-chat".into()),
                bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
                ..Default::default()
            },
        );
        for name in [
            CREATE_BOT_TOOL,
            READ_BOT_MODEL_DEFAULT,
            SET_BOT_MODEL_DEFAULT_TOOL,
            CONFIGURE_BOT_MODEL,
            CONFIGURE_BOT_CAPABILITIES,
            RENAME_BOT,
            DELETE_BOT_TOOL,
        ] {
            assert!(settings.has(name));
        }

        // Create: the purpose and the binding go to the engine as given.
        let made = settings
            .call(
                CREATE_BOT_TOOL,
                json!({
                    "name": "Ada",
                    "purpose": "You look after the pond site.",
                    "harness": "mock",
                    "model": "mock-1",
                }),
            )
            .await
            .unwrap();
        assert_eq!(made["bot"]["name"], "Ada", "{made}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::NEW_BOT);
            assert_eq!(params["name"], "Ada");
            assert_eq!(params["purpose"], "You look after the pond site.");
            assert_eq!(params["harness"], "mock");
        }

        // Issue #1200: MCP bot creation is local-only and says so by name
        // instead of quietly creating on the local engine a caller named for
        // another host; naming this engine's own device still works.
        let writes_before = world.writes.lock().unwrap().len();
        let refused = settings
            .call(
                CREATE_BOT_TOOL,
                json!({ "name": "Remote", "deviceId": "dev-remote" }),
            )
            .await
            .expect_err("MCP cannot create a bot owned by another engine");
        assert!(
            refused.to_string().contains("local-only") && refused.to_string().contains("dev-remote"),
            "{refused}"
        );
        assert_eq!(
            world.writes.lock().unwrap().len(),
            writes_before,
            "the refused create wrote nothing"
        );
        let local = settings
            .call(
                CREATE_BOT_TOOL,
                json!({ "name": "Local", "deviceId": "dev-local" }),
            )
            .await
            .expect("the local device id is accepted");
        assert_eq!(local["bot"]["name"], "Local", "{local}");

        // Configure: no harness reads and changes nothing; one applies the
        // binding to that bot, by the id the read answered with.
        let read = settings
            .call(CONFIGURE_BOT_MODEL, json!({ "bot": "ada" }))
            .await
            .unwrap();
        assert_eq!(read["bot"]["backend"]["model"], "mock-1", "{read}");
        assert!(read["note"].as_str().unwrap().contains("Nothing changed"));
        let changed = settings
            .call(
                CONFIGURE_BOT_MODEL,
                json!({ "bot": "ada", "harness": "mock", "model": "mock-narrow" }),
            )
            .await
            .unwrap();
        assert_eq!(changed["bot"]["backend"]["model"], "mock-narrow", "{changed}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::SET_BOT_BINDING);
            assert_eq!(params["botId"], "ada");
            assert_eq!(params["backend"]["model"], "mock-narrow");
        }

        // Rename: by the id the read answered with, as the person said it.
        let renamed = settings
            .call(RENAME_BOT, json!({ "bot": "ada", "name": "Ada Lovelace" }))
            .await
            .unwrap();
        assert_eq!(renamed["bot"]["name"], "Ada Lovelace", "{renamed}");
        assert!(renamed["note"].as_str().unwrap().contains("Renamed"));
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::RENAME_BOT);
            assert_eq!(params["botId"], "ada");
            assert_eq!(params["name"], "Ada Lovelace");
        }
        assert!(settings.call(RENAME_BOT, json!({ "name": " " })).await.is_err());

        // Delete: refused for the settings bot itself before anything is
        // written, and otherwise the engine's delete.
        let refused = settings.call(DELETE_BOT_TOOL, json!({ "bot": "settings" })).await;
        assert!(
            refused.unwrap_err().contains("cannot be deleted"),
            "the settings bot is not deletable"
        );
        let deleted = settings.call(DELETE_BOT_TOOL, json!({ "bot": "ada" })).await.unwrap();
        assert_eq!(deleted["deleted"], json!(true), "{deleted}");
        assert_eq!(deleted["bot"]["name"], json!("Ada"), "{deleted}");

        // The shared bot default: read-only, no write, and the answer keeps
        // "none is set" apart from "a harness is set with no model"
        // (issue #108) — Settings says what an unpinned bot will run from it.
        let none = settings
            .call(READ_BOT_MODEL_DEFAULT, json!({}))
            .await
            .unwrap();
        assert_eq!(none["set"], json!(false), "{none}");
        assert!(none["default"].is_null(), "{none}");
        assert!(
            none["note"].as_str().unwrap().contains("No shared bot default"),
            "{none}"
        );
        {
            let reads = world.reads.lock().unwrap();
            assert!(
                reads.iter().any(|(method, _)| method == methods::GET_BOT_MODEL_DEFAULT),
                "it read the default: {reads:?}"
            );
        }
        let open = Arc::new(World {
            bot_default: Some(json!({ "harness": "mock", "model": null, "reasoning": null })),
            ..Default::default()
        });
        let open_settings = agent_tools(
            open.clone(),
            Origin {
                chat_id: Some("settings-chat".into()),
                bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
                ..Default::default()
            },
        );
        let read = open_settings
            .call(READ_BOT_MODEL_DEFAULT, json!({}))
            .await
            .unwrap();
        assert_eq!(read["set"], json!(true), "{read}");
        assert_eq!(read["default"]["harness"], json!("mock"), "{read}");
        assert!(read["default"]["model"].is_null(), "{read}");
        assert!(
            read["note"].as_str().unwrap().contains("names a harness and no model"),
            "{read}"
        );
        assert!(open.writes.lock().unwrap().is_empty(), "reading writes nothing");

        // Issue #607: set/clear the shared default through the tool. Naming
        // nothing (and no `clear`) is refused before any write, as is
        // `clear` beside a binding; a set carries the binding as given, an
        // empty model becomes unpinned, and the previous value answers back.
        for bad in [json!({}), json!({ "clear": true, "harness": "mock" })] {
            let refused = open_settings.call(SET_BOT_MODEL_DEFAULT_TOOL, bad.clone()).await;
            assert!(refused.is_err(), "{bad:?} must be refused: {refused:?}");
        }
        assert!(open.writes.lock().unwrap().is_empty(), "refusals write nothing");
        let set = open_settings
            .call(
                SET_BOT_MODEL_DEFAULT_TOOL,
                json!({ "harness": "mock", "model": "", "reasoning": "high" }),
            )
            .await
            .unwrap();
        assert_eq!(set["set"], json!(true), "{set}");
        assert_eq!(set["default"]["harness"], json!("mock"), "{set}");
        assert!(set["default"]["model"].is_null(), "empty model is unpinned: {set}");
        assert_eq!(set["default"]["reasoning"], json!("high"), "{set}");
        assert_eq!(set["previous"]["harness"], json!("mock"), "{set}");
        {
            let writes = open.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::SET_BOT_MODEL_DEFAULT);
            assert_eq!(params["backend"]["harness"], json!("mock"));
        }
        let cleared = open_settings
            .call(SET_BOT_MODEL_DEFAULT_TOOL, json!({ "clear": true }))
            .await
            .unwrap();
        assert_eq!(cleared["set"], json!(false), "{cleared}");
        assert!(cleared["default"].is_null(), "{cleared}");
        {
            let writes = open.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::SET_BOT_MODEL_DEFAULT);
            assert!(params["backend"].is_null(), "clear sends no backend: {params}");
        }
    }

    /// Issue #659: configure_bot_capabilities changes a bot's zeron tool
    /// profile/categories through SetBotToolProfile, and still reads without
    /// arguments.
    #[tokio::test]
    async fn configure_bot_capabilities_changes_the_zeron_tool_profile() {
        let world = Arc::new(World::default());
        let settings = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("settings-chat".into()),
                bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
                ..Default::default()
            },
        );
        let read = settings
            .call(CONFIGURE_BOT_CAPABILITIES, json!({ "bot": "ada" }))
            .await
            .unwrap();
        assert!(read["note"].as_str().unwrap().contains("Nothing changed"), "{read}");
        assert!(world.writes.lock().unwrap().is_empty());

        let changed = settings
            .call(
                CONFIGURE_BOT_CAPABILITIES,
                json!({ "bot": "ada", "toolCategories": ["themes"], "includeAvailable": false }),
            )
            .await
            .unwrap();
        assert_eq!(changed["previous"]["toolProfile"], json!({ "profile": "default", "categories": [] }), "{changed}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().expect("a write");
            assert_eq!(method, methods::SET_BOT_TOOL_PROFILE);
            assert_eq!(params["botId"], json!("ada"));
            assert_eq!(params["categories"], json!(["themes"]));
            assert!(params.get("profile").is_none(), "only the category was named: {params}");
        }
        world.writes.lock().unwrap().clear();
        settings
            .call(
                CONFIGURE_BOT_CAPABILITIES,
                json!({ "bot": "ada", "toolProfile": "full", "includeAvailable": false }),
            )
            .await
            .unwrap();
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().expect("a write");
            assert_eq!(method, methods::SET_BOT_TOOL_PROFILE);
            assert_eq!(params["profile"], json!("full"));
        }
        world.writes.lock().unwrap().clear();
        settings
            .call(
                CONFIGURE_BOT_CAPABILITIES,
                json!({ "bot": "ada", "toolProfile": "default", "includeAvailable": false }),
            )
            .await
            .unwrap();
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().expect("a write");
            assert_eq!(method, methods::SET_BOT_TOOL_PROFILE);
            assert_eq!(params["profile"], json!("default"));
            assert!(
                params.get("categories").is_none(),
                "default replaces the profile; the engine clears old categories: {params}"
            );
        }
        world.writes.lock().unwrap().clear();
        settings
            .call(
                CONFIGURE_BOT_CAPABILITIES,
                json!({
                    "bot": "ada",
                    "toolProfile": { "profile": "default", "categories": ["plugins", "templates"] },
                    "includeAvailable": false,
                }),
            )
            .await
            .unwrap();
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().expect("a write");
            assert_eq!(method, methods::SET_BOT_TOOL_PROFILE);
            assert_eq!(params["profile"], json!("default"));
            assert_eq!(params["categories"], json!(["plugins", "templates"]));
        }
        let refused = settings
            .call(
                CONFIGURE_BOT_CAPABILITIES,
                json!({ "bot": "ada", "toolCategories": ["bogus"] }),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("bogus") && refused.contains("themes"), "{refused}");
    }

    /// Issues #610/#611/#612: the settings bot reads light bot settings and
    /// links/unlinks existing projects from its own conversation only; the
    /// writes for limits, send mode and archive stay absent.
    #[tokio::test]
    async fn settings_reads_light_bot_settings_and_links_projects_only_from_settings() {
        let world = Arc::new(World::default());
        let other = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("ada-chat".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        let plain = agent_tools(world.clone(), origin("chat-alpha-1"));
        for tools in [&other, &plain] {
            for name in [
                LIST_ROLE_BINDINGS,
                GET_SUBBOT,
                LINK_BOT_PROJECT,
                UNLINK_BOT_PROJECT,
                LIST_BOT_MODELS,
                READ_BOT_SETTINGS,
            ] {
                assert!(!tools.has(name), "{name} is the settings bot's");
            }
        }

        let settings = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("settings-chat".into()),
                bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
                ..Default::default()
            },
        );
        for name in [
            LIST_ROLE_BINDINGS,
            GET_SUBBOT,
            LINK_BOT_PROJECT,
            UNLINK_BOT_PROJECT,
            LIST_BOT_MODELS,
            READ_BOT_SETTINGS,
        ] {
            assert!(settings.has(name), "{name} is offered to Settings");
        }
        // No write tools for thread limits, send mode or bot archive (issue #612).
        for name in [
            "set_bot_thread_limits",
            "set_thread_limits",
            "set_bot_send_mode",
            "set_send_mode",
            "set_bot_archived",
        ] {
            assert!(!settings.has(name), "{name} stays the person's");
            assert!(!other.has(name), "{name} stays the person's");
        }

        // Issue #611: the light all-bots model list carries backend + pinned
        // and asks ListBots for includeBackend.
        let models = settings.call(LIST_BOT_MODELS, json!({})).await.expect("list_bot_models");
        assert_eq!(models["bots"][0]["id"], json!("ada"), "{models}");
        assert_eq!(models["bots"][0]["backend"]["model"], json!("mock-1"), "{models}");
        assert_eq!(models["bots"][0]["pinned"], json!(true), "{models}");
        assert_eq!(models["bots"][1]["pinned"], json!(false), "{models}");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::LIST_BOTS)
                .expect("ListBots");
            assert_eq!(params["includeBackend"], json!(true), "{params}");
        }

        // Issues #611/#612: one light read of a bot's settings carries limits,
        // send mode and archive without the device-wide available lists, and
        // says the writes are the person's.
        let read = settings
            .call(READ_BOT_SETTINGS, json!({ "bot": "ada" }))
            .await
            .expect("read_bot_settings");
        assert_eq!(read["bot"]["threadLimits"]["resolved"]["openPerBot"], json!(2), "{read}");
        assert_eq!(read["bot"]["sendMode"]["resolved"], json!("steer"), "{read}");
        assert!(read["bot"]["skills"].get("available").is_none(), "{read}");
        assert!(read["bot"]["mcpServers"].get("available").is_none(), "{read}");
        let note = read["note"].as_str().unwrap_or_default();
        assert!(note.contains("Read-only") && note.contains("person's"), "{note}");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::BOT_SETTINGS)
                .expect("BotSettings");
            assert_eq!(params["includeAvailable"], json!(false), "{params}");
        }
        let full = settings
            .call(READ_BOT_SETTINGS, json!({ "bot": "ada", "includeAvailable": true }))
            .await
            .expect("read_bot_settings with available");
        assert!(full["bot"]["skills"]["available"].is_array(), "{full}");
        assert!(full["bot"]["mcpServers"]["available"].is_array(), "{full}");

        // configure_bot_model's read can drop available too.
        let read_model = settings
            .call(CONFIGURE_BOT_MODEL, json!({ "bot": "ada", "includeAvailable": false }))
            .await
            .expect("configure_bot_model read");
        assert!(read_model["bot"]["skills"].get("available").is_none(), "{read_model}");
        {
            let reads = world.reads.lock().unwrap();
            let (_, params) = reads
                .iter()
                .rev()
                .find(|(method, _)| method == methods::BOT_SETTINGS)
                .expect("BotSettings");
            assert_eq!(params["includeAvailable"], json!(false), "{params}");
        }

        // Issue #610: link and unlink go through the engine methods with the
        // bot id resolved, and say the caller pin.
        let linked = settings
            .call(
                LINK_BOT_PROJECT,
                json!({ "bot": "Ada", "project": "space-1", "role": "the pond" }),
            )
            .await
            .expect("link_bot_project");
        assert_eq!(linked["bot"]["id"], json!("ada"), "{linked}");
        assert!(
            linked["note"].as_str().unwrap_or_default().contains("Only the settings bot"),
            "{linked}"
        );
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::LINK_BOT_PROJECT);
            assert_eq!(params["botId"], json!("ada"), "{params}");
            assert_eq!(params["project"], json!("space-1"), "{params}");
            assert_eq!(params["role"], json!("the pond"), "{params}");
        }
        let unlinked = settings
            .call(UNLINK_BOT_PROJECT, json!({ "bot": "Ada", "project": "space-1" }))
            .await
            .expect("unlink_bot_project");
        assert_eq!(unlinked["bot"]["id"], json!("ada"), "{unlinked}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::UNLINK_BOT_PROJECT);
            assert_eq!(params["botId"], json!("ada"), "{params}");
            assert_eq!(params["project"], json!("space-1"), "{params}");
        }
        let refused = settings
            .call(LINK_BOT_PROJECT, json!({ "bot": "Ada", "project": " " }))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("project"), "{refused}");
    }

    /// Issue #108: what a harness reads before it creates a bot. The schema may
    /// not say an omitted model means the harness's default — the pre-#85
    /// wording that made Settings pin a catalog model — and it names the shared
    /// bot default's place in the order instead.
    #[test]
    fn the_create_bot_text_puts_the_shared_bot_default_above_the_harness() {
        let def = catalog()
            .into_iter()
            .find(|d| d.name == CREATE_BOT_TOOL)
            .expect("listed");
        let model = def.input_schema["properties"]["model"]["description"]
            .as_str()
            .expect("a model description");
        let reasoning = def.input_schema["properties"]["reasoning"]["description"]
            .as_str()
            .expect("a reasoning description");
        for text in [def.description, model, reasoning] {
            assert!(text.contains("shared bot default"), "{text}");
            for banned in [
                "the harness's own default decides",
                "the harness's default decides",
                "go back to the harness's default",
            ] {
                assert!(!text.contains(banned), "{banned} came back:\n{text}");
            }
        }
        // Omitting the model is a real state, said as such, and the default is
        // readable so Settings never has to guess at one.
        assert!(model.contains("pins no model"), "{model}");
        assert!(model.contains("read_bot_model_default"), "{model}");
        assert!(def.description.contains("read_bot_model_default"), "{}", def.description);
        let read = catalog()
            .into_iter()
            .find(|d| d.name == READ_BOT_MODEL_DEFAULT)
            .expect("listed");
        assert!(read.description.contains("set_bot_model_default"), "{}", read.description);
        let set = catalog()
            .into_iter()
            .find(|d| d.name == SET_BOT_MODEL_DEFAULT_TOOL)
            .expect("listed");
        assert!(set.description.contains("clear"), "{}", set.description);
        assert_eq!(set.input_schema["properties"]["clear"]["type"], json!("boolean"));
        assert!(read.description.contains("set: false"), "{}", read.description);
        assert!(read.description.contains("null model"), "{}", read.description);
    }

    #[tokio::test]
    async fn device_stats_asks_the_chosen_device_and_names_it() {
        let def = catalog().into_iter().find(|d| d.name == DEVICE_STATS).expect("listed");
        assert_eq!(def.input_schema["properties"]["device"]["type"], "string");
        assert!(def.input_schema.get("required").is_none(), "device is optional");

        let stats = json!({
            "os": { "name": "Darwin", "arch": "arm64" },
            "memory": { "totalBytes": 34359738368u64, "availableBytes": null },
            "zeron": { "engineVersion": "0.2.139" }
        });
        let world = Arc::new(World { stats: Some(stats.clone()), ..Default::default() });
        let tools = tools(world.clone(), Origin::default());
        assert!(tools.has(DEVICE_STATS));

        // Local: no target, the engine answers for itself.
        let local = tools.call(DEVICE_STATS, json!({})).await.unwrap();
        assert_eq!(local["device"], json!({ "id": "dev-local", "name": "Laptop", "local": true }));
        assert_eq!(local["stats"], stats, "the report passes through as is, nulls kept");
        // By name: routed to that device.
        let remote = tools.call(DEVICE_STATS, json!({ "device": "worker" })).await.unwrap();
        assert_eq!(remote["device"], json!({ "id": "dev-remote", "name": "Worker", "local": false }));
        let reads = world.reads.lock().unwrap().clone();
        let targets: Vec<&Value> = reads
            .iter()
            .filter(|(m, _)| m == methods::DEVICE_STATS)
            .map(|(_, p)| &p["targetDeviceId"])
            .collect();
        assert_eq!(targets, [&Value::Null, &json!("dev-remote")]);

        // Not one of this account's devices: refused before anything is asked.
        let error = tools.call(DEVICE_STATS, json!({ "device": "someone-elses" })).await.unwrap_err();
        assert!(error.contains("no device matches"), "{error}");
        assert_eq!(world.reads.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn device_stats_says_when_a_device_is_away_or_this_engine_is_old() {
        let dark = Arc::new(World { stats: Some(json!({})), remote_dark: true, ..Default::default() });
        let error = tools(dark, Origin::default())
            .call(DEVICE_STATS, json!({ "device": "dev-remote" }))
            .await
            .unwrap_err();
        assert!(error.contains("offline"), "{error}");

        let old = Arc::new(World::default());
        let error = tools(old, Origin::default()).call(DEVICE_STATS, json!({})).await.unwrap_err();
        assert!(error.contains("too old to report stats"), "{error}");
    }

    #[test]
    fn the_show_visual_example_passes_its_own_check() {
        let start = SHOW_VISUAL_DESCRIPTION.find("local s = ui.state").unwrap();
        let end = start
            + SHOW_VISUAL_DESCRIPTION[start..]
                .find("\n\nCrosspond runs the script")
                .unwrap();
        let report = zeron_visual::check(&SHOW_VISUAL_DESCRIPTION[start..end], 1).unwrap();
        assert_eq!(report.interactions, 2, "both tabs");
    }

    #[tokio::test]
    async fn show_visual_is_offered_only_inside_a_chat() {
        let world = Arc::new(World::default());
        let outside = tools(world.clone(), Origin::default());
        assert!(!outside.has("show_visual"));
        assert!(
            outside
                .call(
                    "show_visual",
                    json!({ "script": "return ui.text 'x'", "title": "x" })
                )
                .await
                .is_err()
        );

        let inside = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(inside.has("show_visual"));
        // The guidance names every color the runtime accepts.
        for name in zeron_visual::TOKEN_NAMES {
            assert!(SHOW_VISUAL_DESCRIPTION.contains(name), "{name}");
        }
        let shown = inside
            .call(
                "show_visual",
                json!({ "script": "return ui.text 'chart'", "title": "Chart" }),
            )
            .await
            .unwrap();
        assert_eq!(shown["visual"]["title"], "Chart");
        let writes = world.writes.lock().unwrap();
        let (method, params) = writes.last().unwrap();
        assert_eq!(method, methods::PUBLISH_VISUAL);
        assert_eq!(params["chatId"], "chat-alpha-1");
        assert_eq!(params["script"], "return ui.text 'chart'");
    }

    #[tokio::test]
    async fn show_image_sends_the_file_only_from_inside_a_chat() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("before.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\nfixture").unwrap();
        let path = file.to_string_lossy().into_owned();
        let world = Arc::new(World::default());
        let outside = tools(world.clone(), Origin::default());
        assert!(!outside.has("show_image"));
        assert!(!outside.has("wait_on_background"), "a wait is a chat's agent's to say");
        assert!(
            outside
                .call("show_image", json!({ "path": path }))
                .await
                .is_err()
        );

        let inside = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(inside.has("show_image"));
        // (Offered only where the runtime wakes its agent: its own test.)
        assert!(!inside.has("wait_on_background"));
        let shown = inside
            .call("show_image", json!({ "path": path }))
            .await
            .unwrap();
        assert_eq!(shown["image"]["name"], "before.png");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::PUBLISH_IMAGE);
            assert_eq!(params["chatId"], "chat-alpha-1");
            let data = base64::engine::general_purpose::STANDARD
                .decode(params["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(data, b"\x89PNG\r\n\x1a\nfixture");
        }

        let missing = inside
            .call("show_image", json!({ "path": "/nonexistent/shot.png" }))
            .await
            .unwrap_err();
        assert!(
            missing.contains("can't read /nonexistent/shot.png"),
            "{missing}"
        );
        let huge = dir.path().join("huge.png");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(zeron_proto::IMAGE_MAX_BYTES as u64 + 1)
            .unwrap();
        let error = inside
            .call("show_image", json!({ "path": huge.to_string_lossy() }))
            .await
            .unwrap_err();
        assert!(error.contains("over 10 MB"), "{error}");
        assert_eq!(
            world.writes.lock().unwrap().len(),
            1,
            "nothing else was sent"
        );
    }

    #[tokio::test]
    async fn list_and_read_chats() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let listed = tools.call("list_chats", json!({})).await.unwrap();
        assert_eq!(listed["total"], 2);
        // Newest activity first: Beta was created later.
        assert_eq!(listed["chats"][0]["title"], "Beta");
        assert_eq!(listed["chats"][1]["project"]["name"], "comet");
        assert_eq!(listed["chats"][1]["status"], "idle");

        let read = tools
            .call("read_chat", json!({ "chat": "alpha" }))
            .await
            .unwrap();
        assert_eq!(read["total"], 2);
        assert_eq!(read["messages"][1]["text"], "hello back");

        let read = tools
            .call("read_chat", json!({ "chat": "chat-alpha", "limit": 1 }))
            .await
            .unwrap();
        assert_eq!(read["returned"], 1);
        assert_eq!(read["olderRemaining"], 1);
        assert_eq!(read["messages"][0]["id"], "a1");
    }

    #[tokio::test]
    async fn send_attributes_and_refuses_self() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let err = tools
            .call("send_message", json!({ "chat": "beta", "text": "loop" }))
            .await
            .unwrap_err();
        assert!(err.contains("own chat"), "{err}");

        let sent = tools
            .call(
                "send_message",
                json!({ "chat": "alpha", "text": "please review" }),
            )
            .await
            .unwrap();
        assert_eq!(sent["sent"]["delivery"], "run");
        let writes = world.writes.lock().unwrap();
        let (method, params) = writes.last().expect("a queued command");
        assert_eq!(method, methods::QUEUE_COMMAND);
        assert_eq!(params["chatId"], "chat-alpha-1");
        assert_eq!(params["command"]["kind"], "run");
        let prompt = params["command"]["request"]["prompt"].as_str().unwrap();
        assert!(
            prompt.starts_with("[Message from Crosspond chat Beta (chat-bet)"),
            "{prompt}"
        );
        assert!(prompt.ends_with("please review"));
        assert!(prompt.contains("tool, chat chat-beta-2.]"), "{prompt}");
        assert_eq!(params["command"]["request"]["cwd"], "/repo/comet");
        assert_eq!(params["command"]["request"]["harness"], "claude-code");
        assert_eq!(params["command"]["request"]["model"], "opus");
    }

    #[tokio::test]
    async fn replies_use_the_full_id_with_multiple_voice_orchestrators() {
        let first = "voice-orchestrator-11111111-1111-4111-8111-111111111111";
        let second = "voice-orchestrator-22222222-2222-4222-8222-222222222222";
        let world = Arc::new(World {
            extra_chats: [first, second]
                .into_iter()
                .map(|id| {
                    json!({
                        "id": id, "deviceId": "dev-local", "title": "Voice session",
                        "archived": false, "createdAt": "2026-10-01T00:00:00Z"
                    })
                })
                .collect(),
            ..Default::default()
        });
        let orchestrator = tools(
            world.clone(),
            Origin {
                chat_id: Some(second.into()),
                device_id: None,
                ..Default::default()
            },
        );
        let error = orchestrator
            .zeron
            .resolve_chat("voice-or")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("2 chats start with"), "{error}");
        orchestrator
            .call(
                "send_message",
                json!({
                    "chat": "alpha", "text": "please review"
                }),
            )
            .await
            .unwrap();
        let reply_id = {
            let writes = world.writes.lock().unwrap();
            let prompt = writes.last().unwrap().1["command"]["request"]["prompt"]
                .as_str()
                .unwrap();
            prompt
                .split_once("tool, chat ")
                .unwrap()
                .1
                .split_once(".]\n\n")
                .unwrap()
                .0
                .to_owned()
        };
        assert_eq!(reply_id, second);
        let worker = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        worker
            .call(
                "send_message",
                json!({
                    "chat": reply_id, "text": "review complete"
                }),
            )
            .await
            .unwrap();
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.last().unwrap().1["chatId"], second);
    }

    #[tokio::test]
    async fn auto_steers_busy_chats_even_at_turn_boundaries_or_after_long_quiet_tools() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let chats = tools.zeron.chats().await.unwrap();
        let session = Session {
            chat_id: chats[0].id.clone(),
            device_id: "dev-local".into(),
            status: SessionStatus::Working,
            started_at: None,
            updated_at: chrono::Utc::now() - chrono::Duration::minutes(10),
            last_completed_turn: None,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
        };
        // No mid-turn capability is required for a live mailbox delivery.
        let sent = tools
            .deliver(
                &chats[0],
                None,
                &[],
                Some(&session),
                "follow up".into(),
                "auto",
                "m1".into(),
            )
            .await
            .unwrap();
        assert_eq!(sent.receipt["delivery"], "steer");
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, methods::QUEUE_COMMAND);
        assert_eq!(writes[0].1["command"]["kind"], "steer");
    }

    #[tokio::test]
    async fn create_chat_writes_the_row_and_validates_model() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let err = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "model": "nope" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not offered"), "{err}");

        let created = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "model": "sonnet", "title": "Review", "prompt": "go" }),
            )
            .await
            .unwrap();
        let chat_id = created["chatId"].as_str().unwrap().to_owned();
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.len(), 3, "createChat, renameChat, run");
        assert_eq!(writes[0].1["op"], "createChat");
        assert_eq!(writes[0].1["chatId"], chat_id);
        assert_eq!(writes[0].1["spaceId"], "space-1");
        assert!(
            writes[0].1.get("parentChatId").is_none(),
            "no origin, no parent"
        );
        assert_eq!(writes[0].1["config"]["harness"], "claude-code");
        assert_eq!(writes[0].1["config"]["model"], "sonnet");
        assert_eq!(writes[1].1["op"], "renameChat");
        assert_eq!(writes[2].0, methods::QUEUE_COMMAND);
        assert_eq!(writes[2].1["command"]["request"]["prompt"], "go");
    }

    #[tokio::test]
    async fn create_chat_records_the_origin_as_parent() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                device_id: None,
                ..Default::default()
            },
        );
        let created = tools
            .call("create_chat", json!({ "project": "space-1" }))
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-beta-2");
        assert_eq!(
            world.writes.lock().unwrap()[0].1["parentChatId"],
            "chat-beta-2"
        );

        // An explicit parent (by title) overrides the origin.
        let created = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "parent": "Alpha" }),
            )
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        let err = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "parent": "nope" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("no chat matches"), "{err}");
    }

    fn parent_tools(world: &Arc<World>, chat: &str) -> Tools {
        tools(
            world.clone(),
            Origin {
                chat_id: Some(chat.into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        )
    }

    fn methods_written(world: &World) -> Vec<String> {
        world.writes.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }

    /// A bot's own thread is not a delegated task (issue #409): with async
    /// delegation on, a follow-up to it goes through the thread supervisor, so
    /// the bot is woken once by the `[result for …]` turn — not also by a
    /// delegated result from a second ledger. A plain subagent still delegates.
    #[tokio::test]
    async fn a_follow_up_to_a_bot_thread_is_not_a_delegated_task() {
        let child = |id: &str, bot_kind: Option<&str>| {
            let mut row = json!({
                "id": id, "deviceId": "dev-local", "title": "Work",
                "archived": false, "spaceId": "space-1",
                "parentChatId": "chat-alpha-1", "childKind": "subagent",
                "config": { "harness": "claude-code", "model": "opus", "reasoning": null, "sandbox": "workspace-write" },
                "createdAt": "2026-09-01T00:00:00Z"
            });
            if let Some(kind) = bot_kind {
                row["botId"] = json!("ada");
                row["botChatKind"] = json!(kind);
            }
            row
        };

        let world = Arc::new(World {
            extra_chats: vec![child("chat-thread-1", Some("thread"))],
            ..Default::default()
        });
        let tools = parent_tools(&world, "chat-alpha-1");
        let sent = tools
            .call(
                "send_message",
                json!({ "chat": "chat-thread-1", "text": "and now the second thing" }),
            )
            .await
            .expect("send_message");
        assert_eq!(sent["sent"]["delivery"], "run", "{sent}");
        assert!(sent.get("taskId").is_none(), "{sent}");
        let written = methods_written(&world);
        assert!(
            !written.contains(&methods::REGISTER_DELEGATED_TASK.to_string()),
            "the thread supervisor owns it: {written:?}"
        );
        assert!(written.contains(&methods::QUEUE_COMMAND.to_string()), "{written:?}");

        // The thread itself cannot report its completion by message, even with
        // async delegation off: its result returns through the supervisor, and
        // a manual report is the duplicate that starts the acknowledgement
        // loop (issue #593). Saying it must be heard is still allowed.
        let from_thread = self::tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-thread-1".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let refused = from_thread
            .call("send_message", json!({ "chat": "chat-alpha-1", "text": "done: 12 lines" }))
            .await
            .unwrap_err();
        assert!(refused.contains("final reply goes back"), "{refused}");
        from_thread
            .call(
                "send_message",
                json!({ "chat": "chat-alpha-1", "text": "blocked on the schema", "peer": true }),
            )
            .await
            .expect("a thread may speak up when it must");

        // A plain subagent of the same conversation is still a delegated task.
        let world = Arc::new(World {
            extra_chats: vec![child("chat-sub-2", None)],
            ..Default::default()
        });
        let tools = parent_tools(&world, "chat-alpha-1");
        let sent = tools
            .call("send_message", json!({ "chat": "chat-sub-2", "text": "more work" }))
            .await
            .expect("send_message");
        assert!(sent.get("taskId").is_some(), "{sent}");
        assert!(methods_written(&world).contains(&methods::REGISTER_DELEGATED_TASK.to_string()));
    }

    #[tokio::test]
    async fn a_delegated_chat_returns_at_once_and_is_recorded_before_its_prompt_goes() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chat", json!({ "prompt": "do it", "title": "Parser", "wake": "all" }))
            .await
            .unwrap();
        let child = made["chatId"].as_str().unwrap();
        assert_eq!(made["taskId"], format!("task-{child}"));
        assert_eq!(made["status"], "running");
        assert!(made.get("turn").is_none());
        let writes = world.writes.lock().unwrap().clone();
        let at = |method: &str| writes.iter().position(|(m, _)| m == method).unwrap();
        assert!(at(methods::REGISTER_DELEGATED_TASK) < at(methods::QUEUE_COMMAND));
        let (_, registered) = &writes[at(methods::REGISTER_DELEGATED_TASK)];
        let (_, sent) = &writes[at(methods::QUEUE_COMMAND)];
        assert_eq!(registered["chatId"], "chat-alpha-1");
        assert_eq!(registered["mode"], "async");
        assert_eq!(registered["completionWake"], "settledOnly");
        assert_eq!(registered["messageId"], sent["command"]["messageId"]);
    }

    /// With no place named, a delegate works where its parent does; a place,
    /// another device, or another kind of chat is its own.
    #[tokio::test]
    async fn a_delegate_works_in_its_parents_folder_unless_told_where() {
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id": "chat-tree-7", "deviceId": "dev-local", "title": "Tree", "archived": false,
                "spaceId": "space-1", "cwd": "/repo/comet-worktree", "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "claude-code", "model": null, "reasoning": null, "sandbox": "workspace-write" },
            })],
            ..Default::default()
        });
        let tools = parent_tools(&world, "chat-tree-7");
        let made = |args: Value| {
            let (tools, world) = (&tools, world.clone());
            async move {
                tools.call("create_chat", args).await.unwrap();
                let writes = world.writes.lock().unwrap();
                writes
                    .iter()
                    .rev()
                    .find(|(m, p)| m == methods::MUTATE && p["op"] == "createChat")
                    .unwrap()
                    .1
                    .clone()
            }
        };
        let here = made(json!({ "title": "x" })).await;
        assert_eq!((here["spaceId"].as_str(), here["cwd"].as_str()), (Some("space-1"), Some("/repo/comet-worktree")));
        let elsewhere = made(json!({ "title": "x", "cwd": "/tmp/y" })).await;
        assert_eq!(elsewhere["cwd"], "/tmp/y");
        let remote = made(json!({ "title": "x", "device": "dev-remote", "harness": "codex" })).await;
        assert!(remote.get("spaceId").is_none() && remote["cwd"] != "/repo/comet-worktree", "{remote}");
        let alone = made(json!({ "title": "x", "kind": "chat" })).await;
        assert!(alone.get("spaceId").is_none(), "{alone}");
    }

    /// Each request says which chat it became, at its place in the call.
    #[tokio::test]
    async fn a_batch_says_which_chat_each_request_became() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chats", json!({ "requests": [{ "title": "A" }, { "title": "B", "model": "nope" }, { "title": "C" }] }))
            .await
            .unwrap();
        let mut noted: Vec<(u64, Value, Value)> = world
            .handed
            .lock()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["index"].as_u64().unwrap(),
                    p["title"].clone(),
                    p["handedChatId"].clone(),
                )
            })
            .collect();
        noted.sort_by_key(|(index, ..)| *index);
        assert_eq!(noted.len(), 2, "the one refused became nothing");
        assert_eq!((noted[0].0, &noted[0].1), (0, &json!("A")));
        assert_eq!((noted[1].0, &noted[1].1), (2, &json!("C")));
        assert_eq!(noted[1].2, made["results"][2]["result"]["chatId"]);
    }

    #[tokio::test]
    async fn only_a_subagent_with_a_prompt_is_a_task_and_only_where_its_on() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        for args in [
            json!({ "title": "no prompt" }),
            json!({ "kind": "side", "prompt": "chat with them" }),
            json!({ "kind": "chat", "prompt": "on its own" }),
        ] {
            let made = tools.call("create_chat", args).await.unwrap();
            assert!(made.get("taskId").is_none(), "{made}");
        }
        let off = self::tools(
            world.clone(),
            Origin { chat_id: Some("chat-alpha-1".into()), ..Default::default() },
        );
        let made = off.call("create_chat", json!({ "prompt": "as before" })).await.unwrap();
        assert!(made.get("taskId").is_none());
        assert!(!methods_written(&world).contains(&methods::REGISTER_DELEGATED_TASK.to_owned()));
        assert!(!off.has("task_status") && !off.has("cancel_task"));
        let schema = |tools: &Tools| {
            tools.list().into_iter().find(|t| t.name == "create_chat").unwrap().input_schema["properties"].clone()
        };
        assert!(schema(&off).get("mode").is_none() && schema(&off).get("wait").is_some());
        assert!(schema(&tools).get("mode").is_some() && schema(&tools).get("wait").is_none());
    }

    #[tokio::test]
    async fn an_agent_works_with_its_own_children_unless_it_says_why_not() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            extra_chats: vec![json!({
                "id": "chat-other-9", "deviceId": "dev-remote", "title": "Other", "archived": false,
                "spaceId": "space-remote", "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "codex", "model": null, "reasoning": null, "sandbox": "workspace-write" },
            })],
            ..Default::default()
        });
        let parent = parent_tools(&world, "chat-alpha-1");
        for (tool, args) in [
            ("send_message", json!({ "chat": "Other", "text": "hi" })),
            ("interrupt_chat", json!({ "chat": "Other" })),
            ("archive_chat", json!({ "chat": "Other" })),
        ] {
            let refused = parent.call(tool, args.clone()).await.unwrap_err();
            assert!(refused.contains("isn't your child"), "{tool}: {refused}");
            let mut peer = args;
            peer["peer"] = json!(true);
            parent.call(tool, peer).await.unwrap_or_else(|e| panic!("{tool}: {e}"));
        }
        assert!(
            !methods_written(&world).contains(&methods::REGISTER_DELEGATED_TASK.to_owned()),
            "another chat's turn wakes nobody here"
        );
        // Reading is open to all; its own child needs no flag.
        parent.call("get_chat", json!({ "chat": "Other" })).await.unwrap();
        parent.call("send_message", json!({ "chat": "Beta", "text": "more" })).await.unwrap();
        let child = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        // A child's result reaches its parent by itself: it's told so, and
        // messages it only when it says it must.
        let told = child.call("send_message", json!({ "chat": "Alpha", "text": "done: 3" })).await.unwrap_err();
        assert!(told.contains("final reply goes back"), "{told}");
        child
            .call("send_message", json!({ "chat": "Alpha", "text": "stuck", "peer": true }))
            .await
            .unwrap();
        child.call("send_message", json!({ "chat": "Other", "text": "hi" })).await.unwrap_err();
    }

    #[tokio::test]
    async fn a_wait_that_gives_up_goes_on_in_the_background() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chat", json!({ "prompt": "slow", "mode": "wait", "timeout_secs": 1 }))
            .await
            .unwrap();
        assert_eq!(made["turn"]["outcome"], "timedOut");
        assert!(made["note"].as_str().unwrap().contains("woken"));
        let writes = world.writes.lock().unwrap().clone();
        let updated = writes.iter().find(|(m, _)| m == methods::UPDATE_DELEGATED_TASK).unwrap();
        assert_eq!(updated.1["action"], "async");
    }

    #[tokio::test]
    async fn tasks_are_listed_and_cancelled_by_id() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let listed = tools.call("task_status", json!({})).await.unwrap();
        assert_eq!(listed["tasks"][0]["taskId"], "t1");
        assert_eq!(listed["tasks"][0]["unreachable"], true);
        tools.call("task_status", json!({ "task": "nope" })).await.unwrap_err();
        let cancelled = tools.call("cancel_task", json!({ "task": "t1" })).await.unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        tools.call("cancel_task", json!({ "task": "nope" })).await.unwrap_err();
    }

    #[tokio::test]
    async fn wait_on_an_idle_chat_returns_immediately() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let waited = tools
            .call(
                "wait_for_turn",
                json!({ "chat": "alpha", "timeout_secs": 5 }),
            )
            .await
            .unwrap();
        assert_eq!(waited["turn"]["outcome"], "completed");
        assert_eq!(waited["turn"]["replies"][0]["text"], "hello back");
    }

    /// Issue #390: a blocking wait is a poll, not a session. The default used to
    /// be ten minutes, which is most of a bot turn spent on a "not yet" — and
    /// the schema, the constant and the handler have to say the same thing.
    #[test]
    fn a_wait_defaults_to_a_poll_and_its_schemas_say_so() {
        assert!(
            (60..=120).contains(&DEFAULT_WAIT_SECS),
            "the default wait is a poll, not a session: {DEFAULT_WAIT_SECS} s"
        );
        assert_eq!(wait_duration(None), Duration::from_secs(DEFAULT_WAIT_SECS));
        assert_eq!(wait_duration(Some(1)), Duration::from_secs(1));
        // A caller that really wants one long wait still gets it, up to the
        // declared ceiling; nothing above it is silently granted.
        assert_eq!(wait_duration(Some(900)), Duration::from_secs(900));
        assert_eq!(wait_duration(Some(MAX_WAIT_SECS)), MAX_WAIT);
        assert_eq!(wait_duration(Some(u64::MAX)), MAX_WAIT);

        for name in ["create_chat", "send_message", "wait_for_turn"] {
            let def = catalog()
                .into_iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("`{name}` is listed"));
            let timeout = &def.input_schema["properties"]["timeout_secs"];
            assert_eq!(
                timeout["default"], DEFAULT_WAIT_SECS,
                "`{name}` declares the default it enforces: {timeout}"
            );
            assert_eq!(
                timeout["maximum"], MAX_WAIT_SECS,
                "`{name}` declares the ceiling it enforces: {timeout}"
            );
        }

        // The wait says what it is for, and that ending the turn is the durable
        // way to be told (ADR 0006's `[result for …]`).
        let wait = catalog()
            .into_iter()
            .find(|tool| tool.name == "wait_for_turn")
            .expect("listed");
        assert!(wait.description.contains("poll"), "{}", wait.description);
        assert!(wait.description.contains("ending your turn"), "{}", wait.description);
    }

    #[tokio::test]
    async fn send_with_wait_keeps_waiting_until_a_turn_lands() {
        // The stub never grows a session row, so a send-then-wait must run
        // to its deadline rather than declaring the (unstarted) run done.
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let started = std::time::Instant::now();
        let sent = tools
            .call(
                "send_message",
                json!({ "chat": "alpha", "text": "hi", "wait": true, "timeout_secs": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(sent["turn"]["outcome"], "timedOut");
        assert!(started.elapsed() >= Duration::from_millis(900));
    }

    #[tokio::test]
    async fn batches_dispatch_all_chats_before_waiting_and_keep_partial_results() {
        for (name, requests) in [
            (
                "create_chats",
                json!([
                    {"prompt": "first", "wait": true, "timeout_secs": 1},
                    {"harness": "not-a-harness"},
                    {"prompt": "second", "wait": true, "timeout_secs": 1},
                ]),
            ),
            (
                "send_messages",
                json!([
                    {"chat": "alpha", "text": "first", "wait": true, "timeout_secs": 1},
                    {"chat": "missing", "text": "invalid"},
                    {"chat": "beta", "text": "second", "wait": true, "timeout_secs": 1},
                ]),
            ),
        ] {
            let world = Arc::new(World {
                dispatch_barrier: Some(tokio::sync::Barrier::new(2)),
                ..Default::default()
            });
            let tools = tools(world.clone(), Origin::default());
            let reply = tokio::time::timeout(
                Duration::from_secs(3),
                crate::jsonrpc::handle_request(
                    &tools,
                    json!(42),
                    "tools/call",
                    json!({"name": name, "arguments": {"requests": requests}}),
                ),
            )
            .await
            .expect("both dispatches must proceed while other requests are waiting");
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            let results = &reply["result"]["structuredContent"]["results"];
            for i in [0, 2] {
                assert_eq!(results[i]["index"], i);
                assert_eq!(results[i]["isError"], false, "{reply}");
                assert_eq!(results[i]["result"]["turn"]["outcome"], "timedOut");
            }
            assert_eq!(results[1]["index"], 1);
            assert_eq!(results[1]["isError"], true);
            let writes = world.writes.lock().unwrap();
            let dispatched: Vec<_> = writes
                .iter()
                .filter(|(method, _)| method == methods::QUEUE_COMMAND)
                .collect();
            assert_eq!(dispatched.len(), 2);
            assert_ne!(dispatched[0].1["chatId"], dispatched[1].1["chatId"]);
        }
    }

    #[tokio::test]
    async fn invalid_batch_sizes_have_no_side_effects() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        for name in ["create_chats", "send_messages"] {
            for requests in [vec![], vec![json!({"prompt": "hello"}); MAX_BATCH + 1]] {
                assert!(
                    tools
                        .call(name, json!({"requests": requests}))
                        .await
                        .is_err()
                );
            }
        }
        assert!(world.writes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wait_on_background_is_offered_only_where_the_runtime_wakes_its_agent() {
        let world = Arc::new(World::default());
        let offered = |chat: Option<&str>, waits: bool| {
            let tools = tools(
                world.clone(),
                Origin {
                    chat_id: chat.map(str::to_owned),
                    waits_on_background: waits,
                    ..Default::default()
                },
            );
            (tools.has("wait_on_background"), tools.waits_on_background())
        };
        // A chat on a runtime that brings its agent back (Claude Code, Muse).
        assert_eq!(offered(Some("chat-alpha-1"), true), (true, true));
        // A chat on one that doesn't (Codex): a turn that ends is the agent
        // done, so there's nothing to say.
        assert_eq!(offered(Some("chat-alpha-1"), false), (false, false));
        // No chat at all.
        assert_eq!(offered(None, true), (false, false));
        // Not offered, not callable either: the call answers where the tool
        // appears instead of `unknown tool` (issue #271), so a filtered tool
        // never reads as a missing feature.
        let codex = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                ..Default::default()
            },
        );
        let call = crate::jsonrpc::handle_request(
            &codex,
            json!(1),
            "tools/call",
            json!({ "name": "wait_on_background", "arguments": { "task_ids": ["b1"] } }),
        )
        .await;
        assert_eq!(call["result"]["isError"], json!(true), "{call}");
        let text = call["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("wait_on_background") && text.contains("brings its agent back"),
            "{call}"
        );
        // A name that is no tool at all is still an unknown one.
        let unknown = crate::jsonrpc::handle_request(
            &codex,
            json!(2),
            "tools/call",
            json!({ "name": "not_a_tool", "arguments": {} }),
        )
        .await;
        assert!(
            unknown["error"]["message"].as_str().unwrap().contains("unknown tool"),
            "{unknown}"
        );
    }

    /// Issue #271: a bot's prompt names `collaboration_say`, its own
    /// conversation is not offered it, and the bot used to spend tool calls
    /// grepping a truncated listing — then report the tool as missing. It is
    /// now named as elsewhere, with where, in one small reply.
    #[tokio::test]
    async fn describe_tool_names_the_tools_of_this_context_and_where_the_others_are() {
        let world = Arc::new(World::default());
        let bot = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-ada".into()),
                device_id: Some("dev-local".into()),
                bot_id: Some("ada".into()),
                bot_workspace: true,
                ..Default::default()
            },
        );
        let answer = bot.call(DESCRIBE_TOOL, json!({})).await.expect("the names");
        let names: Vec<&str> = answer["tools"]
            .as_array()
            .expect("a name list")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        // Every tool this chat is offered is named, and nothing else: the
        // answer is a listing that cannot be truncated.
        let here: Vec<&str> = bot.list().iter().map(|tool| tool.name).collect();
        for name in &here {
            assert!(names.contains(name), "`{name}` is offered but not named: {names:?}");
        }
        assert_eq!(names.len(), here.len(), "{names:?}");
        // The collaboration tools the prompt names are not offered here...
        for name in [COLLABORATION_SAY, COLLABORATION_DECLINE, COLLABORATION_CLOSE] {
            assert!(!names.contains(&name), "`{name}` is for the thread: {names:?}");
            let row = answer["elsewhere"]
                .as_array()
                .expect("elsewhere")
                .iter()
                .find(|row| row["name"] == name)
                .unwrap_or_else(|| panic!("`{name}` is not named as elsewhere: {answer}"));
            let appears = row["appears"].as_str().unwrap_or_default();
            assert!(appears.contains("collaboration thread"), "{row}");
            assert!(
                appears.contains("not in your own conversation"),
                "the host's own conversation is told exactly that: {row}"
            );
        }
        // ...and one asked for by name answers with its whole declaration and
        // where it appears, so nothing has to be looked up in a file.
        let described = bot
            .call(DESCRIBE_TOOL, json!({ "name": COLLABORATION_SAY }))
            .await
            .expect("the tool");
        assert_eq!(described["offered"], json!(false), "{described}");
        assert!(described["inputSchema"].is_object(), "{described}");
        assert_eq!(
            described["inputSchema"],
            catalog()
                .into_iter()
                .find(|tool| tool.name == COLLABORATION_SAY)
                .expect("in the catalog")
                .input_schema,
            "the declaration is the real one"
        );
        assert!(
            described["description"].as_str().unwrap_or_default().len() > 100,
            "{described}"
        );
        // A tool offered here is described with the schema the listing sends.
        let start = bot
            .call(DESCRIBE_TOOL, json!({ "name": START_COLLABORATION }))
            .await
            .expect("the tool");
        assert_eq!(start["offered"], json!(true), "{start}");
        let listed = bot
            .list()
            .into_iter()
            .find(|tool| tool.name == START_COLLABORATION)
            .expect("offered here");
        assert_eq!(start["inputSchema"], listed.input_schema);
        // Every tool this chat is offered round-trips: the on-demand answer
        // carries the whole declaration the listing does, so a truncated
        // listing loses nothing that cannot be asked for by name.
        let defs = catalog();
        for name in &here {
            let described = bot
                .call(DESCRIBE_TOOL, json!({ "name": name }))
                .await
                .unwrap_or_else(|error| panic!("`{name}`: {error}"));
            assert_eq!(described["offered"], json!(true), "{name}: {described}");
            let def = defs
                .iter()
                .find(|tool| tool.name == *name)
                .unwrap_or_else(|| panic!("`{name}` is offered by name only"));
            assert_eq!(described["inputSchema"], def.input_schema, "{name}");
            assert_eq!(described["description"], json!(def.description), "{name}");
        }
        // A name that is no tool is refused, not guessed.
        let unknown = bot
            .call(DESCRIBE_TOOL, json!({ "name": "collaboration_hover" }))
            .await
            .expect_err("not a tool");
        assert!(unknown.contains("no tool named"), "{unknown}");
    }

    /// The filter in [`offered`] and the words [`appears_elsewhere`] answers
    /// with are one surface: every built-in tool a run is not offered says
    /// where it does appear, and no rule is left describing a tool nobody
    /// filters (issue #271).
    #[test]
    fn every_filtered_tool_says_where_it_appears() {
        let bot = |bot_id: Option<&str>, chat: &str| Origin {
            chat_id: Some(chat.into()),
            device_id: Some("dev-local".into()),
            bot_id: bot_id.map(str::to_owned),
            ..Default::default()
        };
        let shapes = [
            ("plain chat", bot(None, "chat-plain")),
            (
                "bot conversation",
                Origin {
                    bot_workspace: true,
                    ..bot(Some("ada"), "chat-ada")
                },
            ),
            (
                "bot thread",
                Origin {
                    bot_workspace: true,
                    ..bot(None, "chat-thread")
                },
            ),
            (
                "collaboration member",
                Origin {
                    bot_workspace: true,
                    collaboration: Some("collaboration-1".into()),
                    ..bot(Some("ada"), "collab-chat")
                },
            ),
            (
                "review thread",
                Origin {
                    bot_workspace: true,
                    workflow_review: Some("run-1".into()),
                    ..bot(None, "chat-review")
                },
            ),
            (
                "fan-out child",
                Origin {
                    bot_workspace: true,
                    workflow_child: Some("child-1".into()),
                    ..bot(None, "chat-child")
                },
            ),
            ("settings bot", bot(Some(zeron_proto::SETTINGS_BOT_ID), "chat-settings")),
            ("no chat at all", Origin::default()),
        ];
        let mut rules: std::collections::BTreeSet<&str> = Default::default();
        for (shape, origin) in &shapes {
            let here: Vec<&str> = offered(origin).iter().map(|tool| tool.name).collect();
            for tool in catalog() {
                if here.contains(&tool.name) {
                    continue;
                }
                let rule = appears_elsewhere(tool.name, origin).unwrap_or_else(|| {
                    panic!(
                        "{shape}: `{}` is filtered out with no word on where it appears",
                        tool.name
                    )
                });
                assert!(!rule.is_empty(), "{shape}: `{}`", tool.name);
                rules.insert(rule);
            }
            // A tool offered here is never answered as elsewhere.
            for name in &here {
                assert_eq!(appears_elsewhere(name, origin), None, "{shape}: `{name}`");
            }
        }
        // Every rule describes a real context: none is left dead.
        for rule in [
            IN_BOT_CONVERSATION,
            IN_COLLABORATION,
            IN_BOT_OR_COLLABORATION,
            IN_LAUNCHED_CHAT,
            IN_ANY_CHAT,
            IN_WAITING_CHAT,
            IN_BOT_WORKSPACE,
            IN_BOT_WORKSPACE_OR_REVIEW,
            IN_REVIEW_THREAD,
            IN_FANOUT_CHILD,
            IN_SETTINGS_BOT,
            IN_PLUGIN_TOOLS,
            IN_TEMPLATE_TOOLS,
            IN_THEME_TOOLS,
        ] {
            assert!(rules.contains(rule), "no tool answers `{rule}`");
        }
    }

    /// Issue #659: the 21 plugin/template/theme authoring tools are off the
    /// default surface, always on for Settings, and opt-in per bot by profile
    /// or category.
    #[test]
    fn optional_authoring_tools_are_off_only_by_default() {
        let optional = [
            "create_plugin", "list_plugins", "plugin_status", "install_plugin",
            "update_plugin", "export_plugin", "describe_elements",
            "list_templates", "create_template", "use_template", "template_status",
            "delete_template", "describe_app", "export_template", "import_template",
            "list_themes", "get_theme", "create_theme", "update_theme", "delete_theme",
            "use_theme",
        ];
        let names = |origin: &Origin| -> Vec<&'static str> {
            offered(origin).into_iter().map(|tool| tool.name).collect()
        };
        let bot = Origin {
            chat_id: Some("ada-chat".into()),
            device_id: Some("dev-local".into()),
            bot_id: Some("ada".into()),
            bot_workspace: true,
            ..Default::default()
        };
        let plain = Origin {
            chat_id: Some("plain-chat".into()),
            ..Default::default()
        };
        for (shape, origin) in [("bot", &bot), ("plain chat", &plain)] {
            let here = names(origin);
            for name in optional {
                assert!(
                    !here.contains(&name),
                    "{shape} must not be offered {name} by default"
                );
                assert!(
                    appears_elsewhere(name, origin).is_some(),
                    "{shape}: {name} has no where-it-appears rule"
                );
            }
        }
        // Settings keeps every one, even with a default profile.
        let settings = Origin {
            bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
            ..bot.clone()
        };
        let here = names(&settings);
        for name in optional {
            assert!(here.contains(&name), "Settings must keep {name}");
        }
        // A named category opts in only that group.
        let themes = Origin {
            tool_profile: zeron_proto::BotToolProfile::with_categories(&[
                zeron_proto::ZeronToolCategory::Themes,
            ]),
            ..bot.clone()
        };
        let here = names(&themes);
        for name in optional {
            let is_theme = matches!(
                name,
                "list_themes" | "get_theme" | "create_theme" | "update_theme"
                    | "delete_theme" | "use_theme"
            );
            assert_eq!(here.contains(&name), is_theme, "themes profile: {name}");
        }
        // The full profile opts in to all 21, and a thread carrying the same
        // profile gets them too (it has no bot_id of its own).
        let full = Origin {
            tool_profile: zeron_proto::BotToolProfile::full(),
            ..bot
        };
        let thread = Origin {
            bot_id: None,
            ..full.clone()
        };
        for origin in [&full, &thread] {
            let here = names(origin);
            for name in optional {
                assert!(here.contains(&name), "full profile must include {name}");
            }
        }
        // Reading the environment reconstructs the same profile.
        let from_env = zeron_proto::BotToolProfile::from_env(Some("default"), Some("themes,plugins"));
        let here = names(&Origin {
            tool_profile: from_env,
            ..full
        });
        for name in optional {
            let enabled = name.contains("plugin") || name == "describe_elements"
                || matches!(
                    name,
                    "list_themes" | "get_theme" | "create_theme" | "update_theme"
                        | "delete_theme" | "use_theme"
                );
            assert_eq!(here.contains(&name), enabled, "env profile: {name}");
        }
    }

    fn origin(chat: &str) -> Origin {
        Origin {
            chat_id: Some(chat.into()),
            device_id: None,
            ..Default::default()
        }
    }

    fn tools_from(world: &Arc<World>, chat: &str) -> Tools {
        tools(world.clone(), origin(chat))
    }

    /// Bot mail: offered only in a bot's own conversation, addressed by id or
    /// exact name, and never folded into the sender's own message to the person.
    #[tokio::test]
    async fn a_bot_writes_to_bots_and_only_from_its_own_conversation() {
        let world = Arc::new(World::default());
        let plain = tools_from(&world, "chat-alpha-1");
        assert!(!plain.has(LIST_BOTS) && !plain.has(MESSAGE_BOT), "a chat is nobody's bot");
        let refused = plain.call(MESSAGE_BOT, json!({ "bot": "bo", "text": "hi" })).await;
        assert!(refused.is_err(), "not offered, not callable either");

        let ada = tools(
            world.clone(),
            Origin {
                chat_id: Some("ada-chat".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        assert!(ada.has(LIST_BOTS) && ada.has(MESSAGE_BOT));
        // The list leaves the sender out, and says who is archived.
        let listed = ada.call(LIST_BOTS, json!({})).await.unwrap();
        let ids: Vec<&str> = listed["bots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|bot| bot["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["bo", "cy"], "{listed}");
        assert_eq!(listed["bots"][1]["archived"], true, "{listed}");

        let sent = ada
            .call(MESSAGE_BOT, json!({ "name": "Bo", "text": "the pond test is red" }))
            .await
            .unwrap();
        assert_eq!(sent["botId"], "bo", "the resolved bot, not the name asked with: {sent}");
        assert_eq!(sent["delivered"], "queued", "{sent}");
        assert!(sent["note"].as_str().unwrap().contains("Don't wait"), "{sent}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            // Signed by the conversation the server runs in, whatever is asked.
            assert_eq!(method, methods::MESSAGE_BOT);
            assert_eq!(params["fromChatId"], "ada-chat");
            assert_eq!(params["name"], "Bo");
            assert_eq!(params["text"], "the pond test is red");
        }
        // An answer says so, so the other bot reads it as a reply.
        ada.call(
            MESSAGE_BOT,
            json!({ "bot": "bo", "text": "on it", "reply": true }),
        )
        .await
        .unwrap();
        assert_eq!(world.writes.lock().unwrap().last().unwrap().1["reply"], true);
        // A recipient is named, and text is not empty.
        assert!(ada.call(MESSAGE_BOT, json!({ "text": "hi" })).await.is_err());
        assert!(ada.call(MESSAGE_BOT, json!({ "bot": "bo", "text": "  " })).await.is_err());
    }

    /// Issue #470: one-to-one delegation names the target bot's chat, and the
    /// flag that makes it, so the engine lands the work there and the caller can
    /// reuse it on every follow-up.
    #[tokio::test]
    async fn mail_hands_the_target_bots_chat_to_the_engine() {
        let world = Arc::new(World::default());
        let ada = tools(
            world.clone(),
            Origin {
                chat_id: Some("ada-chat".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        ada.call(
            MESSAGE_BOT,
            json!({
                "bot": "bo",
                "text": "audit the parser",
                "chat": "bo-audit-chat",
            }),
        )
        .await
        .unwrap();
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes.last().unwrap();
            assert_eq!(params["chat"], "bo-audit-chat");
            assert_eq!(params["createChat"], true);
            assert_eq!(params["bot"], "bo");
        }
        // The engine's receipt names the chat, so a follow-up can reuse it.
        let sent = ada
            .call(MESSAGE_BOT, json!({ "bot": "bo", "text": "and the fuzz target?", "chat": "bo-audit-chat" }))
            .await
            .unwrap();
        assert_eq!(sent["chatId"], "bo-chat", "the engine's resolved chat: {sent}");
        // A named chat makes it, so the engine is asked with `createChat`.
        assert_eq!(world.writes.lock().unwrap().last().unwrap().1["createChat"], true);
    }

    /// Reply expectations (issue #79): asking for an answer is explicit, the
    /// answer names the wait it closes, and a bot can only see and end its own.
    #[tokio::test]
    async fn a_bot_tracks_the_answers_it_is_waiting_on() {
        let world = Arc::new(World::default());
        let plain = tools_from(&world, "chat-alpha-1");
        for tool in [REPLY_EXPECTATIONS, DECLINE_REPLY, CANCEL_REPLY] {
            assert!(!plain.has(tool), "a chat is nobody's bot");
            assert!(plain.call(tool, json!({ "expectation_id": "x" })).await.is_err());
        }
        let ada = tools(
            world.clone(),
            Origin {
                chat_id: Some("ada-chat".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        for tool in [REPLY_EXPECTATIONS, DECLINE_REPLY, CANCEL_REPLY] {
            assert!(ada.has(tool), "{tool} is a bot's own business");
        }

        // Asking for an answer says so, and hands back the wait's id.
        let asked = ada
            .call(
                MESSAGE_BOT,
                json!({ "bot": "bo", "text": "the pond test is red", "expects_reply": true }),
            )
            .await
            .unwrap();
        assert_eq!(asked["expectationId"], "reply-expectation-1", "{asked}");
        assert!(asked["note"].as_str().unwrap().contains("ledger"), "{asked}");
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes.last().unwrap();
            assert_eq!(params["expectsReply"], true);
        }
        // Answering names the wait, so exactly one closes.
        let answered = ada
            .call(
                MESSAGE_BOT,
                json!({
                    "bot": "bo",
                    "text": "on it",
                    "reply": true,
                    "expectation_id": "reply-expectation-1"
                }),
            )
            .await
            .unwrap();
        assert_eq!(answered["waitClosed"], "reply-expectation-1", "{answered}");
        assert!(answered["note"].as_str().unwrap().contains("closes the wait"), "{answered}");

        // The list says who, how long, and what it was about, in one line.
        let listed = ada
            .call(REPLY_EXPECTATIONS, json!({ "include_closed": true }))
            .await
            .unwrap();
        let rows = listed["expectations"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{listed}");
        assert_eq!(rows[0]["to"], "Bo", "names, not ids: {listed}");
        assert_eq!(rows[0]["subject"], "the pond test is red can you look", "{listed}");
        assert_eq!(rows[0]["status"], "pending");
        assert!(rows[0]["waiting"].as_str().is_some(), "{listed}");
        assert_eq!(rows[1]["endedAs"], "declined", "{listed}");
        assert_eq!(rows[1]["endedBecause"], "not my area", "{listed}");

        // Declining says who is declining and why; cancelling closes its own.
        let declined = ada
            .call(
                DECLINE_REPLY,
                json!({ "expectation_id": "reply-expectation-2", "reason": "not my area" }),
            )
            .await
            .unwrap();
        assert_eq!(declined["status"], "declined", "{declined}");
        assert_eq!(declined["senderTold"], true, "{declined}");
        let cancelled = ada
            .call(CANCEL_REPLY, json!({ "expectation_id": "reply-expectation-1" }))
            .await
            .unwrap();
        assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::CANCEL_REPLY);
            // Signed by this conversation, whatever the model asked.
            assert_eq!(params["fromChatId"], "ada-chat");
        }
    }

    /// What the refusal is for, and what it must leave alone: only the bot's
    /// own conversation making an implicit subagent chat. A side chat, a
    /// standalone session, an explicitly parented chat and a collaboration
    /// thread keep their path (issue #570).
    #[test]
    fn only_a_bots_own_implicit_child_chat_is_untracked_work() {
        let own = Origin {
            chat_id: Some("chat-ada".into()),
            bot_id: Some("ada".into()),
            ..Default::default()
        };
        assert!(untracked_bot_child_chat(&own, ChatKind::Subagent, false));
        assert!(!untracked_bot_child_chat(&own, ChatKind::Side, false));
        assert!(!untracked_bot_child_chat(&own, ChatKind::Chat, false));
        assert!(!untracked_bot_child_chat(&own, ChatKind::Subagent, true));

        let collaboration = Origin {
            collaboration: Some("collaboration-1".into()),
            ..own.clone()
        };
        assert!(!untracked_bot_child_chat(
            &collaboration,
            ChatKind::Subagent,
            false
        ));
        let plain = Origin {
            chat_id: Some("plain".into()),
            ..Default::default()
        };
        assert!(!untracked_bot_child_chat(&plain, ChatKind::Subagent, false));
    }

    /// A caller that writes `text` (or `prompt`) instead of `brief` still
    /// starts the thread it meant (issue #570). The slip used to be a schema
    /// error, and the model that hit it reached for `create_chat`, where the
    /// same work has no thread row and no `[result for …]` wake.
    #[tokio::test]
    async fn create_thread_accepts_text_and_prompt_as_the_brief() {
        let world = Arc::new(World::default());
        let bot = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        for field in ["text", "prompt"] {
            let started = bot
                .call("create_thread", json!({ field: "fix the failing parser test" }))
                .await
                .expect("a chat-shaped brief field is the brief");
            assert_eq!(started["thread"]["childChatId"], "chat-child-9", "{started}");
        }
        let writes = world.writes.lock().unwrap();
        let briefs: Vec<&str> = writes
            .iter()
            .filter(|(method, _)| method == methods::SPAWN_BOT_THREAD)
            .filter_map(|(_, params)| params["brief"].as_str())
            .collect();
        assert_eq!(
            briefs,
            vec!["fix the failing parser test", "fix the failing parser test"],
            "both aliases travel as `brief`"
        );
    }

    /// A bot's own conversation cannot make an ordinary child chat out of
    /// work: that child is in no thread row, so nothing queues its result and
    /// the bot polls instead. The refusal names the right tool (issue #570).
    #[tokio::test]
    async fn a_bot_conversation_refuses_an_untracked_child_chat() {
        let world = Arc::new(World::default());
        let bot = agent_tools(
            world,
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        for args in [
            json!({ "prompt": "review the pull request" }),
            json!({ "kind": "subagent", "prompt": "review the pull request" }),
        ] {
            let error = bot.call("create_chat", args).await.unwrap_err();
            assert!(error.contains("create_thread"), "{error}");
            assert!(error.contains("reports nothing"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_bot_conversation_offers_create_thread_and_plain_chats_do_not() {
        let world = Arc::new(World::default());
        // A person's chat has no bot to report a thread's result to.
        let plain = tools_from(&world, "chat-beta-2");
        assert!(!plain.has("create_thread"), "no bot, no threads");
        assert!(!plain.has("bot_thread_status"));

        // The production path: the engine behind `agent_service`, which is
        // what the run's own MCP token reaches. (A bare client would pass even
        // when the agent guard refuses the method.)
        let bot = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        assert!(bot.has("create_thread"));
        let started = bot
            .call("create_thread", json!({ "brief": "fix the failing parser test" }))
            .await
            .expect("the agent guard admits a bot's own thread");
        assert_eq!(started["thread"]["childChatId"], "chat-child-9");
        assert!(started["note"].as_str().unwrap().contains("end your turn"));
        // A caller that still names a `model` reaches the engine's refusal by
        // name (ADR 0054, issue #243): the field travels, so the boundary does
        // not silently ignore what a thread no longer takes. This engine is a
        // mock and starts the thread anyway.
        bot.call(
            "create_thread",
            json!({ "brief": "fix the parser", "model": "review" }),
        )
        .await
        .expect("the mock engine takes what it is sent");
        // A follow-up on a branch that already has a checkout names its
        // `worktree` (issue #357): the field travels to the engine, which is
        // what verifies it against the project's worktrees.
        bot.call(
            "create_thread",
            json!({
                "brief": "carry on the review comments",
                "project": "pond",
                "worktree": "/Users/crcr/worktrees/pond/quiet-cedar",
            }),
        )
        .await
        .expect("the mock engine takes what it is sent");
        let writes = world.writes.lock().unwrap();
        let (method, params) = writes
            .iter()
            .find(|(method, _)| method == methods::SPAWN_BOT_THREAD)
            .expect("SpawnBotThread");
        // The agent sends no `botId`: the engine takes the bot from the
        // calling conversation, so a caller cannot start a thread as another
        // bot. The guard also pins the request to the calling chat.
        assert!(params.get("botId").is_none(), "{params}");
        assert_eq!(params["brief"], "fix the failing parser test");
        assert_eq!(
            params["model"],
            json!(null),
            "a spawn that names none says so"
        );
        let named = writes
            .iter()
            .rev()
            .find(|(method, _)| method == methods::SPAWN_BOT_THREAD)
            .map(|(_, params)| params.clone())
            .expect("the third spawn");
        assert_eq!(
            named["worktree"], "/Users/crcr/worktrees/pond/quiet-cedar",
            "the checkout a follow-up names is the engine's to verify"
        );
        assert_eq!(named["project"], "pond");
        let modelled = writes
            .iter()
            .find(|(_, params)| params["model"] == json!("review"))
            .map(|(_, params)| params.clone())
            .expect("the spawn that named a model");
        assert_eq!(
            modelled["model"], "review",
            "a named model is the engine's to refuse, not this crate's to drop"
        );
        drop(writes);

        // A brief that says nothing is refused by the tool itself, on any
        // connection.
        let other = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        assert!(other.has("create_thread"), "the flag is the engine's, honoured here");
        let empty = other.call("create_thread", json!({ "brief": "  " })).await;
        assert!(empty.unwrap_err().contains("needs a brief"));
    }

    /// A bot opens a top-level conversation of its own (issue #455): the tool is
    /// offered only where a bot's own authority lives, it names no bot and no
    /// chat — the engine pins both — and its reply says the chat's id and where
    /// it lands.
    #[tokio::test]
    async fn a_bot_opens_a_conversation_of_its_own_from_its_conversation_only() {
        let world = Arc::new(World::default());
        // A person's chat, a thread, and a collaboration: none is where a bot's
        // own authority lives, so none is offered the tool.
        for (shape, origin) in [
            ("plain chat", origin("chat-beta-2")),
            (
                "bot thread",
                Origin {
                    chat_id: Some("chat-thread".into()),
                    device_id: Some("dev-local".into()),
                    bot_workspace: true,
                    ..Default::default()
                },
            ),
            (
                "collaboration",
                Origin {
                    bot_id: Some("ada".into()),
                    chat_id: Some("collab-chat".into()),
                    device_id: Some("dev-local".into()),
                    collaboration: Some("collaboration-1".into()),
                    ..Default::default()
                },
            ),
            // A delegated child answers its parent, not a person, so it opens
            // no conversation of its own — even carrying the bot's id.
            (
                "delegated child",
                Origin {
                    bot_id: Some("ada".into()),
                    chat_id: Some("child-chat".into()),
                    device_id: Some("dev-local".into()),
                    delegation: crate::zeron::Delegation::Child,
                    ..Default::default()
                },
            ),
        ] {
            let tools = tools(world.clone(), origin);
            assert!(
                !tools.has(NEW_BOT_CONVERSATION),
                "{shape} is not a bot's own conversation: {}",
                tools.list().iter().map(|d| d.name).collect::<Vec<_>>().join(",")
            );
        }

        let ada = agent_tools(
            world.clone(),
            Origin {
                bot_id: Some("ada".into()),
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(ada.has(NEW_BOT_CONVERSATION), "a bot's own conversation opens one");
        let opened = ada
            .call(NEW_BOT_CONVERSATION, json!({ "title": "Invoice triage" }))
            .await
            .expect("the engine opens the conversation");
        assert_eq!(opened["chatId"], "chat-ada-2");
        assert_eq!(opened["created"], true);
        assert!(
            opened["note"].as_str().unwrap().contains("new place for the person to read"),
            "{opened}"
        );
        {
            let writes = world.writes.lock().unwrap();
            let (_, params) = writes
                .iter()
                .find(|(m, _)| m == methods::NEW_BOT_CONVERSATION)
                .expect("NewBotConversation reached the engine");
            // The engine pins the bot from the calling conversation (as it does
            // for `create_thread`): the tool sends no bot id.
            assert!(params.get("botId").is_none(), "{params}");
            assert_eq!(params["title"], "Invoice triage");
        }

        // A retry names the chat it made: the engine returns that chat instead.
        let again = ada
            .call(
                NEW_BOT_CONVERSATION,
                json!({ "chatId": "chat-ada-2" }),
            )
            .await
            .expect("a retry is not a second chat");
        assert_eq!(again["chatId"], "chat-ada-2");
        assert_eq!(again["created"], false, "the retry names the chat it made");
    }

    /// Tasks are the bot conversation's container: offered there, refused
    /// everywhere else, and a workflow task without criteria is refused before
    /// anything is started.
    #[tokio::test]
    async fn a_bot_starts_tasks_from_its_own_conversation_and_nowhere_else() {
        let world = Arc::new(World::default());
        let plain = tools_from(&world, "chat-beta-2");
        for name in [START_TASK, TASKS, UPDATE_TASK] {
            assert!(!plain.has(name), "a person's chat is nobody's unit of work: {name}");
        }

        let ada = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        assert!(ada.has(START_TASK) && ada.has(TASKS) && ada.has(UPDATE_TASK));

        // A plain task: no workflow, so no criteria is required, and the write
        // names neither the bot nor the conversation (the engine pins both).
        let started = ada
            .call(
                START_TASK,
                json!({ "title": "audit the importer", "brief": "Read it and list its bugs." }),
            )
            .await
            .unwrap();
        assert_eq!(started["task"]["taskId"], "task-1");
        assert_eq!(started["thread"]["childChatId"], "chat-child-9");
        assert!(started["run"].is_null(), "{started}");
        assert!(
            started["note"].as_str().unwrap().contains("end your turn"),
            "a thread's result comes back: do not poll — {started}"
        );
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::START_TASK);
            assert!(params.get("botId").is_none(), "{params}");
            assert!(params.get("parentChatId").is_none(), "{params}");
            assert_eq!(params["brief"], "Read it and list its bugs.");
        }

        // The same chat-shaped field (`text`) is the brief here too (issue
        // #570): a task is a thread, so the alias has to reach the engine.
        ada.call(
            START_TASK,
            json!({ "title": "audit the importer again", "text": "Read it once more." }),
        )
        .await
        .expect("text is the brief");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::START_TASK);
            assert_eq!(params["brief"], "Read it once more.");
        }

        // A workflow task requires its criteria, frozen with the task.
        let refused = ada
            .call(
                START_TASK,
                json!({
                    "title": "fix the importer",
                    "brief": "Make it accept the sample file.",
                    "workflow": "development",
                }),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("acceptance criteria"), "{refused}");
        let started = ada
            .call(
                START_TASK,
                json!({
                    "title": "fix the importer",
                    "brief": "Make it accept the sample file.",
                    "workflow": "development",
                    "criteria": ["the importer accepts the sample file"],
                }),
            )
            .await
            .unwrap();
        assert_eq!(started["task"]["workflow"], "development");
        assert_eq!(started["task"]["stage"], "implement");
        assert!(started["task"]["criteriaFrozenAt"].is_string(), "{started}");
        assert!(
            started["note"].as_str().unwrap().contains("workflow_state"),
            "the thread walks the stages: {started}"
        );
        assert_eq!(
            world.writes.lock().unwrap().last().unwrap().1["criteria"],
            json!(["the importer accepts the sample file"]),
            "the criteria go out with the task, as given"
        );

        // A task that still names a `model` reaches the engine's refusal by
        // name (ADR 0054, issue #243) — the field is not silently dropped here.
        ada.call(
            START_TASK,
            json!({ "title": "named", "brief": "the same work", "model": "review" }),
        )
        .await
        .expect("the mock engine takes what it is sent");
        assert_eq!(
            world.writes.lock().unwrap().last().unwrap().1["model"],
            json!("review"),
            "a named model is the engine's to refuse, not this crate's to drop"
        );

        // The list, newest first, and narrowed by id or title.
        let listed = ada.call(TASKS, json!({})).await.unwrap();
        assert_eq!(listed["tasks"].as_array().map(Vec::len), Some(2), "{listed}");
        let one = ada
            .call(TASKS, json!({ "task": "fix the invoice import" }))
            .await
            .unwrap();
        assert_eq!(one["tasks"].as_array().map(Vec::len), Some(1), "{one}");
        assert_eq!(one["tasks"][0]["taskId"], "task-1");
        let none = ada.call(TASKS, json!({ "task": "task-9" })).await.unwrap_err();
        assert!(none.contains("no task"), "{none}");

        // Linking and clearing an issue rides on `update_task` too (issue #861).
        let linked = ada
            .call(
                UPDATE_TASK,
                json!({ "task": "task-1", "issue": "acme/crosspond#861" }),
            )
            .await
            .unwrap();
        assert_eq!(linked["task"]["issue"]["number"], 861, "{linked}");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::SET_TASK_ISSUE);
            assert_eq!(params["issue"], "acme/crosspond#861");
        }
        let cleared = ada
            .call(UPDATE_TASK, json!({ "task": "task-1", "issue": "" }))
            .await
            .unwrap();
        assert!(cleared["task"]["issue"].is_null(), "{cleared}");

        // A status move, and the record of it.
        let moved = ada
            .call(UPDATE_TASK, json!({ "task": "task-1", "status": "done" }))
            .await
            .unwrap();
        assert_eq!(moved["task"]["status"], "done");
        assert!(moved["task"]["closedAt"].is_string(), "{moved}");
        assert_eq!(
            world.writes.lock().unwrap().last().unwrap().1,
            json!({ "task": "task-1", "status": "done" })
        );
        assert!(
            ada.call(UPDATE_TASK, json!({ "task": "task-1", "status": "  " }))
                .await
                .is_err(),
            "a status is named"
        );
    }

    #[tokio::test]
    async fn a_bot_searches_its_own_memory_and_a_plain_chat_has_no_memory() {
        let world = Arc::new(World::default());
        // A person's chat is nobody's bot: no memory/, nothing to search.
        let plain = tools_from(&world, "chat-beta-2");
        assert!(!plain.has(MEMORY_SEARCH));
        assert!(plain.call(MEMORY_SEARCH, json!({ "query": "pond" })).await.is_err());

        let ada = agent_tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        assert!(ada.has(MEMORY_SEARCH));
        let found = ada
            .call(MEMORY_SEARCH, json!({ "query": " the pond " }))
            .await
            .expect("a bot's own memory is searchable");
        assert_eq!(found["hits"][0]["path"], "pond.md");
        assert!(found["hits"][0]["snippet"].as_str().unwrap().contains("~/dev/pond"));
        assert_eq!(found["topics"], json!(["deploys.md", "pond.md"]));
        assert!(found["note"].as_str().unwrap().contains("file tools"));
        // The engine is asked with the trimmed words and no bot: it reads the
        // bot from the calling conversation (the guard pins it there).
        let reads = world.reads.lock().unwrap();
        let (_, params) = reads
            .iter()
            .find(|(method, _)| method == methods::MEMORY_SEARCH)
            .expect("MemorySearch");
        assert_eq!(params["query"], "the pond");
        assert!(params.get("botId").is_none(), "{params}");
        drop(reads);

        let empty = ada.call(MEMORY_SEARCH, json!({ "query": "   " })).await;
        assert!(empty.unwrap_err().contains("needs a query"));
    }

    #[tokio::test]
    async fn bot_thread_status_lists_what_a_bot_started() {
        let world = Arc::new(World::default());
        let bot = agent_tools(
            world,
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                bot_id: Some("ada".into()),
                ..Default::default()
            },
        );
        let listed = bot.call("bot_thread_status", json!({})).await.unwrap();
        assert_eq!(listed["threads"][0]["chatId"], "chat-child-9");
        assert_eq!(listed["threads"][0]["open"], true);
        assert_eq!(listed["threads"][0]["reported"], false);
        let missing = bot
            .call("bot_thread_status", json!({ "thread": "nope" }))
            .await
            .unwrap_err();
        assert!(missing.contains("no thread"), "{missing}");
    }

    #[tokio::test]
    async fn a_chat_creates_chats_with_no_more_access_than_its_own() {
        let supervised = json!({
            "id": "chat-careful", "deviceId": "dev-local", "title": "Careful",
            "archived": false, "spaceId": "space-1",
            "config": { "harness": "claude-code", "sandbox": "workspace-write", "access": "supervised" },
            "createdAt": "2026-09-01T00:00:00Z"
        });
        let world = Arc::new(World {
            extra_chats: vec![supervised],
            ..Default::default()
        });
        let tools = tools_from(&world, "chat-careful");
        tools.call("create_chat", json!({})).await.unwrap();
        tools
            .call("create_chat", json!({"access": "supervised", "plan": true}))
            .await
            .unwrap();
        // Asking for more is lowered to its own, silently, and said in the
        // reply: no full-access child, no wider sandbox.
        let capped = tools
            .call("create_chat", json!({"access": "full-access", "sandbox": "danger-full-access"}))
            .await
            .unwrap();
        assert!(capped["accessCapped"].as_str().unwrap().contains("no more"), "{capped}");
        let writes = world.writes.lock().unwrap();
        let created: Vec<&Value> = writes
            .iter()
            .filter(|(_, w)| w["op"] == "createChat")
            .map(|(_, w)| w)
            .collect();
        assert_eq!(created.len(), 3);
        assert_eq!(created[0]["config"]["access"], "supervised", "inherited");
        assert_eq!(created[1]["config"]["plan"], true);
        assert_eq!(created[2]["config"]["access"], "supervised", "capped");
        assert_eq!(created[2]["config"]["sandbox"], "workspace-write", "capped");
        drop(writes);
        // A top-level chat with no mode of its own runs with full access,
        // which its chats inherit (the field is omitted on the wire).
        tools_from(&world, "chat-alpha-1")
            .call("create_chat", json!({}))
            .await
            .unwrap();
        let writes = world.writes.lock().unwrap();
        let last = writes
            .iter()
            .rev()
            .find(|(_, w)| w["op"] == "createChat")
            .unwrap();
        assert!(last.1["config"].get("access").is_none());
    }

    #[tokio::test]
    async fn delegation_is_one_level_deep() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            deep: true,
            ..Default::default()
        });
        // A top-level chat delegates.
        let created = tools(world.clone(), origin("chat-alpha-1"))
            .call("create_chat", json!({}))
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        // A chat that has a parent creates nothing: no side chat, no
        // standalone chat, no child of another chat.
        for (from, args) in [
            ("chat-beta-2", json!({})),
            ("chat-beta-2", json!({"kind":"chat"})),
            ("chat-beta-2", json!({"parent":"Alpha"})),
            ("chat-delta-4", json!({})),
        ] {
            let refused = tools(world.clone(), origin(from))
                .call("create_chat", args)
                .await
                .unwrap_err();
            assert!(
                refused.contains("can't create chats of its own"),
                "{refused}"
            );
        }

        // Naming a delegate as the parent is refused too, and the batch form
        // reports it per item.
        let root = tools(world.clone(), Origin::default());
        assert!(
            root.call("create_chat", json!({"parent":"Beta"}))
                .await
                .unwrap_err()
                .contains("itself a delegated chat")
        );
        let batch = root
            .call(
                "create_chats",
                json!({"requests":[{"parent":"Beta"}, {"parent":"Alpha"}]}),
            )
            .await
            .unwrap();
        let results = batch["results"].as_array().unwrap();
        assert_eq!(results[0]["isError"], true);
        assert_ne!(results[1]["isError"], true);
        assert!(
            world
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["parentChatId"] != "chat-beta-2")
        );
    }

    #[tokio::test]
    async fn a_cloud_child_runs_on_its_own_machine_with_clouds_agents() {
        let world = Arc::new(World::default());
        let alpha = tools(world.clone(), origin("chat-alpha-1"));
        let created = alpha
            .call("create_chat", json!({"cloud": true}))
            .await
            .unwrap();
        // The engine names the new machine and its checkout.
        assert_eq!(created["deviceId"], "cloud-child");
        assert_eq!(
            created["harness"], "claude-code",
            "Cloud's first agent by default"
        );
        let sent = world
            .writes
            .lock()
            .unwrap()
            .iter()
            .find(|(method, w)| method == methods::MUTATE && w["op"] == "createChat")
            .map(|(_, w)| w.clone())
            .unwrap();
        assert_eq!(sent["cloud"], true);
        assert_eq!(sent["parentChatId"], "chat-alpha-1");
        // Every built-in agent runs there; one added from the ACP registry doesn't.
        let refused = alpha
            .call("create_chat", json!({"cloud": true, "harness": "acp.gemini"}))
            .await
            .unwrap_err();
        assert!(refused.contains("built-in agents only"), "{refused}");
    }

    #[tokio::test]
    async fn connected_means_installed_enabled_and_not_known_signed_out() {
        let accounts = |active: bool| {
            json!({ "accounts": [{
                "id": "a1", "harness": "claude-code", "active": active,
                "email": null, "planLabel": null
            }], "warnings": [] })
        };
        // No accounts endpoint: login state unknown, nothing held against it.
        let unknown = tools(Arc::new(World::default()), Origin::default());
        let listed = unknown.call("list_harnesses", json!({})).await.unwrap();
        let claude = &listed["harnesses"][0];
        assert_eq!(claude["signedIn"], Value::Null);
        assert_eq!(claude["connected"], true);
        // Codex is not installed here: never connected.
        assert_eq!(listed["harnesses"][1]["connected"], false);

        let signed_out = Arc::new(World {
            accounts: Some(accounts(false)),
            ..Default::default()
        });
        let tools_out = tools(signed_out.clone(), Origin::default());
        let listed = tools_out.call("list_harnesses", json!({})).await.unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], false);
        assert_eq!(listed["harnesses"][0]["connected"], false);
        assert_eq!(listed["harnesses"][0]["available"], true);
        let created = tools_out
            .call("create_chat", json!({"harness": "claude-code"}))
            .await
            .unwrap();
        assert!(
            created["warning"]
                .as_str()
                .unwrap()
                .contains("not look signed in"),
            "{created}"
        );

        let signed_in = Arc::new(World {
            accounts: Some(accounts(true)),
            ..Default::default()
        });
        let tools_in = tools(signed_in, Origin::default());
        let listed = tools_in.call("list_harnesses", json!({})).await.unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], true);
        assert_eq!(listed["harnesses"][0]["connected"], true);
        let created = tools_in.call("create_chat", json!({})).await.unwrap();
        assert!(created.get("warning").is_none());
    }

    #[tokio::test]
    async fn remote_login_state_and_nested_kinds_use_the_selected_host() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            deep: true,
            accounts: Some(json!({"accounts": [], "warnings": []})),
            remote_accounts: Some(json!({"accounts": [{
                "id": "remote-account", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            ..Default::default()
        });
        let top = tools(world.clone(), origin("chat-alpha-1"));
        let listed = top
            .call("list_harnesses", json!({"device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], true);
        assert_eq!(listed["harnesses"][0]["connected"], true);
        assert_eq!(listed["harnesses"][1]["connected"], false);
        let created = top
            .call("create_chat", json!({"kind":"side", "device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(created["kind"], "side");
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        assert_eq!(created["deviceId"], "dev-remote");
        assert_eq!(created["harness"], "codex");
        assert!(created.get("warning").is_none(), "{created}");
        // Delegates create nothing, whatever the kind or host; the batch
        // form reports it per item.
        for from in ["chat-beta-2", "chat-delta-4"] {
            let batch = tools(world.clone(), origin(from))
                .call(
                    "create_chats",
                    json!({"requests":[
                        {"kind":"side", "device":"Worker"},
                        {"kind":"chat", "device":"Worker"},
                        {"parent":"Alpha", "device":"Worker"}
                    ]}),
                )
                .await
                .unwrap();
            for result in batch["results"].as_array().unwrap() {
                assert_eq!(result["isError"], true);
                assert!(
                    result["error"]
                        .as_str()
                        .unwrap()
                        .contains("can't create chats of its own"),
                    "{result}"
                );
            }
        }
        let reads = world.reads.lock().unwrap();
        assert!(
            reads
                .iter()
                .any(|(method, params)| method == methods::LIST_AGENT_ACCOUNTS
                    && params["targetDeviceId"] == "dev-remote")
        );
        assert!(
            reads
                .iter()
                .all(|(_, params)| params["targetDeviceId"] == "dev-remote")
        );
    }

    #[tokio::test]
    async fn kinds_default_children_to_subagents_and_reject_invalid_arguments_before_writing() {
        let world = Arc::new(World::default());
        let root = tools(world.clone(), Origin::default());
        for args in [
            json!({"kind":"side"}),
            json!({"kind":"subagent"}),
            json!({"kind":"unknown"}),
            json!({"kind":"chat", "parent":"Alpha", "title":"must not write"}),
        ] {
            assert!(root.call("create_chat", args).await.is_err());
        }
        assert!(world.writes.lock().unwrap().is_empty());
        let from_chat = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        for (args, kind, parent) in [
            (json!({"kind":"chat"}), "chat", Value::Null),
            (json!({"kind":"chat", "parent":"  "}), "chat", Value::Null),
            (json!({"kind":"side"}), "side", json!("chat-alpha-1")),
            (json!({"kind":"subagent"}), "subagent", json!("chat-alpha-1")),
            // A child of your own chat, kind omitted: a subagent.
            (json!({}), "subagent", json!("chat-alpha-1")),
            (json!({"parent":"Beta"}), "subagent", json!("chat-beta-2")),
            (json!({"kind":"side", "parent":"Beta"}), "side", json!("chat-beta-2")),
        ] {
            let created = from_chat.call("create_chat", args).await.unwrap();
            assert_eq!(created["kind"], kind);
            assert_eq!(created["parentChatId"], parent);
            let writes = world.writes.lock().unwrap();
            let row = &writes.last().unwrap().1;
            if kind == "chat" {
                assert!(row.get("parentChatId").is_none());
                assert!(row.get("childKind").is_none());
            } else {
                assert_eq!(row["parentChatId"], parent);
                // The row says what the child is to its parent.
                assert_eq!(row["childKind"], kind);
            }
        }
        assert_eq!(
            root.call("create_chat", json!({})).await.unwrap()["kind"],
            "chat"
        );
        assert_eq!(
            root.call("create_chat", json!({"kind":"side", "parent":"Alpha"}))
                .await
                .unwrap()["kind"],
            "side"
        );
        // An explicit parent from outside any chat: a subagent of it.
        assert_eq!(
            root.call("create_chat", json!({"parent":"Alpha"})).await.unwrap()["kind"],
            "subagent"
        );
    }

    /// `add_project` registers a folder on this device once, and answers a
    /// folder already there with that project instead of a second row (ADR
    /// 0057, issue #304).
    #[tokio::test]
    async fn add_project_registers_a_folder_and_answers_one_already_there() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let added = tools
            .call(ADD_PROJECT, json!({"path":"/repo/pond"}))
            .await
            .expect("add_project");
        assert_eq!(added["project"]["path"], json!("/repo/pond"));
        assert_eq!(added["project"]["deviceId"], json!("dev-local"));
        assert_eq!(added["project"]["createdByChatId"], json!("chat-alpha-1"));
        assert_eq!(added["alreadyRegistered"], json!(false));
        let writes = world.writes.lock().unwrap();
        let (_, params) = writes
            .iter()
            .find(|(_, params)| params["op"] == "createSpace")
            .expect("Mutate createSpace");
        assert_eq!(params["deviceId"], json!("dev-local"));
        assert_eq!(params["path"], json!("/repo/pond"));
        assert!(
            uuid::Uuid::parse_str(params["spaceId"].as_str().unwrap_or_default()).is_ok(),
            "{params}"
        );
        drop(writes);

        // The same folder, spelled with a trailing separator: that project,
        // not a second row.
        let again = tools
            .call(ADD_PROJECT, json!({"path":"/repo/pond/"}))
            .await
            .expect("add_project again");
        assert_eq!(again["alreadyRegistered"], json!(true));
        assert_eq!(again["project"]["id"], added["project"]["id"]);
        // A project the person already had answers the same way.
        let theirs = tools
            .call(ADD_PROJECT, json!({"path":"/repo/comet"}))
            .await
            .expect("the person's project");
        assert_eq!(theirs["alreadyRegistered"], json!(true));
        assert_eq!(theirs["project"]["id"], json!("space-1"));
        // A path that is not absolute never reaches the engine.
        let refused = tools
            .call(ADD_PROJECT, json!({"path":"pond"}))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("absolute"), "{refused}");
        // The list carries the provenance beside the project.
        let listed = tools
            .call("list_projects", json!({"device":"dev-local"}))
            .await
            .expect("list_projects");
        let pond = listed["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["path"] == json!("/repo/pond"))
            .expect("the project that was added");
        assert_eq!(pond["createdByChatId"], json!("chat-alpha-1"));
    }

    /// `add_project` accepts a GitHub repository URL (full or short) and an
    /// optional bot to link, routing it to the engine's one-call registration
    /// instead of `Mutate createSpace`.
    #[tokio::test]
    async fn add_project_accepts_a_github_url_and_a_target_bot() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let added = tools
            .call(
                ADD_PROJECT,
                json!({"url": "https://github.com/acme/rocket", "bot": "Ada"}),
            )
            .await
            .expect("add_project url");
        assert_eq!(added["project"]["id"], json!("space-url"));
        assert_eq!(added["alreadyRegistered"], json!(false));
        assert_eq!(added["cloned"], json!(true));
        assert_eq!(added["linkedBotId"], json!("Ada"));
        let short = tools
            .call(ADD_PROJECT, json!({"path": "acme/rocket"}))
            .await
            .expect("short owner/repo through path");
        assert_eq!(short["project"]["id"], json!("space-url"));
        let writes = world.writes.lock().unwrap();
        let calls: Vec<&Value> = writes
            .iter()
            .filter(|(method, _)| method == methods::REGISTER_PROJECT)
            .map(|(_, params)| params)
            .collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0]["url"], json!("https://github.com/acme/rocket"));
        assert_eq!(calls[0]["bot"], json!("Ada"));
        assert_eq!(calls[1]["url"], json!("acme/rocket"));
        assert!(calls[1].get("bot").is_none());
        assert!(
            writes
                .iter()
                .all(|(method, _)| method != methods::MUTATE),
            "a URL does not go through Mutate createSpace"
        );
    }

    #[tokio::test]
    async fn project_and_device_resolution_scopes_names_and_exact_paths() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        for args in [
            json!({"project":"comet"}),
            json!({"project":"/repo/comet"}),
            json!({"project":"space-1", "device":"Worker"}),
            json!({"project":"missing", "device":"Worker"}),
            json!({"device":"missing"}),
        ] {
            let error = tools.call("create_chat", args).await.unwrap_err();
            assert!(world.writes.lock().unwrap().is_empty(), "{error}");
        }
        let error = tools
            .call("create_chat", json!({"project":"/repo/comet"}))
            .await
            .unwrap_err();
        for candidate in ["space-1", "space-remote", "dev-local", "dev-remote"] {
            assert!(error.contains(candidate), "{error}");
        }
        for project in ["comet", "/repo/comet", "space-remote"] {
            let created = tools
                .call("create_chat", json!({"project":project,"device":"Worker"}))
                .await
                .unwrap();
            assert_eq!(created["deviceId"], "dev-remote");
            assert_eq!(created["project"]["id"], "space-remote");
            assert_eq!(created["harness"], "codex");
        }
        let created = tools
            .call("create_chat", json!({"project":"unique"}))
            .await
            .unwrap();
        assert_eq!(created["deviceId"], "dev-remote");
        let created = tools
            .call("create_chat", json!({"device":"dev-remote"}))
            .await
            .unwrap();
        assert!(created["project"].is_null());
        assert_eq!(created["deviceId"], "dev-remote");
        let created = tools.call("create_chat", json!({})).await.unwrap();
        assert_eq!(created["deviceId"], "dev-local");
    }

    #[tokio::test]
    async fn discovery_and_creation_use_the_selected_hosts_catalogs() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        assert_eq!(
            tools.call("list_projects", json!({})).await.unwrap()["projects"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let projects = tools
            .call("list_projects", json!({"device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(projects["projects"].as_array().unwrap().len(), 2);
        assert!(
            projects["projects"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["deviceId"] == "dev-remote")
        );
        assert_eq!(
            tools.call("list_harnesses", json!({})).await.unwrap()["harnesses"][0]["id"],
            "claude-code"
        );
        assert_eq!(
            tools
                .call("list_harnesses", json!({"device":"Worker"}))
                .await
                .unwrap()["harnesses"][0]["id"],
            "codex"
        );
        assert_eq!(
            tools
                .call("list_models", json!({"harness":"codex", "device":"Worker"}))
                .await
                .unwrap()["models"][0]["id"],
            "remote-model"
        );
        assert_eq!(
            tools
                .call("list_models", json!({"harness":"claude-code"}))
                .await
                .unwrap()["models"][0]["id"],
            "opus"
        );
        for args in [
            json!({"device":"Worker", "harness":"claude-code"}),
            json!({"device":"Worker", "harness":"cursor"}),
            json!({"device":"Laptop", "harness":"codex"}),
            json!({"device":"Laptop", "harness":"mock"}),
            json!({"device":"Worker", "harness":"codex", "model":"opus"}),
        ] {
            assert!(tools.call("create_chat", args).await.is_err());
            assert!(world.writes.lock().unwrap().is_empty());
        }
        let created = tools
            .call(
                "create_chat",
                json!({"device":"Worker", "harness":"codex", "model":"remote-model"}),
            )
            .await
            .unwrap();
        assert_eq!(created["harness"], "codex");
        assert_eq!(created["model"], "remote-model");
        for method in [methods::LIST_HARNESSES, methods::LIST_MODELS] {
            let broken = Arc::new(World {
                catalog_error: Some(method),
                ..Default::default()
            });
            let tools = self::tools(broken.clone(), Origin::default());
            let error = tools
                .call(
                    "create_chat",
                    json!({"device":"Worker", "model":"remote-model"}),
                )
                .await
                .unwrap_err();
            assert!(
                error.contains("dev-remote") && error.contains("catalog unavailable"),
                "{error}"
            );
            assert!(broken.writes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn remote_send_selects_the_remote_default_harness() {
        let world = Arc::new(World {
            beta_remote: true,
            ..Default::default()
        });
        let tools = tools(world.clone(), Origin::default());
        tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .unwrap();
        assert_eq!(
            world.reads.lock().unwrap().last().unwrap().1["targetDeviceId"],
            "dev-remote"
        );
        assert_eq!(
            world.writes.lock().unwrap().last().unwrap().1["command"]["request"]["harness"],
            "codex"
        );
    }

    #[tokio::test]
    async fn mixed_batch_preserves_order_and_errors_per_request() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        let result = tools
            .call(
                "create_chats",
                json!({"requests":[
                    {"kind":"chat", "device":"Worker", "project":"comet"},
                    {"kind":"chat", "parent":"Alpha"},
                    {"kind":"side", "project":"space-1"},
                    {"kind":"bogus"}
                ]}),
            )
            .await
            .unwrap();
        let results = &result["results"];
        assert_eq!(results[0]["result"]["kind"], "chat");
        assert_eq!(results[0]["result"]["deviceId"], "dev-remote");
        assert_eq!(results[1]["isError"], true);
        assert_eq!(results[2]["result"]["kind"], "side");
        assert_eq!(results[2]["result"]["parentChatId"], "chat-alpha-1");
        assert_eq!(results[3]["isError"], true);
        for i in 0..4 {
            assert_eq!(results[i]["index"], i);
        }
        assert_eq!(world.writes.lock().unwrap().len(), 2);
    }

    /// Sessions and transcripts are independently delivered. The command reply
    /// is deliberately slow, so the assistant starts before QueueCommand returns.
    struct DelayedTurn {
        world: World,
        sent: Mutex<Option<(i64, Instant, String)>>,
        reply_delay: Duration,
        never_reply: bool,
        /// The id the send gave its message, as the host stores it.
        message_id: Mutex<Option<String>>,
        /// The transcript stream ends at once, like a link that drops.
        no_transcript: bool,
        /// Host clock offset: a remote engine stamps createdAt on its own clock.
        host_skew_millis: i64,
    }

    #[async_trait]
    impl RpcService for DelayedTurn {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            match method {
                methods::WATCH_CHATS => {
                    let reply = self.world.handle(method, params).await?;
                    let RpcReply::Stream(mut rows) = reply else {
                        unreachable!()
                    };
                    let mut rows = rows.next().await.unwrap();
                    if let Some((_, _, chat)) = self.sent.lock().unwrap().as_ref()
                        && chat != "chat-beta-2"
                    {
                        rows.as_array_mut().unwrap().push(json!({
                            "id": chat, "deviceId":"dev-remote", "archived":false,
                            "createdAt":chrono::Utc::now(), "config":{"harness":"codex", "sandbox":"workspace-write"}
                        }));
                    }
                    Ok(stream(rows))
                }
                methods::QUEUE_COMMAND => {
                    *self.message_id.lock().unwrap() =
                        params["command"]["messageId"].as_str().map(str::to_owned);
                    let reply = self.world.handle(method, params.clone()).await?;
                    *self.sent.lock().unwrap() = Some((
                        now_millis(),
                        Instant::now(),
                        params["chatId"].as_str().unwrap().into(),
                    ));
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok(reply)
                }
                methods::WATCH_SESSIONS => {
                    let sent = self.sent.lock().unwrap().clone();
                    let Some((_, _, chat)) = sent else {
                        return Ok(stream(json!([])));
                    };
                    Ok(RpcReply::Stream(
                        futures::stream::once(async { json!([]) })
                            .chain(futures::stream::once(async move {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                json!([{"chatId":chat, "deviceId":"dev-remote", "status":"idle",
                                "updatedAt":chrono::Utc::now(), "lastCompletedTurn":"new-turn"}])
                            }))
                            .boxed(),
                    ))
                }
                methods::WATCH_DOC_MESSAGES => {
                    let sent = self.sent.lock().unwrap().clone();
                    // Only the existing chat has history. Its previous reply
                    // shares the send's timestamp, so only its id tells them apart.
                    let mut messages = json!([]);
                    if params["chatId"] == "chat-beta-2" {
                        let created_at = sent.as_ref().map_or_else(now_millis, |(t, _, _)| *t);
                        messages.as_array_mut().unwrap().push(json!({
                            "id":"previous-reply", "role":"assistant", "createdAt":created_at,
                            "deviceId":"dev-remote", "status":"complete", "parts":[{"kind":"text", "id":"t", "text":"old reply"}]
                        }));
                    }
                    if let Some(message_id) = self.message_id.lock().unwrap().clone() {
                        messages.as_array_mut().unwrap().push(json!({
                            "id":message_id, "role":"user", "createdAt":0, "deviceId":"dev-local",
                            "parts":[{"kind":"text", "id":"t", "text":"go"}]
                        }));
                    }
                    if self.no_transcript {
                        return Ok(RpcReply::Stream(futures::stream::empty().boxed()));
                    }
                    if let Some((timestamp, started, _)) = sent
                        && started.elapsed() >= self.reply_delay
                        && !self.never_reply
                    {
                        messages.as_array_mut().unwrap().push(json!({
                            "id":"new-reply", "role":"assistant", "createdAt":timestamp + self.host_skew_millis,
                            "deviceId":"dev-remote", "status":"complete", "parts":[{"kind":"text", "id":"t", "text":"new reply"}]
                        }));
                    }
                    Ok(stream(json!({"reset":messages})))
                }
                _ => self.world.handle(method, params).await,
            }
        }
    }

    /// A sleeping host can't be read, and only a send wakes it: the send must go
    /// out through this engine's doc regardless, and reading the chat falls back
    /// to the local replica.
    #[tokio::test]
    async fn a_send_to_a_sleeping_host_still_goes_out() {
        let world = Arc::new(World {
            beta_remote: true,
            remote_dark: true,
            ..Default::default()
        });
        let tools = tools(world.clone(), Origin::default());
        let result = tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .unwrap();
        assert_eq!(result["sent"]["delivery"], "run");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::QUEUE_COMMAND);
            assert!(params.get("targetDeviceId").is_none(), "a local doc write, which wakes the host");
        }
        let read = tools
            .call("read_chat", json!({"chat":"Beta"}))
            .await
            .unwrap();
        assert!(read["total"].as_u64().unwrap() > 0);
        let info = tools.call("get_chat", json!({"chat":"Beta"})).await.unwrap();
        assert!(info["messageCount"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn wait_allows_a_missing_session_and_a_late_remote_transcript() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(450),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: 0,
            });
            let tools = Tools::new(Arc::new(Crosspond::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let (name, args) = if create {
                (
                    "create_chat",
                    json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":true, "timeout_secs":2}),
                )
            } else {
                (
                    "send_message",
                    json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":2}),
                )
            };
            let result = tools.call(name, args).await.unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            assert_eq!(
                result["turn"]["replies"].as_array().unwrap().len(),
                1,
                "{result}"
            );
            assert_eq!(result["turn"]["replies"][0]["text"], "new reply");
        }
    }

    #[tokio::test]
    async fn standalone_wait_after_nonblocking_send_keeps_the_send_baseline() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(450),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: 0,
            });
            let tools = Tools::new(Arc::new(Crosspond::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let sent = if create {
                tools
                    .call(
                        "create_chat",
                        json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":false}),
                    )
                    .await
                    .unwrap()
            } else {
                tools
                    .call(
                        "send_message",
                        json!({"chat":"Beta", "text":"go", "wait":false}),
                    )
                    .await
                    .unwrap()
            };
            let result = tools
                .call(
                    "wait_for_turn",
                    json!({"chat":sent["chatId"], "timeout_secs":2}),
                )
                .await
                .unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            assert_eq!(result["turn"]["replies"].as_array().unwrap().len(), 1);
            assert_eq!(result["turn"]["replies"][0]["text"], "new reply");
        }
    }

    /// The bug this guards against: a transcript that can't be read (a long
    /// chat over a bad link) must neither stop a send nor make it look failed.
    #[tokio::test]
    async fn an_unreadable_transcript_never_makes_a_send_fail() {
        let service = Arc::new(DelayedTurn {
            world: World {
                beta_remote: true,
                ..Default::default()
            },
            sent: Mutex::new(None),
            reply_delay: Duration::ZERO,
            never_reply: false,
            message_id: Mutex::new(None),
            no_transcript: true,
            host_skew_millis: 0,
        });
        let tools = Tools::new(Arc::new(Crosspond::with_client(
            memory_client(service.clone()),
            Origin::default(),
        )));
        let sent = tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .expect("delivery reads nothing");
        assert_eq!(sent["sent"]["delivery"], "run");
        assert!(service.sent.lock().unwrap().is_some());

        let waited = tools
            .call(
                "send_message",
                json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":1}),
            )
            .await
            .expect("a wait that can't follow the turn doesn't undo the send");
        assert_eq!(waited["sent"]["delivery"], "run", "{waited}");
        assert!(
            waited["turn"]["transcriptError"]
                .as_str()
                .is_some_and(|e| e.contains("stream ended")),
            "{waited}"
        );
        assert_eq!(waited["turn"]["replies"], json!([]));

        // The chat's facts still come back, with why the rest didn't.
        let chat = tools
            .call("get_chat", json!({"chat":"Beta"}))
            .await
            .unwrap();
        assert!(chat["transcriptError"].is_string(), "{chat}");
        assert_eq!(chat["id"], "chat-beta-2");
    }

    /// A host from before windows ignores the param and sends everything: the
    /// reader takes the same slice, so an old host and a new one read alike.
    #[tokio::test]
    async fn an_older_host_sending_everything_reads_the_same_as_a_window() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let read = tools
            .call("read_chat", json!({"chat":"Beta", "limit":1}))
            .await
            .unwrap();
        assert_eq!(read["total"], 2);
        assert_eq!(read["returned"], 1);
        assert_eq!(read["olderRemaining"], 1);
        assert_eq!(read["messages"][0]["id"], "a1");
    }

    /// A remote host stamps replies on its own clock. One running behind the
    /// caller must not hide the reply to this send.
    #[tokio::test]
    async fn wait_returns_the_reply_from_a_host_whose_clock_is_behind() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(100),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: -30_000,
            });
            let tools = Tools::new(Arc::new(Crosspond::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let (name, args) = if create {
                (
                    "create_chat",
                    json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":true, "timeout_secs":2}),
                )
            } else {
                (
                    "send_message",
                    json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":2}),
                )
            };
            let result = tools.call(name, args).await.unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            let replies = result["turn"]["replies"].as_array().unwrap();
            assert!(replies.iter().any(|r| r["text"] == "new reply"), "{result}");
        }
    }

    #[tokio::test]
    async fn completed_session_without_new_transcript_times_out_without_old_reply() {
        let service = Arc::new(DelayedTurn {
            world: World {
                beta_remote: true,
                ..Default::default()
            },
            sent: Mutex::new(None),
            message_id: Mutex::new(None),
            no_transcript: false,
            reply_delay: Duration::ZERO,
            never_reply: true,
            host_skew_millis: 0,
        });
        let tools = Tools::new(Arc::new(Crosspond::with_client(
            memory_client(service),
            Origin::default(),
        )));
        let result = tools
            .call(
                "send_message",
                json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":1}),
            )
            .await
            .unwrap();
        assert_eq!(result["turn"]["outcome"], "timedOut");
        assert_eq!(result["turn"]["replies"], json!([]));
    }

    #[tokio::test]
    async fn remote_replies_do_not_require_synchronized_clocks() {
        for host_skew_millis in [-1_000, 1_000] {
            for wait in [true, false] {
                let service = Arc::new(DelayedTurn {
                    world: World {
                        beta_remote: true,
                        ..Default::default()
                    },
                    sent: Mutex::new(None),
                    reply_delay: Duration::from_millis(450),
                    never_reply: false,
                    message_id: Mutex::new(None),
                    no_transcript: false,
                    host_skew_millis,
                });
                let tools = Tools::new(Arc::new(Crosspond::with_client(
                    memory_client(service),
                    Origin::default(),
                )));
                let sent = tools
                    .call(
                        "send_message",
                        json!({
                            "chat":"Beta", "text":"go", "wait":wait, "timeout_secs":2
                        }),
                    )
                    .await
                    .unwrap();
                let result = if wait {
                    sent
                } else {
                    tools
                        .call(
                            "wait_for_turn",
                            json!({
                                "chat":sent["chatId"], "timeout_secs":2
                            }),
                        )
                        .await
                        .unwrap()
                };
                assert_eq!(
                    result["turn"]["outcome"], "completed",
                    "offset={host_skew_millis}, wait={wait}: {result}"
                );
                assert_eq!(
                    result["turn"]["replies"].as_array().unwrap().len(),
                    1,
                    "{result}"
                );
                assert_eq!(result["turn"]["replies"][0]["id"], "new-reply");
            }
        }
    }

    #[tokio::test]
    async fn initialize_and_list_over_jsonrpc() {
        let world = Arc::new(World::default());
        // A server whose agent launched without its own subagent tools
        // tells it to delegate through chats; any other doesn't.
        let rule = "with `create_chats` (or `create_chat`).";
        for side_chats_only in [true, false] {
            let origin = Origin {
                side_chats_only,
                ..Default::default()
            };
            let init = crate::jsonrpc::handle_request(
                &tools(world.clone(), origin),
                json!(1),
                "initialize",
                json!({}),
            )
            .await;
            let instructions = init["result"]["instructions"].as_str().unwrap();
            assert_eq!(instructions.ends_with(rule), side_chats_only);
        }
        let tools = tools(world, Origin::default());
        let init = crate::jsonrpc::handle_request(
            &tools,
            json!(1),
            "initialize",
            json!({ "protocolVersion": "2025-03-26" }),
        )
        .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "crosspond");
        let list =
            crate::jsonrpc::handle_request(&tools, json!(2), "tools/list", Value::Null).await;
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 10);
        let bad = crate::jsonrpc::handle_request(
            &tools,
            json!(3),
            "tools/call",
            json!({ "name": "nope" }),
        )
        .await;
        assert_eq!(bad["error"]["code"], -32602);
        let whoami = crate::jsonrpc::handle_request(
            &tools,
            json!(4),
            "tools/call",
            json!({ "name": "whoami" }),
        )
        .await;
        assert_eq!(whoami["result"]["isError"], false);
        assert_eq!(
            whoami["result"]["structuredContent"]["localDeviceId"],
            "dev-local"
        );
    }

    #[tokio::test]
    async fn request_vault_secret_opens_a_card_and_returns_only_its_reference() {
        let world = Arc::new(World::default());
        let agent = agent_tools(world.clone(), origin("chat-alpha-1"));
        let asked = agent
            .call(
                "request_vault_secret",
                json!({
                    "service": "openrouter",
                    "label": "API key",
                    "kind": "api_key",
                    "reason": "Call the model"
                }),
            )
            .await
            .expect("ask for a secret");
        assert_eq!(asked["request"]["id"], "vault-req-1");
        assert_eq!(asked["status"], "pending");
        assert_eq!(asked["request"]["kind"], "vault_secret");
        assert!(asked["vaultSecretRef"].is_null());
        assert!(!asked.to_string().contains("secret value"));

        // Waiting polls GetVaultSecretRequest and returns only the created
        // reference — never the secret that the person typed in the card.
        let waited = agent
            .call(
                "request_vault_secret",
                json!({ "service": "openrouter", "label": "API key", "wait_secs": 5 }),
            )
            .await
            .expect("wait for the card");
        assert_eq!(waited["status"], "answered");
        assert_eq!(waited["vaultSecretRef"], "chat-input-vault-req-1");
        assert_eq!(waited["vault_secret_ref"], "chat-input-vault-req-1");
        assert!(waited.get("secret").is_none());

        // The tool declaration promises masking and a reference-only return.
        let def = catalog()
            .into_iter()
            .find(|d| d.name == "request_vault_secret")
            .expect("offered in a bot's conversation");
        assert!(def.description.contains("never enters the chat"), "{}", def.description);
        assert!(def.description.contains("vault_secret_ref"), "{}", def.description);
        // A tool connection with no chat cannot show a card.
        let chatless = tools(world, Origin::default());
        let refused = chatless
            .call("request_vault_secret", json!({ "service": "openrouter" }))
            .await
            .expect_err("no chat to show a card in");
        assert!(refused.contains("names no chat"), "{refused}");
    }

    #[tokio::test]
    async fn run_privileged_command_opens_a_card_and_returns_only_outcome() {
        let world = Arc::new(World::default());
        let agent = agent_tools(world.clone(), origin("chat-alpha-1"));
        let asked = agent
            .call(
                "run_privileged_command",
                json!({
                    "command": "systemctl restart nginx",
                    "cwd": "/tmp",
                    "reason": "Apply the new site config"
                }),
            )
            .await
            .expect("ask to run a privileged command");
        assert_eq!(asked["requestId"], "sudo-req-1");
        assert_eq!(asked["status"], "pending");
        assert!(asked["result"].is_null());
        assert!(!asked.to_string().contains("password"));
        let reads = world.reads.lock().unwrap();
        let (_, params) = reads
            .iter()
            .find(|(name, _)| name == methods::REQUEST_PRIVILEGED_COMMAND)
            .expect("request sent to the engine");
        assert_eq!(params["chatId"], "chat-alpha-1");
        assert_eq!(params["command"], "systemctl restart nginx");
        assert_eq!(params["cwd"], "/tmp");
        drop(reads);

        // Waiting polls GetPrivilegedCommandRequest and returns only the
        // command's exit status and output — never a password.
        let waited = agent
            .call(
                "run_privileged_command",
                json!({ "command": "systemctl restart nginx", "wait_secs": 5 }),
            )
            .await
            .expect("wait for the command");
        assert_eq!(waited["status"], "answered");
        assert_eq!(waited["result"]["exitCode"], 0);
        assert_eq!(waited["result"]["output"], "restarted nginx\n");
        assert!(waited.get("secret").is_none());

        // The tool declaration promises the one-shot mask and outcome-only
        // return.
        let def = catalog()
            .into_iter()
            .find(|d| d.name == "run_privileged_command")
            .expect("offered in a bot's conversation");
        assert!(def.description.contains("only the person"), "{}", def.description);
        assert!(def.description.contains("exit status and output"), "{}", def.description);
        // A tool connection with no chat cannot show a card.
        let chatless = tools(world, Origin::default());
        let refused = chatless
            .call("run_privileged_command", json!({ "command": "true" }))
            .await
            .expect_err("no chat to show a card in");
        assert!(refused.contains("names no chat"), "{refused}");
    }

}
