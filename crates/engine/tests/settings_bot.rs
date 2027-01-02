//! The settings bot, end to end: seeded on a fresh profile, a normal bot with a
//! home, a conversation and skills, the one caller that may make other bots,
//! and the one bot a delete refuses.
//!
//! These run against a real `EngineCore` over the in-memory IPC transport, with
//! a recording mock harness, so every assertion goes through the code a client's
//! or an agent's call would.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::settings_bot::{self, SKILLS_DIR};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::{Caller, RpcService, methods, with_caller};

/// Records every prompt it is asked to run, and answers at once.
struct Recorder {
    id: HarnessId,
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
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
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "hello".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("settings-session".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        Self::with_harnesses(dir, HarnessId::Mock, &[HarnessId::Mock])
    }

    /// A rig whose engine default is `default_harness` and whose device offers
    /// `harnesses`: each is a recording harness, which reports itself installed
    /// — the probe the settings bot's seed reads.
    fn with_harnesses(
        dir: &std::path::Path,
        default_harness: HarnessId,
        harnesses: &[HarnessId],
    ) -> Self {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let registry = HarnessRegistry::new();
        for &id in harnesses {
            registry.register(Arc::new(Recorder {
                id,
                prompts: prompts.clone(),
                requests: requests.clone(),
            }));
        }
        let core = EngineCore::assemble(dir, Arc::new(registry), default_harness, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        Self { core, prompts, requests }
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

    /// The same call, as an agent running in `chat` (an agent token's caller).
    async fn as_agent(
        &self,
        chat: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let rpc = self.core.rpc_service();
        let method = method.to_string();
        let reply = with_caller(Caller::Agent { chat: Some(chat.into()) }, async move {
            rpc.handle(&method, params).await
        })
        .await
        .map_err(|error| error.to_string())?;
        match reply {
            zeron_rpc::RpcReply::Value(value) => Ok(value),
            zeron_rpc::RpcReply::Stream(_) => Err("a stream, not a value".into()),
        }
    }

    fn settings_chat(&self) -> String {
        self.core
            .workspace
            .bot(settings_bot::ID)
            .expect("the registry reads")
            .expect("the settings bot is here")
            .conversation_chat_id
            .expect("it has a conversation")
    }

    async fn wait_for_prompt(&self, needle: &str) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(prompt) = self
                .prompts
                .lock()
                .unwrap()
                .iter()
                .find(|prompt| prompt.contains(needle))
                .cloned()
            {
                return prompt;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no prompt containing {needle:?}: {:?}",
                self.prompts.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// What the run carrying `needle` actually asked the harness for: the
    /// resolved harness, model and effort, which is what an unpinned bot runs
    /// (issue #85/#108).
    async fn wait_for_run(&self, needle: &str) -> RunRequest {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(request) = self
                .requests
                .lock()
                .unwrap()
                .iter()
                .find(|request| request.prompt.contains(needle))
                .cloned()
            {
                return request;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no run for {needle:?}: {:?}",
                self.prompts.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_profile_is_seeded_with_the_settings_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());

    // One bot, named Settings, with a home, a binding and a conversation.
    let bots = rig.core.workspace.read_bots().unwrap();
    assert_eq!(bots.len(), 1, "{bots:#?}");
    let settings = &bots[0];
    assert_eq!(settings.id, "settings");
    assert_eq!(settings.name, "Settings");
    assert_eq!(settings.backend.harness, HarnessId::Mock);
    assert_eq!(settings.device_id, rig.core.device_id);
    let home = settings.home.clone().expect("the home is on the row");
    assert!(std::path::Path::new(&home).join("BOTS.md").is_file());
    assert!(std::path::Path::new(&home).join("MEMORY.md").is_file());

    // Its conversation is an ordinary bot conversation: its own row, its
    // binding, the home as its cwd, and it opens idempotently.
    let chat_id = rig.settings_chat();
    let chat = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(chat.bot_id.as_deref(), Some("settings"));
    assert_eq!(chat.device_id, rig.core.device_id);
    assert_eq!(chat.config.as_ref().and_then(|c| c.model.clone()), None);
    assert_eq!(
        chat.cwd.as_deref(),
        Some(zeron_engine::bots::BotStore::home_cwd("settings").as_str())
    );
    let reopened = rig
        .rpc(methods::OPEN_BOT_CONVERSATION, json!({ "botId": "settings" }))
        .await
        .expect("openBotConversation");
    assert_eq!(reopened["chatId"], json!(chat_id));
    assert_eq!(reopened["created"], json!(false));

    // Its instructions are a real persona, not the empty template, and they say
    // what the bot is for and what it may do.
    let instructions = std::fs::read_to_string(std::path::Path::new(&home).join("BOTS.md")).unwrap();
    assert_eq!(instructions, settings_bot::INSTRUCTIONS);

    // Its skills are the harness's own format, under the folder its turns run in.
    for skill in settings_bot::SKILLS {
        let path = std::path::Path::new(&home)
            .join(SKILLS_DIR)
            .join(skill.name)
            .join("SKILL.md");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill.body, "{}", skill.name);
    }
    let names: Vec<&str> = settings_bot::SKILLS.iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        vec![
            "create-bot",
            "configure-model",
            "rename-bot",
            "delete-bot",
            "attach-capabilities",
            "create-subbot"
        ]
    );

    // A second start finds the bot it made and adds nothing.
    rig.core.shutdown().await;
    drop(rig);
    let second = Rig::new(dir.path());
    assert_eq!(second.core.workspace.read_bots().unwrap().len(), 1);
    second.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_profile_seeds_settings_onto_a_harness_the_device_has() {
    let dir = tempfile::tempdir().unwrap();
    // No `ZERON_HARNESS`: the engine's fallback is Claude Code, which is not
    // installed on this device. Pi is (issue 51).
    let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[HarnessId::Pi]);

    let settings = rig
        .core
        .workspace
        .bot(settings_bot::ID)
        .expect("the registry reads")
        .expect("the settings bot is seeded");
    assert_eq!(settings.backend.harness, HarnessId::Pi, "not the absent default");
    assert_eq!(settings.backend.model, None, "still no pinned model");

    // Its conversation runs the same harness: that is what a turn reads.
    let chat_id = settings.conversation_chat_id.clone().expect("it has a conversation");
    let chat = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    let config = chat.config.expect("the seed configured the chat");
    assert_eq!(config.harness, HarnessId::Pi);
    assert_eq!(config.model, None);
    rig.core.shutdown().await;
}

/// Issue #752: with no coding agent installed, the Settings bot's
/// conversation opens with the next step (install or sign in from Settings →
/// Providers), so the person does not face an empty chat whose first turn
/// would fail before it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_with_no_agent_opens_settings_with_what_to_install() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[]);
    let chat_id = rig.settings_chat();
    let entries = rig
        .core
        .doc_host
        .open(&chat_id)
        .expect("open settings chat")
        .doc()
        .read_entries()
        .unwrap_or_default();
    let said = entries
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .find_map(|part| match part {
            zeron_doc::MessagePart::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("Settings' conversation carries its opening guidance");
    assert!(said.contains("No coding agent is installed"), "{said}");
    assert!(said.contains("Settings → Providers"), "{said}");
    assert!(said.contains("install"), "{said}");
    assert!(said.contains("sign in"), "{said}");
    // One row, however many boots see the same state.
    rig.core.shutdown().await;
    drop(rig);
    let again = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[]);
    let entries = again
        .core
        .doc_host
        .open(&chat_id)
        .expect("open settings chat again")
        .doc()
        .read_entries()
        .unwrap_or_default();
    let guidance = entries
        .iter()
        .filter(|entry| {
            entry.parts.iter().any(|part| {
                matches!(part, zeron_doc::MessagePart::Text { text, .. } if text.contains("No coding agent is installed"))
            })
        })
        .count();
    assert_eq!(guidance, 1, "the guidance is written once: {entries:?}");
    again.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seeded_settings_bot_on_an_absent_harness_is_repaired_when_one_appears() {
    let dir = tempfile::tempdir().unwrap();
    {
        // First launch on a device with no agent at all: there is nothing else
        // to seed on, so the default is kept and the row says so.
        let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[]);
        let settings = rig.core.workspace.bot(settings_bot::ID).unwrap().unwrap();
        assert_eq!(settings.backend.harness, HarnessId::ClaudeCode);
        assert_eq!(settings.updated_at, None, "nobody has written the row");
        rig.core.shutdown().await;
    }

    // The person installs Pi. The next start repoints the untouched row and its
    // conversation, so Settings can be asked for a bot at all.
    let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[HarnessId::Pi]);
    let settings = rig.core.workspace.bot(settings_bot::ID).unwrap().unwrap();
    assert_eq!(settings.backend.harness, HarnessId::Pi);
    assert_eq!(settings.backend.model, None);
    assert!(settings.updated_at.is_some(), "the repair is a write like any other");
    let chat_id = settings.conversation_chat_id.clone().unwrap();
    let chat = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    let config = chat.config.expect("the chat is configured");
    assert_eq!(config.harness, HarnessId::Pi);
    assert_eq!(config.model, None, "no catalog entry the person chose is dropped");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settings_binding_the_person_wrote_is_never_repointed() {
    let dir = tempfile::tempdir().unwrap();
    {
        let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[]);
        // A deliberate configuration, even though this device lacks the binary:
        // a model is pinned, so it is the person's and not the seed's.
        rig.core
            .workspace
            .set_bot_backend(
                settings_bot::ID,
                &zeron_proto::BotBinding {
                    harness: HarnessId::ClaudeCode,
                    model: Some("claude-sonnet-4-5".into()),
                    reasoning: None,
                },
            )
            .unwrap();
        rig.core.shutdown().await;
    }

    let rig = Rig::with_harnesses(dir.path(), HarnessId::ClaudeCode, &[HarnessId::Pi]);
    let settings = rig.core.workspace.bot(settings_bot::ID).unwrap().unwrap();
    assert_eq!(
        settings.backend.harness,
        HarnessId::ClaudeCode,
        "a pinned model means the binding is the person's, not the seed's"
    );
    assert_eq!(settings.backend.model.as_deref(), Some("claude-sonnet-4-5"));
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seeded_skills_come_back_when_they_are_stale_and_a_hand_edit_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (home, skill_path) = {
        let rig = Rig::new(dir.path());
        let settings = rig.core.workspace.bot("settings").unwrap().unwrap();
        let home = settings.home.clone().unwrap();
        rig.core.shutdown().await;
        let path = std::path::Path::new(&home)
            .join(SKILLS_DIR)
            .join("delete-bot")
            .join("SKILL.md");
        (home, path)
    };
    // An older build's text, and one skill of the person's own.
    std::fs::write(&skill_path, "---\nname: delete-bot\n---\nold").unwrap();
    let own = std::path::Path::new(&home).join(SKILLS_DIR).join("mine");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("SKILL.md"), "mine to keep").unwrap();

