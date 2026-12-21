//! Unit 3 of the chat-centric rooms design (issue #917): invitations wake once
//! with the room's context and never owe a reply, leave/kick/decline keep the
//! participant rows with audit events, kicks interrupt the running turn, and
//! existing collaborations migrate one-way into ordinary rooms with the legacy
//! API aliases still working.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole, SessionMessageEntry};
use zeron_engine::bot_turns::Timing;
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ParticipantStatus, ReasoningLevel, RunRequest,
    SessionStatus, SteeringMode,
};
use zeron_rpc::methods;

fn is_invitation_prompt(prompt: &str) -> bool {
    prompt.starts_with("[invitation from") || prompt.contains("\n[invitation from")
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
        let who = if request.prompt.contains("You are Ada") {
            "Ada"
        } else if request.prompt.contains("You are Bo") {
            "Bo"
        } else if request.prompt.contains("You are Cy") {
            "Cy"
        } else {
            "Someone"
        };
        if request.prompt.contains("HOLD_TURN") || request.prompt.contains("HOLD_PERSON") {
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
        // STAY_QUIET applies to this turn's message, not to the same words
        // appearing in the rolling room summary from an earlier turn.
        let trigger_has_stay_quiet = request
            .prompt
            .rsplit_once("<message>")
            .and_then(|(_, rest)| rest.split_once("</message>"))
            .is_some_and(|(message, _)| message.contains("STAY_QUIET"));
        if trigger_has_stay_quiet
            || (is_invitation_prompt(&request.prompt) && request.prompt.contains("SILENT_INVITE"))
        {
            // A bot that reads the invitation or mention and stays silent: no
            // speech entry, so its participant row stays `invited`.
            let events = vec![Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            })];
            return Ok(futures::stream::iter(events).boxed());
        }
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
        // These suites exercise Units 1–3 (transcripts, actors, invite/leave/kick)
        // rather than the Unit 4 loop limit; keep many bot setup messages from
        // tripping the new default pause.
        core.room_decider.set_consecutive_limit(1_000);
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(Timing {
                tick: Duration::from_millis(40),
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

    async fn as_actor(
        &self,
        chat: &str,
        actor: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(zeron_rpc::agent_service_actor(
            self.core.rpc_service(),
            chat.to_owned(),
            Some(actor.to_owned()),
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

    async fn invite(&self, chat_id: &str, bot_id: &str) -> serde_json::Value {
        self.rpc(
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": chat_id, "botId": bot_id }),
        )
        .await
        .expect("inviteParticipant")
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

    fn audit_texts(&self, chat_id: &str) -> Vec<String> {
        self.entries(chat_id)
            .into_iter()
            .filter(|entry| entry.role == MessageRole::System)
            .map(|entry| Self::text_of(&entry))
            .collect()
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

    fn participant(&self, chat_id: &str, bot_id: &str) -> zeron_proto::RoomParticipant {
        self.core
            .workspace
            .chat(chat_id)
            .expect("chat")
            .expect("chat row")
            .participant(bot_id)
            .expect("participant row")
            .clone()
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

    async fn wait_prompt(&self, what: &str, needle: &str) -> String {
        self.wait_for(what, |rig| rig.ran().iter().any(|p| p.contains(needle)))
            .await;
        self.ran()
            .into_iter()
            .find(|p| p.contains(needle))
            .expect("prompt found")
    }

    async fn wait_member(&self, chat_id: &str, bot_id: &str) {
        self.wait_for(&format!("{bot_id} becomes a member"), |rig| {
            rig.core
                .workspace
                .chat(chat_id)
                .ok()
                .flatten()
                .and_then(|chat| chat.participant(bot_id).cloned())
                .is_some_and(|p| p.status == ParticipantStatus::Member)
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invitation_wake_has_context_fires_once_and_never_owes_a_reply() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "pond-room";
    rig.room(room, "Pond Room").await;
    rig.core
        .workspace
        .set_chat_summary(room, Some("fix the parser"))
        .expect("summary");

    rig.invite(room, "ada").await;
    rig.wait_member(room, "ada").await;
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "the fuzz target is red" }),
    )
    .await
    .expect("Ada posts recent context");

    let invited = rig.invite(room, "bo").await;
    assert_eq!(invited["participant"]["status"], "invited");
    assert_eq!(invited["participant"]["invitedBy"], "person");
    assert!(invited["invitationTurnId"].is_string());
    rig.wait_for("Bo's invitation wake", |rig| {
        rig.ran()
            .iter()
            .any(|p| p.contains("You are Bo") && p.contains("[invitation from The person]"))
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|p| p.contains("You are Bo") && p.contains("[invitation from The person]"))
        .expect("Bo's invitation prompt");
    assert!(prompt.contains("You are Bo"), "{prompt}");
    assert!(prompt.contains("Pond Room"), "{prompt}");
    assert!(prompt.contains("Purpose: fix the parser"), "{prompt}");
    assert!(prompt.contains("Ada (`ada`)"), "{prompt}");
    assert!(prompt.contains("the fuzz target is red"), "{prompt}");
    assert!(!prompt.contains("[reply requested"), "{prompt}");
    assert!(
        !prompt.contains("[Quoted invitation"),
        "the invitation does not quote itself as context: {prompt}"
    );

    rig.wait_member(room, "bo").await;
    rig.wait_for("Bo's join audit written", |rig| {
        rig.audit_texts(room)
            .contains(&"Bo joined the room".to_string())
    })
    .await;
    let audits = rig.audit_texts(room);
    assert!(
        audits.contains(&"The person invited Bo".to_string()),
        "invite audit: {audits:?}"
    );
    assert!(
        audits.contains(&"Bo joined the room".to_string()),
        "the first speech joined Bo: {audits:?}"
    );

    // A repeated invitation while Bo is already active wakes nobody again.
    let before = rig
        .ran()
        .iter()
        .filter(|p| p.contains("You are Bo") && is_invitation_prompt(p))
        .count();
    let again = rig.invite(room, "bo").await;
    assert!(again["invitationTurnId"].is_null(), "{again}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = rig
        .ran()
        .iter()
        .filter(|p| p.contains("You are Bo") && is_invitation_prompt(p))
        .count();
    assert_eq!(before, 1);
    assert_eq!(after, 1, "one invitation, one wake");
    assert_eq!(rig.occurrences(room, "the fuzz target is red"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_invitation_leaves_the_participant_invited_with_no_owed_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "silent-room";
    rig.room(room, "SILENT_INVITE Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.wait_prompt("Bo reads the invitation silently", "SILENT_INVITE Room")
        .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        rig.participant(room, "bo").status,
        ParticipantStatus::Invited,
        "silence does not join"
    );
    assert!(
        rig.core
            .doc_host
            .reply_expectations()
            .is_some_and(|store| store.all().is_empty()),
        "an invitation opens no reply expectation"
    );
    assert!(
        !rig.ran().iter().any(|p| p.contains("\n[owed]")),
        "silence is never followed by an owed turn"
    );

    // Asking again while invited does not send a second wake.
    let count_before = rig
        .ran()
        .iter()
        .filter(|p| p.contains("You are Bo") && p.contains("SILENT_INVITE"))
        .count();
    let again = rig.invite(room, "bo").await;
    assert!(again["invitationTurnId"].is_null());
    tokio::time::sleep(Duration::from_millis(150)).await;
    let count_after = rig
        .ran()
        .iter()
        .filter(|p| p.contains("You are Bo") && p.contains("SILENT_INVITE"))
        .count();
    assert_eq!(count_before, count_after);

    // Being mentioned and staying silent is still not speech: Bo stays invited
    // until it actually says something (or calls join_room).
    rig.as_agent(
        &ada_chat,
        methods::JOIN_ROOM,
        json!({ "chatId": room }),
    )
    .await
    .expect("Ada joins explicitly");
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo STAY_QUIET please" }),
    )
    .await
    .expect("Ada mentions Bo");
    rig.wait_prompt("Bo takes a silent mention turn", "STAY_QUIET")
        .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        rig.participant(room, "bo").status,
        ParticipantStatus::Invited,
        "a silent mention does not join"
    );
    assert!(
        rig.entries(room).iter().all(|entry| {
            entry.speaker_bot_id.as_deref() != Some("bo")
                || Rig::text_of(entry).trim().is_empty()
        }),
        "Bo wrote no speech"
    );

    // Its first actual speech joins it.
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo please answer" }),
    )
    .await
    .expect("Ada mentions Bo again");
    rig.wait_member(room, "bo").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn free_invite_leave_decline_join_kick_and_audit_events() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let cy_chat = rig.bot("cy", "Cy").await;
    let dodo_chat = rig.bot("dodo", "Dodo").await;
    let room = "club-room";
    rig.room(room, "Club Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.wait_member(room, "ada").await;
    rig.wait_member(room, "bo").await;

    // Any active participant may invite another bot.
    let invited = rig
        .as_agent(
            &ada_chat,
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": room, "botId": "cy" }),
        )
        .await
        .expect("Ada invites Cy");
    assert_eq!(invited["participant"]["invitedBy"], "ada");
    assert!(
        rig.audit_texts(room)
            .contains(&"Ada invited Cy".to_string()),
        "{:?}",
        rig.audit_texts(room)
    );
    rig.wait_member(room, "cy").await;

    // A bot outside the room cannot invite into it.
    let refused = rig
        .as_agent(
            &dodo_chat,
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": room, "botId": "dodo" }),
        )
        .await
        .expect_err("a non-participant cannot invite");
    assert!(refused.contains("not a participant"), "{refused}");

    // A bot cannot kick; it may leave. Leaving stops future wakes.
    let kicked = rig
        .as_agent(
            &ada_chat,
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "bo" }),
        )
        .await
        .expect_err("a bot cannot kick");
    assert!(kicked.contains("Only the person"), "{kicked}");

    // Cy is invited again in a fresh room to test declining; here Cy leaves
    // instead after being invited once, then is re-invited and declines.
    let left = rig
        .as_agent(
            &bo_chat,
            methods::LEAVE_ROOM,
            json!({ "chatId": room, "reason": "done here" }),
        )
        .await
        .expect("Bo leaves");
    assert_eq!(left["participant"]["status"], "left");
    assert_eq!(left["participant"]["leftReason"], "done here");
    assert!(
        rig.audit_texts(room)
            .iter()
            .any(|t| t == "Bo left the room — done here"),
        "{:?}",
        rig.audit_texts(room)
    );
    let said = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo still there?" }),
        )
        .await
        .expect("Ada mentions left Bo");
    assert!(said["mentions"].as_array().unwrap().is_empty());
    assert_eq!(said["unresolved"][0]["typed"], "bo");

    // Re-invite Bo and join explicitly; then leave and decline as invitations.
    rig.invite(room, "bo").await;
    let joined = rig
        .as_agent(&bo_chat, methods::JOIN_ROOM, json!({ "chatId": room }))
        .await
        .expect("Bo joins");
    assert_eq!(joined["participant"]["status"], "member");
    assert!(
        rig.audit_texts(room)
            .contains(&"Bo joined the room".to_string()),
        "{:?}",
        rig.audit_texts(room)
    );
    rig.as_agent(&bo_chat, methods::LEAVE_ROOM, json!({ "chatId": room }))
        .await
        .expect("Bo leaves again");
    rig.invite(room, "bo").await;
    let declined = rig
        .as_agent(
            &bo_chat,
            methods::DECLINE_INVITE,
            json!({ "chatId": room, "reason": "not my thing" }),
        )
        .await
        .expect("Bo declines");
    assert_eq!(declined["participant"]["status"], "left");
    assert!(
        rig.audit_texts(room)
            .iter()
            .any(|t| t == "Bo declined the invitation — not my thing"),
        "{:?}",
        rig.audit_texts(room)
    );
    // A declined bot is no longer active and cannot join without a new invite.
    let cannot_join = rig
        .as_agent(&bo_chat, methods::JOIN_ROOM, json!({ "chatId": room }))
        .await
        .expect_err("left cannot join");
    assert!(
        cannot_join.contains("not a participant") || cannot_join.contains("invited"),
        "{cannot_join}"
    );

    // The person kicks Ada: she becomes kicked, wakes stop, re-invite works.
    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "ada", "reason": "too rowdy" }),
        )
        .await
        .expect("the person kicks Ada");
    assert_eq!(kicked["participant"]["status"], "kicked");
    assert!(
        rig.audit_texts(room)
            .iter()
            .any(|t| t == "The person kicked Ada from the room — too rowdy"),
        "{:?}",
        rig.audit_texts(room)
    );
    let after_kick = rig
        .as_agent(
            &cy_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@ada are you there?" }),
        )
        .await
        .expect("Cy mentions kicked Ada");
    assert!(after_kick["mentions"].as_array().unwrap().is_empty());
    assert_eq!(after_kick["unresolved"][0]["typed"], "ada");
    let again = rig.invite(room, "ada").await;
    assert_eq!(again["participant"]["status"], "invited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_interrupts_the_running_turn_and_stops_future_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "hold-room";
    rig.room(room, "Hold Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.wait_member(room, "ada").await;
    rig.wait_member(room, "bo").await;

    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo HOLD_TURN now" }),
    )
    .await
    .expect("Ada mentions Bo");
    rig.wait_for("Bo's held turn started", |rig| {
        rig.core.sessions.turn_in_flight_actor(room, "bo")
            && rig.ran().iter().any(|p| p.contains("HOLD_TURN"))
    })
    .await;
    // A second wake queued for Bo while its actor is busy is dropped by kick.
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo queued while held" }),
    )
    .await
    .expect("queued mention");
    assert!(
        !rig.core
            .doc_host
            .bot_turns()
            .unwrap()
            .of_chat_bot(room, "bo")
            .is_empty()
    );

    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "bo", "reason": "stop" }),
        )
        .await
        .expect("kick Bo");
    assert_eq!(kicked["participant"]["status"], "kicked");
    assert_eq!(kicked["interrupted"], true, "{kicked}");
    rig.wait_for("Bo's kicked turn settled", |rig| {
        !rig.core.sessions.turn_in_flight_actor(room, "bo")
    })
    .await;
    assert!(
        rig.core
            .doc_host
            .bot_turns()
            .unwrap()
            .of_chat_bot(room, "bo")
            .is_empty(),
        "pending wakes for the kicked bot were dropped"
    );
    let bo_runs = rig.ran().iter().filter(|p| p.contains("HOLD_TURN")).count();
    assert_eq!(bo_runs, 1, "the held mention ran once");

    // Mentioning the kicked bot again wakes nobody.
    let said = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo wake up" }),
        )
        .await
        .expect("mention kicked Bo");
    assert!(said["mentions"].as_array().unwrap().is_empty());
    assert_eq!(said["unresolved"][0]["typed"], "bo");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        rig.ran().iter().filter(|p| p.contains("HOLD_TURN")).count(),
        bo_runs,
        "a kicked participant takes no more turns"
    );

    // Re-invitation brings Bo back with one fresh invitation wake.
    let invitations = rig
        .ran()
        .iter()
        .filter(|p| is_invitation_prompt(p) && p.contains("Hold Room"))
        .count();
    rig.invite(room, "bo").await;
    rig.wait_for("Bo's re-invitation wake", |rig| {
        rig.ran()
            .iter()
            .filter(|p| is_invitation_prompt(p) && p.contains("Hold Room"))
            .count()
            > invitations
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_interrupts_a_person_started_turn_in_the_plain_chat_slot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "plain-slot-room";
    rig.room(room, "Plain Slot Room").await;
    rig.core
        .workspace
        .set_chat_bot(room, "ada")
        .expect("room owned by ada");
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.wait_member(room, "ada").await;
    rig.wait_member(room, "bo").await;

    // A person's message in the room starts a turn in the plain chat slot (no
    // bot suffix) running as the room's owning bot.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": room, "text": "HOLD_TURN from the person" }),
    )
    .await
    .expect("person writes");
    rig.wait_for("the plain-slot turn started", |rig| {
        rig.core.sessions.turn_in_flight(room)
            && !rig.core.sessions.turn_in_flight_actor(room, "ada")
            && rig
                .ran()
                .iter()
                .any(|p| p.contains("HOLD_TURN") && p.contains("You are Ada"))
    })
    .await;

    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "ada" }),
        )
        .await
        .expect("kick Ada");
    assert_eq!(kicked["participant"]["status"], "kicked");
    assert_eq!(kicked["interrupted"], true, "{kicked}");
    rig.wait_for("the kicked plain-slot turn settled", |rig| {
        !rig.core.sessions.turn_in_flight(room)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_interrupts_only_the_target_turn_not_a_concurrent_plain_slot_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "concurrent-kick-room";
    rig.room(room, "Concurrent Kick Room").await;
    rig.core
        .workspace
        .set_chat_bot(room, "ada")
        .expect("room owned by ada");
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.wait_member(room, "ada").await;
    rig.wait_member(room, "bo").await;

    // The person's message starts Ada's plain-slot turn, held.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": room, "text": "HOLD_PERSON please" }),
    )
    .await
    .expect("person writes");
    rig.wait_for("the person's plain-slot turn started", |rig| {
        rig.core.sessions.turn_in_flight(room)
            && !rig.core.sessions.turn_in_flight_actor(room, "ada")
            && rig
                .ran()
                .iter()
                .any(|p| p.contains("HOLD_PERSON") && p.contains("You are Ada"))
    })
    .await;

    // While it runs, Ada wakes Bo's actor-keyed turn, also held.
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo HOLD_TURN now" }),
    )
    .await
    .expect("Ada mentions Bo");
    rig.wait_for("Bo's actor turn started alongside the person turn", |rig| {
        rig.core.sessions.turn_in_flight_actor(room, "bo")
            && rig
                .ran()
                .iter()
                .any(|p| p.contains("HOLD_TURN") && p.contains("You are Bo"))
    })
    .await;

    // Kicking Bo stops only Bo's actor turn; Ada's plain-slot person turn keeps
    // running.
    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "bo" }),
        )
        .await
        .expect("kick Bo");
    assert_eq!(kicked["interrupted"], true, "{kicked}");
    rig.wait_for("Bo's kicked turn settled", |rig| {
        !rig.core.sessions.turn_in_flight_actor(room, "bo")
    })
    .await;
    assert!(
        rig.core.sessions.turn_in_flight(room),
        "the person's plain-slot turn survives a kick of another bot"
    );

    // Kicking Ada now stops that plain-slot turn (by its stamped identity).
    let kicked_ada = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "ada" }),
        )
        .await
        .expect("kick Ada");
    assert_eq!(kicked_ada["interrupted"], true, "{kicked_ada}");
    rig.wait_for("the plain-slot turn settled", |rig| {
        !rig.core.sessions.turn_in_flight(room)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_interrupts_a_plain_slot_turn_running_as_the_room_host() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Live Collab",
                "brief": "live room test",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("start collaboration");
    let chat = started["chatId"].as_str().unwrap().to_string();
    rig.wait_for("the invitation turn settled", |rig| {
        rig.ran()
            .iter()
            .any(|p| p.contains("[invitation from Ada]"))
            && rig
                .core
                .sessions
                .session_status(&chat)
                .is_none_or(|s| s.status == SessionStatus::Idle)
            && rig
                .core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
    })
    .await;

    // The person's message runs in the plain chat slot as the room's host bot
    // (no actor suffix); a mention does not move the person's own turn.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": chat, "text": "@Bo HOLD_TURN now" }),
    )
    .await
    .expect("person writes in the room");
    rig.wait_for("the plain-slot host turn started", |rig| {
        rig.core.sessions.turn_in_flight(&chat)
            && !rig.core.sessions.turn_in_flight_actor(&chat, "ada")
            && rig
                .ran()
                .iter()
                .any(|p| p.contains("HOLD_TURN") && p.contains("You are Ada"))
    })
    .await;

    // Kicking another participant must not interrupt the host's plain-slot turn.
    let kicked_bo = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": chat, "botId": "bo" }),
        )
        .await
        .expect("kick Bo");
    assert_eq!(kicked_bo["participant"]["status"], "kicked");
    assert_eq!(kicked_bo["interrupted"], false, "{kicked_bo}");
    assert!(
        rig.core.sessions.turn_in_flight(&chat),
        "kicking another bot must not kill the host's plain-slot turn"
    );

    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": chat, "botId": "ada" }),
        )
        .await
        .expect("kick Ada");
    assert_eq!(kicked["participant"]["status"], "kicked");
    assert_eq!(kicked["interrupted"], true, "{kicked}");
    rig.wait_for("the kicked speaker turn settled", |rig| {
        !rig.core.sessions.turn_in_flight(&chat)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn existing_collaborations_migrate_to_rooms_idempotently_and_old_aliases_work() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let _cy_chat = rig.bot("cy", "Cy").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Legacy Collab",
                "brief": "old purpose",
                "members": [{ "bot": "bo" }, { "bot": "cy" }],
                "outcomeMode": "input",
            }),
        )
        .await
        .expect("legacy startCollaboration");
    let collab_id = started["id"].as_str().unwrap().to_string();
    let chat_id = started["chatId"].as_str().unwrap().to_string();
    // Let the invitation turn finish (including its join-from-speech settle)
    // before rewriting the row into a pre-Unit-2 shape: otherwise that late
    // settle can write the participant rows back after they are cleared.
    rig.wait_for("first legacy invitation settled", |rig| {
        rig.core
            .workspace
            .chat(&chat_id)
            .ok()
            .flatten()
            .and_then(|chat| chat.participant("bo").cloned())
            .is_some_and(|participant| participant.status == ParticipantStatus::Member)
    })
    .await;
    // Make it look like a pre-Unit-2 collaboration row: no participants, and
    // one member declined in the legacy ledger file (read once at boot).
    rig.core
        .workspace
        .set_chat_participants(&chat_id, &[])
        .expect("clear participants");
    // Keep a transcript entry to prove migration preserves it.
    let handle = rig.core.doc_host.open(&chat_id).expect("open collab");
    // A second collaboration closed before the migration: its chat is not yet
    // archived here, so the migrator must archive it while keeping its record.
    let closed_started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Closed Legacy Collab",
                "brief": "finished purpose",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("closed legacy startCollaboration");
    let closed_id = closed_started["id"].as_str().unwrap().to_string();
    let closed_chat = closed_started["chatId"].as_str().unwrap().to_string();
    // Let the invitation turn settle before closing so the old (pre-migration)
    // close path does not itself deliver an outcome into the host conversation.
    rig.wait_for("closed collaboration invitation settled", |rig| {
        rig.ran().iter().any(|p| p.contains("Closed Legacy Collab"))
            && rig
                .core
                .sessions
                .session_status(&closed_chat)
                .is_none_or(|s| s.status == SessionStatus::Idle)
            && rig
                .core
                .doc_host
                .bot_turns()
                .is_none_or(|turns| turns.pending().is_empty())
            && rig
                .core
                .workspace
                .chat(&closed_chat)
                .ok()
                .flatten()
                .and_then(|chat| chat.participant("bo").cloned())
                .is_some_and(|participant| participant.status == ParticipantStatus::Member)
    })
    .await;
    let now = chrono::Utc::now();
    rig.core
        .workspace
        .set_chat_participants(&closed_chat, &[])
        .expect("clear closed participants");
    // Write the legacy collaboration ledger file the pre-rooms engine kept.
    // Unit 9 reads it once at boot; it is never written again.
    let legacy_path = dir.path().join("orgs").join("dev-org").join("dev-user").join("collaborations.json");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    let legacy = json!({
        "collaborations": [
            {
                "id": collab_id,
                "chatId": chat_id,
                "hostBotId": "ada",
                "hostChatId": ada_chat,
                "title": "Legacy Collab",
                "brief": "old purpose",
                "members": [
                    { "botId": "ada", "name": "Ada", "status": "member", "invitedAt": now, "joinedAt": now },
                    { "botId": "bo", "name": "Bo", "status": "invited", "invitedAt": now },
                    { "botId": "cy", "name": "Cy", "status": "declined", "invitedAt": now }
                ],
                "status": "open",
                "createdAt": now,
                "turnBudget": 12,
                "outcomeMode": "input"
            },
            {
                "id": closed_id,
                "chatId": closed_chat,
                "hostBotId": "ada",
                "hostChatId": ada_chat,
                "title": "Closed Legacy Collab",
                "brief": "finished purpose",
                "members": [
                    { "botId": "ada", "name": "Ada", "status": "member", "invitedAt": now, "joinedAt": now },
                    { "botId": "bo", "name": "Bo", "status": "invited", "invitedAt": now }
                ],
                "status": "closed",
                "createdAt": now,
                "closedAt": now,
                "closedBy": "ada",
                "closeReason": "settled before migration",
                "hostTold": true,
                "turnBudget": 12,
                "outcomeMode": "input"
            }
        ]
    });
    let legacy_bytes = serde_json::to_vec_pretty(&legacy).unwrap();
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();

    handle
        .doc()
        .push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: Some("bo".into()),
            reply_to: None,
            id: "legacy-entry".into(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: "legacy-entry-text".into(),
                text: "older words".into(),
            }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: rig.core.device_id.clone(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
        .expect("write transcript");

    rig.core.shutdown().await;
    drop(rig);

    // First boot migrates the legacy row into a room.
    let migrated = Rig::new(dir.path());
    let chat = migrated
        .core
        .workspace
        .chat(&chat_id)
        .unwrap()
        .expect("migrated chat");
    assert_eq!(chat.title.as_deref(), Some("Legacy Collab"));
    assert_eq!(chat.summary.as_deref(), Some("old purpose"));
    assert!(chat.parent_chat_id.is_none(), "promoted to top-level");
    assert!(chat.child_kind.is_none());
    assert_eq!(chat.created_by_chat_id.as_deref(), Some(ada_chat.as_str()));
    assert!(!chat.archived);
    let ada = chat.participant("ada").expect("host participant");
    assert_eq!(ada.status, ParticipantStatus::Member);
    let bo = chat.participant("bo").expect("invited participant");
    assert_eq!(bo.status, ParticipantStatus::Invited);
    assert_eq!(bo.invited_by.as_deref(), Some("ada"));
    let cy = chat.participant("cy").expect("declined participant");
    assert_eq!(cy.status, ParticipantStatus::Left);
    assert_eq!(cy.left_reason.as_deref(), Some("declined the invitation"));
    assert_eq!(
        migrated.occurrences(&chat_id, "older words"),
        1,
        "the transcript is preserved"
    );
    // The legacy ledger file is read-only history: migration never rewrites it.
    assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes);
    let closed = migrated
        .core
        .workspace
        .chat(&closed_chat)
        .unwrap()
        .expect("closed migrated chat");
    assert!(closed.archived, "a closed collaboration's room is archived");
    assert!(closed.parent_chat_id.is_none());
    assert_eq!(
        closed.participant("ada").map(|p| p.status),
        Some(ParticipantStatus::Member)
    );
    assert_eq!(
        closed.participant("bo").map(|p| p.status),
        Some(ParticipantStatus::Invited)
    );

    migrated.core.shutdown().await;
    let first_snapshot = chat.clone();
    drop(migrated);

    // A second boot changes nothing.
    let again = Rig::new(dir.path());
    let second = again
        .core
        .workspace
        .chat(&chat_id)
        .unwrap()
        .expect("chat after second boot");
    assert_eq!(first_snapshot, second, "migration is idempotent");

    // Legacy API aliases work on the migrated room: CollaborationSay writes
    // once in the room and wakes the named participant there.
    let said = again
        .as_actor(
            &chat_id,
            "ada",
            methods::COLLABORATION_SAY,
            json!({ "to": "bo", "text": "alias hello" }),
        )
        .await
        .expect("legacy CollaborationSay alias");
    assert_eq!(said["chatId"], chat_id);
    assert_eq!(said["botId"], "bo");
    let prompt = again
        .wait_prompt("Bo woken by legacy alias", "alias hello")
        .await;
    assert!(prompt.contains("You are Bo"), "{prompt}");
    assert_eq!(again.occurrences(&chat_id, "alias hello"), 1);
    again.wait_member(&chat_id, "bo").await;

    let closed = again
        .as_actor(
            &chat_id,
            "ada",
            methods::CLOSE_COLLABORATION,
            json!({ "reason": "settled" }),
        )
        .await
        .expect("legacy CloseCollaboration alias");
    assert_eq!(closed["collaboration"]["status"], "closed");
    assert!(
        again
            .core
            .workspace
            .chat(&chat_id)
            .unwrap()
            .unwrap()
            .archived
    );
    let leaked: Vec<String> = again
        .entries(&ada_chat)
        .iter()
        .map(Rig::text_of)
        .filter(|text| text.contains("alias hello") || text.contains("Legacy Collab"))
        .collect();
    assert!(
        leaked.is_empty(),
        "nothing was copied into the host's separate conversation: {leaked:?}"
    );
    again.core.shutdown().await;
}
