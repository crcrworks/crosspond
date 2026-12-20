//! Unit 5 of the chat-centric rooms design (issue #917): participant cursors
//! and delta-only wake context, the rolling room summary, conversation vs work
//! turn prompt/tool profiles, decision I/O limit measurement, and the durable
//! turn queue's exactly-once resumability over rooms.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole, SessionMessageEntry};
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::room_decision::{
    DECISION_INPUT_CHAR_LIMIT, DECISION_INPUT_TOKEN_LIMIT, DECISION_OUTPUT_TOKEN_LIMIT,
    DecisionTiming, RoomDecisionModel,
};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SessionStatus,
    SteeringMode,
};
use zeron_rpc::methods;

fn is_invitation_prompt(prompt: &str) -> bool {
    prompt.starts_with("[invitation from") || prompt.contains("\n[invitation from")
}

fn delta_section(prompt: &str) -> &str {
    prompt
        .split("New since your last look")
        .nth(1)
        .and_then(|rest| rest.split("Trigger:").next())
        .unwrap_or("")
}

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
        let who = if request.prompt.contains("You are Ada") {
            "Ada"
        } else if request.prompt.contains("You are Bo") {
            "Bo"
        } else {
            "Someone"
        };
        let reply =
            if request.prompt.contains("STAY_QUIET") || is_invitation_prompt(&request.prompt) {
                None
            } else if request.prompt.contains("WORK_BRIEF") {
                Some("child work done".to_string())
            } else {
                Some(format!("noted from {who}"))
            };
        let mut events = Vec::new();
        if let Some(text) = reply {
            events.push(Ok(AgentEvent::TextDelta { text }));
        }
        events.push(Ok(AgentEvent::Done {
            status: DoneStatus::Completed,
            result: None,
            error: None,
            session_id: None,
        }));
        Ok(futures::stream::iter(events).boxed())
    }
}

type Reply = Box<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

struct FixedModel {
    inputs: Arc<Mutex<Vec<String>>>,
    calls: Arc<AtomicUsize>,
    reply: Arc<Mutex<Reply>>,
}

impl FixedModel {
    fn new(reply: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static) -> Self {
        Self {
            inputs: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(AtomicUsize::new(0)),
            reply: Arc::new(Mutex::new(Box::new(reply))),
        }
    }

    fn json(wake: &[&str], reason: &str) -> Self {
        let body = json!({ "wake": wake, "reason": reason }).to_string();
        Self::new(move |_| Ok(body.clone()))
    }

    fn set_reply(&self, reply: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static) {
        *self.reply.lock().unwrap() = Box::new(reply);
    }

