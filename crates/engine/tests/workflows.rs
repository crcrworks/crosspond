//! Workflows end to end: a task walks `implement → review → fix ×2 →
//! merge-proposal → done` through the engine's MCP tools, the loop counts land
//! in a durable ledger, an engine restart mid-run resumes at the same stage with
//! the same counts, and the frozen acceptance criteria cannot be rewritten
//! (issue #46, ADR 0021).
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the
//! workflow ledger) over the in-memory IPC transport, with the agent-scoped
//! client the tools use, so every assertion goes through the same path a bot's
//! run does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{json, Value};
use tempfile::TempDir;

use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::{AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode};
use zeron_rpc::methods;

/// Records every prompt with the MCP environment its run was given, and answers
/// `done: <first line of the prompt>`. The environment is what decides which
/// tools a session is offered, so a test that builds an `Origin` by hand can
/// never show whether a real thread gets `workflow_state` (the reviewer's
/// finding on this issue): this harness reads the session's own marker.
struct Recorder {
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
}

#[async_trait]
impl Harness for Recorder {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Recorder"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Minimal, ReasoningLevel::High]
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![Model {
            default: true,
            id: "mock-1".into(),
            label: "Mock 1".into(),
            provider: None,
            description: None,
            reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
            options: vec![],
        }])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let env = request
            .mcp
            .as_ref()
            .map(|server| server.env.clone())
            .unwrap_or_default();
        self.runs
            .lock()
            .unwrap()
            .push((request.prompt.clone(), env));
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("workflow".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
    /// Kept alive for a rig that made its own directory; `None` for one on a
    /// directory the test owns (the same profile booted twice).
    _dir: Option<TempDir>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        Self {
            _dir: Some(dir),
            ..Self::at(&path)
        }
    }

    /// An engine on a directory that is not this `Rig`'s to delete: what a
    /// second boot on the same profile is.
    fn at(path: &std::path::Path) -> Self {
        std::fs::create_dir_all(path).ok();
        let runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            runs: runs.clone(),
        }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // A port, so the run is stamped with the engine's MCP server: which
        // tools a session is offered is decided by that environment, and it is
        // what this file's marker tests read. (Nothing dials it.)
        core.sessions.set_ipc_port(27699);
        // Seconds of default waiting would make a thread test slow; the
        // machinery is the same, only tighter.
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(TurnTiming {
                tick: Duration::from_millis(50),
                retry: Duration::from_millis(20),
            });
        }
        if let Some(threads) = core.doc_host.bot_threads() {
            threads.set_timing(ThreadTiming {
                tick: Duration::from_millis(50),
                retry: Duration::from_millis(20),
            });
        }
        Self {
            core,
            runs,
            _dir: None,
        }
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    /// The tools a bot's conversation runs with: the agent-scoped client the
    /// engine hands a real run, and the origin its harness is stamped with.
    fn tools(&self, chat: &str) -> Tools {
        self.tools_as(chat, Some("ada"))
    }

    /// The same, from another chat that belongs to a bot: `bot` is `None` in a
    /// thread (the marker that offers the workflow is not the bot's identity).
    fn tools_as(&self, chat: &str, bot: Option<&str>) -> Tools {
        let client = zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ));
        Tools::new(Arc::new(Crosspond::with_client(
            client,
            Origin {
                chat_id: Some(chat.to_owned()),
                device_id: Some(self.core.device_id.clone()),
                bot_id: bot.map(str::to_owned),
                bot_workspace: true,
                ..Default::default()
            },
        )))
    }

    /// A bot with its conversation, as a client makes one. The conversation is
    /// the chat that walks a task's workflow.
    async fn chat(&self, id: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": "Ada",
                "backend": { "harness": "mock", "model": "mock-1" },
                "conversationChatId": chat_id,
            }),
        )
        .await
        .expect("createBot");
        self.rpc(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "deviceId": self.core.device_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat");
        self.core
            .workspace
            .rename_chat(&chat_id, "Bot")
            .expect("pre-title");
        chat_id
    }

    fn store(&self) -> zeron_engine::workflows::WorkflowStore {
        self.core
            .doc_host
            .workflows()
            .expect("the workflow ledger is wired")
    }

    /// Every run the harness started, with the MCP environment it was given.
    fn runs(&self) -> Vec<(String, BTreeMap<String, String>)> {
        self.runs.lock().unwrap().clone()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting: {what}\nruns: {:?}", self.runs());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn call(tools: &Tools, name: &str, args: Value) -> Value {
    tools
        .call(name, args)
        .await
        .unwrap_or_else(|error| panic!("{name} failed: {error}"))
}

