//! A bot's child threads, end to end: the brief goes out once, the result
//! comes back to the bot's own conversation as a `[result for …]` turn, and a
//! restart in the middle changes neither the count nor the outcome.
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the
//! turn queue and the thread supervisor) over the in-memory IPC transport, with
//! a scripted harness that records every prompt it runs and answers with a
//! reply that names the prompt.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, Device, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

/// Records every prompt, and answers `done: <first line of the prompt>`.
struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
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
        self.prompts.lock().unwrap().push(request.prompt.clone());
        // The reply says which side of the loop it is: a thread's prompt
        // carries the note about how its result returns, a bot's does not.
        let first = if request.prompt.contains("This is a thread a bot started.") {
            "the thread's answer".to_string()
        } else {
            "the bot's answer".to_string()
        };
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: format!("done: {first}"),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-thread".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
        }));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // Seconds of default waiting would make these tests slow; the machinery
        // is the same, only tighter.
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
        Self { core, prompts }
    }

    async fn rpc(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    /// A bot with its conversation, as a client makes one.
    async fn bot(&self, id: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": "Ada",
                "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
                "conversationChatId": chat_id,
            }),
        )
        .await
        .expect("createBot");
        self.create_chat(&chat_id).await;
        chat_id
    }

    async fn create_chat(&self, chat_id: &str) {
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
            .rename_chat(chat_id, "Bot")
            .expect("pre-title");
    }

    async fn spawn(&self, bot_id: &str, brief: &str) -> serde_json::Value {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief }),
        )
        .await
        .expect("spawnBotThread")
    }

    /// The same spawn with a placement named (issue #90).
    async fn spawn_placed(
        &self,
        bot_id: &str,
        brief: &str,
        device: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief, "device": device }),
        )
        .await
    }

    /// A device row, as the registry's sync writes it here.
    fn device_row(&self, id: &str, name: &str, platform: &str, seen: Option<chrono::Duration>) {
        self.core.workspace.upsert_device_row(&Device {
            id: id.into(),
            name: name.into(),
            platform: platform.into(),
            last_seen_at: seen.map(|ago| chrono::Utc::now() - ago),
            created_at: None,
            version: Some("0.2.12".into()),
            cursor_sdk_version: None,
            capabilities: zeron_proto::capabilities::current(),
        });
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    /// A project (a `Space` row) on this device, as a client creates one.
    async fn space(&self, space_id: &str, name: &str, path: &str) {
        self.space_on(space_id, name, path, Some(&self.core.device_id)).await;
    }

    /// The same row on `device` (or on an unnamed device: `None` keeps this
    /// engine's), as a peer's app would write it.
    async fn space_on(&self, space_id: &str, name: &str, path: &str, device: Option<&str>) {
        self.rpc(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": device.unwrap_or(&self.core.device_id),
                "path": path,
                "name": name,
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace");
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran().iter().filter(|prompt| prompt.contains(needle)).count()
    }

    /// How many times a thread (not the bot) was run for `brief`: a thread's
    /// prompt is the one that carries the note about how its result returns.
    fn thread_runs(&self, brief: &str) -> usize {
        self.ran()
            .iter()
            .filter(|prompt| {
                prompt.contains(brief) && prompt.contains("This is a thread a bot started.")
            })
            .count()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                let rows = self.core.sessions.watch_sessions().borrow().clone();
                let threads = self
                    .core
                    .doc_host
                    .bot_threads()
                    .map(|t| {
                        t.pending_dump()
                    })
                    .unwrap_or_default();
                panic!("timed out waiting: {what}\nsessions: {rows:?}\nthreads: {threads:?}\nprompts: {:?}", self.ran());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The connection a run's own MCP server speaks through: the engine's RPC
    /// behind `zeron_rpc::agent_service` — the same wrapping
    /// `crates/engine/src/sessions.rs` builds for a run's tools, so the agent
    /// guard is exercised rather than bypassed.
    async fn as_agent(
        &self,
        chat: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ))
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
    }

    async fn threads(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": chat_id }))
            .await
            .expect("listBotThreads");
        listed["threads"].as_array().cloned().unwrap_or_default()
    }
}

