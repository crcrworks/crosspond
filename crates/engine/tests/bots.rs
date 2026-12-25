//! Bots, end to end: the row, the home directory, the prompt its turns start
//! with, and what survives a restart.
//!
//! These run against a real `EngineCore` (Loro/SQLite registry, doc host,
//! sessions engine) over the in-memory IPC transport, so every assertion goes
//! through the same code a client's call would.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, BotBinding, ChatConfig, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest,
    SandboxLevel, SteeringMode,
};
use zeron_rpc::{RpcService, methods};

/// Records every prompt it is asked to run, and answers at once.
struct Recorder {
    id: HarnessId,
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
    /// When armed, a run pends on this `Notify` before emitting anything, so
    /// a test can hold a turn in flight and release it when it chooses.
    gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

#[async_trait]
impl Harness for Recorder {
    fn id(&self) -> HarnessId {
        self.id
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
        Ok(vec![
            Model {
                kind: Default::default(),
                default: true,
                id: "mock-1".into(),
                label: "Mock 1".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
                options: vec![],
            },
            Model {
                kind: Default::default(),
                default: false,
                id: "mock-narrow".into(),
                label: "Mock narrow".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal],
                options: vec![],
            },
        ])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        self.requests.lock().unwrap().push(request);
        let gate = self.gate.lock().unwrap().clone();
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "noted".into(),
            }),
            Ok(AgentEvent::Usage {
                input_tokens: 1_000,
                output_tokens: 200,
                model: Some("claude-sonnet-4-5".into()),
                cached_input_tokens: Some(4_000),
                cache_creation_tokens: Some(500),
                reported_cost_usd: None,
                cumulative: false,
                counter_id: None,
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-session".into()),
            }),
        ];
        let gated = futures::stream::once(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            futures::stream::iter(events)
        })
        .flatten();
        Ok(gated.boxed())
    }
}

/// A steerable provider runtime that stays alive between turns, so later sends
/// arrive through the steering mailbox (the engine's warm dispatch). Each
/// record is `(prompt, arrived through the mailbox)`.
struct WarmBot(Arc<Mutex<Vec<(String, bool)>>>);

