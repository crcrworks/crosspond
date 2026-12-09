//! The bot turn queue and the wake machinery, end to end: a turn queued while
//! the engine is down, a turn arriving mid-turn, and exactly-once delivery
//! across a restart.
//!
//! These run against a real `EngineCore` (Loro/SQLite registry, doc host,
//! sessions engine, the queue's supervisor) over the in-memory IPC transport,
//! with a scripted harness that records what it was asked to run.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_turns::Timing;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

/// Records every prompt it runs. `hold` keeps a turn in flight until the test
/// releases it, which is how "a turn arriving mid-turn waits" is tested.
struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
    hold: Arc<tokio::sync::Semaphore>,
    holding: bool,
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
        if self.holding {
            // Blocks inside the stream: the turn stays in flight until the test
            // hands out the permit.
            let permit = self.hold.clone().acquire_owned().await;
            let events = futures::stream::unfold(Some(permit), |permit| async move {
                let permit = permit?;
                drop(permit);
                Some((
                    Ok(AgentEvent::Done {
                        status: DoneStatus::Completed,
                        result: None,
                        error: None,
                        session_id: Some("bot-turn".into()),
                    }),
                    None,
                ))
            });
            return Ok(events.boxed());
        }
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "noted".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-turn".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    hold: Arc<tokio::sync::Semaphore>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        Self::assemble(dir, false)
    }

    /// A rig whose turns are in flight until [`Rig::release`].
    fn holding(dir: &std::path::Path) -> Self {
        Self::assemble(dir, true)
    }

    /// Assemble over `dir`. Every rig opens the same queue: a second one is the
    /// engine starting again over what the last left.
    fn assemble(dir: &std::path::Path, holding: bool) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
            hold: hold.clone(),
            holding,
        }));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // Seconds of default waiting would make these tests slow; the queue's
        // behaviour is the same, only tighter.
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(Timing {
                tick: Duration::from_millis(50),
                retry: Duration::from_millis(20),
            });
        }
        Self {
            core,
            prompts,
            hold,
        }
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
        // Titled up front so no title run starts behind the test's back.
        self.core
            .workspace
            .rename_chat(chat_id, "Bot")
            .expect("pre-title");
    }

    async fn wake(&self, bot_id: &str, text: &str) -> serde_json::Value {
        self.rpc(
            methods::WAKE_BOT,
            json!({ "botId": bot_id, "text": text }),
        )
        .await
        .expect("wakeBot")
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn release(&self) {
        self.hold.add_permits(16);
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Everything the queue still owes.
    async fn queued(&self) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(methods::LIST_BOT_TURNS, json!({}))
            .await
            .expect("listBotTurns");
        listed["turns"].as_array().cloned().unwrap_or_default()
    }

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

/// A turn written while nothing is running is delivered when the engine starts:
/// once, labelled, and in the bot's own chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_queued_while_the_engine_is_down_is_delivered_once_on_boot() {
    let dir = tempfile::tempdir().unwrap();
    let chat_id;
    let queued_id;
    {
        let rig = Rig::new(dir.path());
        chat_id = rig.bot("ada").await;
        // Nothing may start a turn (the engine is on its way down): the wake is
        // written to the queue and goes no further.
        rig.core.doc_host.hold_work();
        let queued = rig.wake("ada", "the pond is on fire").await;
        queued_id = queued["turnId"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(rig.ran().is_empty(), "a held engine starts nothing");
        assert_eq!(rig.queued().await.len(), 1, "the turn is owed");
        rig.core.shutdown().await;
    }

    let rig = Rig::assemble(dir.path(), false);
    rig.wait_for("the queued turn ran", |rig| !rig.ran().is_empty())
        .await;
    // Exactly once: the second engine ran it, and nobody ran it twice.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let prompts = rig.ran();
    assert_eq!(prompts.len(), 1, "delivered once: {prompts:?}");
    assert!(
        prompts[0].contains("[mention]") && prompts[0].ends_with("the pond is on fire"),
        "the turn carries its label: {}",
        prompts[0]
    );
    // The label is in the transcript too, under the queued turn's own id.
    let entries = rig.entries(&chat_id);
    let message = entries
        .iter()
        .find(|entry| entry.id == queued_id)
        .expect("the queued id is the message id");
    assert!(
        matches!(&message.parts[0], zeron_doc::MessagePart::Text { text, .. } if text.starts_with("[mention]")),
        "{:?}",
        message.parts
    );
    assert!(rig.queued().await.is_empty(), "nothing is left owed");
    rig.core.shutdown().await;
}

/// A turn that arrives while one is in flight is not lost: it waits, then runs
/// after the first one, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_arriving_mid_turn_runs_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::holding(dir.path());
    let chat_id = rig.bot("ada").await;
    // The person starts a turn, and it stays in flight.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": chat_id, "text": "hold on" }),
    )
    .await
    .expect("queueMessage");
    rig.wait_for("the person's turn started", |rig| {
        rig.core.sessions.turn_in_flight(&chat_id)
    })
    .await;

    // A wake for the same chat now: the chat is busy, so it is queued, not
    // dropped and not interleaved.
    let woken = rig.wake("ada", "a thread you started finished").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.ran().len(), 1, "the wake did not cut into the live turn");
    assert_eq!(rig.queued().await.len(), 1, "and it is still owed");
    assert_eq!(rig.queued().await[0]["id"], woken["turnId"]);

    // The turn ends; the queued one goes after it.
    rig.release();
    rig.wait_for("the queued turn ran", |rig| rig.ran().len() == 2)
        .await;
    let prompts = rig.ran();
    assert!(prompts[1].ends_with("a thread you started finished"), "{:?}", prompts);
    assert!(rig.queued().await.is_empty(), "nothing is left owed");
    rig.core.shutdown().await;
}

