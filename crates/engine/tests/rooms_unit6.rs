//! Unit 6 of the chat-centric rooms design (issue #917): one-way idempotent
//! migration of existing chats/bot chats/collaborations/threads/tasks/workflows/
//! automations/bot homes, the old API compatibility map, and no default chat
//! when a bot is created.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_doc::{MessagePart, MessageRole, SessionMessageEntry};
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::tasks::NewTask;
use zeron_engine::workflows::{NewRun, TemplateLibrary};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::task::TaskThread;
use zeron_proto::{
    AgentEvent, BotChatKind, ChildKind, DoneStatus, HarnessId, Model, ParticipantStatus,
    ReasoningLevel, RunRequest, SteeringMode,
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
        let who = if request.prompt.contains("You are Ada") {
            "Ada"
        } else if request.prompt.contains("You are Bo") {
            "Bo"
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
                session_id: Some("session".into()),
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
        let chat_id = format!("{id}-old");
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

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting: {what}\nprompts: {:?}",
                self.prompts.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

fn push_message(core: &EngineCore, chat_id: &str, id: &str, text: &str, speaker: Option<&str>) {
    core.doc_host
        .open(chat_id)
        .expect("open chat")
        .doc()
        .push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: speaker.map(str::to_owned),
            reply_to: None,
            id: id.into(),
            role: if speaker.is_some() {
                MessageRole::Assistant
            } else {
                MessageRole::User
            },
            parts: vec![MessagePart::Text {
                id: format!("{id}-text"),
                text: text.into(),
            }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: core.device_id.clone(),
            status: Some(zeron_doc::MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        })
        .expect("write transcript");
}

/// A pre-room profile — a plain chat, a bot's old chat/thread, a leftover
/// collaboration child, a task/workflow pointing at a child thread, anchored and
/// orphaned automations, and bot-home files — migrates once and booting again
/// changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_data_migrates_once_and_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let (ada_home, task_id, workflow_id, automation_keep, automation_gone);
    {
        let rig = Rig::new(dir.path());
        let ada_chat = rig.bot("ada", "Ada").await;
        let _bo_chat = rig.bot("bo", "Bo").await;
        ada_home = rig
            .core
            .workspace
            .bot("ada")
            .unwrap()
            .unwrap()
            .home
            .unwrap();

        // A plain chat is already a room with no bots and is left untouched.
        rig.create_chat("plain-old").await;
        rig.core.workspace.rename_chat("plain-old", "Plain Old").unwrap();
        push_message(&rig.core, "plain-old", "plain-entry", "person words", None);

        // The bot's old user-facing chat and its transcript.
        rig.core.workspace.rename_chat(&ada_chat, "Ada Old").unwrap();
        push_message(&rig.core, &ada_chat, "ada-entry", "old words", Some("ada"));

        // An old thread under it, plus a grandchild under that thread.
        let dev = rig.core.device_id.clone();
        rig.core
            .workspace
            .create_chat_hosted(
                "ada-thread",
                None,
                Some(&dev),
                Some(&dev),
                None,
                None,
                Some(ada_chat.clone()),
                Some(ChildKind::Subagent),
            )
            .unwrap();
        rig.core
            .workspace
            .set_chat_bot_as("ada-thread", "ada", BotChatKind::Thread)
            .unwrap();
        rig.core
            .workspace
            .create_chat_hosted(
                "grand-thread",
                None,
                Some(&dev),
                Some(&dev),
                None,
                None,
                Some("ada-thread".into()),
                Some(ChildKind::Side),
            )
            .unwrap();
        rig.core
            .workspace
            .set_chat_bot_as("grand-thread", "ada", BotChatKind::Thread)
            .unwrap();

        // A collaboration child chat with no ledger row (pre-Unit-3 shape).
        rig.core
            .workspace
            .create_chat_hosted(
                "legacy-collab",
                None,
                Some(&dev),
                Some(&dev),
                None,
                None,
                Some(ada_chat.clone()),
                Some(ChildKind::Collaboration),
            )
            .unwrap();
        rig.core
            .workspace
            .set_chat_bot_as("legacy-collab", "ada", BotChatKind::Chat)
            .unwrap();
        push_message(&rig.core, "legacy-collab", "collab-entry", "collab words", Some("ada"));

        // A task and a workflow run whose parent/chat is a child thread.
        let now = chrono::Utc::now();
        task_id = "task-old".to_string();
        rig.core
            .doc_host
            .tasks()
            .unwrap()
            .create(
                NewTask {
                    task_id: task_id.clone(),
                    bot_id: "ada".into(),
                    parent_chat_id: "ada-thread".into(),
                    title: "Old task".into(),
                    threads: vec![TaskThread {
                        thread_id: "thread-old".into(),
                        chat_id: "ada-thread".into(),
                        added_at: now,
                    }],
                    ..Default::default()
                },
                &TemplateLibrary::bundled(),
                8,
                now,
            )
            .expect("task row");
        let run = rig
            .core
            .doc_host
            .workflows()
            .unwrap()
            .start(
                NewRun {
                    task_id: task_id.clone(),
                    chat_id: Some("ada-thread".into()),
                    workflow: "development".into(),
                    criteria: vec!["keep the goal".into()],
                    ..Default::default()
                },
                now,
            )
            .expect("workflow run");
        workflow_id = run.id;

        // One automation anchored to Ada's old chat, one whose anchor is gone.
        let made = rig
            .rpc(
                methods::CREATE_AUTOMATION,
                json!({
                    "botId": "ada",
                    "name": "Morning",
                    "prompt": "Report.",
                    "chatId": ada_chat,
                    "trigger": { "kind": "once", "at": (now + chrono::Duration::hours(1)).to_rfc3339() },
                }),
            )
            .await
            .expect("automation anchored");
        automation_keep = made["id"].as_str().unwrap().to_string();
        let made = rig
            .rpc(
                methods::CREATE_AUTOMATION,
                json!({
                    "botId": "ada",
                    "name": "Orphan",
                    "prompt": "Report.",
                    "chatId": ada_chat,
                    "trigger": { "kind": "once", "at": (now + chrono::Duration::hours(1)).to_rfc3339() },
                }),
            )
            .await
            .expect("automation to orphan");
        automation_gone = made["id"].as_str().unwrap().to_string();
        rig.core
            .doc_host
            .automations()
            .unwrap()
            .update_automation(&automation_gone, |row| {
                row.chat_id = Some("vanished-chat".into());
            });

        // Bot-home files are plain files and must survive untouched.
        let home = std::path::Path::new(&ada_home);
        std::fs::create_dir_all(home.join("memory")).unwrap();
        std::fs::create_dir_all(home.join("workflows")).unwrap();
        std::fs::write(home.join("memory").join("pond.md"), "the pond notes").unwrap();
        std::fs::write(home.join("dashboard.luau"), "return function() end").unwrap();
        std::fs::write(home.join("workflows").join("mine.yaml"), "id: mine").unwrap();

        rig.core.shutdown().await;
    }

    let migrated = Rig::new(dir.path());
    let ada_chat = migrated.core.workspace.chat("ada-old").unwrap().unwrap();
    let ada = ada_chat.participant("ada").expect("owner participant");
    assert_eq!(ada.status, ParticipantStatus::Member);
    assert_eq!(ada_chat.bot_id.as_deref(), Some("ada"), "legacy bot id kept as provenance");
    assert_eq!(ada_chat.bot_chat_kind, Some(BotChatKind::Chat));
    assert_eq!(ada_chat.title.as_deref(), Some("Ada Old"));
    assert_eq!(migrated.occurrences("ada-old", "old words"), 1);

    let plain = migrated.core.workspace.chat("plain-old").unwrap().unwrap();
    assert!(plain.participants.is_empty(), "a plain chat stays a zero-bot room");
    assert_eq!(migrated.occurrences("plain-old", "person words"), 1);

    let thread = migrated.core.workspace.chat("ada-thread").unwrap().unwrap();
    assert_eq!(thread.parent_chat_id.as_deref(), Some("ada-old"));
    assert_eq!(thread.bot_chat_kind, Some(BotChatKind::Thread));
    let grand = migrated.core.workspace.chat("grand-thread").unwrap().unwrap();
    assert_eq!(
        grand.parent_chat_id.as_deref(),
        Some("ada-old"),
        "a thread under a child is re-pointed to the top-level room"
    );

    let collab = migrated.core.workspace.chat("legacy-collab").unwrap().unwrap();
    assert!(collab.parent_chat_id.is_none());
    assert!(collab.child_kind.is_none());
    assert_eq!(collab.created_by_chat_id.as_deref(), Some("ada-old"));
    assert_eq!(
        collab.participant("ada").map(|p| p.status),
        Some(ParticipantStatus::Member)
    );
    assert_eq!(migrated.occurrences("legacy-collab", "collab words"), 1);

    let task = migrated.core.doc_host.tasks().unwrap().get(&task_id).unwrap();
    assert_eq!(task.parent_chat_id, "ada-old");
    assert_eq!(task.threads[0].chat_id, "ada-thread");
    let run = migrated.core.doc_host.workflows().unwrap().get(&workflow_id).unwrap();
    assert_eq!(run.chat_id.as_deref(), Some("ada-old"));
    assert_eq!(run.criteria, vec!["keep the goal".to_string()]);

    let automations = migrated.core.doc_host.automations().unwrap();
    assert_eq!(automations.get(&automation_keep).unwrap().chat_id.as_deref(), Some("ada-old"));
    assert_eq!(
        automations.get(&automation_gone).unwrap().chat_id,
        None,
        "a missing anchor clears instead of creating a room"
    );

    // Bot-home files and the legacy conversation pointer are untouched.
    let home = std::path::Path::new(&ada_home);
    assert_eq!(std::fs::read_to_string(home.join("memory").join("pond.md")).unwrap(), "the pond notes");
    assert_eq!(std::fs::read_to_string(home.join("dashboard.luau")).unwrap(), "return function() end");
    assert_eq!(std::fs::read_to_string(home.join("workflows").join("mine.yaml")).unwrap(), "id: mine");
    let bot = migrated.core.workspace.bot("ada").unwrap().unwrap();
    assert_eq!(bot.conversation_chat_id.as_deref(), Some("ada-old"));

    // Snapshot the migrated rows, then reboot: a second pass changes nothing.
    let first_chats: Vec<_> = ["ada-old", "plain-old", "ada-thread", "grand-thread", "legacy-collab"]
        .iter()
        .map(|id| migrated.core.workspace.chat(id).unwrap().unwrap())
        .collect();
    let first_task = migrated.core.doc_host.tasks().unwrap().get(&task_id).unwrap();
    let first_run = migrated.core.doc_host.workflows().unwrap().get(&workflow_id).unwrap();
    let first_autos = migrated.core.doc_host.automations().unwrap().all();
    migrated.core.shutdown().await;
    drop(migrated);

    let again = Rig::new(dir.path());
    for (chat, before) in first_chats.iter().zip(
        ["ada-old", "plain-old", "ada-thread", "grand-thread", "legacy-collab"]
            .iter()
            .map(|id| again.core.workspace.chat(id).unwrap().unwrap()),
    ) {
        assert_eq!(*chat, before, "migration is idempotent");
    }
    assert_eq!(again.core.doc_host.tasks().unwrap().get(&task_id).unwrap(), first_task);
    assert_eq!(again.core.doc_host.workflows().unwrap().get(&workflow_id).unwrap(), first_run);
    // Compare automation rows excluding updated_at (only changed when migrated).
    let second_autos = again.core.doc_host.automations().unwrap().all();
    assert_eq!(second_autos, first_autos, "automations settle after one pass");
    again.core.shutdown().await;
}

/// The old APIs still work and now land in the room model: `MessageBot` writes
/// once in a direct 1:1 room holding both bots and wakes the recipient there;
/// `StartCollaboration` creates a top-level room with its participants; and
/// creating a bot through Settings makes no default chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_apis_map_onto_rooms_and_new_bots_have_no_default_chat() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    // message_bot: a direct room with both participants, one utterance, no
    // BotMail mirror in the sender's own chat.
    let sent = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "bo", "text": "please inspect the parser" }),
        )
        .await
        .expect("messageBot");
    let room = sent["chatId"].as_str().unwrap().to_string();
    let row = rig.core.workspace.chat(&room).unwrap().unwrap();
    assert!(row.is_explicit_room());
    assert!(row.is_active_participant("ada") && row.is_active_participant("bo"));
    assert_eq!(rig.occurrences(&room, "please inspect the parser"), 1);
    assert!(rig.entries(&ada_chat).iter().all(|entry| !entry
        .parts
        .iter()
        .any(|part| matches!(part, MessagePart::BotMail { .. }))));
    rig.wait_for("Bo was woken in the room", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("You are Bo") && prompt.contains("please inspect the parser"))
    })
    .await;
    let again = rig
        .as_agent(
            &ada_chat,
            methods::MESSAGE_BOT,
            json!({ "bot": "bo", "text": "one more thing" }),
        )
        .await
        .expect("second messageBot");
    assert_eq!(again["chatId"], room, "the pair's room is reused");

    // StartCollaboration: an ordinary top-level room with participants and
    // the host conversation kept as provenance.
    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Legacy start",
                "brief": "work together",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("startCollaboration");
    let collab_chat = started["chatId"].as_str().unwrap();
    let collab = rig.core.workspace.chat(collab_chat).unwrap().unwrap();
    assert!(collab.parent_chat_id.is_none(), "it is a top-level room");
    assert!(collab.child_kind.is_none());
    assert_eq!(collab.created_by_chat_id.as_deref(), Some(ada_chat.as_str()));
    assert_eq!(collab.participant("ada").map(|p| p.status), Some(ParticipantStatus::Member));
    assert_eq!(collab.participant("bo").map(|p| p.status), Some(ParticipantStatus::Invited));

    // NewBot makes the bot row, not a chat.
    let settings_chat = rig
        .core
        .workspace
        .bot("settings")
        .unwrap()
        .unwrap()
        .conversation_chat_id
        .expect("settings conversation");
    let made = rig
        .as_agent(
            &settings_chat,
            methods::NEW_BOT,
            json!({ "name": "Cy", "harness": "mock" }),
        )
        .await
        .expect("newBot");
    let cy = made["id"].as_str().unwrap();
    assert!(made["conversationChatId"].is_null());
    assert!(
        rig.core
            .workspace
            .read_chats()
            .unwrap()
            .iter()
            .all(|chat| chat.bot_id.as_deref() != Some(cy)),
        "no default chat exists for the new bot"
    );

    rig.core.shutdown().await;
}
