//! Reply expectations end to end (issue #79, ADR 0025): a bot asks another a
//! question and its own conversation is the scope that reads the wait, an
//! unanswered one is raised with exactly one `[owed]` turn per window, nothing
//! is raised while either conversation is working, an answer closes the wait it
//! names before it is delivered, a decline closes it and tells the asker, and a
//! question that can never be delivered closes its own wait.
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the turn
//! queue and the reply-expectation watchdog) over the in-memory IPC transport,
//! with a scripted harness that records every prompt it runs.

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
use zeron_engine::bot_turns::{NewTurn, ReplyTo, Timing as TurnTiming};
use zeron_engine::reply_expectations::Timing as ExpectationTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::reply_expectation::{ReplyExpectation, ReplyExpectationStatus, ReplyResolution};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, Session, SessionStatus,
    SteeringMode, TurnLabel,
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
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("reply-expectation".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    _dir: TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
        }));
        let core = EngineCore::assemble(
            dir.path(),
            Arc::new(registry),
            HarnessId::Mock,
            None,
        )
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
        if let Some(expectations) = core.doc_host.reply_expectations() {
            expectations.set_timing(ExpectationTiming {
                tick: Duration::from_millis(50),
                max_sleep: Duration::from_millis(200),
                // Long enough that one wake covers a test: a second `[owed]`
                // could only come from a duplicate.
                recheck: Duration::from_secs(60),
            });
        }
        Self {
            core,
            prompts,
            _dir: dir,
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
        self.chat(&chat_id).await;
        chat_id
    }

    async fn chat(&self, chat_id: &str) -> String {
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
            .rename_chat(chat_id, "Chat")
            .expect("pre-title");
        chat_id.to_string()
    }

    /// Ada asks Pond something that expects an answer, from Ada's own
    /// conversation (the only place a bot writes from).
    async fn ask(&self, ada_chat: &str) -> ReplyExpectation {
        let sent = self
            .as_agent(
                ada_chat,
                methods::MESSAGE_BOT,
                json!({
                    "bot": "pond",
                    "text": "is the parser fix in?",
                    "expectsReply": true,
                }),
            )
            .await
            .expect("messageBot expecting a reply");
        let id = sent["expectationId"]
            .as_str()
            .expect("the question opened a wait")
            .to_string();
        self.store().get(&id).expect("the wait is on the ledger")
    }

    fn store(&self) -> zeron_engine::reply_expectations::ReplyExpectationStore {
        self.core
            .doc_host
            .reply_expectations()
            .expect("the reply-expectation ledger is wired")
    }

    /// What a bot's own conversation is waiting on (the agent's read, pinned to
    /// it by the engine).
    async fn waits(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .as_agent(chat_id, methods::LIST_REPLY_EXPECTATIONS, json!({}))
            .await
            .expect("listReplyExpectations");
        listed["expectations"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    /// The transcript a chat holds, as the client reads it.
    fn entries(&self, chat_id: &str) -> Vec<zeron_doc::SessionMessageEntry> {
        self.core
            .doc_host
            .open(chat_id)
            .expect("open chat")
            .doc()
            .read_entries()
            .unwrap_or_default()
    }

    /// Whether a run is in flight in `chat_id`, by the watchdog's own reading.
    fn chat_working(&self, chat_id: &str) -> bool {
        self.sessions().iter().any(|row| {
            row.chat_id == chat_id && matches!(row.activity_status(), SessionStatus::Working)
        })
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran()
            .iter()
            .filter(|prompt| prompt.contains(needle))
            .count()
    }

    /// The turns whose label is `label`: what the bot was *woken with*. The
    /// identity prompt lists every label's meaning, so searching the whole
    /// prompt would count every turn.
    fn woken_with(&self, label: &str) -> Vec<String> {
        self.ran()
            .into_iter()
            .filter(|prompt| label_of(prompt).starts_with(label))
            .collect()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting: {what}\nprompts: {:?}\nexpectations: {:?}",
                    self.ran(),
                    self.store().all()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A session row for `chat`, as a run in flight publishes one elsewhere: a
    /// row of another device survives the merge (this engine's own live watch
    /// is authoritative for itself), which is how linked activity is read.
    fn record_session(&self, chat: &str, status: SessionStatus) {
        let now = chrono::Utc::now();
        self.core.workspace.record_session(&Session {
            chat_id: chat.into(),
            device_id: "other-device".into(),
            actor_bot_id: None,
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

    /// The merged session rows the supervisors read.
    fn sessions(&self) -> Vec<Session> {
        self.core
            .workspace
            .merged_sessions(&self.core.sessions.watch_sessions())
    }
}

/// The label a turn was woken with: the first line after the quote rule the
/// prompt closes with (`---`), where every turn's label sits.
fn label_of(prompt: &str) -> &str {
    prompt
        .rsplit_once("\n---\n\n")
        .map(|(_, turn)| turn)
        .unwrap_or(prompt)
        .lines()
        .next()
        .unwrap_or("")
}

/// A due check an instant ago: what the watchdog sees when a wait has gone
/// quiet (the ledger's own check would be thirty minutes out).
fn due() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now() - chrono::Duration::seconds(1)
}

/// The read is scoped by the *conversation*, not the bot: an agent reads the
/// waits its own chat holds, whatever chat id it names, and a chat that is not
/// a bot's own conversation reads none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_own_conversation_reads_the_waits_it_holds() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    let pond = rig.bot("pond", "Pond").await;
    let row = rig.ask(&ada).await;

    // The engine pinned the asking side to the caller's conversation, and the
    // bot id is not a chat id: the row is found by the chat.
    assert_ne!(row.sender_bot_id, row.sender_chat_id);
    assert_eq!(row.sender_chat_id, ada);

    let mine = rig.waits(&ada).await;
    assert_eq!(mine.len(), 1, "the asker's own wait: {mine:?}");
    assert_eq!(mine[0]["id"], row.id);
    assert_eq!(mine[0]["status"], "pending");
    assert_eq!(mine[0]["senderChatId"], ada);

    // Pond owes an answer, but nothing is waiting on Pond: the list is what a
    // conversation is *waiting on*, not what is waiting on it.
    assert!(rig.waits(&pond).await.is_empty());

    // A chat the bot spawned is not its own conversation, and neither is a
    // person's chat: no identity, refused by name.
    let worker = rig.chat("ada-worker").await;
    let refused = rig
        .as_agent(&worker, methods::LIST_REPLY_EXPECTATIONS, json!({}))
        .await
        .expect_err("a child thread holds no waits of its own");
    assert!(refused.contains("isn't a bot's conversation"), "{refused}");

    // The app reads every row, open or closed.
    let all = rig
        .rpc(methods::LIST_REPLY_EXPECTATIONS, json!({ "includeClosed": true }))
        .await
        .expect("the app reads the ledger");
    assert_eq!(all["expectations"].as_array().map(Vec::len), Some(1));

    // And the question reached the recipient as one turn that says how to
    // close it.
    rig.wait_for("the question ran in Pond's conversation", |rig| {
        rig.ran_containing("[reply requested:") > 0
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[reply requested:"))
        .expect("the question's turn");
    assert!(prompt.contains("is the parser fix in?"), "{prompt}");
    assert!(prompt.contains(&row.id), "{prompt}");
    assert!(prompt.contains("Silence is not a decline"), "{prompt}");

    rig.core.shutdown().await;
}

/// An unanswered question is raised once a window: one `[owed]` turn, its wake
/// counted, the check moved out, and no second turn in the same window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_question_is_owed_once_a_window() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let row = rig.ask(&ada).await;
    // Let the question be delivered first, so the wake is the only turn owed.
    rig.wait_for("the question ran", |rig| rig.ran_containing("[reply requested:") > 0)
        .await;
    assert!(
        rig.woken_with("[owed]").is_empty(),
        "not before its check: {:?}",
        rig.ran()
    );

    rig.store().defer_until(&row.id, due());
    rig.wait_for("the watchdog woke the asker", |rig| {
        rig.woken_with("[owed]").len() == 1
    })
    .await;

    let woken = rig.store().get(&row.id).expect("the row");
    assert_eq!(woken.status, ReplyExpectationStatus::Pending, "still owed");
    assert_eq!(woken.wake.count, 1);
    assert!(woken.wake.last_wake_at.is_some());
    assert!(
        woken.wake.last_wake_turn_id.is_some(),
        "the turn it raised is named"
    );
    assert!(
        woken.check_at > chrono::Utc::now() + chrono::Duration::seconds(30),
        "the check moved out by the recheck window: {}",
        woken.check_at
    );
    let prompt = rig
        .woken_with("[owed]")
        .into_iter()
        .next()
        .expect("the owed turn");
    assert!(prompt.contains("waiting for Pond's answer"), "{prompt}");
    assert!(prompt.contains("This is wake 1 for this wait"), "{prompt}");

    // One per window: the recorded wake and the moved check raise no second.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(rig.woken_with("[owed]").len(), 1, "{:?}", rig.ran());
    assert_eq!(rig.store().get(&row.id).expect("the row").wake.count, 1);

    rig.core.shutdown().await;
}

/// Somebody is already on it: while either conversation is working, the wait is
/// not raised. When that work ends, the same wait is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_owed_while_either_conversation_is_working() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let row = rig.ask(&ada).await;
    rig.wait_for("the question ran", |rig| rig.ran_containing("[reply requested:") > 0)
        .await;

    rig.record_session(&ada, SessionStatus::Working);
    // Readable by the watchdog before the row comes due, or the first look
    // would see no live work.
    rig.wait_for("the live work is visible", |rig| {
        rig.sessions()
            .iter()
            .any(|row| row.chat_id == ada && row.status == SessionStatus::Working)
    })
    .await;
    rig.store().defer_until(&row.id, due());
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        rig.woken_with("[owed]").is_empty(),
        "live work is somebody already on it: {:?}",
        rig.ran()
    );
    assert_eq!(rig.store().get(&row.id).expect("the row").wake.count, 0);

    // The work ended, and the question is still owed: now it is raised.
    rig.record_session(&ada, SessionStatus::Idle);
    rig.wait_for("the watchdog woke the asker once its work ended", |rig| {
        rig.woken_with("[owed]").len() == 1
    })
    .await;
    rig.core.shutdown().await;
}

/// An answer settles its wait *before* it is delivered: a reply that names a
/// wait that isn't there fails with nothing sent, one that names a real wait
/// closes it exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_closes_the_wait_it_names_before_it_is_delivered() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    let pond = rig.bot("pond", "Pond").await;
    let row = rig.ask(&ada).await;
    rig.wait_for("the question ran", |rig| rig.ran_containing("[reply requested:") > 0)
        .await;
    let turns = rig.core.doc_host.bot_turns().expect("the turn queue");
    let queued: Vec<String> = turns.pending().into_iter().map(|turn| turn.id).collect();

    let refused = rig
        .as_agent(
            &pond,
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "yes, in since this morning",
                "reply": true,
                "expectationId": "reply-expectation-nope",
            }),
        )
        .await
        .expect_err("a reply naming no wait is refused");
    assert!(refused.contains("no such reply expectation"), "{refused}");
    let after: Vec<String> = turns.pending().into_iter().map(|turn| turn.id).collect();
    assert!(
        after.iter().all(|id| queued.contains(id)),
        "nothing was queued for a reply that closed nothing: {after:?} vs {queued:?}"
    );
    assert_eq!(
        rig.store().get(&row.id).expect("the row").status,
        ReplyExpectationStatus::Pending,
        "and the wait is untouched"
    );

    // A whole id, and it closes the wait with the answer's turn.
    let answered = rig
        .as_agent(
            &pond,
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "yes, in since this morning",
                "reply": true,
                "expectationId": row.id,
            }),
        )
        .await
        .expect("messageBot as the answer");
    assert_eq!(answered["expectationClosed"], row.id.as_str());
    assert_eq!(answered["alreadyClosed"], false);
    let closed = rig.store().get(&row.id).expect("the row");
    assert_eq!(closed.status, ReplyExpectationStatus::Answered);
    let closing = closed.closing.as_ref().expect("a close record");
    assert_eq!(closing.resolution, ReplyResolution::Answered);
    assert_eq!(
        closing.reply_turn_id.as_deref(),
        answered["turnId"].as_str(),
        "the answer's turn is the correlation"
    );

    // The same answer twice settles nothing more, and says so.
    let again = rig
        .as_agent(
            &pond,
            methods::MESSAGE_BOT,
            json!({
                "bot": "ada",
                "text": "yes, in since this morning",
                "reply": true,
                "expectationId": row.id,
            }),
        )
        .await
        .expect("a duplicate answer still delivers");
    assert_eq!(again["alreadyClosed"], true);

    rig.core.shutdown().await;
}

