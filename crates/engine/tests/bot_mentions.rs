//! `@bot` mentions, end to end: a message typed in a thread reaches the bots it
//! names, and their answers come back into that same thread attributed to them.
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the turn
//! queue and the mention supervisor) over the in-memory IPC transport, with a
//! scripted harness that records every prompt it runs and answers with a reply
//! naming the side of the loop it is on.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_mentions::Timing as MentionTiming;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

/// Records every prompt and answers `done: <the bot's name> looked at it`, or,
/// for a turn handed a quoted message, `done: <name> read “<the message>”` — so a
/// reply can be traced back to the bot *and* the turn that wrote it.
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
        let who = if request.prompt.contains("You are Ada") {
            "Ada"
        } else {
            "Pond"
        };
        // A turn handed a message (a mention, a thread's result) answers that
        // message; a turn of the bot's own conversation answers the chat. The
        // two differ so a reply can be traced to the turn it came from.
        let quoted = request
            .prompt
            .split_once("<message>")
            .and_then(|(_, rest)| rest.split_once("</message>"))
            .map(|(message, _)| message.trim())
            .filter(|message| !message.is_empty());
        let mut said = match quoted {
            Some(message) => format!("done: {who} read “{message}”"),
            None => format!("done: {who} looked at it"),
        };
        for path in request
            .prompt
            .lines()
            .filter_map(|line| line.trim().strip_prefix("SHOW "))
        {
            said.push_str(&format!("\n\n![shot]({})", path.trim()));
        }
        let events = vec![
            Ok(AgentEvent::TextDelta { text: said }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-mention".into()),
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
        if let Some(mentions) = core.doc_host.bot_mentions() {
            mentions.set_timing(MentionTiming {
                tick: Duration::from_millis(25),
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
    async fn bot(&self, id: &str, name: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": name,
                "backend": { "harness": "mock", "model": "mock-1" },
                "conversationChatId": chat_id,
            }),
        )
        .await
        .expect("createBot");
        self.create_chat(&chat_id).await;
        chat_id
    }

    /// A chat of the person's (no bot), where a mention is typed.
    async fn thread(&self, chat_id: &str, title: &str) {
        self.create_chat(chat_id).await;
        self.core
            .workspace
            .rename_chat(chat_id, title)
            .expect("title the thread");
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
    }

    async fn mention(
        &self,
        chat_id: &str,
        text: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(methods::MENTION_BOTS, json!({ "chatId": chat_id, "text": text }))
            .await
    }

    async fn subbot(&self, params: serde_json::Value) {
        self.rpc(methods::CREATE_SUBBOT, params)
            .await
            .expect("createSubbot");
    }

    async fn threads(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": chat_id }))
            .await
            .expect("listBotThreads");
        listed["threads"].as_array().cloned().unwrap_or_default()
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran().iter().filter(|prompt| prompt.contains(needle)).count()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting: {what}\nprompts: {:?}\nmentions: {:?}",
                    self.ran(),
                    self.core
                        .doc_host
                        .bot_mentions()
                        .map(|m| m.dump())
                        .unwrap_or_default(),
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The entries of a chat's transcript.
    fn entries(&self, chat_id: &str) -> Vec<Arc<zeron_doc::SessionMessageEntry>> {
        self.core
            .doc_host
            .open(chat_id)
            .expect("the chat")
            .doc()
            .read_entries_shared()
            .unwrap_or_default()
    }

    /// Every bot reply posted into `chat_id`, as `(bot name, handle, text)`.
    fn replies(&self, chat_id: &str) -> Vec<(String, String, String)> {
        self.entries(chat_id)
            .iter()
            .flat_map(|entry| entry.parts.clone())
            .filter_map(|part| match part {
                zeron_doc::MessagePart::BotReply {
                    bot_name,
                    handle,
                    text,
                    ..
                } => Some((bot_name, handle, text)),
                _ => None,
            })
            .collect()
    }
}

/// The acceptance loop: from a thread, the person mentions a bot, the bot runs
/// its own turn on the message, and its answer appears in that thread attributed
/// to it — without the person leaving the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mention_in_a_thread_gets_its_answer_back_there() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    rig.thread("pond", "the pond thread").await;

    let answer = rig
        .mention("pond", "@ada the parser test is failing, can you look?")
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"][0]["botId"], "ada");
    assert_eq!(answer["mentions"][0]["name"], "Ada");
    assert_eq!(answer["mentions"][0]["typed"], "ada");
    assert!(answer["unresolved"].as_array().unwrap().is_empty());

    // The bot was handed the message as a `[mention in …]` turn, in its own
    // conversation, with the words quoted underneath.
    rig.wait_for("the bot ran on the mention", |rig| {
        rig.ran_containing("[mention in the pond thread]") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|p| p.contains("[mention in the pond thread]"))
        .expect("the mention turn");
    assert!(prompt.contains("You are Ada, a Crosspond bot."), "{prompt}");
    assert!(
        prompt.contains("the parser test is failing, can you look?"),
        "the words are the message: {prompt}"
    );
    assert!(prompt.contains("<message>"), "quoted as a message: {prompt}");

    // … and its answer is in the thread, attributed, once.
    rig.wait_for("the answer came back", |rig| !rig.replies("pond").is_empty())
        .await;
    let replies = rig.replies("pond");
    assert_eq!(replies.len(), 1, "{replies:?}");
    let (bot_name, handle, text) = &replies[0];
    assert_eq!(bot_name, "Ada");
    assert_eq!(handle, "ada");
    assert_eq!(
        text,
        "done: Ada read “@ada the parser test is failing, can you look?”"
    );
    // The reply is nobody's bubble in this chat: it is a `system` entry that
    // says who spoke.
    let entry = rig
        .entries("pond")
        .into_iter()
        .find(|e| e.parts.iter().any(|p| matches!(p, zeron_doc::MessagePart::BotReply { .. })))
        .expect("the reply entry");
    assert_eq!(entry.role, zeron_doc::MessageRole::System);
    // The bot's own conversation kept its turn (and nothing was posted there).
    assert!(rig.replies(&ada_chat).is_empty(), "no reply in the bot's own chat");

    // Exactly once: one turn, one reply, however often the supervisor looks.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rig.ran_containing("[mention in the pond thread]"), 1, "{:?}", rig.ran());
    assert_eq!(rig.replies("pond").len(), 1);
    assert!(rig
        .core
        .doc_host
        .bot_mentions()
        .map(|m| m.pending().is_empty())
        .unwrap_or(false));
    rig.core.shutdown().await;
}

/// A mention reply naming a Markdown image inside the bot's own folder has
/// that image copied into the naming chat's folder and the reference rewritten
/// so the naming chat can show it under its own reply-image jail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mention_reply_image_is_copied_into_the_naming_chat() {
    use base64::Engine as _;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let naming_dir = tempfile::tempdir().unwrap();
    let naming = "naming";
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": naming,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
            "cwd": naming_dir.path().to_string_lossy(),
        }),
    )
    .await
    .expect("create the naming chat");
    rig.core
        .workspace
        .rename_chat(naming, "the naming chat")
        .expect("title the naming chat");
    let png = {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let bot_home = zeron_engine::bots::BotStore::new(dir.path()).home("ada");
    let child_image = bot_home.join("shot.png");
    std::fs::write(&child_image, &png).unwrap();
    let child_image_text = child_image.to_string_lossy().into_owned();

    rig.mention(
        naming,
        &format!("@ada look at this\n\nSHOW {child_image_text}"),
    )
    .await
    .expect("mentionBots");
    rig.wait_for("the mention's answer came back", |rig| !rig.replies(naming).is_empty())
        .await;
    let text = rig.replies(naming)[0].2.clone();
    let (_, at) = text.split_once("![shot](").expect("the Markdown image");
    let (shown, _) = at.split_once(')').expect("the image path's end");
    let shown = shown.trim().to_string();
    assert_ne!(shown, child_image_text, "{text}");
    let refused = rig
        .rpc(
            methods::READ_CHAT_IMAGE_CHUNK,
            json!({ "chatId": naming, "path": child_image_text, "offset": 0 }),
        )
        .await
        .expect_err("the bot's folder stays outside the naming chat's jail");
    assert!(refused.contains("outside the chat's folder"), "{refused}");
    let chunk = rig
        .rpc(
            methods::READ_CHAT_IMAGE_CHUNK,
            json!({ "chatId": naming, "path": shown, "offset": 0 }),
        )
        .await
        .unwrap_or_else(|e| panic!("naming chat cannot show {shown}: {e}\n{text}"));
    let data = chunk["data"].as_str().expect("the image chunk");
    assert_eq!(
        base64::engine::general_purpose::STANDARD.decode(data).unwrap(),
        png
    );
    assert_eq!(chunk["mimeType"], "image/png");
    rig.core.shutdown().await;
}

