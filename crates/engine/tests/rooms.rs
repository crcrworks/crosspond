//! Rooms and their participants, end to end (issue #917, Unit 1).
//!
//! A room is one top-level chat with a `participants` list. A bot's utterance
//! is written once into that room's transcript with `speakerBotId`; an
//! `@handle` mention wakes the named participant in that same room with no
//! decision model in between; invite/leave/kick keep the participant rows and
//! stop future wakes. A legacy `bot_id` chat still reads its owner as a member.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole};
use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_turns::Timing;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ParticipantStatus, ReasoningLevel, RunRequest,
    SessionStatus, SteeringMode,
};
use zeron_rpc::{RpcService, methods};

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
        _controls: RunControls,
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
            .expect("pre-title so no title run starts");
    }

    async fn room(&self, chat_id: &str, title: &str) {
        self.create_chat(chat_id, title).await;
    }

    async fn invite(&self, chat_id: &str, bot_id: &str) -> serde_json::Value {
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
        sent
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

/// The whole Unit 1 shape in one room: two invited bots, one posted message
/// with `@bo`, Bo's reply written back into the same transcript stamped with
/// `speakerBotId`, and no copy anywhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_has_one_transcript_and_a_mention_wakes_its_participant_there() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let room = "pond-room";
    rig.room(room, "Pond Room").await;

    let invited = rig.invite(room, "ada").await;
    assert_eq!(invited["participant"]["status"], "invited");
    assert_eq!(invited["participant"]["invitedBy"], "person");
    // A bot that is already a participant may invite another.
    let invited = rig
        .as_agent(
            &ada_chat,
            methods::INVITE_PARTICIPANT,
            json!({ "chatId": room, "botId": "bo" }),
        )
        .await
        .expect("Ada invites Bo");
    assert_eq!(invited["participant"]["botId"], "bo");
    assert_eq!(invited["participant"]["invitedBy"], "ada");

    let said = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo please look at the pond" }),
        )
        .await
        .expect("Ada posts into the room");
    assert_eq!(said["botId"], "ada");
    assert_eq!(said["mentions"].as_array().unwrap().len(), 1);
    assert_eq!(said["mentions"][0]["botId"], "bo");
    assert_eq!(said["participant"]["status"], "member");

    // The message is one entry in the room's transcript, stamped with Ada's id.
    let posted = rig
        .entries(room)
        .into_iter()
        .find(|entry| Rig::text_of(entry) == "@bo please look at the pond")
        .expect("Ada's message is in the room transcript");
    assert_eq!(posted.role, MessageRole::Assistant);
    assert_eq!(posted.speaker_bot_id.as_deref(), Some("ada"));
    assert_eq!(rig.occurrences(room, "@bo please look at the pond"), 1);
    assert_eq!(rig.occurrences(&ada_chat, "@bo please look at the pond"), 0);
    assert_eq!(rig.occurrences(&bo_chat, "@bo please look at the pond"), 0);

    // Bo wakes in the room itself, as Bo, with the room's prompt context.
    rig.wait_for("Bo answers in the room", |rig| {
        rig.entries(room).iter().any(|entry| {
            entry.role == MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some("bo")
                && Rig::text_of(entry) == "noted from Bo"
        })
    })
    .await;
    let prompts = rig.non_invitation_ran();
    assert_eq!(prompts.len(), 1, "only the mentioned bot ran: {prompts:?}");
    assert!(prompts[0].starts_with("You are Bo"), "{}", prompts[0]);
    assert!(prompts[0].contains("## Room"), "{}", prompts[0]);
    assert!(prompts[0].contains("Pond Room"), "{}", prompts[0]);
    assert!(
        prompts[0].contains("please look at the pond"),
        "the mentioned bot receives the message text: {}",
        prompts[0]
    );

    // Bo's reply appears exactly once — in the room, nowhere else.
    assert_eq!(rig.occurrences(room, "noted from Bo"), 1);
    assert_eq!(rig.occurrences(&ada_chat, "noted from Bo"), 0);
    assert_eq!(rig.occurrences(&bo_chat, "noted from Bo"), 0);
    assert!(
        rig.entries(room).iter().all(|entry| !entry
            .parts
            .iter()
            .any(|p| matches!(p, MessagePart::BotMail { .. }))),
        "a room post creates no BotMail mirror"
    );
    // Taking the turn joined Bo.
    let chat = rig.core.workspace.chat(room).unwrap().unwrap();
    let bo = chat.participant("bo").expect("Bo's participant row");
    assert_eq!(bo.status, ParticipantStatus::Member);
    assert!(bo.joined_at.is_some());
    assert_eq!(
        rig.core.doc_host.bot_turns().unwrap().pending().len(),
        0,
        "no wake is left queued after the reply"
    );
}