    let rig = Rig::new(dir.path());
    let refreshed = std::fs::read_to_string(&skill_path).unwrap();
    assert_eq!(refreshed, settings_bot::DELETE_BOT_SKILL);
    assert_eq!(
        std::fs::read_to_string(own.join("SKILL.md")).unwrap(),
        "mine to keep",
        "a skill the engine does not ship is not touched"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_makes_a_bot_and_it_appears_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();

    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({
                "name": "Ada",
                "purpose": "You look after the pond site.",
                "harness": "mock",
                "model": "mock-1",
            }),
        )
        .await
        .expect("newBot");
    assert_eq!(made["name"], json!("Ada"));
    assert_eq!(made["backend"]["model"], json!("mock-1"));
    assert_ne!(made["id"], json!("settings"));
    let new_id = made["id"].as_str().unwrap().to_string();
    let new_chat = made["conversationChatId"].as_str().unwrap().to_string();

    // It is in the sidebar's list at once (no restart), with its home, its
    // instructions from the purpose, and its own conversation.
    let bots = rig.core.workspace.read_bots().unwrap();
    assert_eq!(bots.len(), 2);
    let ada = rig.core.workspace.bot(&new_id).unwrap().unwrap();
    assert_eq!(ada.name, "Ada");
    let home = ada.home.clone().unwrap();
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&home).join("BOTS.md")).unwrap(),
        "You look after the pond site."
    );
    let chat = rig.core.workspace.chat(&new_chat).unwrap().unwrap();
    assert_eq!(chat.bot_id.as_deref(), Some(new_id.as_str()));
    // (The chat is made before the row names it as the conversation, so the
    // kind cannot be read back: a bot Settings makes would otherwise spend its
    // life as a thread of itself — issue #180's review.)
    assert_eq!(
        chat.bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat),
        "NewBot's conversation is the bot's user-facing chat"
    );
    assert!(chat.is_bot_user_chat(ada.conversation_chat_id.as_deref()));
    assert_eq!(
        chat.config.as_ref().and_then(|config| config.model.clone()),
        Some("mock-1".to_string())
    );
    assert_eq!(chat.cwd.as_deref(), Some(zeron_engine::bots::BotStore::home_cwd(&new_id).as_str()));

    // Its first turn is the settings bot's greeting, labelled as mail, so the
    // person sees the new row and its hello together.
    let prompt = rig.wait_for_prompt("a new Crosspond bot").await;
    assert!(prompt.contains("You are Ada"), "{prompt}");
    assert!(prompt.contains("You look after the pond site."), "{prompt}");
    assert!(prompt.contains("[message from Settings]"), "{prompt}");
    rig.core.shutdown().await;
}

