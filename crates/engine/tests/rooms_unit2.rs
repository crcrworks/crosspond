//! Unit 2 of the chat-centric rooms design (issue #917): actor-keyed runs in a
//! room, one serialized transcript, no duplicated mail/mention/thread paths,
//! and work started from the room returning to its owner.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole};
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SessionStatus,
    SteeringMode, UserInputKind, UserInputQuestion,
};
use zeron_rpc::methods;

fn is_invitation_prompt(prompt: &str) -> bool {
    prompt.starts_with("[invitation from") || prompt.contains("\n[invitation from")
}

struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
    started: Arc<AtomicUsize>,
    both_started: Arc<tokio::sync::Notify>,
    input_answered: Arc<AtomicUsize>,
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
        if request.prompt.contains("ASK") {
            let who = if request.prompt.contains("You are Ada") {
                "Ada"
            } else {
                "Someone"
            };
            let answered = self.input_answered.clone();
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                let question = UserInputQuestion {
                    id: "q-1".into(),
                    header: "Pick".into(),
                    question: "Pick one?".into(),
                    options: vec!["Yes".into(), "No".into()],
                    multi_select: false,
                    prefill: None,
                    multiline: false,
                    note: None,
                    kind: UserInputKind::Question,
                    metadata: None,
                };
                let answers = (controls.request_input)(vec![question])
                    .await
                    .unwrap_or_default();
                if !answers.is_empty() {
                    answered.fetch_add(1, Ordering::SeqCst);
                }
                let _ = tx
                    .send(Ok(AgentEvent::TextDelta {
                        text: format!("ASK_ANSWER from {who}"),
                    }))
                    .await;
                let _ = tx
                    .send(Ok(AgentEvent::Done {
                        status: DoneStatus::Completed,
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
        if request.prompt.contains("BARRIER") {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.both_started.notify_waiters();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while self.started.load(Ordering::SeqCst) < 2 {
                if tokio::time::Instant::now() >= deadline {
                    return Err(HarnessError::Protocol(
                        "the second room actor never started (serialized?)".into(),
                    ));
                }
                let _ =
                    tokio::time::timeout(Duration::from_millis(20), self.both_started.notified())
                        .await;
            }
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
        let said = if request.prompt.contains("CHILD_SECRET") && !request.prompt.contains("## Room")
        {
            "CHILD_SECRET_REPLY_UNIQUE".to_string()
        } else {
            format!("noted from {who}")
        };
        let events = vec![
            Ok(AgentEvent::TextDelta { text: said }),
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

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    input_answered: Arc<AtomicUsize>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let input_answered = Arc::new(AtomicUsize::new(0));
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
            started: Arc::new(AtomicUsize::new(0)),
            both_started: Arc::new(tokio::sync::Notify::new()),
            input_answered: input_answered.clone(),
        }));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // These suites exercise Units 1–3 (transcripts, actors, invite/leave/kick)
        // rather than the Unit 4 loop limit; keep many bot setup messages from
        // tripping the new default pause.
        core.room_decider.set_consecutive_limit(1_000);
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(TurnTiming {
                tick: Duration::from_millis(40),
                retry: Duration::from_millis(20),
            });
        }
        if let Some(threads) = core.doc_host.bot_threads() {
            threads.set_timing(ThreadTiming {
                tick: Duration::from_millis(40),
                retry: Duration::from_millis(20),
            });
        }
        Self {
            core,
            prompts,
            input_answered,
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
            .expect("pre-title");
    }

    async fn room(&self, chat_id: &str, title: &str) {
        self.create_chat(chat_id, title).await;
    }

    async fn invite(&self, chat_id: &str, bot_id: &str) {
        let ran_before = self.ran().len();
        let sent = self
            .rpc(
                methods::INVITE_PARTICIPANT,
                json!({ "chatId": chat_id, "botId": bot_id }),
            )
            .await
            .expect("inviteParticipant");
        if sent["invitationTurnId"].is_string() {
            self.wait_for("invitation wake settled", |rig| {
                rig.ran()[ran_before..]
                    .iter()
                    .any(|p| is_invitation_prompt(p))
                    && rig
                        .core
                        .doc_host
                        .bot_turns()
                        .is_none_or(|turns| turns.pending().is_empty())
                    && rig
                        .core
                        .sessions
                        .session_status(chat_id)
                        .is_none_or(|s| s.status == SessionStatus::Idle)
            })
            .await;
        }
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

    fn text_of(entry: &zeron_doc::SessionMessageEntry) -> String {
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

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn non_invitation_ran(&self) -> Vec<String> {
        self.ran()
            .into_iter()
            .filter(|p| !is_invitation_prompt(p))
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
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Two bots mentioned in the same room run concurrently on their own actor key,
/// and each writes its own `speakerBotId` utterance once into the one transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_room_actors_run_concurrently_and_append_once_to_one_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let _cy_chat = rig.bot("cy", "Cy").await;
    let room = "actor-room";
    rig.room(room, "Actor Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.invite(room, "cy").await;

    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo @ada BARRIER go" }),
    )
    .await
    .expect("Ada posts mentioning both");
    // Mention by cy so both Ada and Bo are named.
    rig.as_agent(
        &rig.bot("cy", "Cy").await,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@ada @bo BARRIER go" }),
    )
    .await
    .expect("Cy mentions both");

    rig.wait_for("both actors answered", |rig| {
        rig.occurrences(room, "noted from Ada") == 1 && rig.occurrences(room, "noted from Bo") == 1
    })
    .await;
    let entries = rig.entries(room);
    let ada = entries
        .iter()
        .find(|e| Rig::text_of(e) == "noted from Ada")
        .expect("Ada's utterance");
    let bo = entries
        .iter()
        .find(|e| Rig::text_of(e) == "noted from Bo")
        .expect("Bo's utterance");
    assert_eq!(ada.role, MessageRole::Assistant);
    assert_eq!(bo.role, MessageRole::Assistant);
    assert_eq!(ada.speaker_bot_id.as_deref(), Some("ada"));
    assert_eq!(bo.speaker_bot_id.as_deref(), Some("bo"));
    assert_eq!(rig.occurrences(room, "noted from Ada"), 1);
    assert_eq!(rig.occurrences(room, "noted from Bo"), 1);
    assert!(
        rig.ran()
            .iter()
            .any(|p| p.contains("You are Ada") && p.contains("BARRIER")),
        "{:?}",
        rig.ran()
    );
    assert!(
        rig.ran()
            .iter()
            .any(|p| p.contains("You are Bo") && p.contains("BARRIER")),
        "{:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// MentionBots in an explicit room wakes the participant in that room itself —
/// no turn in the bot's own chat and no BotReply copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_mention_runs_in_the_room_and_copies_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let room = "mention-room";
    rig.room(room, "Mention Room").await;
    rig.invite(room, "ada").await;

    let answer = rig
        .rpc(
            methods::MENTION_BOTS,
            json!({ "chatId": room, "text": "@ada look at this" }),
        )
        .await
        .expect("mentionBots");
    assert_eq!(answer["mentions"][0]["botId"], "ada");

    rig.wait_for("Ada answered in the room", |rig| {
        rig.occurrences(room, "noted from Ada") == 1
    })
    .await;
    assert_eq!(rig.occurrences(&ada_chat, "noted from Ada"), 0);
    assert!(
        rig.entries(room).iter().all(|entry| !entry
            .parts
            .iter()
            .any(|p| matches!(p, MessagePart::BotReply { .. }))),
        "no copy part: the room transcript holds Ada's own utterance"
    );
    assert!(
        rig.entries(&ada_chat)
            .iter()
            .all(|entry| !Rig::text_of(entry).contains("look at this")),
        "the mention does not wake Ada's own chat"
    );
    rig.core.shutdown().await;
}

/// A message between two bots that share a room is written once into that room;
/// no BotMail mirror is created and a reply is the next room utterance, not a
/// turn in the sender's separate chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn message_bot_in_a_shared_room_writes_once_and_never_mirrors_mail() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let room = "shared-room";
    rig.room(room, "Shared Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;

    let sent = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "bo", "text": "please inspect the parser" }),
        )
        .await
        .expect("messageBot into the shared room");
    assert_eq!(sent["chatId"], room);
    rig.wait_for("Bo answered in the room", |rig| {
        rig.occurrences(room, "noted from Bo") == 1
    })
    .await;
    assert_eq!(rig.occurrences(room, "please inspect the parser"), 1);
    assert_eq!(rig.occurrences(&ada_chat, "please inspect the parser"), 0);
    assert_eq!(rig.occurrences(&bo_chat, "please inspect the parser"), 0);
    assert!(rig.entries(&ada_chat).iter().all(|e| {
        !e.parts
            .iter()
            .any(|p| matches!(p, MessagePart::BotMail { .. }))
    }));

    let replied = rig
        .as_agent(
            &bo_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "ada", "text": "the parser is clean", "reply": true }),
        )
        .await
        .expect("reply into the shared room");
    assert_eq!(replied["chatId"], room);
    let entries = rig.entries(room);
    let reply = entries
        .iter()
        .find(|e| Rig::text_of(e) == "the parser is clean")
        .expect("Bo's reply in the room");
    assert_eq!(reply.speaker_bot_id.as_deref(), Some("bo"));
    assert_eq!(rig.occurrences(room, "the parser is clean"), 1);
    assert_eq!(rig.occurrences(&ada_chat, "the parser is clean"), 0);
    assert_eq!(rig.occurrences(&bo_chat, "the parser is clean"), 0);
    rig.core.shutdown().await;
}