#[async_trait]
impl Harness for WarmBot {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Warm bot"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![Model {
            kind: Default::default(),
            default: true,
            id: "mock-1".into(),
            label: "Mock 1".into(),
            provider: None,
            description: None,
            reasoning_levels: vec![],
            options: vec![],
        }])
    }
    async fn run(
        &self,
        request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.0.lock().unwrap().push((request.prompt.clone(), false));
        let first = vec![
            Ok(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock-1".into(),
                tools: vec![],
                cwd: request.cwd.clone(),
                session_id: "warm-bot-session".into(),
                assistant_message_id: "warm-bot-first".into(),
            }),
            Ok(AgentEvent::TextDelta {
                text: "first answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("warm-bot-session".into()),
            }),
        ];
        let seen = self.0.clone();
        let later = futures::stream::unfold(controls.steering, move |mut steering| {
            let seen = seen.clone();
            async move {
                let message = steering.recv().await?;
                seen.lock().unwrap().push((message.prompt, true));
                let events = vec![
                    Ok(AgentEvent::Steered {
                        assistant_message_id: None,
                        next_assistant_message_id: Some("warm-bot-later".into()),
                    }),
                    Ok(AgentEvent::TextDelta {
                        text: "later answer".into(),
                    }),
                    Ok(AgentEvent::Done {
                        status: DoneStatus::Completed,
                        result: None,
                        error: None,
                        session_id: Some("warm-bot-session".into()),
                    }),
                ];
                Some((futures::stream::iter(events), steering))
            }
        })
        .flatten();
        Ok(futures::stream::iter(first).chain(later).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
    codex_prompts: Arc<Mutex<Vec<String>>>,
    /// The mock recorder's hold gate (see `Recorder::gate`).
    mock_gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    data_dir: std::path::PathBuf,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        Self::assemble(dir, None)
    }

    /// Assemble against `dir`; `previous` re-registers a recorder that already
    /// collected prompts (a restart sees the same tree).
    fn assemble(dir: &std::path::Path, previous: Option<&Rig>) -> Self {
        let prompts = previous
            .map(|rig| rig.prompts.clone())
            .unwrap_or_default();
        let requests = previous
            .map(|rig| rig.requests.clone())
            .unwrap_or_default();
        let codex_prompts = previous
            .map(|rig| rig.codex_prompts.clone())
            .unwrap_or_default();
        let mock_gate = Arc::new(Mutex::new(None));
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            id: HarnessId::Mock,
            prompts: prompts.clone(),
            requests: requests.clone(),
            gate: mock_gate.clone(),
        }));
        registry.register(Arc::new(Recorder {
            id: HarnessId::Codex,
            prompts: codex_prompts.clone(),
            requests: requests.clone(),
            gate: Arc::new(Mutex::new(None)),
        }));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        Self {
            core,
            prompts,
            requests,
            codex_prompts,
            mock_gate,
            data_dir: dir.to_path_buf(),
        }
    }

    async fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    fn binding() -> serde_json::Value {
        json!({ "harness": "mock", "model": "mock-1", "reasoning": "high" })
    }

    /// Create a bot with instructions and its conversation, in the order the
    /// IPC docs describe: the bot (and the id of its conversation) first, the
    /// chat row afterwards — so the chat has to pick up the marker itself.
    async fn bot_with_instructions(&self, id: &str, instructions: &str) -> String {
        let chat_id = format!("{id}-chat");
        let bot = self
            .rpc(
                methods::CREATE_BOT,
                json!({
                    "botId": id,
                    "name": "Ada",
                    "backend": Self::binding(),
                    "conversationChatId": chat_id,
                }),
            )
            .await
            .expect("createBot");
        assert_eq!(bot["conversationChatId"], json!(chat_id));
        self.rpc(
            methods::SET_BOT_INSTRUCTIONS,
            json!({ "botId": id, "text": instructions }),
        )
        .await
        .expect("setBotInstructions");
        // The conversation chat row: a client creates chats through Mutate;
        // here the bot's own row is what marks it.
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
            .rename_chat(&chat_id, "Ada")
            .expect("pre-title so no title run starts");
        // Nothing else runs here: a chat made after its bot must already be
        // the bot's conversation, with the bot's binding, on its own.
        let row = self.core.workspace.chat(&chat_id).unwrap().unwrap();
        assert_eq!(row.bot_id.as_deref(), Some(id), "createChat marks the bot's chat");
        assert_eq!(
            row.config.as_ref().and_then(|config| config.model.as_deref()),
            Some("mock-1"),
            "createChat applies the bot's binding"
        );
        chat_id
    }

    async fn send(&self, chat_id: &str, text: &str) {
        self.rpc(
            methods::QUEUE_MESSAGE,
            json!({ "chatId": chat_id, "text": text }),
        )
        .await
        .expect("queueMessage");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let idle = self
                .core
                .sessions
                .session_status(chat_id)
                .is_some_and(|row| row.status == zeron_proto::SessionStatus::Idle);
            let ran = self
                .prompts
                .lock()
                .unwrap()
                .iter()
                .chain(self.codex_prompts.lock().unwrap().iter())
                .any(|prompt| prompt.ends_with(text));
            if idle && ran {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the bot's turn never ran for {chat_id}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Hold the mock harness's next turn until `release_hold` is called.
    fn arm_hold(&self) {
        *self.mock_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Notify::new()));
    }

    fn release_hold(&self) {
        if let Some(gate) = self.mock_gate.lock().unwrap().as_ref() {
            gate.notify_one();
        }
    }

    fn last_prompt(&self) -> String {
        self.prompts.lock().unwrap().last().cloned().unwrap_or_default()
    }

    fn last_codex_prompt(&self) -> String {
        self.codex_prompts
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    /// The request the last turn actually ran with (what the harness saw).
    fn last_run(&self) -> RunRequest {
        self.requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a run")
    }

    /// A bot whose binding pins no model — what the shared bot default is for
    /// (issue #85) — with its conversation, as a client makes one.
    async fn unpinned_bot(&self, id: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": "Ada",
                "backend": { "harness": "mock" },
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
            .rename_chat(&chat_id, "Ada")
            .expect("pre-title so no title run starts");
        let row = self.core.workspace.chat(&chat_id).unwrap().unwrap();
        assert_eq!(row.bot_id.as_deref(), Some(id));
        assert_eq!(
            row.config.as_ref().and_then(|config| config.model.as_deref()),
            None,
            "an unpinned bot's conversation pins no model"
        );
        chat_id
    }

    /// The same call as an agent running in `chat` (what a bot's own MCP
    /// server does).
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

    /// One more chat of `bot`, as the app's `+` makes it (issue #180).
    async fn new_chat(&self, bot_id: &str) -> String {
        let created = self
            .rpc(methods::NEW_BOT_CHAT, json!({ "botId": bot_id }))
            .await
            .expect("newBotChat");
        created["chatId"]
            .as_str()
            .expect("the new chat's id")
            .to_string()
    }

    /// A bot with its conversation, as a client makes one (no instructions).
    async fn bot_chat(&self, id: &str, name: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": name,
                "backend": Self::binding(),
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
            .rename_chat(&chat_id, name)
            .expect("pre-title so no title run starts");
        chat_id
    }

    /// The transcript a chat holds, as the client reads it.
    fn entries(&self, chat_id: &str) -> Vec<zeron_doc::SessionMessageEntry> {
        self.core
            .doc_host
            .open(chat_id)
            .expect("open chat")
            .doc()
            .read_entries()
            .unwrap_or_default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_replies_in_its_conversation_with_its_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig
        .bot_with_instructions("ada", "Answer in one sentence, and always name the pond.")
        .await;
    rig.send(&chat, "what are you working on?").await;

    let prompt = rig.last_prompt();
    assert!(
        prompt.starts_with("You are Ada, a Crosspond bot."),
        "identity section missing: {prompt}"
    );
    assert!(prompt.contains("Answer in one sentence, and always name the pond."));
    assert!(prompt.contains("## Memory"));
    assert!(prompt.contains("private scratchpad"));
    // The built-in voice rides every bot's main conversation (ADR 0014), and
    // sits under its own instructions rather than replacing them.
    assert!(prompt.contains("## Your voice"), "{prompt}");
    assert!(
        prompt.find("## Your voice").unwrap() < prompt.find("## Your instructions").unwrap(),
        "{prompt}"
    );
    assert!(prompt.ends_with("what are you working on?"));

    // The chat is the bot's conversation, and it runs the bot's binding.
    let row = rig.core.workspace.chat(&chat).unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    let config = row.config.expect("the conversation has a config");
    assert_eq!(config.harness, HarnessId::Mock);
    assert_eq!(config.model.as_deref(), Some("mock-1"));
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));

    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_registry_home_files_and_conversation_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let first = Rig::new(dir.path());
    let chat = first.bot_with_instructions("ada", "Be terse.").await;
    first.send(&chat, "first turn").await;

    first.core.shutdown().await;
    drop(first);

    // A fresh engine over the same data dir: the row, the home, the
    // conversation and its transcript are what the last process left.
    let second = Rig::assemble(dir.path(), None);
    // (`WatchBots` is a stream; ask the service directly so the test can read
    // its first frame without waiting for a stream to end.)
    let zeron_rpc::RpcReply::Stream(mut bots) = second
        .core
        .rpc_service()
        .handle(methods::WATCH_BOTS, json!({}))
        .await
        .expect("watchBots")
    else {
        panic!("WatchBots is a stream");
    };
    let first = bots.next().await.expect("a first frame");
    let frame: Vec<serde_json::Value> = serde_json::from_value(first).unwrap();
    // The settings bot the engine seeds into a profile with no bots (#39) is
    // here too; this test is about the bot the person made.
    assert!(
        frame.iter().any(|bot| bot["id"] == json!("settings")),
        "{frame:?}"
    );
    assert!(frame.iter().any(|bot| bot["id"] == json!("ada")), "{frame:?}");

    let listed = second.core.workspace.read_bots().unwrap();
    let ada = listed
        .iter()
        .find(|bot| bot.id == "ada")
        .expect("the bot the person made survived");
    assert_eq!(ada.name, "Ada");
    assert_eq!(ada.conversation_chat_id.as_deref(), Some(chat.as_str()));
    assert_eq!(ada.backend.harness, HarnessId::Mock);
    let home = ada.home.clone().expect("the home is on the row");
    let instructions = std::fs::read_to_string(std::path::Path::new(&home).join("BOTS.md")).unwrap();
    assert_eq!(instructions, "Be terse.");

    let reopened = second
        .rpc(methods::OPEN_BOT_CONVERSATION, json!({ "botId": "ada" }))
        .await
        .unwrap();
    assert_eq!(reopened["chatId"], json!(chat));
    assert_eq!(reopened["created"], json!(false));

    let entries = second
        .core
        .doc_host
        .open(&chat)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap();
    // (The assistant reply may still be waiting on the 120 ms doc fold; the
    // user's message is written before its turn starts and must be there.)
    assert!(
        entries.iter().any(|entry| entry.role
            == zeron_doc::MessageRole::User
            && entry.parts.iter().any(|part| matches!(
                part,
                zeron_doc::MessagePart::Text { text, .. } if text == "first turn"
            ))),
        "the transcript survived: {entries:?}"
    );

    second.send(&chat, "second turn").await;
    let prompts = second.prompts.lock().unwrap();
    // One turn in the second process (the settings bot is idle: seeding makes
    // its row and conversation, not a turn).
    assert_eq!(prompts.len(), 1, "one turn in the second process: {prompts:?}");
    assert!(prompts.last().unwrap().contains("Be terse."));
    drop(prompts);
    second.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_s_run_before_its_row_claims_the_home_without_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    let home = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .unwrap()
        .cwd
        .expect("the conversation's home");
    // No row for this one: the run's claim is what creates it (the command
    // plane outruns `createChat`). It works in the bot's home like its parent.
    let unclaimed = "ada-thread-chat";
    rig.core.workspace.claim_chat(unclaimed, Some(&home)).unwrap();
    let row = rig.core.workspace.chat(unclaimed).unwrap().expect("claimed");
    assert_eq!(row.cwd.as_deref(), Some(home.as_str()));
    assert_eq!(row.space_id, None, "a home is nobody's project");
    assert!(
        rig.core.workspace.read_spaces().unwrap().is_empty(),
        "claiming a home minted a space: {:?}",
        rig.core.workspace.read_spaces().unwrap()
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_conversation_works_in_the_bot_home() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    // The row names the home, home-relative (the creating device cannot know
    // the host's home; the host resolves it when the run spawns) — and not a
    // scratch folder.
    let row = rig.core.workspace.chat(&chat).unwrap().unwrap();
    let cwd = row.cwd.clone().expect("the conversation has a cwd");
    assert!(
        zeron_proto::projectless::is_in_bot_home(&cwd),
        "the bot's conversation is named in its home: {cwd}"
    );
    assert!(!zeron_proto::projectless::is_scratch_cwd(&cwd), "{cwd}");

    rig.send(&chat, "where do you keep things?").await;
    // ... and the turn actually ran there: the harness is spawned with the
    // resolved home, and the home is made on the way.
    let request = rig.requests.lock().unwrap().last().cloned().expect("a run");
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    let home = bot.home.clone().expect("the home is on the row");
    assert_eq!(request.cwd, home, "the turn runs in the bot's home");
    assert!(
        std::path::Path::new(&request.cwd).is_dir(),
        "the home exists by the time the run spawns: {}",
        request.cwd
    );
    assert!(
        std::path::Path::new(&request.cwd)
            .join("MEMORY.md")
            .is_file()
    );
    // No scratch folder was made for it.
    let scratch = dir.path().join("scratch");
    let scratch_entries: Vec<_> = std::fs::read_dir(&scratch)
        .map(|entries| entries.filter_map(Result::ok).collect())
        .unwrap_or_default();
    assert!(
        scratch_entries.is_empty(),
        "no scratch for a bot: {scratch_entries:?}"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_made_before_its_bot_row_is_moved_into_the_home() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = "ada-chat";
    // The chat first (an ordinary projectless one), the bot row afterwards:
    // the pair is repaired when the row lands.
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    rig.core.workspace.rename_chat(chat_id, "Ada").unwrap();
    let before = rig.core.workspace.chat(chat_id).unwrap().unwrap();
    assert!(zeron_proto::projectless::is_scratch_cwd(
        before.cwd.as_deref().unwrap_or_default()
    ));

    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": Rig::binding(),
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");
    let after = rig.core.workspace.chat(chat_id).unwrap().unwrap();
    assert_eq!(after.bot_id.as_deref(), Some("ada"));
    assert!(zeron_proto::projectless::is_in_bot_home(
        after.cwd.as_deref().unwrap_or_default()
    ));

    rig.send(chat_id, "hello").await;
    let request = rig.requests.lock().unwrap().last().cloned().expect("a run");
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(request.cwd, bot.home.clone().unwrap());
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_memory_outside_the_engine_reaches_the_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    rig.send(&chat, "remember the pond").await;
    assert!(!rig.last_prompt().contains("the pond is at 51.5N"));

    // Edited with any editor, not through the engine.
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    let memory = std::path::Path::new(bot.home.as_deref().unwrap()).join("MEMORY.md");
    std::fs::write(&memory, "# Memory\n\nThe pond is at 51.5N.\n").unwrap();

    rig.send(&chat, "where is the pond").await;
    let prompt = rig.last_prompt();
    assert!(
        prompt.contains("The pond is at 51.5N."),
        "the edited memory never reached the turn: {prompt}"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backend_that_does_not_offer_a_model_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::CREATE_BOT,
        json!({ "botId": "ada", "name": "Ada", "backend": Rig::binding() }),
    )
    .await
    .unwrap();

    let refused = rig
        .rpc(
            methods::SET_BOT_BINDING,
            json!({
                "botId": "ada",
                "backend": { "harness": "mock", "model": "gpt-imaginary" },
            }),
        )
        .await
        .expect_err("an undeclared model is refused");
    assert!(refused.contains("gpt-imaginary"), "{refused}");
    assert!(refused.contains("does not offer"), "{refused}");

    // An effort level the chosen model does not list is refused too, and the
    // row keeps the binding it had (nothing was swapped or guessed).
    let refused = rig
        .rpc(
            methods::SET_BOT_BINDING,
            json!({
                "botId": "ada",
                "backend": {
                    "harness": "mock",
                    "model": "mock-narrow",
                    "reasoning": "high",
                },
            }),
        )
        .await
        .expect_err("an undeclared effort level is refused");
    assert!(refused.contains("High"), "{refused}");
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.backend.model.as_deref(), Some("mock-1"));
    assert_eq!(bot.backend.reasoning, Some(ReasoningLevel::High));

    // What the backend does declare is accepted.
    let updated = rig
        .rpc(
            methods::SET_BOT_BINDING,
            json!({
                "botId": "ada",
                "backend": {
                    "harness": "mock",
                    "model": "mock-narrow",
                    "reasoning": "minimal",
                },
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["backend"]["model"], json!("mock-narrow"));
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workers_prompt_keeps_the_knowledge_and_drops_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Never use bullet points.").await;
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    let home = std::path::Path::new(bot.home.as_deref().unwrap());
    std::fs::write(home.join("MEMORY.md"), "# Memory\n\nThe repo lives in ~/dev/pond.\n").unwrap();

    // A thread the bot spawned: a child chat carrying the bot's id.
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "ada-worker",
            "deviceId": rig.core.device_id,
            "parentChatId": chat,
            "childKind": "subagent",
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .unwrap();
    rig.core
        .workspace
        .set_chat_bot("ada-worker", "ada")
        .unwrap();
    rig.core.workspace.rename_chat("ada-worker", "Worker").unwrap();

    rig.send("ada-worker", "do the thing").await;
    let prompt = rig.last_prompt();
    assert!(prompt.contains("The repo lives in ~/dev/pond."), "{prompt}");
    assert!(
        !prompt.contains("Never use bullet points."),
        "the bot's coordination rules leaked into a worker: {prompt}"
    );
    assert!(
        !prompt.contains("## Your voice"),
        "the person-facing voice leaked into a worker: {prompt}"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_prompt_is_sent_once_not_again_on_a_resumed_session() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Always name the pond.").await;

    rig.send(&chat, "first").await;
    let first = rig.last_prompt();
    assert!(first.contains("You are Ada, a Crosspond bot."), "{first}");
    assert!(first.contains("Always name the pond."), "{first}");
    assert!(first.ends_with("first"), "{first}");

    // The recorder answered with a session id, so the second turn resumes it:
    // the prompt is already in that session's history and must not be paid for
    // again (issue #509).
    rig.send(&chat, "second").await;
    assert!(
        rig.last_run().resume.is_some(),
        "the second turn did not resume the first session"
    );
    assert_eq!(rig.last_prompt(), "second");

    // A changed prompt is not in the session yet: the next resumed turn gets
    // it, so editing memory or instructions still reaches a live conversation.
    rig.rpc(
        methods::SET_BOT_INSTRUCTIONS,
        json!({ "botId": "ada", "text": "Always name the pond and the river." }),
    )
    .await
    .expect("setBotInstructions");
    rig.send(&chat, "third").await;
    let third = rig.last_prompt();
    assert!(third.contains("You are Ada, a Crosspond bot."), "{third}");
    assert!(third.contains("Always name the pond and the river."), "{third}");
    assert!(third.ends_with("third"), "{third}");
    rig.core.shutdown().await;
}

/// A native command's first turn skips the bot prompt (it has to lead), but
/// the next ordinary turn on a warm-steerable runtime must still carry it: the
/// mailbox is past `drive_run`, so warm dispatch has to deliver what the
/// session still owes. Once delivered, later turns do not repeat it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_prompt_owed_after_a_native_command_reaches_a_warm_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(WarmBot(seen.clone())));
    let core = EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None).unwrap();
    core.sessions.set_no_ipc_port();
    let client = zeron_rpc::memory_client(core.rpc_service());
    let chat = "ada-chat";
    client
        .call(
            methods::CREATE_BOT,
            json!({
                "botId": "ada",
                "name": "Ada",
                "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
                "conversationChatId": chat,
            }),
        )
        .await
        .expect("createBot");
    client
        .call(
            methods::SET_BOT_INSTRUCTIONS,
            json!({ "botId": "ada", "text": "Always name the pond." }),
        )
        .await
        .expect("setBotInstructions");
    client
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat,
                "deviceId": core.device_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat");
    core.workspace.rename_chat(chat, "Ada").unwrap();

    let send = |text: &'static str, count: usize| {
        let client = zeron_rpc::memory_client(core.rpc_service());
        let seen = seen.clone();
        let core = &core;
        async move {
            client
                .call(
                    methods::QUEUE_MESSAGE,
                    json!({ "chatId": chat, "text": text }),
                )
                .await
                .expect("queueMessage");
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let idle = core
                    .sessions
                    .session_status(chat)
                    .is_some_and(|row| row.status == zeron_proto::SessionStatus::Idle);
                if seen.lock().unwrap().len() >= count && idle {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the {text:?} turn never settled"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };

    send("/compact", 1).await;
    {
        let log = seen.lock().unwrap();
        assert_eq!(log[0].0, "/compact");
        assert!(!log[0].1, "the first turn is the run, not the mailbox");
    }

    send("hello", 2).await;
    {
        let log = seen.lock().unwrap();
        let second = &log[1];
        assert!(
            second.1,
            "the second turn did not arrive through the mailbox"
        );
        assert!(
            second.0.contains("You are Ada, a Crosspond bot."),
            "the warm-dispatched turn never carried the bot identity: {}",
            second.0
        );
        assert!(
            second.0.contains("Always name the pond."),
            "the warm-dispatched turn never carried the bot instructions: {}",
            second.0
        );
        assert!(second.0.ends_with("hello"), "{}", second.0);
    }

    send("again", 3).await;
    assert_eq!(seen.lock().unwrap()[2].0, "again");
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_edited_while_on_another_provider_reaches_the_resumed_session() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Always name the pond.").await;

    rig.send(&chat, "first").await;
    assert!(rig.last_prompt().contains("Always name the pond."));

    // The edit happens while the chat runs on another provider, whose fresh
    // session is the one that gets the new prompt.
    rig.rpc(
        methods::SET_BOT_INSTRUCTIONS,
        json!({ "botId": "ada", "text": "Always name the pond and the river." }),
    )
    .await
    .expect("setBotInstructions");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "setChatConfig",
            "chatId": chat,
            "config": { "harness": "codex", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("setChatConfig codex");
    rig.send(&chat, "second").await;
    assert!(
        rig.last_codex_prompt().contains("and the river"),
        "{}",
        rig.last_codex_prompt()
    );

    // Switching back resumes the mock session created before the edit. Its
    // prompt is stale, and the other provider's fingerprint must not hide that.
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "setChatConfig",
            "chatId": chat,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("setChatConfig mock");
    rig.send(&chat, "third").await;
    assert!(
        rig.last_run().resume.is_some(),
        "the switch back did not resume the mock session"
    );
    let third = rig.last_prompt();
    assert!(
        third.contains("Always name the pond and the river."),
        "the resumed session never saw the edited prompt: {third}"
    );
    assert!(third.ends_with("third"), "{third}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_without_a_bot_gets_no_bot_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "plain",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .unwrap();
    rig.core.workspace.rename_chat("plain", "Plain").unwrap();
    rig.send("plain", "hello").await;
    assert_eq!(rig.last_prompt(), "hello");
    rig.core.shutdown().await;
}

/// Issue #747 / ADR 0089: a plain session shares the workspace layer with bot
/// chats (a project Space, its folder, checkout/grouping metadata) but never
/// inherits a bot's home, memory or prompt. A projectless plain chat stays in
/// its own scratch folder, not a bot home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_session_keeps_its_workspace_and_never_gets_a_bot_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    // A bot with instructions and memory exists on this device: the plain chat
    // still reads none of it and is never attached to it.
    rig.bot_with_instructions("ada", "Always name the pond.").await;
    let ada = rig.core.workspace.bot("ada").unwrap().unwrap();
    std::fs::write(
        std::path::Path::new(ada.home.as_deref().unwrap()).join("MEMORY.md"),
        "# Memory\n\nThe pond is at 51.5N.\n",
    )
    .unwrap();

    let pond = dir.path().join("pond");
    std::fs::create_dir_all(&pond).unwrap();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace", "spaceId": "pond-space",
            "deviceId": rig.core.device_id, "path": pond.to_string_lossy(),
        }),
    )
    .await
    .expect("createSpace");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat", "chatId": "plain-project", "spaceId": "pond-space",
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in project");
    rig.core.workspace.rename_chat("plain-project", "Plain project").unwrap();

    let row = rig.core.workspace.chat("plain-project").unwrap().unwrap();
    assert!(row.is_plain_session(), "no bot_id: {row:#?}");
    assert_eq!(row.space_id.as_deref(), Some("pond-space"));
    assert_eq!(row.cwd.as_deref(), Some(pond.to_string_lossy().as_ref()));

    rig.send("plain-project", "hello in the project").await;
    assert_eq!(
        rig.last_prompt(),
        "hello in the project",
        "a plain session gets no bot prompt, instructions or memory"
    );
    assert_eq!(
        rig.last_run().cwd,
        pond.to_string_lossy().as_ref(),
        "a plain session works in the shared project folder"
    );

    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat", "chatId": "plain-free", "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat without a project");
    rig.core.workspace.rename_chat("plain-free", "Plain free").unwrap();
    let free = rig.core.workspace.chat("plain-free").unwrap().unwrap();
    assert!(free.is_plain_session());
    assert_eq!(free.space_id, None, "projectless plain session has no Space");
    assert!(
        zeron_proto::projectless::is_scratch_cwd(free.cwd.as_deref().unwrap_or_default()),
        "projectless plain chat gets its own scratch folder: {:?}",
        free.cwd
    );
    assert!(
        !zeron_proto::projectless::is_in_bot_home(free.cwd.as_deref().unwrap_or_default()),
        "a plain chat never lands in a bot home"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bot_surface_renames_archives_and_deletes_without_touching_the_home() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    let before = rig.core.workspace.bot("ada").unwrap().unwrap();

    let renamed = rig
        .rpc(methods::RENAME_BOT, json!({ "botId": "ada", "name": "Ada Lovelace" }))
        .await
        .unwrap();
    assert_eq!(renamed["name"], json!("Ada Lovelace"));

    let archived = rig
        .rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": true }))
        .await
        .unwrap();
    assert!(archived["archivedAt"].is_string());
    assert!(rig.core.workspace.bot("ada").unwrap().unwrap().is_archived());

    let deleted = rig
        .rpc(methods::DELETE_BOT, json!({ "botId": "ada" }))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], json!(true));
    assert!(rig.core.workspace.bot("ada").unwrap().is_none());
    assert!(rig.core.workspace.chat(&chat).unwrap().is_some());
    assert!(std::path::Path::new(before.home.as_deref().unwrap()).exists());
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_bot_steps_aside_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Always name the pond.").await;

    // A turn before archiving records the prompt this chat's session was sent.
    rig.send(&chat, "before archiving").await;
    assert!(rig.last_prompt().contains("Always name the pond."));

    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": true }))
        .await
        .unwrap();
    rig.send(&chat, "while archived").await;
    assert_eq!(
        rig.last_prompt(),
        "while archived",
        "an archived bot takes no part in its conversation's turns"
    );

    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": false }))
        .await
        .unwrap();
    rig.send(&chat, "after unarchiving").await;
    let prompt = rig.last_prompt();
    assert!(
        prompt.starts_with("You are Ada, a Crosspond bot."),
        "an unchanged prompt is still sent to a session that stepped aside: {prompt}"
    );
    assert!(prompt.contains("Always name the pond."));
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_create_still_marks_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let first = rig
        .rpc(
            methods::CREATE_BOT,
            json!({ "botId": "ada", "name": "Ada", "backend": Rig::binding() }),
        )
        .await
        .unwrap();
    assert_eq!(first["conversationChatId"], json!(null));

    // The chat is made, then the create is retried naming it.
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "ada-chat",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .unwrap();
    let retried = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "ada",
                "name": "Ada",
                "backend": Rig::binding(),
                "conversationChatId": "ada-chat",
            }),
        )
        .await
        .unwrap();
    assert_eq!(retried["id"], json!("ada"));
    // The bot's *own* record of its conversation is what makes its turns run as
    // the bot: without it the chat reads as a thread the bot spawned
    // (`MEMORY.md` but no `BOTS.md`) and a reopen mints a second chat.
    assert_eq!(retried["conversationChatId"], json!("ada-chat"));
    let row = rig.core.workspace.chat("ada-chat").unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        row.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat),
        "the chat the row names as its conversation is a user-facing chat"
    );
    assert_eq!(
        row.config.as_ref().and_then(|config| config.model.as_deref()),
        Some("mock-1")
    );
    // A bot has one conversation: reopening names the same chat, not a new one.
    let opened = rig
        .rpc(methods::OPEN_BOT_CONVERSATION, json!({ "botId": "ada" }))
        .await
        .unwrap();
    assert_eq!(opened["chatId"], json!("ada-chat"));
    assert_eq!(opened["created"], json!(false));

    // A retry naming a *different* chat is refused rather than splitting the
    // bot across two conversations.
    let refused = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "ada",
                "name": "Ada",
                "backend": Rig::binding(),
                "conversationChatId": "other-chat",
            }),
        )
        .await;
    assert!(
        refused.as_ref().is_err_and(|error| error.contains("already has the conversation")),
        "a second conversation is refused: {refused:?}"
    );
    rig.core.shutdown().await;
}