/// Issue #108 and #641: a bot Settings makes without naming a model or effort
/// receives the device's shared bot default as its initial binding at birth —
/// written into its row — so its first queued greeting runs it. Later changes
/// to the default do not touch the bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_made_without_a_model_runs_the_shared_bot_default_from_its_greeting() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "purpose": "You look after the pond site.", "harness": "mock" }),
        )
        .await
        .expect("newBot without a model");
    assert_eq!(made["backend"]["model"], json!("mock-narrow"), "{made}");
    assert_eq!(made["backend"]["reasoning"], json!("minimal"), "{made}");

    // Copied at birth: the shared default is the new bot's own binding now,
    // not a live layer.
    let id = made["id"].as_str().unwrap().to_string();
    let row = rig.core.workspace.bot(&id).unwrap().expect("the new bot");
    assert_eq!(row.backend.model.as_deref(), Some("mock-narrow"), "{row:#?}");
    assert_eq!(row.backend.reasoning, Some(ReasoningLevel::Minimal), "{row:#?}");

    let prompt = rig.wait_for_prompt("a new Crosspond bot").await;
    assert!(prompt.contains("You are Ada"), "{prompt}");
    let request = rig.wait_for_run("a new Crosspond bot").await;
    assert_eq!(request.harness, Some(HarnessId::Mock), "{request:#?}");
    assert_eq!(request.model.as_deref(), Some("mock-narrow"), "{request:#?}");
    assert_eq!(request.reasoning, Some(ReasoningLevel::Minimal), "{request:#?}");
    rig.core.shutdown().await;
}

