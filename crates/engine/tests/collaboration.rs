//! Collaboration threads, end to end (issue #159): a host bot opens a shared
//! transcript, invites another bot into it, they address each other turn by
//! turn — each run speaking with its own identity — an invited bot declines,
//! the turn breaker pauses a thread that ran long, and the host closes it.
//!
//! These run against a real `EngineCore` over the in-memory IPC transport with
//! a scripted harness that records the prompt of every run it is asked for, so
//! "whose identity did this run speak with" is read from the prompt the engine
//! actually built, not from a flag the test set.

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
use zeron_proto::{AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode};
use zeron_rpc::methods;

struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
    /// Every run's request whole, so a test can read what the engine built
    /// (binding, folder) and not only the prompt (issue #159: the run must be
    /// the speaker's, not the shared chat's).
    requests: Arc<Mutex<Vec<RunRequest>>>,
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
        self.requests.lock().unwrap().push(request.clone());
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "noted".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("collaboration".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

/// [`Recorder`], except a run whose prompt carries the marker stops there until
/// the test lets it go: the chat is mid-turn, and stays so.
struct Held {
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
    release: Arc<tokio::sync::Semaphore>,
    marker: String,
}

#[async_trait]
impl Harness for Held {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }

    fn display_name(&self) -> &str {
        "Mock"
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
        self.requests.lock().unwrap().push(request.clone());
        if request.prompt.contains(&self.marker) {
            // `forget` rather than drop: the permit is spent, so a second held
            // run waits for its own.
            self.release
                .acquire()
                .await
                .expect("the gate is never closed")
                .forget();
        }
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "noted".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("collaboration".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<RunRequest>>>,
    /// A run whose prompt carries the marker waits for a permit (see
    /// [`Rig::new_held`]): a test that needs a chat mid-turn holds it there.
    release: Option<Arc<tokio::sync::Semaphore>>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let requests: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            prompts: prompts.clone(),
            requests: requests.clone(),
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
        Self { core, prompts, requests, release: None }
    }

    /// A rig whose runs are held while they are the test's to hold: a prompt
    /// containing `marker` is recorded and then waits for [`Self::let_go`], so
    /// the chat stays mid-turn — the state a host is in when it is inside the
    /// thread it closes (issue #185).
    fn new_held(dir: &std::path::Path, marker: &str) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let requests: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
        let release: Arc<tokio::sync::Semaphore> = Arc::new(tokio::sync::Semaphore::new(0));
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Held {
            prompts: prompts.clone(),
            requests: requests.clone(),
            release: release.clone(),
            marker: marker.to_string(),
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
        Self { core, prompts, requests, release: Some(release) }
    }

    /// Let the held run finish.
    fn let_go(&self) {
        self.release.as_ref().expect("a held rig").add_permits(1);
    }

    async fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    /// The same wrapping `crates/engine/src/sessions.rs` builds for a run's
    /// tools, so the agent guard is exercised rather than bypassed.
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
        self.bot_bound(
            id,
            name,
            json!({ "harness": "mock", "model": "mock-1", "reasoning": "high" }),
        )
        .await
    }

    /// The same, with a binding of its own: a test that says whose binding a
    /// run used has to give the two bots different ones first.
    async fn bot_bound(&self, id: &str, name: &str, backend: serde_json::Value) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": name,
                "backend": backend,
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

    fn ran_requests(&self) -> Vec<RunRequest> {
        self.requests.lock().unwrap().clone()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting: {what}");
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
}

/// The whole of issue #159 in one run: open, invite, two addressed turns with
/// the right identity on each side, a decline, the breaker firing, a person's
/// message taking over, and the host closing the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_bot_invites_another_bot_into_a_shared_thread_and_they_work_there() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let cy_chat = rig.bot("cy", "Cy").await;

    // Ada opens the thread and invites Bo: an act of its own conversation, and
    // the chat it makes is that conversation's child.
    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Fix the pond parser",
                "brief": "the fuzz target is red; find the failing input and fix it",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("the host opens a collaboration from its own conversation");
    let collaboration_id = started["id"].as_str().unwrap().to_string();
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    let row = started["collaboration"].clone();
    assert_eq!(row["hostBotId"], "ada");
    assert_eq!(row["members"][0]["botId"], "ada");
    assert_eq!(row["members"][0]["status"], "member");
    assert_eq!(row["members"][1]["botId"], "bo");
    assert_eq!(row["members"][1]["status"], "invited");
    assert_eq!(row["turnBudget"], 12);
    // The shared thread is a chat of Ada's conversation, on its device, marked
    // as a collaboration so the person's thread list says what it is.
    let chat = rig.core.workspace.chat(&collab_chat).unwrap().unwrap();
    assert_eq!(chat.parent_chat_id.as_deref(), Some(ada_chat.as_str()));
    assert_eq!(chat.bot_id.as_deref(), Some("ada"));
    assert_eq!(chat.child_kind, Some(zeron_proto::ChildKind::Collaboration));
    assert_eq!(chat.device_id, rig.core.device_id);

    // Bo is woken in the shared chat, not in its own: the invitation names Ada
    // and the prompt is the collaboration's, with Bo's own identity.
    rig.wait_for("the invitation reached Bo", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[invitation from Ada]"))
    })
    .await;
    let invitation = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[invitation from Ada]"))
        .expect("the invitation ran");
    assert!(
        invitation.starts_with("You are Bo, a Crosspond bot."),
        "the invited bot runs as itself: {invitation}"
    );
    assert!(
        invitation.contains("## Collaboration thread") && invitation.contains("Fix the pond parser"),
        "the run knows the thread it was invited into: {invitation}"
    );
    // Issue #470: the thread's rules say what a thread is for — several bots,
    // or the person following along — not a one-bot job, which is a chat of
    // that bot's (`message_bot`).
    assert!(
        invitation.contains("shared surface for what genuinely involves more than")
            && invitation.contains("Handing a job to one bot is not this"),
        "the run is told what the thread is for: {invitation}"
    );
    assert!(invitation.contains("Host: Ada"), "{invitation}");
    assert!(
        !invitation.contains("You are Ada"),
        "the shared chat's host must not become the guest's identity: {invitation}"
    );
    // Nothing was copied into Bo's own conversation.
    assert!(!rig.ran().iter().any(|prompt| prompt.contains("[invitation from Ada]")
        && prompt.starts_with("You are Ada")));
    let _invitation_entry = rig
        .entries(&collab_chat)
        .into_iter()
        .find(|entry| {
            matches!(&entry.parts[0], zeron_doc::MessagePart::Text { text, .. }
                if text.starts_with("[invitation from Ada]"))
        })
        .expect("the invitation is in the shared transcript");
    // Reading the invitation does not join Bo: its first sent turn will. The
    // chat speaks as Bo meanwhile, because the turn is Bo's to decide.
    let store = rig.core.doc_host.collaborations().expect("ledger wired");
    let row = store.get(&collaboration_id).unwrap();
    assert_eq!(row.members[1].status, zeron_proto::collaboration::MemberStatus::Invited);
    assert!(row.members[1].joined_at.is_none());
    assert_eq!(row.speaker_bot_id.as_deref(), Some("bo"));
    // Its turn is stamped with the member whose words they are (issue #159):
    // the shared chat's own bot is the host, which would misattribute it.
    rig.wait_for("Bo's answer is stamped as Bo's in the shared transcript", |rig| {
        rig.entries(&collab_chat).iter().any(|entry| {
            entry.role == zeron_doc::MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some("bo")
        })
    })
    .await;

    // Bo answers Ada, addressing Ada in the shared thread.
    let said = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "Ada", "text": "the failing input is an empty operator stack" }),
        )
        .await
        .expect("a member addresses another in the shared chat");
    assert_eq!(said["botId"], "ada");
    // Speaking joined Bo to the thread.
    let joined = store.get(&collaboration_id).unwrap();
    assert_eq!(
        joined.members[1].status,
        zeron_proto::collaboration::MemberStatus::Member
    );
    assert!(joined.members[1].joined_at.is_some());
    rig.wait_for("Bo's turn reached Ada", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[collaboration from Bo]"))
    })
    .await;
    let answered = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[collaboration from Bo]"))
        .unwrap();
    assert!(
        answered.starts_with("You are Ada, a Crosspond bot."),
        "identity follows the bot whose turn it is: {answered}"
    );
    assert!(
        answered.contains("Host: Ada (you)"),
        "the host reads itself as host in the shared thread: {answered}"
    );
    assert!(
        answered.contains("the failing input is an empty operator stack"),
        "the addressed turn carries the sender's words: {answered}"
    );
    // Ada's answer is stamped as Ada's: two speakers, one chat.
    rig.wait_for("Ada's answer is stamped as Ada's in the shared transcript", |rig| {
        rig.entries(&collab_chat).iter().any(|entry| {
            entry.role == zeron_doc::MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some("ada")
        })
    })
    .await;
    // And in the transcript it is Bo's speech, labelled with who asked.
    let turn_entry = rig
        .entries(&collab_chat)
        .into_iter()
        .find(|entry| {
            matches!(&entry.parts[0], zeron_doc::MessagePart::Text { text, .. }
                if text.starts_with("[collaboration from Bo]"))
        })
        .expect("the addressed turn is in the shared transcript");
    assert!(matches!(
        &turn_entry.parts[0],
        zeron_doc::MessagePart::Text { text, .. }
            if text.contains("the failing input is an empty operator stack")
    ));
    // Exactly one bot was woken by it, and nobody else in the thread.
    assert_eq!(
        rig.ran()
            .iter()
            .filter(|prompt| prompt.contains("[collaboration from Bo]"))
            .count(),
        1
    );

    // Ada replies in the same thread, and Bo is the one woken.
    rig.as_agent(
        &collab_chat,
        methods::COLLABORATION_SAY,
        json!({ "to": "bo", "text": "fix the stack pop and run the fuzz target again" }),
    )
    .await
    .expect("the host addresses the guest");
    rig.wait_for("Ada's turn reached Bo", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[collaboration from Ada]")
                && prompt.contains("fix the stack pop and run the fuzz target again")
        })
    })
    .await;
    let second = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[collaboration from Ada]"))
        .unwrap();
    assert!(second.starts_with("You are Bo, a Crosspond bot."), "{second}");
    assert!(second.contains("Host: Ada"), "{second}");
    assert!(!second.contains("Host: Ada (you)"), "{second}");

    // The turn budget: eleven bot turns in (the two addressed turns above, plus
    // nine counted here), one more is allowed and lands at the budget; the
    // next is refused, the thread pauses, and the host is told once in its own
    // conversation.
    for _ in 0..9 {
        store.record_bot_turn(&collaboration_id);
    }
    rig.as_agent(
        &collab_chat,
        methods::COLLABORATION_SAY,
        json!({ "to": "ada", "text": "one more before the budget" }),
    )
    .await
    .expect("a turn at the budget is still allowed");
    rig.wait_for("the budget turn ran and Ada holds the thread", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("one more before the budget"))
    })
    .await;
    let refused = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "bo", "text": "past the budget" }),
        )
        .await
        .expect_err("a turn past the budget is refused");
    assert!(refused.contains("paused"), "the refusal says the thread paused: {refused}");
    rig.wait_for("the host was told the thread paused", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[collaboration over budget: Fix the pond parser]")
                && prompt.starts_with("You are Ada")
        })
    })
    .await;
    let paused = store.get(&collaboration_id).unwrap();
    assert!(paused.paused);
    assert_eq!(paused.bot_turns, 12);
    // A second refused turn does not tell the host again.
    let refused_again = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "bo", "text": "still past the budget" }),
        )
        .await
        .expect_err("a paused thread refuses every turn");
    assert!(refused_again.contains("paused"), "{refused_again}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.ran()
            .iter()
            .filter(|prompt| {
                prompt.contains("[collaboration over budget: Fix the pond parser]")
            })
            .count(),
        1,
        "one pause, one notice"
    );

    // The person writes in the thread, addressing Bo: Bo takes the turn and the
    // breaker's count starts over.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": collab_chat, "text": "@Bo the fuzz target is still red — take a look" }),
    )
    .await
    .expect("the person writes in the shared thread");
    rig.wait_for("the person's message reached Bo", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("@Bo the fuzz target is still red") && prompt.starts_with("You are Bo")
        })
    })
    .await;
    let resumed = store.get(&collaboration_id).unwrap();
    assert!(!resumed.paused, "the person's message lets the thread listen again");
    assert_eq!(resumed.bot_turns, 0);
    assert_eq!(resumed.speaker_bot_id.as_deref(), Some("bo"));

    // A second collaboration, to decline: Cy is invited, says no, and Ada reads
    // the decline as a turn.
    let second_start = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Audit the release notes",
                "brief": "read them against the changelog",
                "members": [{ "bot": "cy" }],
            }),
        )
        .await
        .expect("the host opens a second thread");
    let second_id = second_start["id"].as_str().unwrap().to_string();
    let second_chat = second_start["chatId"].as_str().unwrap().to_string();
    rig.wait_for("the second invitation reached Cy", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[invitation from Ada]")
            && prompt.contains("Audit the release notes"))
    })
    .await;
    let declined = rig
        .as_agent(
            &second_chat,
            methods::DECLINE_COLLABORATION,
            json!({ "reason": "the changelog is not mine to audit" }),
        )
        .await
        .expect("an invited member declines");
    assert_eq!(declined["collaboration"]["members"][1]["status"], "declined");
    rig.wait_for("Cy's decline reached Ada", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[invite declined by Cy]")
                && prompt.contains("the changelog is not mine to audit")
        })
    })
    .await;
    let declined_row = store.get(&second_id).unwrap();
    assert_eq!(
        declined_row.members[1].status,
        zeron_proto::collaboration::MemberStatus::Declined
    );
    // The declined member is not addressable any more.
    let addressed_to_declined = rig
        .as_agent(
            &second_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "Cy", "text": "sure?" }),
        )
        .await
        .expect_err("a declined member cannot be addressed");
    assert!(addressed_to_declined.contains("no member"), "{addressed_to_declined}");

    // A turn that never reached the transcript (an interrupted or lost run) is
    // still the speaking member's: the note the host writes for it is an
    // assistant entry, and it carries the same `speakerBotId` as the run's own
    // entries, so a shared thread never shows an unattributed card while the
    // ledger says whose turn it was (issue #184).
    let speaking = store
        .get(&second_id)
        .and_then(|row| row.speaker_bot_id.clone())
        .expect("the open thread says whose turn it is");
    rig.core
        .doc_host
        .note_turn_failure(&second_chat, "lost-turn", "Run interrupted by engine restart")
        .expect("a failure note is written");
    let note = rig
        .entries(&second_chat)
        .into_iter()
        .find(|entry| entry.id == "lost-turn-interrupted")
        .expect("the failure note is in the shared transcript");
    assert_eq!(note.role, zeron_doc::MessageRole::Assistant);
    assert_eq!(
        note.speaker_bot_id.as_deref(),
        Some(speaking.as_str()),
        "the note speaks as the member whose turn was lost"
    );

    // Ada closed it, as its host; the chat is archived and the ledger keeps who
    // was in it.
    let closed = rig
        .as_agent(&second_chat, methods::CLOSE_COLLABORATION, json!({}))
        .await
        .expect("the host closes its thread");
    assert_eq!(closed["collaboration"]["status"], "closed");
    assert!(closed["collaboration"]["closedAt"].is_string());
    let archived = rig.core.workspace.chat(&second_chat).unwrap().unwrap();
    assert!(archived.archived, "a closed thread's chat is archived");
    let after_close = rig
        .as_agent(
            &second_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "cy", "text": "too late" }),
        )
        .await
        .expect_err("a closed thread refuses turns");
    assert!(after_close.contains("closed"), "{after_close}");

    // The thread's work never leaked into the bot that only declined it, and
    // identity followed the bot in every run: nobody else's words came with
    // somebody else's name.
    assert!(!rig.ran().iter().any(|prompt| {
        prompt.starts_with("You are Cy") && prompt.contains("Fix the pond parser")
    }));
    let _ = (bo_chat, cy_chat);
    rig.core.shutdown().await;
}

