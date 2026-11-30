//! A reply's target reaches the agent on every delivery path (issue #110).
//!
//! A fresh run had the `[reply]` block; the warm path — a live steerable
//! runtime taking the next message through its mailbox, which is how a
//! persistent session (Antigravity, Codex) receives ordinary follow-ups —
//! pushed the bare prompt, so the agent could not tell which message it was
//! answering. A steer that outlives its run is re-dispatched as a fresh turn,
//! and that must carry the same target exactly once — and a steer that
//! answers nothing must not inherit the run config's earlier one. So must a
//! queued prompt that falls back to the last run's config when the chat row
//! cannot supply one (issue #129).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::mpsc;

use zeron_doc::{
    CommandBasedOn, SessionCommandEntry, SessionCommandPayload, SessionCommandStatus,
};
use zeron_engine::{
    DocHost, DocHostConfig, EngineCore, HarnessRegistry, RunJournal, SessionsEngine,
};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, ReplyTarget, RunRequest,
    SandboxLevel, SteeringMode,
};
use zeron_sync::DocsStore;

const CHAT: &str = "chat-reply";

#[derive(Default)]
struct Ledger {
    /// Every prompt a `run()` started with.
    runs: Mutex<Vec<String>>,
    /// Every prompt the agent read, run prompts and mailbox steers alike.
    read: Mutex<Vec<String>>,
    spawns: AtomicUsize,
}

fn done() -> AgentEvent {
    AgentEvent::Done {
        status: DoneStatus::Completed,
        result: None,
        error: None,
        session_id: Some("provider-session".into()),
    }
}

fn steered() -> AgentEvent {
    AgentEvent::Steered {
        assistant_message_id: None,
        next_assistant_message_id: None,
    }
}

/// A persistent agent process: reads steers at step boundaries. With
/// `die_on_steer` it closes the stream the moment a steer arrives, without
/// confirming it — the shape of a run that dies with an accepted steer still
/// in its ledger (an orphan the engine must re-dispatch). With `park` it
/// never ends its first turn: the run stays in flight, as a persistent
/// session parked mid-turn does, so a later send is held instead of steered.
struct ReplyAgent {
    ledger: Arc<Ledger>,
    die_on_steer: bool,
    park: bool,
}

#[async_trait]
impl Harness for ReplyAgent {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Reply agent"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        request: RunRequest,
        mut controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let ledger = self.ledger.clone();
        let die_on_steer = self.die_on_steer;
        let park = self.park;
        ledger.spawns.fetch_add(1, Ordering::SeqCst);
        ledger.runs.lock().unwrap().push(request.prompt.clone());
        let (tx, rx) = mpsc::channel::<Result<AgentEvent, HarnessError>>(16);
        tokio::spawn(async move {
            let send = |event: AgentEvent| {
                let tx = tx.clone();
                async move { tx.send(Ok(event)).await.is_ok() }
            };
            let _ = send(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "reply".into(),
                tools: vec![],
                cwd: request.cwd.clone(),
                session_id: "provider-session".into(),
                assistant_message_id: "a0".into(),
            })
            .await;
            let mut next = Some(request.prompt.clone());
            loop {
                match next.take() {
                    Some(prompt) => {
                        ledger.read.lock().unwrap().push(prompt);
                    }
                    // Parked: the next prompt comes by the mailbox.
                    None => tokio::select! {
                        _ = controls.interrupt.cancelled() => return,
                        steer = controls.steering.recv() => {
                            let Some(steer) = steer else { return };
                            ledger.read.lock().unwrap().push(steer.prompt);
                            if die_on_steer {
                                // Accepted into the mailbox, then the run
                                // died: no Steered boundary, no Done.
                                return;
                            }
                            if !send(steered()).await {
                                return;
                            }
                        }
                    },
                }
                if park {
                    // Mid-turn still: no boundary, no Done.
                    continue;
                }
                if !send(AgentEvent::TextDelta {
                    text: "understood".into(),
                })
                .await
                {
                    return;
                }
                if !send(done()).await {
                    return;
                }
            }
        });
        Ok(
            futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) })
                .boxed(),
        )
    }
}

struct Rig {
    core: EngineCore,
    ledger: Arc<Ledger>,
    _dir: tempfile::TempDir,
}

fn rig(die_on_steer: bool) -> Rig {
    rig_with(die_on_steer, false)
}

/// A rig whose agent stays parked mid-turn, so the chat keeps a turn in
/// flight for a send that has to be held.
fn parked_rig() -> Rig {
    rig_with(false, true)
}

