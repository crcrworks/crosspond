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