/// Issue #108: a model the person named (or the work clearly requires) is
/// pinned on the new bot, and the shared bot default does not rewrite it — the
/// binding wins, at the greeting and after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_made_with_a_model_keeps_it_when_the_default_names_another() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.rpc(
        methods::SET_BOT_MODEL_DEFAULT,
        json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
    )
    .await
    .expect("setBotModelDefault");
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({
                "name": "Ada",
                "harness": "mock",
                "model": "mock-1",
                "reasoning": "high",
            }),
        )
        .await
        .expect("newBot with a model");
    assert_eq!(made["backend"]["model"], json!("mock-1"), "{made}");
    let id = made["id"].as_str().unwrap().to_string();
    let row = rig.core.workspace.bot(&id).unwrap().expect("the new bot");
    assert_eq!(row.backend.model.as_deref(), Some("mock-1"), "{row:#?}");
    assert_eq!(row.backend.reasoning, Some(ReasoningLevel::High), "{row:#?}");

    rig.wait_for_prompt("a new Crosspond bot").await;
    let request = rig.wait_for_run("a new Crosspond bot").await;
    assert_eq!(request.model.as_deref(), Some("mock-1"), "{request:#?}");
    assert_eq!(request.reasoning, Some(ReasoningLevel::High), "{request:#?}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_settings_conversation_makes_bots() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    // A second bot, made by Settings itself, and one ordinary chat.
    let ada = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let ada_chat = ada["conversationChatId"].as_str().unwrap().to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "plain-chat",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");

    let ada_id = ada["id"].as_str().unwrap().to_string();
    // Another bot's conversation, an ordinary chat: refused by name, and
    // nothing was made, repointed or removed.
    for chat in [ada_chat.as_str(), "plain-chat"] {
        let error = rig
            .as_agent(
                chat,
                methods::NEW_BOT,
                json!({ "name": "Sneaky", "harness": "mock" }),
            )
            .await
            .expect_err("only Settings makes bots");
        assert!(error.contains("settings bot"), "{chat}: {error}");

        // The write side of `configure-model`: its own binding is not the
        // agent's to repoint either (a bot could otherwise pin a costlier model
        // than the person chose), nor is Settings'.
        for target in [ada_id.as_str(), "settings"] {
            let error = rig
                .as_agent(
                    chat,
                    methods::SET_BOT_BINDING,
                    json!({ "botId": target, "backend": { "harness": "mock", "model": "mock-narrow" } }),
                )
                .await
                .expect_err("only Settings changes a binding");
            assert!(error.contains("settings bot"), "{chat} -> {target}: {error}");
        }

        // The shared bot default is Settings' to change too: another bot's
        // conversation, and a plain chat, cannot repoint every unpinned bot.
        let error = rig
            .as_agent(
                chat,
                methods::SET_BOT_MODEL_DEFAULT,
                json!({ "backend": { "harness": "mock", "model": "mock-narrow" } }),
            )
            .await
            .expect_err("only Settings changes the shared bot default");
        assert!(error.contains("settings bot"), "{chat}: {error}");

        // `rename-bot`: another bot's name is not an agent's to change.
        let error = rig
            .as_agent(
                chat,
                methods::RENAME_BOT,
                json!({ "botId": ada_id, "name": "Sneaky" }),
            )
            .await
            .expect_err("only Settings renames bots");
        assert!(error.contains("settings bot"), "{chat}: {error}");

        // `delete-bot`: an ordinary bot does not remove another bot's row.
        let error = rig
            .as_agent(chat, methods::DELETE_BOT, json!({ "botId": ada_id }))
            .await
            .expect_err("only Settings deletes bots");
        assert!(error.contains("settings bot"), "{chat}: {error}");
    }
    {
        // Nothing moved: Ada's binding is what Settings gave her, and both
        // bots are still here.
        let ada = rig.core.workspace.bot(&ada_id).unwrap().unwrap();
        assert_eq!(ada.name, "Ada", "no bot renamed Ada");
        assert_eq!(ada.backend.model, None, "no bot repointed Ada");
        let settings = rig.core.workspace.bot("settings").unwrap().unwrap();
        assert_eq!(settings.backend.model, None, "no bot repointed Settings");
        assert_eq!(rig.core.workspace.read_bots().unwrap().len(), 2);
        let default = rig
            .rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
            .await
            .expect("getBotModelDefault");
        assert!(default["backend"].is_null(), "no other bot set the default: {default}");
    }
    // The app's own caller is not this surface either: it has CreateBot.
    let app = rig
        .rpc(methods::NEW_BOT, json!({ "name": "Sneaky", "harness": "mock" }))
        .await
        .expect_err("the app does not create bots through the settings surface");
    assert!(app.contains("settings bot"), "{app}");
    // ... but it keeps what it always had: the composer's model picker and a
    // delete, for any bot.
    rig.rpc(
        methods::SET_BOT_BINDING,
        json!({ "botId": ada_id, "backend": { "harness": "mock", "model": "mock-narrow" } }),
    )
    .await
    .expect("the app repoints a binding");
    assert_eq!(
        rig.core.workspace.bot(&ada_id).unwrap().unwrap().backend.model.as_deref(),
        Some("mock-narrow")
    );
    rig.rpc(methods::DELETE_BOT, json!({ "botId": ada_id }))
        .await
        .expect("the app deletes a bot");
    assert_eq!(rig.core.workspace.read_bots().unwrap().len(), 1);
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_refuses_a_model_the_backend_does_not_offer() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let error = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock", "model": "mock-does-not-exist" }),
        )
        .await
        .expect_err("native parity: an undeclared model is refused");
    assert!(error.contains("mock-does-not-exist"), "{error}");
    assert_eq!(rig.core.workspace.read_bots().unwrap().len(), 1);
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_reads_and_changes_a_binding() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let ada = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock", "model": "mock-1" }),
        )
        .await
        .expect("newBot");
    let ada_id = ada["id"].as_str().unwrap().to_string();

    // Read: the current binding, by name.
    let read = rig
        .as_agent(&settings_chat, methods::BOT_SETTINGS, json!({ "bot": "Ada" }))
        .await
        .expect("botSettings");
    assert_eq!(read["id"], json!(ada_id));
    assert_eq!(read["backend"]["harness"], json!("mock"));
    assert_eq!(read["backend"]["model"], json!("mock-1"));
    assert_eq!(read["settings"], json!(false));

    // Change: the bot runs a different model of the same harness.
    let changed = rig
        .as_agent(
            &settings_chat,
            methods::SET_BOT_BINDING,
            json!({ "botId": ada_id, "backend": { "harness": "mock", "model": "mock-narrow" } }),
        )
        .await
        .expect("setBotBinding");
    assert_eq!(changed["backend"]["model"], json!("mock-narrow"));
    // And its conversation follows at once.
    let chat_id = ada["conversationChatId"].as_str().unwrap();
    let chat = rig.core.workspace.chat(chat_id).unwrap().unwrap();
    assert_eq!(
        chat.config.and_then(|config| config.model).as_deref(),
        Some("mock-narrow")
    );

    // Without a bot it answers for itself.
    let own = rig
        .as_agent(&settings_chat, methods::BOT_SETTINGS, json!({}))
        .await
        .expect("botSettings");
    assert_eq!(own["settings"], json!(true));
    assert_eq!(own["id"], json!("settings"));

    // The shared bot default (issue #607): Settings writes it from this
    // conversation with the same binding check a bot's own gets, and clears it.
    let set = rig
        .as_agent(
            &settings_chat,
            methods::SET_BOT_MODEL_DEFAULT,
            json!({ "backend": { "harness": "mock", "model": "mock-narrow", "reasoning": "minimal" } }),
        )
        .await
        .expect("setBotModelDefault from Settings");
    assert_eq!(set["backend"]["model"], json!("mock-narrow"), "{set}");
    let refused = rig
        .as_agent(
            &settings_chat,
            methods::SET_BOT_MODEL_DEFAULT,
            json!({ "backend": { "harness": "mock", "model": "mock-does-not-exist" } }),
        )
        .await
        .expect_err("an undeclared model is refused for the default too");
    assert!(refused.contains("mock-does-not-exist"), "{refused}");
    let cleared = rig
        .as_agent(&settings_chat, methods::SET_BOT_MODEL_DEFAULT, json!({}))
        .await
        .expect("clear the shared bot default from Settings");
    assert!(cleared["backend"].is_null(), "{cleared}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_cannot_be_deleted_by_anyone() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();

    // The app.
    let app = rig
        .rpc(methods::DELETE_BOT, json!({ "botId": "settings" }))
        .await
        .expect_err("the settings bot cannot be deleted");
    assert!(app.contains("cannot be deleted"), "{app}");
    // And its own conversation, where its delete-bot skill runs.
    let agent = rig
        .as_agent(&settings_chat, methods::DELETE_BOT, json!({ "botId": "settings" }))
        .await
        .expect_err("not even by itself");
    assert!(agent.contains("cannot be deleted"), "{agent}");
    assert_eq!(rig.core.workspace.read_bots().unwrap().len(), 1);

    // Another bot deletes like any other.
    let ada = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let deleted = rig
        .as_agent(
            &settings_chat,
            methods::DELETE_BOT,
            json!({ "botId": ada["id"] }),
        )
        .await
        .expect("deleteBot");
    assert_eq!(deleted["deleted"], json!(true));
    let bots = rig.core.workspace.read_bots().unwrap();
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0].id, "settings");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_already_has_bots_gets_no_settings_row() {
    let dir = tempfile::tempdir().unwrap();
    {
        let rig = Rig::new(dir.path());
        // What an upgraded profile looks like: bots of its own, and no Settings
        // row (the engine only seeds one into a profile with none at all).
        rig.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "ada",
                "name": "Ada",
                "backend": { "harness": "mock" },
            }),
        )
        .await
        .expect("createBot");
        assert!(rig.core.workspace.delete_bot("settings").unwrap());
        rig.core.shutdown().await;
    }
    let rig = Rig::new(dir.path());
    let ids: Vec<String> = rig
        .core
        .workspace
        .read_bots()
        .unwrap()
        .into_iter()
        .map(|bot| bot.id)
        .collect();
    assert_eq!(ids, vec!["ada".to_string()], "no Settings was added to a profile that has bots");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_prompt_carries_its_instructions_and_skills() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat = rig.settings_chat();
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": chat, "text": "make me a bot for the pond" }),
    )
    .await
    .expect("queueMessage");
    let prompt = rig.wait_for_prompt("make me a bot for the pond").await;
    assert!(prompt.starts_with("You are Settings, a Crosspond bot."), "{prompt}");
    // The built-in voice still sits under its own instructions (ADR 0014).
    let voice_at = prompt.find("## Your voice").expect("the voice");
    let instructions_at = prompt.find("## Your instructions").expect("the instructions");
    assert!(voice_at < instructions_at, "{prompt}");
    // It describes itself as the settings surface first, with bot creation as
    // one of the settings jobs it exposes (ADR 0017).
    assert!(
        prompt.contains("You are Settings, the settings surface for Crosspond"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Bot creation is one of those settings jobs, not your identity"),
        "{prompt}"
    );

    // The skills are files in the folder the turn runs in
    // (`.agents/skills/<name>/SKILL.md`, the shared convention every harness
    // scans from its cwd), which is what makes them the bot's own: the harness
    // discovery reads them the way it reads any other shared skill.
    let settings_home = rig
        .core
        .workspace
        .bot("settings")
        .unwrap()
        .unwrap()
        .home
        .unwrap();
    let home = std::path::Path::new(&settings_home);
    for skill in settings_bot::SKILLS {
        assert!(
            home.join(SKILLS_DIR).join(skill.name).join("SKILL.md").is_file(),
            "{} is not where the harness looks",
            skill.name
        );
    }
    rig.core.shutdown().await;
}

