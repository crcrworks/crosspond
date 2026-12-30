//! Tasks end to end: a bot starts a plain task and a workflow task through its
//! own tools, both come back with their thread and — for the workflow task — its
//! run and frozen criteria, an engine restart on the same profile finds both
//! with the same linkage, and closing one keeps its threads (issue #47, ADR
//! 0022).
//!
//! These run against a real `EngineCore` over the in-memory IPC transport with
//! the agent-scoped client the tools use, so every assertion goes through the
//! same path a bot's run does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use tempfile::TempDir;

use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

/// Answers `done: <first line of the prompt>` and records every run with the MCP
/// environment it was given (which is what decides a session's tools).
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
            kind: Default::default(),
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
                text: "done: the thread's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("tasks".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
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
        registry.register(Arc::new(Recorder { runs: runs.clone() }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        core.sessions.set_ipc_port(27699);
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

    /// The tools a bot's own conversation runs with.
    fn tools(&self, chat: &str) -> Tools {
        self.tools_as(chat, Some("ada"))
    }

    /// The same for a thread the bot started, which carries the workspace marker
    /// but not the bot's identity.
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

    /// A bot with its conversation.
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

    fn store(&self) -> zeron_engine::tasks::TaskStore {
        self.core
            .doc_host
            .tasks()
            .expect("the task ledger is wired")
    }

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

/// The whole shape: two tasks from one bot — one plain, one walking a workflow —
/// each with its thread; the linkage and the frozen criteria are still there
/// after the engine stops and comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_task_and_a_workflow_task_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    // The first boot's whole phase, in a scope: the engine holds the profile's
    // lock until it is dropped, and the next boot is what this test is about.
    let (chat_id, plain_id, workflow_id, plain_chat, workflow_chat) = {
        let rig = Rig::at(&path);
        let chat_id = rig.chat("ada").await;
        let tools = rig.tools(&chat_id);
        for name in ["start_task", "tasks", "update_task"] {
            assert!(tools.has(name), "a bot's conversation holds tasks: {name}");
        }

        // A plain task: no workflow, no frozen criteria. Its thread is started
        // with the same machinery `create_thread` uses.
        let started = call(
            &tools,
            "start_task",
            json!({
                "title": "find out why the nightly build is red",
                "brief": "Read the nightly build's log and report the failing step.",
            }),
        )
        .await;
        let task = &started["task"];
        let plain_id = task["taskId"].as_str().expect("an id").to_string();
        let plain_chat = started["thread"]["childChatId"]
            .as_str()
            .expect("the thread's chat")
            .to_string();
        assert_eq!(task["status"], "inProgress");
        assert!(task["workflow"].is_null(), "{task}");
        assert!(task["stage"].is_null(), "a plain task has no stage: {task}");
        assert_eq!(task["title"], "find out why the nightly build is red");
        assert_eq!(task["threads"][0]["chatId"], plain_chat);
        assert_eq!(
            task["threads"][0]["threadId"],
            started["thread"]["threadId"]
        );
        assert_eq!(
            started["thread"]["brief"],
            "Read the nightly build's log and report the failing step."
        );
        assert!(started["run"].is_null(), "no workflow, no run: {started}");

        // A workflow task: the run is opened with the task's own id, and the
        // criteria are frozen with both.
        let started = call(
            &tools,
            "start_task",
            json!({
                "title": "fix the invoice import",
                "brief": "Make the importer accept the sample file, with a test.",
                "workflow": "development",
                "criteria": ["the importer accepts the sample file", "cargo test passes"],
            }),
        )
        .await;
        let task = &started["task"];
        let workflow_id = task["taskId"].as_str().expect("an id").to_string();
        let workflow_chat = started["thread"]["childChatId"]
            .as_str()
            .expect("the thread's chat")
            .to_string();
        assert_eq!(task["status"], "inProgress");
        assert_eq!(task["workflow"], "development");
        assert_eq!(task["stage"], "triage");
        assert_eq!(
            task["criteria"],
            json!(["the importer accepts the sample file", "cargo test passes"]),
            "the criteria as agreed: {task}"
        );
        assert!(task["criteriaFrozenAt"].is_string(), "{task}");
        assert_eq!(task["threads"][0]["chatId"], workflow_chat);
        let run = &started["run"];
        assert_eq!(
            run["taskId"],
            workflow_id.as_str(),
            "the run belongs to the task, not to the chat: {run}"
        );
        assert_eq!(run["chatId"], workflow_chat);
        assert_eq!(task["workflowRunId"], run["id"]);
        assert_eq!(run["stage"], "triage");
        assert_eq!(run["criteria"], task["criteria"]);

        // Two tasks, and the ledger is one file beside the thread ledger.
        let listed = call(&tools, "tasks", json!({})).await;
        assert_eq!(
            listed["tasks"].as_array().map(Vec::len),
            Some(2),
            "{listed}"
        );
        assert!(rig.store().path().ends_with("tasks.json"));

        // A workflow task without criteria, and a workflow this engine does not
        // bundle, are refused — and nothing was started for either.
        let refusal = refused(
            &tools,
            "start_task",
            json!({
                "title": "ship it",
                "brief": "ship it",
                "workflow": "development",
            }),
        )
        .await;
        assert!(refusal.contains("acceptance criteria"), "{refusal}");
        let refusal = refused(
            &tools,
            "start_task",
            json!({
                "title": "ship it",
                "brief": "ship it",
                "workflow": "release-train",
                "criteria": ["done"],
            }),
        )
        .await;
        assert!(refusal.contains("no such workflow"), "{refusal}");
        assert_eq!(
            call(&tools, "tasks", json!({})).await["tasks"]
                .as_array()
                .map(Vec::len),
            Some(2),
            "a refused start writes nothing"
        );

        // The threads really ran, with the briefs the tasks stated.
        rig.wait_for("both threads ran", |rig| {
            let runs = rig.runs();
            runs.iter()
                .any(|(prompt, _)| prompt.contains("nightly build's log"))
                && runs
                    .iter()
                    .any(|(prompt, _)| prompt.contains("accept the sample file"))
        })
        .await;

        // The workflow task's thread walks the task's run: it reads the position
        // started with the task, and moves it.
        let thread = rig.tools_as(&workflow_chat, None);
        assert!(
            !thread.has("start_task"),
            "a thread holds no container of its own"
        );
        assert!(thread.has("workflow_state"));
        let state = call(&thread, "workflow_state", json!({})).await;
        assert_eq!(state["run"]["taskId"], workflow_id.as_str(), "{state}");
        assert_eq!(state["run"]["stage"], "triage");
        // The entry triage gate routes the change into the feature subgraph.
        let run_id = state["run"]["id"].as_str().expect("a run id").to_string();
        let routed = rig
            .rpc(
                methods::RECORD_WORKFLOW_VERDICT,
                json!({
                    "run": run_id,
                    "verdict": "advance",
                    "outcome": "feature",
                    "reason": "the task is a change",
                    "judge": "person",
                }),
            )
            .await
            .expect("route the triage gate");
        assert_eq!(routed["run"]["stage"], "implement", "{routed}");
        // `implement` declares `implementation-report`, so the thread hands it
        // over before it moves: a stage does not cross its boundary without the
        // deliverable the next stage and the judgment read (issue #87).
        let refusal = refused(
            &thread,
            "advance",
            json!({ "stage": "review", "edge": "implement-review" }),
        )
        .await;
        assert!(refusal.contains("implementation-report"), "{refusal}");
        call(
            &thread,
            "workflow_artifact",
            json!({
                "name": "implementation-report",
                "summary": "the importer and its test",
                "content": "the importer accepts the sample file; cargo test green.",
            }),
        )
        .await;
        let moved = call(
            &thread,
            "advance",
            json!({ "stage": "review", "edge": "implement-review" }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "review");

        // The plain task's thread has no run of its own.
        let plain_thread = rig.tools_as(&plain_chat, None);
        assert!(call(&plain_thread, "workflow_state", json!({})).await["run"].is_null());

        // Stop it like a real exit: the workspace's rows are flushed, so the
        // next boot reads the same chats this one wrote.
        rig.core.shutdown().await;
        (chat_id, plain_id, workflow_id, plain_chat, workflow_chat)
    };

    // The engine stops and comes back on the same profile.
    let rig = Rig::at(&path);
    let tools = rig.tools(&chat_id);
    let listed = call(&tools, "tasks", json!({})).await;
    let tasks = listed["tasks"].as_array().expect("tasks").clone();
    assert_eq!(tasks.len(), 2, "both tasks are still there: {listed}");
    let plain = tasks
        .iter()
        .find(|task| task["taskId"] == plain_id.as_str())
        .expect("the plain task survived");
    let workflow = tasks
        .iter()
        .find(|task| task["taskId"] == workflow_id.as_str())
        .expect("the workflow task survived");
    assert_eq!(plain["status"], "inProgress");
    assert_eq!(plain["threads"][0]["chatId"], plain_chat.as_str());
    assert!(plain["stage"].is_null(), "{plain}");
    assert_eq!(workflow["workflow"], "development");
    assert_eq!(
        workflow["criteria"],
        json!(["the importer accepts the sample file", "cargo test passes"])
    );
    assert!(workflow["criteriaFrozenAt"].is_string());
    assert_eq!(workflow["threads"][0]["chatId"], workflow_chat.as_str());
    // The stage moved before the restart, and the restart reads it back.
    assert_eq!(workflow["stage"], "review", "{workflow}");
    assert_eq!(
        rig.store().get(&workflow_id).unwrap().workflow_run_id,
        workflow["workflowRunId"].as_str().map(str::to_string)
    );

    // A person's sidepane query, by bot: the same two tasks with their status.
    let by_bot = rig
        .rpc(methods::LIST_TASKS, json!({ "botId": "ada" }))
        .await
        .expect("listTasks");
    assert_eq!(
        by_bot["tasks"].as_array().map(Vec::len),
        Some(2),
        "{by_bot}"
    );

    // Closing the plain task keeps its thread, and takes the task out of the
    // open list.
    let closed = call(
        &tools,
        "update_task",
        json!({ "task": plain_id.clone(), "status": "done" }),
    )
    .await;
    assert_eq!(closed["task"]["status"], "done");
    assert!(closed["task"]["closedAt"].is_string(), "{closed}");
    assert_eq!(
        closed["task"]["threads"].as_array().map(Vec::len),
        Some(1),
        "closing keeps the work: {closed}"
    );
    let open = call(&tools, "tasks", json!({ "open": true })).await;
    let ids: Vec<&str> = open["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| task["taskId"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(ids, vec![workflow_id.as_str()], "{open}");

    // A closed task does not move again.
    let refusal = refused(
        &tools,
        "update_task",
        json!({ "task": plain_id.clone(), "status": "inProgress" }),
    )
    .await;
    assert!(refusal.contains("does not move again"), "{refusal}");
    // Nor does an unknown status.
    let refusal = refused(
        &tools,
        "update_task",
        json!({ "task": plain_id.clone(), "status": "shipped" }),
    )
    .await;
    assert!(refusal.contains("not a task status"), "{refusal}");

    // The closed row is on disk as it was: one thread, closed as done. A third
    // boot reads it from `tasks.json`.
    rig.core.shutdown().await;
    drop(rig);
    let reopened = Rig::at(&path);
    let stored = reopened
        .store()
        .get(&plain_id)
        .expect("the closed task survives");
    assert_eq!(stored.status, zeron_proto::TaskStatus::Done);
    assert_eq!(stored.threads.len(), 1);
    assert_eq!(stored.threads[0].chat_id, plain_chat);
    reopened.core.shutdown().await;
}

/// Issue #861: a task links its GitHub issue at start or later, the issue is
/// read back in the task view and survives a restart, and an invalid reference
/// is refused before any work exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_links_and_clears_a_github_issue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (plain_id, attached_id) = {
        let rig = Rig::at(&path);
        let chat = rig.chat("ada").await;
        let tools = rig.tools(&chat);
        // Linked at start: the shorthand normalizes to the canonical URL.
        let started = call(
            &tools,
            "start_task",
            json!({
                "title": "link the issue",
                "brief": "Read the issue and link it to this task.",
                "issue": "acme/crosspond#861",
            }),
        )
        .await;
        let task = &started["task"];
        assert_eq!(task["issue"]["number"], 861, "{task}");
        assert_eq!(
            task["issue"]["url"],
            "https://github.com/acme/crosspond/issues/861"
        );
        let plain_id = task["taskId"].as_str().expect("an id").to_string();
        // Another task links one later, and clears it again.
        let started = call(
            &tools,
            "start_task",
            json!({ "title": "later link", "brief": "A read-only check." }),
        )
        .await;
        let attached_id = started["task"]["taskId"].as_str().unwrap().to_string();
        assert!(started["task"]["issue"].is_null(), "{started}");
        let linked = call(
            &tools,
            "update_task",
            json!({
                "task": attached_id.clone(),
                "issue": "https://github.com/acme/crosspond/issues/900",
            }),
        )
        .await;
        assert_eq!(linked["task"]["issue"]["number"], 900, "{linked}");
        // A malformed reference is refused by name and changes nothing.
        let refusal = refused(
            &tools,
            "update_task",
            json!({ "task": attached_id.clone(), "issue": "#861" }),
        )
        .await;
        assert!(refusal.contains("GitHub issue reference"), "{refusal}");
        let listed = call(&tools, "tasks", json!({ "task": attached_id.clone() })).await;
        assert_eq!(listed["tasks"][0]["issue"]["number"], 900, "{listed}");
        let cleared = call(
            &tools,
            "update_task",
            json!({ "task": attached_id.clone(), "issue": "" }),
        )
        .await;
        assert!(cleared["task"]["issue"].is_null(), "{cleared}");
        rig.core.shutdown().await;
        (plain_id, attached_id)
    };
    // The link survives a restart; the cleared one stays absent.
    let rig = Rig::at(&path);
    let listed = rig
        .rpc(methods::LIST_TASKS, json!({ "botId": "ada" }))
        .await
        .expect("listTasks");
    let tasks = listed["tasks"].as_array().expect("tasks");
    let linked = tasks
        .iter()
        .find(|task| task["taskId"] == plain_id.as_str())
        .expect("the linked task");
    assert_eq!(linked["issue"]["number"], 861, "{linked}");
    let cleared = tasks
        .iter()
        .find(|task| task["taskId"] == attached_id.as_str())
        .expect("the cleared task");
    assert!(cleared["issue"].is_null(), "{cleared}");
    rig.core.shutdown().await;
}

/// A bot reaches only its own tasks: another bot's conversation reads none of
/// them, and cannot move one by naming its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_bots_conversation_cannot_read_or_move_a_task() {
    let rig = Rig::new();
    let ada = rig.chat("ada").await;
    let grace = rig.chat("grace").await;
    let tools = rig.tools(&ada);
    let started = call(
        &tools,
        "start_task",
        json!({ "title": "audit the importer", "brief": "Read the importer and list its bugs." }),
    )
    .await;
    let task_id = started["task"]["taskId"]
        .as_str()
        .expect("an id")
        .to_string();

    // Grace's conversation sees its own (empty) list, whatever it asks for.
    let theirs = rig.tools(&grace);
    let listed = call(&theirs, "tasks", json!({})).await;
    assert!(
        listed["tasks"].as_array().is_some_and(Vec::is_empty),
        "{listed}"
    );
    let asked = refused(&theirs, "tasks", json!({ "task": task_id.clone() })).await;
    assert!(
        asked.contains("no task"),
        "ada's task is not grace's: {asked}"
    );
    let refusal = refused(
        &theirs,
        "update_task",
        json!({ "task": task_id.clone(), "status": "done" }),
    )
    .await;
    assert!(
        refusal.contains("no such task"),
        "ada's task is not even a name grace can resolve: {refusal}"
    );

    // Ada's task did not move.
    let after = call(&tools, "tasks", json!({ "task": task_id.clone() })).await;
    assert_eq!(after["tasks"][0]["status"], "inProgress", "{after}");
}