/// A later turn in the bot's conversation is not this mention's answer: the
/// reply posted into the naming chat is the words of the turn the mention
/// started, and stops where that turn did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_turn_in_the_bots_conversation_is_not_the_mentions_answer() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    rig.thread("pond", "the pond thread").await;
    // The reply is collected a beat after both turns rather than the moment the
    // mention's ends: this is the window the supervisor's tick opens, and the
    // one in which a second turn in the bot's conversation can land.
    rig.core
        .doc_host
        .bot_mentions()
        .expect("the mention store")
        .set_timing(MentionTiming {
            tick: Duration::from_millis(800),
        });

    rig.mention("pond", "@ada the parser test is failing, can you look?")
        .await
        .expect("mentionBots");
    rig.wait_for("the mention's turn ran", |rig| rig.ran_containing("<message>") == 1)
        .await;
    // Another turn in the bot's own conversation, after the mention's.
    rig.rpc(
        methods::WAKE_BOT,
        json!({ "botId": "ada", "text": "now the other thing", "chatId": ada_chat }),
    )
    .await
    .expect("wakeBot");
    rig.wait_for("the later turn ran", |rig| rig.ran_containing("now the other thing") == 1)
        .await;
    rig.wait_for("the mention's answer came back", |rig| !rig.replies("pond").is_empty())
        .await;
    let replies = rig.replies("pond");
    assert_eq!(replies.len(), 1, "{replies:?}");
    // The mention's answer, not the later turn's, which came after it in the
    // same conversation.
    assert_eq!(replies[0].0, "Ada");
    assert_eq!(
        replies[0].2, "done: Ada read “@ada the parser test is failing, can you look?”",
        "the later turn's words were posted as this mention's answer"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rig.replies("pond").len(), 1, "later turns post nothing here");
    rig.core.shutdown().await;
}