/// The loop closes: the brief reaches a child thread that inherits the bot, and
/// what it came to arrives in the bot's conversation as one `[result for …]`
/// turn that the bot then answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_thread_runs_and_its_result_comes_back_once() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig.spawn("ada", "fix the failing parser test in pond").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    assert_eq!(spawned["title"], "fix the failing parser test in pond");
    assert_eq!(spawned["status"], "queued");

    // The child is the bot's: identity and memory from the bot's home, its
    // conversation as the parent, the bot's binding as its config.
    let row = rig.core.workspace.chat(&child).unwrap().expect("the child chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat_id.as_str()));
    assert_eq!(row.child_kind, Some(zeron_proto::ChildKind::Subagent));
    assert_eq!(row.device_id, rig.core.device_id);
    let config = row.config.expect("the bot's binding");
    assert_eq!(config.harness, HarnessId::Mock);
    assert_eq!(config.model.as_deref(), Some("mock-1"));

    // The brief goes out to the thread, with the note about how it returns.
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("fix the failing parser test in pond") == 1
    })
    .await;
    let thread_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("fix the failing parser test in pond"))
        .unwrap();
    assert!(
        thread_prompt.contains("Your final reply is your result"),
        "{thread_prompt}"
    );
    // The thread is the bot's, without the bot's own instructions.
    assert!(thread_prompt.starts_with("You are Ada, a Crosspond bot."));
    assert!(thread_prompt.contains("This is a thread you started"));

    // Its result arrives in the bot's conversation as `[result for …]`, quoted,
    // and the bot answers it in its own turn.
    rig.wait_for("the bot was told", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[result for the failing parser test")
                || prompt.contains("[result for fix the failing parser test"))
    })
    .await;
    let result_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for fix the failing parser test"))
        .expect("the bot's result turn");
    assert!(
        result_prompt.contains("<result thread="),
        "the child's words are quoted in it: {result_prompt}"
    );
    assert!(
        result_prompt.contains("done: the thread's answer"),
        "the child's own reply is what came back: {result_prompt}"
    );
    assert!(
        !result_prompt.contains("done: the bot's answer"),
        "the bot's own turn is not its result: {result_prompt}"
    );
    assert!(result_prompt.contains("Answer your person"));
    // The completion hook rides the path that already exists (issue 34): the
    // bot is asked to bank what the thread taught before it answers.
    assert!(
        result_prompt.contains("bank what outlives this thread"),
        "the extraction nudge rides the result turn: {result_prompt}"
    );

    // Exactly once: one thread run, one result turn.
    tokio::time::sleep(Duration::from_millis(400)).await;
    // Exactly once each: the thread ran, and the bot was told. (Counted by
    // their own markers: the bot's prompt quotes the label set, so the brief's
    // words appear in both.)
    assert_eq!(rig.thread_runs("fix the failing parser test"), 1, "{:?}", rig.ran());
    assert_eq!(
        rig.ran_containing("[result for fix the failing parser test"),
        1,
        "{:?}",
        rig.ran()
    );
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["status"], "completed");
    assert!(threads[0]["resultTurnId"].is_string(), "reported");
    rig.core.shutdown().await;
}

/// A thread a bot starts without a project works where the bot works: the home
/// (design 3.6 — threads share it, there is no `home/threads`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_without_a_project_shares_the_bot_home() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let parent = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    let parent_cwd = parent.cwd.clone().expect("the conversation has a cwd");
    assert!(
        zeron_proto::projectless::is_in_bot_home(&parent_cwd),
        "the conversation works in the home: {parent_cwd}"
    );

    let spawned = rig.spawn("ada", "tidy the pond notes").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig.core.workspace.chat(&child).unwrap().unwrap();
    assert_eq!(
        row.cwd.as_deref(),
        parent.cwd.as_deref(),
        "the home, shared"
    );
    assert!(zeron_proto::projectless::is_in_bot_home(
        row.cwd.as_deref().unwrap_or_default()
    ));

    // ... and the child's run spawns there (the same folder, made already).
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("tidy the pond notes") == 1
    })
    .await;
    // No scratch folder was made for either: the bot's work is nowhere else.
    let scratch = dir.path().join("scratch");
    assert!(
        std::fs::read_dir(&scratch)
            .map(|entries| entries.count())
            .unwrap_or(0)
            == 0,
        "no scratch for a bot's threads"
    );
    rig.core.shutdown().await;
}

/// A restart between writing the thread and sending its brief does not lose it:
/// the next engine sends the brief once, and the result still comes back once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_written_before_a_restart_runs_on_the_next_boot() {
    let dir = tempfile::tempdir().unwrap();
    let (chat_id, child, thread_id);
    {
        let rig = Rig::new(dir.path());
        chat_id = rig.bot("ada").await;
        // Nothing may start a turn: the brief is written and goes no further.
        rig.core.doc_host.hold_work();
        let spawned = rig.spawn("ada", "look at the flaky sync test").await;
        child = spawned["childChatId"].as_str().unwrap().to_string();
        thread_id = spawned["threadId"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(rig.ran().is_empty(), "a held engine starts nothing");
        rig.core.shutdown().await;
    }

    let rig = Rig::new(dir.path());
    rig.wait_for("the thread ran after the restart", |rig| {
        rig.ran_containing("look at the flaky sync test") == 1
    })
    .await;
    rig.wait_for("the result came back", |rig| {
        rig.ran_containing("[result for look at the flaky sync test") == 1
    })
    .await;
    // Still once, after everything settled.
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Exactly once each: the thread ran, and the bot was told.
    assert_eq!(rig.thread_runs("look at the flaky sync test"), 1, "{:?}", rig.ran());
    assert_eq!(
        rig.ran_containing("[result for look at the flaky sync test"),
        1,
        "{:?}",
        rig.ran()
    );
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["threadId"], thread_id.as_str());
    assert!(threads[0]["resultTurnId"].is_string());
    // The child kept its identity, and the brief is exactly one message in it
    // (the second engine sent it; the first never did).
    let entries = rig
        .core
        .doc_host
        .open(&child)
        .expect("the child chat")
        .doc()
        .read_entries()
        .unwrap_or_default();
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.role == zeron_doc::MessageRole::User)
            .count(),
        1,
        "one message for one brief: {:?}",
        entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>()
    );
    rig.core.shutdown().await;
}