/// ADR 0027 inside a collaboration (issue #159, acceptance 4): a member asks a
/// question with an addressed turn, the wait becomes a durable row, the
/// addressee's own run says how to answer it, and answering closes it there.
/// Nothing is mailed into either bot's conversation — that crossing is what a
/// collaboration exists to avoid.
///
/// The same run proves BLOCKING 1 of the review: the guest's run is built from
/// its own binding and its own home, not from the shared chat's row (which
/// holds the host's).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_asked_in_a_collaboration_is_answered_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    // Bo's binding and Ada's differ on purpose: which one a guest run used is
    // then readable from the request the harness was handed.
    let _bo_chat = rig
        .bot_bound(
            "bo",
            "Bo",
            json!({ "harness": "mock", "model": "mock-1", "reasoning": "minimal" }),
        )
        .await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Find the failing input",
                "brief": "the fuzz target is red; find the input that breaks it and say why",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("the host opens a collaboration");
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    rig.wait_for("the invitation reached Bo", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[invitation from Ada]"))
    })
    .await;

    // Bo's turn answers and asks in one addressed turn: the question travels as
    // the thread's own wait, not as mail to Ada's conversation.
    let asked = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({
                "to": "Ada",
                "text": "which seed should I reproduce against?",
                "expectsReply": true,
            }),
        )
        .await
        .expect("a member asks a question in the thread");
    let expectation_id = asked["expectationId"]
        .as_str()
        .expect("the wait got an id")
        .to_string();
    assert!(asked["expectationClosed"].is_null(), "{asked}");

    // Ada's run is woken by the addressed turn and told how to answer it: in
    // the thread, naming the same wait.
    rig.wait_for("Ada's turn carries the wait", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains(&format!("[reply requested: {expectation_id}]")))
    })
    .await;
    let asked_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains(&format!("[reply requested: {expectation_id}]")))
        .expect("Ada was woken with the wait");
    assert!(asked_prompt.starts_with("You are Ada, a Crosspond bot."), "{asked_prompt}");
    assert!(
        asked_prompt.contains("`collaboration_say`") && asked_prompt.contains("`reply: true`"),
        "the thread's own path answers a question asked in it: {asked_prompt}"
    );

    // The guest's run is the guest: its binding, its folder, its instructions.
    let requests = rig.ran_requests();
    let bo_request = requests
        .iter()
        .find(|request| request.prompt.starts_with("You are Bo, a Crosspond bot."))
        .expect("Bo ran in the thread");
    assert_eq!(
        bo_request.reasoning,
        Some(ReasoningLevel::Minimal),
        "the guest runs on its own binding, not the host's high effort"
    );
    assert_eq!(
        bo_request.cwd,
        dir.path().join("bots").join("bo"),
        "the guest works in its own home, not the host's folder"
    );
    assert!(
        bo_request.prompt.contains("This is a collaboration thread"),
        "a member is not told it started the thread: {}",
        bo_request.prompt
    );
    assert!(
        !bo_request.prompt.contains("Send your final reply"),
        "the guest has no reply to hand back: {}",
        bo_request.prompt
    );

    // The wait is a row, and the member whose turn it is reads its own waits in
    // the shared chat — one bot cannot inventory another's.
    let listed = rig
        .as_agent(&collab_chat, methods::LIST_REPLY_EXPECTATIONS, json!({}))
        .await
        .expect("the asking member reads the thread's waits");
    let rows = listed["expectations"].as_array().cloned().unwrap_or_default();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], expectation_id.as_str());
    assert_eq!(rows[0]["senderBotId"], "bo");
    assert_eq!(rows[0]["recipientBotId"], "ada");

    // Ada answers in the thread: the reply closes that one wait, and Bo is
    // woken with the answer as an addressed turn.
    let answered = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({
                "to": "Bo",
                "text": "seed 41: an empty operator stack",
                "reply": true,
                "expectationId": expectation_id,
            }),
        )
        .await
        .expect("a member answers in the thread");
    assert_eq!(answered["expectationClosed"], expectation_id.as_str());
    assert_eq!(answered["alreadyClosed"], false);
    let store = rig.core.doc_host.reply_expectations().expect("ledger wired");
    let row = store.get(&expectation_id).expect("the row is durable");
    assert_eq!(
        row.status,
        zeron_proto::reply_expectation::ReplyExpectationStatus::Answered
    );
    rig.wait_for("Bo heard Ada's answer", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[collaboration from Ada]") && prompt.contains("seed 41"))
    })
    .await;

    // A reply with no wait behind it is not silently accepted: an expectation
    // id from another pair is refused whole.
    let stranger = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({
                "to": "Ada",
                "text": "answering nothing",
                "reply": true,
                "expectationId": "reply-expectation-nope",
            }),
        )
        .await
        .expect_err("a reply must close a real wait");
    assert!(stranger.to_lowercase().contains("no such"), "{stranger}");

    rig.core.shutdown().await;
}