/// A restart in the middle of delivering does not deliver twice: a turn whose
/// message already reached the chat is settled by the boot's reconciliation,
/// not handed over again (which would start a second run for one message).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_mid_delivery_does_not_deliver_twice() {
    let dir = tempfile::tempdir().unwrap();
    let chat_id;
    let turn_id;
    {
        let rig = Rig::new(dir.path());
        chat_id = rig.bot("ada").await;
        // What a crash between the hand-over and the queue's own bookkeeping
        // leaves: the message in the chat, the row still claimed. (Work is
        // held so this engine's own queue does not settle it first: the boot
        // after is the only thing that decides.)
        rig.core.doc_host.hold_work();
        let turns = rig.core.doc_host.bot_turns().expect("a queue");
        let turn = turns.enqueue(zeron_engine::bot_turns::NewTurn {
            bot_id: "ada".into(),
            chat_id: chat_id.clone(),
            label: zeron_proto::TurnLabel::Owed,
            body: "the pond is still unfixed".into(),
            reply_to: None,
            expectation_id: None,
        });
        turn_id = turn.id.clone();
        rig.core
            .doc_host
            .open(&chat_id)
            .expect("the chat")
            .write_user_message(&turn.id, "[owed]\n\nthe pond is still unfixed", 0)
            .expect("the message lands");
        turns.claim(&turn.id);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(rig.ran().is_empty(), "a held engine starts nothing");
        rig.core.shutdown().await;
    }

    let rig = Rig::assemble(dir.path(), false);
    rig.wait_for("the boot reconciles the claim", |rig| {
        rig.core
            .doc_host
            .bot_turns()
            .map(|turns| turns.pending().is_empty())
            == Some(true)
    })
    .await;
    // The claim is settled here; what may still run is boot recovery's revival
    // of a prompt whose run never started — once, and not the queue's doing.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        rig.ran().len() <= 1,
        "one turn is one run, however it was resumed: {:?}",
        rig.ran()
    );
    let entries = rig.entries(&chat_id);
    assert_eq!(
        entries.iter().filter(|entry| entry.id == turn_id).count(),
        1,
        "one message for one turn: {:?}",
        entries.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>()
    );
    assert!(rig.queued().await.is_empty(), "and it is not owed again");
    rig.core.shutdown().await;
}