/// Posting with no mention wakes nobody; leaving stops future mentions until a
/// re-invite; the person can kick and a bot cannot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invite_leave_and_kick_keep_the_participant_list_and_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let _cy_chat = rig.bot("cy", "Cy").await;
    let room = "garden-room";
    rig.room(room, "Garden Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;
    rig.invite(room, "cy").await;

    // No mention: the post is written once, and nobody is woken.
    let quiet = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "a quiet note" }),
        )
        .await
        .expect("post without a mention");
    assert!(quiet["mentions"].as_array().unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        rig.non_invitation_ran().is_empty(),
        "no mention, no wake: {:?}",
        rig.non_invitation_ran()
    );
    assert!(rig.core.doc_host.bot_turns().unwrap().pending().is_empty());
    assert_eq!(rig.occurrences(room, "a quiet note"), 1);

    // A mention wakes Bo directly in the room.
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo one ping" }),
    )
    .await
    .expect("mention Bo");
    rig.wait_for("Bo answered one ping", |rig| {
        rig.entries(room).iter().any(|entry| {
            entry.speaker_bot_id.as_deref() == Some("bo") && Rig::text_of(entry) == "noted from Bo"
        })
    })
    .await;
    assert_eq!(rig.non_invitation_ran().len(), 1);

    // Bo leaves: the row says left, and mentioning Bo no longer wakes it.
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
    let after_leave = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo are you there" }),
        )
        .await
        .expect("post after Bo left");
    assert!(after_leave["mentions"].as_array().unwrap().is_empty());
    assert_eq!(after_leave["unresolved"][0]["typed"], "bo");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        rig.non_invitation_ran().len(),
        1,
        "a left participant is not woken"
    );

    // Re-invite brings Bo back; another mention wakes it again.
    let reinvited = rig.invite(room, "bo").await;
    assert_eq!(reinvited["participant"]["status"], "invited");
    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo welcome back" }),
    )
    .await
    .expect("mention Bo after re-invite");
    rig.wait_for("Bo was woken a second time", |rig| {
        rig.non_invitation_ran().len() == 2
    })
    .await;
    let runs = rig.non_invitation_ran();
    assert!(
        runs[1].contains("welcome back"),
        "second run carries the message text: {:?}",
        runs[1]
    );

    // A bot may not kick another bot; the person can.
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "cy" }),
        )
        .await
        .expect_err("a bot cannot kick");
    assert!(refused.contains("Only the person"), "{refused}");
    let kicked = rig
        .rpc(
            methods::KICK_PARTICIPANT,
            json!({ "chatId": room, "botId": "bo", "reason": "too rowdy" }),
        )
        .await
        .expect("the person kicks Bo");
    assert_eq!(kicked["participant"]["status"], "kicked");
    let after_kick = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({ "chatId": room, "text": "@bo still there" }),
        )
        .await
        .expect("post after Bo was kicked");
    assert!(after_kick["mentions"].as_array().unwrap().is_empty());
    assert_eq!(after_kick["unresolved"][0]["typed"], "bo");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        rig.non_invitation_ran().len(),
        2,
        "a kicked participant is not woken"
    );

    // A kicked participant can be invited again.
    let again = rig.invite(room, "bo").await;
    assert_eq!(again["participant"]["status"], "invited");

    let chat = rig.core.workspace.chat(room).unwrap().unwrap();
    let statuses: Vec<_> = chat
        .participants
        .iter()
        .map(|p| (p.bot_id.as_str(), p.status))
        .collect();
    assert!(statuses.contains(&("ada", ParticipantStatus::Member)));
    assert!(statuses.contains(&("bo", ParticipantStatus::Invited)));
    assert!(statuses.contains(&("cy", ParticipantStatus::Invited)));
}