/// Issue #185: a collaboration has four duties — create, invite, integrate,
/// close (ADR 0036) — and only the last had machinery. Closing archived the
/// thread and stopped there: the synthesis was written *inside* the thread,
/// which the person does not read, and nothing woke the host's own
/// conversation, where they are. This pins the two halves of the fix:
///
/// - a close hands the host's own conversation the outcome: how it ended, why,
///   where the record is, and the thread's last words;
/// - and it does so even when the host was *inside* the thread at close time —
///   the run that closes a thread is still speaking, so its synthesis is not
///   written yet. The report waits for that turn's end and carries the
///   finished words, instead of the half that existed at the tool call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_hands_the_outcome_to_the_hosts_own_conversation() {
    let dir = tempfile::tempdir().unwrap();
    // The person's message names Ada, and carries the marker the rig holds a
    // run on: it wakes Ada *in the thread* and keeps it there.
    let rig = Rig::new_held(dir.path(), "hold-the-thread");
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Fix the pond parser",
                "brief": "the fuzz target is red; find the failing input and fix it",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("the host opens a collaboration");
    let collaboration_id = started["id"].as_str().unwrap().to_string();
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    // The invitation is the only thing Bo's turn does; the thread is then
    // Ada's to answer in.
    rig.wait_for("the invitation ran", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[invitation from Ada]"))
    })
    .await;

    // The person writes in the shared thread and names the host: Ada takes that
    // turn, and the rig holds it there — Ada is inside the thread.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": collab_chat, "text": "@Ada hold-the-thread: the notes need you too" }),
    )
    .await
    .expect("the person writes in the shared thread");
    rig.wait_for("the host is mid-turn in its own thread", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("hold-the-thread") && prompt.starts_with("You are Ada"))
    })
    .await;
    assert!(
        rig.core.sessions.turn_in_flight(&collab_chat),
        "the host is inside the thread, and that is the state the close must survive"
    );
    assert!(
        !rig.ran().iter().any(|prompt| prompt.contains("[collaboration closed: Fix the pond parser]")),
        "nothing woke Ada's own conversation while the close had not happened"
    );

    // Ada closes the thread, from inside it, saying why. The outcome cannot go
    // yet: the run that closes a thread has not said how it ended.
    let closed = rig
        .as_agent(
            &collab_chat,
            methods::CLOSE_COLLABORATION,
            json!({ "reason": "Bo fixed the parser and the fuzz target is green" }),
        )
        .await
        .expect("the host closes its own thread");
    assert_eq!(closed["collaboration"]["status"], "closed");
    assert_eq!(closed["collaboration"]["closedBy"], "ada");
    assert_eq!(
        closed["collaboration"]["closeReason"],
        "Bo fixed the parser and the fuzz target is green"
    );
    assert_eq!(
        closed["hostTold"], false,
        "the report waits for the turn that is still speaking in the thread"
    );
    let store = rig.core.doc_host.collaborations().expect("ledger wired");
    assert!(!store.get(&collaboration_id).unwrap().host_told);
    assert!(rig.core.workspace.chat(&collab_chat).unwrap().unwrap().archived);

    // The turn ends: now the thread's last words are written, and the host's
    // own conversation is woken with them.
    rig.let_go();
    rig.wait_for("the close reached Ada's own conversation", |rig| {
        rig.ran().iter().any(|prompt| prompt.contains("[collaboration closed: Fix the pond parser]"))
    })
    .await;
    let report = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[collaboration closed: Fix the pond parser]"))
        .expect("the close woke the host's conversation");
    assert!(
        report.starts_with("You are Ada, a Crosspond bot."),
        "the report is Ada's, in Ada's own conversation: {report}"
    );
    assert!(
        report.contains("[collaboration closed: Fix the pond parser]"),
        "the label names the thread: {report}"
    );
    assert!(
        report.contains("Why: Bo fixed the parser and the fuzz target is green"),
        "the closer's reason travels with it: {report}"
    );
    assert!(
        report.contains(&collab_chat),
        "the report says where the record is: {report}"
    );
    assert!(
        report.contains("noted"),
        "the thread's last words — the synthesis — travel with it: {report}"
    );
    assert!(
        store.get(&collaboration_id).unwrap().host_told,
        "one closing, one report"
    );

    // And once: a second turn end in a closed thread does not report again.
    let before = rig
        .ran()
        .iter()
        .filter(|prompt| prompt.contains("[collaboration closed: Fix the pond parser]"))
        .count();
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": ada_chat, "text": "thanks" }),
    )
    .await
    .expect("the person answers in Ada's conversation");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.ran()
            .iter()
            .filter(|prompt| prompt.contains("[collaboration closed: Fix the pond parser]"))
            .count(),
        before,
        "one closing, one report"
    );

    rig.core.shutdown().await;
}