/// Issue #180 (review), and issue #425's Phase 3: a bot made without a
/// conversation is a bot with no chat the person reads — opening one is no
/// longer the engine's job, so `OpenBotConversation` refuses by name instead of
/// minting a "main conversation". `NewBotChat` is how a chat is made, and what
/// it makes is a user-facing chat, not a thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_made_without_a_conversation_makes_none_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let made = rig
        .rpc(
            methods::CREATE_BOT,
            json!({ "botId": "ada", "name": "Ada", "backend": Rig::binding() }),
        )
        .await
        .unwrap();
    assert_eq!(made["conversationChatId"], json!(null), "no conversation yet");

    // The retired call makes nothing; it says what to do instead.
    let refused = rig
        .rpc(methods::OPEN_BOT_CONVERSATION, json!({ "botId": "ada" }))
        .await
        .expect_err("a missing conversation is not made on demand");
    assert!(refused.contains("NewBotChat"), "{refused}");
    let chats = rig.core.workspace.read_chats().unwrap();
    assert!(
        chats
            .iter()
            .all(|chat| chat.bot_id.as_deref() != Some("ada")),
        "the refused open made no chat: {chats:?}"
    );

    // A chat the person asks for is the bot's, user-facing, and work starts
    // from it: nothing about that needs a "main conversation".
    let chat_id = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let row = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        row.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat),
        "a chat the person makes is user-facing, not a thread"
    );
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(
        bot.conversation_chat_id, None,
        "making a chat does not revive the main-conversation field"
    );
    assert!(row.is_bot_user_chat(bot.conversation_chat_id.as_deref()));

    let thread = rig
        .as_agent(
            &chat_id,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "look at the pond", "title": "Look at the pond" }),
        )
        .await
        .expect("spawnBotThread from the chat the person made");
    let child = thread["childChatId"].as_str().expect("a child chat");
    let child_row = rig.core.workspace.chat(child).unwrap().unwrap();
    assert_eq!(
        child_row.parent_chat_id.as_deref(),
        Some(chat_id.as_str())
    );
    rig.core.shutdown().await;
}

/// The `+` on a bot row opens at once: `NewBotChat` answers with the row it
/// made, not only its id, so a phone whose registry sync lags can hold that
/// row and open the chat without waiting for the next frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_bot_chat_answers_with_the_chat_row_it_made() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::CREATE_BOT,
        json!({ "botId": "ada", "name": "Ada", "backend": Rig::binding() }),
    )
    .await
    .unwrap();
    let made = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat");
    let chat_id = made["chatId"].as_str().expect("the new chat's id");
    let row: zeron_proto::Chat = serde_json::from_value(made["chat"].clone())
        .expect("NewBotChat answers with the chat row");
    assert_eq!(row.id, chat_id);
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.bot_chat_kind, Some(zeron_proto::BotChatKind::Chat));
    rig.core.shutdown().await;
}

