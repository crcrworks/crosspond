//! A bot's child threads, end to end: the brief goes out once, the result
//! comes back to the bot's own conversation as a `[result for …]` turn, and a
//! restart in the middle changes neither the count nor the outcome.
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the
//! turn queue and the thread supervisor) over the in-memory IPC transport, with
//! a scripted harness that records every prompt it runs and answers with a
//! reply that names the prompt.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use zeron_engine::EngineCore;
use zeron_engine::HarnessRegistry;
use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Delegation, Origin, Tools};
use zeron_proto::bot_thread::BotThreadStatus;
use zeron_proto::{
    AgentEvent, Device, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel,
    SteeringMode,
};
use zeron_rpc::methods;

/// Gates a test opens by name: a prompt carrying `WAIT <name>` holds its turn
/// until the test says it may end, so a steer can land in a live turn.
#[derive(Default)]
struct Gates {
    inner: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl Gates {
    fn receiver(&self, name: &str) -> watch::Receiver<bool> {
        self.inner
            .lock()
            .unwrap()
            .entry(name.to_owned())
            .or_insert_with(|| watch::channel(false).0)
            .subscribe()
    }

    fn open(&self, name: &str) {
        drop(self.receiver(name));
        if let Some(gate) = self.inner.lock().unwrap().get(name) {
            gate.send_replace(true);
        }
    }
}

/// Records every prompt, and answers `done: <which side>` (plus a `SAY <words>`
/// marker the prompt carries, so a test can tell one turn's answer from the
/// next).
struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
    gates: Arc<Gates>,
}

/// The reply a prompt calls for: `done: <side>`, the `SAY <words>` marker
/// after it when the prompt names one, and a Markdown image for every
/// `SHOW <path>` marker.
fn reply(prompt: &str, side: &str) -> String {
    let mut text = match prompt.lines().find_map(|line| line.trim().strip_prefix("SAY ")) {
        Some(marker) => format!("done: {side} — {marker}"),
        None => format!("done: {side}"),
    };
    for path in prompt
        .lines()
        .filter_map(|line| line.trim().strip_prefix("SHOW "))
    {
        text.push_str(&format!("\n\n![shot]({})", path.trim()));
    }
    text
}

fn done(status: DoneStatus) -> AgentEvent {
    AgentEvent::Done {
        status,
        result: None,
        error: None,
        session_id: Some("bot-thread".into()),
    }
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
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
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
        mut controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        // The reply says which side of the loop it is: a thread's prompt
        // carries the note about how its result returns, a bot's does not.
        let side = if request.prompt.contains("This is a thread a bot started.") {
            "the thread's answer"
        } else {
            "the bot's answer"
        };
        let wait = request.prompt.lines().find_map(|line| {
            line.trim()
                .strip_prefix("WAIT ")
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
        let Some(wait) = wait else {
            let events = vec![
                Ok(AgentEvent::TextDelta {
                    text: reply(&request.prompt, side),
                }),
                Ok(done(DoneStatus::Completed)),
            ];
            return Ok(futures::stream::iter(events).boxed());
        };
        // A turn that is held open: a steer is read mid-turn and answered in
        // place, and the last words after it are the reply the supervisor
        // reads when the test lets the turn end.
        let (tx, rx) = mpsc::channel(16);
        let gates = self.gates.clone();
        let prompts = self.prompts.clone();
        tokio::spawn(async move {
            let mut gate = gates.receiver(&wait);
            let _ = tx
                .send(Ok(AgentEvent::TextDelta {
                    text: format!("working on {wait}"),
                }))
                .await;
            let has_marker = request
                .prompt
                .lines()
                .any(|line| line.trim().starts_with("SAY "));
            while !*gate.borrow() {
                tokio::select! {
                    steer = controls.steering.recv() => {
                        let Some(steer) = steer else { return };
                        prompts.lock().unwrap().push(steer.prompt.clone());
                        let _ = tx
                            .send(Ok(AgentEvent::Steered {
                                assistant_message_id: None,
                                next_assistant_message_id: None,
                            }))
                            .await;
                        let _ = tx
                            .send(Ok(AgentEvent::TextDelta {
                                text: reply(&steer.prompt, side),
                            }))
                            .await;
                    }
                    _ = gate.changed() => {}
                    _ = controls.interrupt.cancelled() => {
                        let _ = tx.send(Ok(done(DoneStatus::Interrupted))).await;
                        return;
                    }
                }
            }
            // A plain held turn answers with the prompt's own marker when it
            // names one; a steered turn's last words are the steer's answer.
            if has_marker {
                let _ = tx
                    .send(Ok(AgentEvent::TextDelta {
                        text: reply(&request.prompt, side),
                    }))
                    .await;
            }
            let _ = tx.send(Ok(done(DoneStatus::Completed))).await;
        });
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        })
        .boxed())
    }
}

struct Rig {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
    gates: Arc<Gates>,
    /// A parked run lets go of its turn (the joined-turn test).
    release: Option<Arc<tokio::sync::Semaphore>>,
    /// The run holds its turn until the test ends it, so the session parks
    /// warm between turns as it does for a real steerable harness.
    turns: Option<Arc<tokio::sync::Semaphore>>,
}

