//! Unit 4 of the chat-centric rooms design (issue #917): decision wakes with
//! bounded participant profiles and strict JSON output, strong-cue bypass,
//! batching, the room loop limit, deterministic fallback, duplicate guard and
//! measurement logs. The decision model is replaceable: every test plugs a
//! fixed-response model through `EngineCore::set_room_decision_model`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole, SessionCommandPayload, SessionMessageEntry};
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::room_decision::{DecisionTiming, RoomDecisionModel, RoomVerbosity};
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

fn is_room_wake_prompt(prompt: &str) -> bool {
    prompt.contains("\n[room") || prompt.starts_with("[room")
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
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        if is_invitation_prompt(&request.prompt) {
            let events = vec![Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            })];
            return Ok(futures::stream::iter(events).boxed());
        }
        if request.prompt.contains("STAY_QUIET") {
            let events = vec![Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            })];
            return Ok(futures::stream::iter(events).boxed());
        }
        if request.prompt.contains("HOLD_TURN") {
            let token = controls.interrupt.clone();
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            tokio::spawn(async move {
                token.cancelled().await;
                let _ = tx
                    .send(Ok(AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    }))
                    .await;
            });
            return Ok(futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|event| (event, rx))
            })
            .boxed());
        }
        let who = if request.prompt.contains("You are Ada") {
            "Ada"
        } else if request.prompt.contains("You are Bo") {
            "Bo"
        } else if request.prompt.contains("You are Cy") {
            "Cy"
        } else {
            "Someone"
        };
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: format!("noted from {who}"),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            }),
        ];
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