/// Archiving a task's parent conversation closes every open task that belongs
/// to it as `cancelled`; tasks already done or cancelled keep their state and
/// closing time, and another bot's task is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_parent_chat_cancels_its_open_tasks_but_leaves_closed_ones() {
    let rig = Rig::new();
    let ada = rig.chat("ada").await;
    let grace = rig.chat("grace").await;
    let tools = rig.tools(&ada);

    let started = call(
        &tools,
        "start_task",
        json!({ "title": "still open", "brief": "A read-only check." }),
    )
    .await;
    let open_id = started["task"]["taskId"].as_str().unwrap().to_string();
    let started = call(
        &tools,
        "start_task",
        json!({ "title": "finished", "brief": "A read-only check." }),
    )
    .await;
    let done_id = started["task"]["taskId"].as_str().unwrap().to_string();
    call(
        &tools,
        "update_task",
        json!({ "task": done_id.clone(), "status": "done" }),
    )
    .await;
    let started = call(
        &tools,
        "start_task",
        json!({ "title": "abandoned", "brief": "A read-only check." }),
    )
    .await;
    let cancelled_id = started["task"]["taskId"].as_str().unwrap().to_string();
    call(
        &tools,
        "update_task",
        json!({ "task": cancelled_id.clone(), "status": "cancelled" }),
    )
    .await;
    let done_before = rig.store().get(&done_id).unwrap();
    let cancelled_before = rig.store().get(&cancelled_id).unwrap();

    // Another bot's task is not tied to ada's conversation.
    let other_tools = rig.tools_as(&grace, Some("grace"));
    let started = call(
        &other_tools,
        "start_task",
        json!({ "title": "grace's work", "brief": "A read-only check." }),
    )
    .await;
    let other_id = started["task"]["taskId"].as_str().unwrap().to_string();

    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": ada, "archived": true }),
    )
    .await
    .expect("archive the parent chat");

    let closed = rig.store().get(&open_id).expect("the open task");
    assert_eq!(closed.status, zeron_proto::TaskStatus::Cancelled, "{closed:?}");
    assert!(closed.closed_at.is_some(), "{closed:?}");
    assert_eq!(
        rig.store().get(&done_id).unwrap(),
        done_before,
        "a done task is not touched"
    );
    assert_eq!(
        rig.store().get(&cancelled_id).unwrap(),
        cancelled_before,
        "an already cancelled task is not touched"
    );
    assert_eq!(
        rig.store().get(&other_id).unwrap().status,
        zeron_proto::TaskStatus::InProgress,
        "another bot's task is not tied to this chat"
    );
    rig.core.shutdown().await;
}