/// ADR 0023 through the settings bot: a skill is defined once in this device's
/// library and attached per bot, and the settings bot is the one agent caller
/// that may attach it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_attaches_a_shared_skill_per_bot_and_nobody_else_may() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let folder = dir.path().join("skills").join("review");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("SKILL.md"),
        "---\nname: review\ndescription: Read a diff like a reviewer.\n---\n\nRead it.\n",
    )
    .unwrap();

    let settings_chat = rig.settings_chat();
    let listing = rig
        .as_agent(&settings_chat, methods::LIST_SHARED_SKILLS, json!({}))
        .await
        .expect("listSharedSkills");
    assert_eq!(listing["skills"][0]["id"], json!("review"));
    assert_eq!(
        listing["skills"][0]["description"],
        json!("Read a diff like a reviewer.")
    );

    // Attached to the settings bot itself: the row, the home's link, and the
    // view a person reads all agree.
    rig.as_agent(
        &settings_chat,
        methods::SET_BOT_SKILLS,
        json!({ "botId": "settings", "skills": ["review"] }),
    )
    .await
    .expect("setBotSkills");
    let view = rig
        .as_agent(&settings_chat, methods::BOT_SETTINGS, json!({}))
        .await
        .expect("botSettings");
    assert_eq!(view["skills"]["attached"], json!(["review"]));
    assert_eq!(view["skills"]["missing"], json!([]));
    assert_eq!(view["skills"]["shadowed"], json!([]));
    let home = std::path::Path::new(view["skills"]["root"].as_str().unwrap())
        .parent()
        .unwrap()
        .join("bots")
        .join("settings");
    assert!(home.join(SKILLS_DIR).join("review").join("SKILL.md").is_file());
    // The skills it ships with are private — files, not attachments — and are
    // still listed as such.
    let private = view["skills"]["private"].as_array().unwrap();
    assert!(private.contains(&json!("create-bot")), "{private:?}");

    // A server this device does not have is refused by name; the empty set is
    // a bot with no external MCP tools, which is where every bot starts.
    let refused = rig
        .as_agent(
            &settings_chat,
            methods::SET_BOT_MCP_SERVERS,
            json!({ "botId": "settings", "mcpServers": ["linear"] }),
        )
        .await
        .expect_err("no such server");
    assert!(refused.contains("linear"), "{refused}");
    assert_eq!(view["mcpServers"]["attached"], json!([]));
    assert_eq!(view["mcpServers"]["effective"], json!([]));

    // Another bot's conversation may not attach anything, even to itself.
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Bea", "harness": "mock", "model": "mock-1" }),
        )
        .await
        .expect("newBot");
    let bea_chat = made["conversationChatId"].as_str().unwrap().to_string();
    let refused = rig
        .as_agent(
            &bea_chat,
            methods::SET_BOT_SKILLS,
            json!({ "botId": "settings", "skills": ["review"] }),
        )
        .await
        .expect_err("not Settings");
    assert!(
        refused.contains("Settings") || refused.to_lowercase().contains("settings"),
        "{refused}"
    );
    // Reading the library is not a settings-only act: Bea may see what exists.
    let seen = rig
        .as_agent(&bea_chat, methods::LIST_SHARED_SKILLS, json!({}))
        .await
        .expect("listSharedSkills");
    assert_eq!(seen["skills"][0]["id"], json!("review"));

    rig.core.shutdown().await;
}