/// A bot that will not answer says so, and the asking bot is told in its own
/// conversation — once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decline_closes_the_wait_and_tells_the_asking_bot() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    let pond = rig.bot("pond", "Pond").await;
    let row = rig.ask(&ada).await;

    let declined = rig
        .as_agent(
            &pond,
            methods::DECLINE_REPLY,
            json!({ "expectationId": row.id, "reason": "the parser is Ada's to fix" }),
        )
        .await
        .expect("declineReply");
    assert_eq!(declined["expectation"]["status"], "declined");
    assert_eq!(declined["expectation"]["closing"]["resolution"], "declined");
    assert_eq!(declined["senderTold"], true);

    rig.wait_for("the asking bot was told", |rig| {
        rig.woken_with("[declined by Pond]").len() == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[declined by Pond]"))
        .expect("the declined turn");
    assert!(
        prompt.contains("the parser is Ada's to fix"),
        "the reason rides the turn: {prompt}"
    );

    // Closed is closed: the second decline rewrites nothing and tells nobody.
    let again = rig
        .as_agent(
            &pond,
            methods::DECLINE_REPLY,
            json!({ "expectationId": row.id, "reason": "still no" }),
        )
        .await
        .expect("a second decline is not an error");
    assert_eq!(again["alreadyClosed"], true);
    assert_eq!(again["senderTold"], false);
    assert_eq!(
        rig.store()
            .get(&row.id)
            .expect("the row")
            .closing
            .and_then(|closing| closing.note),
        Some("the parser is Ada's to fix".to_string()),
        "the first disposition stands"
    );

    // A declined wait is not owed, whatever the clock says.
    rig.store().defer_until(&row.id, due());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(rig.woken_with("[owed]").is_empty(), "{:?}", rig.ran());

    rig.core.shutdown().await;
}

/// A question that can never be asked has no answer coming: the queue gives up
/// on the turn and closes its own wait as undeliverable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_can_never_be_delivered_closes_its_own_wait() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    rig.bot("pond", "Pond").await;
    let store = rig.store();
    let turns = rig.core.doc_host.bot_turns().expect("the turn queue");
    // A recipient chat this engine does not have: the queue's hand-over finds
    // nothing to deliver to, and says so on the ledger.
    let id = store.next_id();
    let turn = turns.enqueue(NewTurn {
        bot_id: "pond".into(),
        chat_id: "pond-chat-that-never-existed".into(),
        label: TurnLabel::Message {
            from: "Ada".into(),
        },
        body: "is the parser fix in?".into(),
        reply_to: Some(ReplyTo {
            bot_id: "ada".into(),
            chat_id: ada.clone(),
        }),
        expectation_id: Some(id.clone()),
    });
    store
        .create_with_id(
            id.clone(),
            zeron_engine::reply_expectations::NewExpectation {
                sender_bot_id: "ada".into(),
                sender_chat_id: ada.clone(),
                recipient_bot_id: "pond".into(),
                recipient_chat_id: "pond-chat-that-never-existed".into(),
                message_turn_id: turn.id.clone(),
                subject: "is the parser fix in?".into(),
            },
            chrono::Utc::now(),
        )
        .expect("the wait is written");

    rig.wait_for("the queue closed the wait it could not deliver", |rig| {
        rig.store()
            .get(&id)
            .is_some_and(|row| row.status == ReplyExpectationStatus::Undeliverable)
    })
    .await;
    let closed = rig.store().get(&id).expect("the row");
    let closing = closed.closing.as_ref().expect("a close record");
    assert_eq!(closing.resolution, ReplyResolution::Undeliverable);
    assert!(
        closing
            .note
            .as_deref()
            .is_some_and(|note| note.contains("conversation is gone")),
        "{closing:?}"
    );
    // Nobody is owed a wake for a question nobody was asked.
    rig.store().defer_until(&id, due());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(rig.woken_with("[owed]").is_empty(), "{:?}", rig.ran());

    rig.core.shutdown().await;
}