/// A phone mints and holds the bot chat's row before `NewBotChat` reaches
/// the host (issue #1126). The host completes the fields the phone could not
/// know — binding, home and placeholder — without making a second chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_bot_chat_completes_a_client_held_optimistic_row() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::CREATE_BOT,
        json!({ "botId": "ada", "name": "Ada", "backend": Rig::binding() }),
    )
    .await
    .unwrap();
    let device = rig.core.device_id.clone();
    rig.core
        .workspace
        .create_chat_hosted(
            "chat-optimistic",
            None,
            Some(&device),
            Some(&device),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    rig.core
        .workspace
        .set_chat_bot_as(
            "chat-optimistic",
            "ada",
            zeron_proto::BotChatKind::Chat,
        )
        .unwrap();

    let made = rig
        .rpc(
            methods::NEW_BOT_CHAT,
            json!({ "botId": "ada", "chatId": "chat-optimistic" }),
        )
        .await
        .expect("NewBotChat names the optimistic chat");
    assert_eq!(made["chatId"], json!("chat-optimistic"));
    let row = rig
        .core
        .workspace
        .chat("chat-optimistic")
        .unwrap()
        .expect("the optimistic row stays the one chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.bot_chat_kind, Some(zeron_proto::BotChatKind::Chat));
    assert!(
        row.config.is_some(),
        "the host fills the bot's binding the phone did not know"
    );
    assert_eq!(
        row.cwd.as_deref(),
        Some(zeron_proto::projectless::bot_home_cwd("ada").as_str())
    );
    assert!(row.title.is_some(), "the host fills the bot placeholder");
    assert!(row.bot_chat_number.is_some());
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_topic_files_are_searchable_and_the_index_rebuilds_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    let home = std::path::PathBuf::from(
        rig.core
            .workspace
            .bot("ada")
            .unwrap()
            .unwrap()
            .home
            .expect("the bot has a home on this device"),
    );
    assert!(home.join("memory").is_dir(), "the folder is made with the bot");

    // Written with ordinary file tools, exactly as the bot would: nothing in
    // the engine is involved in the write.
    std::fs::write(home.join("memory/pond.md"), "# Pond\n\nIt lives in ~/dev/pond.\n").unwrap();
    std::fs::write(home.join("memory/deploys.md"), "# Deploys\n\nThe gate runs on Tuesdays.\n")
        .unwrap();

    let hits = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "ada", "query": "pond" }))
        .await
        .expect("memorySearch");
    let found = hits["hits"].as_array().cloned().unwrap_or_default();
    assert_eq!(found.len(), 1, "one bot's memory, one topic: {hits}");
    assert_eq!(found[0]["path"], json!("pond.md"));
    assert!(found[0]["snippet"].as_str().unwrap().contains("~/dev/pond"));
    assert_eq!(
        hits["topics"],
        json!(["deploys.md", "pond.md"]),
        "the listing names what can be searched"
    );

    // The index is a derivative: rebuilding it from the files answers the same.
    let index = rig.core.doc_host.memory_index().expect("the index is wired");
    index.rebuild().expect("rebuild");
    let again = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "ada", "query": "pond" }))
        .await
        .expect("memorySearch after rebuild");
    assert_eq!(again["hits"], hits["hits"]);

    // A deleted topic is gone from both.
    std::fs::remove_file(home.join("memory/pond.md")).unwrap();
    let after = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "ada", "query": "pond" }))
        .await
        .expect("memorySearch after delete");
    assert!(after["hits"].as_array().unwrap().is_empty(), "{after}");

    // A query with no words is refused by the RPC as the tool refuses it, so a
    // forwarded caller cannot turn it into a walk of the whole store (issue 32).
    let blank = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "ada", "query": "   " }))
        .await;
    assert!(
        blank.as_ref().is_err_and(|error| error.contains("needs a query")),
        "{blank:?}"
    );

    // An unknown bot is refused by name, never answered with another's memory.
    let unknown = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "nobody", "query": "pond" }))
        .await;
    assert!(
        unknown.as_ref().is_err_and(|error| error.contains("no such bot")),
        "{unknown:?}"
    );
    let _ = chat;
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_memories_of_two_bots_stay_apart() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada = rig.bot_with_instructions("ada", "Be terse.").await;
    let bo = rig.bot_with_instructions("bo", "Be kind.").await;
    for (id, body) in [("ada", "the pond is Ada's"), ("bo", "the pond is Bo's")] {
        let home = std::path::PathBuf::from(
            rig.core.workspace.bot(id).unwrap().unwrap().home.unwrap(),
        );
        std::fs::write(home.join("memory/pond.md"), body).unwrap();
    }
    let ada_hits = rig
        .rpc(methods::MEMORY_SEARCH, json!({ "botId": "ada", "query": "pond" }))
        .await
        .expect("ada's search");
    let found = ada_hits["hits"].as_array().cloned().unwrap_or_default();
    assert_eq!(found.len(), 1, "{ada_hits}");
    assert!(found[0]["snippet"].as_str().unwrap().contains("Ada's"));
    assert_eq!(found[0]["botId"], json!("ada"));
    let _ = (ada, bo);
    rig.core.shutdown().await;
}

#[test]
fn a_bot_binding_serializes_without_filling_in_what_was_not_chosen() {
    let binding = BotBinding {
        harness: HarnessId::Mock,
        model: None,
        reasoning: None,
    };
    assert_eq!(
        serde_json::to_value(&binding).unwrap(),
        json!({ "harness": "mock" })
    );
    let config = ChatConfig {
        harness: HarnessId::Mock,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        sandbox: SandboxLevel::WorkspaceWrite,
        access: Default::default(),
        plan: false,
    };
    assert!(config.model.is_none());
}

/// A shared skill definition in this device's library: the folder a person (or
/// the settings bot) writes, with the frontmatter a harness reads.
fn shared_skill(dir: &std::path::Path, id: &str, description: &str) {
    let folder = dir.join("skills").join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("SKILL.md"),
        format!("---\nname: {id}\ndescription: {description}\n---\n\nDo the thing.\n"),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_bots_hold_the_skills_and_mcp_servers_each_was_given() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    shared_skill(dir.path(), "review", "Read a diff like a reviewer.");
    shared_skill(dir.path(), "site-copy", "Write the site's words.");

    // Two MCP servers registered once for the device (issue 58: a server is a
    // definition the device holds, an attachment is per bot).
    let mut ids: Vec<String> = Vec::new();
    for name in ["alpha", "beta"] {
        let listed = rig
            .rpc(
                methods::UPSERT_MCP_SERVER,
                json!({
                    "name": name,
                    "transport": "stdio",
                    "command": "/bin/cat",
                    "args": [],
                }),
            )
            .await
            .expect("upsertMcpServer");
        let id = listed["servers"]
            .as_array()
            .expect("servers")
            .iter()
            .find(|server| server["name"] == json!(name))
            .and_then(|server| server["id"].as_str())
            .expect("the server it just wrote")
            .to_string();
        ids.push(id);
    }
    let (alpha, beta) = (ids[0].clone(), ids[1].clone());

    let ada = rig.bot_with_instructions("ada", "Be terse.").await;
    let bo = rig.bot_with_instructions("bo", "Be kind.").await;

    // Attached by a person's call: whole lists, per bot.
    rig.rpc(
        methods::SET_BOT_SKILLS,
        json!({ "botId": "ada", "skills": ["review"] }),
    )
    .await
    .expect("setBotSkills");
    rig.rpc(
        methods::SET_BOT_MCP_SERVERS,
        json!({ "botId": "ada", "mcpServers": [alpha] }),
    )
    .await
    .expect("setBotMcpServers");
    rig.rpc(
        methods::SET_BOT_SKILLS,
        json!({ "botId": "bo", "skills": ["site-copy"] }),
    )
    .await
    .expect("setBotSkills");
    rig.rpc(
        methods::SET_BOT_MCP_SERVERS,
        json!({ "botId": "bo", "mcpServers": [beta] }),
    )
    .await
    .expect("setBotMcpServers");

    // The row carries the sets, in the order they were given.
    let rows = rig.core.workspace.read_bots().unwrap();
    let ada_row = rows.iter().find(|bot| bot.id == "ada").unwrap();
    assert_eq!(ada_row.skills, vec!["review".to_string()]);
    assert_eq!(ada_row.mcp_servers, vec![alpha.clone()]);

    // The link is in each home, and only there (the ids are unchanged).
    let home = |id: &str| std::path::Path::new(&rows.iter().find(|bot| bot.id == id).unwrap().home.clone().unwrap()).to_path_buf();
    let skills_dir = |id: &str| home(id).join(".agents").join("skills");
    assert!(skills_dir("ada").join("review").join("SKILL.md").is_file());
    assert!(!skills_dir("ada").join("site-copy").exists());
    assert!(skills_dir("bo").join("site-copy").join("SKILL.md").is_file());
    assert!(!skills_dir("bo").join("review").exists());

    // Each bot's run stamps only its own server — the whole enabled set is what
    // an ordinary chat keeps, not what a bot holds.
    rig.send(&ada, "what do you hold?").await;
    let ada_mcp: Vec<String> = rig
        .requests
        .lock()
        .unwrap()
        .last()
        .expect("ada's request")
        .extra_mcp
        .iter()
        .map(|server| server.name.clone())
        .collect();
    rig.send(&bo, "and you?").await;
    let bo_mcp: Vec<String> = rig
        .requests
        .lock()
        .unwrap()
        .last()
        .expect("bo's request")
        .extra_mcp
        .iter()
        .map(|server| server.name.clone())
        .collect();
    assert_eq!(ada_mcp.len(), 1, "{ada_mcp:?}");
    assert_eq!(bo_mcp.len(), 1, "{bo_mcp:?}");
    assert_ne!(ada_mcp, bo_mcp, "each bot holds the server it was given");
    assert!(!ada_mcp.contains(&"zeron".to_string()), "the built-in stays chat-scoped");

    // Detaching takes it away on the next call, with no restart.
    rig.rpc(
        methods::SET_BOT_SKILLS,
        json!({ "botId": "ada", "skills": [] }),
    )
    .await
    .expect("setBotSkills");
    assert!(!skills_dir("ada").join("review").exists());
    assert!(
        skills_dir("bo").join("site-copy").join("SKILL.md").is_file(),
        "another bot's attachment is its own"
    );

    // An id the library does not hold is refused by name, not kept as a promise.
    let refused = rig
        .rpc(
            methods::SET_BOT_SKILLS,
            json!({ "botId": "ada", "skills": ["nowhere"] }),
        )
        .await
        .expect_err("no such skill");
    assert!(refused.contains("nowhere"), "{refused}");
    let refused = rig
        .rpc(
            methods::SET_BOT_MCP_SERVERS,
            json!({ "botId": "ada", "mcpServers": ["nope"] }),
        )
        .await
        .expect_err("no such server");
    assert!(refused.contains("nope"), "{refused}");

    rig.core.shutdown().await;
}

/// Issue #85 and #641: a bot whose binding pins no model runs the harness's
/// own default, not the device's shared bot default. The shared default is an
/// initial value a **new** bot receives at creation — copied into its row —
/// and later changes to it touch no existing bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpinned_bot_runs_the_shared_bot_default_from_its_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    rig.send(&chat, "no default yet").await;
    assert_eq!(rig.last_run().model, None);

    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    rig.send(&chat, "the default no longer answers existing bots").await;
    let request = rig.last_run();
    assert_eq!(request.harness, Some(HarnessId::Mock));
    assert_eq!(request.model, None);
    assert_eq!(request.reasoning, None);

    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "bea",
                "name": "Bea",
                "backend": { "harness": "mock" },
                "conversationChatId": "bea-chat",
            }),
        )
        .await
        .expect("createBot after the default");
    assert_eq!(created["backend"]["model"], json!("mock-narrow"), "{created}");
    assert_eq!(created["backend"]["reasoning"], json!("minimal"), "{created}");

    let cleared = rig
        .rpc(methods::SET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("setBotModelDefault with no backend");
    assert!(cleared["backend"].is_null(), "{cleared}");
    let row = rig.core.workspace.bot("ada").unwrap().expect("ada");
    assert_eq!(row.backend.model, None);
    let later = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "cy",
                "name": "Cy",
                "backend": { "harness": "mock" },
            }),
        )
        .await
        .expect("createBot after clearing");
    assert!(later["backend"]["model"].is_null(), "{later}");
    let read = rig
        .rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("getBotModelDefault");
    assert!(read["backend"].is_null(), "{read}");

    rig.core.shutdown().await;
}

/// Issue #368 (the review's finding): a bot's **user-facing chats** run the
/// bot's own binding, never its worker's. The worker is what a thread the bot
/// starts runs (ADR 0026, ADR 0046 §2), so configuring it must not leak into
/// the conversation, an additional `+` chat or `SetBotBinding`'s row repair.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_chat_runs_the_bots_binding_not_its_workers() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    // Ada pins `mock-1`/`high`; her worker is configured (Settings → Bot →
    // Worker) to `mock-narrow`/`minimal`.
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        }),
    )
    .await
    .expect("configure the bot's threads");

    // Writing the bot's own binding again must keep the bot's model on the
    // conversation's row — not take the worker's.
    rig.rpc(
        methods::SET_BOT_BINDING,
        json!({ "botId": "ada", "backend": json!({ "harness": "mock", "model": "mock-1", "reasoning": "high" }) }),
    )
    .await
    .expect("setBotBinding");
    let row = rig.core.workspace.chat(&chat).unwrap().expect("the conversation");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-1"), "{config:?}");
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));

    // An additional `+` chat runs the bot's binding too.
    let plus = rig.new_chat("ada").await;
    let row = rig.core.workspace.chat(&plus).unwrap().expect("the new chat");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-1"), "{config:?}");
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));

    // And its turn runs what its row says.
    rig.send(&plus, "the bot's own turn").await;
    let request = rig.last_run();
    assert_eq!(request.model.as_deref(), Some("mock-1"));
    assert_eq!(request.reasoning, Some(ReasoningLevel::High));

    rig.core.shutdown().await;
}