/// A run that parks mid-turn until the test lets it end, so a message can join
/// it the way a steer does. Its mailbox is read (a steer accepted into it is
/// consumed), but the turn stays open.
struct ParkedRecorder {
    prompts: Arc<Mutex<Vec<String>>>,
    started: Arc<tokio::sync::Semaphore>,
    release: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl Harness for ParkedRecorder {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Parked recorder"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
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
        mut controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        self.started.add_permits(1);
        // Consume the message that joins the turn (the steer), then hold the
        // turn open until the test releases it.
        let _ = controls.steering.recv().await;
        let _ = self.release.acquire().await;
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("joined-turn".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

/// A turn that waits to be ended: its session parks warm after it, as a real
/// steerable harness's does, so the next message joins a live run.
struct HeldRecorder {
    prompts: Arc<Mutex<Vec<String>>>,
    turns: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl Harness for HeldRecorder {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Held recorder"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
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
        mut controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        let turns = self.turns.clone();
        let prompts = self.prompts.clone();
        let session_id = "held-recorder".to_string();
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(steer) = controls.steering.recv() => {
                        prompts.lock().unwrap().push(steer.prompt.clone());
                        let _ = tx
                            .send(Ok(AgentEvent::Steered {
                                assistant_message_id: None,
                                next_assistant_message_id: None,
                            }))
                            .await;
                        // The boundary opens a segment; its own words are what
                        // an after-boundary entry is written from.
                        let _ = tx
                            .send(Ok(AgentEvent::TextDelta {
                                text: "done: the steer's answer".into(),
                            }))
                            .await;
                    }
                    // One permit ends one turn; the stream stays open, as a
                    // persistent session's does, so the run parks warm.
                    _ = turns.acquire() => {
                        let _ = tx
                            .send(Ok(AgentEvent::TextDelta {
                                text: "done: the held turn".into(),
                            }))
                            .await;
                        let _ = tx
                            .send(Ok(AgentEvent::Done {
                                status: DoneStatus::Completed,
                                result: None,
                                error: None,
                                session_id: Some(session_id.clone()),
                            }))
                            .await;
                    }
                }
            }
        });
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        })
        .boxed())
    }
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let gates: Arc<Gates> = Arc::default();
        Self::with_recorder(
            dir,
            Arc::new(Recorder {
                prompts: prompts.clone(),
                gates: gates.clone(),
            }),
            prompts,
            gates,
        )
    }

    /// A rig whose first run parks mid-turn, plus the signals to wait for its
    /// start and let it end.
    fn parked(dir: &std::path::Path) -> (Self, Arc<tokio::sync::Semaphore>) {
        let started = Arc::new(tokio::sync::Semaphore::new(0));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let rig = Self::with_recorder(
            dir,
            Arc::new(ParkedRecorder {
                prompts: prompts.clone(),
                started: started.clone(),
                release: release.clone(),
            }),
            prompts,
            Arc::default(),
        );
        (Self { release: Some(release), ..rig }, started)
    }

    /// A rig whose every turn holds until the test lets it end: a steerable
    /// harness whose session parks warm between turns.
    fn held(dir: &std::path::Path) -> Self {
        let turns = Arc::new(tokio::sync::Semaphore::new(0));
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let rig = Self::with_recorder(
            dir,
            Arc::new(HeldRecorder {
                prompts: prompts.clone(),
                turns: turns.clone(),
            }),
            prompts,
            Arc::default(),
        );
        Self {
            turns: Some(turns),
            ..rig
        }
    }

    /// Let the held turn of `chat` finish (one permit ends one turn).
    fn end_turn(&self) {
        if let Some(turns) = &self.turns {
            turns.add_permits(1);
        }
    }

    /// Assemble around a harness and keep the prompts it is asked to run.
    fn with_recorder(
        dir: &std::path::Path,
        harness: Arc<dyn Harness>,
        prompts: Arc<Mutex<Vec<String>>>,
        gates: Arc<Gates>,
    ) -> Self {
        let registry = HarnessRegistry::new();
        registry.register(harness);
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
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
        Self {
            core,
            prompts,
            gates,
            release: None,
            turns: None,
        }
    }

    /// The tools a bot's own conversation runs with, speaking as that chat.
    fn tools(&self, chat: &str, bot: &str, delegation: Delegation) -> Tools {
        Tools::new(Arc::new(Crosspond::with_client(
            zeron_rpc::memory_client(self.core.rpc_service()),
            Origin {
                chat_id: Some(chat.to_owned()),
                bot_id: Some(bot.to_owned()),
                delegation,
                ..Default::default()
            },
        )))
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

    async fn spawn(&self, bot_id: &str, brief: &str) -> serde_json::Value {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief }),
        )
        .await
        .expect("spawnBotThread")
    }

    /// The same spawn with a placement named (issue #90).
    async fn spawn_placed(
        &self,
        bot_id: &str,
        brief: &str,
        device: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief, "device": device }),
        )
        .await
    }

    /// A device row, as the registry's sync writes it here.
    fn device_row(&self, id: &str, name: &str, platform: &str, seen: Option<chrono::Duration>) {
        self.core.workspace.upsert_device_row(&Device {
            id: id.into(),
            name: name.into(),
            platform: platform.into(),
            last_seen_at: seen.map(|ago| chrono::Utc::now() - ago),
            created_at: None,
            version: Some("0.2.12".into()),
            cursor_sdk_version: None,
            capabilities: zeron_proto::capabilities::current(),
        });
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    /// A project (a `Space` row) on this device, as a client creates one.
    async fn space(&self, space_id: &str, name: &str, path: &str) {
        self.space_on(space_id, name, path, Some(&self.core.device_id))
            .await;
    }

    /// The same row on `device` (or on an unnamed device: `None` keeps this
    /// engine's), as a peer's app would write it.
    async fn space_on(&self, space_id: &str, name: &str, path: &str, device: Option<&str>) {
        self.rpc(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": device.unwrap_or(&self.core.device_id),
                "path": path,
                "name": name,
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace");
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran()
            .iter()
            .filter(|prompt| prompt.contains(needle))
            .count()
    }

    /// How many times a thread (not the bot) was run for `brief`: a thread's
    /// prompt is the one that carries the note about how its result returns.
    fn thread_runs(&self, brief: &str) -> usize {
        self.ran()
            .iter()
            .filter(|prompt| {
                prompt.contains(brief) && prompt.contains("This is a thread a bot started.")
            })
            .count()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                let rows = self.core.sessions.watch_sessions().borrow().clone();
                let threads = self
                    .core
                    .doc_host
                    .bot_threads()
                    .map(|t| t.pending_dump())
                    .unwrap_or_default();
                panic!(
                    "timed out waiting: {what}\nsessions: {rows:?}\nthreads: {threads:?}\nprompts: {:?}",
                    self.ran()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Whether some assistant entry in `chat` answers message `id` — with a
    /// bounded wait for the boundary's segment to be written.
    async fn wait_for_answered_entry(&self, chat: &str, id: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let found = self
                .core
                .doc_host
                .open(chat)
                .ok()
                .and_then(|handle| handle.doc().read_entries().ok())
                .is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        entry.role == zeron_doc::MessageRole::Assistant
                            && entry.answers.as_deref() == Some(id)
                    })
                });
            if found {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The connection a run's own MCP server speaks through: the engine's RPC
    /// behind `zeron_rpc::agent_service` — the same wrapping
    /// `crates/engine/src/sessions.rs` builds for a run's tools, so the agent
    /// guard is exercised rather than bypassed.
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

    async fn threads(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let listed = self
            .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": chat_id }))
            .await
            .expect("listBotThreads");
        listed["threads"].as_array().cloned().unwrap_or_default()
    }
}

/// The loop closes: the brief reaches a child thread that inherits the bot, and
/// what it came to arrives in the bot's conversation as one `[result for …]`
/// turn that the bot then answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_thread_runs_and_its_result_comes_back_once() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig
        .spawn("ada", "fix the failing parser test in pond")
        .await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    assert_eq!(spawned["title"], "fix the failing parser test in pond");
    assert_eq!(spawned["status"], "queued");

    // The child is the bot's: identity and memory from the bot's home, its
    // conversation as the parent, the bot's binding as its config.
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat_id.as_str()));
    assert_eq!(row.child_kind, Some(zeron_proto::ChildKind::Subagent));
    assert_eq!(row.device_id, rig.core.device_id);
    let config = row.config.expect("the bot's binding");
    assert_eq!(config.harness, HarnessId::Mock);
    assert_eq!(config.model.as_deref(), Some("mock-1"));

    // The brief goes out to the thread, with the note about how it returns.
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("fix the failing parser test in pond") == 1
    })
    .await;
    let thread_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("fix the failing parser test in pond"))
        .unwrap();
    assert!(
        thread_prompt.contains("Your final reply is your result"),
        "{thread_prompt}"
    );
    // The thread is the bot's, without the bot's own instructions.
    assert!(thread_prompt.starts_with("You are Ada, a Crosspond bot."));
    assert!(thread_prompt.contains("This is a thread you started"));

    // Its result arrives in the bot's conversation as `[result for …]`, quoted,
    // and the bot answers it in its own turn.
    rig.wait_for("the bot was told", |rig| {
        rig.ran().iter().any(|prompt| {
            prompt.contains("[result for the failing parser test")
                || prompt.contains("[result for fix the failing parser test")
        })
    })
    .await;
    let result_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for fix the failing parser test"))
        .expect("the bot's result turn");
    assert!(
        result_prompt.contains("<result thread="),
        "the child's words are quoted in it: {result_prompt}"
    );
    assert!(
        result_prompt.contains("done: the thread's answer"),
        "the child's own reply is what came back: {result_prompt}"
    );
    assert!(
        !result_prompt.contains("done: the bot's answer"),
        "the bot's own turn is not its result: {result_prompt}"
    );
    assert!(result_prompt.contains("Answer your person"));
    // The completion hook rides the path that already exists (issue 34): the
    // bot is asked to bank what the thread taught before it answers.
    assert!(
        result_prompt.contains("bank what outlives this thread"),
        "the extraction nudge rides the result turn: {result_prompt}"
    );

    // Exactly once: one thread run, one result turn.
    tokio::time::sleep(Duration::from_millis(400)).await;
    // Exactly once each: the thread ran, and the bot was told. (Counted by
    // their own markers: the bot's prompt quotes the label set, so the brief's
    // words appear in both.)
    assert_eq!(
        rig.thread_runs("fix the failing parser test"),
        1,
        "{:?}",
        rig.ran()
    );
    assert_eq!(
        rig.ran_containing("[result for fix the failing parser test"),
        1,
        "{:?}",
        rig.ran()
    );
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["status"], "completed");
    assert!(threads[0]["resultTurnId"].is_string(), "reported");
    rig.core.shutdown().await;
}

/// A child thread's final reply naming a Markdown image inside its own folder
/// has that picture copied into the parent chat's folder and its path
/// rewritten, so the parent can show it under its own reply-image jail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_threads_result_image_is_copied_for_the_parent() {
    use base64::Engine as _;
    use zeron_proto::bot_thread::BotThread;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let parent = rig.bot("ada").await;
    let child_dir = tempfile::tempdir().unwrap();
    let png = {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let child_image = child_dir.path().join("shot.png");
    std::fs::write(&child_image, &png).unwrap();

    let child = "child-shot".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": child,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
            "cwd": child_dir.path().to_string_lossy(),
            "parentChatId": parent,
            "childKind": "subagent",
        }),
    )
    .await
    .expect("createChat for the child thread");
    let child_image_text = child_image.to_string_lossy().into_owned();
    let now = chrono::Utc::now();
    rig.core
        .doc_host
        .bot_threads()
        .expect("the thread store")
        .insert(BotThread {
            thread_id: "t-shot".into(),
            bot_id: "ada".into(),
            parent_chat_id: parent.clone(),
            parent_turn_id: "turn-1".into(),
            chip_chat_id: None,
            chip_turn_id: None,
            child_chat_id: child.clone(),
            device_id: rig.core.device_id.clone(),
            title: "the screenshot".into(),
            brief: format!("show the screenshot\n\nSHOW {child_image_text}"),
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            workspace: None,
            subbot_id: None,
            status: BotThreadStatus::Queued,
            message_id: "m-shot".into(),
            continued: false,
            spawn_id: None,
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id: None,
        });

    rig.wait_for("the parent is told the thread's result", |rig| {
        rig.ran_containing("[result for the screenshot]") == 1
    })
    .await;
    let result = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for the screenshot]"))
        .expect("the parent's result turn");
    let (_, at) = result.split_once("![shot](").expect("the Markdown image");
    let (shown, _) = at.split_once(')').expect("the image path's end");
    let shown = shown.trim().to_string();
    assert_ne!(
        shown, child_image_text,
        "the child's own path is not handed to the parent: {result}"
    );
    // The parent's reply-image jail still refuses another folder's file.
    let refused = rig
        .rpc(
            methods::READ_CHAT_IMAGE_CHUNK,
            json!({ "chatId": parent, "path": child_image_text, "offset": 0 }),
        )
        .await
        .expect_err("the child's folder stays outside the parent's jail");
    assert!(refused.contains("outside the chat's folder"), "{refused}");
    // The rewritten path is inside the parent's folder and shows the picture.
    let chunk = rig
        .rpc(
            methods::READ_CHAT_IMAGE_CHUNK,
            json!({ "chatId": parent, "path": shown, "offset": 0 }),
        )
        .await
        .unwrap_or_else(|e| panic!("parent cannot show {shown}: {e}\n{result}"));
    let data = chunk["data"].as_str().expect("the image chunk");
    assert_eq!(
        base64::engine::general_purpose::STANDARD.decode(data).unwrap(),
        png
    );
    assert_eq!(chunk["mimeType"], "image/png");
    rig.core.shutdown().await;
}

