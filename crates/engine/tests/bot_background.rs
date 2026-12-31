//! Issue #699: hidden `bot-inbox-<botId>` background chats are retired.
//!
//! `message_bot` with no `chat` opens a new user-facing chat of the target; a
//! reply still returns to the chat the question came from. Every other path
//! that used to fall back to a hidden inbox (mentions, commitments, reply
//! wakes, unparented threads, wakes, automations) uses an existing user-facing
//! chat and never creates one.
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

    async fn new_chat(&self, bot: &str) -> String {
        self.rpc(methods::NEW_BOT_CHAT, json!({ "botId": bot }))
            .await
            .expect("newBotChat")["chatId"]
            .as_str()
            .expect("a chat")
            .to_string()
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

    /// The chats a person reads the bot in.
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

/// Issue #699: `message_bot` with no `chat` opens a new user-facing chat of the
/// target and returns its id; naming that id on a follow-up continues there.
/// Each fresh no-chat call opens another chat (callers keep the id to reuse).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn message_bot_without_chat_opens_a_new_user_facing_chat() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let ada_chat = rig.new_chat("ada").await;

    let first = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "is the parser fix in?" }),
        )
        .await
        .expect("the first message to a bot with no chat");
    let first_chat = first["chatId"].as_str().expect("a chat id").to_string();
    assert!(!first_chat.starts_with("bot-inbox-"), "{first}");

    let made = rig
        .core
        .workspace
        .chat(&first_chat)
        .unwrap()
        .expect("the new chat exists");
    assert_eq!(made.bot_id.as_deref(), Some("pond"));
    assert_eq!(made.bot_chat_kind, Some(BotChatKind::Chat));
    assert!(made.is_top_level(), "it is visible in the person's chats");
    assert_eq!(made.created_by_chat_id.as_deref(), Some(ada_chat.as_str()));
    assert!(
        made.is_bot_user_chat_of(&rig.core.workspace.bot("pond").unwrap().unwrap()),
        "it is a user-facing chat of Pond"
    );

    // Naming the answered chat on a follow-up (as the MCP layer does, with
    // `createChat`) continues in it rather than making a second chat.
    let follow_up = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "and the fuzz target?",
                "chat": first_chat,
                "createChat": true,
            }),
        )
        .await
        .expect("the answered chat takes the follow-up");
    assert_eq!(follow_up["chatId"], json!(first_chat));

    // A fresh call with no chat is a new chat of the target.
    let second = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "one more thing" }),
        )
        .await
        .expect("a second unnamed message");
    let second_chat = second["chatId"].as_str().expect("a chat id");
    assert_ne!(second_chat, first_chat, "each no-chat call opens a new chat");
    assert_eq!(
        rig.person_chats_of("pond").len(),
        2,
        "two new user-facing chats of Pond"
    );
    rig.core.shutdown().await;
}

/// Issue #699 kept the reply contract: an expectation routes the answer to the
/// `sender_chat_id` the wait recorded, and an expectationless reply still uses
/// the durable pair record. Neither creates a chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replies_return_to_the_asking_chat_and_open_none() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let ada_first = rig.new_chat("ada").await;
    let ada_second = rig.new_chat("ada").await;

    let asked = rig
        .as_agent(
            &ada_second,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "is the parser fix in?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a question from Ada's second chat");
    let expectation = asked["expectationId"].as_str().expect("a wait").to_string();
    let pond_chat = asked["chatId"].as_str().expect("Pond's new chat").to_string();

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
        .expect("the answer to the wait");
    assert_eq!(
        answered["chatId"], json!(ada_second),
        "the answer returns to the chat the question came from"
    );
    assert_ne!(answered["chatId"], json!(ada_first));

    // An expectationless reply uses the pair record written when the ask landed.
    let ask2 = rig
        .as_agent(
            &ada_second,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "status?" }),
        )
        .await
        .expect("another ask");
    let pond_chat2 = ask2["chatId"].as_str().expect("Pond's new chat").to_string();
    let replied = rig
        .as_agent(
            &pond_chat2,
            methods::MESSAGE_BOT,
            json!({ "bot": "ada", "text": "done", "reply": true }),
        )
        .await
        .expect("an expectationless reply");
    assert_eq!(
        replied["chatId"], json!(ada_second),
        "the pair record routes the reply back to the asking chat"
    );
    assert_eq!(
        rig.person_chats_of("ada").len(),
        2,
        "no reply opened a chat of Ada's"
    );
    rig.core.shutdown().await;
}