/// Two limits, refused by name: a turn's fan-out, and how many of one bot's
/// threads run at once. Neither is silently trimmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_is_told_when_it_has_started_enough_threads() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    // Nothing runs, so the threads stay open: the per-turn limit is what bites.
    rig.core.doc_host.hold_work();
    for n in 0..zeron_proto::bot_thread::FANOUT_PER_TURN {
        rig.spawn("ada", &format!("task {n}")).await;
    }
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "one more" }),
        )
        .await
        .expect_err("the fan-out limit refuses a fourth");
    assert!(refused.contains("limit is"), "{refused}");

    // A new turn of the bot's conversation starts its own cohort: the bot's
    // own turn (a wake, here) is what the cohort is counted against.
    rig.core.doc_host.lift_quiesce();
    rig.rpc(
        methods::WAKE_BOT,
        json!({ "botId": "ada", "text": "carry on" }),
    )
    .await
    .expect("wakeBot");
    rig.wait_for("the bot's own turn started", |rig| {
        rig.ran().iter().any(|prompt| prompt.ends_with("carry on"))
    })
    .await;
    // A thread started inside that turn is the next cohort's.
    let next = rig.spawn("ada", "the fourth").await;
    assert_eq!(rig.threads(&chat_id).await.len(), 4, "{next:?}");
    assert_ne!(next["parentTurnId"], "start");
    rig.core.shutdown().await;
}

/// What a spawn refuses: an unknown bot, an archived one, and a brief that says
/// nothing. Nothing is written by them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_cannot_start_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let unknown = rig
        .rpc(methods::SPAWN_BOT_THREAD, json!({ "botId": "nobody", "brief": "hi" }))
        .await
        .expect_err("no such bot");
    assert!(unknown.contains("no such bot"), "{unknown}");
    let empty = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "  " }),
        )
        .await
        .expect_err("an empty brief");
    assert!(empty.contains("needs a brief"), "{empty}");
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": "ada", "archived": true }),
    )
    .await
    .expect("archive");
    let archived = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "hi" }),
        )
        .await
        .expect_err("an archived bot starts nothing");
    assert!(archived.contains("archived"), "{archived}");
    assert!(rig.threads(&chat_id).await.is_empty(), "a refused spawn writes nothing");
    rig.core.shutdown().await;
}

/// Placement (issue #90, ADR 0030): a spawn names the computer the thread runs
/// on, birth only; a computer that cannot run it — unknown, Cloud, a phone,
/// offline — is refused by name before anything is written, and naming none
/// runs the thread where the bot does, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_places_a_thread_on_a_computer_that_can_run_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let minute = chrono::Duration::seconds(60);
    rig.device_row("device-b", "build-machine", "linux", Some(minute));
    rig.device_row("device-gone", "old-laptop", "macos", Some(minute * 60));
    rig.device_row("cloud-7", "Cloud", "cloud", Some(minute));
    rig.device_row("device-phone", "Phone", "ios", Some(minute));

    let unknown = rig
        .spawn_placed("ada", "on nothing", "nowhere")
        .await
        .expect_err("no such device");
    assert!(unknown.contains("no device nowhere"), "{unknown}");
    let offline = rig
        .spawn_placed("ada", "on the old laptop", "old-laptop")
        .await
        .expect_err("an offline device");
    assert!(offline.contains("old-laptop is offline"), "{offline}");
    let cloud = rig
        .spawn_placed("ada", "in the cloud", "cloud-7")
        .await
        .expect_err("a Cloud machine");
    assert!(cloud.contains("is a Cloud machine"), "{cloud}");
    let phone = rig
        .spawn_placed("ada", "on the phone", "Phone")
        .await
        .expect_err("a phone");
    assert!(phone.contains("is a phone"), "{phone}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refused placement writes nothing"
    );

    // A device this workspace knows, online, is where the thread runs: named by
    // its name here, and the row and the chat answer with the device's id.
    let placed = rig
        .spawn_placed("ada", "run the parser suite", "build-machine")
        .await
        .expect("on the build machine");
    assert_eq!(placed["deviceId"], "device-b", "{placed}");
    let child = placed["childChatId"].as_str().expect("child chat");
    let child_row = rig
        .core
        .workspace
        .chat(child)
        .expect("chat read")
        .expect("the child chat's row");
    assert_eq!(child_row.device_id, "device-b");

    // Naming none is the thread this engine runs.
    let local = rig.spawn("ada", "stay here").await;
    assert_eq!(local["deviceId"], rig.core.device_id);
    rig.core.shutdown().await;
}

/// A placement cannot inherit a project that lives elsewhere (ADR 0030): a
/// thread's checkout is on the machine it runs on, so a spawn placed on another
/// computer must name a project there — or stay where its parent is. The
/// parent's project is not quietly dropped: the caller hears which one it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_placement_refuses_to_inherit_a_project_that_lives_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;
    rig.device_row(
        "device-b",
        "build-machine",
        "linux",
        Some(chrono::Duration::seconds(60)),
    );

    // The bot's conversation is a chat of that project on this device.
    let chat_id = "ada-chat".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in the project");
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");

    let refused = rig
        .spawn_placed("ada", "fix the parser", "build-machine")
        .await
        .expect_err("the inherited project lives on another device");
    assert!(refused.contains("cannot inherit it"), "{refused}");
    assert!(refused.contains("pond"), "names the project: {refused}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refused placement writes nothing"
    );

    // Unplaced, the same spawn still inherits the parent's project.
    let local = rig.spawn("ada", "fix the parser").await;
    let child = local["childChatId"].as_str().expect("child chat");
    let row = rig
        .core
        .workspace
        .chat(child)
        .expect("chat read")
        .expect("the child chat's row");
    assert_eq!(row.space_id.as_deref(), Some("pond-space"));
    rig.core.shutdown().await;
}