/// Abnormal image references in a child thread's result copy nothing and stay
/// untouched: paths outside the child folder, missing files, and non-rasters.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_threads_invalid_result_images_are_left_alone() {
    use base64::Engine as _;
    use zeron_proto::bot_thread::BotThread;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let parent = rig.bot("ada").await;
    let child_dir = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let png = {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let png2 = {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(5, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    std::fs::create_dir(child_dir.path().join("shots")).unwrap();
    std::fs::write(child_dir.path().join("shots").join("inside.png"), &png).unwrap();
    std::fs::write(child_dir.path().join("shots").join("relative.png"), &png2).unwrap();
    let outside_image = outside_dir.path().join("outside.png");
    std::fs::write(&outside_image, &png).unwrap();
    let fake = child_dir.path().join("fake.png");
    std::fs::write(&fake, b"not a png").unwrap();
    let missing = child_dir.path().join("missing.png");
    let inside = child_dir.path().join("shots").join("inside.png");

    let child = "child-invalid".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": child,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
            "cwd": child_dir.path().to_string_lossy(),
            "parentChatId": parent,
            "childKind": "subagent",
        }),
    )
    .await
    .expect("createChat for the child thread");
    let brief = format!(
        "show the images\n\nSHOW {}\nSHOW shots/relative.png\nSHOW {}\nSHOW {}\nSHOW {}",
        inside.to_string_lossy(),
        outside_image.to_string_lossy(),
        fake.to_string_lossy(),
        missing.to_string_lossy(),
    );
    let now = chrono::Utc::now();
    rig.core
        .doc_host
        .bot_threads()
        .expect("the thread store")
        .insert(BotThread {
            thread_id: "t-invalid".into(),
            bot_id: "ada".into(),
            parent_chat_id: parent.clone(),
            parent_turn_id: "turn-1".into(),
            chip_chat_id: None,
            chip_turn_id: None,
            child_chat_id: child.clone(),
            device_id: rig.core.device_id.clone(),
            title: "the invalid images".into(),
            brief,
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            workspace: None,
            subbot_id: None,
            status: BotThreadStatus::Queued,
            message_id: "m-invalid".into(),
            continued: false,
            spawn_id: None,
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id: None,
        });

    rig.wait_for("the parent is told the thread's result", |rig| {
        rig.ran_containing("[result for the invalid images]") == 1
    })
    .await;
    let result = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for the invalid images]"))
        .expect("the parent's result turn");
    let shown: Vec<String> = result
        .split("![shot](")
        .skip(1)
        .filter_map(|rest| rest.split_once(')').map(|(path, _)| path.trim().to_owned()))
        .collect();
    assert_eq!(shown.len(), 5, "{result}");
    for (copied_index, expected) in [(0, &png), (1, &png2)] {
        assert_ne!(shown[copied_index], inside.to_string_lossy(), "{result}");
        let chunk = rig
            .rpc(
                methods::READ_CHAT_IMAGE_CHUNK,
                json!({ "chatId": parent, "path": shown[copied_index], "offset": 0 }),
            )
            .await
            .unwrap_or_else(|e| panic!("parent cannot show {}: {e}", shown[copied_index]));
        let data = chunk["data"].as_str().expect("the image chunk");
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(data).unwrap(),
            *expected
        );
    }
    assert_eq!(shown[2], outside_image.to_string_lossy(), "{result}");
    assert_eq!(shown[3], fake.to_string_lossy(), "{result}");
    assert_eq!(shown[4], missing.to_string_lossy(), "{result}");
    // Only the two valid child-folder images were copied into the parent.
    let parent_home = zeron_engine::bots::BotStore::new(dir.path()).home("ada");
    let copied = std::fs::read_dir(parent_home.join("thread-images"))
        .expect("the copied image folder")
        .count();
    assert_eq!(copied, 2, "only valid child images are copied");
    rig.core.shutdown().await;
}

/// A thread a bot starts without a project works where the bot works: the home
/// (design 3.6 — threads share it, there is no `home/threads`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_without_a_project_shares_the_bot_home() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let parent = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    let parent_cwd = parent.cwd.clone().expect("the conversation has a cwd");
    assert!(
        zeron_proto::projectless::is_in_bot_home(&parent_cwd),
        "the conversation works in the home: {parent_cwd}"
    );

    let spawned = rig.spawn("ada", "tidy the pond notes").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig.core.workspace.chat(&child).unwrap().unwrap();
    assert_eq!(
        row.cwd.as_deref(),
        parent.cwd.as_deref(),
        "the home, shared"
    );
    assert!(zeron_proto::projectless::is_in_bot_home(
        row.cwd.as_deref().unwrap_or_default()
    ));

    // ... and the child's run spawns there (the same folder, made already).
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("tidy the pond notes") == 1
    })
    .await;
    // No scratch folder was made for either: the bot's work is nowhere else.
    let scratch = dir.path().join("scratch");
    assert!(
        std::fs::read_dir(&scratch)
            .map(|entries| entries.count())
            .unwrap_or(0)
            == 0,
        "no scratch for a bot's threads"
    );
    rig.core.shutdown().await;
}

/// A restart between writing the thread and sending its brief does not lose it:
/// the next engine sends the brief once, and the result still comes back once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_written_before_a_restart_runs_on_the_next_boot() {
    let dir = tempfile::tempdir().unwrap();
    let (chat_id, child, thread_id);
    {
        let rig = Rig::new(dir.path());
        chat_id = rig.bot("ada").await;
        // Nothing may start a turn: the brief is written and goes no further.
        rig.core.doc_host.hold_work();
        let spawned = rig.spawn("ada", "look at the flaky sync test").await;
        child = spawned["childChatId"].as_str().unwrap().to_string();
        thread_id = spawned["threadId"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(rig.ran().is_empty(), "a held engine starts nothing");
        rig.core.shutdown().await;
    }

    let rig = Rig::new(dir.path());
    rig.wait_for("the thread ran after the restart", |rig| {
        rig.ran_containing("look at the flaky sync test") == 1
    })
    .await;
    rig.wait_for("the result came back", |rig| {
        rig.ran_containing("[result for look at the flaky sync test") == 1
    })
    .await;
    // Still once, after everything settled.
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Exactly once each: the thread ran, and the bot was told.
    assert_eq!(
        rig.thread_runs("look at the flaky sync test"),
        1,
        "{:?}",
        rig.ran()
    );
    assert_eq!(
        rig.ran_containing("[result for look at the flaky sync test"),
        1,
        "{:?}",
        rig.ran()
    );
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["threadId"], thread_id.as_str());
    assert!(threads[0]["resultTurnId"].is_string());
    // The child kept its identity, and the brief is exactly one message in it
    // (the second engine sent it; the first never did).
    let entries = rig
        .core
        .doc_host
        .open(&child)
        .expect("the child chat")
        .doc()
        .read_entries()
        .unwrap_or_default();
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.role == zeron_doc::MessageRole::User)
            .count(),
        1,
        "one message for one brief: {:?}",
        entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>()
    );
    rig.core.shutdown().await;
}

/// The per-turn cap is gone (issue #453): a bot may start as many threads in one
/// turn as it has room for open, so stopping a thread and restarting it, or a
/// `start_task` after a `create_thread`, is not refused for the turn it is in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_starts_as_many_threads_in_a_turn_as_its_open_cap_allows() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    // Nothing runs, so the threads stay open: the open cap is what bounds this.
    rig.core.doc_host.hold_work();
    rig.rpc(
        methods::SET_THREAD_LIMITS,
        json!({ "settings": { "openPerBot": 5 } }),
    )
    .await
    .expect("setThreadLimits");
    // Five in one turn, in the same cohort: what a per-turn cap of 3 refused.
    let first = rig.spawn("ada", "task 0").await;
    for n in 1..5 {
        rig.spawn("ada", &format!("task {n}")).await;
    }
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 5, "{threads:?}");
    assert!(
        threads
            .iter()
            .all(|thread| thread["parentTurnId"] == first["parentTurnId"]),
        "the five are one turn's cohort: {threads:?}"
    );
    // The open cap still refuses the sixth, by name and with its number.
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "one more" }),
        )
        .await
        .expect_err("the open cap refuses a sixth");
    assert!(refused.contains("already has 5 threads running"), "{refused}");
    assert!(refused.contains("limit is 5"), "{refused}");
    // A settled thread gives its slot back, so a bot that reads its results is
    // never blocked by what it already finished.
    rig.core.doc_host.lift_quiesce();
    rig.wait_for("a thread settled", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .map(|threads| threads.open_of_bot("ada"))
            == Some(0)
    })
    .await;
    rig.core.doc_host.hold_work();
    rig.spawn("ada", "the sixth, after one settled").await;
    assert_eq!(rig.threads(&chat_id).await.len(), 6);
    rig.core.shutdown().await;
}

/// Each new user message is a turn of its own (issue #454): a steerable harness
/// keeps its session warm between turns, so the run that takes the next message
/// is the same live run — and the turn is the message that opened it, not the
/// prompt it answered last turn. Reading the run's answered prompt instead left
/// the new turn charged to the one before it.
///
/// The turn a thread is started in is still what `parentTurnId` records, which
/// is what this pins now that the per-turn cohort cap is gone (issue #453, and
/// the open cap is the one bound).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_user_message_starts_a_new_turn_for_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::held(dir.path());
    let chat_id = rig.bot("ada").await;

    // The bot's first turn, held open by its harness.
    let first = rig
        .core
        .doc_host
        .queue_message(&chat_id, "opening", Vec::new())
        .expect("the person's opening message");
    rig.wait_for("the first turn started", |rig| {
        rig.ran().iter().any(|prompt| prompt.ends_with("opening"))
    })
    .await;
    rig.core.doc_host.hold_work();
    let spawned = rig.spawn("ada", "task 0").await;
    assert_eq!(spawned["parentTurnId"], first.as_str(), "{spawned}");

    // The turn ends, and its session parks warm: the run stays live.
    rig.core.doc_host.lift_quiesce();
    rig.end_turn();
    rig.wait_for("the first turn ended", |rig| {
        rig.core
            .sessions
            .session_status(&chat_id)
            .is_some_and(|row| row.status == zeron_proto::SessionStatus::Idle)
            && rig.core.sessions.answered_message(&chat_id).as_deref() == Some(&first)
    })
    .await;
    assert!(
        rig.core.sessions.has_run(&chat_id),
        "the session parked warm"
    );

    // The person's next message joins that warm run. Its turn is this message,
    // so a thread started in it records this turn, not the opening one.
    let second = rig
        .core
        .doc_host
        .queue_message(&chat_id, "one more thing", Vec::new())
        .expect("the person's next message");
    // Bounded, and it says what is stuck rather than only that time ran out:
    // before the fix the run kept answering the opening prompt for ever.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if rig.core.sessions.answered_message(&chat_id).as_deref() == Some(&second) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "after the person's next message the run still answers {:?}, not the new turn {second:?} \
             (the run's `user_message_id`, which `delegation::current_turn` reads, did not move)",
            rig.core.sessions.answered_message(&chat_id),
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        rig.ran()
            .iter()
            .any(|prompt| prompt.ends_with("one more thing"))
    );
    let spawned = rig.spawn("ada", "the next turn's work").await;
    assert_eq!(
        spawned["parentTurnId"],
        second.as_str(),
        "the new turn, not the one before it: {spawned}"
    );
    assert_eq!(rig.threads(&chat_id).await.len(), 2);
    rig.core.shutdown().await;
}