/// A turn claimed by a crash that never reached the chat waits again, and is
/// delivered exactly once after the restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_claimed_by_a_crash_is_queued_again() {
    let dir = tempfile::tempdir().unwrap();
    let queued_id;
    let chat_id;
    {
        // No supervisor runs here: the turn is written and claimed, as a crash
        // between the claim and the hand-over leaves it.
        let rig = Rig::new(dir.path());
        chat_id = rig.bot("ada").await;
        rig.core.doc_host.hold_work();
        let queued = rig.wake("ada", "the pond is on fire").await;
        queued_id = queued["turnId"].as_str().unwrap().to_string();
        rig.core.doc_host.bot_turns().unwrap().claim(&queued_id);
        tokio::time::sleep(Duration::from_millis(200)).await;
        rig.core.shutdown().await;
        assert!(rig.ran().is_empty());
    }

    let rig = Rig::assemble(dir.path(), false);
    rig.wait_for("the re-queued turn ran", |rig| !rig.ran().is_empty())
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.ran().len(), 1, "delivered once: {:?}", rig.ran());
    let entries = rig.entries(&chat_id);
    assert_eq!(entries.iter().filter(|entry| entry.id == queued_id).count(), 1);
    assert!(rig.queued().await.is_empty());
    rig.core.shutdown().await;
}

/// Every label a caller may ask for lands as its own bracketed line, and the
/// bot's prompt teaches the same set.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_label_reaches_the_bot_as_its_own_line() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let labels = [
        (json!({ "kind": "message", "from": "Bo" }), "[message from Bo]"),
        (json!({ "kind": "result", "about": "the failing test" }), "[result for the failing test]"),
        (json!({ "kind": "mention", "chat": "pond" }), "[mention in pond]"),
        (json!({ "kind": "owed" }), "[owed]"),
    ];
    for (label, line) in &labels {
        rig.rpc(
            methods::WAKE_BOT,
            json!({
                "botId": "ada",
                "chatId": chat_id,
                "text": "what is going on",
                "label": label,
            }),
        )
        .await
        .expect("wakeBot with a label");
        // The prompt *ends* with this turn: the discipline above it names every
        // label too, so only the ending says which one was delivered.
        let end = format!("{line}\n\nwhat is going on");
        rig.wait_for("the labelled turn ran", |rig| {
            rig.ran().last().is_some_and(|prompt| prompt.ends_with(&end))
        })
        .await;
    }
    let prompts = rig.ran();
    assert_eq!(prompts.len(), labels.len(), "{prompts:?}");
    for (prompt, (_, line)) in prompts.iter().zip(labels.iter()) {
        assert!(prompt.starts_with("You are Ada, a Crosspond bot."), "{prompt}");
        assert!(prompt.contains("## Waking up"), "the prompt teaches labels: {prompt}");
        assert!(
            prompt.ends_with(&format!("{line}\n\nwhat is going on")),
            "{line} is the turn's own label: {prompt}"
        );
    }
    rig.core.shutdown().await;
}

/// What a wake refuses: an unknown bot, an archived one, a chat that is not
/// the bot's, and a label that is not in the set. Nothing is queued by them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_that_cannot_land_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.create_chat("plain").await;

    let refused = |result: Result<serde_json::Value, String>| match result {
        Err(error) => error,
        Ok(value) => panic!("expected a refusal, got {value}"),
    };
    let unknown = refused(rig.rpc(methods::WAKE_BOT, json!({ "botId": "nobody", "text": "hi" })).await);
    assert!(unknown.contains("no such bot"), "{unknown}");
    let not_theirs = refused(
        rig.rpc(
            methods::WAKE_BOT,
            json!({ "botId": "ada", "chatId": "plain", "text": "hi" }),
        )
        .await,
    );
    assert!(not_theirs.contains("not ada's conversation"), "{not_theirs}");
    let label = refused(
        rig.rpc(
            methods::WAKE_BOT,
            json!({
                "botId": "ada",
                "chatId": chat_id,
                "text": "hi",
                "label": { "kind": "routine" },
            }),
        )
        .await,
    );
    assert!(label.contains("no such turn label"), "{label}");
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": "ada", "archived": true }),
    )
    .await
    .expect("archive");
    let archived = refused(
        rig.rpc(methods::WAKE_BOT, json!({ "botId": "ada", "text": "hi" }))
            .await,
    );
    assert!(archived.contains("archived"), "{archived}");
    assert!(rig.queued().await.is_empty(), "a refused wake queues nothing");
    rig.core.shutdown().await;
}

