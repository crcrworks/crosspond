//! Commitments end to end: a bot writes an obligation from its own
//! conversation, the engine keeps it in a durable ledger, the watchdog wakes
//! the owner with one `[owed]` turn when a check comes due, a close survives a
//! restart, and nothing wakes a bot that already has live work on it (issue #63,
//! ADR 0018).
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the turn
//! queue and the commitment watchdog) over the in-memory IPC transport, with a
//! scripted harness that records every prompt it runs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;
use tempfile::TempDir;

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::commitments::Timing as CommitmentTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, Session, SessionStatus,
    SteeringMode,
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
            kind: Default::default(),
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
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("commitment".into()),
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
        if let Some(commitments) = core.doc_host.commitments() {
            commitments.set_timing(CommitmentTiming {
                tick: Duration::from_millis(50),
                max_sleep: Duration::from_millis(200),
                // Long enough that one wake covers the whole test: a second
                // `[owed]` could only come from a duplicate.
                recheck: Duration::from_secs(60),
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
                    "timed out waiting: {what}\nprompts: {:?}\ncommitments: {:?}",
                    self.ran(),
                    self.core
                        .doc_host
                        .commitments()
                        .map(|store| store.all())
                        .unwrap_or_default()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// What a bot's own conversation owes (the agent's read, pinned to it).
    async fn commitments(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .as_agent(chat_id, methods::LIST_COMMITMENTS, json!({}))
            .await
            .expect("listCommitments");
        listed["commitments"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn store(&self) -> zeron_engine::commitments::CommitmentStore {
        self.core
            .doc_host
            .commitments()
            .expect("the commitment ledger is wired")
    }

    /// The merged session rows the supervisors read.
    fn sessions(&self) -> Vec<Session> {
        self.core
            .workspace
            .merged_sessions(&self.core.sessions.watch_sessions())
    }

    /// A session row for `chat`, as a run in flight publishes one. A row of
    /// another device survives the merge (this engine's own live watch is
    /// authoritative for itself), which is how a linked activity elsewhere is
    /// read.
    fn record_session(&self, chat: &str, device: &str, status: SessionStatus) {
        let now = chrono::Utc::now();
        self.core.workspace.record_session(&Session {
            chat_id: chat.into(),
            device_id: device.to_string(),
            status,
            started_at: Some(now),
            updated_at: now,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
            terminal_activity: None,
            last_completed_turn: None,
            last_turn_outcome: None,
        });
    }
}

fn soon() -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339()
}

/// The whole loop: a bot writes an obligation, a restart keeps it, the watchdog
/// wakes the owner exactly once, the close is on disk for the next boot, and
/// nothing wakes it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commitment_survives_restarts_and_is_woken_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, id);
    {
        let rig = Rig::at(&path);
        chat_id = rig.bot("ada").await;
        let made = rig
            .as_agent(
                &chat_id,
                methods::CREATE_COMMITMENT,
                json!({
                    "title": "send the quarterly numbers",
                    "description": "the finance thread's reply, forwarded in the report",
                    "checkAt": soon(),
                    "refs": [{ "kind": "external", "source": "mail", "reference": "invoice-42" }],
                }),
            )
            .await
            .expect("createCommitment as the bot");
        id = made["id"].as_str().expect("an id").to_string();
        assert_eq!(made["botId"], "ada", "the engine pinned the bot to the caller");
        assert_eq!(made["status"], "pending");
        assert_eq!(made["open"], true);
        assert_eq!(made["sourceChatId"], chat_id, "raised from this conversation");
        assert_eq!(made["refsText"], "mail invoice-42");

        // It is due, and the watchdog wakes the owner with one labelled turn.
        rig.wait_for("the watchdog woke the bot", |rig| {
            rig.ran_containing("[owed]") == 1
        })
        .await;
        let prompt = rig
            .ran()
            .into_iter()
            .find(|prompt| prompt.contains("[owed]"))
            .expect("the owed turn");
        assert!(
            prompt.contains("send the quarterly numbers"),
            "the wake carries the obligation: {prompt}"
        );
        assert!(prompt.contains("Depends on: mail invoice-42"), "{prompt}");
        assert!(prompt.contains("resolution"), "{prompt}");
        rig.wait_for("the wake was recorded", |rig| {
            rig.store()
                .get(&id)
                .is_some_and(|row| row.wake.count == 1 && row.wake.last_wake_at.is_some())
        })
        .await;
        // Exactly once: the recorded wake moved the check out, so no second
        // turn is raised in this window.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(rig.ran_containing("[owed]"), 1, "{:?}", rig.ran());
        assert_eq!(rig.store().get(&id).expect("the row").wake.count, 1);
        rig.core.shutdown().await;
    }

    // The same profile again: the obligation, and the fact it was woken once,
    // are both still there — and nothing wakes it again.
    {
        let rig = Rig::at(&path);
        let row = rig.store().get(&id).expect("the commitment survived the restart");
        assert_eq!(row.bot_id, "ada");
        assert_eq!(row.title, "send the quarterly numbers");
        assert_eq!(row.wake.count, 1);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(
            rig.ran_containing("[owed]"),
            0,
            "a recorded wake is not repeated at boot: {:?}",
            rig.ran()
        );

        // The owner closes it, with a disposition the engine keeps.
        let closed = rig
            .as_agent(
                &chat_id,
                methods::CLOSE_COMMITMENT,
                json!({
                    "commitmentId": id,
                    "resolution": "done",
                    "note": "sent in this morning's report",
                }),
            )
            .await
            .expect("closeCommitment");
        assert_eq!(closed["status"], "done");
        assert_eq!(closed["open"], false);
        assert_eq!(closed["closing"]["resolution"], "done");
        assert_eq!(closed["closing"]["note"], "sent in this morning's report");
        assert!(rig.commitments(&chat_id).await.is_empty(), "nothing owed now");
        // A second close does not rewrite how it ended.
        let again = rig
            .as_agent(
                &chat_id,
                methods::CLOSE_COMMITMENT,
                json!({ "commitmentId": id, "resolution": "cancelled" }),
            )
            .await
            .expect_err("a closed commitment is not closed twice");
        assert!(again.contains("already closed"), "{again}");
        rig.core.shutdown().await;
    }

    // And once more: the close is on disk, the row still says how it ended, and
    // the watchdog has nothing to raise.
    let rig = Rig::at(&path);
    let row = rig.store().get(&id).expect("the closed commitment survived");
    assert_eq!(
        row.status,
        zeron_proto::commitment::CommitmentStatus::Done
    );
    assert_eq!(
        row.closing.as_ref().expect("a close record").resolution,
        zeron_proto::commitment::CommitmentResolution::Done
    );
    assert!(rig.store().open_all().is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.ran_containing("[owed]"), 0, "{:?}", rig.ran());
    rig.core.shutdown().await;
}

/// Somebody is already on it: a chat the obligation depends on has live work, so
/// the watchdog waits. When that work ends, the same obligation is raised.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_wake_while_a_linked_owner_activity_is_live() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    let chat_id = rig.bot("ada").await;
    let work_chat = "work-chat";
    let work_device = "other-device";
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": work_chat,
            "deviceId": work_device,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    rig.record_session(work_chat, work_device, SessionStatus::Working);
    // The registry row has to be readable by the watchdog before the row is
    // written, or its first tick would see no live work.
    rig.wait_for("the live work is visible", |rig| {
        rig.sessions()
            .iter()
            .any(|row| row.chat_id == work_chat && row.status == SessionStatus::Working)
    })
    .await;

    let made = rig
        .as_agent(
            &chat_id,
            methods::CREATE_COMMITMENT,
            json!({
                "title": "the failing migration",
                "description": "fix it, or say what blocks it",
                "checkAt": soon(),
                "refs": [{ "kind": "chat", "chatId": work_chat }],
            }),
        )
        .await
        .expect("createCommitment");
    let id = made["id"].as_str().unwrap().to_string();

    // Its work is live: no wake, tick after tick.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        rig.ran_containing("[owed]"),
        0,
        "live linked work is somebody already closing it: {:?}",
        rig.ran()
    );
    assert_eq!(rig.store().get(&id).expect("the row").wake.count, 0);

    // The work ended, and the obligation is still owed: now it is raised.
    rig.record_session(work_chat, work_device, SessionStatus::Idle);
    rig.wait_for("the watchdog woke the bot once its work ended", |rig| {
        rig.ran_containing("[owed]") == 1
    })
    .await;
    assert_eq!(rig.store().get(&id).expect("the row").wake.count, 1);
    rig.core.shutdown().await;
}