static REPLY_SEQ: AtomicUsize = AtomicUsize::new(0);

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
                tick: Duration::from_millis(20),
                retry: Duration::from_millis(10),
            });
        }
        core.room_decider.set_timing(DecisionTiming {
            debounce: Duration::from_millis(30),
            max_wait: Duration::from_millis(90),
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

    /// Invite a bot (its invitation is silent in this rig) and join it
    /// explicitly, leaving no speech in the room before the test acts.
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

    async fn human_replies(&self, room: &str, text: &str, reply_to: serde_json::Value) -> String {
        let id = format!("human-reply-{}", REPLY_SEQ.fetch_add(1, Ordering::SeqCst));
        let command = serde_json::to_value(SessionCommandPayload::Run {
            request: RunRequest {
                reply_to: Some(serde_json::from_value(reply_to).expect("reply target")),
                prompt: text.to_string(),
                harness: Some(HarnessId::Mock),
                model: Some("mock-1".into()),
                reasoning: Some(ReasoningLevel::High),
                model_options: Default::default(),
                cwd: "~".into(),
                sandbox: zeron_proto::SandboxLevel::WorkspaceWrite,
                auto_approve: false,
                access: Default::default(),
                plan: false,
                code_mode: false,
                zeron_mcp_only: false,
                resume: None,
                attachments: Vec::new(),
                worktree: None,
                mcp: None,
                env: Default::default(),
                extra_mcp: Vec::new(),
            },
            message_id: id.clone(),
        })
        .expect("command json");
        self.rpc(
            methods::QUEUE_COMMAND,
            json!({ "chatId": room, "command": command }),
        )
        .await
        .expect("queueCommand");
        id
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

    fn occurrences(&self, chat_id: &str, needle: &str) -> usize {
        self.entries(chat_id)
            .iter()
            .filter(|entry| Self::text_of(entry) == needle)
            .count()
    }

    fn audit_contains(&self, chat_id: &str, needle: &str) -> bool {
        self.entries(chat_id)
            .iter()
            .any(|entry| entry.role == MessageRole::System && Self::text_of(entry).contains(needle))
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

    fn ran_with(&self, who: &str, needle: &str) -> bool {
        let who = format!("You are {who}");
        self.ran().iter().any(|prompt| {
            prompt.contains(&who) && !is_invitation_prompt(prompt) && prompt.contains(needle)
        })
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
async fn decision_wake_uses_bounded_profiles_and_wakes_the_selected_participant() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let _cy_chat = rig.bot("cy", "Cy").await;
    let room = "pond-room";
    rig.room(room, "Pond Room").await;
    rig.core
        .workspace
        .set_chat_summary(room, Some("Fix the parser in the pond"))
        .expect("summary");
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;
    rig.join(room, "cy").await;

    // Old history that must not be sent in full to the decision model, plus a
    // very long BOTS.md that must be reduced to a short profile.
    let handle = rig.core.doc_host.open(room).unwrap();
    handle
        .doc()
        .push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: Some("ada".into()),
            reply_to: None,
            id: "ancient-1".into(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: "ancient-1-text".into(),
                text: "ANCIENT_HISTORY_MARKER ".repeat(200),
            }],
            created_at: 1,
            device_id: rig.core.device_id.clone(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
        .unwrap();
    for index in 0..14 {
        handle
            .doc()
            .push_message(&SessionMessageEntry {
                answers: None,
                speaker_bot_id: Some(if index % 2 == 0 { "ada" } else { "bo" }.into()),
                reply_to: None,
                id: format!("recent-{index}"),
                role: MessageRole::Assistant,
                parts: vec![MessagePart::Text {
                    id: format!("recent-{index}-text"),
                    text: format!("recent planning note number {index}"),
                }],
                created_at: 1_700_000_000_000 + index as i64,
                device_id: rig.core.device_id.clone(),
                status: None,
                continuation_of: None,
                duration_ms: None,
            })
            .unwrap();
    }
    let home = rig
        .core
        .workspace
        .bot("ada")
        .unwrap()
        .unwrap()
        .home
        .unwrap();
    std::fs::write(
        std::path::Path::new(&home).join("BOTS.md"),
        format!("# Ada\n\n{}\n", "ADA_PROFILE_SENTENCE ".repeat(100)),
    )
    .unwrap();

    let model = Arc::new(FixedModel::json(&["bo"], "Bo knows the parser"));
    rig.use_model(&model);
    rig.human_says(room, "who can look at the parser?").await;
    rig.wait_log("one decision", 1).await;

    let inputs = model.inputs();
    assert_eq!(inputs.len(), 1);
    let input = &inputs[0];
    assert!(input.contains("Pond Room"), "{input}");
    assert!(input.contains("Fix the parser in the pond"), "{input}");
    assert!(input.contains("Bo (botId: `bo`"), "{input}");
    assert!(input.contains("who can look at the parser?"), "{input}");
    assert!(
        input.contains("ADA_PROFILE_SENTENCE"),
        "the bounded profile carries a short Bots.md line: {input}"
    );
    assert!(
        input.chars().count() < 10_000,
        "decision input is bounded: {} chars",
        input.chars().count()
    );
    assert!(
        !input.contains("ANCIENT_HISTORY_MARKER"),
        "old transcript is outside the bounded context window"
    );
    assert!(
        !input.contains("MEMORY.md"),
        "no full memory file rides the input"
    );

    // Only Bo was selected and woken, in this room, with the room wake label.
    // Wait for the reply to be written and the turn to settle, not merely for
    // the harness to receive the prompt: the assertion below reads the room
    // transcript synchronously.
    rig.wait_for("Bo's decision wake reply is written", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| is_room_wake_prompt(prompt) || prompt.contains("[room"))
            && rig.occurrences(room, "noted from Bo") == 1
            && rig
                .core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
            && rig
                .core
                .sessions
                .session_status(room)
                .is_some_and(|session| session.status == SessionStatus::Idle)
    })
    .await;
    assert!(
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("who can look at the parser?")),
        "the wake carries the trigger event: {:?}",
        rig.ran_for("Bo")
    );
    assert!(
        rig.ran_for("Ada").is_empty() && rig.ran_for("Cy").is_empty(),
        "at most one participant wakes for a person's unaddressed message"
    );
    assert_eq!(
        rig.occurrences(room, "noted from Bo"),
        1,
        "the reply is written once in the room"
    );

    let metrics = rig.core.room_decider.metrics();
    assert_eq!(metrics.decision_calls, 1, "{metrics:?}");
    assert_eq!(metrics.decision_failures, 0);
    let log = rig.core.room_decider.log();
    assert_eq!(log.len(), 1);
    assert!(log[0].decision_called);
    assert_eq!(log[0].selected, vec!["bo".to_string()]);
    assert_eq!(log[0].woken, vec!["bo".to_string()]);
    assert_eq!(log[0].candidates, 3);
    assert!(log[0].input_tokens_estimate > 0);
    assert!(log[0].output_tokens_estimate > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selection_is_validated_and_clamped_by_event_kind_and_verbosity() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let _cy_chat = rig.bot("cy", "Cy").await;
    let room = "clamp-room";
    rig.room(room, "Clamp Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;
    rig.join(room, "cy").await;

    // The model names three real participants plus a stranger; normal clamps
    // a person's message to one valid participant and drops the stranger.
    let model = Arc::new(FixedModel::json(
        &["ghost", "bo", "ada", "cy"],
        "over-eager",
    ));
    rig.use_model(&model);
    rig.human_says(room, "someone should check this").await;
    rig.wait_log("normal decision", 1).await;
    rig.wait_for("Bo's clamped wake ran", |rig| {
        rig.ran_with("Bo", "someone should check this")
    })
    .await;
    let log = rig.core.room_decider.log();
    assert_eq!(log[0].selected, vec!["bo".to_string()]);
    assert_eq!(rig.ran_for("Bo").len(), 1);
    assert!(rig.ran_for("Ada").is_empty());
    assert!(rig.ran_for("Cy").is_empty());

    // Lively allows up to two for a person's message.
    rig.core
        .room_decider
        .set_verbosity(room, RoomVerbosity::Lively);
    model.set_reply({
        let body = json!({ "wake": ["ada", "cy"], "reason": "two owners" }).to_string();
        move |_| Ok(body.clone())
    });
    rig.human_says(room, "two of you please").await;
    rig.wait_log("lively decision", 2).await;
    let log = rig.core.room_decider.log();
    assert_eq!(log[1].selected, vec!["ada".to_string(), "cy".to_string()]);

    // Quiet wakes nobody for an unaddressed person message, even if the model
    // names someone.
    rig.core
        .room_decider
        .set_verbosity(room, RoomVerbosity::Quiet);
    rig.human_says(room, "quiet please").await;
    rig.wait_log("quiet decision", 3).await;
    let log = rig.core.room_decider.log();
    assert!(log[2].selected.is_empty(), "{:?}", log[2]);

    // A bot's unaddressed message wakes nobody under normal verbosity, and
    // the decision model is not even called for it (Unit 9 measurement).
    rig.core
        .room_decider
        .set_verbosity(room, RoomVerbosity::Normal);
    let calls_before = model.calls();
    model.set_reply(|_| Ok(r#"{"wake":["bo","cy"],"reason":"one is enough"}"#.to_string()));
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "just noting this in the room" }),
    )
    .await
    .expect("Ada posts without a mention");
    rig.wait_log("bot decision", 4).await;
    assert!(
        rig.core.room_decider.log()[3].selected.is_empty(),
        "{:?}",
        rig.core.room_decider.log()[3]
    );
    assert!(!rig.core.room_decider.log()[3].decision_called);
    assert_eq!(model.calls(), calls_before, "no model call when max_wakes is 0");
    assert!(
        rig.core.room_decider.log()[3].kind
            == zeron_engine::room_decision::RoomEventKind::BotMessage
    );

    // A lively room allows one for a bot's message; the model's two are
    // clamped to one.
    rig.core
        .room_decider
        .set_verbosity(room, RoomVerbosity::Lively);
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "this one really needs Bo" }),
    )
    .await
    .expect("Ada posts another note");
    rig.wait_log("bot decision 2", 5).await;
    let log = rig.core.room_decider.log();
    assert_eq!(log[4].selected, vec!["bo".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn strong_cues_bypass_the_decision_and_wake_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "cue-room";
    rig.room(room, "Cue Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    let model = Arc::new(FixedModel::json(&["ada"], "should not be called"));
    rig.use_model(&model);

    // Person mentions Bo: Bo wakes, Ada does not, and the decision is skipped.
    rig.human_says(room, "@bo please check the dirty tree")
        .await;
    rig.wait_for("Bo's mention reply is written", |rig| {
        rig.ran_with("Bo", "please check the dirty tree")
            && rig.occurrences(room, "noted from Bo") == 1
            && rig
                .core
                .sessions
                .session_status(room)
                .is_some_and(|session| session.status == SessionStatus::Idle)
    })
    .await;
    assert!(rig.ran_for("Ada").is_empty(), "mention bypasses decision");
    assert_eq!(model.calls(), 0, "no decision call for a strong cue");
    rig.wait_log("strong cue log", 1).await;
    let log = rig.core.room_decider.log();
    assert!(log[0].strong_cue);
    assert!(!log[0].decision_called);
    assert_eq!(log[0].woken, vec!["bo".to_string()]);

    // A reply to Bo's own message is also a strong cue.
    let bo_entry = rig
        .entries(room)
        .into_iter()
        .rev()
        .find(|entry| entry.speaker_bot_id.as_deref() == Some("bo"))
        .expect("Bo's reply");
    let target = json!({
        "id": bo_entry.id,
        "role": "assistant",
        "name": "Bo",
        "excerpt": "noted from Bo",
        "createdAt": bo_entry.created_at,
    });
    let reply_msg = rig
        .human_replies(room, "thanks Bo, one more thing", target.clone())
        .await;
    rig.wait_for("Bo woke from the reply", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("thanks Bo, one more thing"))
    })
    .await;
    assert_eq!(model.calls(), 0, "a reply to a bot bypasses decision too");
    rig.wait_log("reply strong cue log", 2).await;
    let log = rig.core.room_decider.log();
    assert!(log[1].strong_cue, "{:?}", log[1]);
    assert_eq!(log[1].trigger_id, reply_msg);
    assert_eq!(log[1].woken, vec!["bo".to_string()]);

    // A reply to one bot that also mentions another wakes both strong-cue
    // targets once, without calling the decision model.
    let combo = rig
        .human_replies(
            room,
            "@ada both of you please weigh in on this",
            target.clone(),
        )
        .await;
    rig.wait_for("reply + mention woke Bo and Ada", |rig| {
        rig.ran_with("Bo", "both of you please weigh in on this")
            && rig.ran_with("Ada", "both of you please weigh in on this")
    })
    .await;
    assert_eq!(model.calls(), 0, "combined strong cues skip the decision");
    rig.wait_log("combined strong cue log", 3).await;
    let log = rig.core.room_decider.log();
    assert!(log[2].strong_cue, "{:?}", log[2]);
    assert_eq!(log[2].trigger_id, combo);
    assert_eq!(
        log[2].woken,
        vec!["bo".to_string(), "ada".to_string()],
        "reply target and mentioned participant each wake once"
    );

    // A bot mention also stays direct (already handled by RoomSay), no decision.
    let bo_chat = "bo-chat";
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo direct ping from Ada" }),
    )
    .await
    .expect("Ada mentions Bo");
    rig.wait_for("Bo woke from bot mention", |rig| {
        rig.ran_for("Bo")
            .iter()
            .any(|prompt| prompt.contains("direct ping from Ada"))
    })
    .await;
    assert_eq!(model.calls(), 0);
    assert_eq!(rig.occurrences(room, "@bo direct ping from Ada"), 1);
    // Silence unused variable warning while keeping the identifier handy.
    let _ = bo_chat;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rapid_messages_batch_into_one_decision_and_one_wake() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "batch-room";
    rig.room(room, "Batch Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    rig.core.room_decider.set_timing(DecisionTiming {
        debounce: Duration::from_millis(120),
        max_wait: Duration::from_millis(400),
        duplicate_window: Duration::from_secs(600),
        decision_timeout: Duration::from_secs(5),
    });
    let model = Arc::new(FixedModel::json(&["bo"], "batched"));
    rig.use_model(&model);

    rig.human_says(room, "first thought: the parser").await;
    rig.human_says(room, "second thought: the fuzz target")
        .await;
    rig.human_says(room, "third thought: please look").await;
    rig.wait_log("one batched decision", 1).await;
    rig.wait_for("Bo's batched wake ran", |rig| {
        rig.ran_with("Bo", "third thought: please look")
    })
    .await;
    // Give a slow second decision no chance to hide: one wake only.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(model.calls(), 1, "three quick messages, one decision");
    let input = model.inputs().remove(0);
    assert!(input.contains("first thought: the parser"), "{input}");
    assert!(input.contains("second thought: the fuzz target"), "{input}");
    assert!(input.contains("third thought: please look"), "{input}");
    assert_eq!(rig.core.room_decider.log().len(), 1);
    assert_eq!(rig.ran_for("Bo").len(), 1, "one wake for the batch");
    // Each person message is still in the room transcript exactly once.
    assert_eq!(rig.occurrences(room, "first thought: the parser"), 1);
    assert_eq!(rig.occurrences(room, "second thought: the fuzz target"), 1);
    assert_eq!(rig.occurrences(room, "third thought: please look"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_actor_keeps_one_queued_wake_and_merges_later_events() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "busy-room";
    rig.room(room, "Busy Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    rig.core.room_decider.set_timing(DecisionTiming {
        debounce: Duration::from_millis(15),
        max_wait: Duration::from_millis(40),
        duplicate_window: Duration::from_secs(600),
        decision_timeout: Duration::from_secs(5),
    });
    let model = Arc::new(FixedModel::json(&["bo"], "Bo handles it"));
    rig.use_model(&model);

    rig.human_says(room, "HOLD_TURN on the first task").await;
    rig.wait_for("Bo's held turn started", |rig| {
        rig.core.sessions.turn_in_flight_actor(room, "bo")
            && rig.ran_for("Bo").iter().any(|p| p.contains("HOLD_TURN"))
    })
    .await;

    // Two more events while Bo is busy: one queued turn, amended in place.
    rig.human_says(room, "second task while busy").await;
    rig.wait_log("decision 2", 2).await;
    rig.human_says(room, "third task while busy").await;
    rig.wait_log("decision 3", 3).await;
    rig.wait_for("queued wake amended", |rig| {
        rig.core
            .doc_host
            .bot_turns()
            .unwrap()
            .of_chat_bot(room, "bo")
            .iter()
            .any(|turn| turn.body.contains("third task while busy"))
    })
    .await;
    let pending = rig
        .core
        .doc_host
        .bot_turns()
        .unwrap()
        .of_chat_bot(room, "bo");
    assert_eq!(
        pending.len(),
        1,
        "one waiting turn per busy actor: {pending:?}"
    );
    assert!(
        pending[0].body.contains("second task while busy"),
        "{pending:?}"
    );
    assert!(
        pending[0].body.contains("third task while busy"),
        "{pending:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consecutive_bot_messages_pause_the_room_and_a_person_resumes_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "loop-room";
    rig.room(room, "Loop Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    let model = Arc::new(FixedModel::json(&[], "nobody"));
    rig.use_model(&model);
    // Reset any counter from setup with a person's message first.
    rig.human_says(room, "hello room").await;
    rig.wait_log("initial decision", 1).await;
    rig.core.room_decider.set_consecutive_limit(3);

    for i in 1..=3 {
        rig.as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": format!("bot message number {i}") }),
        )
        .await
        .expect("Ada posts");
    }
    rig.wait_for("room paused at the limit", |rig| {
        rig.core.room_decider.is_paused(room)
    })
    .await;
    assert_eq!(rig.core.room_decider.consecutive_bot_turns(room), 3);
    assert!(rig.audit_contains(room, "paused after 3 consecutive bot messages"));
    assert_eq!(rig.core.room_decider.metrics().pauses, 1);

    // While paused, a bot's message — even one mentioning another participant
    // — does not call the decision and wakes nobody.
    let calls_before = model.calls();
    let paused_say = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo mention while paused" }),
        )
        .await
        .expect("Ada mentions Bo while paused");
    assert!(
        paused_say["mentions"].as_array().unwrap().is_empty(),
        "{paused_say}"
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(model.calls(), calls_before, "paused room wakes nobody");
    assert!(
        !rig.ran_with("Bo", "mention while paused"),
        "a bot mention does not bypass the paused room"
    );

    // The person's message resumes the room, resets the count and decides.
    model.set_reply(|_| Ok(r#"{"wake":["bo"],"reason":"back to Bo"}"#.to_string()));
    rig.human_says(room, "person is back").await;
    rig.wait_for("room resumed and Bo woke", |rig| {
        !rig.core.room_decider.is_paused(room)
            && rig
                .ran_for("Bo")
                .iter()
                .any(|prompt| prompt.contains("person is back"))
    })
    .await;
    assert!(
        rig.core.room_decider.consecutive_bot_turns(room) <= 1,
        "the person's message reset the count (then Bo's reply may count once)"
    );
    assert!(model.calls() > calls_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decision_failure_and_missing_model_fall_back_deterministically() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "fallback-room";
    rig.room(room, "Fallback Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    // Ada is the most recent participant who spoke in the room.
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "I am the last speaker here" }),
    )
    .await
    .expect("Ada speaks");
    rig.wait_for("Ada's post is logged", |rig| {
        rig.occurrences(room, "I am the last speaker here") == 1
    })
    .await;

    // Model failure (invalid JSON) on a human message wakes the last speaker.
    let broken = Arc::new(FixedModel::new(|_| Ok("not json at all".to_string())));
    rig.use_model(&broken);
    rig.human_says(room, "please pick this up").await;
    rig.wait_for("fallback woke Ada", |rig| {
        rig.ran_for("Ada")
            .iter()
            .any(|prompt| prompt.contains("please pick this up"))
    })
    .await;
    let log = rig.core.room_decider.log();
    let last = log.last().expect("fallback log");
    assert!(last.fallback, "{last:?}");
    assert!(last.decision_called);
    assert_eq!(last.woken, vec!["ada".to_string()]);
    assert!(last.reason.contains("fallback"), "{last:?}");
    assert!(rig.core.room_decider.metrics().decision_failures >= 1);

    // A bot message whose decision fails wakes nobody (silence over noise).
    // Use a lively room so the decision model is actually called for it.
    rig.core
        .room_decider
        .set_verbosity(room, RoomVerbosity::Lively);
    let bo_runs_before = rig.ran_for("Bo").len();
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "a bot message with a broken router" }),
    )
    .await
    .expect("Ada posts");
    rig.wait_log("bot fallback log", log.len() + 1).await;
    let last = rig.core.room_decider.log().pop().unwrap();
    assert!(last.fallback);
    assert!(last.woken.is_empty(), "bot fallback wakes nobody: {last:?}");
    assert_eq!(rig.ran_for("Bo").len(), bo_runs_before);

    // With no model configured at all, the same fallback applies and says so.
    rig.core.set_room_decision_model(None);
    rig.human_says(room, "no model configured").await;
    rig.wait_for("unset-model fallback woke Ada", |rig| {
        rig.ran_for("Ada")
            .iter()
            .any(|prompt| prompt.contains("no model configured"))
    })
    .await;
    let last = rig.core.room_decider.log().pop().unwrap();
    assert!(last.fallback);
    assert!(!last.decision_called);
    assert!(last.reason.contains("not configured"), "{last:?}");
    assert_eq!(last.woken, vec!["ada".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verbatim_duplicates_are_suppressed_and_speech_silence_are_measured() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let room = "dup-room";
    rig.room(room, "Dup Room").await;
    rig.join(room, "ada").await;
    rig.join(room, "bo").await;

    let model = Arc::new(FixedModel::json(&[], "none"));
    rig.use_model(&model);

    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "Agreed: fix the parser." }),
    )
    .await
    .expect("Ada says it once");
    let first = rig
        .as_agent(
            &bo_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "  agreed:   fix the parser  " }),
        )
        .await
        .expect("Bo tries the same words");
    assert_eq!(first["suppressed"], "duplicate", "{first}");
    assert_eq!(rig.occurrences(room, "Agreed: fix the parser."), 1);
    assert_eq!(
        rig.occurrences(room, "  agreed:   fix the parser  "),
        0,
        "the duplicate was never written"
    );
    assert!(rig.core.room_decider.metrics().duplicate_suppressed >= 1);

    // A non-identical agreement is allowed through (semantic similarity is
    // not machine-removed).
    rig.as_agent(
        &bo_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "Agreed, and I will check the fuzz target too." }),
    )
    .await
    .expect("Bo adds a real supplement");
    assert_eq!(
        rig.occurrences(room, "Agreed, and I will check the fuzz target too."),
        1
    );

    // A decision wake that ends in silence counts as silence, not speech.
    model.set_reply(|_| Ok(r#"{"wake":["bo"],"reason":"Bo can answer"}"#.to_string()));
    rig.human_says(room, "STAY_QUIET please just consider it")
        .await;
    rig.wait_for("Bo's silent wake settled", |rig| {
        rig.ran_with("Bo", "STAY_QUIET")
            && rig
                .core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
            && rig
                .core
                .sessions
                .session_status(room)
                .is_some_and(|s| matches!(s.status, SessionStatus::Idle))
    })
    .await;
    rig.wait_for("silence is counted once the turn settles", |rig| {
        rig.core.room_decider.metrics().silence_count >= 1
    })
    .await;
    let metrics = rig.core.room_decider.metrics();
    assert!(metrics.speech_count >= 2, "{metrics:?}");
    assert!(metrics.silence_count >= 1, "{metrics:?}");
    assert!(metrics.bot_messages >= 2, "{metrics:?}");
    assert!(metrics.human_messages >= 1, "{metrics:?}");
}