// ---- bot-to-bot mail (issue #5) -------------------------------------------

/// The engine's `service()` for `caller` as an agent sees it: what a run's own
/// MCP server reaches, pinned to its chat.
fn as_agent(core: &EngineCore, chat: &str) -> std::sync::Arc<dyn zeron_rpc::RpcService> {
    zeron_rpc::agent_service(core.rpc_service(), chat.to_string())
}

/// Two bots, each with its conversation.
async fn two_bots(rig: &Rig) -> (String, String) {
    let ada = rig.bot("ada").await;
    let bo = rig.bot("bo").await;
    rig.core
        .workspace
        .rename_bot("bo", "Bo")
        .expect("name the second bot");
    (ada, bo)
}

/// One bot writes to another, from inside its own turn: the message lands as a
/// labelled turn in the recipient's conversation, and the send answers at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_writes_to_another_bot_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, bo_chat) = two_bots(&rig).await;
    let sent = zeron_rpc::with_caller(
        zeron_rpc::Caller::Agent { chat: Some(ada_chat.clone()) },
        as_agent(&rig.core, &ada_chat).handle(
            methods::MESSAGE_BOT,
            json!({ "name": "Bo", "text": "the pond test is red" }),
        ),
    )
    .await
    .expect("messageBot");
    let zeron_rpc::RpcReply::Value(sent) = sent else {
        panic!("a stream");
    };
    assert_eq!(sent["botId"], "bo");
    assert_eq!(sent["chatId"], bo_chat.as_str());

    // Bo is woken with it, labelled as mail from Ada.
    rig.wait_for("Bo was woken", |rig| !rig.ran().is_empty()).await;
    let prompt = rig.ran().last().cloned().unwrap();
    assert!(prompt.contains("[message from Ada]"), "{prompt}");
    assert!(prompt.ends_with("the pond test is red"), "{prompt}");
    // And the message is in Bo's transcript, under the queue's own id.
    let entries = rig.entries(&bo_chat);
    let turn_id = sent["turnId"].as_str().unwrap();
    assert!(
        entries.iter().any(|entry| entry.id == turn_id),
        "{:?}",
        entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>()
    );

    // Bo answers: the reply comes back to Ada as her own turn.
    zeron_rpc::with_caller(
        zeron_rpc::Caller::Agent { chat: Some(bo_chat.clone()) },
        as_agent(&rig.core, &bo_chat).handle(
            methods::MESSAGE_BOT,
            json!({ "bot": "ada", "text": "on it", "reply": true }),
        ),
    )
    .await
    .expect("the reply");
    rig.wait_for("Ada heard back", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[reply from Bo]"))
    })
    .await;
    let reply = rig.ran().last().cloned().unwrap();
    assert!(reply.contains("You are Ada"), "the reply runs as Ada: {reply}");
    assert!(reply.contains("[reply from Bo]"), "{reply}");
    assert!(reply.ends_with("on it"), "{reply}");
    rig.core.shutdown().await;
}