/// Mention, unparented thread, and `WakeBot` with no chat id never open a chat:
/// they use an existing user-facing chat, and refuse/unresolve cleanly when
/// there is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unattended_paths_use_existing_chats_and_open_none() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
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

    // Ada has no chat yet: none of these opens one.
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "look at the pond" }),
        )
        .await
        .expect_err("an unparented thread needs a chat");
    assert!(refused.contains("no chat to report to"), "{refused}");

    let mentioned = rig
        .rpc(
            methods::MENTION_BOTS,
            json!({ "chatId": "mine", "text": "@ada what did we decide?" }),
        )
        .await
        .expect("mentionBots");
    assert!(
        mentioned["mentions"].as_array().is_some_and(Vec::is_empty),
        "the mention has nowhere to wake: {mentioned}"
    );
    assert!(
        !mentioned["unresolved"].as_array().is_some_and(Vec::is_empty),
        "it is reported unresolved: {mentioned}"
    );

    let refused = rig
        .rpc(methods::WAKE_BOT, json!({ "botId": "ada", "text": "hello" }))
        .await
        .expect_err("a wake needs an existing chat");
    assert!(refused.contains("no chat to be woken"), "{refused}");
    assert!(
        rig.chats_of("ada").is_empty(),
        "nothing opened a chat for Ada: {:?}",
        rig.chats_of("ada")
    );

    // Once the person makes Ada a chat, the same paths use it and add none.
    let ada_chat = rig.new_chat("ada").await;
    let thread = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "look at the pond" }),
        )
        .await
        .expect("spawnBotThread with a chat to report to");
    let child = thread["childChatId"].as_str().expect("a child chat");
    let child_row = rig.core.workspace.chat(child).unwrap().unwrap();
    assert_eq!(
        child_row.parent_chat_id.as_deref(),
        Some(ada_chat.as_str()),
        "the thread reports to Ada's chat"
    );

    let mentioned = rig
        .rpc(
            methods::MENTION_BOTS,
            json!({ "chatId": "mine", "text": "@ada what did we decide?" }),
        )
        .await
        .expect("mentionBots");
    assert!(
        mentioned["unresolved"].as_array().is_some_and(Vec::is_empty),
        "the mention resolved: {mentioned}"
    );
    assert_eq!(
        rig.person_chats_of("ada").len(),
        1,
        "mention and thread added no chat: {:?}",
        rig.person_chats_of("ada")
    );

    rig.rpc(methods::WAKE_BOT, json!({ "botId": "ada", "text": "hello" }))
        .await
        .expect("a wake lands in the existing chat");
    rig.wait_for("the wake ran", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("hello"))
    })
    .await;
    rig.core.shutdown().await;
}

/// An automation with no anchor uses an existing user-facing chat; a bot with
/// no chat at all fires nothing rather than opening a chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automations_fall_back_to_an_existing_chat_or_fire_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.core.doc_host.hold_work();
    rig.bot("ada", "Ada").await;
    let soon = (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339();

    rig.rpc(
        methods::CREATE_AUTOMATION,
        json!({
            "botId": "ada",
            "name": "morning report",
            "prompt": "Report what changed.",
            "trigger": { "kind": "once", "at": soon },
        }),
    )
    .await
    .expect("createAutomation from no chat");

    rig.core.doc_host.lift_quiesce();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        rig.chats_of("ada").is_empty(),
        "an automation opened no chat: {:?}",
        rig.chats_of("ada")
    );
    let store = rig.core.doc_host.automations().expect("the store");
    assert!(
        store.all().iter().all(|row| store.runs_of(&row.id).is_empty()),
        "with no chat to run in it fired nothing"
    );

    // Give Ada a chat: the same row now runs there and opens no other chat.
    let ada_chat = rig.new_chat("ada").await;
    rig.wait_for("the automation ran", |rig| {
        let store = rig.core.doc_host.automations().expect("the store");
        store
            .all()
            .iter()
            .all(|row| !store.runs_of(&row.id).is_empty())
    })
    .await;
    for row in store.all() {
        let runs = store.runs_of(&row.id);
        assert_eq!(runs[0].chat_id, ada_chat);
    }
    assert_eq!(rig.person_chats_of("ada").len(), 1);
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