/// Retrying a `RoomSay` with the same messageId neither writes the message
/// twice nor wakes its `@mention` again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_room_say_writes_once_and_does_not_wake_the_mention_twice() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "retry-room";
    rig.room(room, "Retry Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;

    let first = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({
                "chatId": room,
                "text": "@bo hello once",
                "messageId": "fixed-1"
            }),
        )
        .await
        .expect("first RoomSay");
    assert_eq!(first["messageId"], "fixed-1");
    assert_eq!(first["mentions"].as_array().unwrap().len(), 1);
    rig.wait_for("Bo answered the mention once", |rig| {
        rig.entries(room).iter().any(|entry| {
            entry.speaker_bot_id.as_deref() == Some("bo") && Rig::text_of(entry) == "noted from Bo"
        }) && rig
            .core
            .sessions
            .session_status(room)
            .is_some_and(|s| s.status == SessionStatus::Idle)
    })
    .await;
    let ran_before = rig.non_invitation_ran().len();
    assert_eq!(ran_before, 1);

    let retry = rig
        .as_agent(
            &ada_chat,
            methods::ROOM_SAY,
            json!({
                "chatId": room,
                "text": "@bo hello once",
                "messageId": "fixed-1"
            }),
        )
        .await
        .expect("retried RoomSay");
    assert_eq!(retry["messageId"], "fixed-1");
    assert!(retry["mentions"].as_array().unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        rig.non_invitation_ran().len(),
        ran_before,
        "a retry wakes nobody again"
    );
    assert_eq!(rig.occurrences(room, "@bo hello once"), 1);
    assert_eq!(rig.occurrences(room, "noted from Bo"), 1);
    assert_eq!(
        rig.entries(room)
            .iter()
            .filter(|entry| Rig::text_of(entry).contains("mentioned you in the room"))
            .count(),
        1,
        "one wake message for the one messageId"
    );
    assert!(rig.core.doc_host.bot_turns().unwrap().pending().is_empty());
}

/// A room's speaker belongs to the turn it was stamped for: after Bo's turn
/// settles, a person's no-mention message is routed to the room's last active
/// speaker as that bot's own run (issue #917, Unit 4), not run as an anonymous
/// plain-slot agent and never attributed to Bo's earlier stamped turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settled_room_turn_does_not_leak_its_speaker_to_a_later_person_run() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let room = "speak-room";
    rig.room(room, "Speak Room").await;
    rig.invite(room, "ada").await;
    rig.invite(room, "bo").await;

    rig.as_agent(
        &ada_chat,
        methods::ROOM_SAY,
        json!({ "chatId": room, "text": "@bo first ping" }),
    )
    .await
    .expect("mention Bo");
    rig.wait_for("Bo's turn settled", |rig| {
        rig.entries(room).iter().any(|entry| {
            entry.speaker_bot_id.as_deref() == Some("bo") && Rig::text_of(entry) == "noted from Bo"
        }) && rig
            .core
            .sessions
            .session_status(room)
            .is_some_and(|s| s.status == SessionStatus::Idle)
    })
    .await;

    rig.core
        .room_decider
        .set_timing(zeron_engine::room_decision::DecisionTiming {
            debounce: Duration::from_millis(20),
            max_wait: Duration::from_millis(60),
            duplicate_window: Duration::from_secs(600),
            decision_timeout: Duration::from_secs(5),
        });
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": room, "text": "person says hi" }),
    )
    .await
    .expect("person writes in the room");
    rig.wait_for("the fallback routed the person's message to Bo", |rig| {
        rig.occurrences(room, "noted from Bo") == 2
    })
    .await;
    assert!(
        rig.entries(room)
            .iter()
            .all(|entry| Rig::text_of(entry) != "noted from Someone"),
        "an explicit room no longer runs an anonymous plain-slot bot"
    );
    assert!(
        rig.entries(room)
            .iter()
            .filter(|entry| Rig::text_of(entry) == "noted from Bo")
            .all(|entry| entry.speaker_bot_id.as_deref() == Some("bo")),
        "every room utterance is stamped with the bot that spoke it"
    );
}

