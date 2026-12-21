//! The retired collaboration RPC names (issue #159, unified into rooms by
//! issue #917, Unit 9): every alias now acts on an ordinary top-level room.
//! These tests keep the compatibility surface honest — no ledger file is
//! written, one utterance lives once in the room, the old names return the old
//! row shape, and closing archives the room without copying anything into the
//! host's separate conversation.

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
    AgentEvent, DoneStatus, HarnessId, Model, ParticipantStatus, ReasoningLevel, RunRequest,
    SteeringMode,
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
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(Timing {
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
        self.core
            .workspace
            .rename_chat(chat_id, "Bot")
            .expect("pre-title");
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

    fn entries(&self, chat_id: &str) -> Vec<zeron_doc::SessionMessageEntry> {
        self.core
            .doc_host
            .open(chat_id)
            .expect("open chat")
            .doc()
            .read_entries()
            .unwrap_or_default()
    }

    fn words(entry: &zeron_doc::SessionMessageEntry) -> String {
        entry
            .parts
            .iter()
            .filter_map(|part| match part {
                zeron_doc::MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn occurrences(&self, chat_id: &str, needle: &str) -> usize {
        self.entries(chat_id)
            .iter()
            .filter(|entry| Self::words(entry) == needle)
            .count()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_old_collaboration_aliases_drive_rooms_without_a_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Legacy name, room behavior",
                "brief": "work together in one transcript",
                "members": [{ "bot": "bo" }],
                "outcomeMode": "input",
            }),
        )
        .await
        .expect("legacy StartCollaboration");
    let chat_id = started["chatId"].as_str().unwrap().to_string();
    let room = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert!(room.is_explicit_room());
    assert_eq!(room.bot_id.as_deref(), Some("ada"));
    assert_eq!(room.participant("ada").map(|p| p.status), Some(ParticipantStatus::Member));
    assert_eq!(room.participant("bo").map(|p| p.status), Some(ParticipantStatus::Invited));
    // No collaboration ledger is written any more.
    assert!(
        !dir.path()
            .join("orgs")
            .join("dev-org")
            .join("dev-user")
            .join("collaborations.json")
            .exists(),
        "StartCollaboration must not recreate collaborations.json"
    );
    rig.wait_for("the invitation reached Bo in the room", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("You are Bo") && prompt.contains("invited you to the room"))
    })
    .await;

    let said = rig
        .rpc(
            methods::COLLABORATION_SAY,
            json!({
                "fromChatId": chat_id,
                "fromBotId": "ada",
                "to": "bo",
                "text": "alias hello",
            }),
        )
        .await
        .expect("legacy CollaborationSay alias");
    assert_eq!(said["chatId"], chat_id);
    assert_eq!(said["botId"], "bo");
    rig.wait_for("Bo woken in the same room", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("You are Bo") && prompt.contains("alias hello"))
    })
    .await;
    assert_eq!(rig.occurrences(&chat_id, "alias hello"), 1);
    // Nothing is mirrored into the host's separate conversation.
    assert!(
        rig.entries(&ada_chat)
            .iter()
            .all(|entry| !Rig::words(entry).contains("alias hello")),
    );

    let closed = rig
        .rpc(
            methods::CLOSE_COLLABORATION,
            json!({ "fromChatId": chat_id, "reason": "settled" }),
        )
        .await
        .expect("legacy CloseCollaboration alias");
    assert_eq!(closed["collaboration"]["status"], "closed");
    assert!(rig.core.workspace.chat(&chat_id).unwrap().unwrap().archived);
    // Still no copy into the host's conversation.
    assert!(
        rig.entries(&ada_chat)
            .iter()
            .all(|entry| !Rig::words(entry).contains("Legacy name, room behavior")),
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_collaborations_reads_rooms_back_and_migrates_legacy_rows_once() {
    let dir = tempfile::tempdir().unwrap();
    let (chat_id, legacy_path, legacy_bytes);
    {
        let rig = Rig::new(dir.path());
        let ada_chat = rig.bot("ada", "Ada").await;
        let _bo_chat = rig.bot("bo", "Bo").await;
        let started = rig
            .as_agent(
                &ada_chat,
                methods::START_COLLABORATION,
                json!({
                    "title": "Legacy Collab",
                    "brief": "old purpose",
                    "members": [{ "bot": "bo" }],
                }),
            )
            .await
            .expect("legacy startCollaboration");
        chat_id = started["chatId"].as_str().unwrap().to_string();
        // A second room the old API lists by participant.
        let listed = rig
            .rpc(methods::LIST_COLLABORATIONS, json!({ "chatId": chat_id }))
            .await
            .expect("ListCollaborations");
        let rows = listed["collaborations"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{listed}");
        assert_eq!(rows[0]["chatId"], chat_id);
        assert_eq!(rows[0]["hostBotId"], "ada");
        assert_eq!(rows[0]["members"].as_array().unwrap().len(), 2);
        rig.core.workspace.set_chat_participants(&chat_id, &[]).unwrap();
        rig.core.shutdown().await;
        legacy_path = dir.path().join("orgs").join("dev-org").join("dev-user").join("collaborations.json");
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        legacy_bytes = serde_json::to_vec(&json!({
            "collaborations": [{
                "id": "collaboration-legacy",
                "chatId": chat_id,
                "hostBotId": "ada",
                "hostChatId": ada_chat,
                "title": "Legacy Collab",
                "brief": "old purpose",
                "members": [
                    { "botId": "ada", "name": "Ada", "status": "member", "invitedAt": chrono::Utc::now(), "joinedAt": chrono::Utc::now() },
                    { "botId": "bo", "name": "Bo", "status": "invited", "invitedAt": chrono::Utc::now() }
                ],
                "status": "open",
                "createdAt": chrono::Utc::now(),
                "turnBudget": 12,
                "outcomeMode": "input"
            }]
        }))
        .unwrap();
        std::fs::write(&legacy_path, &legacy_bytes).unwrap();
    }
    let again = Rig::new(dir.path());
    let chat = again.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(chat.title.as_deref(), Some("Legacy Collab"));
    assert_eq!(chat.summary.as_deref(), Some("old purpose"));
    assert_eq!(chat.participant("ada").map(|p| p.status), Some(ParticipantStatus::Member));
    assert_eq!(chat.participant("bo").map(|p| p.status), Some(ParticipantStatus::Invited));
    assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes);
    again.core.shutdown().await;
}