/// The mechanism itself, with no wait to hide behind: the entries written after
/// a steer boundary answer **that** message, and the run's live turn moves with
/// them (issue #454). Before the fix every entry of the session answered the
/// opening prompt, which is why a later turn's threads were counted against it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_entries_after_a_boundary_answer_the_message_that_opened_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::held(dir.path());
    let chat_id = rig.bot("ada").await;

    let first = rig
        .core
        .doc_host
        .queue_message(&chat_id, "opening", Vec::new())
        .expect("the person's opening message");
    rig.wait_for("the first turn started", |rig| {
        rig.ran().iter().any(|prompt| prompt.ends_with("opening"))
    })
    .await;
    rig.core.doc_host.lift_quiesce();
    rig.end_turn();
    rig.wait_for("the first turn ended", |rig| {
        rig.core
            .sessions
            .session_status(&chat_id)
            .is_some_and(|row| row.status == zeron_proto::SessionStatus::Idle)
    })
    .await;

    // The next message joins the warm run and its boundary confirms it.
    let second = rig
        .core
        .doc_host
        .queue_message(&chat_id, "one more thing", Vec::new())
        .expect("the person's next message");
    rig.wait_for("the second message was read", |rig| {
        rig.ran()
            .iter()
            .any(|prompt| prompt.ends_with("one more thing"))
    })
    .await;
    // Its turn is the second message: the id every later entry answers.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if rig.core.sessions.answered_message(&chat_id).as_deref() == Some(&second) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the confirmed message did not become the run's turn: {:?}",
            rig.core.sessions.answered_message(&chat_id),
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Give the boundary's own segment a moment to land, then read the
    // transcript: an entry answering the second message is the record.
    rig.end_turn();
    let answered = rig.wait_for_answered_entry(&chat_id, &second).await;
    assert!(
        answered,
        "no assistant entry answers the second message: {:?}",
        rig.core
            .doc_host
            .open(&chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_entries().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|entry| (entry.id, entry.role, entry.answers))
            .collect::<Vec<_>>()
    );
    assert_ne!(first, second);
    rig.core.shutdown().await;
}

/// Both tiers of the thread limits (issue #406): the device's defaults are the
/// tier under a bot's own overrides, and a refusal interpolates the number
/// actually enforced rather than the constant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_thread_limits_resolve_through_the_device_to_the_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    rig.core.doc_host.hold_work();

    // The device default names five open; a bot that names none is held to it,
    // and the refusal says five — not the built-in six.
    let saved = rig
        .rpc(
            methods::SET_THREAD_LIMITS,
            json!({ "settings": { "openPerBot": 5 } }),
        )
        .await
        .expect("setThreadLimits");
    assert_eq!(saved["resolved"]["openPerBot"], 5);
    assert_eq!(saved["settings"]["openPerBot"], 5);
    assert_eq!(
        saved["resolved"].get("perTurn"),
        None,
        "there is no per-turn cap to resolve: {saved}"
    );
    for n in 0..5 {
        rig.spawn("ada", &format!("task {n}")).await;
    }
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "one more" }),
        )
        .await
        .expect_err("the device's limit refuses a sixth");
    assert!(refused.contains("limit is 5"), "{refused}");

    // The bot's own override wins over the device's, in both directions, and
    // the next turn's cohort reads the new number.
    let row = rig
        .rpc(
            methods::SET_BOT_THREAD_LIMITS,
            json!({ "botId": "ada", "openPerBot": 2, "maxPerTask": 30 }),
        )
        .await
        .expect("setBotThreadLimits");
    assert_eq!(row["threadLimits"]["openPerBot"], 2);
    assert_eq!(
        row["threadLimits"].get("maxPerTask"),
        Some(&json!(30)),
        "the field the caller named is stored: {row}"
    );
    assert_eq!(
        row["threadLimits"].get("perTurn"),
        None,
        "a per-turn cap is not a field a bot has: {row}"
    );
    // Out of range is refused, at both tiers, and changes nothing.
    for (method, params) in [
        (
            methods::SET_BOT_THREAD_LIMITS,
            json!({ "botId": "ada", "openPerBot": 25 }),
        ),
        (
            methods::SET_THREAD_LIMITS,
            json!({ "settings": { "openPerBot": 0 } }),
        ),
        (
            methods::SET_BOT_THREAD_LIMITS,
            json!({ "botId": "ada", "maxPerTask": 49 }),
        ),
    ] {
        let error = rig.rpc(method, params).await.expect_err("out of range");
        assert!(error.contains("must be"), "{error}");
    }
    let status = rig
        .rpc(methods::GET_THREAD_LIMITS, json!({}))
        .await
        .expect("getThreadLimits");
    assert_eq!(
        status["settings"]["openPerBot"], 5,
        "the refused write changed nothing"
    );
    // A per-turn setting a caller still sends is not a cap this engine has: it
    // is not read, and the rest of the write lands.
    let saved = rig
        .rpc(
            methods::SET_THREAD_LIMITS,
            json!({ "settings": { "perTurn": 2, "maxPerTask": 20 } }),
        )
        .await
        .expect("setThreadLimits ignores the retired field");
    assert_eq!(saved["settings"].get("perTurn"), None, "{saved}");
    assert_eq!(saved["settings"]["maxPerTask"], 20, "{saved}");
    rig.core.shutdown().await;
}

/// The open-per-bot cap (issue #406): threads that stay open are counted
/// across turns, and a spawn that would exceed the resolved cap is refused by
/// name with that number.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_is_refused_at_the_resolved_open_thread_cap() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    rig.core.doc_host.hold_work();

    // A device that names two open refuses the third, and it is named from the
    // setting, not the built-in 6.
    rig.rpc(
        methods::SET_THREAD_LIMITS,
        json!({ "settings": { "openPerBot": 2 } }),
    )
    .await
    .expect("setThreadLimits");
    rig.spawn("ada", "first").await;
    rig.spawn("ada", "second").await;
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "third" }),
        )
        .await
        .expect_err("the open cap refuses a third open thread");
    assert!(
        refused.contains("already has 2 threads running"),
        "{refused}"
    );
    assert!(refused.contains("limit is 2"), "{refused}");

    // The bot's own override narrows it further, and a settled thread gives the
    // slot back (the cap counts open threads, not every thread ever started).
    rig.rpc(
        methods::SET_BOT_THREAD_LIMITS,
        json!({ "botId": "ada", "openPerBot": 1 }),
    )
    .await
    .expect("setBotThreadLimits");
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "still third" }),
        )
        .await
        .expect_err("the bot's own open cap refuses");
    assert!(refused.contains("limit is 1"), "{refused}");
    rig.core.shutdown().await;
}

/// What a spawn refuses: an unknown bot, an archived one, and a brief that says
/// nothing. Nothing is written by them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_cannot_start_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let unknown = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "nobody", "brief": "hi" }),
        )
        .await
        .expect_err("no such bot");
    assert!(unknown.contains("no such bot"), "{unknown}");
    let empty = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "  " }),
        )
        .await
        .expect_err("an empty brief");
    assert!(empty.contains("needs a brief"), "{empty}");
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": "ada", "archived": true }),
    )
    .await
    .expect("archive");
    let archived = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "hi" }),
        )
        .await
        .expect_err("an archived bot starts nothing");
    assert!(archived.contains("archived"), "{archived}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refused spawn writes nothing"
    );
    rig.core.shutdown().await;
}

/// Placement (issue #90, ADR 0030; S4 of ADR 0084): a spawn names the computer
/// the thread runs on, birth only. A bare device row is no longer enough — a
/// remote thread needs a paired engine host — so an unknown, Cloud, phone,
/// offline or non-engine-host device is refused by name before anything is
/// written. The successful remote placement lives in the two-engine mesh rig
/// (`remote_threads_mesh`); naming none still runs the thread here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_refuses_a_placement_that_cannot_run_a_mesh_thread() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let minute = chrono::Duration::seconds(60);
    rig.device_row("device-b", "build-machine", "linux", Some(minute));
    rig.device_row("device-gone", "old-laptop", "macos", Some(minute * 60));
    rig.device_row("cloud-7", "Cloud", "cloud", Some(minute));
    rig.device_row("device-phone", "Phone", "ios", Some(minute));

    let unknown = rig
        .spawn_placed("ada", "on nothing", "nowhere")
        .await
        .expect_err("no such device");
    assert!(unknown.contains("no device nowhere"), "{unknown}");
    let offline = rig
        .spawn_placed("ada", "on the old laptop", "old-laptop")
        .await
        .expect_err("an offline device");
    assert!(offline.contains("old-laptop is offline"), "{offline}");
    let cloud = rig
        .spawn_placed("ada", "in the cloud", "cloud-7")
        .await
        .expect_err("a Cloud machine");
    assert!(cloud.contains("is a Cloud machine"), "{cloud}");
    let phone = rig
        .spawn_placed("ada", "on the phone", "Phone")
        .await
        .expect_err("a phone");
    assert!(phone.contains("is a phone"), "{phone}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refused placement writes nothing"
    );

    // A device row that is online but never paired as an engine host cannot
    // run a remote thread (S4): the parent says so before it writes anything.
    let bare = rig
        .spawn_placed("ada", "run the parser suite", "build-machine")
        .await
        .expect_err("a bare device row is not a mesh target");
    assert!(bare.contains("not an engine host"), "{bare}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refused remote placement writes nothing"
    );

    // Naming none is the thread this engine runs.
    let local = rig.spawn("ada", "stay here").await;
    assert_eq!(local["deviceId"], rig.core.device_id);
    rig.core.shutdown().await;
}

/// A local thread inherits the project its conversation lives in (ADR 0012).
/// The remote half — a thread placed on another computer cannot inherit a
/// project that lives here — needs a paired engine host and is covered by the
/// two-engine mesh rig.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_spawn_inherits_the_project_its_conversation_lives_in() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;

    // The bot's conversation is a chat of that project on this device.
    let chat_id = "ada-chat".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in the project");
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");

    // Unplaced, the same spawn inherits the parent's project.
    let local = rig.spawn("ada", "fix the parser").await;
    let child = local["childChatId"].as_str().expect("child chat");
    let row = rig
        .core
        .workspace
        .chat(child)
        .expect("chat read")
        .expect("the child chat's row");
    assert_eq!(row.space_id.as_deref(), Some("pond-space"));
    rig.core.shutdown().await;
}