/// Issue #368 and #641: an unpinned bot's `+` chat carries the bot's own
/// binding (no model here), not its threads model and not the shared default,
/// and its turn runs what the row says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpinned_bots_chat_row_agrees_with_the_turn_not_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _chat = rig.unpinned_bot("ada").await;
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" } }),
    )
    .await
    .expect("setBotModelDefault");
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        }),
    )
    .await
    .expect("configure the bot's threads");

    let plus = rig.new_chat("ada").await;
    let row = rig.core.workspace.chat(&plus).unwrap().expect("the new chat");
    let config = row.config.expect("its config");
    assert_eq!(
        config.model, None,
        "the bot's own unpinned binding, not the threads model or shared default: {config:?}"
    );

    rig.send(&plus, "the unpinned bot's turn").await;
    let request = rig.last_run();
    assert_eq!(request.model, None);

    rig.core.shutdown().await;
}

/// Issue #85 and #641: a bot created after the shared default has it copied
/// into its own binding, and its conversation / `+` chat rows carry that model.
/// Writing a later unpinned binding does not re-apply the default live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_chat_of_an_unpinned_bot_carries_the_shared_default_on_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    let chat = "ada-chat";
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock" },
            "conversationChatId": chat,
        }),
    )
    .await
    .expect("createBot");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    let row = rig.core.workspace.chat(chat).unwrap().expect("the conversation");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-narrow"), "{config:?}");
    assert_eq!(config.reasoning, Some(ReasoningLevel::Minimal));

    let plus = rig.new_chat("ada").await;
    let row = rig.core.workspace.chat(&plus).unwrap().expect("the new chat");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-narrow"), "{config:?}");
    assert_eq!(config.reasoning, Some(ReasoningLevel::Minimal));

    rig.rpc(
        methods::SET_BOT_BINDING,
        json!({ "botId": "ada", "backend": { "harness": "mock" } }),
    )
    .await
    .expect("setBotBinding");
    let row = rig.core.workspace.chat(chat).unwrap().expect("the conversation");
    assert_eq!(
        row.config.and_then(|config| config.model),
        None,
        "the shared default is not re-applied live"
    );

    rig.core.shutdown().await;
}

/// Issue #641: changing or clearing the shared bot default never rewrites an
/// existing bot's binding or its chat rows. Each new bot takes the default as
/// it stands at its own creation, and keeps it afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_the_shared_default_re_resolves_unpinned_bots_rows() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    let pinned_chat = rig.bot_chat("bea", "Bea").await;
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" } }),
    )
    .await
    .expect("setBotModelDefault mock-1");
    let plus = rig.new_chat("ada").await;
    for chat_id in [&chat, &plus] {
        let row = rig.core.workspace.chat(chat_id).unwrap().expect("Ada's chat");
        assert_eq!(
            row.config.expect("its config").model,
            None,
            "{chat_id}: an existing bot does not follow the default"
        );
    }
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "cy",
            "name": "Cy",
            "backend": { "harness": "mock" },
            "conversationChatId": "cy-chat",
        }),
    )
    .await
    .expect("create Cy");
    let cy = rig.core.workspace.bot("cy").unwrap().expect("Cy");
    assert_eq!(cy.backend.model.as_deref(), Some("mock-1"));
    assert_eq!(cy.backend.reasoning, Some(ReasoningLevel::High));
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault mock-narrow");
    let cy = rig.core.workspace.bot("cy").unwrap().expect("Cy");
    assert_eq!(cy.backend.model.as_deref(), Some("mock-1"));
    let row = rig
        .core
        .workspace
        .chat(&pinned_chat)
        .unwrap()
        .expect("Bea's conversation");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-1"));
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "di",
            "name": "Di",
            "backend": { "harness": "mock" },
        }),
    )
    .await
    .expect("create Di");
    let di = rig.core.workspace.bot("di").unwrap().expect("Di");
    assert_eq!(di.backend.model.as_deref(), Some("mock-narrow"));
    assert_eq!(di.backend.reasoning, Some(ReasoningLevel::Minimal));
    rig.rpc(methods::SET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("clearBotModelDefault");
    let di = rig.core.workspace.bot("di").unwrap().expect("Di");
    assert_eq!(di.backend.model.as_deref(), Some("mock-narrow"));
    rig.core.shutdown().await;
}

/// Issue #641: moving the shared default while a turn is in flight leaves
/// every existing chat row alone — the in-flight one and the idle ones alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_change_leaves_an_in_flight_turns_row_alone() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" } }),
    )
    .await
    .expect("setBotModelDefault mock-1");
    let chat = "ada-chat";
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock" },
            "conversationChatId": chat,
        }),
    )
    .await
    .expect("createBot");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    rig.core.workspace.rename_chat(chat, "Ada").unwrap();
    let plus = rig.new_chat("ada").await;
    rig.arm_hold();
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": plus, "text": "hold this turn" }),
    )
    .await
    .expect("queueMessage");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !rig.core.sessions.turn_in_flight(&plus) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the held turn never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault mock-narrow");
    let idle_chat = chat.to_string();
    for chat_id in [&plus, &idle_chat] {
        let row = rig.core.workspace.chat(chat_id).unwrap().expect("Ada's chat");
        let config = row.config.expect("its config");
        assert_eq!(
            config.model.as_deref(),
            Some("mock-1"),
            "{chat_id}: an existing row is left alone: {config:?}"
        );
        assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    }
    rig.release_hold();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while rig.core.sessions.turn_in_flight(&plus) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the held turn never finished"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let row = rig.core.workspace.chat(&plus).unwrap().expect("the new chat");
    assert_eq!(
        row.config.expect("its config").model.as_deref(),
        Some("mock-1")
    );
    rig.core.shutdown().await;
}

/// Issue #85 and #641: a bot created under the shared default has it copied
/// into its binding, so a chat created later for it by a client (a composer's
/// `createChat`, naming only the harness) carries that model on its row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_made_bot_chat_carries_the_shared_default_on_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = "ada-chat".to_string();
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock" },
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    let row = rig.core.workspace.chat(&chat_id).unwrap().expect("the chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-narrow"), "{config:?}");
    assert_eq!(config.reasoning, Some(ReasoningLevel::Minimal));
    rig.core.shutdown().await;
}

/// Issue #85: a `worker` the person gave a model of its own (Settings → Bot →
/// Worker) is what a thread started from the bot's conversation runs — the
/// bot's own binding pins nothing, so the thread's row and its ledger would
/// otherwise read `model: null` while the worker's model is what runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_with_its_own_model_is_what_a_thread_row_and_ledger_carry() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        }),
    )
    .await
    .expect("configure the bot's threads");

    let thread = rig
        .as_agent(&chat, methods::SPAWN_BOT_THREAD, json!({ "brief": "sweep" }))
        .await
        .expect("spawnBotThread");
    assert_eq!(thread["model"], json!("mock-narrow"), "{thread}");
    assert_eq!(thread["reasoning"], json!("minimal"), "{thread}");
    let child = thread["childChatId"].as_str().expect("the child chat");
    let row = rig.core.workspace.chat(child).unwrap().expect("the child chat");
    let config = row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-narrow"), "{config:?}");

    // The brief's own turn runs the worker's model too — no row-only fix.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(request) = rig
            .requests
            .lock()
            .unwrap()
            .iter()
            .find(|request| request.prompt.contains("sweep"))
            .cloned()
        {
            assert_eq!(request.model.as_deref(), Some("mock-narrow"));
            assert_eq!(request.reasoning, Some(ReasoningLevel::Minimal));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the thread's brief never ran"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    rig.core.shutdown().await;
}

/// Issue #85: a thread born before its subbot had a model (or from a chat whose
/// binding inherited) carries `model: null` on its row. Its turn still runs the
/// worker's model — the row is repaired at dispatch, not left to the harness
/// default — and only what the run left open is filled, so a pick the thread
/// made itself keeps its model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_row_that_pins_no_model_runs_the_workers_at_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        }),
    )
    .await
    .expect("configure the bot's threads");

    // A thread's chat as a legacy row has it: the bot's, marked a thread, and
    // no model on its config.
    let child = "ada-legacy-thread".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": child,
            "deviceId": rig.core.device_id,
            "parentChatId": chat,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    rig.core
        .workspace
        .set_chat_bot_as(&child, "ada", zeron_proto::BotChatKind::Thread)
        .expect("mark the thread");
    rig.core
        .workspace
        .rename_chat(&child, "Legacy thread")
        .expect("pre-title");
    let row = rig.core.workspace.chat(&child).unwrap().expect("the thread");
    assert!(row.config.and_then(|c| c.model).is_none(), "the row pins no model");

    rig.send(&child, "the legacy thread's turn").await;
    let request = rig.last_run();
    assert_eq!(request.harness, Some(HarnessId::Mock));
    assert_eq!(
        request.model.as_deref(),
        Some("mock-narrow"),
        "the worker's model fills the row's empty one"
    );
    assert_eq!(request.reasoning, Some(ReasoningLevel::Minimal));

    rig.core.shutdown().await;
}

/// Issue #85: a bot that pinned a model is unaffected by the default, whatever
/// the default says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_bot_keeps_its_model_when_the_default_names_another() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let pinned = rig.bot_with_instructions("bo", "Be terse.").await;
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");

    rig.send(&pinned, "pinned").await;
    let request = rig.last_run();
    assert_eq!(request.model.as_deref(), Some("mock-1"));
    assert_eq!(request.reasoning, Some(ReasoningLevel::High));

    rig.core.shutdown().await;
}

/// Issue #85 and #641: a blank model pins nothing. At creation an unpinned
/// binding takes the shared default into the row; on an existing bot the same
/// blank binding stays unpinned and the default is not applied live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_pinned_model_pins_nothing_and_takes_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "bea",
                "name": "Bea",
                "backend": { "harness": "mock", "model": "" },
            }),
        )
        .await
        .expect("createBot with a blank model");
    assert_eq!(created["backend"]["model"], json!("mock-narrow"), "{created}");
    assert_eq!(created["backend"]["reasoning"], json!("minimal"), "{created}");
    rig.rpc(
        methods::SET_BOT_BINDING,
        json!({ "botId": "ada", "backend": { "harness": "mock", "model": "" } }),
    )
    .await
    .expect("setBotBinding with a blank model");
    let row = rig.core.workspace.bot("ada").unwrap().expect("ada");
    assert_eq!(row.backend.model.as_deref(), Some(""));
    rig.send(&chat, "blank pins nothing").await;
    let request = rig.last_run();
    assert_eq!(request.model, None);
    rig.core.shutdown().await;
}

/// Issue #85: the bot default goes through the same catalog check a bot's own
/// binding does (a model this device does not offer is refused by name), and
/// it is a setting of its own that a restart reads back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bot_default_is_checked_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());

    let refused = rig
        .rpc(
            methods::SET_BOT_MODEL_DEFAULT,
            json!({ "backend": { "harness": "mock", "model": "nowhere" } }),
        )
        .await
        .expect_err("a model this device does not offer is refused");
    assert!(refused.contains("nowhere"), "{refused}");
    let read = rig
        .rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("getBotModelDefault");
    assert!(read["backend"].is_null(), "a refused write stored nothing: {read}");

    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" } }),
    )
    .await
    .expect("setBotModelDefault");

    rig.core.shutdown().await;
    drop(rig);

    let second = Rig::assemble(dir.path(), None);
    let read = second
        .rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("getBotModelDefault after a restart");
    assert_eq!(read["backend"]["model"], "mock-1");
    assert_eq!(read["backend"]["reasoning"], "high");
    // Issue #475: the setting has a file of its own now, and it is the only
    // thing there.
    let path = second
        .core
        .doc_host
        .bot_model_default()
        .expect("the store")
        .path()
        .to_path_buf();
    assert_eq!(path.file_name().unwrap(), "bot-model-default.json");
    second.core.shutdown().await;
}