/// The path production takes: a bot's own run calls `create_thread`, which
/// reaches `SpawnBotThread` through the agent-scoped guard
/// (`zeron_rpc::agent_service`, what a run's MCP server is built on). Before
/// this the tool was refused by that guard and the whole loop never ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_own_run_can_start_a_thread_through_the_agent_guard() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;

    // No `botId`, as the tool sends it: the engine takes the bot from the
    // calling conversation.
    let spawned = rig
        .as_agent(
            &chat_id,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "fix the flaky parser test" }),
        )
        .await
        .expect("the agent guard admits a bot starting its own thread");
    assert_eq!(spawned["botId"], "ada");
    assert_eq!(spawned["parentChatId"], chat_id.as_str());
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    // The brief still goes out, and the result still comes back to the bot.
    rig.wait_for("the thread ran", |rig| {
        rig.thread_runs("fix the flaky parser test") == 1
    })
    .await;
    rig.wait_for("the result came back", |rig| {
        rig.ran_containing("[result for fix the flaky parser test") == 1
    })
    .await;
    let _ = child;

    // Reading is pinned to the caller the same way: the bot reads its own,
    // and a chat that is not the bot's conversation reads nothing however it
    // asks — `botId` included.
    let listed = rig
        .as_agent(&chat_id, methods::LIST_BOT_THREADS, json!({}))
        .await
        .expect("a bot reads its own threads");
    assert_eq!(listed["threads"].as_array().unwrap().len(), 1);
    rig.create_chat("plain").await;
    let other = rig
        .as_agent(
            "plain",
            methods::LIST_BOT_THREADS,
            json!({ "botId": "ada" }),
        )
        .await
        .expect_err("a plain chat names no bot's threads into view");
    assert!(other.contains("isn't a bot's conversation"), "{other}");
    rig.core.shutdown().await;
}

/// One level deep, and the engine says so: a child thread carries its bot's id
/// (that is how it runs as the bot), so "the bot's conversation" is not "any
/// chat with this `botId`". A child starting a grandchild is refused by name by
/// both methods, instead of silently working as a second execution model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_thread_starts_no_grandchild() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.core.doc_host.hold_work();
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "the first thread" }),
        )
        .await
        .expect("the bot starts one");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    // The child is the bot's as far as its run is concerned…
    assert_eq!(
        rig.core.workspace.chat(&child).unwrap().unwrap().bot_id.as_deref(),
        Some("ada")
    );

    // …but it is not the conversation work is handed out of.
    let refused = rig
        .as_agent(
            &child,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "grandchild" }),
        )
        .await
        .expect_err("a child starts nothing");
    assert!(refused.contains("is not ada's conversation"), "{refused}");
    assert!(refused.contains("child thread cannot start one"), "{refused}");
    let listed = rig
        .as_agent(&child, methods::LIST_BOT_THREADS, json!({}))
        .await
        .expect_err("a child reads nothing");
    assert!(listed.contains("is not ada's conversation"), "{listed}");

    assert_eq!(
        rig.threads(&chat_id).await.len(),
        1,
        "a refused spawn writes no row — the bot still has exactly its one"
    );
    rig.core.shutdown().await;
}

/// Starting a thread as somebody else is not possible from an agent: the
/// engine takes the bot from the calling conversation, whatever the arguments
/// ask for, and a chat that is not a bot's conversation is refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_cannot_start_a_thread_as_another_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.create_chat("plain").await;
    rig.core.doc_host.hold_work();

    // A `botId` the caller names is ignored: it is the conversation's bot.
    let spawned = rig
        .as_agent(
            &chat_id,
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "someone-else", "brief": "task" }),
        )
        .await
        .expect("the conversation's bot answers, not the one the caller named");
    assert_eq!(spawned["botId"], "ada");

    let refused = rig
        .as_agent(
            "plain",
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "task" }),
        )
        .await
        .expect_err("a chat that is not a bot's starts nothing");
    assert!(refused.contains("isn't a bot's conversation"), "{refused}");
    assert!(
        rig.threads(&chat_id).await.len() == 1,
        "only the bot's own one was written"
    );
    rig.core.shutdown().await;
}

