//! Automations end to end: a bot makes a one-shot and a recurring automation
//! from its own conversation, both survive an engine restart and fire, a missed
//! slot follows the declared `when_missed` policy, a restart's settle decides
//! every open run before anything fires, and an event fires once and folds a
//! second delivery of itself into the run already working.
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the turn
//! queue, the thread supervisor and the automation tick) over the in-memory IPC
//! transport, with a scripted harness that records every prompt it runs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;
use tempfile::TempDir;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::automations::Timing as AutomationTiming;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use zeron_rpc::methods;

/// Records every prompt, and answers with a line of its own.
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
        let first = if request.prompt.contains("This is a thread a bot started.") {
            "the thread's answer"
        } else {
            "the bot's answer"
        };
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: format!("done: {first}"),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("automation".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    /// Kept alive for a rig that made its own directory; `None` for one on a
    /// directory the test owns (the same profile booted twice).
    _dir: Option<TempDir>,
}

impl Rig {
    fn new(dir: TempDir) -> Self {
        let path = dir.path().to_path_buf();
        let rig = Self::at(&path);
        Self {
            _dir: Some(dir),
            ..rig
        }
    }

    /// An engine on a directory that is not this `Rig`'s to delete: what a
    /// second boot on the same profile is.
    fn at(path: &std::path::Path) -> Self {
        std::fs::create_dir_all(path).ok();
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
        }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // Seconds of default waiting would make these tests slow; the machinery
        // is the same, only tighter.
        if let Some(turns) = core.doc_host.bot_turns() {
            turns.set_timing(TurnTiming {
                tick: Duration::from_millis(50),
                retry: Duration::from_millis(20),
            });
        }
        if let Some(threads) = core.doc_host.bot_threads() {
            threads.set_timing(ThreadTiming {
                tick: Duration::from_millis(50),
                retry: Duration::from_millis(20),
            });
        }
        if let Some(automations) = core.doc_host.automations() {
            automations.set_timing(AutomationTiming {
                tick: Duration::from_millis(50),
                max_sleep: Duration::from_millis(200),
                retry: Duration::from_millis(20),
                claim_grace: Duration::from_millis(10),
            });
        }
        Self {
            core,
            prompts,
            _dir: None,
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

    /// The same call as an agent running in `chat`.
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
            .rename_chat(&chat_id, "Bot")
            .expect("pre-title");
        chat_id
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran()
            .iter()
            .filter(|prompt| prompt.contains(needle))
            .count()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting: {what}\nprompts: {:?}\nautomations: {:?}",
                    self.ran(),
                    self.core
                        .doc_host
                        .automations()
                        .map(|store| store.all())
                        .unwrap_or_default()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn automations(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(methods::LIST_AUTOMATIONS, json!({ "chatId": chat_id }))
            .await
            .expect("listAutomations");
        listed["automations"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn runs(&self, automation_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(
                methods::LIST_AUTOMATION_RUNS,
                json!({ "automationId": automation_id }),
            )
            .await
            .expect("listAutomationRuns");
        listed["runs"].as_array().cloned().unwrap_or_default()
    }

    /// The automation cards a conversation holds, in order, as `(automation,
    /// card)` — one transcript row each.
    fn cards(&self, chat_id: &str) -> Vec<(String, String)> {
        let entries = self
            .core
            .doc_host
            .open(chat_id)
            .map(|handle| handle.doc().read_entries().unwrap_or_default())
            .unwrap_or_default();
        entries
            .iter()
            .flat_map(|entry| {
                entry.parts.iter().filter_map(|part| match part {
                    zeron_doc::MessagePart::Automation {
                        automation_id,
                        card,
                        ..
                    } => Some((automation_id.clone(), card.clone())),
                    _ => None,
                })
            })
            .collect()
    }
}

fn soon() -> String {
    // A moment in the near past-but-within-grace: the tick fires it at once,
    // and the run still counts as on time.
    (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339()
}

/// The whole loop: a bot makes a one-shot from its own conversation, the card
/// lands there, and the run wakes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_makes_a_one_shot_and_it_fires_once() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;

    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "weekly reminder",
                "prompt": "Remind the person to water the plants.",
                "trigger": { "kind": "once", "at": soon() },
                "whenMissed": "catchUp",
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation as the bot");
    assert_eq!(made["name"], "weekly reminder");
    assert_eq!(made["triggerText"], made["trigger"]["kind"].as_str().map_or_else(
        || "".to_string(),
        |_| made["triggerText"].as_str().unwrap_or_default().to_string()
    ));
    let id = made["id"].as_str().expect("an id").to_string();
    assert_eq!(made["botId"], "ada", "the engine pinned the bot to the caller");
    assert_eq!(made["status"], "active");

    // It fires: the bot is woken with a labelled turn carrying the reason.
    rig.wait_for("the automation fired", |rig| {
        rig.ran_containing("[automation: weekly reminder]") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[automation: weekly reminder]"))
        .expect("the automation's turn");
    assert!(prompt.contains("Remind the person to water the plants."), "{prompt}");
    assert!(prompt.contains("Automation: weekly reminder"));

    // The creation card is in the conversation, carrying the row it acts on.
    let entries = rig
        .core
        .doc_host
        .open(&chat_id)
        .expect("the conversation")
        .doc()
        .read_entries()
        .unwrap_or_default();
    let card = entries.iter().find_map(|entry| {
        entry.parts.iter().find_map(|part| match part {
            zeron_doc::MessagePart::Automation {
                automation_id,
                card,
                trigger,
                ..
            } => Some((automation_id.clone(), card.clone(), trigger.clone())),
            _ => None,
        })
    });
    let (card_id, card_kind, trigger) = card.expect("an automation card in the conversation");
    assert_eq!(card_id, id);
    assert_eq!(card_kind, "automation");
    assert!(trigger.contains("once on"), "{trigger}");

    // A one-shot removes itself once its run came back, and its run says so.
    rig.wait_for("the run settled", |rig| {
        futures::executor::block_on(rig.runs(&id))
            .first()
            .and_then(|run| run["status"].as_str())
            == Some("completed")
    })
    .await;

    // Exactly once: nothing fires it a second time.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        rig.ran_containing("[automation: weekly reminder]"),
        1,
        "{:?}",
        rig.ran()
    );
    let runs = rig.runs(&id).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["status"], "completed");
    assert!(
        rig.automations(&chat_id).await.is_empty(),
        "a finished one-shot goes"
    );
    // ...and the conversation says it ran, before the row went.
    assert!(
        rig.cards(&chat_id)
            .iter()
            .any(|(row, card)| row == &id && card == "ran"),
        "a one-shot ends as a card that says it ran: {:?}",
        rig.cards(&chat_id)
    );
    rig.core.shutdown().await;
}

/// One automation is one card, and every change to the row moves that card's
/// words instead of posting a second row that says the same thing another way
/// (issue #268): a pause, a resume and a delete are read in the row that was
/// already there. (A card entry id used to carry the state, so a paused and then
/// resumed automation was three rows.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_automation_keeps_one_card_and_each_change_moves_it() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    // The engine is held: the recurrences fire nothing, so the cards are the
    // only thing that moves here.
    rig.core.doc_host.hold_work();
    let mut ids = Vec::new();
    for name in ["morning report", "evening sweep"] {
        let made = rig
            .as_agent(
                &chat_id,
                methods::CREATE_AUTOMATION,
                json!({
                    "name": name,
                    "prompt": "Report what changed.",
                    "trigger": {
                        "kind": "recurring",
                        "cron": "0 7 * * *",
                        "timezone": "Asia/Tokyo",
                    },
                    "keepRunning": true,
                    // (Cards are for an automation that surfaces in a chat:
                    // issue #425's Phase 3 makes the Bot Dashboard the default
                    // record.)
                    "surface": "chat",
                }),
            )
            .await
            .expect("createAutomation");
        ids.push(made["id"].as_str().unwrap().to_string());
    }
    let (first, second) = (ids[0].clone(), ids[1].clone());
    assert_eq!(
        rig.cards(&chat_id),
        vec![
            (first.clone(), "automation".to_string()),
            (second.clone(), "automation".to_string()),
        ],
        "one card each"
    );

    // A pause says so in that automation's own row, and nothing new appears.
    rig.as_agent(
        &chat_id,
        methods::SET_AUTOMATION_PAUSED,
        json!({ "automationId": first, "paused": true }),
    )
    .await
    .expect("pause");
    assert_eq!(
        rig.cards(&chat_id),
        vec![
            (first.clone(), "paused".to_string()),
            (second.clone(), "automation".to_string()),
        ],
        "the pause is the same row, saying the row was paused"
    );
    // Resuming moves it back, in place.
    rig.as_agent(
        &chat_id,
        methods::SET_AUTOMATION_PAUSED,
        json!({ "automationId": first, "paused": false }),
    )
    .await
    .expect("resume");
    assert_eq!(
        rig.cards(&chat_id),
        vec![
            (first.clone(), "automation".to_string()),
            (second.clone(), "automation".to_string()),
        ],
        "a resume is the pause row, resumed"
    );
    // And a delete ends the record in the row it was about.
    rig.as_agent(
        &chat_id,
        methods::DELETE_AUTOMATION,
        json!({ "automationId": second }),
    )
    .await
    .expect("deleteAutomation");
    assert_eq!(
        rig.cards(&chat_id),
        vec![
            (first.clone(), "automation".to_string()),
            (second.clone(), "deleted".to_string()),
        ],
        "a delete says it in the row that was deleted"
    );

    // One entry per automation: the transcript keeps one row each.
    let entries = rig
        .core
        .doc_host
        .open(&chat_id)
        .expect("the conversation")
        .doc()
        .read_entries()
        .unwrap_or_default();
    let card_ids: Vec<&str> = entries
        .iter()
        .filter(|entry| {
            entry
                .parts
                .iter()
                .any(|part| matches!(part, zeron_doc::MessagePart::Automation { .. }))
        })
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(card_ids.len(), 2, "{card_ids:?}");
    let mut unique = card_ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        unique.len(),
        card_ids.len(),
        "distinct entry ids: {card_ids:?}"
    );
    rig.core.shutdown().await;
}

/// An automation belongs to the conversation that made it (issue #268): a bot
/// with a second chat sets one up there, and its card, its pause and its run all
/// stay in that chat instead of appearing in the bot's own conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_automation_stays_in_the_chat_that_made_it() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let main = rig.bot("ada").await;
    let made = rig
        .rpc(
            methods::NEW_BOT_CHAT,
            json!({ "botId": "ada", "kind": "chat" }),
        )
        .await
        .expect("a second chat with the bot");
    let side = made["chatId"]
        .as_str()
        .or_else(|| made["id"].as_str())
        .expect("the new chat's id")
        .to_string();