/// Issue #641: an upgrade snapshots the device's shared bot default into every
/// existing unpinned bot on this device whose binding pins no model. The
/// snapshot runs once; later changes to the default touch no existing bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrading_snapshots_the_shared_default_into_existing_unpinned_bots() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.unpinned_bot("ada").await;
    let store_root = rig
        .core
        .doc_host
        .bot_model_default()
        .expect("the store")
        .path()
        .parent()
        .unwrap()
        .to_path_buf();
    rig.core.shutdown().await;
    drop(rig);
    std::fs::write(
        store_root.join("bot-model-default.json"),
        json!({ "botDefault": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } })
            .to_string(),
    )
    .unwrap();
    let rig = Rig::assemble(dir.path(), None);
    let row = rig.core.workspace.bot("ada").unwrap().expect("ada");
    assert_eq!(row.backend.model.as_deref(), Some("mock-narrow"), "{row:#?}");
    assert_eq!(row.backend.reasoning, Some(ReasoningLevel::Minimal), "{row:#?}");
    let chat_row = rig.core.workspace.chat(&chat).unwrap().expect("the chat");
    let config = chat_row.config.expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-narrow"), "{config:?}");
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" } }),
    )
    .await
    .expect("setBotModelDefault");
    let row = rig.core.workspace.bot("ada").unwrap().expect("ada");
    assert_eq!(row.backend.model.as_deref(), Some("mock-narrow"));
    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "bea",
                "name": "Bea",
                "backend": { "harness": "mock" },
            }),
        )
        .await
        .expect("createBot");
    assert_eq!(created["backend"]["model"], json!("mock-1"), "{created}");
    rig.core.shutdown().await;
}

/// Issue #475: the shared bot default used to sit beside the Model catalog in
/// `model-registry.json`. A profile from a build with the catalog keeps the
/// default the person chose and loses nothing else — the catalog's own rows
/// are dropped, and no bot's binding changes with them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retired_registry_file_lends_its_bot_default_and_loses_its_catalog() {
    let dir = tempfile::tempdir().unwrap();
    // A store root from an older build, written before any engine opens it. (It
    // is where this engine keeps its stores, asked of a live one first.)
    let store_root = {
        let rig = Rig::new(dir.path());
        let root = rig
            .core
            .doc_host
            .bot_model_default()
            .expect("the store")
            .path()
            .parent()
            .unwrap()
            .to_path_buf();
        rig.core.shutdown().await;
        drop(rig);
        std::fs::remove_file(root.join("bot-model-default.json")).ok();
        root
    };
    std::fs::write(
        store_root.join("model-registry.json"),
        json!({
            "entries": [
                { "id": "one", "label": "review", "harness": "mock", "model": "mock-1" },
                { "id": "two", "label": "implementation", "harness": "mock" },
            ],
            "botDefault": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        })
        .to_string(),
    )
    .unwrap();
    let rig = Rig::new(dir.path());
    let read = rig
        .rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("getBotModelDefault");
    assert_eq!(read["backend"]["model"], "mock-narrow", "{read}");
    assert_eq!(read["backend"]["reasoning"], "minimal", "{read}");
    // The removed catalog has no door left on the IPC.
    for method in [
        "ListModelRegistry",
        "SetModelRegistryEntry",
        "DeleteModelRegistryEntry",
    ] {
        assert!(
            rig.rpc(method, json!({})).await.is_err(),
            "{method} is still on the IPC"
        );
    }
    rig.core.shutdown().await;
}

/// Issue #180: a bot the person talks to in more than one chat. Each chat runs
/// the bot's whole identity (its instructions, memory, skills, MCP servers and
/// binding) and keeps its own transcript and turn order; the bot's main
/// conversation stays the default address for work that names no chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_chat_of_a_bot_runs_as_the_bot_with_its_own_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig
        .bot_with_instructions("ada", "Always name the pond.")
        .await;
    let second = rig
        .new_chat("ada")
        .await;

    // The chat belongs to the bot, is a user-facing chat of it (not a thread),
    // runs the bot's binding, and works in the bot's home.
    let row = rig.core.workspace.chat(&second).unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        row.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat),
        "a second chat is a user-facing chat, not a thread"
    );
    assert_eq!(row.parent_chat_id, None);
    let home = zeron_engine::bots::BotStore::home_cwd("ada");
    assert_eq!(row.cwd.as_deref(), Some(home.as_str()));
    let config = row.config.clone().expect("its config");
    assert_eq!(config.model.as_deref(), Some("mock-1"));
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    // Its own name, not the bot's: a chat titled after the bot would read as
    // the bot's main conversation in a tree under it.
    let title = row.title.clone().unwrap_or_default();
    assert!(title.starts_with("Ada"), "{title:?}");

    // The bot's main conversation did not move.
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id.as_deref(), Some(main.as_str()));

    // A turn in the second chat is the bot's own: same identity, same voice.
    rig.send(&second, "what are you working on?").await;
    let prompt = rig.last_prompt();
    assert!(
        prompt.starts_with("You are Ada, a Crosspond bot."),
        "identity section missing: {prompt}"
    );
    assert!(prompt.contains("Always name the pond."));
    assert!(prompt.contains("## Memory"));
    assert!(prompt.contains("## Your voice"), "{prompt}");
    assert!(prompt.ends_with("what are you working on?"));
    assert_eq!(rig.last_run().model.as_deref(), Some("mock-1"));

    // Transcripts and turn order are its own: the words are in the second chat
    // and nowhere else.
    let asked = "what are you working on?";
    assert!(
        rig.entries(&second)
            .iter()
            .any(|entry| entry.parts.iter().any(|part| matches!(
                part,
                zeron_doc::MessagePart::Text { text, .. } if text.contains(asked)
            ))),
        "the turn is in the chat it was asked in"
    );
    assert!(
        !rig.entries(&main)
            .iter()
            .any(|entry| entry.parts.iter().any(|part| matches!(
                part,
                zeron_doc::MessagePart::Text { text, .. } if text.contains(asked)
            ))),
        "nothing bled into the bot's main conversation"
    );

    // A binding change reaches every chat the person talks to the bot in, not
    // only the main conversation.
    rig.rpc(
        methods::SET_BOT_BINDING,
        json!({
            "botId": "ada",
            "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" },
        }),
    )
    .await
    .expect("setBotBinding");
    let row = rig.core.workspace.chat(&second).unwrap().unwrap();
    assert_eq!(
        row.config.as_ref().and_then(|config| config.model.as_deref()),
        Some("mock-narrow")
    );

    // An archived bot takes no more chats.
    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": true }))
        .await
        .expect("setBotArchived");
    let refused = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect_err("an archived bot takes no new chat");
    assert!(refused.contains("archived"), "{refused}");
    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "ada", "archived": false }))
        .await
        .expect("setBotArchived");

    // A named id is a retry only when it is a chat this bot talks in: handing
    // back the bot's worker thread (or the person's own chat) would say the
    // press did something it did not.
    let thread = rig
        .as_agent(&second, methods::SPAWN_BOT_THREAD, json!({ "brief": "sweep" }))
        .await
        .expect("spawnBotThread");
    let child = thread["childChatId"].as_str().expect("a child chat").to_string();
    let refused = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada", "chatId": child }))
        .await
        .expect_err("a thread is not a user-facing chat");
    assert!(refused.contains("is not a chat of ada"), "{refused}");
    let mine = rig.core.device_id.clone();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "mine",
            "deviceId": mine,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    let refused = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada", "chatId": "mine" }))
        .await
        .expect_err("a person's chat is not a chat of the bot");
    assert!(refused.contains("is not a chat of ada"), "{refused}");

    // The chat it did make is handed back to a retry that names it.
    let again = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada", "chatId": second }))
        .await
        .expect("a retry naming the chat it made");
    assert_eq!(again["chatId"], json!(second));

    rig.core.shutdown().await;
}

/// Poll a chat's title until it reads `want` (the title model is asynchronous,
/// and the rig's recorder cannot title, so the fallback runs its retries).
async fn title_becomes(rig: &Rig, chat_id: &str, want: &str) -> bool {
    for _ in 0..120 {
        let title = rig
            .core
            .workspace
            .chat(chat_id)
            .unwrap()
            .and_then(|row| row.title);
        if title.as_deref() == Some(want) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// Issue #225: a bot's additional chat gets its name from its own content on
/// the first turn, by the rule every other chat is named by — the `+`
/// placeholder ("Ada 2") is a name waiting, not one settled. An empty chat
/// keeps it; a person's rename always wins; and a chat made before the mark
/// existed is still recognised by the placeholder's shape.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_chat_is_named_from_its_first_turn_not_left_a_placeholder() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("ada", "Always name the pond.")
        .await;
    let second = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat id")
        .to_string();
    let row = rig.core.workspace.chat(&second).unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("Ada 2"));
    assert_eq!(
        row.title_auto,
        Some(true),
        "the engine made that name: {:?}",
        row.title
    );

    // Nothing said: nothing to name it from, so the placeholder stays.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        rig.core
            .workspace
            .chat(&second)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ada 2")
    );

    // A first turn names it from the person's words — not the bot-identity
    // preamble the turn itself runs with.
    rig.send(&second, "sort the invoices by client").await;
    assert!(
        title_becomes(&rig, &second, "sort the invoices by").await,
        "first turn did not name the chat: {:?}",
        rig.core.workspace.chat(&second).unwrap().unwrap().title
    );
    assert_eq!(
        rig.core
            .workspace
            .chat(&second)
            .unwrap()
            .unwrap()
            .title_auto,
        Some(true),
        "an engine/fallback title stays eligible for a later AI summary"
    );

    // A person's rename outranks any later turn.
    let third = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat id")
        .to_string();
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": third, "title": "Invoice triage" }),
    )
    .await
    .expect("renameChat");
    rig.send(&third, "summarize last quarter").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        rig.core
            .workspace
            .chat(&third)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Invoice triage"),
        "a turn renamed a chat a person had named"
    );

    // Made before the mark: the placeholder's own shape says the engine named
    // it, so its first turn still names it.
    let legacy = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat id")
        .to_string();
    let mut row = rig.core.workspace.chat(&legacy).unwrap().unwrap();
    row.title = Some("Ada 7".into());
    row.title_auto = None; // what a row written before the flag looks like
    rig.core.workspace.import_chat_row(&row).unwrap();
    rig.send(&legacy, "draft the changelog").await;
    assert!(
        title_becomes(&rig, &legacy, "draft the changelog").await,
        "a legacy placeholder was left forever: {:?}",
        rig.core.workspace.chat(&legacy).unwrap().unwrap().title
    );

    rig.core.shutdown().await;
}

/// Issue #267: a chat renamed to empty takes back the name the engine
/// generates for it — a bot's additional chat its placeholder, the number it
/// was made with ("Ada 2", while a chat made after it keeps "Ada 3"), and any
/// other chat no name at all, which the app reads as an untitled chat and the
/// auto-titler may name from the chat's content again (issue #225). The
/// chat's id, its bot and everything that refers to it stay put: a title is
/// what the row says, never what it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_renamed_to_empty_takes_its_generated_name_back() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("ada", "Be terse.").await;
    // Nothing spaces these apart: a chat keeps the number it was made with even
    // when the rows land in the same millisecond, where creation time and a
    // random id say nothing about which came first (issue #267).
    let second = rig.new_chat("ada").await;
    let third = rig.new_chat("ada").await;
    let number_of = |chat_id: &str| {
        rig.core
            .workspace
            .chat(chat_id)
            .unwrap()
            .unwrap()
            .bot_chat_number
    };
    assert_eq!(number_of(&second), Some(2), "its number, recorded with it");
    assert_eq!(number_of(&third), Some(3), "one past the highest so far");
    assert_eq!(
        rig.core
            .workspace
            .chat(&third)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ada 3"),
        "the chat after it counts the one before"
    );

    // Named by a person: their name, settled.
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": second, "title": "Invoice triage" }),
    )
    .await
    .expect("renameChat");
    let row = rig.core.workspace.chat(&second).unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("Invoice triage"));
    assert_eq!(row.title_auto, Some(false));

    // Empty (or blanks) is no name: the engine's placeholder again, marked as
    // one the auto-titler may replace once the chat has content.
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": second, "title": "   " }),
    )
    .await
    .expect("renameChat");
    let row = rig.core.workspace.chat(&second).unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("Ada 2"), "blank is no name");
    assert_eq!(row.title_auto, Some(true));
    assert_eq!(
        rig.core
            .workspace
            .chat(&third)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ada 3"),
        "clearing an older chat does not take the newest chat's number"
    );
    // Each chat keeps the number it was made with, whatever the bot's count is
    // now — the number is the chat's own, recorded when it was made, not how
    // many chats the bot has.
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": third, "title": "Q3 close" }),
    )
    .await
    .expect("renameChat");
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": third, "title": "" }),
    )
    .await
    .expect("renameChat");
    assert_eq!(
        rig.core
            .workspace
            .chat(&third)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ada 3"),
        "its own number, not the count"
    );
    assert_eq!(
        rig.core
            .workspace
            .chat(&second)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ada 2"),
        "and the older chat keeps its own"
    );
    assert_eq!(row.id, second, "a title is not the chat's identity");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        rig.core
            .workspace
            .bot("ada")
            .unwrap()
            .unwrap()
            .conversation_chat_id
            .as_deref(),
        Some("ada-chat"),
        "the bot keeps its own conversation"
    );
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert!(
        rig.core
            .workspace
            .read_chats()
            .unwrap()
            .iter()
            .any(|chat| chat.id == second && chat.is_bot_user_chat_of(&bot)),
        "the chat is still one of the bot's chats"
    );

    // A person's own chat has no number to fall back to: it is untitled
    // again, as a chat made a moment ago is, and the next turn names it.
    let own = "own-chat";
    let here = rig.core.workspace.device_id().to_string();
    rig.core
        .workspace
        .create_chat_hosted(own, None, Some(&here), Some(&here), None, None, None, None)
        .unwrap();
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": own, "title": "Pond notes" }),
    )
    .await
    .expect("renameChat");
    assert_eq!(
        rig.core.workspace.chat(own).unwrap().unwrap().title.as_deref(),
        Some("Pond notes")
    );
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "renameChat", "chatId": own, "title": "" }),
    )
    .await
    .expect("renameChat");
    let row = rig.core.workspace.chat(own).unwrap().unwrap();
    assert_eq!(row.title, None, "no name at all, not a name of nothing");
    assert_eq!(row.title_auto, None, "no engine mark left either");

    rig.core.shutdown().await;
}