/// A bot whose message cannot land hears why, as a turn of its own — never a
/// silent drop. (Here: the recipient's conversation is archived between the
/// send and the delivery.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_that_cannot_land_comes_back_as_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    {
        let rig = Rig::new(dir.path());
        let (ada_chat, bo_chat) = two_bots(&rig).await;
        // Nothing may start a turn while the message is written (the engine is
        // on its way down): the queue takes it and the delivery decides its fate.
        rig.core.doc_host.hold_work();
        zeron_rpc::with_caller(
            zeron_rpc::Caller::Agent { chat: Some(ada_chat.clone()) },
            as_agent(&rig.core, &ada_chat).handle(
                methods::MESSAGE_BOT,
                json!({ "bot": "bo", "text": "the pond test is red" }),
            ),
        )
        .await
        .expect("messageBot");
        // The person put Bo's conversation away, so Bo's turn can never run.
        rig.core
            .workspace
            .set_chat_archived(&bo_chat, true)
            .expect("archive the chat");
        rig.core.shutdown().await;
    }

    let rig = Rig::assemble(dir.path(), false);
    rig.wait_for("Ada is told", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[undelivered to Bo]"))
    })
    .await;
    let prompt = rig.ran().last().cloned().unwrap();
    assert!(prompt.contains("[undelivered to Bo]"), "{prompt}");
    assert!(prompt.contains("archived"), "it says why: {prompt}");
    // The sender is the one told, once, and nothing is left owed.
    assert!(
        !rig.ran().iter().any(|prompt| prompt.contains("the pond test is red")),
        "the message itself never ran anywhere: {:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// What mail refuses, by name: an unknown bot, an archived one, a name two bots
/// share, a sender that is not a bot's own conversation, and a bot writing to
/// itself. Nothing is queued by any of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_that_cannot_be_addressed_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, _bo_chat) = two_bots(&rig).await;
    rig.create_chat("plain").await;
    // A second bot with Bo's name: the name is no longer an address.
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "bo-two", "name": "Bo",
            "backend": { "harness": "mock", "model": "mock-1" },
            "conversationChatId": "bo-two-chat",
        }),
    )
    .await
    .expect("createBot");
    rig.create_chat("bo-two-chat").await;

    let refused = |result: Result<zeron_rpc::RpcReply, zeron_rpc::RpcError>| match result {
        Err(error) => error.to_string(),
        Ok(_) => panic!("expected a refusal"),
    };
    async fn send(rig: &Rig, chat: &str, params: serde_json::Value) -> Result<zeron_rpc::RpcReply, zeron_rpc::RpcError> {
        as_agent(&rig.core, chat).handle(methods::MESSAGE_BOT, params).await
    }
    let unknown = refused(send(&rig, &ada_chat, json!({ "bot": "nobody", "text": "hi" })).await);
    assert!(unknown.contains("no such bot"), "{unknown}");
    let ambiguous = refused(send(&rig, &ada_chat, json!({ "name": "Bo", "text": "hi" })).await);
    assert!(ambiguous.contains("names 2 bots"), "{ambiguous}");
    let not_a_bot = refused(send(&rig, "plain", json!({ "bot": "bo", "text": "hi" })).await);
    assert!(not_a_bot.contains("not a bot's own conversation"), "{not_a_bot}");
    let itself = refused(send(&rig, &ada_chat, json!({ "bot": "ada", "text": "hi" })).await);
    assert!(itself.contains("cannot message itself"), "{itself}");

    // The listing names both, and marks what can be reached from here.
    let listed = rig.rpc(methods::LIST_BOTS, json!({})).await.expect("listBots");
    let bots = listed["bots"].as_array().unwrap();
    // Two Bo's, Ada, and the settings bot the engine seeds (#39).
    assert_eq!(bots.len(), 4, "{listed}");
    assert_eq!(bots[0]["name"], "Ada", "ordered by name: {listed}");
    assert!(bots.iter().all(|bot| bot["local"] == true), "{listed}");

    // Archived: refused, and nothing was queued by any of the above.
    rig.rpc(methods::SET_BOT_ARCHIVED, json!({ "botId": "bo", "archived": true }))
        .await
        .expect("archive");
    let archived = refused(send(&rig, &ada_chat, json!({ "bot": "bo", "text": "hi" })).await);
    assert!(archived.contains("archived"), "{archived}");
    assert!(rig.queued().await.is_empty(), "a refused message queues nothing");
    rig.core.shutdown().await;
}

/// The etiquette is in the bot's prompt, and only in the conversation that has
/// the identity to act on it (a thread it spawned has not).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_teaches_mail_only_where_it_can_be_sent() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ = rig.bot("ada").await;
    rig.rpc(methods::WAKE_BOT, json!({ "botId": "ada", "text": "hello" }))
        .await
        .expect("wake");
    rig.wait_for("the turn ran", |rig| !rig.ran().is_empty()).await;
    let prompt = rig.ran().last().cloned().unwrap();
    assert!(prompt.contains("## Other bots"), "{prompt}");
    assert!(prompt.contains("message_bot"), "{prompt}");
    // Issue #470: handing work to one bot is a chat of that bot's, and a
    // collaboration thread is kept for several bots or the person.
    assert!(
        prompt.contains("work to one bot is a chat of that bot's"),
        "{prompt}"
    );
    assert!(
        prompt.contains("several bots or the person following along"),
        "{prompt}"
    );
    assert!(prompt.contains("Do not wait for an answer") || prompt.contains("Do not wait"), "{prompt}");
    // What it names, a bot can reach: `reply: true` on `message_bot`, which is
    // the whole of answering. A tool or parameter a bot cannot call — a turn
    // queue verb an agent token is refused (`WakeBot`, `ListBotTurns`), or a
    // `message_bot` argument the tool does not have — must not be taught.
    assert!(prompt.contains("reply: true"), "{prompt}");
    for unreachable in ["replyToTurnId", "list_bot_turns", "WakeBot", "ListBotTurns"] {
        assert!(
            !prompt.contains(unreachable),
            "the prompt teaches {unreachable}, which a bot cannot call: {prompt}"
        );
    }
    rig.core.shutdown().await;
}