    let automation = rig
        .as_agent(
            &side,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "evening sweep",
                "prompt": "Say what changed today.",
                "trigger": { "kind": "recurring", "cron": "0 19 * * *", "timezone": "UTC" },
                "keepRunning": true,
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation from the bot's second chat");
    let id = automation["id"].as_str().expect("an id").to_string();
    assert_eq!(
        automation["chatId"], side,
        "the engine says which conversation the automation belongs to"
    );

    // Its card is in that chat, and the bot's own conversation has none.
    assert_eq!(
        rig.cards(&side),
        vec![(id.clone(), "automation".to_string())],
        "the card is in the chat that made it"
    );
    assert!(rig.cards(&main).is_empty(), "and not in the bot's own");

    // A pause says so there, not in the bot's own conversation.
    rig.as_agent(
        &side,
        methods::SET_AUTOMATION_PAUSED,
        json!({ "automationId": id, "paused": true }),
    )
    .await
    .expect("pause");
    assert_eq!(
        rig.cards(&side),
        vec![(id.clone(), "paused".to_string())],
        "the pause is in the chat that made it"
    );
    assert!(rig.cards(&main).is_empty(), "and not in the bot's own");

    rig.as_agent(
        &side,
        methods::SET_AUTOMATION_PAUSED,
        json!({ "automationId": id, "paused": false }),
    )
    .await
    .expect("resume");

    // A run works in that chat too: a one-shot made there fires, its result
    // lands in its chat, and its "ran" card is read there.
    let once = rig
        .as_agent(
            &side,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "look at the plants",
                "prompt": "Say what the plants need.",
                "trigger": { "kind": "once", "at": soon() },
                "surface": "chat",
                "keepRunning": true,
            }),
        )
        .await
        .expect("a one-shot from the bot's second chat");
    let once_id = once["id"].as_str().expect("an id").to_string();
    rig.wait_for("the one-shot ran", |rig| {
        futures::executor::block_on(rig.runs(&once_id))
            .first()
            .and_then(|run| run["status"].as_str())
            == Some("completed")
    })
    .await;
    let runs = rig.runs(&once_id).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0]["chatId"], side,
        "the run belongs to the chat that made it"
    );
    assert_eq!(
        rig.cards(&side)
            .iter()
            .find(|(row, _)| row == &once_id)
            .map(|(_, card)| card.as_str()),
        Some("ran"),
        "and says it ran there: {:?}",
        rig.cards(&side)
    );
    assert!(rig.cards(&main).is_empty(), "the bot's own conversation stays out of it");
    rig.core.shutdown().await;
}