/// A bot's ledger is its own: another bot reads nothing of it and cannot close
/// it, and a commitment without a check time gets a sane default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_cannot_read_or_close_another_bots_commitment() {
    let rig = Rig::new(tempfile::tempdir().unwrap());
    rig.core.doc_host.hold_work();
    let ada_chat = rig.bot("ada").await;
    let bea_chat = rig.bot("bea").await;
    let made = rig
        .as_agent(
            &ada_chat,
            methods::CREATE_COMMITMENT,
            json!({ "title": "the vendor's reply" }),
        )
        .await
        .expect("createCommitment");
    let id = made["id"].as_str().unwrap().to_string();
    // No `checkAt`: the ledger's own default, not an instant nag.
    let check_at = chrono::DateTime::parse_from_rfc3339(
        made["checkAt"].as_str().expect("a check time"),
    )
    .unwrap()
    .with_timezone(&chrono::Utc);
    assert!(
        check_at > chrono::Utc::now() + chrono::Duration::minutes(1),
        "a fresh obligation is not due at once: {check_at}"
    );

    // Bea sees none of Ada's obligations.
    assert!(rig.commitments(&bea_chat).await.is_empty());
    let mine = rig.commitments(&ada_chat).await;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["id"], id);

    // ...and cannot close it by naming its id.
    let refused = rig
        .as_agent(
            &bea_chat,
            methods::CLOSE_COMMITMENT,
            json!({ "commitmentId": id, "resolution": "cancelled" }),
        )
        .await
        .expect_err("another bot's commitment is refused");
    assert!(refused.contains("is not bea's"), "{refused}");
    let still_open = rig.store().get(&id).expect("the row");
    assert!(still_open.is_open());

    // The app's own read (no agent chat) sees it, which is the boundary a
    // sidepane will use.
    let all = rig
        .rpc(methods::LIST_COMMITMENTS, json!({ "includeClosed": true }))
        .await
        .expect("listCommitments as the app");
    assert_eq!(all["commitments"].as_array().unwrap().len(), 1);
    assert_eq!(all["commitments"][0]["botId"], "ada");
    rig.core.shutdown().await;
}