/// A wait asked in a collaboration is raised in the thread (issue #159, ADR
/// 0036): the `[owed]` turn goes to the shared chat, where the answer will
/// arrive and where `collaboration_say` is offered. Raising it in the asker's
/// own conversation would copy the thread's words out of the shared transcript
/// — the one thing the thread exists to prevent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_wait_is_raised_in_the_thread() {
    let rig = Rig::new();
    let ada = rig.bot("ada", "Ada").await;
    rig.bot("bo", "Bo").await;

    // Ada opens a collaboration from its own conversation and invites Bo.
    let started = rig
        .as_agent(
            &ada,
            methods::START_COLLABORATION,
            json!({
                "title": "Fix the pond parser",
                "brief": "the fuzz target is red; find the failing input",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("the host opens a collaboration");
    let collab_chat = started["chatId"].as_str().unwrap().to_string();

    // Bo reads the invitation, then asks Ada a question in the thread.
    rig.wait_for("the invitation ran", |rig| {
        rig.ran_containing("[invitation from Ada]") > 0
    })
    .await;
    rig.wait_for("the invitation's turn ended", |rig| {
        !rig.chat_working(&collab_chat)
    })
    .await;
    let asked = rig
        .rpc(
            methods::COLLABORATION_SAY,
            json!({
                "fromChatId": collab_chat,
                "fromBotId": "bo",
                "to": "Ada",
                "text": "which seed should I reproduce against?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a member asks a question in the thread");
    let id = asked["expectationId"]
        .as_str()
        .expect("the question opened a wait")
        .to_string();
    // The wait is the thread's: it names the chat that holds the exchange.
    assert_eq!(
        rig.store().get(&id).expect("the wait is on the ledger").sender_chat_id,
        collab_chat
    );

    // Ada is woken with the wait, answers nothing, and its turn ends.
    rig.wait_for("Ada's turn carries the wait", |rig| {
        rig.ran_containing(&format!("[reply requested: {id}]")) > 0
    })
    .await;
    rig.wait_for("Ada's turn ended", |rig| {
        !rig.chat_working(&collab_chat)
    })
    .await;

    // The window passes: the wait comes due.
    rig.store().defer_until(&id, due());
    let raised = format!("Reply expectation {id}: waiting for");
    rig.wait_for("the thread wait is raised", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains(&raised))
    })
    .await;
    let owed = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains(&raised))
        .expect("the wake");
    // It ran in the room — the light room prompt, not the bot's own
    // conversation — carrying the room's question and its own answer path.
    assert!(
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("You are Bo") && prompt.contains("This is a room conversation")),
        "Bo's room session uses the room profile: {:?}",
        rig.ran()
    );
    assert!(
        collab_chat == rig.core.workspace.chat(&collab_chat).unwrap().unwrap().id
            && rig
                .core
                .workspace
                .chat(&collab_chat)
                .unwrap()
                .unwrap()
                .is_active_participant("bo")
    );
    assert!(
        owed.contains("which seed should I reproduce against?"),
        "the wake carries the room's question: {owed}"
    );
    assert!(
        owed.contains("`room_say`") && owed.contains("`wake_participant`"),
        "the wake names the room's own answer path: {owed}"
    );

    // The `[owed]` turn was queued in the thread itself...
    rig.wait_for("the owed turn landed in the thread", |rig| {
        rig.entries(&collab_chat).iter().any(|entry| {
            entry.parts.iter().any(|part| matches!(
                part,
                zeron_doc::MessagePart::Text { text, .. }
                    if text.starts_with(&format!("[owed]\n\nReply expectation {id}"))
            ))
        })
    })
    .await;
    // ...and nothing of the thread was raised in the asker's own conversation.
    assert!(
        !rig.ran().iter().any(|prompt| prompt.contains(&raised)
            && prompt.contains("This is your own conversation")),
        "{:?}",
        rig.ran()
    );

    rig.core.shutdown().await;
}