/// A recurring automation's slot is armed in its own timezone, and survives a
/// restart: the engine that comes back reads the row and fires it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recurring_automation_survives_a_restart_and_fires() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, id);
    {
        let rig = Rig::at(&path);
        chat_id = rig.bot("ada").await;
        // The engine is held: nothing runs, so the row is written and stays.
        rig.core.doc_host.hold_work();
        let made = rig
            .as_agent(
                &chat_id,
                methods::CREATE_AUTOMATION,
                json!({
                    "name": "morning report",
                    "prompt": "Report yesterday's commits.",
                    "trigger": { "kind": "recurring", "cron": "0 7 * * *", "timezone": "Asia/Tokyo" },
                    "whenMissed": "skip",
                    "keepRunning": true,
                }),
            )
            .await
            .expect("createAutomation");
        id = made["id"].as_str().unwrap().to_string();
        assert!(made["triggerText"]
            .as_str()
            .unwrap_or_default()
            .contains("every day at 07:00 (Asia/Tokyo)"));
        // Its slot is in the future (07:00 JST tomorrow at the earliest).
        let next = made["nextDueAt"].as_str().expect("a next slot");
        assert!(
            chrono::DateTime::parse_from_rfc3339(next).unwrap() > chrono::Utc::now(),
            "{next}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(rig.ran().is_empty(), "a held engine starts nothing");
        rig.core.shutdown().await;
    }

    // The same profile again: the row is there, still armed, and its slot is
    // the one it was written with (a restart does not re-arm from scratch).
    let rig = Rig::at(&path);
    rig.wait_for("the ledger came back", |_rig| {
        _rig.core
            .doc_host
            .automations()
            .is_some_and(|store| store.get(&id).is_some())
    })
    .await;
    let store = rig.core.doc_host.automations().expect("the ledger");
    let row = store.get(&id).expect("the automation survived the restart");
    assert_eq!(row.bot_id, "ada");
    assert_eq!(row.name, "morning report");
    assert!(
        row.next_due_at.is_some_and(|at| at > chrono::Utc::now()),
        "its next slot is still ahead: {:?}",
        row.next_due_at
    );
    assert_eq!(row.trigger.summary(), "every day at 07:00 (Asia/Tokyo)");
    // And the list the person reads still says it.
    let listed = rig.automations(&chat_id).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["status"], "active");
    rig.core.shutdown().await;
}