/// The path production takes: a bot's own run calls `create_thread`, which
/// reaches `SpawnBotThread` through the agent-scoped guard
/// (`zeron_rpc::agent_service`, what a run's MCP server is built on). Before
/// this the tool was refused by that guard and the whole loop never ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_own_run_can_start_a_thread_through_the_agent_guard() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;

    // No `botId`, as the tool sends it: the engine takes the bot from the
    // calling conversation.
    let spawned = rig
        .as_agent(
            &chat_id,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "fix the flaky parser test" }),
        )
        .await
        .expect("the agent guard admits a bot starting its own thread");
    assert_eq!(spawned["botId"], "ada");
    assert_eq!(spawned["parentChatId"], chat_id.as_str());
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    // The brief still goes out, and the result still comes back to the bot.
    rig.wait_for("the thread ran", |rig| {
        rig.thread_runs("fix the flaky parser test") == 1
    })
    .await;
    rig.wait_for("the result came back", |rig| {
        rig.ran_containing("[result for fix the flaky parser test") == 1
    })
    .await;
    let _ = child;

    // Reading is pinned to the caller the same way: the bot reads its own,
    // and a chat that is not the bot's conversation reads nothing however it
    // asks — `botId` included.
    let listed = rig
        .as_agent(&chat_id, methods::LIST_BOT_THREADS, json!({}))
        .await
        .expect("a bot reads its own threads");
    assert_eq!(listed["threads"].as_array().unwrap().len(), 1);
    rig.create_chat("plain").await;
    let other = rig
        .as_agent(
            "plain",
            methods::LIST_BOT_THREADS,
            json!({ "botId": "ada" }),
        )
        .await
        .expect_err("a plain chat names no bot's threads into view");
    assert!(other.contains("isn't a bot's conversation"), "{other}");
    rig.core.shutdown().await;
}

/// One level deep, and the engine says so: a child thread carries its bot's id
/// (that is how it runs as the bot), so "the bot's conversation" is not "any
/// chat with this `botId`". A child starting a grandchild is refused by name by
/// both methods, instead of silently working as a second execution model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_thread_starts_no_grandchild() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.core.doc_host.hold_work();
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "the first thread" }),
        )
        .await
        .expect("the bot starts one");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    // The child is the bot's as far as its run is concerned…
    assert_eq!(
        rig.core
            .workspace
            .chat(&child)
            .unwrap()
            .unwrap()
            .bot_id
            .as_deref(),
        Some("ada")
    );

    // …but it is not the conversation work is handed out of.
    let refused = rig
        .as_agent(
            &child,
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "grandchild" }),
        )
        .await
        .expect_err("a child starts nothing");
    assert!(refused.contains("is not ada's own chat"), "{refused}");
    assert!(
        refused.contains("child thread cannot start one"),
        "{refused}"
    );
    let listed = rig
        .as_agent(&child, methods::LIST_BOT_THREADS, json!({}))
        .await
        .expect_err("a child reads nothing");
    assert!(listed.contains("is not ada's own chat"), "{listed}");

    assert_eq!(
        rig.threads(&chat_id).await.len(),
        1,
        "a refused spawn writes no row — the bot still has exactly its one"
    );
    rig.core.shutdown().await;
}

/// Starting a thread as somebody else is not possible from an agent: the
/// engine takes the bot from the calling conversation, whatever the arguments
/// ask for, and a chat that is not a bot's conversation is refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_cannot_start_a_thread_as_another_bot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.create_chat("plain").await;
    rig.core.doc_host.hold_work();

    // A `botId` the caller names is ignored: it is the conversation's bot.
    let spawned = rig
        .as_agent(
            &chat_id,
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "someone-else", "brief": "task" }),
        )
        .await
        .expect("the conversation's bot answers, not the one the caller named");
    assert_eq!(spawned["botId"], "ada");

    let refused = rig
        .as_agent(
            "plain",
            methods::SPAWN_BOT_THREAD,
            json!({ "brief": "task" }),
        )
        .await
        .expect_err("a chat that is not a bot's starts nothing");
    assert!(refused.contains("isn't a bot's conversation"), "{refused}");
    assert!(
        rig.threads(&chat_id).await.len() == 1,
        "only the bot's own one was written"
    );
    rig.core.shutdown().await;
}

/// The override side of the chain (design 3.6): a bot linked to a project can
/// start a thread in that project's checkout, the row records where it ran, and
/// a project the bot is not linked to is refused by name rather than quietly
/// running the work in the home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_in_a_linked_project_runs_in_its_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;

    // Not linked yet: named anyway, it is refused by name and says how.
    let refused = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the parser", "project": "pond" }),
        )
        .await
        .expect_err("an unlinked project is refused");
    assert!(
        refused.contains("not linked to the project pond"),
        "{refused}"
    );
    assert!(refused.contains("LinkBotProject"), "{refused}");
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refusal writes nothing"
    );

    // Linked: the next prompt assembly lists it, with its role.
    let linked = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond", "role": "the engine" }),
        )
        .await
        .expect("link the project");
    let links = linked["projects"]
        .as_array()
        .expect("the row carries its links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["spaceId"], "pond-space");
    assert_eq!(links[0]["role"], "the engine");
    // Idempotent, like the rest of the bot surface: linking again updates the
    // role in place (a retried call, or a changed role, costs no unlink).
    let relinked = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond-space", "role": "the engine and its tests" }),
        )
        .await
        .expect("link the project again");
    let links = relinked["projects"].as_array().unwrap();
    assert_eq!(links.len(), 1, "one link, not two");
    assert_eq!(links[0]["role"], "the engine and its tests");
    // A project nobody here has is refused by name, and changes nothing.
    let unknown = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "nowhere" }),
        )
        .await
        .expect_err("no such project");
    assert!(unknown.contains("no such project"), "{unknown}");
    let archived = rig
        .rpc(
            methods::SET_BOT_ARCHIVED,
            json!({ "botId": "ada", "archived": true }),
        )
        .await
        .expect("archive");
    assert_eq!(archived["archivedAt"].is_string(), true);
    let refused = rig
        .rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": "pond" }),
        )
        .await
        .expect_err("an archived bot's links do not change");
    assert!(refused.contains("is archived"), "{refused}");
    rig.rpc(
        methods::SET_BOT_ARCHIVED,
        json!({ "botId": "ada", "archived": false }),
    )
        .await
        .expect("unarchive");
    // The bot's own turn reads the list from its row.
    rig.rpc(
        methods::WAKE_BOT,
        json!({ "botId": "ada", "text": "which projects?" }),
    )
        .await
        .expect("wakeBot");
    rig.wait_for("the prompt lists the linked project", |rig| {
        rig.ran_containing("## Your projects") >= 1
            && rig
                .ran()
                .iter()
                .any(|prompt| prompt.contains("**pond** (the engine and its tests)"))
    })
    .await;

    // Started in it: the child is a chat of that project, in its checkout.
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the parser", "project": "pond" }),
        )
        .await
        .expect("spawn in the linked project");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    assert_eq!(spawned["workspace"]["spaceId"], "pond-space");
    assert_eq!(spawned["workspace"]["name"], "pond");
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(row.space_id.as_deref(), Some("pond-space"));
    assert_eq!(
        row.cwd.as_deref(),
        Some(project_path.as_str()),
        "the project's checkout, not the home"
    );

    // ... and the thread's own prompt says where it stands.
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("fix the parser") == 1
    })
    .await;
    let thread_prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("This is a thread a bot started."))
        .expect("the thread's prompt");
    assert!(
        thread_prompt.contains("You were started in the project pond"),
        "{thread_prompt}"
    );

    // The listing carries the workspace, so a person reads where it ran.
    let threads = rig.threads(&chat_id).await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["workspace"]["spaceId"], "pond-space");

    // Unlinked, the choice is gone but the thread that used it keeps its row.
    rig.rpc(
        methods::UNLINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "pond-space" }),
    )
    .await
    .expect("unlink");
    let row = rig.core.workspace.bot("ada").unwrap().unwrap();
    assert!(row.projects.is_empty(), "the link is gone");
    let after = rig.threads(&chat_id).await;
    assert_eq!(after[0]["workspace"]["spaceId"], "pond-space");
    let gone = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "the next piece", "project": "pond" }),
        )
        .await
        .expect_err("an unlinked project is refused again");
    assert!(gone.contains("not linked to the project pond"), "{gone}");

    // And with no project, a thread still shares the home (#19's half).
    let home = rig.spawn("ada", "tidy the notes").await;
    assert!(
        home["workspace"].is_null(),
        "no workspace recorded: the home"
    );
    rig.core.shutdown().await;
}

/// Issue #828: project threads get their own worktree even when every
/// adjective-noun branch already exists, and concurrent threads in the same
/// project never share one working tree.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_threads_get_distinct_worktrees_when_the_name_pool_is_exhausted() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(project.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let head = git(&["rev-parse", "HEAD"]);
    for adjective in [
        "swift", "calm", "bright", "bold", "keen", "brave", "clever", "lucky", "quiet", "warm",
        "cool", "sharp", "gentle", "vivid", "amber", "cobalt",
    ] {
        for noun in [
            "otter", "harbor", "falcon", "cedar", "meadow", "zeron", "delta", "ember", "lynx",
            "maple", "onyx", "quartz", "raven", "summit", "willow", "aspen",
        ] {
            let branch = format!("refs/heads/zeron/{adjective}-{noun}");
            git(&["update-ref", &branch, &head]);
        }
    }
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "pond" }),
    )
    .await
    .expect("link the project");
    let worktrees = dir.path().join("worktrees");
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the worktree directory");

    let first = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "first concurrent task", "project": "pond" }),
        )
        .await
        .expect("first thread");
    let second = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "second concurrent task", "project": "pond" }),
        )
        .await
        .expect("second thread");
    let first_child = first["childChatId"].as_str().unwrap().to_string();
    let second_child = second["childChatId"].as_str().unwrap().to_string();
    rig.wait_for("both threads ran", |rig| {
        rig.thread_runs("first concurrent task") == 1
            && rig.thread_runs("second concurrent task") == 1
    })
    .await;

    let first_row = rig
        .core
        .workspace
        .chat(&first_child)
        .unwrap()
        .expect("first child chat");
    let second_row = rig
        .core
        .workspace
        .chat(&second_child)
        .unwrap()
        .expect("second child chat");
    let first_cwd = first_row.cwd.clone().expect("first folder");
    let second_cwd = second_row.cwd.clone().expect("second folder");
    assert_ne!(first_cwd, project_path, "first thread left the shared checkout");
    assert_ne!(second_cwd, project_path, "second thread left the shared checkout");
    assert_ne!(first_cwd, second_cwd, "threads never share a working tree");
    assert_ne!(first_row.branch, second_row.branch, "each thread has its own branch");
    let canonical_worktrees = std::fs::canonicalize(&worktrees).unwrap();
    for cwd in [&first_cwd, &second_cwd] {
        assert!(
            std::fs::canonicalize(cwd)
                .unwrap()
                .starts_with(&canonical_worktrees),
            "{cwd}"
        );
    }
    assert_eq!(
        git(&["branch", "--show-current"]),
        "main",
        "the shared checkout stays on main"
    );
    assert_eq!(git(&["status", "--porcelain"]), "", "the shared checkout stays clean");
    assert_eq!(rig.threads(&chat_id).await.len(), 2);
    rig.core.shutdown().await;
}