// ---- chat-first one-to-one delegation (issue #470) ------------------------

/// A helper that sends from `from` as an agent.
async fn send_as(
    rig: &Rig,
    from: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match as_agent(&rig.core, from).handle(methods::MESSAGE_BOT, params).await {
        Ok(zeron_rpc::RpcReply::Value(value)) => Ok(value),
        Ok(_) => Err("a stream".into()),
        Err(error) => Err(error.to_string()),
    }
}

/// Issue #470: one bot handing work to one bot does it in a chat of the target
/// bot's, not a collaboration thread. The first message makes that chat; the
/// target's turn runs there; the reply comes back; the follow-up reuses the same
/// chat rather than opening a second one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_to_one_delegation_works_in_a_chat_of_the_target_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, bo_chat) = two_bots(&rig).await;

    // Ada delegates, naming a chat of Bo's that does not exist yet: the engine
    // makes it as Bo's own chat and the request lands there.
    let delegated = send_as(
        &rig,
        &ada_chat,
        json!({
            "bot": "bo",
            "text": "audit the parser and report",
            "chat": "bo-audit-chat",
            "createChat": true,
        }),
    )
    .await
    .expect("the first message makes the chat");
    assert_eq!(delegated["chatId"], "bo-audit-chat");
    // It is Bo's, on Bo's device, a user-facing chat and no child of Ada's.
    let made = rig
        .core
        .workspace
        .chat("bo-audit-chat")
        .unwrap()
        .expect("the chat exists");
    assert_eq!(made.bot_id.as_deref(), Some("bo"));
    assert_eq!(made.device_id, rig.core.device_id, "it runs where Bo does");
    assert!(made.parent_chat_id.is_none(), "it is not a collaboration thread");
    assert!(made.is_bot_user_chat_of(&rig.core.workspace.bot("bo").unwrap().unwrap()));

    // Bo is woken with it in that chat, labelled as a message from Ada.
    rig.wait_for("Bo reads the request", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("audit the parser and report"))
    })
    .await;
    let prompt = rig.ran().last().cloned().unwrap();
    assert!(prompt.contains("[message from Ada]"), "{prompt}");

    // Bo answers in the chat it was asked in: the reply goes back to Ada.
    let answered = send_as(
        &rig,
        "bo-audit-chat",
        json!({ "bot": "ada", "text": "parser is clean", "reply": true }),
    )
    .await
    .expect("the answer");
    assert_eq!(answered["chatId"], ada_chat, "the answer returns to Ada's chat");
    rig.wait_for("Ada hears back", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[reply from Bo]"))
    })
    .await;

    // A follow-up names the same chat: the work continues there, and no
    // second chat is cut.
    let follow_up = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "and the fuzz target?", "chat": "bo-audit-chat" }),
    )
    .await
    .expect("the follow-up is routed");
    assert_eq!(
        follow_up["chatId"], "bo-audit-chat",
        "the follow-up reuses the intended chat"
    );
    let chats = rig.core.workspace.read_chats().unwrap();
    let bo_chats = chats
        .iter()
        .filter(|chat| chat.bot_id.as_deref() == Some("bo"))
        .count();
    assert_eq!(bo_chats, 2, "Bo has one more chat and its main conversation: {chats:?}");

    // Bo's main conversation never saw any of it.
    assert!(
        rig.entries(&bo_chat).is_empty(),
        "the delegation did not spill into Bo's main conversation"
    );
    rig.core.shutdown().await;
}