async fn refused(tools: &Tools, name: &str, args: Value) -> String {
    tools
        .call(name, args)
        .await
        .expect_err("the write should have been refused")
}

/// The walk itself: start, freeze, implement, review, two fix rounds, the merge
/// proposal, done — with a restart in the middle of the second fix round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_walks_the_development_workflow_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, run_id);
    {
        let rig = Rig::at(&path);
        chat_id = rig.chat("ada").await;
        let tools = rig.tools(&chat_id);

        // The bundled procedure is data the bot reads, not code it guesses at.
        let skill = call(&tools, "workflow_skill", json!({})).await;
        let workflow = &skill["workflow"];
        assert_eq!(workflow["id"], "development");
        assert_eq!(workflow["entry"], "implement");
        assert_eq!(workflow["terminal"], "done");
        let procedure = workflow["skill"].as_str().expect("the markdown");
        for stage in ["implement", "review", "fix", "merge-proposal", "done"] {
            assert!(procedure.contains(stage), "the skill never says `{stage}`");
        }
        let fix_loop = workflow["loops"]
            .as_array()
            .expect("the edges it counts")
            .iter()
            .find(|looped| looped["edge"] == "review-fix")
            .expect("the fix loop is declared");
        assert_eq!(
            fix_loop["limit"], 3,
            "the fix loop's documented limit: {workflow}"
        );

        // Nothing is running yet.
        let empty = call(&tools, "workflow_state", json!({})).await;
        assert!(empty["run"].is_null(), "{empty}");

        // Start with the task's acceptance criteria: frozen with the run.
        let started = call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["the parser rejects an unknown stage", "cargo test passes"],
                "note": "the issue is agreed",
            }),
        )
        .await;
        let run = &started["run"];
        run_id = run["id"].as_str().expect("an id").to_string();
        assert_eq!(run["stage"], "implement");
        assert_eq!(run["taskId"], format!("chat:{chat_id}"));
        assert_eq!(run["workflow"], "development");
        assert_eq!(run["criteria"].as_array().map(Vec::len), Some(2));
        assert!(run["criteriaFrozenAt"].is_string(), "{run}");
        assert_eq!(
            run["nextStages"],
            json!(["review", "fix", "merge-proposal", "done"])
        );

        // The criteria are read back through their own tool, and a second write
        // is refused: frozen means frozen.
        let criteria = call(&tools, "workflow_criteria", json!({})).await;
        assert_eq!(criteria["criteria"].as_array().map(Vec::len), Some(2));
        assert_eq!(criteria["frozen"], true);
        let refusal = refused(
            &tools,
            "workflow_criteria",
            json!({ "action": "set", "criteria": ["something easier"] }),
        )
        .await;
        assert!(refusal.contains("read-only"), "{refusal}");

        // implement → review.
        let moved = call(
            &tools,
            "advance",
            json!({
                "stage": "review",
                "edge": "implement-review",
                "note": "the parser and its tests are in",
            }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "review");
        assert_eq!(moved["run"]["loopsView"]["implement-review"]["count"], 1);

        // A stage the workflow does not declare is refused, and a stage it is
        // already in is not a move.
        let refusal = refused(&tools, "advance", json!({ "stage": "shipping" })).await;
        assert!(refusal.contains("is not a stage"), "{refusal}");
        let refusal = refused(&tools, "advance", json!({ "stage": "review" })).await;
        assert!(refusal.contains("already in"), "{refusal}");

        // review → fix (round 1), fix → review, review → fix (round 2).
        call(&tools, "advance", json!({ "stage": "fix", "edge": "review-fix" })).await;
        call(&tools, "advance", json!({ "stage": "review", "edge": "fix-review" })).await;
        let moved = call(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": "review-fix", "note": "the second round" }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "fix");
        assert_eq!(
            moved["run"]["loopsView"]["review-fix"]["count"], 2,
            "two fix rounds: {moved}"
        );
        assert_eq!(moved["run"]["loopsView"]["review-fix"]["limit"], 3);
        assert_eq!(moved["run"]["loopsView"]["review-fix"]["limitReached"], false);
    }

    // The engine stops mid-run (in the second fix round) and comes back on the
    // same profile: the stage, the counts and the frozen criteria are all still
    // there, and the walk goes on from where it was.
    let rig = Rig::at(&path);
    let tools = rig.tools(&chat_id);
    let resumed = call(&tools, "workflow_state", json!({})).await;
    let run = &resumed["run"];
    assert_eq!(run["id"], run_id.as_str());
    assert_eq!(run["stage"], "fix", "the restart kept the position: {run}");
    assert_eq!(run["loopsView"]["review-fix"]["count"], 2, "{run}");
    assert_eq!(run["loopsView"]["implement-review"]["count"], 1, "{run}");
    assert_eq!(run["criteria"].as_array().map(Vec::len), Some(2), "{run}");
    assert_eq!(rig.store().all().len(), 1, "one run, not a second one");
    assert!(rig.store().path().ends_with("workflows.json"));

    // A second start for the same task is refused by name.
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a different goal"] }),
    )
    .await;
    assert!(refusal.contains("already has a run"), "{refusal}");

    // fix → review → merge-proposal → done.
    call(&tools, "advance", json!({ "stage": "review", "edge": "fix-review" })).await;
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge", "note": "review passed" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal");
    assert_eq!(moved["run"]["finished"], false);
    let finished = call(
        &tools,
        "advance",
        json!({ "stage": "done", "edge": "merge-done", "note": "merged" }),
    )
    .await;
    assert_eq!(finished["run"]["stage"], "done");
    assert_eq!(finished["run"]["finished"], true);
    assert_eq!(finished["run"]["nextStages"], json!([]));
    assert_eq!(
        finished["run"]["history"].as_array().map(Vec::len),
        Some(8),
        "the entry step plus seven moves: {finished}"
    );
    assert_eq!(finished["run"]["loopsView"]["review-fix"]["count"], 2);

    // Done is terminal: the machine refuses to move it again.
    let refusal = refused(&tools, "advance", json!({ "stage": "implement" })).await;
    assert!(refusal.contains("does not move again"), "{refusal}");

    // The current stage per task is a query of its own, which is what a
    // sidepane reads ("this task is in review") without a stream.
    let listed = rig
        .rpc(methods::LIST_WORKFLOW_RUNS, json!({}))
        .await
        .expect("listWorkflowRuns");
    let runs = listed["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["stage"], "done");
    assert_eq!(runs[0]["taskId"], format!("chat:{chat_id}"));
    assert_eq!(runs[0]["finished"], true);
}

