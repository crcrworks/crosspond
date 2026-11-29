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
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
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

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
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