/// Several mentions in one message hand it to each bot independently, and each
/// answer comes back attributed to its own bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_mentions_hand_it_to_each_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    rig.thread("thread", "design notes").await;

    let answer = rig
        .mention("thread", "@ada and @pond, what do you both think?")
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"].as_array().unwrap().len(), 2);
    rig.wait_for("both bots ran", |rig| {
        rig.ran_containing("[mention in design notes]") == 2
    })
    .await;
    rig.wait_for("both answers came back", |rig| rig.replies("thread").len() == 2)
        .await;
    let mut names: Vec<String> = rig.replies("thread").into_iter().map(|(n, _, _)| n).collect();
    names.sort();
    assert_eq!(names, vec!["Ada", "Pond"]);
    rig.core.shutdown().await;
}

/// A subbot has no conversation of its own: `@ada:implementer` starts a thread
/// as Implementer, parented by the conversation that named it, and the thread's
/// words are posted back there as Implementer's answer — not as a `[result for
/// …]` turn in Ada's chat (ADR 0085).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subbot_mention_starts_a_thread_as_that_subbot_and_answers_back() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    rig.subbot(json!({
        "subbotId": "implementer",
        "name": "Implementer",
        "scope": "own",
        "ownerBotId": "ada",
        "memory": "off",
    }))
    .await;
    rig.thread("pond", "the pond thread").await;

    let answer = rig
        .mention("pond", "@ada:implementer fix the failing parser test")
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"].as_array().unwrap().len(), 1, "{answer}");
    assert_eq!(answer["mentions"][0]["botId"], "ada");
    assert_eq!(answer["mentions"][0]["subbotId"], "implementer");
    assert_eq!(answer["mentions"][0]["subbotName"], "Implementer");
    assert!(answer["unresolved"].as_array().unwrap().is_empty(), "{answer}");

    // One thread, started as Implementer, reporting through the mention rather
    // than a result turn (its parent is the chat that named it).
    let threads = rig.threads("pond").await;
    assert_eq!(threads.len(), 1, "{threads:?}");
    assert_eq!(threads[0]["subbotId"], "implementer");
    assert_eq!(threads[0]["parentChatId"], "pond");
    assert!(threads[0]["mentionId"].as_str().is_some(), "{threads:?}");

    // Implementer ran with the person's words as its brief.
    rig.wait_for("the subbot thread ran", |rig| {
        rig.ran().iter().any(|p| p.contains("fix the failing parser test"))
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|p| p.contains("fix the failing parser test"))
        .expect("the thread's run");
    assert!(!prompt.contains("[mention in the pond thread]"), "not a mention turn: {prompt}");

    // Its words come back to the conversation that named it, stamped with the
    // subbot that acted.
    rig.wait_for("the subbot's answer came back", |rig| !rig.replies("pond").is_empty())
        .await;
    let replies = rig.replies("pond");
    assert_eq!(replies.len(), 1, "{replies:?}");
    let part = rig
        .entries("pond")
        .iter()
        .flat_map(|entry| entry.parts.clone())
        .find_map(|part| match part {
            zeron_doc::MessagePart::BotReply { subbot_id, subbot_name, handle, .. } => {
                Some((subbot_id, subbot_name, handle))
            }
            _ => None,
        })
        .expect("a bot reply");
    assert_eq!(part.0.as_deref(), Some("implementer"));
    assert_eq!(part.1.as_deref(), Some("Implementer"));
    assert_eq!(part.2, "ada:implementer");

    // The thread never queues a `[result for …]` turn in the naming chat: its
    // one answer is the mention's.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        rig.core
            .doc_host
            .bot_turns()
            .map(|t| t.pending().is_empty())
            .unwrap_or(false),
        "no result turn is waiting"
    );
    assert_eq!(rig.replies("pond").len(), 1);
    // The thread's mention is settled and marked reported: a follow-up can
    // reopen it into the ordinary result path without this answer being sent
    // twice.
    let threads = rig.threads("pond").await;
    assert!(threads[0].get("mentionId").is_none(), "{threads:?}");
    assert!(threads[0]["resultTurnId"].as_str().is_some(), "{threads:?}");
    rig.core.shutdown().await;
}