fn rig_with(die_on_steer: bool, park: bool) -> Rig {
    let ledger = Arc::new(Ledger::default());
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(ReplyAgent {
        ledger: ledger.clone(),
        die_on_steer,
        park,
    }));
    let dir = tempfile::tempdir().unwrap();
    let core = EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None)
        .expect("engine core assembles");
    Rig {
        core,
        ledger,
        _dir: dir,
    }
}

fn request(prompt: &str) -> RunRequest {
    RunRequest {
        reply_to: None,
        mcp: None,
        env: Default::default(),
        prompt: prompt.into(),
        harness: Some(HarnessId::Mock),
        model: Some("reply-1".into()),
        reasoning: Some(ReasoningLevel::Medium),
        model_options: Default::default(),
        cwd: "/tmp".into(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: false,
        access: Default::default(),
        plan: false,
        code_mode: false,
        zeron_mcp_only: false,
        attachments: Vec::new(),
        worktree: None,
        resume: None,
        extra_mcp: Vec::new(),
    }
}

fn reply_to() -> ReplyTarget {
    ReplyTarget {
        id: "a-1".into(),
        role: "assistant".into(),
        name: Some("Ada".into()),
        excerpt: "the parser fix is in".into(),
        created_at: 1_700_000_000_000,
    }
}

fn replying(prompt: &str) -> RunRequest {
    RunRequest {
        reply_to: Some(reply_to()),
        ..request(prompt)
    }
}

async fn wait_for(mut predicate: impl FnMut() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn read(rig: &Rig) -> Vec<String> {
    rig.ledger.read.lock().unwrap().clone()
}

fn runs(rig: &Rig) -> Vec<String> {
    rig.ledger.runs.lock().unwrap().clone()
}

/// The block is there once, names the speaker and the stable id, quotes the
/// words, and the person's own text follows it.
fn assert_reply_block_once(delivered: &str, words: &str) {
    assert_eq!(
        delivered.matches("[reply]").count(),
        1,
        "one reply block in {delivered:?}"
    );
    assert_eq!(
        delivered.matches("[/reply]").count(),
        1,
        "one closed reply block in {delivered:?}"
    );
    assert!(
        delivered.contains("Replying to Ada (message id a-1, assistant)"),
        "the target is named in {delivered:?}"
    );
    assert!(
        delivered.contains("> the parser fix is in"),
        "the words it answers are quoted in {delivered:?}"
    );
    assert!(
        delivered.ends_with(&format!("[/reply]\n---\n\n{words}")),
        "the block sits ahead of {words:?} in {delivered:?}"
    );
}

#[tokio::test]
async fn a_fresh_run_hands_the_harness_the_reply_block() {
    let rig = rig(false);
    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            replying("why does it break"),
            Some("m-reply".into()),
        )
        .await
        .unwrap();
    wait_for(|| read(&rig).len() == 1, "the first turn to run").await;
    assert_reply_block_once(&read(&rig)[0], "why does it break");
    rig.core.sessions.shutdown().await;
}

#[tokio::test]
async fn a_warm_steering_mailbox_delivery_carries_the_same_block() {
    let rig = rig(false);
    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            request("opening"),
            Some("m-open".into()),
        )
        .await
        .unwrap();
    wait_for(|| read(&rig).len() == 1, "the first turn to run").await;
    assert_eq!(
        read(&rig)[0],
        "opening",
        "a message without a target is delivered as it was said"
    );
    assert!(
        rig.core.sessions.live_run_steerable(CHAT),
        "the runtime stays live and steerable"
    );

    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            replying("which one?"),
            Some("m-reply".into()),
        )
        .await
        .unwrap();
    wait_for(|| read(&rig).len() == 2, "the reply through the mailbox").await;

    assert_eq!(
        rig.ledger.spawns.load(Ordering::SeqCst),
        1,
        "the same runtime took it: no restart"
    );
    assert_reply_block_once(&read(&rig)[1], "which one?");

    // The transcript row carries the target too, once.
    let handle = rig.core.doc_host.open(CHAT).unwrap();
    let entries = handle.doc().read_entries().unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry.id == "m-reply")
        .expect("the reply is in the transcript");
    assert_eq!(
        entry.reply_to.as_ref().map(|target| target.id.as_str()),
        Some("a-1")
    );
    assert_eq!(
        entries.iter().filter(|entry| entry.id == "m-reply").count(),
        1,
        "one row for the steered reply"
    );
    rig.core.sessions.shutdown().await;
}