/// Issue #180: a thread the bot starts from a second chat nests under that
/// chat, not under its main conversation — and is a thread, not a chat listed
/// beside the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_started_from_a_second_chat_nests_under_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig.bot_with_instructions("ada", "Be terse.").await;
    let second = rig.new_chat("ada").await;

    let thread = rig
        .as_agent(
            &second,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "fix the parser", "title": "Fix the parser" }),
        )
        .await
        .expect("spawnBotThread from the second chat");
    let child = thread["childChatId"].as_str().expect("a child chat").to_string();
    let row = rig.core.workspace.chat(&child).unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        row.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Thread),
        "a worker is a thread under the chat that started it"
    );
    assert_eq!(
        row.parent_chat_id.as_deref(),
        Some(second.as_str()),
        "it nests under the chat it was started from"
    );
    assert_ne!(row.parent_chat_id.as_deref(), Some(main.as_str()));

    // It is not a second main conversation, and the bot still has one.
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id.as_deref(), Some(main.as_str()));

    rig.core.shutdown().await;
}

/// Issue #180, requirement 3: an answer comes back to the chat the question was
/// asked in, while anything that names no chat keeps going to the bot's main
/// conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_returns_to_the_chat_it_was_asked_in() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_main = rig.bot_with_instructions("ada", "Be terse.").await;
    let ada_second = rig.new_chat("ada").await;
    let pond_chat = rig.bot_chat("pond", "Pond").await;

    // Asked from the second chat in Pond's chat: the answer must return to the
    // asking chat, not Ada's main conversation.
    let asked = rig
        .as_agent(
            &ada_second,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "chat": pond_chat,
                "text": "is the parser fix in?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a question from the second chat");
    assert_eq!(
        asked["chatId"].as_str(),
        Some(pond_chat.as_str()),
        "the named chat takes the question"
    );
    let expectation = asked["expectationId"].as_str().expect("a wait").to_string();

    // Answered: the answer goes back to Ada's second chat, not to her main
    // conversation.
    let answered = rig
        .as_agent(
            &pond_chat,
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "it is in",
                "reply": true,
                "expectationId": expectation,
            }),
        )
        .await
        .expect("an answer");
    assert_eq!(
        answered["chatId"].as_str(),
        Some(ada_second.as_str()),
        "the answer returns to the chat the question came from"
    );
    assert_eq!(answered["expectationClosed"].as_str(), Some(expectation.as_str()));
    assert_ne!(answered["chatId"].as_str(), Some(ada_main.as_str()));

    rig.core.shutdown().await;
}

// ---- a bot's own Dashboard script (issue #425, Phase 2) ----------------------

/// Write `body` as `bot_id`'s `dashboard.luau`, in the home the engine made.
fn write_dashboard(rig: &Rig, bot_id: &str, body: &str) -> std::path::PathBuf {
    // (The bots' root the engine reads: `{data_dir}/bots/<bot>/dashboard.luau`.)
    let home = zeron_engine::BotDashboards::new(&rig.data_dir).file_of(bot_id);
    let home = home.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&home).unwrap();
    let file = home.join("dashboard.luau");
    std::fs::write(&file, body).unwrap();
    file
}

#[tokio::test]
async fn a_bot_with_no_dashboard_script_is_missing_not_broken() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("umi", "You are Umi.").await;

    let answer = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("getBotDashboard");
    let dashboard = &answer["dashboard"];
    assert_eq!(dashboard["state"], json!("missing"));
    assert_eq!(dashboard["stamp"], json!(""));
    assert!(dashboard["source"].is_null());
    assert!(dashboard["error"].is_null());
    assert!(
        dashboard["file"].as_str().is_some_and(|file| file.ends_with("dashboard.luau")),
        "{dashboard}"
    );
    rig.core.shutdown().await;
}

#[tokio::test]
async fn a_bot_with_a_dashboard_script_is_served_it_with_a_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("umi", "You are Umi.").await;
    write_dashboard(&rig, "umi", "return function() return ui.text 'hi' end");

    let first = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("getBotDashboard");
    let dashboard = &first["dashboard"];
    assert_eq!(dashboard["state"], json!("ready"), "{dashboard}");
    assert_eq!(dashboard["source"], json!("return function() return ui.text 'hi' end"));
    let stamp = dashboard["stamp"].as_str().expect("a stamp").to_string();
    assert!(!stamp.is_empty());

    // (The same file is the same script again: a stamp is compared, not
    // ordered, so an unchanged file never reloads a page.)
    let again = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("getBotDashboard");
    assert_eq!(again["dashboard"]["stamp"], json!(stamp));

    // (Rewritten: another stamp, which is what the Dashboard follows.)
    write_dashboard(&rig, "umi", "return function() return ui.text 'hello' end");
    let changed = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("getBotDashboard");
    assert_eq!(changed["dashboard"]["state"], json!("ready"));
    assert_ne!(changed["dashboard"]["stamp"], json!(stamp));
    assert_eq!(changed["dashboard"]["source"], json!("return function() return ui.text 'hello' end"));
    rig.core.shutdown().await;
}

#[tokio::test]
async fn a_dashboard_script_that_does_not_compile_is_named_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("umi", "You are Umi.").await;
    write_dashboard(&rig, "umi", "return function( end");

    let answer = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("getBotDashboard");
    let dashboard = &answer["dashboard"];
    assert_eq!(dashboard["state"], json!("broken"), "{dashboard}");
    assert!(dashboard["source"].is_null(), "a broken file serves no script");
    let error = dashboard["error"].as_str().expect("a reason");
    assert!(error.contains("does not compile"), "{error}");
    assert!(error.contains("dashboard.luau"), "{error}");
    rig.core.shutdown().await;
}

#[tokio::test]
async fn dashboards_are_listed_per_bot_and_an_unknown_bot_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("umi", "You are Umi.").await;
    rig.bot_with_instructions("sora", "You are Sora.").await;
    write_dashboard(&rig, "umi", "return function() return ui.text 'umi' end");

    let listed = rig
        .rpc(methods::LIST_BOT_DASHBOARDS, json!({}))
        .await
        .expect("listBotDashboards");
    let rows = listed["dashboards"].as_array().expect("rows");
    // (The settings bot every profile ships with is a row too: its own home
    // has no script, so it is `missing` like Sora.)
    assert!(rows.len() >= 2, "{listed}");
    let states: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| (row["botId"].as_str().unwrap_or_default(), row["state"].as_str().unwrap_or_default()))
        .collect();
    assert!(states.contains(&("umi", "ready")), "{states:?}");
    assert!(states.contains(&("sora", "missing")), "{states:?}");

    let named = rig
        .rpc(methods::LIST_BOT_DASHBOARDS, json!({ "botIds": ["sora"] }))
        .await
        .expect("listBotDashboards");
    assert_eq!(named["dashboards"].as_array().map(Vec::len), Some(1), "{named}");

    let refused = rig
        .rpc(methods::GET_BOT_DASHBOARD, json!({ "botId": "nobody" }))
        .await
        .expect_err("an unknown bot");
    assert!(refused.contains("nobody"), "{refused}");
    rig.core.shutdown().await;
}

#[tokio::test]
async fn a_dashboard_watch_sends_the_script_and_then_its_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot_with_instructions("umi", "You are Umi.").await;
    write_dashboard(&rig, "umi", "return function() return ui.text 'one' end");

    // (`WatchBotDashboard` is a stream; ask the service directly so the test
    // can read its frames without waiting for the stream to end.)
    let zeron_rpc::RpcReply::Stream(mut stream) = rig
        .core
        .rpc_service()
        .handle(methods::WATCH_BOT_DASHBOARD, json!({ "botId": "umi" }))
        .await
        .expect("watchBotDashboard")
    else {
        panic!("WatchBotDashboard is a stream");
    };
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("a first frame")
        .expect("a frame");
    assert_eq!(first["dashboard"]["state"], json!("ready"), "{first}");
    assert_eq!(first["dashboard"]["source"], json!("return function() return ui.text 'one' end"));
    let stamp = first["dashboard"]["stamp"].as_str().expect("a stamp").to_string();

    // (The hub installs its OS watch on a worker of its own; a write before
    // that is caught by the rescan the hub sends as it goes live.)
    tokio::time::sleep(Duration::from_millis(600)).await;

    // (The file changes: the watch sends the new script at its new stamp.)
    write_dashboard(&rig, "umi", "return function() return ui.text 'two' end");
    let next = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = stream.next().await?;
            if frame["dashboard"]["stamp"] != json!(stamp) {
                return Some(frame);
            }
        }
    })
    .await
    .expect("a changed frame")
    .expect("a frame");
    assert_eq!(next["dashboard"]["source"], json!("return function() return ui.text 'two' end"));

    // (Deleted: the Dashboard falls back to its default.)
    let file = write_dashboard(&rig, "umi", "return function() return ui.text 'two' end");
    std::fs::remove_file(&file).unwrap();
    let gone = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = stream.next().await?;
            if frame["dashboard"]["state"] == json!("missing") {
                return Some(frame);
            }
        }
    })
    .await
    .expect("a missing frame")
    .expect("a frame");
    assert_eq!(gone["dashboard"]["state"], json!("missing"));
    rig.core.shutdown().await;
}

/// Issue #455: a bot opens a top-level conversation of its own, through the
/// engine's agent-facing `NewBotConversation`. The chat is the bot's, a
/// user-facing one (`BotChatKind::Chat`), runs the bot's binding, and records
/// which of the bot's chats opened it — engine-stamped provenance, never the
/// caller's word.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_opens_a_top_level_conversation_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig.bot_with_instructions("ada", "Be terse.").await;
    // A second chat the person made, so the bot has more than its main one to
    // open from.
    let second = rig.new_chat("ada").await;

    let opened = rig
        .as_agent(
            &second,
            methods::NEW_BOT_CONVERSATION,
            json!({ "title": "Invoice triage" }),
        )
        .await
        .expect("a bot's own conversation opens one");
    let chat_id = opened["chatId"]
        .as_str()
        .expect("the new chat's id")
        .to_string();
    assert_eq!(opened["created"], json!(true));

    let row = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(
        row.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat),
        "a bot-opened conversation is user-facing, not a thread"
    );
    assert_eq!(row.parent_chat_id, None, "it is top-level, not nested");
    assert_eq!(row.title.as_deref(), Some("Invoice triage"));
    assert_eq!(
        row.title_auto,
        Some(true),
        "a creation-time title stays updateable by the auto-titler"
    );
    assert_eq!(
        row.created_by_chat_id.as_deref(),
        Some(second.as_str()),
        "the chat that opened it is recorded, engine-stamped"
    );
    let home = zeron_engine::bots::BotStore::home_cwd("ada");
    assert_eq!(row.cwd.as_deref(), Some(home.as_str()));
    assert_eq!(
        row.config.as_ref().and_then(|c| c.model.as_deref()),
        Some("mock-1"),
        "it runs the bot's binding"
    );
    // The bot's main conversation did not move, and the new chat is one of the
    // bot's user-facing chats.
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id.as_deref(), Some(main.as_str()));
    assert!(row.is_bot_user_chat_of(&bot));

    // A retry naming the chat it made returns that chat, not a second one, and
    // reports it was not created again.
    let again = rig
        .as_agent(
            &second,
            methods::NEW_BOT_CONVERSATION,
            json!({ "chatId": chat_id }),
        )
        .await
        .expect("a retry");
    assert_eq!(again["chatId"], json!(chat_id));
    assert_eq!(again["created"], json!(false));

    rig.core.shutdown().await;
}