/// Issue #303: a thread opened `passthrough` is a pure delegation — its
/// outcome *is* the person's answer, so the close posts the closer's last words
/// into the host's own conversation, attributed to the thread, and no host turn
/// runs to re-tell them. The person can still answer, which does wake the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passthrough_close_is_the_answer_and_runs_no_host_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new_held(dir.path(), "hold-the-thread");
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    // An unknown mode is refused rather than defaulted: a silent fall back to
    // `input` would give the host the relay turn it meant to remove, and a
    // silent `passthrough` would lose a turn it asked for.
    let refused = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "which mode is this?",
                "members": [{ "bot": "bo" }],
                "outcomeMode": "relay",
            }),
        )
        .await
        .expect_err("an unknown outcome mode is not a mode");
    let refused = refused.to_string();
    assert!(
        refused.contains("`outcomeMode` is `input` or `passthrough`"),
        "{refused}"
    );
    assert_eq!(
        rig.rpc(methods::LIST_COLLABORATIONS, json!({}))
            .await
            .expect("the host lists its threads")["collaborations"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "a refused open leaves no thread behind"
    );

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Can settings register a project?",
                "brief": "answer from the settings rules; the person wants the answer itself",
                "members": [{ "bot": "bo" }],
                "outcomeMode": "passthrough",
            }),
        )
        .await
        .expect("the host opens a passthrough collaboration");
    assert_eq!(
        started["collaboration"]["outcomeMode"], "passthrough",
        "the declaration sits on the row, where a restart still reads it"
    );
    let collaboration_id = started["id"].as_str().unwrap().to_string();
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    rig.wait_for("the invitation ran", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[invitation from Ada]"))
    })
    .await;

    // The person asks the host, in the thread, to settle it — and the rig holds
    // that turn: the close happens while the words it will carry are still
    // being written, the case ADR 0036's deferral exists for.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": collab_chat, "text": "@Ada hold-the-thread: settle it and close" }),
    )
    .await
    .expect("the person writes in the shared thread");
    rig.wait_for("the host is mid-turn in its thread", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("hold-the-thread") && prompt.starts_with("You are Ada"))
    })
    .await;
    let closed = rig
        .as_agent(
            &collab_chat,
            methods::CLOSE_COLLABORATION,
            json!({ "reason": "answered: registration is person-only by design" }),
        )
        .await
        .expect("the host closes its own thread");
    assert_eq!(closed["collaboration"]["status"], "closed");
    assert_eq!(
        closed["hostTold"], false,
        "the outcome waits for the turn that is still speaking in the thread"
    );
    assert!(
        !rig.entries(&ada_chat)
            .iter()
            .any(|entry| words(entry).contains("The collaboration with")),
        "nothing was posted before the closing turn had spoken"
    );

    rig.let_go();
    rig.wait_for("the outcome landed in Ada's own conversation", |rig| {
        rig.entries(&ada_chat)
            .iter()
            .any(|entry| words(entry).contains("The collaboration with Bo closed."))
    })
    .await;
    let posted = rig
        .entries(&ada_chat)
        .into_iter()
        .find(|entry| words(entry).contains("The collaboration with Bo closed."))
        .expect("the outcome is in Ada's conversation");
    assert_eq!(
        posted.id,
        format!("collab-outcome-{collaboration_id}"),
        "one closing, one message, recognisable by id"
    );
    assert_eq!(posted.role, zeron_doc::MessageRole::Assistant);
    assert_eq!(posted.status, Some(zeron_doc::MessageStatus::Complete));
    assert!(
        posted.speaker_bot_id.is_none(),
        "in the host's own conversation the entry names no bot, exactly as its runs write"
    );
    let text = words(&posted);
    assert!(
        text.contains("Ada:\n> noted"),
        "the closer's last words are quoted, attributed: {text}"
    );
    assert!(
        text.contains("Why: answered: registration is person-only by design"),
        "the reason travels with the outcome: {text}"
    );
    assert!(
        text.contains(&collab_chat),
        "the person is told which thread it came from: {text}"
    );
    let store = rig.core.doc_host.collaborations().expect("ledger wired");
    assert!(
        store.get(&collaboration_id).unwrap().host_told,
        "the close is settled: no wake is owed"
    );
    assert!(
        !rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[collaboration closed: Can settings register a project?]")),
        "a passthrough close spends no host turn re-telling it"
    );

    // The person can still answer — and that does wake the host, as any
    // message in its own conversation does.
    rig.rpc(
        methods::QUEUE_MESSAGE,
        json!({ "chatId": ada_chat, "text": "so who can create a project?" }),
    )
    .await
    .expect("the person answers in Ada's conversation");
    rig.wait_for("the person's answer wakes the host", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.starts_with("You are Ada") && prompt.contains("so who can create a project?")
        })
    })
    .await;

    // And once: the host was told, so no later turn end posts a second one.
    assert_eq!(
        rig.entries(&ada_chat)
            .iter()
            .filter(|entry| entry.id.starts_with("collab-outcome-"))
            .count(),
        1,
        "one closing, one message"
    );

    rig.core.shutdown().await;
}