#[tokio::test]
async fn an_orphaned_steer_is_redispatched_with_the_block_exactly_once() {
    // The run dies holding the accepted steer: its exit drain re-dispatches
    // the message as a fresh turn. That fresh path adds the block — the bare
    // prompt the ledger kept must not have carried one already.
    let rig = rig(true);
    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            request("opening"),
            Some("m-open".into()),
        )
        .await
        .unwrap();
    wait_for(|| read(&rig).len() == 1, "the first turn to run").await;
    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            replying("which one?"),
            Some("m-reply".into()),
        )
        .await
        .unwrap();
    wait_for(
        || runs(&rig).len() == 2,
        "the orphaned steer to be re-dispatched",
    )
    .await;
    assert_reply_block_once(&runs(&rig)[1], "which one?");
    assert_reply_block_once(&read(&rig)[1], "which one?");
    assert_eq!(
        read(&rig)[2],
        runs(&rig)[1],
        "the fresh re-dispatch is what the agent read next"
    );

    let handle = rig.core.doc_host.open(CHAT).unwrap();
    let entries = handle.doc().read_entries().unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry.id == "m-reply")
        .expect("the reply is in the transcript");
    assert_eq!(
        entry.reply_to.as_ref().map(|target| target.id.as_str()),
        Some("a-1"),
        "the row keeps its target through the re-dispatch"
    );
    rig.core.sessions.shutdown().await;
}

#[tokio::test]
async fn an_orphaned_steer_that_answers_nothing_keeps_no_target() {
    // The chat's last request answered a message; a plain steer answers
    // nothing. Its orphan re-dispatch must not resurrect the earlier target.
    let rig = rig(true);
    rig.core
        .sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            replying("opening"),
            Some("m-open".into()),
        )
        .await
        .unwrap();
    wait_for(|| read(&rig).len() == 1, "the first turn to run").await;
    rig.core
        .sessions
        .steer(CHAT, "just a note", Some("m-steer".into()))
        .await
        .unwrap();
    wait_for(
        || runs(&rig).len() == 2,
        "the orphaned steer to be re-dispatched",
    )
    .await;
    let redelivered = &runs(&rig)[1];
    assert!(
        !redelivered.contains("[reply]"),
        "no inherited target in {redelivered:?}"
    );
    assert!(
        redelivered.ends_with("just a note"),
        "the plain steer is delivered as said: {redelivered:?}"
    );
    rig.core.sessions.shutdown().await;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// Queue a Run command straight into the chat's doc, as the client that sent
/// it earlier would have left it: the host executes it whenever it gets to
/// it, so the command's own `issued_at` is what says the send predates the
/// turn now running.
fn queue_run_at(
    core: &EngineCore,
    id: &str,
    request: RunRequest,
    message_id: &str,
    issued_at: i64,
) {
    let handle = core.doc_host.open(CHAT).unwrap();
    let based_on = handle
        .doc()
        .read_entries()
        .unwrap()
        .last()
        .map(|m| CommandBasedOn {
            turn_id: Some(m.id.clone()),
            frontier: None,
        });
    handle
        .doc()
        .queue_command(&SessionCommandEntry {
            id: id.into(),
            payload: SessionCommandPayload::Run {
                request,
                message_id: message_id.into(),
            },
            issued_by: "dev-reply-viewer".into(),
            issued_at,
            based_on,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
        })
        .unwrap();
}

fn command_status(core: &EngineCore, id: &str) -> Option<(SessionCommandStatus, Option<String>)> {
    core.doc_host
        .open(CHAT)
        .unwrap()
        .doc()
        .read_commands()
        .unwrap()
        .into_iter()
        .find(|c| c.id == id)
        .map(|c| (c.status, c.resolution))
}