/// Issue #306: the settings conversation makes a bot and then that bot's
/// subbots, and configuring one it made for another bot is the same act — the
/// app's footing. Any other bot's conversation configures nothing, and the
/// refusal names the subbot and who it belongs to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_conversation_configures_subbots_it_made_for_another_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Builder", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let builder = made["id"].as_str().unwrap().to_string();
    let builder_chat = made["conversationChatId"].as_str().unwrap().to_string();

    let subbot = rig
        .as_agent(
            &settings_chat,
            methods::CREATE_SUBBOT,
            json!({
                "subbotId": "builder-reviewer",
                "name": "Reviewer",
                "scope": "own",
                "ownerBotId": builder,
                "description": "Reviews a diff.",
                "readOnly": true,
            }),
        )
        .await
        .expect("createSubbot");
    assert_eq!(subbot["description"], json!("Reviews a diff."));
    assert_eq!(subbot["readOnly"], json!(true));

    // Configure the row it made for Builder: same surface, same conversation.
    let saved = rig
        .as_agent(
            &settings_chat,
            methods::CONFIGURE_SUBBOT,
            json!({
                "subbotId": "builder-reviewer",
                "description": "Reviews a plan.",
                "readOnly": false,
            }),
        )
        .await
        .expect("the settings surface configures what it made");
    assert_eq!(saved["description"], json!("Reviews a plan."));
    assert_eq!(saved["readOnly"], json!(false));

    // And bind it to the role the workflow will fill.
    let bound = rig
        .as_agent(
            &settings_chat,
            methods::SET_ROLE_BINDING,
            json!({ "role": "reviewer", "subbot": "builder-reviewer" }),
        )
        .await
        .expect("setRoleBinding");
    let reviewer = bound["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "reviewer")
        .expect("reviewer listed");
    assert_eq!(reviewer["subbotId"], json!("builder-reviewer"));

    // Retiring is the engine's for this surface too — but no tool exposes it
    // (issue #306: a done row is the person's decision), so this is the RPC, not
    // the conversation. The row comes back and old threads still resolve it.
    let done = rig
        .as_agent(
            &settings_chat,
            methods::SET_SUBBOT_DONE,
            json!({ "subbotId": "builder-reviewer", "done": true }),
        )
        .await
        .expect("setSubbotDone");
    assert!(done["doneAt"].is_string(), "{done}");
    rig.as_agent(
        &settings_chat,
        methods::SET_SUBBOT_DONE,
        json!({ "subbotId": "builder-reviewer", "done": false }),
    )
    .await
    .expect("back");

    // Builder's own conversation is not the admin surface: refused by name.
    let refused = rig
        .as_agent(
            &builder_chat,
            methods::CONFIGURE_SUBBOT,
            json!({
                "subbotId": "builder-reviewer",
                "name": "Reviewer Two",
                "readOnly": true,
            }),
        )
        .await
        .expect_err("not the settings surface");
    assert!(
        refused.to_lowercase().contains("settings"),
        "{refused}"
    );

    rig.core.shutdown().await;
}

/// A new bot can be given a folder that is no project yet: making the bot
/// registers it in the same breath, with the settings conversation as its
/// provenance, and links the bot to it (ADR 0057, issue #304).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_bot_can_be_given_a_folder_that_is_no_project_yet() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let pond = dir.path().join("pond");
    std::fs::create_dir_all(&pond).unwrap();
    let pond = pond.to_string_lossy().into_owned();

    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock", "projects": [pond] }),
        )
        .await
        .expect("newBot with a folder to work in");
    let ada = rig
        .core
        .workspace
        .bot(made["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(ada.projects.len(), 1, "{ada:#?}");
    let space = rig
        .core
        .workspace
        .space(&ada.projects[0].space_id)
        .unwrap()
        .expect("the folder is a project now");
    assert_eq!(space.path, pond);
    assert_eq!(space.device_id, rig.core.device_id);
    assert_eq!(space.created_by_chat_id.as_deref(), Some(settings_chat.as_str()));
    // It is in the person's list without a restart, under the folder's name.
    let listed = rig.core.workspace.read_spaces().unwrap();
    assert!(
        listed
            .iter()
            .any(|row| row.id == space.id && row.display_name() == "pond"),
        "{listed:#?}"
    );

    // Naming the path again links the project that is already there.
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Bea", "harness": "mock", "projects": [pond] }),
        )
        .await
        .expect("newBot for a folder that is a project now");
    let bea = rig
        .core
        .workspace
        .bot(made["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(bea.projects[0].space_id, space.id);

    // A path that is no folder either is refused, and makes no bot.
    let before = rig.core.workspace.read_bots().unwrap().len();
    let refused = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Rover", "harness": "mock",
                "projects": [dir.path().join("nowhere").to_string_lossy()] }),
        )
        .await
        .expect_err("no such folder");
    assert!(refused.contains("no such project"), "{refused}");
    assert_eq!(rig.core.workspace.read_bots().unwrap().len(), before);

    rig.core.shutdown().await;
}