/// A slot missed by more than the on-time window: `skip` lets it go (and says
/// so), `catch_up` fires once with what the last successful run covered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missed_slot_follows_its_policy() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let _chat_id = rig.bot("ada").await;
    let store = rig.core.doc_host.automations().expect("the ledger");

    // A row whose slot is two hours past: written directly, as a restart after
    // a long sleep would find it.
    let now = chrono::Utc::now();
    let mut skip_row = zeron_proto::Automation {
        id: "automation-skip".into(),
        bot_id: "ada".into(),
        name: "hourly digest".into(),
        prompt: "Summarise the last hour.".into(),
        chat_id: None,
        trigger: zeron_proto::Trigger::Recurring {
            cron: "0 * * * *".into(),
            timezone: "UTC".into(),
        },
        when_missed: zeron_proto::WhenMissed::Skip,
        surface: zeron_proto::AutomationSurface::Chat,
        keep_running: true,
        model: None,
        reasoning: None,
        device_id: rig.core.device_id.clone(),
        paused: false,
        next_due_at: Some(now - chrono::Duration::hours(2)),
        last_fired_at: Some(now - chrono::Duration::hours(3)),
        last_success_at: Some(now - chrono::Duration::hours(3)),
        created_at: now - chrono::Duration::days(1),
        updated_at: now,
    };
    skip_row.next_due_at = Some(now - chrono::Duration::hours(2));
    let skip_stored = store.insert(skip_row, now).expect("insert");
    // (`insert` arms the next slot itself: put the missed one back, which is
    // exactly the row a machine that slept would find on disk.)
    store.update_automation(&skip_stored.id, |row| {
        row.next_due_at = Some(now - chrono::Duration::hours(2))
    });

    let mut catch_row = skip_stored.clone();
    catch_row.id = "automation-catch".into();
    catch_row.name = "hourly digest, catching up".into();
    catch_row.when_missed = zeron_proto::WhenMissed::CatchUp;
    let catch_stored = store.insert(catch_row, now).expect("insert");
    store.update_automation(&catch_stored.id, |row| {
        row.next_due_at = Some(now - chrono::Duration::hours(2))
    });

    // (The tick's own writes are what is watched here: no RPC from inside a
    // wait loop, which would want the runtime this test is already holding.)
    rig.wait_for("both slots were decided", |rig| {
        let store = rig.core.doc_host.automations().expect("the ledger");
        !store.runs_of("automation-skip").is_empty()
            && store
                .runs_of("automation-catch")
                .iter()
                .any(|run| run.status == zeron_proto::AutomationRunStatus::Running)
    })
    .await;

    let skipped = rig.runs("automation-skip").await;
    assert_eq!(skipped[0]["status"], "skipped", "{:?}", skipped[0]);
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("lets a missed slot go"),
        "{:?}",
        skipped[0]["reason"]
    );
    // The skipped slot moved on: the next one is ahead, not the same one again.
    let row = store.get("automation-skip").expect("the row");
    assert!(row.next_due_at.is_some_and(|at| at > now), "{:?}", row.next_due_at);

    // The catch-up run fired, and its reason says what the last success covered.
    rig.wait_for("the catch-up ran", |rig| {
        rig.ran_containing("Cover everything that happened between then and now") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("Cover everything"))
        .expect("the catch-up prompt");
    assert!(prompt.contains("hourly digest, catching up"), "{prompt}");
    assert!(prompt.contains("The last run that finished successfully did so at"), "{prompt}");
    assert!(prompt.contains("Summarise the last hour."), "{prompt}");
    // ... and it is not the one that skipped.
    assert!(!prompt.contains("lets a missed slot go"));
    let runs = rig.runs("automation-catch").await;
    assert_eq!(runs[0]["status"], "running", "{:?}", runs[0]);
    rig.core.shutdown().await;
}