#[tokio::test]
async fn a_steered_reply_writes_its_target_on_the_transcript_row() {
    // A send issued before the running turn started is held for the turn end
    // (the sender never saw that turn, so it can't be steering into it).
    // Steering it now hands the harness the block and leaves the same target
    // on the row the transcript shows (issue #123).
    let rig = parked_rig();
    let now = now_ms();
    queue_run_at(
        &rig.core,
        "cmd-open",
        request("opening"),
        "m-open",
        now - 5_000,
    );
    wait_for(
        || read(&rig) == vec!["opening".to_owned()],
        "the first turn to run",
    )
    .await;
    assert!(
        rig.core.sessions.turn_in_flight(CHAT),
        "the parked session keeps its turn in flight"
    );

    queue_run_at(
        &rig.core,
        "cmd-reply",
        replying("which one?"),
        "m-reply",
        now - 4_000,
    );
    wait_for(
        || {
            command_status(&rig.core, "cmd-reply")
                .is_some_and(|(status, _)| status != SessionCommandStatus::Pending)
        },
        "the reply send to settle",
    )
    .await;
    let (status, resolution) = command_status(&rig.core, "cmd-reply").unwrap();
    assert_eq!(status, SessionCommandStatus::Applied);
    assert_eq!(resolution.as_deref(), Some("held until the turn ends"));
    assert!(
        !rig
            .core
            .doc_host
            .open(CHAT)
            .unwrap()
            .doc()
            .read_entries()
            .unwrap()
            .iter()
            .any(|entry| entry.id == "m-reply"),
        "not in the transcript until it is delivered"
    );

    assert!(
        rig.core
            .doc_host
            .steer_queued_now(CHAT, "m-reply")
            .await
            .unwrap()
    );
    wait_for(
        || read(&rig).len() == 2,
        "the steered reply to reach the agent",
    )
    .await;
    assert_eq!(
        rig.ledger.spawns.load(Ordering::SeqCst),
        1,
        "the live runtime took it: no restart"
    );
    assert_reply_block_once(&read(&rig)[1], "which one?");

    let entries = rig
        .core
        .doc_host
        .open(CHAT)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap();
    let rows: Vec<_> = entries
        .iter()
        .filter(|entry| entry.id == "m-reply")
        .collect();
    assert_eq!(rows.len(), 1, "one row for the steered reply");
    assert_eq!(
        rows[0].reply_to.as_ref().map(|target| target.id.as_str()),
        Some("a-1"),
        "the row carries the target the steer answered"
    );
    // The doc keeps the words as they were said: the block is the harness's
    // context, never the transcript's text.
    match &rows[0].parts[0] {
        zeron_doc::MessagePart::Text { text, .. } => assert_eq!(text, "which one?"),
        other => panic!("unexpected part {other:?}"),
    }
    rig.core.sessions.shutdown().await;
}

/// A doc host with no workspace wired: the headless shape, where no chat row
/// can supply a run config. That is what makes the queued dispatch's
/// last-resort fallback the config source (issue #129).
struct Headless {
    sessions: SessionsEngine,
    doc_host: DocHost,
    ledger: Arc<Ledger>,
    _dir: tempfile::TempDir,
}

fn headless_rig() -> Headless {
    let ledger = Arc::new(Ledger::default());
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(ReplyAgent {
        ledger: ledger.clone(),
        die_on_steer: false,
        park: false,
    }));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("orgs/dev-org/dev-user");
    std::fs::create_dir_all(&root).unwrap();
    let store = Arc::new(DocsStore::open(&root).unwrap());
    let sessions = SessionsEngine::new(
        "dev-reply".into(),
        Arc::new(RunJournal::open(root.join("journals")).unwrap()),
        Arc::new(registry),
    );
    let doc_host = DocHost::new(
        store,
        DocHostConfig {
            device_id: "dev-reply".into(),
            default_harness: HarnessId::Mock,
            edge: None,
        },
    );
    doc_host.set_sessions(sessions.clone());
    sessions.set_doc_host(doc_host.clone());
    Headless {
        sessions,
        doc_host,
        ledger,
        _dir: dir,
    }
}

impl Headless {
    fn read(&self) -> Vec<String> {
        self.ledger.read.lock().unwrap().clone()
    }
}

/// The queued dispatch's last-resort fallback reuses the previous run's
/// request when no chat row can supply a config. That request's reply target
/// belonged to a message that already went out, so the queued prompt — which
/// answers nothing — must not inherit it (issue #129).
#[tokio::test]
async fn a_queued_fallback_does_not_inherit_the_previous_target() {
    let rig = headless_rig();
    rig.sessions
        .dispatch(
            CHAT,
            HarnessId::Mock,
            replying("opening"),
            Some("m-open".into()),
        )
        .await
        .unwrap();
    wait_for(|| rig.read().len() == 1, "the first turn to run").await;
    assert!(
        !rig.sessions.turn_in_flight(CHAT),
        "the chat is idle, so the queue drains into a fresh turn"
    );
    assert_eq!(
        rig.sessions
            .last_request(CHAT)
            .and_then(|prior| prior.reply_to)
            .map(|target| target.id),
        Some("a-1".to_owned()),
        "the previous run answered a message"
    );

    let queued = rig
        .doc_host
        .queue_message(CHAT, "just a note", Vec::new())
        .unwrap();
    wait_for(
        || rig.read().len() == 2,
        "the queued message to reach the agent",
    )
    .await;
    let delivered = rig.read()[1].clone();
    assert!(
        !delivered.contains("[reply]"),
        "no inherited target in {delivered:?}"
    );
    assert!(
        delivered.ends_with("just a note"),
        "the queued words are delivered as said: {delivered:?}"
    );

    let entries = rig
        .doc_host
        .open(CHAT)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap();
    let rows: Vec<_> = entries.iter().filter(|entry| entry.id == queued).collect();
    assert_eq!(rows.len(), 1, "one row for the queued message");
    assert!(
        rows[0].reply_to.is_none(),
        "the row answers nothing, like the message that sent it"
    );
    rig.sessions.shutdown().await;
}