    fn inputs(&self) -> Vec<String> {
        self.inputs.lock().unwrap().clone()
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RoomDecisionModel for FixedModel {
    async fn decide(&self, input: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inputs.lock().unwrap().push(input.to_string());
        (self.reply.lock().unwrap())(input)
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        Self::assemble(dir)
    }

    /// Reassemble over the same directory: the next engine starts over what
    /// the previous one left on disk (turn queue, room decision state).
    fn assemble(dir: &std::path::Path) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
        }));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        core.room_decider.set_consecutive_limit(1_000);
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(TurnTiming {
                tick: Duration::from_millis(20),
                retry: Duration::from_millis(10),
            });
        }
        core.room_decider.set_timing(DecisionTiming {
            debounce: Duration::from_millis(20),
            max_wait: Duration::from_millis(60),
            duplicate_window: Duration::from_secs(600),
            decision_timeout: Duration::from_secs(5),
        });
        Self { core, prompts }
    }

    fn use_model(&self, model: &Arc<FixedModel>) {
        self.core
            .set_room_decision_model(Some(model.clone() as Arc<dyn RoomDecisionModel>));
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
        self.create_chat(&chat_id, name).await;
        chat_id
    }

    async fn create_chat(&self, chat_id: &str, title: &str) {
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
            .rename_chat(chat_id, title)
            .expect("title");
    }

    async fn room(&self, chat_id: &str, title: &str) {
        self.create_chat(chat_id, title).await;
    }

    async fn join(&self, room: &str, bot_id: &str) {
        let chat = format!("{bot_id}-chat");
        let sent = self
            .rpc(
                methods::INVITE_PARTICIPANT,
                json!({ "chatId": room, "botId": bot_id }),
            )
            .await
            .expect("inviteParticipant");
        assert!(sent["invitationTurnId"].is_string(), "{sent}");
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

    async fn human_says(&self, room: &str, text: &str) -> String {
        self.rpc(
            methods::QUEUE_MESSAGE,
            json!({ "chatId": room, "text": text }),
        )
        .await
        .expect("queueMessage")["id"]
            .as_str()
            .expect("message id")
            .to_string()
    }

    fn entries(&self, chat_id: &str) -> Vec<SessionMessageEntry> {
        self.core
            .doc_host
            .open(chat_id)
            .expect("open chat")
            .doc()
            .read_entries()
            .unwrap_or_default()
    }

    fn text_of(entry: &SessionMessageEntry) -> String {
        entry
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn push_entry(
        &self,
        chat_id: &str,
        id: &str,
        role: MessageRole,
        speaker: Option<&str>,
        text: &str,
        created_at: i64,
    ) {
        self.core
            .doc_host
            .open(chat_id)
            .expect("open chat")
            .doc()
            .push_message(&SessionMessageEntry {
                answers: None,
                speaker_bot_id: speaker.map(str::to_owned),
                reply_to: None,
                id: id.to_string(),
                role,
                parts: vec![MessagePart::Text {
                    id: format!("{id}-text"),
                    text: text.to_string(),
                }],
                created_at,
                device_id: self.core.device_id.clone(),
                status: None,
                continuation_of: None,
                duration_ms: None,
            })
            .expect("push entry");
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn ran_for(&self, who: &str) -> Vec<String> {
        let needle = format!("You are {who}");
        self.ran()
            .into_iter()
            .filter(|prompt| prompt.contains(&needle) && !is_invitation_prompt(prompt))
            .collect()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting: {what}\nprompts: {:?}",
                self.ran()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_log(&self, what: &str, n: usize) {
        self.wait_for(what, |rig| rig.core.room_decider.log().len() >= n)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn participant_cursor_sends_delta_and_summary_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let room = "cursor-room";
    let model = Arc::new(FixedModel::json(&["bo"], "Bo knows the parser"));
    {
        let rig = Rig::new(dir.path());
        let _ada = rig.bot("ada", "Ada").await;
        let _bo = rig.bot("bo", "Bo").await;
        rig.room(room, "Cursor Room").await;
        rig.core
            .workspace
            .set_chat_summary(room, Some("Audit the pond parser"))
            .expect("summary");
        rig.join(room, "ada").await;
        rig.join(room, "bo").await;

        // An old backlog that must never be replayed, then recent history.
        rig.push_entry(
            room,
            "ancient",
            MessageRole::Assistant,
            Some("ada"),
            &format!("ANCIENT_MARKER {}", "old words ".repeat(500)),
            1,
        );
        for i in 0..14 {
            rig.push_entry(
                room,
                &format!("history-{i}"),
                MessageRole::Assistant,
                Some(if i % 2 == 0 { "ada" } else { "bo" }),
                &format!("history note number {i}"),
                1_700_000_000_000 + i as i64,
            );
        }

        rig.use_model(&model);
        rig.human_says(room, "FIRST_TRIGGER please check the parser")
            .await;
        rig.wait_log("first decision", 1).await;
        rig.wait_for("Bo answered the first wake", |rig| {
            rig.ran_for("Bo")
                .iter()
                .any(|prompt| prompt.contains("FIRST_TRIGGER"))
                && rig
                    .entries(room)
                    .iter()
                    .any(|entry| Rig::text_of(entry) == "noted from Bo")
        })
        .await;
        let first = rig
            .ran_for("Bo")
            .into_iter()
            .find(|prompt| prompt.contains("FIRST_TRIGGER"))
            .expect("Bo's first wake");
        assert!(first.contains("Cursor Room"), "{first}");
        assert!(first.contains("Audit the pond parser"), "{first}");
        assert!(first.contains("Room summary:"), "{first}");
        assert!(
            first.contains("history note number"),
            "the summary carries a bounded recent digest: {first}"
        );
        assert!(
            !first.contains("ANCIENT_MARKER"),
            "ancient history is outside the bounded summary/delta: {first}"
        );
        assert!(
            !first.contains("MEMORY.md"),
            "no full memory file rides a room wake"
        );
        let first_cursor = rig
            .core
            .room_decider
            .participant_cursor(room, "bo")
            .expect("Bo's cursor after the wake");
        assert!(!first_cursor.is_empty());

        // A second event after the cursor: only what is new rides the prompt.
        rig.human_says(room, "SECOND_TRIGGER after the cursor")
            .await;
        rig.wait_log("second decision", 2).await;
        rig.wait_for("Bo woke again", |rig| {
            rig.ran_for("Bo")
                .iter()
                .any(|prompt| prompt.contains("SECOND_TRIGGER"))
        })
        .await;
        let second = rig
            .ran_for("Bo")
            .into_iter()
            .rev()
            .find(|prompt| prompt.contains("SECOND_TRIGGER"))
            .expect("Bo's second wake");
        assert!(second.contains("Room summary:"), "{second}");
        assert!(
            second.contains("SECOND_TRIGGER"),
            "the new trigger rides the wake: {second}"
        );
        assert!(
            !delta_section(&second).contains("history note number"),
            "entries already seen do not ride the delta again: {second}"
        );
        assert_ne!(
            rig.core.room_decider.participant_cursor(room, "bo"),
            Some(first_cursor),
            "the cursor advanced to the new entries"
        );
        rig.core.shutdown().await;
    }

    // Restart over the same store: the cursor and summary are durable, so
    // unseen old messages do not come back.
    let rig = Rig::assemble(dir.path());
    let model_after = Arc::new(FixedModel::json(&["bo"], "Bo still owns it"));
    rig.use_model(&model_after);
    rig.human_says(room, "THIRD_TRIGGER after restart").await;
    rig.wait_log("decision after restart", 1).await;
    rig.wait_for("Bo woke after restart", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("THIRD_TRIGGER"))
    })
    .await;
    let third = rig
        .ran_for("Bo")
        .into_iter()
        .find(|prompt| prompt.contains("THIRD_TRIGGER"))
        .expect("Bo's wake after restart");
    assert!(third.contains("Room summary:"), "{third}");
    assert!(third.contains("Audit the pond parser"), "{third}");
    let third_delta = delta_section(&third);
    assert!(
        !third_delta.contains("history note number")
            && !third_delta.contains("FIRST_TRIGGER")
            && !third_delta.contains("SECOND_TRIGGER"),
        "the persisted cursor keeps old context out of the delta: {third}"
    );
    assert!(
        !third.contains("history note number 0"),
        "the summary keeps only its bounded recent window: {third}"
    );
    assert!(
        rig.core
            .room_decider
            .participant_cursor(room, "bo")
            .is_some(),
        "the cursor survived the restart"
    );
    assert!(
        rig.core
            .room_decider
            .room_summary(room)
            .is_some_and(|summary| summary.contains("Audit the pond parser")),
        "the room summary survived the restart"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conversation_turn_is_light_and_work_turn_keeps_the_full_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let home = rig
        .core
        .workspace
        .bot("ada")
        .unwrap()
        .unwrap()
        .home
        .expect("Ada's home");
    std::fs::write(
        std::path::Path::new(&home).join("BOTS.md"),
        format!(
            "# Ada\n\nADA_SHORT_IDENTITY keeps the parser honest.\n\n{}\n\nBOTS_FULL_SECRET\n",
            "filler ".repeat(160)
        ),
    )
    .expect("BOTS.md");
    std::fs::write(
        std::path::Path::new(&home).join("MEMORY.md"),
        format!(
            "MEMORY_VISIBLE_INDEX — parser notes\n{}MEMORY_TRAIL_SECRET\n",
            "m".repeat(2000)
        ),
    )
    .expect("MEMORY.md");

    let room = "light-room";
    rig.room(room, "Light Room").await;
    rig.join(room, "ada").await;
    rig.human_says(room, "@ada hello in the room").await;
    rig.wait_for("Ada's conversation turn ran", |rig| {
        rig.ran_for("Ada")
            .iter()
            .any(|prompt| prompt.contains("hello in the room"))
    })
    .await;
    let room_prompt = rig
        .ran_for("Ada")
        .into_iter()
        .rev()
        .find(|prompt| prompt.contains("hello in the room"))
        .expect("Ada's conversation turn prompt");
    assert!(room_prompt.starts_with("You are Ada"), "{room_prompt}");
    assert!(room_prompt.contains("## Room"), "{room_prompt}");
    assert!(room_prompt.contains("ADA_SHORT_IDENTITY"), "{room_prompt}");
    for tool in [
        "room_say",
        "stay_silent",
        "read_room",
        "start_work",
        "invite_participant",
        "leave_room",
        "wake_participant",
    ] {
        assert!(
            room_prompt.contains(tool),
            "room prompt names {tool}: {room_prompt}"
        );
    }
    assert!(
        !room_prompt.contains("BOTS_FULL_SECRET"),
        "the conversation turn carries only a short identity excerpt: {room_prompt}"
    );
    assert!(
        !room_prompt.contains("MEMORY_TRAIL_SECRET"),
        "the conversation turn carries only a short memory index: {room_prompt}"
    );
    assert!(
        !room_prompt.contains("## Where work happens")
            && !room_prompt.contains("## Other bots")
            && !room_prompt.contains("## Commands that outlive the turn")
            && !room_prompt.contains("## Your instructions"),
        "heavy work-turn prompt sections are not in the room conversation turn: {room_prompt}"
    );

    // Starting work from the room still gives the thread the full work prompt.
    let started = rig
        .rpc(
            methods::START_WORK,
            json!({
                "botId": "ada",
                "chatId": room,
                "brief": "WORK_BRIEF do the real work",
            }),
        )
        .await
        .expect("startWork");
    let child = started["childChatId"]
        .as_str()
        .expect("child chat id")
        .to_string();
    rig.wait_for("the work thread ran", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("WORK_BRIEF do the real work"))
    })
    .await;
    let work_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("WORK_BRIEF do the real work"))
        .expect("work thread prompt");
    assert!(
        work_prompt.contains("## Commands that outlive the turn"),
        "the work turn keeps the full prompt: {work_prompt}"
    );
    assert!(
        work_prompt.contains("## Your memory") && work_prompt.contains("MEMORY_VISIBLE_INDEX"),
        "the work turn keeps its memory context: {work_prompt}"
    );
    assert!(
        !work_prompt.contains("## Room"),
        "the work thread is not a room conversation: {work_prompt}"
    );
    assert!(
        !work_prompt.contains("BOTS_FULL_SECRET"),
        "work threads still do not inherit BOTS.md coordination rules: {work_prompt}"
    );
    let _ = (ada_chat, child);
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decision_io_limits_and_metrics_are_measured() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada = rig.bot("ada", "Ada").await;
    let _bo = rig.bot("bo", "Bo").await;
    let room = "limit-room";
    rig.room(room, "Limit Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;
    rig.push_entry(
        room,
        "old-history",
        MessageRole::Assistant,
        Some("ada"),
        &format!("OLD_HISTORY {}", "x".repeat(4000)),
        1,
    );
    for i in 0..13 {
        rig.push_entry(
            room,
            &format!("history-{i}"),
            MessageRole::Assistant,
            Some("ada"),
            &format!("clean history note {i}"),
            1_700_000_000_000 + i as i64,
        );
    }

    // An over-limit decision output is refused and falls back deterministically;
    // the measurement records it rather than letting it through.
    let huge = format!("{{\"wake\":[\"bo\"],\"reason\":\"{}\"}}", "r".repeat(2_000));
    let model = Arc::new(FixedModel::new({
        let huge = huge.clone();
        move |_| Ok(huge.clone())
    }));
    rig.use_model(&model);
    rig.human_says(room, "please route this oversized answer")
        .await;
    rig.wait_log("oversized decision", 1).await;
    let log = rig.core.room_decider.log();
    assert!(log[0].fallback, "{:?}", log[0]);
    assert!(log[0].reason.contains("exceeded"), "{:?}", log[0]);
    assert!(log[0].output_chars > 1_000, "{:?}", log[0]);
    let metrics = rig.core.room_decider.metrics();
    assert!(metrics.decision_output_over_limit >= 1, "{metrics:?}");
    assert!(metrics.decision_failures >= 1, "{metrics:?}");
    assert_eq!(metrics.decision_input_over_limit, 0, "{metrics:?}");

    // A normal answer records bounded input/output estimates and totals.
    model.set_reply(|_| Ok(json!({ "wake": ["bo"], "reason": "Bo knows the parser" }).to_string()));
    rig.human_says(room, "please route this normally").await;
    rig.wait_log("bounded decision", 2).await;
    let log = rig.core.room_decider.log();
    let bounded = &log[1];
    assert!(bounded.decision_called);
    assert!(
        bounded.input_chars <= DECISION_INPUT_CHAR_LIMIT,
        "{bounded:?}"
    );
    assert!(
        bounded.input_tokens_estimate <= DECISION_INPUT_TOKEN_LIMIT,
        "{bounded:?}"
    );
    assert!(
        bounded.output_tokens_estimate <= DECISION_OUTPUT_TOKEN_LIMIT,
        "{bounded:?}"
    );
    let inputs = model.inputs();
    assert!(inputs[0].chars().count() <= DECISION_INPUT_CHAR_LIMIT);
    assert!(
        !inputs[0].contains("OLD_HISTORY"),
        "the decision input uses the bounded summary/delta, not the old backlog"
    );
    let metrics = rig.core.room_decider.metrics();
    assert!(metrics.decision_input_tokens_total > 0, "{metrics:?}");
    assert!(
        metrics.decision_input_tokens_max <= DECISION_INPUT_TOKEN_LIMIT as u64,
        "{metrics:?}"
    );
    assert!(metrics.decision_output_tokens_total > 0, "{metrics:?}");
    assert!(
        metrics.decision_output_tokens_max >= DECISION_OUTPUT_TOKEN_LIMIT as u64,
        "the over-limit answer was measured too: {metrics:?}"
    );
    assert_eq!(metrics.decision_output_over_limit, 1, "{metrics:?}");
    assert_eq!(metrics.decision_input_over_limit, 0, "{metrics:?}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_room_and_wake_participant_use_the_cursor_and_skip_the_decision() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let room = "tool-room";
    rig.room(room, "Tool Room").await;
    rig.core
        .workspace
        .set_chat_summary(room, Some("Share the parser findings"))
        .expect("summary");
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "the fuzz target is red" }),
    )
    .await
    .expect("Ada posts");
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "and the parser test hangs" }),
    )
    .await
    .expect("Ada posts again");

    let first = rig
        .as_agent(&bo_chat, methods::READ_ROOM, json!({ "chatId": room }))
        .await
        .expect("read_room");
    assert_eq!(first["title"], "Tool Room", "{first}");
    assert_eq!(first["purpose"], "Share the parser findings", "{first}");
    let messages = first["messages"].as_array().expect("messages");
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == "the fuzz target is red"),
        "{first}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == "and the parser test hangs"),
        "{first}"
    );

    // The cursor advanced: reading again without new messages returns nothing.
    let second = rig
        .as_agent(&bo_chat, methods::READ_ROOM, json!({ "chatId": room }))
        .await
        .expect("read_room again");
    assert!(
        second["messages"]
            .as_array()
            .is_some_and(|rows| rows.is_empty()),
        "the second read is delta-only: {second}"
    );

    // An explicit wake_participant bypasses the decision model and reaches Bo.
    rig.wait_log("the earlier bot posts finished routing", 1)
        .await;
    let model = Arc::new(FixedModel::json(&["ada"], "should not be called"));
    rig.use_model(&model);
    let calls_before = model.calls();
    let woken = rig
        .as_agent(
            &ada_chat,
            methods::WAKE_PARTICIPANT,
            json!({ "chatId": room, "bot": "bo" }),
        )
        .await
        .expect("wake_participant");
    assert_eq!(woken["botId"], "bo", "{woken}");
    rig.wait_for("Bo woke directly", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("Ada asked you to consider speaking"))
    })
    .await;
    assert_eq!(
        model.calls(),
        calls_before,
        "wake_participant skips the decision model"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_room_wake_survives_restart_and_is_delivered_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let room = "resume-room";
    let message_id = "human-resume-trigger";
    let turn_id;
    {
        let rig = Rig::new(dir.path());
        let _ada = rig.bot("ada", "Ada").await;
        let _bo = rig.bot("bo", "Bo").await;
        rig.room(room, "Resume Room").await;
        rig.join(room, "ada").await;
        rig.join(room, "bo").await;

        // Leave the queued wake behind as a crash would: the engine accepts no
        // new dispatch, the event is routed, the turn is durable in the queue.
        rig.core.doc_host.hold_work();
        rig.push_entry(
            room,
            message_id,
            MessageRole::User,
            None,
            "RESTART_TRIGGER please look at this",
            1_700_000_000_000,
        );
        let model = Arc::new(FixedModel::json(&["bo"], "Bo handles it"));
        rig.use_model(&model);
        rig.core.room_decider.on_human_message(
            room,
            message_id,
            "RESTART_TRIGGER please look at this",
            None,
        );
        rig.wait_log("decision queued the wake", 1).await;
        rig.wait_for("the wake is durable in the queue", |rig| {
            rig.core
                .doc_host
                .bot_turns()
                .is_some_and(|turns| turns.of_chat_bot(room, "bo").len() == 1)
        })
        .await;
        let pending = rig
            .core
            .doc_host
            .bot_turns()
            .unwrap()
            .of_chat_bot(room, "bo");
        turn_id = pending[0].id.clone();
        assert!(rig.ran_for("Bo").is_empty(), "held work starts nothing");
        rig.core.shutdown().await;
    }

    let rig = Rig::assemble(dir.path());
    rig.wait_for("the queued room wake ran once after restart", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("RESTART_TRIGGER"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let woke: Vec<String> = rig
        .ran_for("Bo")
        .into_iter()
        .filter(|prompt| prompt.contains("RESTART_TRIGGER"))
        .collect();
    assert_eq!(woke.len(), 1, "one durable turn, one run: {woke:?}");
    assert_eq!(
        rig.entries(room)
            .iter()
            .filter(|entry| entry.id == turn_id)
            .count(),
        1,
        "the wake message is written exactly once"
    );
    assert_eq!(
        rig.entries(room)
            .iter()
            .filter(|entry| Rig::text_of(entry) == "noted from Bo")
            .count(),
        1,
        "Bo's reply is written once"
    );
    assert!(
        rig.core
            .doc_host
            .bot_turns()
            .is_none_or(|turns| turns.pending().is_empty()),
        "nothing is left queued"
    );
    assert_eq!(
        rig.entries(room)
            .iter()
            .filter(|entry| entry.id == message_id)
            .count(),
        1,
        "the person's message is not duplicated by the restart"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quiet_room_second_decision_keeps_previous_message_in_summary() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada = rig.bot("ada", "Ada").await;
    let _bo = rig.bot("bo", "Bo").await;
    let room = "quiet-room";
    rig.room(room, "Quiet Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    let model = Arc::new(FixedModel::json(&[], "nobody for now"));
    rig.use_model(&model);
    rig.human_says(room, "POND_PARSER_MARKER the module is called PondParser")
        .await;
    rig.wait_log("first quiet decision", 1).await;
    rig.human_says(room, "and who owns it").await;
    rig.wait_log("second quiet decision", 2).await;

    let inputs = model.inputs();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(inputs[0].contains("POND_PARSER_MARKER"), "{}", inputs[0]);
    let second = &inputs[1];
    assert!(second.contains("and who owns it"), "{second}");
    assert!(
        second.contains("POND_PARSER_MARKER"),
        "the previous message is kept in the rolling summary after the cursor advances: {second}"
    );
    let summary = rig
        .core
        .room_decider
        .room_summary(room)
        .expect("a small room still gets its rolling summary");
    assert!(summary.contains("POND_PARSER_MARKER"), "{summary}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inviting_into_a_bots_own_chat_keeps_prompt_and_origin_gated_together() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    // Inviting Bo into Ada's own conversation makes the row an explicit room
    // while it still carries Ada's legacy botId and no active speaker for a
    // person's plain dispatch. The light prompt must not be half-applied.
    let invited = rig
        .rpc(
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": ada_chat, "botId": "bo" }),
        )
        .await
        .expect("invite Bo into Ada's chat");
    assert!(invited["invitationTurnId"].is_string(), "{invited}");
    rig.wait_for("the invitation wake settles", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("You are Bo") && is_invitation_prompt(prompt))
            && rig
                .core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
            && !rig.core.sessions.turn_in_flight_actor(&ada_chat, "bo")
    })
    .await;
    let chat = rig.core.workspace.chat(&ada_chat).unwrap().unwrap();
    assert!(
        chat.is_explicit_room(),
        "the row now has explicit participants"
    );
    assert_eq!(chat.bot_id.as_deref(), Some("ada"));

    rig.human_says(&ada_chat, "PROBE_MSG please help").await;
    rig.wait_for("Ada's plain turn ran", |rig| {
        rig.ran_for("Ada")
            .iter()
            .any(|prompt| prompt.contains("PROBE_MSG please help"))
    })
    .await;
    let prompt = rig
        .ran_for("Ada")
        .into_iter()
        .rev()
        .find(|prompt| prompt.contains("PROBE_MSG please help"))
        .expect("Ada's prompt");
    assert!(
        prompt.contains("## Your instructions")
            && prompt.contains("## Commands that outlive the turn"),
        "with no active room speaker this is still the full work prompt: {prompt}"
    );
    assert!(
        !prompt.contains("## Room"),
        "the light room prompt is not half-applied: {prompt}"
    );
    rig.core.shutdown().await;
}