/// A repository with no commits has an unborn `HEAD`, so it cannot cut a
/// worktree (`git: fatal: invalid reference: HEAD`). That is no reason to lose
/// a bot thread's first message: the run works in the project's own folder and
/// the child answers, rather than the thread turning over an empty chat
/// (issue #536).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_in_a_repository_without_commits_still_runs() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .expect("git runs")
    };
    let init = git(&["init", "-b", "main"]);
    assert!(
        init.status.success(),
        "git init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    // Nothing committed: `HEAD` names no commit, and no worktree can be cut.
    assert!(!git(&["rev-parse", "--verify", "HEAD"]).status.success());

    let project_path = project.to_string_lossy().into_owned();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "path": project_path.clone(),
            "name": "pond",
            "gitDetected": true,
        }),
    )
    .await
    .expect("createSpace");
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "pond" }),
    )
    .await
    .expect("link the project");
    // Worktrees under the rig, so the test touches no `~/.zeron`.
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": dir.path().join("worktrees") }),
    )
    .await
    .expect("choose the worktree directory");

    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the parser", "project": "pond" }),
        )
        .await
        .expect("spawn in the project");
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    rig.wait_for("the thread ran", |rig| {
        // The child's own prompt carries the thread note; the bot's result
        // turn carries the title, not this.
        rig.ran()
            .iter()
            .any(|prompt| prompt.contains("This is a thread a bot started."))
    })
    .await;
    // It worked in the project's own folder, since no worktree could be cut.
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(row.cwd.as_deref(), Some(project_path.as_str()));
    // And the thread settles on its answer instead of turning forever.
    rig.wait_for("the thread settled", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&child))
            .is_some_and(|thread| thread.status.is_settled())
    })
    .await;
    rig.core.shutdown().await;
}

/// A thread whose message is resolved without ever running it — here a Run for
/// a harness this engine has no driver for, rejected before the turn writes
/// itself into the chat — must not read "running" over an empty child. It settles
/// failed, the reason lands in the child's transcript, and the bot is told
/// (issue #536).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_whose_send_cannot_start_settles_failed_and_says_why() {
    use zeron_doc::SessionCommandPayload;
    use zeron_proto::bot_thread::BotThread;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let parent = rig.bot("ada").await;
    let child = "child-1".to_string();
    rig.create_chat(&child).await;

    // A harness the rig never registered: the drain resolves the Run rejected
    // before the turn writes its user message (the dead brief of issue #536).
    let request = serde_json::from_value(json!({
        "prompt": "fix the parser",
        "model": null,
        "reasoning": null,
        "cwd": dir.path().to_string_lossy(),
        "sandbox": "workspace-write",
        "harness": "codex",
        "resume": null,
    }))
    .expect("a run request");
    rig.core
        .doc_host
        .queue_command(
            &child,
            SessionCommandPayload::Run {
                request,
                message_id: "m-1".into(),
            },
        )
        .expect("queue the brief");
    let command_status = |rig: &Rig| {
        rig.core
            .doc_host
            .open(&child)
            .ok()
            .and_then(|handle| handle.doc().read_commands().ok())
            .and_then(|commands| commands.first().map(|c| c.status))
    };
    rig.wait_for("the send is rejected", |rig| {
        command_status(rig) == Some(zeron_doc::SessionCommandStatus::Rejected)
    })
    .await;

    // The thread row spawn would have written, its brief claimed sent.
    let now = chrono::Utc::now();
    rig.core
        .doc_host
        .bot_threads()
        .expect("the thread store")
        .insert(BotThread {
            thread_id: "t-1".into(),
            bot_id: "ada".into(),
            parent_chat_id: parent,
            parent_turn_id: "turn-1".into(),
            chip_chat_id: None,
            chip_turn_id: None,
            child_chat_id: child.clone(),
            device_id: rig.core.device_id.clone(),
            title: "the parser".into(),
            brief: "fix the parser".into(),
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            workspace: None,
            subbot_id: None,
            status: BotThreadStatus::Running,
            message_id: "m-1".into(),
            continued: false,
            spawn_id: None,
            sent_at: Some(now),
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id: None,
        });

    rig.wait_for("the thread settles", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&child))
            .is_some_and(|thread| thread.status == BotThreadStatus::Failed)
    })
    .await;
    // The child says why instead of showing an empty chat.
    let notes: Vec<String> = rig
        .core
        .doc_host
        .open(&child)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            zeron_doc::MessagePart::Error { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|note| note.contains("never ran")),
        "the child's transcript says why: {notes:?}"
    );
    rig.core.shutdown().await;
}

/// What a linked-project spawn refuses, by name: a project the bot no longer
/// has a row for, one that fits two of its links, and one whose folder is on a
/// device the thread does not run on. Nothing is written by any of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_in_a_project_that_cannot_work_here_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let here = dir.path().join("pond");
    let there = dir.path().join("elsewhere");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&there).unwrap();
    rig.space("pond-space", "pond", &here.to_string_lossy())
        .await;
    // A project on another device: the link is a row fact like any other (a
    // peer's app can write it), but a thread of this bot can only run where the
    // bot runs, so this is where the spawn has to refuse it. It is the second
    // project called `pond`, so naming it by its name fits two.
    rig.space_on("pond-remote", "pond", "/srv/remote", Some("remote-device"))
        .await;
    for (project, role) in [
        ("pond-space", "the engine"),
        ("pond-remote", "the build box"),
    ] {
        rig.rpc(
            methods::LINK_BOT_PROJECT,
            json!({ "botId": "ada", "project": project, "role": role }),
        )
        .await
        .expect("link");
    }

    let elsewhere = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "the build box" }),
        )
        .await
        .expect_err("a project on another device cannot be this thread's cwd");
    assert!(
        elsewhere.contains("is a project on remote-device"),
        "{elsewhere}"
    );

    let ambiguous = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "pond" }),
        )
        .await
        .expect_err("a name that fits two is refused rather than guessed");
    assert!(
        ambiguous.contains("fits 2 of ada's projects"),
        "{ambiguous}"
    );

    // The role the person gave it is a way to name it, as the name is.
    let by_role = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "the engine" }),
        )
        .await
        .expect("the role names the link");
    assert_eq!(by_role["workspace"]["spaceId"], "pond-space");

    // Link another project, then lose its row: the spawn says so instead of
    // starting the work in the home.
    rig.space("gone-space", "gone", &there.to_string_lossy())
        .await;
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "gone-space" }),
    )
    .await
    .expect("link the doomed one");
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "deleteSpace", "spaceId": "gone-space" }),
    )
    .await
    .expect("deleteSpace");
    let dangling = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "build it", "project": "gone" }),
        )
        .await
        .expect_err("a link whose project is gone cannot be a cwd");
    assert!(dangling.contains("its project is gone"), "{dangling}");

    // Only the one successful spawn wrote a thread row.
    assert_eq!(rig.threads(&chat_id).await.len(), 1);
    rig.core.shutdown().await;
}

/// A bot's conversation can itself be a chat of a project (ADR 0012 keeps one
/// that already had a folder). A thread started with **no** `project` inherits
/// everything the parent works in — its project as well as its folder — so it
/// still gets its own worktree and its row names the right workspace instead of
/// reading as "the home".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_without_a_project_inherits_its_parents_project() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let project = dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    rig.space("pond-space", "pond", &project_path).await;

    // The bot's conversation is a chat of that project: created in it, then
    // named as the bot's conversation (the pair `attach_conversation` keeps).
    let chat_id = "ada-chat".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat_id,
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in the project");
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "ada",
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            "conversationChatId": chat_id,
        }),
    )
    .await
    .expect("createBot");
    let parent = rig.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(parent.space_id.as_deref(), Some("pond-space"));
    assert_eq!(parent.cwd.as_deref(), Some(project_path.as_str()));

    // No `project` named: the child inherits the parent's project, exactly as
    // it inherits its folder.
    let spawned = rig.spawn("ada", "fix the parser").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(
        row.space_id.as_deref(),
        Some("pond-space"),
        "a child with no project inherits its parent's project"
    );
    assert_eq!(row.cwd.as_deref(), Some(project_path.as_str()));
    // ... and the row says where it ran, rather than "the home".
    assert_eq!(spawned["workspace"]["spaceId"], "pond-space");
    assert_eq!(spawned["workspace"]["name"], "pond");
    // A non-git project has no worktree to make; the folder is the point.
    assert_eq!(spawned["workspace"]["path"], project_path.as_str());

    // Its prompt says where it works even though the bot does not *link* that
    // project — it inherited it (ADR 0012) — and does not claim the home is
    // its working folder (issue #357).
    rig.wait_for("the inherited-project thread ran", |rig| {
        rig.ran_containing("fix the parser") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("This is a thread a bot started."))
        .expect("the thread's prompt");
    assert!(
        prompt.contains(&format!(
            "You were started in the project pond (`{project_path}`)"
        )),
        "{prompt}"
    );
    assert!(
        !prompt.contains("your home is your working folder"),
        "an inherited project is still not the home: {prompt}"
    );

    // A named project still wins over the inherited one.
    let other = dir.path().join("site");
    std::fs::create_dir_all(&other).unwrap();
    rig.space("site-space", "site", &other.to_string_lossy())
        .await;
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "site" }),
    )
    .await
    .expect("link");
    let chosen = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "style it", "project": "site" }),
        )
        .await
        .expect("spawn in the named project");
    assert_eq!(chosen["workspace"]["spaceId"], "site-space");

    rig.core.shutdown().await;
}

impl Rig {
    async fn spawn_on(
        &self,
        bot_id: &str,
        brief: &str,
        model: &str,
    ) -> Result<serde_json::Value, String> {
        self.rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": bot_id, "brief": brief, "model": model }),
        )
        .await
    }

}