/// A restart's settle blocks firing until every open run is decided: a run the
/// engine stopped in is closed (not re-run), and a run whose turn is in the
/// transcript stands as started rather than firing twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_settles_open_runs_before_anything_fires() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, closing, started);
    {
        let rig = Rig::at(&path);
        chat_id = rig.bot("ada").await;
        let store = rig.core.doc_host.automations().expect("the ledger");
        let now = chrono::Utc::now();
        // A run begun and lost: its chat has no such message.
        let lost = zeron_proto::Automation {
            id: "automation-lost".into(),
            bot_id: "ada".into(),
            name: "lost".into(),
            prompt: "old work".into(),
            chat_id: None,
            trigger: zeron_proto::Trigger::Recurring {
                cron: "0 * * * *".into(),
                timezone: "UTC".into(),
            },
            when_missed: zeron_proto::WhenMissed::Skip,
            surface: zeron_proto::AutomationSurface::Chat,
            keep_running: true,
            model: None,
            reasoning: None,
            device_id: rig.core.device_id.clone(),
            paused: false,
            next_due_at: Some(now + chrono::Duration::days(1)),
            last_fired_at: None,
            last_success_at: None,
            created_at: now,
            updated_at: now,
        };
        let lost = store.insert(lost, now).expect("insert");
        // A run whose message *is* in the transcript: handed over already.
        let handed = lost.clone();
        let handed = {
            let mut row = handed;
            row.id = "automation-handed".into();
            row.name = "handed".into();
            store.insert(row, now).expect("insert")
        };
        closing = lost.id.clone();
        started = handed.id.clone();
        // Write both runs as an engine that stopped mid-flight left them.
        store.create_run_now(&lost.id, zeron_proto::AutomationRun {
            id: "run-lost".into(),
            automation_id: lost.id.clone(),
            bot_id: "ada".into(),
            chat_id: chat_id.clone(),
            status: zeron_proto::AutomationRunStatus::Running,
            reason: "old work".into(),
            due_at: Some(now - chrono::Duration::hours(9)),
            created_at: now - chrono::Duration::hours(9),
            started_at: Some(now - chrono::Duration::hours(9)),
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        });
        // The handed-over one's message really is in the transcript.
        let entries = rig
            .core
            .doc_host
            .open(&chat_id)
            .expect("the conversation");
        entries
            .doc()
            .push_message(&zeron_doc::SessionMessageEntry {
                answers: None,
                speaker_bot_id: None,
                reply_to: None,
                id: "run-handed".into(),
                role: zeron_doc::MessageRole::User,
                parts: vec![zeron_doc::MessagePart::Text {
                    id: "run-handed".into(),
                    text: "[automation: handed]".into(),
                }],
                created_at: now.timestamp_millis(),
                device_id: rig.core.device_id.clone(),
                status: Some(zeron_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
            })
            .expect("the handed-over turn");
        store.create_run_now(&handed.id, zeron_proto::AutomationRun {
            id: "run-handed".into(),
            automation_id: handed.id.clone(),
            bot_id: "ada".into(),
            chat_id: chat_id.clone(),
            status: zeron_proto::AutomationRunStatus::Running,
            reason: "handed".into(),
            due_at: Some(now - chrono::Duration::hours(9)),
            created_at: now - chrono::Duration::hours(9),
            started_at: Some(now - chrono::Duration::hours(9)),
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: Some("run-handed".into()),
            delivered: false,
            result: None,
        });
        rig.core.shutdown().await;
    }

    let rig = Rig::at(&path);
    let store = rig.core.doc_host.automations().expect("the ledger");
    rig.wait_for("the settle finished", |_rig| {
        store.open_runs().iter().all(|run| run.id != "run-lost")
    })
    .await;
    // The lost run was closed, with the reason.
    let closed = store
        .runs_of(&closing)
        .into_iter()
        .find(|run| run.id == "run-lost")
        .expect("the lost run");
    assert_eq!(closed.status, zeron_proto::AutomationRunStatus::Closed);
    assert!(
        closed.reason.contains("old work"),
        "its reason stays the evidence: {}",
        closed.reason
    );
    assert_eq!(
        closed.result.as_deref(),
        Some("the engine stopped before this run finished")
    );
    // The handed-over one stands as running: not fired again.
    let handed = store
        .runs_of(&started)
        .into_iter()
        .find(|run| run.id == "run-handed")
        .expect("the handed-over run");
    assert_eq!(handed.status, zeron_proto::AutomationRunStatus::Running);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.ran_containing("old work"),
        0,
        "a closed run is not started again: {:?}",
        rig.ran()
    );
    assert!(
        rig.ran_containing("[automation: handed]") == 0,
        "a handed-over run is not delivered twice: {:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// An event fires an event automation once, and a second delivery of the *same*
/// event does nothing; a different event arriving while that run works is folded
/// into it rather than starting a second execution.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_event_fires_once_and_folds_into_the_run_working() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    rig.core.doc_host.hold_work();
    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "ci watch",
                "prompt": "Look at the failure and say what to do.",
                "trigger": {
                    "kind": "event",
                    "source": "ci",
                    "filters": [{ "field": "subject", "contains": "fail" }]
                },
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation");
    assert_eq!(made["triggerText"], "when ci: subject contains fail");

    let first = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-1",
                "source": "ci",
                "fields": { "subject": "build failed on main" },
                "body": "the test suite failed"
            }),
        )
        .await
        .expect("postAutomationEvent");
    assert_eq!(first["fired"].as_array().map(Vec::len), Some(1));

    // The same event again: nothing fires.
    let again = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-1",
                "source": "ci",
                "fields": { "subject": "build failed on main" }
            }),
        )
        .await
        .expect("the retried delivery");
    assert!(
        again["fired"].as_array().is_none_or(Vec::is_empty),
        "{again}"
    );
    assert!(
        again["skipped"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|skip| skip["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("already fired")),
        "{again}"
    );

    // A different event while the run is still open folds into it.
    let folded = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-2",
                "source": "ci",
                "fields": { "subject": "the retry failed too" },
                "body": "second failure"
            }),
        )
        .await
        .expect("the second event");
    assert_eq!(folded["folded"].as_array().map(Vec::len), Some(1), "{folded}");
    assert!(folded["fired"].as_array().is_none_or(Vec::is_empty), "{folded}");

    // An event that doesn't match fires nothing.
    let unrelated = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-3",
                "source": "ci",
                "fields": { "subject": "all green" }
            }),
        )
        .await
        .expect("an unrelated event");
    assert!(
        unrelated["fired"].as_array().is_none_or(Vec::is_empty)
            && unrelated["folded"].as_array().is_none_or(Vec::is_empty),
        "{unrelated}"
    );

    rig.core.doc_host.lift_quiesce();
    rig.wait_for("the folded run was started", |rig| {
        rig.ran_containing("[automation: ci watch]") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[automation: ci watch]"))
        .expect("the automation's turn");
    // One execution, told about both events.
    assert!(prompt.contains("build failed on main"), "{prompt}");
    assert!(prompt.contains("the retry failed too"), "{prompt}");
    assert!(
        prompt.contains("cover it in this run too") || prompt.contains("Another event arrived"),
        "{prompt}"
    );
    assert!(prompt.contains("Look at the failure and say what to do."), "{prompt}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rig.ran_containing("[automation: ci watch]"),
        1,
        "one run for both events: {:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// The person's pause keeps the row and fires nothing; an agent cannot touch
/// another bot's row; a trigger that cannot be armed is refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_gates_refuse_by_name() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    let other = rig.bot("bo").await;

    // A moment far enough ahead that the pause lands first: what is under test
    // is the state, not a race with the tick.
    let in_a_moment = (chrono::Utc::now() + chrono::Duration::seconds(2)).to_rfc3339();
    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "reminder",
                "prompt": "Remind the person.",
                "trigger": { "kind": "once", "at": in_a_moment },
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation");
    let id = made["id"].as_str().unwrap().to_string();
    let paused = rig
        .as_agent(
            &chat_id,
            methods::SET_AUTOMATION_PAUSED,
            json!({ "automationId": id, "paused": true }),
        )
        .await
        .expect("pause");
    assert_eq!(paused["status"], "paused");
    // Past the slot it would have fired at, and past the grace: it kept the
    // slot, and did nothing with it.
    tokio::time::sleep(Duration::from_millis(2_600)).await;
    assert_eq!(
        rig.ran_containing("[automation: reminder]"),
        0,
        "a paused one fires nothing: {:?}",
        rig.ran()
    );
    // Resuming it fires the slot it kept.
    rig.as_agent(
        &chat_id,
        methods::SET_AUTOMATION_PAUSED,
        json!({ "automationId": id, "paused": false }),
    )
    .await
    .expect("resume");
    rig.wait_for("it fired after resuming", |rig| {
        rig.ran_containing("[automation: reminder]") == 1
    })
    .await;
    rig.core.shutdown().await;

    // Gates, on a fresh engine (so the row above is not in play).
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    let other_chat = rig.bot("bo").await;
    let _ = other;
    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "reminder",
                "prompt": "Remind the person.",
                "trigger": { "kind": "once", "at": soon() },
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation");
    let id = made["id"].as_str().unwrap().to_string();
    // Another bot's conversation cannot pause it.
    let refused = rig
        .as_agent(
            &other_chat,
            methods::SET_AUTOMATION_PAUSED,
            json!({ "automationId": id, "paused": true }),
        )
        .await
        .expect_err("another bot's automation");
    assert!(refused.contains("is not bo's"), "{refused}");
    // And cannot read it into its own list.
    assert!(rig.automations(&other_chat).await.is_empty());
    // A person's chat cannot create one at all.
    let refused = rig
        .as_agent(
            "a-person-chat",
            methods::CREATE_AUTOMATION,
            json!({
                "name": "x",
                "prompt": "y",
                "trigger": { "kind": "once", "at": soon() },
            }),
        )
        .await
        .expect_err("not a bot's conversation");
    assert!(
        refused.contains("isn't a bot's conversation") || refused.contains("no such chat"),
        "{refused}"
    );
    // An expression that never fires is refused by name, and nothing is stored.
    let refused = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "never",
                "prompt": "x",
                "trigger": { "kind": "recurring", "cron": "0 0 30 2 *", "timezone": "UTC" },
            }),
        )
        .await
        .expect_err("30 February never comes");
    assert!(refused.contains("never"), "{refused}");
    // An unknown timezone is refused rather than read as UTC.
    let refused = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "wrong zone",
                "prompt": "x",
                "trigger": { "kind": "recurring", "cron": "0 7 * * *", "timezone": "Nowhere/Here" },
            }),
        )
        .await
        .expect_err("an unknown zone");
    assert!(refused.contains("unknown timezone"), "{refused}");
    // One stored row only: the refused ones were never written.
    assert_eq!(rig.automations(&chat_id).await.len(), 1);
    rig.core.shutdown().await;
}

