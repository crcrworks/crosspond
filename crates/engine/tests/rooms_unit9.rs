//! Unit 9 of the chat-centric rooms design (issue #917): the speech-volume
//! defaults from §3.6 tuned from a measured multi-bot room run. The measurement
//! drives the room through the real decision service and records the §3.6
//! counters; the bounds asserted here are the tuned initial values.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::room_decision::{
    DEFAULT_CONSECUTIVE_BOT_LIMIT, DEFAULT_DEBOUNCE, DEFAULT_DUPLICATE_WINDOW,
    DEFAULT_MAX_WAIT, DecisionTiming, RoomDecisionModel, RoomVerbosity,
};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SessionStatus,
    SteeringMode,
};
use zeron_rpc::methods;

struct Recorder;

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
        let _ = request;
        let events = vec![Ok(AgentEvent::Done {
            status: DoneStatus::Completed,
            result: None,
            error: None,
            session_id: None,
        })];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct FixedModel;

#[async_trait]
impl RoomDecisionModel for FixedModel {
    async fn decide(&self, input: &str) -> Result<String, String> {
        // An eager conversational model: for a person's message it picks the
        // next of three participants; for a bot's unaddressed note it also
        // picks a bot (the exact bias the initial §3.6 values bound).
        let order = ["ada", "bo", "cy"];
        let picked = if input.contains("from Ada") {
            "bo"
        } else if input.contains("from Bo") {
            "cy"
        } else if input.contains("from Cy") {
            "ada"
        } else {
            // A person's message: rotate on how many human messages precede it.
            let n = input.matches("person message").count();
            order[n % order.len()]
        };
        Ok(json!({ "wake": [picked], "reason": "measured eager model" }).to_string())
    }
}