/// Issue #470: a question that opened a wait records the chat it was asked in,
/// so a follow-up that names no chat continues that same exchange rather than
/// guessing at a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_up_without_a_chat_continues_the_pairs_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, _bo_chat) = two_bots(&rig).await;
    let asked = send_as(
        &rig,
        &ada_chat,
        json!({
            "bot": "bo",
            "text": "audit the parser",
            "chat": "bo-audit-chat",
            "createChat": true,
            "expectsReply": true,
        }),
    )
    .await
    .expect("the question is asked in Bo's chat");
    assert_eq!(asked["chatId"], "bo-audit-chat");
    // A second, unrelated chat of Bo's exists, so an inferred chat would be a
    // guess — the ledger row is what decides.
    rig.rpc(methods::MUTATE, json!({
        "op": "createChat",
        "chatId": "bo-other",
        "deviceId": rig.core.device_id,
        "config": { "harness": "mock", "sandbox": "workspace-write" },
    }))
    .await
    .expect("another chat");
    rig.core
        .workspace
        .set_chat_bot_as("bo-other", "bo", zeron_proto::BotChatKind::Chat)
        .expect("it is Bo's");

    let follow_up = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "how far did you get?" }),
    )
    .await
    .expect("the follow-up is routed");
    assert_eq!(
        follow_up["chatId"], "bo-audit-chat",
        "it continues the exchange the wait recorded"
    );
    rig.core.shutdown().await;
}

/// Issue #470: a chat that already exists and is somebody's is never taken over
/// by `createChat`, so a stale id cannot hand a delegation a different bot's
/// chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creating_a_chat_that_exists_is_refused_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, _bo_chat) = two_bots(&rig).await;
    rig.create_chat("someone-elses").await;
    let refused = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "hi", "chat": "someone-elses", "createChat": true }),
    )
    .await
    .expect_err("an existing chat is not remade");
    assert!(
        refused.contains("is not a chat of") || refused.contains("already exists"),
        "{refused}"
    );
    let row = rig
        .core
        .workspace
        .chat("someone-elses")
        .unwrap()
        .expect("the chat is still there");
    assert_eq!(row.bot_id, None, "it did not become Bo's");
    rig.core.shutdown().await;
}

/// Issue #470 (review finding 1): reporting back must work when the delegating
/// bot owns more than one chat. The pair's chat is recorded durably when the
/// message is queued, so a plain `reply: true` with no durable expectation —
/// whose ask has already settled out of the queue — still routes back to the
/// chat the delegation came from, not a refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_routes_back_even_when_the_delegating_bot_has_many_chats() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_main, _bo_chat) = two_bots(&rig).await;
    // Ada owns a second chat: the single-chat fallback no longer hides the
    // routing, and the durable pair record is what decides.
    let ada_second = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("a second chat of Ada's")["chatId"]
        .as_str()
        .unwrap()
        .to_string();

    // Ada delegates from that second chat, making Bo's chat.
    let delegated = send_as(
        &rig,
        &ada_second,
        json!({
            "bot": "bo",
            "text": "audit the parser",
            "chat": "bo-audit",
            "createChat": true,
        }),
    )
    .await
    .expect("the delegation lands in Bo's chat");
    assert_eq!(delegated["chatId"], "bo-audit");
    rig.wait_for("Bo reads it", |rig| {
        rig.ran().iter().any(|p| p.contains("audit the parser"))
    })
    .await;

    // Bo reports back with a plain reply and no expectation id: it must return
    // to the chat the delegation came from (Ada's second chat), not be refused.
    let answered = send_as(
        &rig,
        "bo-audit",
        json!({ "bot": "ada", "text": "parser is clean", "reply": true }),
    )
    .await
    .expect("the report-back is routed, not refused");
    assert_eq!(
        answered["chatId"], ada_second,
        "the reply returns to the chat the delegation came from"
    );
    assert_ne!(answered["chatId"], ada_main, "not Ada's main conversation");
    rig.core.shutdown().await;
}