/// Issue #455: only a bot's own conversation opens one for it. A thread it
/// started carries the bot's id but is not where the person talks to the bot,
/// and a plain chat is nobody's conversation — both are refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_or_a_plain_chat_opens_no_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig.bot_with_instructions("ada", "Be terse.").await;

    // A thread of the bot: a child chat, refused as the caller's own
    // conversation.
    let thread = rig
        .as_agent(
            &main,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "sweep the pond" }),
        )
        .await
        .expect("spawnBotThread");
    let child = thread["childChatId"].as_str().expect("a child chat").to_string();
    let refused = rig
        .as_agent(
            &child,
            methods::NEW_BOT_CONVERSATION,
            json!({ "title": "another" }),
        )
        .await
        .expect_err("a thread is not the bot's own conversation");
    assert!(
        refused.contains("not ada's own chat") || refused.contains("not a bot's"),
        "{refused}"
    );

    // The person's own chat: no bot at all.
    let mine = rig.core.device_id.clone();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "mine",
            "deviceId": mine,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    let refused = rig
        .as_agent("mine", methods::NEW_BOT_CONVERSATION, json!({}))
        .await
        .expect_err("a person's chat opens none");
    assert!(refused.contains("isn't a bot's conversation"), "{refused}");

    rig.core.shutdown().await;
}

/// Issue #652 (ADR 0086): the old twelve-chat count cap is gone. Chats the
/// person opened count toward the bot's row, and the bot still opens more
/// past twelve — each one stamped with the calling chat as its opener.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_opens_more_than_twelve_conversations() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig.bot_with_instructions("ada", "Be terse.").await;

    // The person fills the row to the old cap (the main conversation is one,
    // plus these eleven), freely and without any opener stamp.
    for _ in 0..11 {
        let chat = rig.new_chat("ada").await;
        let row = rig.core.workspace.chat(&chat).unwrap().unwrap();
        assert_eq!(row.created_by_chat_id, None, "a person's chat records no opener");
    }
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    let held = rig
        .core
        .workspace
        .read_chats()
        .unwrap()
        .iter()
        .filter(|c| c.is_bot_user_chat_of(&bot))
        .count();
    assert_eq!(held, 12, "the row starts at the old cap");

    // The bot opens two more past the old cap: neither is refused, and both
    // record which chat opened them.
    for n in 0..2 {
        let opened = rig
            .as_agent(
                &main,
                methods::NEW_BOT_CONVERSATION,
                json!({ "title": format!("past the cap {n}") }),
            )
            .await
            .unwrap_or_else(|error| panic!("open {n} past the old cap: {error}"));
        assert_eq!(opened["created"], json!(true));
        let chat_id = opened["chatId"].as_str().expect("the new chat's id");
        let row = rig.core.workspace.chat(chat_id).unwrap().unwrap();
        assert_eq!(row.created_by_chat_id.as_deref(), Some(main.as_str()));
        assert!(row.is_bot_user_chat_of(&bot));
    }
    let held = rig
        .core
        .workspace
        .read_chats()
        .unwrap()
        .iter()
        .filter(|c| c.is_bot_user_chat_of(&bot))
        .count();
    assert_eq!(held, 14, "the bot holds more than twelve conversations");

    rig.core.shutdown().await;
}

/// Issue #652 (ADR 0086): the old three-a-day rate cap is gone. A bot opens
/// more than three conversations in the same day, and a person's own chat
/// neither counts nor blocks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_opens_more_than_three_conversations_in_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let main = rig.bot_with_instructions("ada", "Be terse.").await;

    // The person opens a chat: it records no opener and never counts.
    let person = rig.new_chat("ada").await;
    let row = rig.core.workspace.chat(&person).unwrap().unwrap();
    assert_eq!(row.created_by_chat_id, None, "a person's chat records no opener");

    // More than the old daily allowance, all in the same day.
    for n in 0..5 {
        let opened = rig
            .as_agent(&main, methods::NEW_BOT_CONVERSATION, json!({}))
            .await
            .unwrap_or_else(|error| panic!("open {n} of the day: {error}"));
        assert_eq!(opened["created"], json!(true));
        let chat_id = opened["chatId"].as_str().expect("the new chat's id");
        let row = rig.core.workspace.chat(chat_id).unwrap().unwrap();
        assert_eq!(row.created_by_chat_id.as_deref(), Some(main.as_str()));
    }

    // A retry naming the last chat still returns it instead of adding one.
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    let before = rig
        .core
        .workspace
        .read_chats()
        .unwrap()
        .iter()
        .filter(|c| c.is_bot_user_chat_of(&bot))
        .count();
    let opened = rig
        .as_agent(&main, methods::NEW_BOT_CONVERSATION, json!({}))
        .await
        .expect("a sixth conversation in the same day");
    let last = opened["chatId"].as_str().unwrap().to_string();
    let again = rig
        .as_agent(
            &main,
            methods::NEW_BOT_CONVERSATION,
            json!({ "chatId": last }),
        )
        .await
        .expect("a retry");
    assert_eq!(again["chatId"], json!(last));
    assert_eq!(again["created"], json!(false));
    let after = rig
        .core
        .workspace
        .read_chats()
        .unwrap()
        .iter()
        .filter(|c| c.is_bot_user_chat_of(&bot))
        .count();
    assert_eq!(after, before + 1, "only the sixth call added a chat; the retry added none");

    rig.core.shutdown().await;
}

/// Issue #659: a bot's optional zeron tool profile is stored on its row,
/// validated on write, and stamped into its run's MCP environment so the
/// server offers exactly the surface the engine recorded. Settings stays on
/// the full profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_zeron_tool_profile_is_configurable_and_reaches_its_runs() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    // A port so each run is stamped with the engine's MCP server and its env.
    rig.core.sessions.set_ipc_port(27699);
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;

    // A new bot is on the default profile: core tools only, the 21 optional
    // authoring tools off.
    assert!(rig.core.workspace.bot("ada").unwrap().unwrap().tool_profile.is_default());
    rig.send(&chat, "default surface").await;
    let env = rig.last_run().mcp.expect("Crosspond MCP server").env;
    assert_eq!(
        env.get(zeron_proto::McpServer::TOOL_PROFILE_ENV).map(String::as_str),
        Some("default")
    );
    assert!(
        !env.contains_key(zeron_proto::McpServer::TOOL_CATEGORIES_ENV),
        "default enables no optional category: {env:?}"
    );

    let updated = rig
        .rpc(
            methods::SET_BOT_TOOL_PROFILE,
            json!({ "botId": "ada", "categories": ["themes"] }),
        )
        .await
        .expect("setBotToolProfile");
    assert_eq!(updated["toolProfile"]["categories"], json!(["themes"]), "{updated}");

    let refused = rig
        .rpc(
            methods::SET_BOT_TOOL_PROFILE,
            json!({ "botId": "ada", "categories": ["bogus"] }),
        )
        .await
        .expect_err("unknown category");
    assert!(refused.contains("bogus") && refused.contains("themes"), "{refused}");
    assert_eq!(
        rig.core.workspace.bot("ada").unwrap().unwrap().tool_profile.categories,
        vec![zeron_proto::ZeronToolCategory::Themes],
        "a refused write leaves the row alone"
    );

    rig.rpc(
        methods::SET_BOT_TOOL_PROFILE,
        json!({ "botId": "ada", "profile": "full" }),
    )
    .await
    .expect("full profile");
    assert_eq!(
        rig.core.workspace.bot("ada").unwrap().unwrap().tool_profile,
        zeron_proto::BotToolProfile::full()
    );
    rig.send(&chat, "full surface").await;
    let env = rig.last_run().mcp.expect("Crosspond MCP server").env;
    assert_eq!(
        env.get(zeron_proto::McpServer::TOOL_PROFILE_ENV).map(String::as_str),
        Some("full")
    );
    assert_eq!(
        env.get(zeron_proto::McpServer::TOOL_CATEGORIES_ENV).map(String::as_str),
        Some("plugins,templates,themes")
    );

    // Naming categories alone narrows a `full` bot to exactly those categories
    // (no longer all 21), and `profile: default` clears any remaining ones.
    rig.rpc(
        methods::SET_BOT_TOOL_PROFILE,
        json!({ "botId": "ada", "categories": ["themes"] }),
    )
    .await
    .expect("narrow full profile to themes");
    assert_eq!(
        rig.core.workspace.bot("ada").unwrap().unwrap().tool_profile,
        zeron_proto::BotToolProfile::with_categories(&[zeron_proto::ZeronToolCategory::Themes])
    );
    rig.rpc(
        methods::SET_BOT_TOOL_PROFILE,
        json!({ "botId": "ada", "profile": "default" }),
    )
    .await
    .expect("reset to default profile");
    let reset = rig.core.workspace.bot("ada").unwrap().unwrap().tool_profile;
    assert!(reset.is_default(), "default profile clears existing categories: {reset:?}");
    assert!(!reset.allows(zeron_proto::ZeronToolCategory::Themes));
    rig.send(&chat, "reset surface").await;
    let env = rig.last_run().mcp.expect("Crosspond MCP server").env;
    assert_eq!(
        env.get(zeron_proto::McpServer::TOOL_PROFILE_ENV).map(String::as_str),
        Some("default")
    );
    assert!(
        !env.contains_key(zeron_proto::McpServer::TOOL_CATEGORIES_ENV),
        "reset default enables no optional category: {env:?}"
    );

    // Settings is seeded (and repaired) on the full profile so it keeps the
    // authoring tools it needs.
    assert_eq!(
        rig.core.workspace.bot("settings").unwrap().unwrap().tool_profile,
        zeron_proto::BotToolProfile::full()
    );
    rig.core.shutdown().await;
}

#[tokio::test]
async fn usage_is_recorded_locally_and_survives_conversation_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.bot_with_instructions("ada", "Be terse.").await;
    rig.send(&chat, "record some usage").await;
    let report = rig
        .rpc(methods::GET_USAGE_REPORT, json!({ "timezone": "UTC", "days": 30 }))
        .await
        .expect("GetUsageReport");
    let records = report["totals"]["records"].as_u64().unwrap_or(0);
    assert!(records >= 1, "usage event was not recorded: {report}");
    let active = report["totals"]["activeTokens"].as_u64().unwrap_or(0);
    assert_eq!(active, 1_000 + 500 + 200);
    assert!(report["totals"]["costUsd"].as_f64().unwrap_or(0.0) > 0.0);
    // Bot attribution comes from the chat row.
    assert_eq!(report["bots"][0]["botId"], json!("ada"));

    // Deleting the conversation removes its docs and rows, not its usage.
    rig.rpc(methods::MUTATE, json!({ "op": "deleteChat", "chatId": chat }))
        .await
        .expect("deleteChat");
    let after = rig
        .rpc(methods::GET_USAGE_REPORT, json!({ "timezone": "UTC", "days": 30 }))
        .await
        .expect("GetUsageReport after delete");
    assert_eq!(after["totals"]["records"].as_u64(), Some(records));
    assert_eq!(after["totals"]["activeTokens"].as_u64(), Some(active));
    rig.core.shutdown().await;
}