/// A subbot mention in the bot's own conversation still starts a thread, but
/// the answer is written back into that same conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subbot_mention_in_the_bots_chat_answers_there() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    rig.subbot(json!({
        "subbotId": "reviewer",
        "name": "Reviewer",
        "scope": "own",
        "ownerBotId": "ada",
        "memory": "off",
        "readOnly": true,
    }))
    .await;

    let answer = rig
        .mention(&ada_chat, "@ada:reviewer look over the patch")
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"][0]["subbotId"], "reviewer");
    rig.wait_for("the reviewer answered", |rig| !rig.replies(&ada_chat).is_empty())
        .await;
    assert_eq!(rig.replies(&ada_chat).len(), 1);
    rig.core.shutdown().await;
}

/// An unknown name resolves to nothing: the answer says which handle went
/// nowhere, and no bot, chat or turn is created for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_handle_creates_nothing_and_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.thread("thread", "a thread").await;
    let before = rig.core.workspace.read_bots().unwrap().len();

    let answer = rig
        .mention("thread", "@nobody can you look at this?")
        .await
        .expect("mentionBots answers rather than failing");
    assert!(answer["mentions"].as_array().unwrap().is_empty());
    let unresolved = answer["unresolved"].as_array().unwrap();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0]["typed"], "nobody");
    assert_eq!(unresolved[0]["reason"], "unknown");

    // Nothing happened: no bot was made, no turn was queued, the thread has no
    // reply, and the only chat is the one the person already had.
    assert_eq!(rig.core.workspace.read_bots().unwrap().len(), before);
    assert_eq!(
        rig.core.doc_host.bot_turns().map(|t| t.pending().len()).unwrap_or(0),
        0
    );
    assert!(rig.replies("thread").is_empty());
    assert!(rig.ran().is_empty(), "nothing ran: {:?}", rig.ran());
    // A mention that names nobody at all is not an error either.
    let quiet = rig.mention("thread", "no bots here").await.expect("mentionBots");
    assert!(quiet["mentions"].as_array().unwrap().is_empty());
    assert!(quiet["unresolved"].as_array().unwrap().is_empty());
    rig.core.shutdown().await;
}