/// A thread started from a room leaves one short work card there, never the
/// child's full reply, and wakes its owner internally once in the room.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_started_from_a_room_wakes_its_owner_without_copying_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let room = "work-room";
    rig.room(room, "Work Room").await;
    rig.invite(room, "ada").await;

    let started = rig
        .rpc(
            methods::START_WORK,
            json!({
                "botId": "ada",
                "chatId": room,
                "brief": "CHILD_SECRET do the work",
            }),
        )
        .await
        .expect("startWork from the room");
    let child_chat = started["childChatId"]
        .as_str()
        .expect("child chat")
        .to_string();
    assert_eq!(started["parentChatId"], room);

    rig.wait_for("the owner was woken by the result", |rig| {
        rig.ran().iter().any(|p| {
            p.rsplit_once("\n---\n\n")
                .is_some_and(|(_, turn)| turn.starts_with("[result for"))
        })
    })
    .await;
    rig.wait_for("the work card is in the room", |rig| {
        rig.entries(room)
            .iter()
            .any(|e| e.id.starts_with("thread-card-"))
    })
    .await;
    rig.wait_for("the child transcript has its reply", |rig| {
        rig.occurrences(&child_chat, "CHILD_SECRET_REPLY_UNIQUE") == 1
    })
    .await;
    assert_eq!(rig.occurrences(room, "CHILD_SECRET_REPLY_UNIQUE"), 0);
    assert_eq!(rig.occurrences(&ada_chat, "CHILD_SECRET_REPLY_UNIQUE"), 0);
    assert_eq!(rig.occurrences(&child_chat, "CHILD_SECRET_REPLY_UNIQUE"), 1);
    let cards = rig
        .entries(room)
        .iter()
        .filter(|e| e.id.starts_with("thread-card-"))
        .count();
    assert_eq!(cards, 1, "one work card for the settled thread");
    let result_wakes = rig
        .ran()
        .iter()
        .filter(|p| {
            p.rsplit_once("\n---\n\n")
                .is_some_and(|(_, turn)| turn.starts_with("[result for"))
        })
        .count();
    assert_eq!(result_wakes, 1, "the owner is woken once: {:?}", rig.ran());
    assert!(
        !rig.ran()
            .iter()
            .any(|p| p.contains("CHILD_SECRET_REPLY_UNIQUE")),
        "the child's full reply is not quoted into the room wake: {:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// A run token's actor bot overrides any room-speaker fallback: StartWork from
/// Bo's room actor starts work with Bo as its owner even while another actor is
/// the fallback speaker (issue #917).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_work_uses_the_calling_actor_token() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "actor-token-room";
    rig.room(room, "Actor Token Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;

    let started = zeron_rpc::memory_client(zeron_rpc::agent_service_actor(
        rig.core.rpc_service(),
        room.to_owned(),
        Some("bo".to_owned()),
    ))
    .call(
        methods::START_WORK,
        json!({ "brief": "work owned by the calling actor" }),
    )
    .await
    .expect("startWork with an actor token");
    assert_eq!(started["botId"], "bo");
    assert_eq!(started["parentChatId"], room);
    rig.core.shutdown().await;
}

/// A room actor's question is answered on its actor-keyed run: RespondInput
/// reaches the actor's resolver and starts no second non-actor run (issue #917).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_actors_input_answer_reaches_its_actor_run() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let room = "ask-room";
    rig.room(room, "Ask Room").await;
    rig.invite(room, "ada").await;

    rig.rpc(
        methods::MENTION_BOTS,
        json!({ "chatId": room, "text": "@ada ASK" }),
    )
    .await
    .expect("mention Ada");
    rig.wait_for("the question is listed", |rig| {
        rig.core
            .doc_host
            .list_input_requests(Some(room), true, false)
            .is_ok_and(|rows| !rows.is_empty())
    })
    .await;
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": room }))
        .await
        .expect("list inputs");
    let request_id = listed["requests"][0]["id"]
        .as_str()
        .expect("request id")
        .to_string();
    rig.rpc(
        methods::RESPOND_INPUT,
        json!({
            "chatId": room,
            "requestId": request_id,
            "answers": [{ "questionId": "q-1", "labels": ["Yes"] }],
        }),
    )
    .await
    .expect("respond");
    rig.wait_for("the actor received its answer", |rig| {
        rig.input_answered.load(Ordering::SeqCst) == 1
    })
    .await;
    rig.wait_for("the actor finished its turn", |rig| {
        rig.occurrences(room, "ASK_ANSWER from Ada") == 1
    })
    .await;
    assert_eq!(
        rig.non_invitation_ran().len(),
        1,
        "no second non-actor run was dispatched: {:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}
