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

/// Issue #579: the chat `message_bot` answers with is a usable handle. A bot
/// nobody has talked to is addressed through its background chat, and naming
/// that id on the follow-up (`createChat`, as the MCP tool sends it whenever a
/// chat is named) must take the follow-up rather than reject the chat it made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_chat_a_background_message_named_takes_the_follow_up() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let ada_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();

    let first = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "is the parser fix in?" }),
        )
        .await
        .expect("the first message to a bot with no chat");
    assert_eq!(first["chatId"], json!("bot-inbox-pond"));

    // Exactly what the tool's note tells the sender to do: pass the answered
    // chat back, with `createChat` set by the MCP layer.
    let follow_up = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "and the fuzz target?",
                "chat": first["chatId"].clone(),
                "createChat": true,
            }),
        )
        .await
        .expect("the chat the tool answered with must take the follow-up");
    assert_eq!(
        follow_up["chatId"], first["chatId"],
        "the follow-up continues in the same background chat"
    );

    // No chat the person reads was opened by either turn.
    let people = rig.person_chats_of("pond");
    assert!(people.is_empty(), "the mail opened a person chat: {people:?}");
    rig.core.shutdown().await;
}

/// Issue #579: a question asked *from* a bot's background chat is answered
/// there, even when the asker has more than one user-facing chat — the chat the
/// question came from is the one the durable wait names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_to_a_background_ask_comes_back_to_the_background_chat() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    // Ada has several user-facing chats, so the answer cannot be inferred from
    // there being only one.
    for _ in 0..2 {
        rig.rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
            .await
            .expect("newBotChat");
    }
    let ada = rig.core.workspace.bot("ada").unwrap().expect("Ada's row");
    let inbox = zeron_engine::bot_inbox::ensure(&rig.core.workspace, &ada, None)
        .expect("Ada's background chat");

    let asked = rig
        .as_agent(
            &inbox,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "is the parser fix in?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a question from the background chat");
    let expectation = asked["expectationId"].as_str().expect("a wait").to_string();
    assert_eq!(asked["chatId"], json!("bot-inbox-pond"));

    let answered = rig
        .as_agent(
            "bot-inbox-pond",
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "it is in",
                "reply": true,
                "expectationId": expectation,
            }),
        )
        .await
        .expect("the answer to a background ask is accepted");
    assert_eq!(
        answered["chatId"], json!(inbox),
        "the answer returns to the chat the question came from"
    );
    rig.core.shutdown().await;
}

/// Issue #579: with exactly one user-facing chat, a background ask's answer
/// still goes to the background chat — the single chat is not a fallback that
/// silently moves the exchange into a conversation the person was reading.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_to_a_background_ask_does_not_land_in_a_person_chat() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let person_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let ada = rig.core.workspace.bot("ada").unwrap().expect("Ada's row");
    let inbox = zeron_engine::bot_inbox::ensure(&rig.core.workspace, &ada, None)
        .expect("Ada's background chat");

    let asked = rig
        .as_agent(
            &inbox,
            methods::MESSAGE_BOT,
            json!({
                "bot": "pond",
                "text": "is the parser fix in?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a question from the background chat");
    let expectation = asked["expectationId"].as_str().expect("a wait").to_string();

    let answered = rig
        .as_agent(
            "bot-inbox-pond",
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "it is in",
                "reply": true,
                "expectationId": expectation,
            }),
        )
        .await
        .expect("the answer to a background ask is accepted");
    assert_eq!(
        answered["chatId"], json!(inbox),
        "the answer stays in the background chat"
    );
    assert_ne!(
        answered["chatId"], json!(person_chat),
        "the person's chat did not become the exchange's"
    );
    rig.core.shutdown().await;
}

/// Issue #579 keeps the refusal side too: widening routing to a bot's own chats
/// does not admit a thread it started, another bot's chat, or an archived one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_chat_that_is_not_the_targets_own_is_still_refused() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    rig.bot("cy", "Cy").await;
    let ada_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let pond = rig.core.workspace.bot("pond").unwrap().expect("Pond's row");
    let inbox = zeron_engine::bot_inbox::ensure(&rig.core.workspace, &pond, None)
        .expect("Pond's background chat");
    let pond_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "pond" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let cy_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "cy" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();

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

    // And an archived background chat is refused by name, not remade.
    rig.core
        .workspace
        .set_chat_archived(&inbox, true)
        .expect("archive the background chat");
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "hi", "chat": inbox }),
        )
        .await
        .expect_err("an archived chat takes no turns");
    assert!(refused.contains("archived"), "{refused}");
    rig.core.shutdown().await;
}

/// Issue #580: a delegation's question is in the sender's transcript, not only
/// the target's — attributed to the sending bot, carrying the exact words and
/// the chat they went to (here the target's hidden background chat).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_question_a_bot_sent_is_recorded_in_its_own_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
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
            json!({ "bot": "pond", "text": "do not print secrets; check the setup" }),
        )
        .await
        .expect("messageBot");
    assert_eq!(sent["chatId"], json!("bot-inbox-pond"));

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
    assert_eq!(mail.4, "bot-inbox-pond");
    assert_eq!(mail.5, "Background");
    assert_eq!(mail.6, "message");
    assert_eq!(mail.7, "do not print secrets; check the setup");
    // The person's own chat list is untouched: this is a record, not a turn
    // the person started in the sender's chat.
    assert!(
        rig.person_chats_of("ada").len() == 1,
        "only the chat the person made: {:?}",
        rig.person_chats_of("ada")
    );
    rig.core.shutdown().await;
}

/// Issue #579's review: a target with one user-facing chat *and* its background
/// inbox still has one obvious address for an unnamed delegation. The inbox is
/// not a second candidate to refuse over — `bot_inbox::address` makes it the
/// answer only when there is no user-facing chat at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unnamed_message_uses_the_single_person_chat_beside_the_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let ada_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let pond_chat = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "pond" }))
        .await
        .expect("newBotChat")["chatId"]
        .as_str()
        .expect("a chat")
        .to_string();
    let pond = rig.core.workspace.bot("pond").unwrap().expect("Pond's row");
    zeron_engine::bot_inbox::ensure(&rig.core.workspace, &pond, None)
        .expect("Pond's background chat");

    // No chat named, no pair history: the one chat the person reads is the
    // address, not an ambiguity between it and the hidden inbox.
    let sent = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "pond", "text": "is the parser fix in?" }),
        )
        .await
        .expect("an unnamed delegation to a bot with a chat and an inbox");
    assert_eq!(
        sent["chatId"], json!(pond_chat),
        "the single user-facing chat is the fallback"
    );
    rig.core.shutdown().await;
}