/// Issue #303: a passthrough thread that ends without an outcome — a declined
/// invitation, or the person putting the thread away — wakes the host to say
/// so. Silence is not an acceptable end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passthrough_thread_that_dies_without_an_outcome_wakes_its_host() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Audit the release notes",
                "members": [{ "bot": "bo" }],
                "outcomeMode": "passthrough",
            }),
        )
        .await
        .expect("the host opens a passthrough collaboration");
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    rig.wait_for("the invitation ran", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[invitation from Ada]"))
    })
    .await;

    // An invited member declining is an ending the person is owed too: the host
    // is woken with it, even though the thread was opened `passthrough`.
    rig.as_agent(
        &collab_chat,
        methods::DECLINE_COLLABORATION,
        json!({ "reason": "the changelog is not mine to audit" }),
    )
    .await
    .expect("an invited member declines");
    rig.wait_for("the decline reached the host", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[invite declined by Bo]")
                && prompt.contains("the changelog is not mine to audit")
        })
    })
    .await;
    assert!(
        !rig.entries(&ada_chat)
            .iter()
            .any(|entry| entry.id.starts_with("collab-outcome-")),
        "a decline is not an outcome to quote"
    );

    // The person puts the thread away: the host is woken to say how it ended.
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": collab_chat, "archived": true }),
    )
    .await
    .expect("the person archives the thread");
    rig.wait_for("the ending reached the host", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.starts_with("You are Ada")
                && prompt.contains("[collaboration closed: Audit the release notes]")
        })
    })
    .await;
    assert!(
        !rig.entries(&ada_chat)
            .iter()
            .any(|entry| entry.id.starts_with("collab-outcome-")),
        "a thread with no outcome to pass through wakes the host instead of posting"
    );

    rig.core.shutdown().await;
}