/// ADR 0023: the fix loop's cap is a guard the engine keeps, not a number the
/// skill hopes the bot remembers. Three rounds land; the fourth is refused by
/// name while the run stays exactly where it was; the task can still leave the
/// loop for its merge proposal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fix_loop_refuses_the_round_past_its_cap() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["cargo test passes"] }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    for _ in 0..3 {
        // The caller's own spelling: an edge is the edge, whatever case it is
        // written in, so it counts under `review-fix` and the cap watches it.
        call(&tools, "advance", json!({ "stage": "fix", "edge": "Review-Fix" })).await;
        call(&tools, "advance", json!({ "stage": "review", "edge": "Fix-Review" })).await;
    }
    let at_cap = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(at_cap["run"]["loopsView"]["review-fix"]["count"], 3, "{at_cap}");
    assert_eq!(
        at_cap["run"]["loopsView"]["review-fix"]["limitReached"], true,
        "{at_cap}"
    );
    assert!(
        at_cap["run"]["loops"]["Review-Fix"].is_null(),
        "one key per edge, the workflow's spelling: {at_cap}"
    );

    // A fourth round is a question for the person, not another iteration —
    // and another case is the same edge, not a fresh one.
    for spelling in ["review-fix", "Review-Fix", "REVIEW-FIX"] {
        let refusal = refused(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": spelling }),
        )
        .await;
        assert!(refusal.contains("exhausted"), "{spelling}: {refusal}");
        assert!(refusal.contains("at most 3 times"), "{spelling}: {refusal}");
    }
    let unchanged = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(unchanged["run"]["stage"], "review", "{unchanged}");
    assert_eq!(
        unchanged["run"]["loopsView"]["review-fix"]["count"], 3,
        "{unchanged}"
    );
    // The entry step, implement → review, and three rounds of two moves each.
    assert_eq!(
        unchanged["run"]["history"].as_array().map(Vec::len),
        Some(8),
        "{unchanged}"
    );

    // The cap ends the loop, not the task: the merge proposal is still a move.
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal", "{moved}");
}

/// A run is walked by the chat that started it: another session reads nothing
/// about it and cannot move it, however it names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_chats_session_cannot_read_or_move_the_run() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let other = rig.chat("grace").await;
    let tools = rig.tools(&chat);
    let run = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["tests pass"] }),
    )
    .await;
    let run_id = run["run"]["id"].as_str().expect("an id").to_string();

    let theirs = rig.tools(&other);
    let own = call(&theirs, "workflow_state", json!({})).await;
    assert!(own["run"].is_null(), "another chat has no run of this task");

    let refusal = refused(&theirs, "advance", json!({ "stage": "review" })).await;
    assert!(
        refusal.contains("no workflow run") || refusal.contains("another task's chat"),
        "{refusal}"
    );
    // Even naming the run's id: the engine pins every workflow call to the
    // calling chat, so a session cannot move another task's position.
    let as_other = zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        other.clone(),
    ));
    let refusal = as_other
        .call(
            methods::ADVANCE_WORKFLOW,
            json!({ "run": run_id.clone(), "stage": "review" }),
        )
        .await
        .expect_err("another chat cannot move the run");
    assert!(
        refusal.to_string().contains("another task's chat"),
        "{refusal}"
    );

    // The owner's run did not move.
    let unchanged = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(unchanged["run"]["stage"], "implement");
}