/// The override side of the chain (design 3.6): a bot linked to a project can
/// start a thread in that project's checkout, the row records where it ran, and
/// a project the bot is not linked to is refused by name rather than quietly
/// running the work in the home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_in_a_linked_project_runs_in_its_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;

    // Not linked yet: named anyway, it is refused by name and says how.
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the parser", "project": "pond" }),
        )
        .await
        .expect_err("an unlinked project is refused");
    assert!(refused.contains("not linked to the project pond"), "{refused}");
    assert!(refused.contains("LinkBotProject"), "{refused}");
    assert!(rig.threads(&chat_id).await.is_empty(), "a refusal writes nothing");

    // Linked: the next prompt assembly lists it, with its role.
    let linked = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond", "role": "the engine" }),
        )
        .await
        .expect("link the project");
    let links = linked["projects"].as_array().expect("the row carries its links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["spaceId"], "pond-space");
    assert_eq!(links[0]["role"], "the engine");
    // Idempotent, like the rest of the bot surface: linking again updates the
    // role in place (a retried call, or a changed role, costs no unlink).
    let relinked = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond-space", "role": "the engine and its tests" }),
        )
        .await
        .expect("link the project again");
    let links = relinked["projects"].as_array().unwrap();
    assert_eq!(links.len(), 1, "one link, not two");
    assert_eq!(links[0]["role"], "the engine and its tests");
    // A project nobody here has is refused by name, and changes nothing.
    let unknown = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "nowhere" }),
        )
        .await
        .expect_err("no such project");
    assert!(unknown.contains("no such project"), "{unknown}");
    let archived = rig
        .rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": true }))
        .await
        .expect("archive");
    assert_eq!(archived["archivedAt"].is_string(), true);
    let refused = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond" }),
        )
        .await
        .expect_err("an archived bot's links do not change");
    assert!(refused.contains("is archived"), "{refused}");
    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": false }))
        .await
        .expect("unarchive");
    // The bot's own turn reads the list from its row.
    rig.rpc(methods::WAKE_BOT, json!({ "botId": "ada", "text": "which projects?" }))
        .await
        .expect("wakeBot");
    rig.wait_for("the prompt lists the linked project", |rig| {
        rig.ran_containing("## Your projects") >= 1
            && rig
                .ran()
                .iter()
                .any(|prompt| prompt.contains("**pond** (the engine and its tests)"))
    })
    .await;

    // Started in it: the child is a chat of that project, in its checkout.
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the parser", "project": "pond" }),
        )
        .await
        .expect("spawn in the linked project");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    assert_eq!(spawned["workspace"]["spaceId"], "pond-space");
    assert_eq!(spawned["workspace"]["name"], "pond");
    let row = rig.core.workspace.chat(&child).unwrap().expect("the child chat");
    assert_eq!(row.space_id.as_deref(), Some("pond-space"));
    assert_eq!(
        row.cwd.as_deref(),
        Some(project_path.as_str()),
        "the project's checkout, not the home"
    );

    // ... and the thread's own prompt says where it stands.
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("fix the parser") == 1
    })
    .await;
    let thread_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("This is a thread a bot started."))
        .expect("the thread's prompt");
    assert!(
        thread_prompt.contains("You were started in the project pond"),
        "{thread_prompt}"
    );

    // The listing carries the workspace, so a person reads where it ran.
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["workspace"]["spaceId"], "pond-space");

    // Unlinked, the choice is gone but the thread that used it keeps its row.
    rig.rpc(
        methods::UNLINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "pond-space" }),
    )
    .await
    .expect("unlink");
    let row = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert!(row.projects.is_empty(), "the link is gone");
    let after = rig.threads(&chat_id).await;
    assert_eq!(after[0]["workspace"]["spaceId"], "pond-space");
    let gone = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "the next piece", "project": "pond" }),
        )
        .await
        .expect_err("an unlinked project is refused again");
    assert!(gone.contains("not linked to the project pond"), "{gone}");

    // And with no project, a thread still shares the home (#19's half).
    let home = rig.spawn("ada", "tidy the notes").await;
    assert!(home["workspace"].is_null(), "no workspace recorded: the home");
    rig.core.shutdown().await;
}

/// What a linked-project spawn refuses, by name: a project the bot no longer
/// has a row for, one that fits two of its links, and one whose folder is on a
/// device the thread does not run on. Nothing is written by any of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_in_a_project_that_cannot_work_here_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let here = dir.path().join("pond");
    let there = dir.path().join("elsewhere");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&there).unwrap();
    rig.space("pond-space", "pond", &here.to_string_lossy()).await;
    // A project on another device: the link is a row fact like any other (a
    // peer's app can write it), but a thread of this bot can only run where the
    // bot runs, so this is where the spawn has to refuse it. It is the second
    // project called `pond`, so naming it by its name fits two.
    rig.space_on("pond-remote", "pond", "/srv/remote", Some("remote-device"))
        .await;
    for (project, role) in [("pond-space", "the engine"), ("pond-remote", "the build box")] {
        rig.rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": project, "role": role }),
        )
        .await
        .expect("link");
    }

    let elsewhere = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "the build box" }),
        )
        .await
        .expect_err("a project on another device cannot be this thread's cwd");
    assert!(elsewhere.contains("is a project on remote-device"), "{elsewhere}");

    let ambiguous = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "pond" }),
        )
        .await
        .expect_err("a name that fits two is refused rather than guessed");
    assert!(ambiguous.contains("fits 2 of ada's projects"), "{ambiguous}");

    // The role the person gave it is a way to name it, as the name is.
    let by_role = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "the engine" }),
        )
        .await
        .expect("the role names the link");
    assert_eq!(by_role["workspace"]["spaceId"], "pond-space");

    // Link another project, then lose its row: the spawn says so instead of
    // starting the work in the home.
    rig.space("gone-space", "gone", &there.to_string_lossy()).await;
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "gone-space" }),
    )
    .await
    .expect("link the doomed one");
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "deleteSpace", "spaceId": "gone-space" }),
    )
    .await
    .expect("deleteSpace");
    let dangling = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "gone" }),
        )
        .await
        .expect_err("a link whose project is gone cannot be a cwd");
    assert!(dangling.contains("its project is gone"), "{dangling}");

    // Only the one successful spawn wrote a thread row.
    assert_eq!(rig.threads(&chat_id).await.len(), 1);
    rig.core.shutdown().await;
}