/// The words an entry actually carries.
fn words(entry: &zeron_doc::SessionMessageEntry) -> String {
    entry
        .parts
        .iter()
        .filter_map(|part| match part {
            zeron_doc::MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Issue #254: a member's utterance is its own turn's final text — the one
/// assistant entry the run writes, named by `speakerBotId` — and
/// `collaboration_say` is only the hand-off. A research-and-report turn
/// therefore leaves exactly one bubble carrying what it found, and the turn
/// that wakes the next member carries no words of its own: no second bubble
/// and no meta-narration, which is what a live collaboration showed when the
/// tool call *was* the report (`text`) and the bot closed with "報告しました".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_is_one_utterance_and_the_hand_off_carries_no_words() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let _bo_chat = rig.bot("bo", "Bo").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Find the failing input",
                "brief": "the fuzz target is red; find the input that breaks it and report it",
                "members": [{ "bot": "bo" }],
            }),
        )
        .await
        .expect("the host opens a collaboration");
    let collab_chat = started["chatId"].as_str().unwrap().to_string();

    // The guest's own turn: what it says is its final text, stamped with the
    // speaker (ADR 0036 decision 2).
    rig.wait_for("the guest's utterance is in the shared transcript", |rig| {
        rig.entries(&collab_chat).iter().any(|entry| {
            entry.role == zeron_doc::MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some("bo")
                && !words(entry).trim().is_empty()
        })
    })
    .await;
    // What Bo said, the one bubble it gets for the turn (issue #254).
    fn spoken(entry: &zeron_doc::SessionMessageEntry, who: &str) -> bool {
        entry.role == zeron_doc::MessageRole::Assistant
            && entry.speaker_bot_id.as_deref() == Some(who)
            && !words(entry).trim().is_empty()
    }
    let bo_spoke = |rig: &Rig| {
        rig.entries(&collab_chat)
            .iter()
            .filter(|entry| spoken(entry, "bo"))
            .count()
    };
    let before = bo_spoke(&rig);
    assert_eq!(before, 1, "the report is one utterance");

    // It hands the turn back with nothing to say in the call itself.
    let handed = rig
        .as_agent(
            &collab_chat,
            methods::COLLABORATION_SAY,
            json!({ "to": "Ada" }),
        )
        .await
        .expect("a hand-off needs no text");
    assert_eq!(handed["botId"], "ada");
    assert!(handed["turnId"].is_string(), "{handed}");

    // The member it names is woken by the label alone — nothing more is put in
    // its turn — and its prompt says how to read that: the sender's words are
    // its own turn just above in the thread.
    rig.wait_for("the hand-off reached Ada", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("[collaboration from Bo]"))
    })
    .await;
    let woke = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[collaboration from Bo]"))
        .expect("Ada's turn ran");
    assert!(woke.starts_with("You are Ada, a Crosspond bot."), "{woke}");
    // The thread's earlier turns travel with the run (the resume context), the
    // guest's own final text among them; what is added for this turn is the
    // label alone.
    let turn = woke
        .rsplit("</conversation>\n\n")
        .next()
        .expect("the turn's own words");
    assert_eq!(
        turn.trim(),
        "[collaboration from Bo]",
        "the hand-off carries no words of its own: {turn:?}"
    );
    assert!(
        woke.contains("\"text\":\"noted\""),
        "the sender's own turn is the context the hand-off wakes: {woke}"
    );
    assert!(
        woke.contains("no words under it is a hand-off"),
        "the run is told how to read a hand-off: {woke}"
    );

    // In the transcript the hand-off is the label and nothing under it, and the
    // hand-off did not run a turn of its own: the only speech is still the
    // member's own utterance.
    let entries = rig.entries(&collab_chat);
    let addressed: Vec<&zeron_doc::SessionMessageEntry> = entries
        .iter()
        .filter(|entry| words(entry).starts_with("[collaboration from Bo]"))
        .collect();
    assert_eq!(addressed.len(), 1, "one addressed turn");
    assert_eq!(
        words(addressed[0]).trim(),
        "[collaboration from Bo]",
        "nothing under the label: {:?}",
        words(addressed[0])
    );
    assert_eq!(
        entries
            .iter()
            .filter(|entry| spoken(entry, "bo"))
            .count(),
        before,
        "the hand-off writes no second bubble in its sender's name"
    );
    // One utterance per turn that ran, each in the name of the member that
    // said it: Bo's report, then Ada's answer.
    let utterances: Vec<&zeron_doc::SessionMessageEntry> = entries
        .iter()
        .filter(|entry| {
            entry.role == zeron_doc::MessageRole::Assistant && !words(entry).trim().is_empty()
        })
        .collect();
    assert_eq!(utterances.len(), 2, "two turns, two utterances: {utterances:?}");
    assert!(
        utterances
            .iter()
            .all(|entry| entry.speaker_bot_id.is_some()),
        "every utterance in a shared thread names its speaker"
    );
    assert_eq!(
        utterances
            .iter()
            .map(|entry| entry.speaker_bot_id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        vec!["bo", "ada"],
        "in the order they took the turn"
    );
    assert!(words(utterances[0]).contains("noted"), "the report is the member's own final text");

    // `text` is still there for the case that needs it: a short addressed note
    // travels with the hand-off, as one more thing that member reads.
    rig.as_agent(
        &collab_chat,
        methods::COLLABORATION_SAY,
        json!({ "to": "bo", "text": "fixed: an empty operator stack" }),
    )
    .await
    .expect("a short addressed note still travels");
    rig.wait_for("the note reached Bo", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[collaboration from Ada]")
                && prompt.contains("an empty operator stack")
        })
    })
    .await;

    rig.core.shutdown().await;
}