/// Issue #243, kept after the catalog's removal (issue #475): a spawn does not
/// name a model. A thread runs the subbot it is started as, and that subbot's
/// model configuration decides — so a caller that still names one is refused by
/// name rather than quietly given a model it did not ask for, and the refusal
/// says where the choice lives now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_that_names_a_model_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;

    let error = rig
        .spawn_on("ada", "read the diff", "review")
        .await
        .expect_err("a model is no longer a spawn's to name");
    assert!(error.contains("no longer names a model"), "{error}");
    assert!(error.contains("ConfigureSubbot"), "{error}");
    // Nothing started: no thread row, and no run.
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "{:?}",
        rig.threads(&chat_id).await
    );
    assert_eq!(rig.ran_containing("read the diff"), 0);

    // A spawn that names none is unchanged.
    rig.spawn("ada", "read the plain diff").await;
    rig.core.shutdown().await;
}

/// The other door into a thread (`StartTask`) refuses the same name the same
/// way: a task's thread is an ordinary thread, so it must not answer a model
/// the spawn would not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_that_names_a_model_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let error = rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Group the work",
                "brief": "group it",
                "model": "review",
            }),
        )
        .await
        .expect_err("a task's thread names no model either");
    assert!(error.contains("no longer names a model"), "{error}");

    // Without it the task is made as before.
    let task = rig
        .rpc(
            methods::START_TASK,
            json!({ "botId": "ada", "title": "Group the work", "brief": "group it" }),
        )
        .await
        .expect("a task");
    assert_eq!(task["task"]["title"], "Group the work");
    rig.core.shutdown().await;
}

/// A follow-up thread continues in an existing worktree instead of cutting a
/// second one (issue #357): `worktree` names a checkout the project's own
/// `git worktree list` already has, and the thread's run starts there. Every
/// path that is not one of that project's worktrees is refused by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_up_thread_can_attach_to_an_existing_worktree() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let clone = dir.path().join("pond");
    std::fs::create_dir_all(&clone).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&clone)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(clone.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let clone_path = clone.to_string_lossy().into_owned();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "path": clone_path.clone(),
            "name": "pond",
            "gitDetected": true,
        }),
    )
    .await
    .expect("createSpace");
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "project": "pond" }),
    )
    .await
    .expect("link the project");
    // Worktrees under the rig, so the test touches no `~/.zeron`.
    let worktrees = dir.path().join("worktrees");
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the worktree directory");

    // An existing checkout of the repository, as an earlier task's drain would
    // have cut it.
    let checkout = worktrees.join("pond").join("quiet-cedar");
    std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
    let out = Command::new("git")
        .arg("-C")
        .arg(&clone)
        .args([
            "worktree",
            "add",
            "-b",
            "zeron/quiet-cedar",
            &checkout.to_string_lossy(),
            "main",
        ])
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git worktree add: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let canonical_path = std::fs::canonicalize(&checkout).unwrap();
    let canonical = zeron_harness::process::plain_current_dir(&canonical_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // The project's own folder is the source, never a desk: refused by name.
    let source = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({
                "botId": "ada", "brief": "continue it",
                "project": "pond",
                "worktree": &clone_path,
            }),
        )
        .await
        .expect_err("the clone is not a worktree to attach to");
    assert!(source.contains("own folder"), "{source}");

    // A path that is not there, and one that is not a worktree at all.
    let missing = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({
                "botId": "ada", "brief": "continue it",
                "project": "pond",
                "worktree": dir.path().join("nowhere").to_string_lossy(),
            }),
        )
        .await
        .expect_err("a missing checkout is refused");
    assert!(missing.contains("no checkout at"), "{missing}");
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let not_a_worktree = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({
                "botId": "ada", "brief": "continue it",
                "project": "pond",
                "worktree": &plain.to_string_lossy(),
            }),
        )
        .await
        .expect_err("a folder that is no worktree is refused");
    assert!(
        not_a_worktree.contains("not a linked git worktree"),
        "{not_a_worktree}"
    );
    assert!(
        rig.threads(&chat_id).await.is_empty(),
        "a refusal writes nothing"
    );

    // With no project at all there are no worktrees to attach to.
    let projectless = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "continue it", "worktree": &canonical }),
        )
        .await
        .expect_err("a thread with no project has no worktree");
    assert!(
        projectless.contains("a thread with no project has none"),
        "{projectless}"
    );

    // The real thing: the thread is born in that checkout, not the clone and
    // not a fresh worktree.
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({
                "botId": "ada", "brief": "continue the quiet-cedar work",
                "project": "pond",
                "worktree": &checkout.to_string_lossy(),
            }),
        )
        .await
        .expect("attach to the existing worktree");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(
        row.cwd.as_deref(),
        Some(canonical.as_str()),
        "the thread works in the worktree it was handed"
    );
    assert_eq!(spawned["workspace"]["spaceId"], "pond-space");
    assert_eq!(spawned["workspace"]["path"], canonical.as_str());
    // No second worktree was cut for it.
    let listed = std::process::Command::new("git")
        .arg("-C")
        .arg(&clone)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .expect("git runs");
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(
        listed.matches("worktree ").count(),
        2,
        "the clone and the one worktree: {listed}"
    );

    // ... and its prompt says the checkout it stands in, so its commands need
    // no `cd` (issue #357's other half).
    rig.wait_for("the thread ran", |rig| {
        rig.ran_containing("continue the quiet-cedar work") == 1
    })
    .await;
    let prompt = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("continue the quiet-cedar work"))
        .expect("the thread's prompt");
    assert!(
        prompt.contains(&canonical),
        "the prompt prints the checkout the run starts in: {prompt}"
    );
    assert!(prompt.contains("no need to `cd` into it"), "{prompt}");
    assert!(
        !prompt.contains("your home is your working folder"),
        "{prompt}"
    );
    // The drain reused the attached checkout instead of cutting its own: the
    // thread's next turn still starts where it was placed.
    let listed = Command::new("git")
        .arg("-C")
        .arg(&clone)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .expect("git runs");
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(
        listed.matches("worktree ").count(),
        2,
        "the run reused the attached worktree: {listed}"
    );
    let row = rig
        .core
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the child chat");
    assert_eq!(row.cwd.as_deref(), Some(canonical.as_str()));
    rig.core.shutdown().await;
}

/// A message that joins a live run (a steer) is a newer user entry without
/// opening a new turn: the run still answers the prompt it was dispatched
/// with, and every assistant entry it writes carries that id in `answers`. A
/// thread spawned while the steer runs must be keyed to the same message, or
/// its chip matches no assistant row and never shows (issue #408).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_spawned_during_a_joined_run_is_keyed_to_the_turns_own_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (rig, started) = Rig::parked(dir.path());
    let chat_id = rig.bot("ada").await;
    rig.core
        .sessions
        .dispatch(
            &chat_id,
            HarnessId::Mock,
            RunRequest {
                prompt: "opening".into(),
                reply_to: None,
                mcp: None,
                env: Default::default(),
                harness: Some(HarnessId::Mock),
                model: Some("mock-1".into()),
                reasoning: Some(ReasoningLevel::High),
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
            },
            Some("m-open".into()),
        )
        .await
        .expect("the opening turn starts");
    started.acquire().await.unwrap().forget();

    // A steer joins the run: `m-join` becomes the newest user entry, but the
    // run keeps answering `m-open`.
    assert_eq!(
        rig.core
            .sessions
            .steer(&chat_id, "joined", Some("m-join".into()))
            .await
            .expect("the steer is accepted"),
        zeron_engine::SteerOutcome::Accepted
    );
    rig.wait_for("the joining message is in the transcript", |rig| {
        rig.core
            .doc_host
            .open(&chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_entries().ok())
            .is_some_and(|entries| {
                entries
                    .iter()
                    .rev()
                    .find(|entry| entry.role == zeron_doc::MessageRole::User)
                    .is_some_and(|entry| entry.id == "m-join")
            })
    })
    .await;

    // The thread is spawned while the run is live: its turn is the prompt that
    // opened the run, not the steer that joined it.
    let spawned = rig.spawn("ada", "audit the flaky test").await;
    assert_eq!(
        spawned["parentTurnId"], "m-open",
        "the spawn is keyed to the run's own prompt: {spawned}"
    );

    // Let the turn end; the reply it writes answers the same message the thread
    // is keyed to, which is what puts a chip on that row.
    let release = rig.release.clone().expect("a parked rig has a release");
    release.add_permits(1);
    rig.wait_for("the run's reply is written", |rig| {
        rig.core
            .doc_host
            .open(&chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_entries().ok())
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.role == zeron_doc::MessageRole::Assistant && entry.answers.as_deref() == Some("m-open"))
            })
    })
    .await;
    rig.core.sessions.shutdown().await;
}

/// A follow-up on a thread that has settled reopens its row and its answer
/// comes back to the bot as another `[result for …]` (issue #409). A bot's
/// thread is not a delegated task even when async delegation is on: one chat,
/// one supervisor, one wake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_up_in_a_settled_thread_reopens_it_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig.spawn("ada", "the first investigation").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let first_message = spawned["messageId"].as_str().unwrap().to_string();

    rig.wait_for("the first result", |rig| {
        rig.ran_containing("[result for the first investigation") == 1
    })
    .await;
    let first_result = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for the first investigation"))
        .expect("the first result turn");
    let settled = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(settled.status, BotThreadStatus::Completed);
    assert!(settled.result_turn_id.is_some(), "the first result was reported");

    // The follow-up the bot's own instructions call for, through the tool it
    // uses. It holds (`WAIT second`) so the reopened row can be read while the
    // new turn is in flight.
    let follow_up = rig.tools(&chat_id, "ada", Delegation::Parent);
    let sent = follow_up
        .call(
            "send_message",
            json!({
                "chat": child,
                "text": "WAIT second\n\nSAY the second answer",
            }),
        )
        .await
        .expect("send_message");
    assert_eq!(sent["sent"]["delivery"], "run", "{sent}");
    assert!(
        sent.get("taskId").is_none(),
        "a bot's thread is the thread supervisor's, not a delegated task: {sent}"
    );
    assert!(
        rig.core.sessions.delegations().of_parent(&chat_id).is_empty(),
        "no delegated task was recorded for the thread"
    );

    // The row is open again under the follow-up's own message id, owing its
    // answer — instead of staying Done with nothing to report.
    let reopened = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert!(reopened.is_open(), "{reopened:?}");
    assert_ne!(reopened.message_id, first_message);
    assert!(reopened.settled_at.is_none());
    assert!(reopened.result_turn_id.is_none());

    rig.gates.open("second");
    rig.wait_for("the second result", |rig| {
        rig.ran_containing("[result for the first investigation") == 2
    })
    .await;
    let second_result = rig
        .ran()
        .into_iter()
        .filter(|prompt| prompt.contains("[result for the first investigation"))
        .last()
        .expect("the second result turn");
    assert!(
        second_result.contains("— the second answer"),
        "the second turn's words are what came back: {second_result}"
    );
    assert_ne!(second_result, first_result);

    // Exactly one more turn in the thread, and no second report.
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        rig.ran_containing("SAY the second answer"),
        1,
        "{:?}",
        rig.ran()
    );
    assert_eq!(
        rig.ran_containing("[result for the first investigation"),
        2,
        "{:?}",
        rig.ran()
    );
    let done = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(done.status, BotThreadStatus::Completed);
    assert!(done.result_turn_id.is_some());
    assert_ne!(done.result_turn_id, reopened.result_turn_id);
    assert_ne!(done.message_id, first_message);
    rig.core.shutdown().await;
}