/// A bot's conversation can itself be a chat of a project (ADR 0012 keeps one
/// that already had a folder). A thread started with **no** `project` inherits
/// everything the parent works in — its project as well as its folder — so it
/// still gets its own worktree and its row names the right workspace instead of
/// reading as "the home".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_without_a_project_inherits_its_parents_project() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;

    // The bot's conversation is a chat of that project: created in it, then
    // named as the bot's conversation (the pair `attach_conversation` keeps).
    let chat_id = "ada-chat".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in the project");
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");
    let parent = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(parent.space_id.as_deref(), Some("pond-space"));
    assert_eq!(parent.cwd.as_deref(), Some(project_path.as_str()));

    // No `project` named: the child inherits the parent's project, exactly as
    // it inherits its folder.
    let spawned = rig.spawn("ada", "fix the parser").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig.core.workspace.chat(&child).unwrap().expect("the child chat");
    assert_eq!(
        row.space_id.as_deref(),
        Some("pond-space"),
        "a child with no project inherits its parent's project"
    );
    assert_eq!(row.cwd.as_deref(), Some(project_path.as_str()));
    // ... and the row says where it ran, rather than "the home".
    assert_eq!(spawned["workspace"]["spaceId"], "pond-space");
    assert_eq!(spawned["workspace"]["name"], "pond");
    // A non-git project has no worktree to make; the folder is the point.
    assert_eq!(spawned["workspace"]["path"], project_path.as_str());

    // A named project still wins over the inherited one.
    let other = dir.path().join("site");
    std::fs::create_dir_all(&other).unwrap();
    rig.space("site-space", "site", &other.to_string_lossy()).await;
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "site" }),
    )
    .await
    .expect("link");
    let chosen = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "style it", "project": "site" }),
        )
        .await
        .expect("spawn in the named project");
    assert_eq!(chosen["workspace"]["spaceId"], "site-space");

    rig.core.shutdown().await;
}

/// The bot's binding, as its row carries it (`Bot.backend`): what a thread
/// inherits when the spawn names no model entry.
fn backend(rig: &Rig, bot_id: &str) -> zeron_proto::BotBinding {
    rig.core
        .workspace
        .bot(bot_id)
        .unwrap()
        .expect("the bot's row")
        .backend
}

impl Rig {
    /// Register a model entry as the app does (`SetModelRegistryEntry`):
    /// `bot_id` absent is a shared preset every bot may name.
    async fn register(
        &self,
        label: &str,
        bot_id: Option<&str>,
        model: Option<&str>,
        reasoning: Option<ReasoningLevel>,
    ) -> serde_json::Value {
        self.rpc(
            methods::SET_MODEL_REGISTRY_ENTRY,
            json!({ "entry": {
                "label": label,
                "botId": bot_id,
                "harness": "mock",
                "model": model,
                "reasoning": reasoning,
            } }),
        )
        .await
        .expect("setModelRegistryEntry")
    }

    async fn spawn_on(
        &self,
        bot_id: &str,
        brief: &str,
        model: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief, "model": model }),
        )
        .await
    }

    /// A spawn naming no model entry at all: what a bot asks for when it wants
    /// a thread and leaves the model to the arrangement (issue #78).
    async fn spawn_plain(
        &self,
        bot_id: &str,
        brief: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief }),
        )
        .await
    }
}

/// A registered entry is what the thread runs, and the bot's binding is not
/// touched: the bot keeps answering its own conversation on its own model
/// (issue #33). The entry differs from the binding only in effort here — the
/// mock catalog offers one model — which is enough to say which one the child
/// took, since both are checked against the same catalog.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_runs_the_entry_it_was_started_on() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let before = backend(&rig, "ada");
    assert_eq!(before.reasoning, Some(ReasoningLevel::High));

    // The shared preset every bot may name, registered by the person.
    rig.register("review", None, Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;

    let spawned = rig
        .spawn_on("ada", "read the diff", "review")
        .await
        .expect("a registered entry is a choice");
    assert_eq!(spawned["label"], "review");
    assert_eq!(spawned["model"], "mock-1");
    assert_eq!(spawned["reasoning"], "minimal");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig.core.workspace.chat(&child).unwrap().expect("the child chat");
    let config = row.config.expect("a config");
    assert_eq!(config.harness, HarnessId::Mock);
    assert_eq!(config.model.as_deref(), Some("mock-1"));
    assert_eq!(
        config.reasoning,
        Some(ReasoningLevel::Minimal),
        "the entry's effort, not the bot's"
    );

    // The bot's own binding is where it was: a thread's model is the thread's.
    assert_eq!(backend(&rig, "ada"), before);

    // It runs, on the child's config.
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("read the diff") == 1
    })
    .await;
    rig.core.shutdown().await;
}

/// A spawn naming something the registry does not hold is refused by name: the
/// choice set is closed, and an unregistered word is never read as a model id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unregistered_entry_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.register("review", None, Some("mock-1"), None).await;

    let error = rig
        .spawn_on("ada", "read the diff", "implementation")
        .await
        .expect_err("an unregistered label is refused");
    assert!(error.contains("implementation"), "{error}");
    // Nothing started: no thread row, and no run.
    assert!(rig.threads(&chat_id).await.is_empty(), "{:?}", rig.threads(&chat_id).await);
    assert_eq!(rig.ran_containing("read the diff"), 0);

    // A prefix that fits one entry names it; one that fits none is refused the
    // same way, and a model id is not a label.
    let entry = rig.register("review", None, Some("mock-1"), None).await;
    let id = entry["id"].as_str().unwrap().to_string();
    let prefix = &id[..8];
    rig.spawn_on("ada", "by id prefix", prefix)
        .await
        .expect("a unique id prefix names the entry");
    let error = rig
        .spawn_on("ada", "by model id", "mock-1")
        .await
        .expect_err("a model id is not a label");
    assert!(error.contains("mock-1"), "{error}");

    rig.core.shutdown().await;
}