/// Archiving a task's child thread — including the chat a workflow run works
/// in — cancels that task, while a sibling task under the same conversation
/// stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_task_thread_chat_cancels_its_task() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);

    let started = call(
        &tools,
        "start_task",
        json!({ "title": "plain thread", "brief": "A read-only check." }),
    )
    .await;
    let plain_id = started["task"]["taskId"].as_str().unwrap().to_string();
    let plain_chat = started["thread"]["childChatId"]
        .as_str()
        .unwrap()
        .to_string();

    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "workflow thread",
            "brief": "Make the change, with a test.",
            "workflow": "development",
            "criteria": ["the change is tested"],
        }),
    )
    .await;
    let workflow_id = started["task"]["taskId"].as_str().unwrap().to_string();
    let workflow_chat = started["thread"]["childChatId"]
        .as_str()
        .unwrap()
        .to_string();

    let started = call(
        &tools,
        "start_task",
        json!({ "title": "sibling", "brief": "A read-only check." }),
    )
    .await;
    let sibling_id = started["task"]["taskId"].as_str().unwrap().to_string();

    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": plain_chat, "archived": true }),
    )
    .await
    .expect("archive the plain task's thread");
    assert_eq!(
        rig.store().get(&plain_id).unwrap().status,
        zeron_proto::TaskStatus::Cancelled
    );
    assert_eq!(
        rig.store().get(&workflow_id).unwrap().status,
        zeron_proto::TaskStatus::InProgress
    );
    assert_eq!(
        rig.store().get(&sibling_id).unwrap().status,
        zeron_proto::TaskStatus::InProgress
    );

    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": workflow_chat, "archived": true }),
    )
    .await
    .expect("archive the workflow task's chat");
    assert_eq!(
        rig.store().get(&workflow_id).unwrap().status,
        zeron_proto::TaskStatus::Cancelled
    );
    assert_eq!(
        rig.store().get(&sibling_id).unwrap().status,
        zeron_proto::TaskStatus::InProgress,
        "archiving one task's thread leaves its sibling open"
    );
    assert!(
        !rig.core
            .workspace
            .chat(&chat)
            .unwrap()
            .expect("the conversation")
            .archived,
        "the parent conversation itself was not archived"
    );
    rig.core.shutdown().await;
}