/// Issue #470: a collaboration thread keeps its multi-party role. A host invites
/// two bots, each speaks as itself in the shared transcript, and the thread — not
/// any one bot's chat — is where the discussion lives. A one-to-one delegation is
/// a different surface (`bot_wake.rs`), and opening this one is not how it goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_multi_party_thread_keeps_its_shared_surface() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let ada_chat = rig.bot("ada", "Ada").await;
    let bo_chat = rig.bot("bo", "Bo").await;
    let cy_chat = rig.bot("cy", "Cy").await;

    let started = rig
        .as_agent(
            &ada_chat,
            methods::START_COLLABORATION,
            json!({
                "title": "Ship the parser fix together",
                "brief": "Bo owns the parser, Cy owns the fuzzer; agree on the fix",
                "members": [{ "bot": "bo" }, { "bot": "cy" }],
            }),
        )
        .await
        .expect("a thread with two members");
    let collaboration_id = started["id"].as_str().unwrap().to_string();
    let collab_chat = started["chatId"].as_str().unwrap().to_string();
    let members = started["collaboration"]["members"].as_array().unwrap();
    assert_eq!(members.len(), 3, "the host and two invited: {members:?}");

    // Both invited bots are woken in the thread, as themselves.
    rig.wait_for("both members are invited", |rig| {
        rig.ran().iter().filter(|p| p.contains("[invitation from Ada]")).count() >= 2
    })
    .await;

    // Whichever invited bot the turn is for speaks, addressing the host: an
    // addressed turn wakes exactly the one member it names.
    let speaker = rig
        .core
        .doc_host
        .collaborations()
        .expect("the ledger")
        .get(&collaboration_id)
        .unwrap()
        .speaker_bot_id
        .expect("a turn is open");
    let speaker_name = if speaker == "bo" { "Bo" } else { "Cy" };
    rig.as_agent(
        &collab_chat,
        methods::COLLABORATION_SAY,
        json!({ "to": "ada", "text": "the fix is in parser.rs:88" }),
    )
    .await
    .expect("a member addresses the host");
    let spoken = format!("[collaboration from {speaker_name}]");
    rig.wait_for("the addressed member reads the turn", |rig| {
        rig.ran().iter().any(|p| p.contains(&spoken))
    })
    .await;

    // One shared transcript carries the member's words stamped as that member's,
    // and neither bot's own chat holds the discussion: it is the thread's.
    rig.wait_for("the member's words are stamped in the shared transcript", |rig| {
        rig.entries(&collab_chat).into_iter().any(|entry| {
            entry.role == zeron_doc::MessageRole::Assistant
                && entry.speaker_bot_id.as_deref() == Some(speaker.as_str())
        })
    })
    .await;
    assert!(
        rig.entries(&bo_chat).is_empty(),
        "the discussion is not in Bo's chat"
    );
    assert!(rig.entries(&cy_chat).is_empty(), "nor in Cy's");
    // The ledger still knows the three of them, which is what a group surface is.
    let row = rig
        .core
        .doc_host
        .collaborations()
        .expect("the ledger")
        .get(&collaboration_id)
        .unwrap();
    assert_eq!(row.members.len(), 3);
    rig.core.shutdown().await;
}
