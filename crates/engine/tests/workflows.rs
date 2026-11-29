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

use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::mock::MockHarness;
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::{AgentEvent, DoneStatus, HarnessId};
use zeron_rpc::methods;

struct Rig {
    core: EngineCore,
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
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness {
            script: vec![
                AgentEvent::TextDelta {
                    text: "done: the bot's answer".into(),
                },
                AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: Some("workflow".into()),
                },
            ],
        }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        Self { core, _dir: None }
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
        let client = zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ));
        Tools::new(Arc::new(Crosspond::with_client(
            client,
            Origin {
                chat_id: Some(chat.to_owned()),
                device_id: Some(self.core.device_id.clone()),
                bot_id: Some("ada".into()),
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
        assert_eq!(
            workflow["loops"][0]["limit"], 3,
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