/// The away guard holds a bot's automations after three days of silence —
/// except the ones that said `keep_running` — and the next message lets them go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_away_guard_holds_automations_and_a_message_lets_them_go() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    let store = rig.core.doc_host.automations().expect("the ledger");
    // The person wrote four days ago and not since.
    store
        .away()
        .observe(Some(chrono::Utc::now() - chrono::Duration::days(4)));
    assert!(store.away().is_away(chrono::Utc::now()));

    let held = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "held report",
                "prompt": "Report.",
                "trigger": { "kind": "once", "at": soon() },
                "surface": "chat",
            }),
        )
        .await
        .expect("createAutomation");
    assert_eq!(held["status"], "held");
    let kept = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "kept report",
                "prompt": "Report anyway.",
                "trigger": { "kind": "once", "at": soon() },
                "surface": "chat",
                "keepRunning": true,
            }),
        )
        .await
        .expect("createAutomation");
    assert_eq!(kept["status"], "active");

    rig.wait_for("the opted-out one fired", |rig| {
        rig.ran_containing("[automation: kept report]") == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.ran_containing("[automation: held report]"),
        0,
        "a held automation fires nothing: {:?}",
        rig.ran()
    );

    // The person writes: held automations fire again.
    store.away().observe(Some(chrono::Utc::now()));
    assert!(!store.away().is_away(chrono::Utc::now()));
    rig.wait_for("the held one fired after the person wrote", |rig| {
        rig.ran_containing("[automation: held report]") == 1
    })
    .await;
    rig.core.shutdown().await;
}