/// A mention typed in the bot's own conversation is `[mention]` — it is already
/// where the bot lives — and no reply is posted back into it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mention_in_the_bots_own_conversation_needs_no_reply_row() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;

    let answer = rig
        .mention(&ada_chat, "@ada remind me what we decided")
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"].as_array().unwrap().len(), 1);
    rig.wait_for("the bot ran", |rig| {
        rig.ran().iter().any(|p| p.contains("remind me what we decided"))
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|p| p.contains("remind me what we decided"))
        .expect("the turn");
    assert!(prompt.contains("[mention]"), "{prompt}");
    assert!(!prompt.contains("[mention in"), "nowhere to name: {prompt}");
    // Its answer is its own turn's, in its own conversation: nothing to post.
    assert!(rig
        .core
        .doc_host
        .bot_mentions()
        .map(|m| m.dump().is_empty())
        .unwrap_or(false));
    assert!(rig.replies(&ada_chat).is_empty());
    rig.core.shutdown().await;
}

/// A bot whose home is another device is named there: the answer says so
/// rather than pretending the handle names nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_on_another_device_says_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.thread("thread", "a thread").await;
    // The row says another device holds it (a synced bot from a peer).
    let mut bot = rig
        .core
        .workspace
        .bot("ada")
        .expect("read the bot")
        .expect("the bot");
    bot.device_id = "another-device".into();
    rig.core.workspace.upsert_bot(&bot).expect("move the bot's row");

    let answer = rig
        .mention("thread", "@ada can you look at this?")
        .await
        .expect("mentionBots");
    assert!(answer["mentions"].as_array().unwrap().is_empty());
    let unresolved = &answer["unresolved"][0];
    assert_eq!(unresolved["reason"], "unavailable");
    assert!(
        unresolved["detail"].as_str().unwrap_or_default().contains("another device"),
        "{unresolved}"
    );
    assert!(rig.ran().is_empty(), "nothing ran: {:?}", rig.ran());
    assert!(
        rig.core.doc_host.bot_turns().map(|t| t.pending().is_empty()).unwrap_or(false),
        "no turn queued for a chat this engine does not host"
    );
    rig.core.shutdown().await;
}

/// An archived bot steps aside (ADR 0004): it is not mentionable, and the answer
/// says its handle went nowhere rather than waking a bot with no identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_bot_is_not_mentionable() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada").await;
    rig.thread("thread", "a thread").await;
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": "ada", "archived": true }),
    )
    .await
    .expect("archive");

    let answer = rig
        .mention("thread", "@ada still there?")
        .await
        .expect("mentionBots");
    assert!(answer["mentions"].as_array().unwrap().is_empty());
    assert_eq!(answer["unresolved"][0]["reason"], "unknown");
    assert!(rig.ran().is_empty(), "nothing ran: {:?}", rig.ran());
    rig.core.shutdown().await;
}

/// The reply is idempotent across a restart: a mention written and answered
/// before the engine stopped is not posted again by the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_posted_reply_is_not_posted_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let rig = Rig::new(dir.path());
        rig.bot("ada", "Ada").await;
        rig.thread("thread", "the pond thread").await;
        rig.mention("thread", "@ada look at the flaky test").await.expect("mentionBots");
        rig.wait_for("the answer came back", |rig| rig.replies("thread").len() == 1)
            .await;
        rig.core.shutdown().await;
    }
    let rig = Rig::new(dir.path());
    // The next engine's supervisor reads the same file: the row is posted, so
    // nothing more goes out, and nothing is written into it twice.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.replies("thread").len(), 1);
    let user_entries = rig
        .entries("thread")
        .iter()
        .filter(|e| e.role == zeron_doc::MessageRole::System)
        .count();
    assert_eq!(user_entries, 1, "one reply entry, not two");
    rig.core.shutdown().await;
}