/// An entry naming a model this device's harness does not offer is refused
/// rather than substituted — the entry was checked when it was written, and
/// checked again when a spawn names it, because catalogs change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_whose_model_left_the_catalog_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // Where this engine keeps its registry: found through a live one, then
    // written behind the RPC's back — as a registry file from an older catalog
    // would be — and read again by the next boot.
    let path = {
        let rig = Rig::new(dir.path());
        let path = rig
            .core
            .doc_host
            .model_registry()
            .expect("a registry")
            .path()
            .to_path_buf();
        rig.core.shutdown().await;
        path
    };
    std::fs::write(
        &path,
        json!({ "entries": [{
            "id": "gone", "label": "review",
            "harness": "mock", "model": "mock-9",
            "createdAt": "2026-01-01T00:00:00Z",
        }] })
        .to_string(),
    )
    .unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let error = rig
        .spawn_on("ada", "read the diff", "review")
        .await
        .expect_err("a model the harness no longer offers is refused");
    assert!(error.contains("mock-9"), "{error}");
    assert!(rig.threads(&chat_id).await.is_empty());

    // The same refusal when it is written: registration is the same check.
    let error = rig
        .rpc(
            methods::SET_MODEL_REGISTRY_ENTRY,
            json!({ "entry": { "label": "deploy", "harness": "mock", "model": "mock-9" } }),
        )
        .await
        .expect_err("registration checks the catalog");
    assert!(error.contains("mock-9"), "{error}");

    rig.core.shutdown().await;
}

/// Scope: a bot names the shared presets and its own entries, never another
/// bot's — and an agent registers only for itself or for everyone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_registered_for_another_bot_is_not_this_bot_s() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada = rig.bot("ada").await;
    rig.bot("bo").await;
    // Bo's own arrangement, written by the person.
    rig.register("review", Some("bo"), Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;

    let error = rig
        .spawn_on("ada", "read the diff", "review")
        .await
        .expect_err("bo's entry is not ada's to name");
    assert!(error.contains("review"), "{error}");
    assert!(rig.threads(&ada).await.is_empty());

    // Ada's own "review" wins over the shared one with that label, and Bo's is
    // untouched: a per-bot entry is an arrangement, not a rename.
    rig.register("review", None, Some("mock-1"), Some(ReasoningLevel::High))
        .await;
    rig.register("review", Some("ada"), Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    let spawned = rig
        .spawn_on("ada", "read the diff", "review")
        .await
        .expect("ada's own entry");
    assert_eq!(spawned["reasoning"], "minimal");

    // An agent may register for itself and for everyone, never for another bot.
    let as_ada = |params: serde_json::Value| {
        rig.as_agent(&ada, methods::SET_MODEL_REGISTRY_ENTRY, json!({ "entry": params }))
    };
    as_ada(json!({ "label": "mine", "harness": "mock" }))
        .await
        .expect("an agent registers for its own bot");
    as_ada(json!({ "label": "ours", "harness": "mock" }))
        .await
        .expect("an agent registers a shared preset");
    let error = as_ada(json!({ "label": "bo's", "harness": "mock", "botId": "bo" }))
        .await
        .expect_err("an agent does not arrange another bot");
    assert!(error.contains("bo"), "{error}");

    rig.core.shutdown().await;
}

/// An agent cannot take over another bot's entry by naming its id: a write is
/// scoped by the stored row's owner, not only by the `botId` parameter. Without
/// this, naming Bo's id with no scope would rewrite his entry in place and make
/// it shared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_cannot_be_rewritten_by_its_id_from_another_scope() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada = rig.bot("ada").await;
    rig.bot("bo").await;
    let bo = rig
        .register("review", Some("bo"), Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    let bo_id = bo["id"].as_str().unwrap().to_string();

    let error = rig
        .as_agent(
            &ada,
            methods::SET_MODEL_REGISTRY_ENTRY,
            json!({ "entry": {
                "id": bo_id,
                "label": "hijacked",
                "harness": "mock",
                "model": "mock-1",
            } }),
        )
        .await
        .expect_err("an agent does not rewrite another bot's entry");
    assert!(error.contains("bo"), "{error}");

    // Bo's entry is untouched: same id, same scope, same label.
    let listed = rig
        .rpc(methods::LIST_MODEL_REGISTRY, json!({}))
        .await
        .expect("listModelRegistry");
    let entries = listed["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["id"], bo_id);
    assert_eq!(entries[0]["botId"], "bo");
    assert_eq!(entries[0]["label"], "review");

    // And Bo still runs on it.
    rig.spawn_on("bo", "read the diff", "review")
        .await
        .expect("bo's own entry");

    rig.core.shutdown().await;
}

/// A label that would be shortened is refused rather than stored under a
/// different name a later spawn could not find.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_over_long_label_is_refused_not_shortened() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let long = "x".repeat(70);
    let error = rig
        .rpc(
            methods::SET_MODEL_REGISTRY_ENTRY,
            json!({ "entry": { "label": long, "harness": "mock" } }),
        )
        .await
        .expect_err("a label longer than the stored form is refused");
    assert!(error.contains("at most"), "{error}");
    let listed = rig
        .rpc(methods::LIST_MODEL_REGISTRY, json!({}))
        .await
        .expect("listModelRegistry");
    assert_eq!(listed["entries"].as_array().map(Vec::len), Some(0));
    rig.core.shutdown().await;
}

/// Issue #78: an unnamed spawn runs the scope's **default** entry when one is
/// registered — the bot's own default first, then the shared one — and the
/// bot's own binding when none is, which is the inheritance #33 left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unnamed_spawn_runs_the_default_entry() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    // No default configured: the bot's binding answers, as it always did.
    let inherited = rig
        .spawn_plain("ada", "inherit it")
        .await
        .expect("a thread on the bot's binding");
    assert!(inherited["label"].is_null(), "{inherited}");
    assert_eq!(inherited["reasoning"], "high");

    // A shared default is what an unnamed spawn of any bot falls back to. Its
    // label is stored in one spelling, however the person typed it.
    let shared = rig
        .register(" Default ", None, Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    assert_eq!(shared["label"], "default");
    let spawned = rig
        .spawn_plain("ada", "read the diff")
        .await
        .expect("the default answers an unnamed spawn");
    assert_eq!(spawned["label"], "default");
    assert_eq!(spawned["modelEntryId"], shared["id"]);
    assert_eq!(spawned["reasoning"], "minimal");
    assert!(spawned["modelRequested"].is_null(), "{spawned}");

    // Ada's own default wins over the shared one — for Ada.
    let own = rig
        .register("Default", Some("ada"), Some("mock-1"), Some(ReasoningLevel::High))
        .await;
    let spawned = rig
        .spawn_plain("ada", "review the diff")
        .await
        .expect("ada's own default");
    assert_eq!(spawned["modelEntryId"], own["id"]);
    assert_eq!(spawned["reasoning"], "high");
    // The bot's own binding is untouched: a default is a thread's model.
    assert_eq!(backend(&rig, "ada").reasoning, Some(ReasoningLevel::High));
    rig.core.shutdown().await;
}

/// Issue #78: a purpose label that resolves still wins over the default, and a
/// label nothing answers takes the default while the row records what was
/// asked — the substitution is visible, not silent. The other door into a
/// thread (`StartTask`) resolves the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_purpose_wins_and_an_unknown_label_falls_back_to_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let default = rig
        .register("default", None, Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    rig.register("review", None, Some("mock-1"), Some(ReasoningLevel::High))
        .await;

    let purpose = rig
        .spawn_on("ada", "review it", "review")
        .await
        .expect("a purpose that resolves");
    assert_eq!(purpose["label"], "review");
    assert_eq!(purpose["reasoning"], "high");
    assert!(purpose["modelRequested"].is_null(), "{purpose}");

    let fallback = rig
        .spawn_on("ada", "build it", "implementation")
        .await
        .expect("the default answers a label nothing holds");
    assert_eq!(fallback["label"], "default");
    assert_eq!(fallback["modelEntryId"], default["id"]);
    assert_eq!(fallback["modelRequested"], "implementation");

    // A task's thread is an ordinary thread: it takes the default too.
    let task = rig
        .rpc(
            methods::START_TASK,
            json!({ "botId": "ada", "title": "Group the work", "brief": "group it" }),
        )
        .await
        .expect("a task");
    assert_eq!(task["thread"]["label"], "default");
    assert_eq!(task["thread"]["modelEntryId"], default["id"]);

    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("build it") == 1
    })
    .await;
    rig.core.shutdown().await;
}