struct Rig {
    core: EngineCore,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(TurnTiming {
                tick: Duration::from_millis(20),
                retry: Duration::from_millis(10),
            });
        }
        core.room_decider.set_timing(DecisionTiming {
            debounce: Duration::from_millis(30),
            max_wait: Duration::from_millis(90),
            duplicate_window: DEFAULT_DUPLICATE_WINDOW,
            decision_timeout: Duration::from_secs(5),
        });
        Self { core }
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

    async fn bot(&self, id: &str, name: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": name,
                "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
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
        chat_id
    }

    async fn room(&self, chat_id: &str) {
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
        self.core.workspace.rename_chat(chat_id, "Measured Room").unwrap();
    }

    async fn join(&self, room: &str, bot_id: &str) {
        let chat = format!("{bot_id}-chat");
        self.rpc(
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": room, "botId": bot_id }),
        )
        .await
        .expect("inviteParticipant");
        self.wait_for("invitation wake settles", |rig| {
            rig.core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
                && rig
                    .core
                    .sessions
                    .session_status(room)
                    .is_none_or(|s| !matches!(s.status, SessionStatus::Working))
        })
        .await;
        self.as_agent(&chat, methods::JOIN_ROOM, json!({ "chatId": room }))
            .await
            .expect("joinRoom");
    }

    async fn human_says(&self, room: &str, text: &str) {
        self.rpc(
            methods::QUEUE_MESSAGE,
            json!({ "chatId": room, "text": text }),
        )
        .await
        .expect("queueMessage");
    }

    async fn bot_says(&self, bot_id: &str, room: &str, text: &str) {
        let own = format!("{bot_id}-chat");
        self.as_agent(
            &own,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": text }),
        )
        .await
        .expect("roomSay");
    }

    fn log_len(&self) -> usize {
        self.core.room_decider.log().len()
    }

    async fn wait_log(&self, want: usize) {
        self.wait_for("decision log", |rig| rig.log_len() >= want).await;
    }

    async fn wait_idle(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let turns_pending = self
                .core
                .doc_host
                .bot_turns()
                .is_some_and(|turns| !turns.pending().is_empty());
            let status = self.core.sessions.session_status("measured-room");
            let busy = status.is_some_and(|s| s.status == SessionStatus::Working);
            if !turns_pending && !busy && self.log_len() >= 1 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let again_pending = self
                    .core
                    .doc_host
                    .bot_turns()
                    .is_some_and(|turns| !turns.pending().is_empty());
                let again_busy = self
                    .core
                    .sessions
                    .session_status("measured-room")
                    .is_some_and(|s| s.status == SessionStatus::Working);
                if !again_pending && !again_busy {
                    return;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "room never went idle; metrics: {:?}",
                self.core.room_decider.metrics()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }


}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn measured_eager_room_volume_sets_the_normal_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada = rig.bot("ada", "Ada").await;
    let _bo = rig.bot("bo", "Bo").await;
    let _cy = rig.bot("cy", "Cy").await;
    rig.room("measured-room").await;
    rig.join("measured-room", "ada").await;
    rig.join("measured-room", "bo").await;
    rig.join("measured-room", "cy").await;
    rig.core.set_room_decision_model(Some(Arc::new(FixedModel)));

    let human_messages = 3;
    let mut expected_logs = 0usize;
    let mut bot_reply_seq = 0usize;
    for i in 1..=human_messages {
        rig.human_says("measured-room", &format!("person message {i}"))
            .await;
        expected_logs += 1;
        rig.wait_log(expected_logs).await;
        // Drive the eager room: each selected bot posts one room message, and
        // the decision service decides again for that unaddressed bot message.
        loop {
            let row = rig.core.room_decider.log().last().cloned().unwrap();
            let Some(speaker) = row.woken.first().cloned() else {
                break;
            };
            bot_reply_seq += 1;
            rig.bot_says(&speaker, "measured-room", &format!("bot reply {bot_reply_seq}"))
                .await;
            expected_logs += 1;
            rig.wait_log(expected_logs).await;
            if rig.core.room_decider.is_paused("measured-room") || bot_reply_seq > 30 {
                break;
            }
        }
        rig.wait_idle().await;
    }
    let metrics = rig.core.room_decider.metrics();
    let log = rig.core.room_decider.log();
    let human_logs: Vec<_> = log
        .iter()
        .filter(|row| matches!(row.kind, zeron_engine::room_decision::RoomEventKind::HumanMessage))
        .collect();
    let bot_logs: Vec<_> = log
        .iter()
        .filter(|row| matches!(row.kind, zeron_engine::room_decision::RoomEventKind::BotMessage))
        .collect();
    let bot_replies = bot_reply_seq;
    let decisions_per_human = if human_logs.is_empty() {
        0.0
    } else {
        metrics.decision_calls as f64 / human_logs.len() as f64
    };
    eprintln!(
        "MEASURED_ROOM metrics={metrics:?} human_logs={} bot_logs={} bot_runs={} decisions_per_human={decisions_per_human:.2} human_input_tokens_total={} human_output_tokens_total={}",
        human_logs.len(),
        bot_logs.len(),
        bot_replies,
        metrics.decision_input_tokens_total,
        metrics.decision_output_tokens_total,
    );

    // The tuned initial bounds (see docs/design/chat-centric-rooms.md §3.6).
    assert_eq!(rig.core.room_decider.verbosity("measured-room"), RoomVerbosity::Normal);
    // Normal verbosity: one bot for a person's unaddressed message.
    for row in &human_logs {
        assert_eq!(row.woken.len(), 1, "human wake clamped to one: {row:?}");
    }
    // Normal verbosity: bot-to-bot chatter does not wake another bot; only a
    // strong cue (mention/reply) does. With the measured default, the eager
    // model's bot-message picks are clamped to zero.
    for row in &bot_logs {
        assert!(row.woken.is_empty(), "bot message woke nobody by default: {row:?}");
    }
    assert!(
        metrics.consecutive_bot_turns_max <= DEFAULT_CONSECUTIVE_BOT_LIMIT as u64,
        "{metrics:?}"
    );
    assert_eq!(metrics.pauses, 0, "normal conversation does not hit the pause: {metrics:?}");
    assert_eq!(metrics.decision_failures, 0, "{metrics:?}");
    assert_eq!(metrics.decision_input_over_limit, 0, "{metrics:?}");
    assert_eq!(metrics.decision_output_over_limit, 0, "{metrics:?}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn measured_batching_coalesces_a_person_burst_with_the_default_timing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    // The default timing itself is what this test measures (2 s debounce).
    rig.core.room_decider.set_timing(DecisionTiming {
        debounce: DEFAULT_DEBOUNCE,
        max_wait: DEFAULT_MAX_WAIT,
        duplicate_window: DEFAULT_DUPLICATE_WINDOW,
        decision_timeout: Duration::from_secs(5),
    });
    let _ada = rig.bot("ada", "Ada").await;
    let _bo = rig.bot("bo", "Bo").await;
    rig.room("measured-room").await;
    rig.join("measured-room", "ada").await;
    rig.join("measured-room", "bo").await;
    rig.core.set_room_decision_model(Some(Arc::new(FixedModel)));

    let started = Instant::now();
    for i in 1..=4 {
        rig.human_says("measured-room", &format!("person message {i}"))
            .await;
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    rig.wait_log(1).await;
    let elapsed = started.elapsed();
    let metrics = rig.core.room_decider.metrics();
    eprintln!(
        "MEASURED_BATCH elapsed_ms={} decision_calls={} woken={}",
        elapsed.as_millis(),
        metrics.decision_calls,
        metrics.woken_total
    );
    assert_eq!(DEFAULT_DEBOUNCE, Duration::from_millis(2_000));
    assert_eq!(DEFAULT_MAX_WAIT, Duration::from_millis(5_000));
    assert_eq!(
        metrics.decision_calls, 1,
        "four messages 600 ms apart coalesce into one decision: {metrics:?}"
    );
    assert!(
        elapsed >= DEFAULT_DEBOUNCE,
        "the batch waited the debounce window: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the measured 4 x 600 ms burst settles within one debounce window: {elapsed:?}"
    );
    rig.core.shutdown().await;
}