/// A bot's profile description (issue #917): `CreateBot` writes it, `ListBots`
/// reads it, `SetBotDescription` replaces or clears it, and the registry row
/// carries it to `WatchBots`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_profile_description_is_stored_read_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "ada",
                "name": "Ada",
                "description": "Reads the wiki and sorts notes.",
                "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            }),
        )
        .await
        .expect("createBot");
    assert_eq!(created["description"], "Reads the wiki and sorts notes.");
    let listed = rig.rpc(methods::LIST_BOTS, json!({})).await.expect("listBots");
    let row = listed["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "ada")
        .expect("ada in ListBots");
    assert_eq!(row["description"], "Reads the wiki and sorts notes.");
    assert_eq!(
        rig.core
            .workspace
            .bot("ada")
            .unwrap()
            .unwrap()
            .description
            .as_deref(),
        Some("Reads the wiki and sorts notes.")
    );
    // (WatchBots, which the desktop reads, carries the same field.)
    let zeron_rpc::RpcReply::Stream(mut bots) = rig
        .core
        .rpc_service()
        .handle(methods::WATCH_BOTS, json!({}))
        .await
        .expect("watchBots")
    else {
        panic!("WatchBots is a stream");
    };
    let first = bots.next().await.expect("a first frame");
    let frame: Vec<serde_json::Value> = serde_json::from_value(first).unwrap();
    let watched = frame
        .iter()
        .find(|b| b["id"] == "ada")
        .expect("ada in WatchBots");
    assert_eq!(watched["description"], "Reads the wiki and sorts notes.");
    let updated = rig
        .rpc(
            methods::SET_BOT_DESCRIPTION,
            json!({ "botId": "ada", "description": "  Sorts  notes.  " }),
        )
        .await
        .expect("setBotDescription");
    assert_eq!(updated["description"], "Sorts notes.");
    let cleared = rig
        .rpc(
            methods::SET_BOT_DESCRIPTION,
            json!({ "botId": "ada", "description": "" }),
        )
        .await
        .expect("clearBotDescription");
    assert!(cleared["description"].is_null());
    assert!(
        rig.core
            .workspace
            .bot("ada")
            .unwrap()
            .unwrap()
            .description
            .is_none()
    );
}

/// `NewBotChat` creates an explicit room with the bot as its member (issue
/// #917): the desktop's Start a room CTA must land on a room panel with
/// participants from the first frame, not a legacy `bot_id`-only chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_bot_chat_makes_an_explicit_room_with_the_bot_as_member() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let made = rig
        .rpc(methods::NEW_BOT_CHAT, json!({ "botId": "ada" }))
        .await
        .expect("newBotChat");
    let chat_id = made["chatId"].as_str().expect("a chat id");
    let chat = rig.core.workspace.chat(chat_id).unwrap().unwrap();
    assert!(chat.is_explicit_room(), "{chat:?}");
    assert_eq!(chat.room_bot_ids(), vec!["ada".to_string()]);
    let ada = chat.participant("ada").expect("Ada's participant row");
    assert_eq!(ada.status, ParticipantStatus::Member);
    assert_eq!(ada.name, "Ada");
    // (The room takes another participant through the room panel's invite.)
    let invited = rig.invite(chat_id, "bo").await;
    assert!(
        invited["participants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["botId"] == "bo" && p["status"] == "invited")
    );
}

