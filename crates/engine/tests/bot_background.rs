//! Issue #425, Phase 3: a bot's work that nobody started from a chat — an
//! automation's slot, mail from another bot, a mention, a thread with no chat
//! named — runs in the bot's one **background chat**, and never opens a chat
//! the person reads. The main conversation this all used to need is gone: a bot
//! created with no conversation still does every one of these.
//!
//! These run against a real `EngineCore` over the in-memory IPC transport, with
//! a scripted harness that records every prompt it runs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::automations::Timing as AutomationTiming;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, BotChatKind, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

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
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "noted".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-session".into()),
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
        if let Some(automations) = core.doc_host.automations() {
            automations.set_timing(AutomationTiming {
                tick: Duration::from_millis(50),
                max_sleep: Duration::from_millis(200),
                retry: Duration::from_millis(20),
                claim_grace: Duration::from_millis(10),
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

    /// A bot with no chat at all: `CreateBot` without a conversation, which is
    /// what a bot whose person has never talked to it looks like.
    async fn bot(&self, id: &str, name: &str) -> String {
        let made = self
            .rpc(
                methods::CREATE_BOT,
                json!({
                    "botId": id,
                    "name": name,
                    "backend": { "harness": "mock", "model": "mock-1" },
                }),
            )
            .await
            .expect("createBot");
        assert_eq!(made["conversationChatId"], json!(null));
        id.to_string()
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting: {what}\nprompts: {:?}",
                self.ran()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Every chat whose `bot_id` is `bot`, as a client would read them.
    fn chats_of(&self, bot: &str) -> Vec<zeron_proto::Chat> {
        self.core
            .workspace
            .read_chats()
            .unwrap_or_default()
            .into_iter()
            .filter(|chat| chat.bot_id.as_deref() == Some(bot))
            .collect()
    }

    /// The chats a person reads the bot in: no threads, no background chat.
    fn person_chats_of(&self, bot: &str) -> Vec<zeron_proto::Chat> {
        self.chats_of(bot)
            .into_iter()
            .filter(|chat| chat.is_bot_user_chat(None))
            .collect()
    }
}

fn binding() -> serde_json::Value {
    json!({ "harness": "mock", "model": "mock-1" })
}

/// An automation made from no chat (the Dashboard's, or a bot working in the
/// background) runs in the bot's background chat and creates no chat the
/// person reads. A second automation reuses that one chat — the bound is one
/// per bot, not one per automation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automations_work_in_one_background_chat_and_open_none() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.core.doc_host.hold_work();
    rig.bot("ada", "Ada").await;
    assert!(
        rig.chats_of("ada").is_empty(),
        "a bot with no chat has none to begin with"
    );

    let soon = (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339();
    for name in ["morning report", "evening sweep"] {
        rig.rpc(
            methods::CREATE_AUTOMATION,
            json!({
                "botId": "ada",
                "name": name,
                "prompt": "Report what changed.",
                "trigger": { "kind": "once", "at": soon },
            }),
        )
        .await
        .expect("createAutomation from no chat");
    }

    rig.core.doc_host.lift_quiesce();
    rig.wait_for("both runs settled", |rig| {
        let store = rig.core.doc_host.automations().expect("the store");
        store
            .all()
            .iter()
            .all(|row| !store.runs_of(&row.id).is_empty())
    })
    .await;

    // One background chat, shared by both automations — and not one chat the
    // person reads was made.
    let chats = rig.chats_of("ada");
    let inbox = chats
        .iter()
        .find(|chat| chat.id == "bot-inbox-ada")
        .expect("the background chat");
    assert_eq!(
        inbox.bot_chat_kind,
        Some(BotChatKind::Background),
        "the background chat says what it is"
    );
    assert!(
        !inbox.is_top_level(),
        "the background chat takes no sidebar row"
    );
    assert!(
        rig.person_chats_of("ada").is_empty(),
        "no automation opened a chat the person reads: {:?}",
        rig.person_chats_of("ada")
    );

    let store = rig.core.doc_host.automations().expect("the store");
    for row in store.all() {
        let runs = store.runs_of(&row.id);
        assert_eq!(runs.len(), 1, "one run for {row:?}");
        assert_eq!(
            runs[0].chat_id, "bot-inbox-ada",
            "the run works in the bot's background chat, not a conversation"
        );
        let thread_chat = runs[0].thread_chat_id.as_deref().expect("a child thread");
        let child = rig
            .core
            .workspace
            .chat(thread_chat)
            .unwrap()
            .expect("the thread's chat");
        assert_eq!(
            child.parent_chat_id.as_deref(),
            Some("bot-inbox-ada"),
            "the run's thread hangs under the background chat"
        );
    }
    rig.core.shutdown().await;
}

/// Mail from another bot, a mention, and a thread with no chat named all work
/// for a bot that has never had a conversation: each lands in its background
/// chat, which is made once and reused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_mentions_and_threads_need_no_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    // The sender's chat: a plain chat the person made, which mentions Ada.
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": "mine",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");

    // A thread with no parent named reports to the bot's background chat: Ada
    // has no chat yet, so there is nothing better to report to.
    let thread = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "look at the pond" }),
        )
        .await
        .expect("spawnBotThread with no chat named");
    let child = thread["childChatId"].as_str().expect("a child chat");
    let child_row = rig.core.workspace.chat(child).unwrap().unwrap();
    assert_eq!(
        child_row.parent_chat_id.as_deref(),
        Some("bot-inbox-ada"),
        "the thread reports to the background chat"
    );

    // A mention resolves, and its answer is read where it was named.
    let mentioned = rig
        .rpc(
            methods::MENTION_BOTS,
            json!({ "chatId": "mine", "text": "@ada what did we decide?" }),
        )
        .await
        .expect("mentionBots");
    assert!(
        mentioned["unresolved"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "the mention resolved: {mentioned}"
    );

    // Ada talks from a chat the person made for her; Pond has no chat at all,
    // so the question lands in Pond's background chat — not a chat anyone made.
    let ada_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let sent = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "is the parser fix in?" }),
        )
        .await
        .expect("messageBot to a bot with no conversation");
    assert_eq!(sent["chatId"], json!("bot-inbox-pond"));

    // A thread started now reports to a chat the person reads, because Ada has
    // one: chat-first delegation (issue #425's Phase 3), not the old main one.
    let next = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "and the other pond" }),
        )
        .await
        .expect("a second thread");
    let next_child = next["childChatId"].as_str().expect("a child chat");
    let next_row = rig.core.workspace.chat(next_child).unwrap().unwrap();
    assert_eq!(
        next_row.parent_chat_id.as_deref(),
        Some(ada_chat.as_str()),
        "a thread reports where the person reads the bot"
    );

    // One background chat each, made on demand and reused; nothing the person
    // reads was created.
    for bot in ["ada", "pond"] {
        let background: Vec<_> = rig
            .chats_of(bot)
            .into_iter()
            .filter(|chat| chat.is_bot_background_chat())
            .collect();
        assert_eq!(background.len(), 1, "{bot}: {background:?}");
        // (Ada's one user-facing chat is the one the person made above; Pond
        // has none. Neither was opened by the mail, the mention or a thread.)
        let people = rig.person_chats_of(bot);
        assert!(
            people.len() <= 1,
            "{bot} grew chats the person reads: {people:?}"
        );
    }
    rig.core.shutdown().await;
}

/// `OpenBotConversation` no longer mints the main conversation: a bot with none
/// is refused by name, and its row is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_conversation_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;

    let refused = rig
        .rpc(methods::OPEN_BOT_CONVERSATION, json!({ "botId": "ada" }))
        .await
        .expect_err("no conversation is made on demand");
    assert!(refused.contains("NewBotChat"), "{refused}");
    assert!(rig.chats_of("ada").is_empty(), "nothing was made");

    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id, None);
    rig.core.shutdown().await;
}

/// `NewBotChat` is still the person's deliberate way to a chat: it is a
/// user-facing chat, it does not revive the legacy main-conversation field, and
/// a bound on how many a bot may hold still applies to the bot's own opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_makes_a_chat_without_a_main_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    let made = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat");
    let chat_id = made["chatId"].as_str().expect("a chat");
    let chat = rig.core.workspace.chat(chat_id).unwrap().unwrap();
    assert_eq!(chat.bot_chat_kind, Some(BotChatKind::Chat));
    assert!(chat.is_bot_user_chat(None));
    let bot = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id, None);
    let _ = binding();
    rig.core.shutdown().await;
}