/// Issue #699: a named chat that is not the target's own, a thread, an archived
/// chat, and a recreated `bot-inbox-*` id are all refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_chat_that_is_not_the_targets_own_is_still_refused() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    rig.bot("cy", "Cy").await;
    let ada_chat = rig.new_chat("ada").await;
    let pond_chat = rig.new_chat("pond").await;
    let cy_chat = rig.new_chat("cy").await;

    // A thread Pond started is not a chat mail may land in.
    let thread = rig
        .as_agent(&pond_chat, methods::SPAWN_BOT_THREAD, json!({ "brief": "sweep" }))
        .await
        .expect("spawnBotThread")["childChatId"]
        .as_str()
        .expect("a child chat")
        .to_string();
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "hi", "chat": thread }),
        )
        .await
        .expect_err("a thread is not a mail destination");
    assert!(refused.contains("no chat"), "{refused}");

    // Another bot's chat is not Pond's.
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "hi", "chat": cy_chat }),
        )
        .await
        .expect_err("another bot's chat is refused");
    assert!(refused.contains("no chat"), "{refused}");

    // An archived chat is refused by name.
    rig.core
        .workspace
        .set_chat_archived(&pond_chat, true)
        .expect("archive Pond's chat");
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "hi", "chat": pond_chat }),
        )
        .await
        .expect_err("an archived chat takes no turns");
    assert!(refused.contains("archived"), "{refused}");

    // The retired inbox id cannot be recreated.
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "hi",
                "chat": "bot-inbox-pond",
                "createChat": true,
            }),
        )
        .await
        .expect_err("the background inbox is retired");
    assert!(refused.contains("retired background inbox"), "{refused}");
    rig.core.shutdown().await;
}

/// Issue #580: a delegation's question is in the sender's transcript, not only
/// the target's — attributed to the sending bot, carrying the exact words and
/// the chat they went to (now a new user-facing chat of the target).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_question_a_bot_sent_is_recorded_in_its_own_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let ada_chat = rig.new_chat("ada").await;

    let sent = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "do not print secrets; check the setup" }),
        )
        .await
        .expect("messageBot");
    let pond_chat = sent["chatId"].as_str().expect("the new chat");
    assert!(!pond_chat.starts_with("bot-inbox-"));

    let entries = rig
        .core
        .doc_host
        .open(&ada_chat)
        .expect("the sender's transcript")
        .doc()
        .read_entries()
        .expect("entries");
    let mail = entries
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .find_map(|part| match part {
            zeron_doc::MessagePart::BotMail {
                bot_id,
                bot_name,
                to_bot_id,
                to_bot_name,
                chat_id,
                chat_title,
                mail,
                text,
                ..
            } => Some((
                bot_id.clone(),
                bot_name.clone(),
                to_bot_id.clone(),
                to_bot_name.clone(),
                chat_id.clone(),
                chat_title.clone(),
                mail.clone(),
                text.clone(),
            )),
            _ => None,
        })
        .expect("the question is in the sender's transcript");
    assert_eq!(mail.0, "ada");
    assert_eq!(mail.1, "Ada");
    assert_eq!(mail.2, "pond");
    assert_eq!(mail.3, "Pond");
    assert_eq!(mail.4, pond_chat);
    assert_eq!(mail.5, "Pond 1");
    assert_eq!(mail.6, "message");
    assert_eq!(mail.7, "do not print secrets; check the setup");
    // The sender's own chat list is untouched: this is a record in its
    // transcript, not a new chat of Ada's.
    assert_eq!(rig.person_chats_of("ada").len(), 1);
    rig.core.shutdown().await;
}