/// Issue #470: a named chat that is not the target bot's is refused by name, and
/// nothing is made or queued — a delegation cannot be pointed at a chat of some
/// other bot by a mistyped id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delegation_names_a_chat_of_the_target_bot_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, _bo_chat) = two_bots(&rig).await;
    rig.create_chat("plain").await;

    // A chat that is nobody's bot.
    let wrong = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "hi", "chat": "plain" }),
    )
    .await
    .expect_err("a chat of nobody's is refused");
    assert!(wrong.contains("no chat plain of bo"), "{wrong}");

    // Ada's own chat is not Bo's.
    let own = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "hi", "chat": ada_chat }),
    )
    .await
    .expect_err("a chat of the sender's is not the target's");
    assert!(own.contains("no chat") || own.contains("is not one of bo's chats"), "{own}");

    // Creating without naming a chat is refused: nothing is made on a guess.
    let unaimed = send_as(
        &rig,
        &ada_chat,
        json!({ "bot": "bo", "text": "hi", "createChat": true }),
    )
    .await
    .expect_err("createChat without a chat id is refused");
    assert!(unaimed.contains("createChat makes the chat it names"), "{unaimed}");
    rig.core.shutdown().await;
}

/// Issue #470: the "with no chat named" fallback is what the prompt and schema
/// now say — the one chat the target has, else a refusal naming it when there
/// are several and no shared history. This is the wording's promise, verified.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_without_a_chat_uses_the_single_chat_or_asks_for_one() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_chat, _bo_chat) = two_bots(&rig).await;

    // Bo has exactly one chat: the message goes there without naming it.
    let single = send_as(&rig, &ada_chat, json!({ "bot": "bo", "text": "hello" }))
        .await
        .expect("a single-chat bot takes it without a chat");
    assert_eq!(single["chatId"], "bo-chat");

    // Bo now has a second chat, and there is no shared history yet between Ada
    // and Bo's second chat: the engine asks which, rather than guessing.
    rig.rpc(methods::NEW_BOT_CHAT, json!({ "botId": "bo" }))
        .await
        .expect("a second chat of Bo's");
    // (The first message above recorded the pair's chat, so a follow-up with no
    // chat still goes there — the record, not a guess.)
    let follow = send_as(&rig, &ada_chat, json!({ "bot": "bo", "text": "again" }))
        .await
        .expect("the recorded pair chat is reused");
    assert_eq!(follow["chatId"], "bo-chat");

    // A fresh sender with no history and a target that has two chats is asked.
    let (cy_chat, _) = {
        let cy = rig.bot("cy").await;
        (cy, ())
    };
    rig.rpc(methods::NEW_BOT_CHAT, json!({ "botId": "bo" }))
        .await
        .expect("a third chat of Bo's");
    let refused = send_as(&rig, &cy_chat, json!({ "bot": "bo", "text": "hi" }))
        .await
        .expect_err("more than one chat and no history asks which");
    assert!(refused.contains("which chat of bo"), "{refused}");
    rig.core.shutdown().await;
}

/// Issue #470 (review v2): a recorded pair chat that the person has *deleted* is
/// not handed back — the reply falls through to a chat that still exists rather
/// than failing with "conversation is missing".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_pair_chat_does_not_strand_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (ada_main, _bo_chat) = two_bots(&rig).await;
    let ada_second = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("a second chat of Ada's")["chatId"]
        .as_str()
        .unwrap()
        .to_string();
    send_as(
        &rig,
        &ada_second,
        json!({ "bot": "bo", "text": "audit", "chat": "bo-audit", "createChat": true }),
    )
    .await
    .expect("the delegation lands and records the pair");
    rig.wait_for("Bo ran it", |rig| {
        rig.ran().iter().any(|p| p.contains("audit"))
    })
    .await;

    // The person deletes Ada's second chat — the one the pair record names.
    rig.rpc(methods::MUTATE, json!({ "op": "deleteChat", "chatId": ada_second }))
        .await
        .expect("deleteChat");

    // The reply must not be stranded on the deleted chat.
    let answered = send_as(
        &rig,
        "bo-audit",
        json!({ "bot": "ada", "text": "parser is clean", "reply": true }),
    )
    .await
    .expect("the reply routes to a chat that still exists");
    assert_eq!(
        answered["chatId"], ada_main,
        "it falls through to Ada's surviving chat, not the deleted one"
    );
    rig.core.shutdown().await;
}