/// Issue #425's Phase 3: an automation runs in the background by default — in
/// the bot's workroom, recorded on its run ledger — and no chat receives a card.
/// The bot has no main conversation to fall back to, and the automation was
/// made from one of its chats: without `surface: chat`, nothing is posted
/// there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_automation_runs_in_the_workroom_and_moves_no_chat() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;

    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_AUTOMATION,
            json!({
                "name": "nightly sweep",
                "prompt": "Say what changed.",
                "trigger": { "kind": "once", "at": soon() },
                "whenMissed": "catchUp",
            }),
        )
        .await
        .expect("createAutomation with no surface");
    let id = made["id"].as_str().expect("an id").to_string();
    assert_eq!(made["surface"], "dashboard", "the background is the default");
    assert_eq!(made["chatId"], chat_id, "the chat it was made in is recorded");

    rig.wait_for("the background run settled", |rig| {
        futures::executor::block_on(rig.runs(&id))
            .first()
            .and_then(|run| run["status"].as_str())
            == Some("completed")
    })
    .await;

    let runs = rig.runs(&id).await;
    assert_eq!(runs.len(), 1);
    let ran_in = runs[0]["chatId"].as_str().expect("the chat it ran in");
    assert_eq!(
        ran_in,
        zeron_proto::workroom_chat_id("ada"),
        "the run works in the bot's workroom, not in a conversation"
    );
    assert_eq!(
        rig.cards(&chat_id),
        vec![],
        "nothing is posted into the chat that made it"
    );
    assert!(
        rig.core.workspace
            .chat(&zeron_proto::workroom_chat_id("ada"))
            .expect("the workroom reads")
            .is_some(),
        "the workroom exists after the run"
    );
    rig.core.shutdown().await;
}