/// The blocking finding on this PR: the tools must reach the session that does
/// the work. A bot's thread carries the task marker on its own run (and not the
/// bot's authority), walks the task's run by itself, and the conversation's
/// session does not see it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_thread_carries_the_task_marker_and_walks_its_own_run() {
    let rig = Rig::new();
    let chat_id = rig.chat("ada").await;
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the failing parser test in pond" }),
        )
        .await
        .expect("spawnBotThread");
    let thread = spawned["childChatId"]
        .as_str()
        .expect("a child chat")
        .to_string();

    // The thread is the bot's, and is not the bot's conversation.
    let row = rig
        .core
        .workspace
        .chat(&thread)
        .unwrap()
        .expect("the thread chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat_id.as_str()));

    // The run's session is stamped where the work happens — and only with that
    // fact: the bot's identity still belongs to the conversation.
    rig.wait_for("the thread ran", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("fix the failing parser test in pond"))
    })
    .await;
    let (prompt, env) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("fix the failing parser test in pond"))
        .expect("the thread's run");
    assert!(prompt.contains("This is a thread you started"), "{prompt}");
    assert_eq!(
        env.get(zeron_proto::McpServer::CHAT_ID_ENV).map(String::as_str),
        Some(thread.as_str()),
        "env: {env:?}"
    );
    assert_eq!(
        env.get(zeron_proto::McpServer::BOT_WORKSPACE_ENV)
            .map(String::as_str),
        Some("1"),
        "the workflow is offered where the work is: {env:?}"
    );
    assert!(
        env.get(zeron_proto::McpServer::BOT_ID_ENV).is_none(),
        "a thread still sends as nobody: {env:?}"
    );

    // The conversation's own session keeps both markers: the bot's identity and
    // the task marker (it walks a run for the work it does itself).
    rig.wait_for("the bot answered the thread's result", |rig| {
        rig.runs().iter().any(|(_, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(chat_id.as_str())
        })
    })
    .await;
    let (prompt, conversation_env) = rig
        .runs()
        .into_iter()
        .find(|(_, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(chat_id.as_str())
        })
        .expect("the conversation's run");
    assert!(prompt.contains("[result for"), "{prompt}");
    assert_eq!(
        conversation_env
            .get(zeron_proto::McpServer::BOT_WORKSPACE_ENV)
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        conversation_env
            .get(zeron_proto::McpServer::BOT_ID_ENV)
            .map(String::as_str),
        Some("ada")
    );

    // The thread's own tools walk the task's run, and it is the thread's run.
    let thread_tools = rig.tools_as(&thread, None);
    for name in ["workflow_state", "advance", "workflow_criteria", "workflow_skill"] {
        assert!(thread_tools.has(name), "a thread gets {name}");
    }
    assert!(
        !thread_tools.has("create_thread"),
        "and none of the bot's authority"
    );
    let started = call(
        &thread_tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the parser test passes"] }),
    )
    .await;
    assert_eq!(started["run"]["taskId"], format!("chat:{thread}"));
    assert_eq!(started["run"]["chatId"], thread);
    let moved = call(
        &thread_tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review", "note": "the fix is in" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review");
    assert_eq!(moved["run"]["loopsView"]["review-fix"]["count"], 0);
    assert_eq!(moved["run"]["loopsView"]["review-fix"]["limit"], 3);

    // The conversation's session has its own (empty) position: the thread's run
    // is not visible as the bot's, and cannot be moved from there.
    let conversation_tools = rig.tools(&chat_id);
    let own = call(&conversation_tools, "workflow_state", json!({})).await;
    assert!(own["run"].is_null(), "{own}");
    let refusal = refused(
        &conversation_tools,
        "advance",
        json!({ "stage": "merge-proposal" }),
    )
    .await;
    assert!(refusal.contains("no workflow run"), "{refusal}");
    // Still in review: the refused moves changed nothing.
    let still = call(&thread_tools, "workflow_state", json!({})).await;
    assert_eq!(still["run"]["stage"], "review");
}