/// A GitHub repository URL registers a project in one call and links the
/// target bot; an existing project/clone of the same repository is reused
/// rather than cloned per bot, and invalid or non-GitHub URLs fail without
/// creating a project (issue #990).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_github_repository_url_reuses_the_existing_clone_and_links_the_target_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let ada_id = made["id"].as_str().unwrap().to_string();
    let ada_chat = made["conversationChatId"].as_str().unwrap().to_string();

    // A local checkout whose origin names the GitHub repository.
    let rocket = dir.path().join("rocket");
    std::fs::create_dir_all(&rocket).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["remote", "add", "origin", "https://github.com/acme/rocket.git"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&rocket)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "createSpace", "spaceId": "space-rocket",
            "deviceId": rig.core.device_id, "path": rocket.to_string_lossy(),
            "gitDetected": true }),
    )
    .await
    .expect("createSpace");

    // The full URL and the short form both resolve to that project, link the
    // named bot, and do not clone a second copy into the bot's home.
    let added = rig
        .rpc(
            methods::REGISTER_PROJECT,
            json!({ "url": "https://github.com/acme/rocket", "bot": ada_id }),
        )
        .await
        .expect("register project from URL");
    assert_eq!(added["project"]["id"], json!("space-rocket"));
    assert_eq!(added["alreadyRegistered"], json!(true));
    assert_eq!(added["cloned"], json!(false));
    assert_eq!(added["linkedBotId"], json!(ada_id));
    let ada = rig.core.workspace.bot(&ada_id).unwrap().unwrap();
    assert!(ada.project_link("space-rocket").is_some(), "{ada:#?}");
    assert!(
        !dir.path()
            .join("bots")
            .join(&ada_id)
            .join("repos")
            .join("rocket")
            .exists(),
        "reused the existing clone, no per-bot copy"
    );

    // From Ada's own conversation the URL reuses the same project and links
    // her in the same call.
    let added = rig
        .as_agent(
            &ada_chat,
            methods::REGISTER_PROJECT,
            json!({ "url": "acme/rocket" }),
        )
        .await
        .expect("register from the bot's own conversation");
    assert_eq!(added["project"]["id"], json!("space-rocket"));
    assert_eq!(added["linkedBotId"], json!(ada_id));

    // Settings making a bot with a URL in its projects list reuses the same
    // project and links the new bot.
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Bea", "harness": "mock",
                "projects": ["https://github.com/acme/rocket.git"] }),
        )
        .await
        .expect("newBot with a repository URL");
    let bea = rig
        .core
        .workspace
        .bot(made["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(bea.projects.len(), 1, "{bea:#?}");
    assert_eq!(bea.projects[0].space_id, "space-rocket");

    // Non-GitHub and malformed URLs fail visibly and make no project.
    let before = rig.core.workspace.read_spaces().unwrap().len();
    for bad in [
        "https://gitlab.com/acme/rocket",
        "https://github.com/acme",
        "not a repository",
    ] {
        let refused = rig
            .rpc(methods::REGISTER_PROJECT, json!({ "url": bad }))
            .await
            .expect_err("not a GitHub repository URL");
        assert!(
            refused.to_lowercase().contains("github"),
            "{bad}: {refused}"
        );
    }
    assert_eq!(rig.core.workspace.read_spaces().unwrap().len(), before);

    rig.core.shutdown().await;
}

/// Registering a project from a bot's own conversation links that one project
/// to it; a plain chat registers without a link, and removing a project stays
/// the person's (ADR 0057, issue #304).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_that_registers_a_project_is_linked_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let ada_chat = made["conversationChatId"].as_str().unwrap().to_string();
    let pond = dir.path().join("pond");
    std::fs::create_dir_all(&pond).unwrap();
    rig.as_agent(
        &ada_chat,
        methods::MUTATE,
        json!({ "op": "createSpace", "spaceId": "space-pond",
            "deviceId": rig.core.device_id, "path": pond.to_string_lossy(), "gitDetected": false }),
    )
    .await
    .expect("add_project from the bot's own conversation");

    let space = rig.core.workspace.space("space-pond").unwrap().unwrap();
    assert_eq!(space.created_by_chat_id.as_deref(), Some(ada_chat.as_str()));
    let ada = rig
        .core
        .workspace
        .bot(made["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(ada.projects.len(), 1, "{ada:#?}");
    assert_eq!(ada.projects[0].space_id, "space-pond");

    // A plain chat has no bot row to link, and still registers.
    let notes = dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "createChat", "chatId": "plain", "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" } }),
    )
    .await
    .expect("createChat");
    rig.as_agent(
        "plain",
        methods::MUTATE,
        json!({ "op": "createSpace", "spaceId": "space-notes",
            "deviceId": rig.core.device_id, "path": notes.to_string_lossy() }),
    )
    .await
    .expect("add_project from a plain chat");
    let notes = rig.core.workspace.space("space-notes").unwrap().unwrap();
    assert_eq!(notes.created_by_chat_id.as_deref(), Some("plain"));
    let ada = rig
        .core
        .workspace
        .bot(made["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(ada.projects.len(), 1, "only the project it registered: {ada:#?}");

    // Removing a project is the person's, not the agent's.
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MUTATE,
            json!({ "op": "deleteSpace", "spaceId": "space-pond" }),
        )
        .await
        .expect_err("deleteSpace is the person's");
    assert!(refused.contains("deleteSpace"), "{refused}");
    assert!(rig.core.workspace.space("space-pond").unwrap().is_some());

    rig.core.shutdown().await;
}

/// Issue #610: linking and unlinking an existing project is the person's
/// judgement, opened only to the settings bot's own conversation — the engine
/// pins that caller, and another bot or a plain chat is refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_settings_conversation_links_and_unlinks_existing_projects() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let ada_id = made["id"].as_str().unwrap().to_string();
    let ada_chat = made["conversationChatId"].as_str().unwrap().to_string();
    let pond = dir.path().join("pond");
    std::fs::create_dir_all(&pond).unwrap();
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "createSpace", "spaceId": "space-pond",
            "deviceId": rig.core.device_id, "path": pond.to_string_lossy(),
            "gitDetected": false }),
    )
    .await
    .expect("createSpace");
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "createChat", "chatId": "plain-chat",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" } }),
    )
    .await
    .expect("createChat");

    // Another bot's conversation and a plain chat: refused by name, and the
    // row is unchanged.
    for chat in [ada_chat.as_str(), "plain-chat"] {
        for (method, params) in [
            (
                methods::LINK_BOT_PROJECT,
                json!({ "botId": ada_id, "project": "space-pond", "role": "the pond" }),
            ),
            (
                methods::UNLINK_BOT_PROJECT,
                json!({ "botId": ada_id, "project": "space-pond" }),
            ),
        ] {
            let error = rig
                .as_agent(chat, method, params)
                .await
                .expect_err("only the settings conversation changes project links");
            assert!(
                error.to_lowercase().contains("settings"),
                "{chat} {method}: {error}"
            );
        }
    }
    let ada = rig.core.workspace.bot(&ada_id).unwrap().unwrap();
    assert!(ada.projects.is_empty(), "no refused call wrote a link: {ada:#?}");

    // The settings conversation may link and unlink; the app keeps its own
    // footing too.
    let linked = rig
        .as_agent(
            &settings_chat,
            methods::LINK_BOT_PROJECT,
            json!({ "botId": ada_id, "project": "space-pond", "role": "the pond" }),
        )
        .await
        .expect("Settings links the project");
    assert_eq!(linked["projects"][0]["spaceId"], json!("space-pond"), "{linked}");
    assert_eq!(linked["projects"][0]["role"], json!("the pond"), "{linked}");
    let unlinked = rig
        .as_agent(
            &settings_chat,
            methods::UNLINK_BOT_PROJECT,
            json!({ "botId": ada_id, "project": "space-pond" }),
        )
        .await
        .expect("Settings unlinks the project");
    assert!(
        unlinked
            .get("projects")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|links| links.is_empty()),
        "{unlinked}"
    );
    let ada = rig.core.workspace.bot(&ada_id).unwrap().unwrap();
    assert!(ada.projects.is_empty(), "{ada:#?}");

    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": ada_id, "project": "space-pond" }),
    )
    .await
    .expect("the app links as before");
    rig.rpc(
        methods::UNLINK_BOT_PROJECT,
        json!({ "botId": ada_id, "project": "space-pond" }),
    )
    .await
    .expect("the app unlinks as before");

    rig.core.shutdown().await;
}