/// An acknowledgement sent as a notice reaches a settled thread without making
/// its result something to report again: the row stays completed under its
/// first message and no second `[result for …]` is queued (issue #593). An
/// ordinary follow-up keeps #409's reopen, exercised by the test above.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notice_to_a_settled_thread_does_not_reopen_or_report_again() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig.spawn("ada", "the first look").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let first_message = spawned["messageId"].as_str().unwrap().to_string();
    rig.wait_for("the first result", |rig| {
        rig.ran_containing("[result for the first look") == 1
    })
    .await;

    let tools = rig.tools(&chat_id, "ada", Delegation::Parent);
    let sent = tools
        .call(
            "send_message",
            json!({ "chat": child, "text": "Thanks — received.", "notice": true }),
        )
        .await
        .expect("send_message");
    assert_eq!(sent["sent"]["delivery"], "run", "{sent}");
    rig.wait_for("the notice reached the thread", |rig| {
        rig.ran_containing("Thanks — received.") == 1
    })
    .await;

    let row = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(row.status, BotThreadStatus::Completed, "{row:?}");
    assert_eq!(row.message_id, first_message, "a notice is not a new turn");
    assert!(row.settled_at.is_some());
    assert!(row.result_turn_id.is_some());

    // Give the supervisor the same few looks a real one gets: it must not
    // report the notice's turn as a second result.
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        rig.ran_containing("[result for the first look"),
        1,
        "{:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// A steer that lands in a thread that is still working is part of the same
/// turn: the result is what the child said *after* it, not the words before
/// the bot's own message (issue #409).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_into_a_working_thread_reports_the_words_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig
        .spawn("ada", "the long investigation\n\nWAIT one")
        .await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    // The thread is working and held open when the steer arrives.
    rig.wait_for("the thread is running", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .unwrap()
            .of_child(&child)
            .is_some_and(|row| row.status == BotThreadStatus::Running)
    })
    .await;
    let follow_up = rig.tools(&chat_id, "ada", Delegation::Off);
    let sent = follow_up
        .call(
            "send_message",
            json!({ "chat": child, "text": "SAY after the steer" }),
        )
        .await
        .expect("send_message");
    assert_eq!(sent["sent"]["delivery"], "steer", "{sent}");
    rig.wait_for("the steer was read", |rig| {
        rig.ran_containing("SAY after the steer") == 1
    })
    .await;
    // The steer did not reopen the row: the turn it joins is the open one.
    let open = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert!(open.is_open(), "{open:?}");

    rig.gates.open("one");
    rig.wait_for("the result came back", |rig| {
        rig.ran_containing("[result for the long investigation") == 1
    })
    .await;
    let result = rig
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for the long investigation"))
        .expect("the result turn");
    assert!(
        result.contains("— after the steer"),
        "the post-steer words are the result: {result}"
    );
    assert!(
        !result.contains("working on one"),
        "the words from before the steer are not: {result}"
    );
    rig.core.shutdown().await;
}

/// A person typing into a thread that has finished is a new turn in that
/// thread, as the bot's own follow-up is: the row reopens and the answer comes
/// back to the bot's conversation (issue #409).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_typing_in_a_settled_thread_reopens_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada").await;
    let spawned = rig.spawn("ada", "the first look").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    rig.wait_for("the first result", |rig| {
        rig.ran_containing("[result for the first look") == 1
    })
    .await;

    let message_id = rig
        .core
        .doc_host
        .queue_message(&child, "SAY what the person asked", Vec::new())
        .expect("the composer's queued row");
    rig.wait_for("the second result", |rig| {
        rig.ran_containing("[result for the first look") == 2
    })
    .await;
    let row = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(row.message_id, message_id, "the new turn's own message");
    assert_eq!(row.status, BotThreadStatus::Completed);
    let result = rig
        .ran()
        .into_iter()
        .filter(|prompt| prompt.contains("[result for the first look"))
        .last()
        .expect("the second result turn");
    assert!(
        result.contains("— what the person asked"),
        "the person's turn answered: {result}"
    );
    assert_eq!(
        rig.ran_containing("[result for the first look"),
        2,
        "{:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// A `Steer` sent to a thread that has already settled has no live turn to
/// join: it reopens the row under its own message id and becomes a new turn
/// through `deliver_prompt`'s NotSteerable fallback (issue #409).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_into_a_settled_thread_starts_a_turn_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig.spawn("ada", "the first steerable look").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let first_message = spawned["messageId"].as_str().unwrap().to_string();
    rig.wait_for("the first result", |rig| {
        rig.ran_containing("[result for the first steerable look") == 1
    })
    .await;

    let tools = rig.tools(&chat_id, "ada", Delegation::Off);
    let sent = tools
        .call(
            "send_message",
            json!({
                "chat": child,
                "mode": "steer",
                "text": "WAIT third\n\nSAY after the settled steer",
            }),
        )
        .await
        .expect("send_message");
    assert_eq!(sent["sent"]["delivery"], "steer", "{sent}");

    // The row reopens under the steer's message and stays Running: a started
    // thread is never Queued, and the fallback dispatched a real turn.
    rig.wait_for("the steer reopened the row", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .unwrap()
            .of_child(&child)
            .is_some_and(|row| row.continued && row.message_id != first_message)
    })
    .await;
    let reopened = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(reopened.status, BotThreadStatus::Running, "{reopened:?}");
    assert!(reopened.settled_at.is_none());
    assert!(reopened.result_turn_id.is_none());

    rig.gates.open("third");
    rig.wait_for("the second result", |rig| {
        rig.ran_containing("[result for the first steerable look") == 2
    })
    .await;
    let result = rig
        .ran()
        .into_iter()
        .filter(|prompt| prompt.contains("[result for the first steerable look"))
        .last()
        .expect("the second result turn");
    assert!(
        result.contains("— after the settled steer"),
        "the steer's turn answered: {result}"
    );
    assert!(
        rig.ran_containing("after the settled steer") >= 1,
        "the steer's prompt reached the harness: {:?}",
        rig.ran()
    );
    let done = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(done.status, BotThreadStatus::Completed);
    assert_eq!(
        rig.ran_containing("[result for the first steerable look"),
        2,
        "{:?}",
        rig.ran()
    );
    rig.core.shutdown().await;
}

/// Issue #1043: archiving a bot thread's child chat settles its row Cancelled,
/// but the agent run behind it must end too — an archived chat has left the
/// screen, so nothing of it may keep working in the background.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_running_thread_stops_its_agent_run() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let _chat_id = rig.bot("ada").await;
    let spawned = rig.spawn("ada", "audit the parser\nWAIT hold").await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    rig.wait_for("the thread's run to start", |rig| {
        rig.core.sessions.has_run(&child)
            && rig
                .core
                .doc_host
                .bot_threads()
                .unwrap()
                .of_child(&child)
                .is_some_and(|row| row.status == BotThreadStatus::Running)
    })
    .await;

    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": child, "archived": true }),
    )
    .await
    .expect("archive the thread chat");

    let settled = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let row = rig
                .core
                .doc_host
                .bot_threads()
                .unwrap()
                .of_child(&child);
            if row.as_ref().is_some_and(|row| row.status.is_settled())
                && !rig.core.sessions.has_run(&child)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if settled.is_err() {
        let row = rig
            .core
            .doc_host
            .bot_threads()
            .unwrap()
            .of_child(&child);
        let session = rig
            .core
            .sessions
            .session_status(&child)
            .map(|s| s.status);
        panic!(
            "archiving the thread chat left its agent run alive: thread {row:?}, \
             run={}, session {session:?}",
            rig.core.sessions.has_run(&child)
        );
    }
    let row = rig
        .core
        .doc_host
        .bot_threads()
        .unwrap()
        .of_child(&child)
        .expect("the thread row");
    assert_eq!(row.status, BotThreadStatus::Cancelled, "{row:?}");
    rig.core.shutdown().await;
}

/// Issue #1043: archiving a parent chat must stop the bot threads it runs —
/// not leave them running behind a row that has left the screen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_chat_stops_running_threads_below_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let chat_id = rig.bot("ada").await;
    let spawned = rig
        .spawn("ada", "audit the parser\nWAIT hold")
        .await;
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    rig.wait_for("the thread's run to start", |rig| {
        rig.core.sessions.has_run(&child)
            && rig
                .core
                .doc_host
                .bot_threads()
                .unwrap()
                .of_child(&child)
                .is_some_and(|row| row.status == BotThreadStatus::Running)
    })
    .await;

    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatArchived", "chatId": chat_id, "archived": true }),
    )
    .await
    .expect("archive the parent chat");

    let settled = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let row = rig
                .core
                .doc_host
                .bot_threads()
                .unwrap()
                .of_child(&child);
            if row.as_ref().is_some_and(|row| !row.is_open())
                && !rig.core.sessions.has_run(&child)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if settled.is_err() {
        let row = rig
            .core
            .doc_host
            .bot_threads()
            .unwrap()
            .of_child(&child);
        let session = rig
            .core
            .sessions
            .session_status(&child)
            .map(|s| s.status);
        panic!(
            "archiving the parent chat left its running thread alive behind it: \
             thread {row:?}, run={}, session {session:?}",
            rig.core.sessions.has_run(&child)
        );
    }
    rig.core.shutdown().await;
}