/// A New chat room with zero bots takes an invitation and a conversation: after
/// the person invites Ada, mentioning her in the room wakes her there and her
/// answer lands in the same room transcript (issue #917 follow-up).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_botless_room_takes_an_invite_and_converses_in_that_room() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let room = "new-chat-room";
    rig.room(room, "New chat").await;
    let before = rig.core.workspace.chat(room).unwrap().unwrap();
    assert!(
        before.participants.is_empty(),
        "a plain New chat room starts with no bot participants"
    );

    let invited = rig.invite(room, "ada").await;
    assert_eq!(invited["participant"]["botId"], "ada");
    assert_eq!(invited["participant"]["status"], "invited");
    assert_eq!(
        rig.core.workspace.chat(room).unwrap().unwrap().participants.len(),
        1,
        "the invited bot is a participant of the room"
    );

    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": room, "text": "@ada hello from the new room" }),
    )
    .await
    .expect("the person writes in the room");
    rig.wait_for("Ada answers in the room", |rig| {
        rig.entries(room).iter().any(|entry| {
            entry.role == MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some("ada")
                && Rig::text_of(entry) == "noted from Ada"
        })
    })
    .await;
    let prompts = rig.non_invitation_ran();
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("hello from the new room") && p.contains("You are Ada")),
        "Ada was woken in the room with the person's message: {prompts:?}"
    );
    let chat = rig.core.workspace.chat(room).unwrap().unwrap();
    let ada = chat.participant("ada").expect("Ada's participant row");
    assert_eq!(
        ada.status,
        ParticipantStatus::Member,
        "speaking in the room joins Ada as a member"
    );
    assert_eq!(rig.occurrences(room, "noted from Ada"), 1);
}

/// An old bot-owned chat (only `botId`, no participant rows) reads its owner
/// as a member and takes room posts without migration; inviting another bot
/// materialises both rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_bot_id_chat_reads_as_a_room_member() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;
    let legacy = "legacy-room";
    rig.create_chat(legacy, "Legacy Room").await;
    rig.core.workspace.set_chat_bot(legacy, "ada").unwrap();
    let row = rig.core.workspace.chat(legacy).unwrap().unwrap();
    assert!(row.participants.is_empty());
    assert!(row.is_active_participant("ada"));
    assert_eq!(row.effective_participants()[0].bot_id, "ada");

    let said = rig
        .rpc(
            methods::ROOM_SAY,
            json!({ "chatId": legacy, "fromBotId": "ada", "text": "from legacy" }),
        )
        .await
        .expect("legacy chat accepts a room post");
    assert_eq!(said["botId"], "ada");
    let posted = rig
        .entries(legacy)
        .into_iter()
        .find(|entry| Rig::text_of(entry) == "from legacy")
        .expect("legacy post is in the room");
    assert_eq!(posted.speaker_bot_id.as_deref(), Some("ada"));

    let invited = rig.invite(legacy, "bo").await;
    let participants = invited["participants"].as_array().unwrap();
    assert_eq!(participants.len(), 2);
    assert!(
        participants
            .iter()
            .any(|p| p["botId"] == "ada" && p["status"] == "member")
    );
    assert!(
        participants
            .iter()
            .any(|p| p["botId"] == "bo" && p["status"] == "invited")
    );
}

/// Every bot utterance carries `speakerBotId`, including a bot's ordinary
/// conversation (where the chat row's legacy `bot_id` is the speaker).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_conversation_utterance_carries_its_speaker_bot_id() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": ada_chat, "text": "hello Ada" }),
    )
    .await
    .expect("queueMessage");
    rig.wait_for("Ada answered in her own conversation", |rig| {
        rig.entries(&ada_chat).iter().any(|entry| {
            entry.role == MessageRole::Assistant && Rig::text_of(entry) == "noted from Ada"
        })
    })
    .await;
    let reply = rig
        .entries(&ada_chat)
        .into_iter()
        .find(|entry| entry.role == MessageRole::Assistant)
        .expect("assistant entry");
    assert_eq!(reply.speaker_bot_id.as_deref(), Some("ada"));
}