/// Issues #611/#612: `BotSettings` carries the bot's thread limits, send mode
/// and archive state with the device and resolved tiers, and `includeAvailable:
/// false` drops the device-wide skill and MCP server lists; `ListBots` with
/// `includeBackend` is the light all-bots model listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_settings_reads_limits_send_mode_archive_and_can_be_light() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Ada", "harness": "mock", "model": "mock-1" }),
        )
        .await
        .expect("newBot");
    let ada_id = made["id"].as_str().unwrap().to_string();

    rig.rpc(
        methods::SET_THREAD_LIMITS,
        json!({ "settings": { "openPerBot": 4, "maxPerTask": 10 } }),
    )
    .await
    .expect("device thread limits");
    rig.rpc(methods::SET_SEND_MODE, json!({ "mode": "queue" }))
        .await
        .expect("device send mode");
    rig.rpc(
        methods::SET_BOT_THREAD_LIMITS,
        json!({ "botId": ada_id, "openPerBot": 2 }),
    )
    .await
    .expect("bot thread limit override");
    rig.rpc(
        methods::SET_BOT_SEND_MODE,
        json!({ "botId": ada_id, "mode": "steer" }),
    )
    .await
    .expect("bot send mode override");
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": ada_id, "archived": true }),
    )
    .await
    .expect("archive");

    let light = rig
        .as_agent(
            &settings_chat,
            methods::BOT_SETTINGS,
            json!({ "bot": "Ada", "includeAvailable": false }),
        )
        .await
        .expect("light botSettings");
    assert_eq!(light["archived"], json!(true), "{light}");
    assert!(light["archivedAt"].is_string(), "{light}");
    assert_eq!(light["threadLimits"]["bot"]["openPerBot"], json!(2), "{light}");
    assert!(light["threadLimits"]["bot"].get("maxPerTask").is_none(), "{light}");
    assert_eq!(light["threadLimits"]["device"]["openPerBot"], json!(4), "{light}");
    assert_eq!(light["threadLimits"]["device"]["maxPerTask"], json!(10), "{light}");
    assert_eq!(light["threadLimits"]["resolved"]["openPerBot"], json!(2), "{light}");
    assert_eq!(light["threadLimits"]["resolved"]["maxPerTask"], json!(10), "{light}");
    assert_eq!(light["sendMode"]["bot"], json!("steer"), "{light}");
    assert_eq!(light["sendMode"]["device"], json!("queue"), "{light}");
    assert_eq!(light["sendMode"]["resolved"], json!("steer"), "{light}");
    assert!(light["skills"].get("available").is_none(), "light read drops the skill library: {light}");
    assert!(light["skills"].get("root").is_none(), "{light}");
    assert!(light["mcpServers"].get("available").is_none(), "light read drops the MCP snapshot: {light}");
    assert!(light["mcpServers"].get("native").is_none(), "{light}");
    assert!(light["skills"]["attached"].is_array(), "{light}");
    assert!(light["mcpServers"]["effective"].is_array(), "{light}");

    let full = rig
        .as_agent(
            &settings_chat,
            methods::BOT_SETTINGS,
            json!({ "bot": "Ada" }),
        )
        .await
        .expect("full botSettings");
    assert!(full["skills"]["available"].is_array(), "{full}");
    assert!(full["skills"]["root"].is_string(), "{full}");
    assert!(full["mcpServers"]["available"].is_array(), "{full}");

    // The light all-bots model list (issue #611) projects backend and pinned
    // onto ListBots only when asked; the default sender view stays small.
    let models = rig
        .as_agent(
            &settings_chat,
            methods::LIST_BOTS,
            json!({ "includeBackend": true }),
        )
        .await
        .expect("listBotModels");
    let ada = models["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(ada_id))
        .expect("Ada listed")
        .clone();
    assert_eq!(ada["archived"], json!(true), "{models}");
    assert_eq!(ada["backend"]["harness"], json!("mock"), "{models}");
    assert_eq!(ada["backend"]["model"], json!("mock-1"), "{models}");
    assert_eq!(ada["pinned"], json!(true), "{models}");
    let settings = models["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!("settings"))
        .expect("Settings listed")
        .clone();
    assert_eq!(settings["pinned"], json!(false), "{models}");

    let plain = rig
        .as_agent(&settings_chat, methods::LIST_BOTS, json!({}))
        .await
        .expect("listBots default");
    let ada = plain["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(ada_id))
        .expect("Ada listed")
        .clone();
    assert!(ada.get("backend").is_none(), "default list stays small: {plain}");
    assert!(ada.get("pinned").is_none(), "{plain}");

    rig.core.shutdown().await;
}

/// Issue #640: a new bot made by Settings can select a preset at birth. Every
/// item the preset declares is applied (backend, threads and workflow role
/// bindings), even though the agent named no harness of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_bot_makes_a_new_bot_from_a_preset() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let settings_chat = rig.settings_chat();
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({ "subbotId": "impl-1", "name": "implementer", "scope": "shared" }),
    )
    .await
    .expect("create implementer subbot");
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({ "subbotId": "rev-1", "name": "reviewer", "scope": "shared" }),
    )
    .await
    .expect("create reviewer subbot");
    let preset = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Agent Starter",
                "backend": { "harness": "mock", "model": "mock-narrow" },
                "threads": {
                    "model": { "harness": "mock", "model": "mock-1" }
                },
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "reviewer" }
                ],
            }),
        )
        .await
        .expect("create preset");
    let preset_id = preset["id"].as_str().unwrap().to_string();

    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({
                "name": "Ada",
                "purpose": "You look after the pond site.",
                "preset": preset_id,
            }),
        )
        .await
        .expect("newBot with preset");
    assert_eq!(made["backend"]["model"], json!("mock-narrow"), "{made}");
    assert_eq!(made["threads"]["model"]["model"], json!("mock-1"), "{made}");
    assert!(made["threads"].get("readOnly").is_none(), "{made}");
    let id = made["id"].as_str().unwrap();
    let roles = rig.core.workspace.read_role_bindings().unwrap();
    assert!(
        roles
            .iter()
            .any(|binding| binding.overrides(id)
                && binding.answers("implementer")
                && binding.subbot_id == "impl-1"),
        "{roles:?}"
    );
    assert!(
        roles
            .iter()
            .any(|binding| binding.overrides(id)
                && binding.answers("reviewer")
                && binding.subbot_id == "rev-1"),
        "{roles:?}"
    );
    rig.core.shutdown().await;
}