/// Issue #78: without a default, an unmatched label is still refused by name —
/// and a default that *is* configured never answers a name that belongs to
/// another bot, because that refusal says what to do instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_answers_unknown_labels_but_not_another_bot_s_entry() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada = rig.bot("ada").await;
    rig.bot("bo").await;
    rig.register("review", None, Some("mock-1"), None).await;

    let error = rig
        .spawn_on("ada", "build it", "implementation")
        .await
        .expect_err("no default is configured, so the label is refused");
    assert!(error.contains("implementation"), "{error}");
    // The refusal keeps the registry's words: what it does hold, so the caller
    // learns what to name instead.
    assert!(error.contains("the ones here are review"), "{error}");
    assert!(rig.threads(&ada).await.is_empty());

    rig.register("default", None, Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    rig.register("deploy", Some("bo"), Some("mock-1"), None).await;
    let error = rig
        .spawn_on("ada", "ship it", "deploy")
        .await
        .expect_err("bo's entry is not ada's, default or not");
    assert!(error.contains("bo"), "{error}");

    // The default still answers a label nobody holds.
    let spawned = rig
        .spawn_on("ada", "ship it properly", "implementation")
        .await
        .expect("the default answers");
    assert_eq!(spawned["label"], "default");
    rig.core.shutdown().await;
}

/// Issue #78: `default` is an ordinary entry on the IPC, not a special call —
/// registered under one spelling however it is typed, retuned in place by
/// listing and registering again, and deleted like any other, after which the
/// spawns it answered are the ones #33 left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_is_registered_listed_and_deleted_like_any_entry() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let first = rig
        .register("  DeFaUlt  ", None, Some("mock-1"), Some(ReasoningLevel::Minimal))
        .await;
    assert_eq!(first["label"], "default");
    assert_eq!(
        rig.rpc(methods::LIST_MODEL_REGISTRY, json!({}))
            .await
            .expect("listModelRegistry")["entries"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // The same label in the same scope retunes the entry it already is.
    let retuned = rig
        .register("default", None, Some("mock-1"), Some(ReasoningLevel::High))
        .await;
    assert_eq!(retuned["id"], first["id"]);
    let listed = rig
        .rpc(methods::LIST_MODEL_REGISTRY, json!({}))
        .await
        .expect("listModelRegistry");
    let entries = listed["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["reasoning"], "high");

    // Deleting it leaves the registry empty, and an unnamed spawn back on the
    // bot's binding.
    rig.rpc(
        methods::DELETE_MODEL_REGISTRY_ENTRY,
        json!({ "entry": "default" }),
    )
    .await
    .expect("deleteModelRegistryEntry");
    assert_eq!(
        rig.rpc(methods::LIST_MODEL_REGISTRY, json!({}))
            .await
            .expect("listModelRegistry")["entries"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    let inherited = rig
        .spawn_plain("ada", "inherit it again")
        .await
        .expect("the bot's binding answers again");
    assert!(inherited["label"].is_null(), "{inherited}");
    rig.core.shutdown().await;
}
