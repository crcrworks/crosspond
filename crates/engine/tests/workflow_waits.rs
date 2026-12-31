//! End-to-end tests for generic durable workflow waits (issue #845): the
//! `workflow_wait` tool, the engine's change-request watcher with head pinning,
//! timeout/cancel/stage-move disarming, event matching, the chat's `waitingOn`
//! label, and exactly-once wake across a restart.
//!
//! The provider is a scripted `CheckoutChangeRequestLookup` over a real Git
//! checkout on disk: the change-request watch's existing seam, with a fast
//! refresh schedule so a test does not wait minutes for a TTL.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use tempfile::TempDir;

use zeron_engine::change_requests::Timing;
use zeron_engine::{
    BranchHeadContext, ChangeRequestError, CheckoutChangeRequestLookup, CheckoutChangeRequests,
    CheckoutSourceContext, EngineCore, HarnessRegistry,
};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::change_request_assessment::CiState;
use zeron_proto::{
    AgentEvent, ChangeRequestSignals, ChangeRequestState, ChangeRequestSummary, DoneStatus,
    HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel, SessionStatus, SteeringMode,
    WaitingKind,
};
use zeron_rpc::methods;

const WAIT_YAML: &str = "\
title: Wait
entry: implement
terminal: done
mergeMode: auto
stages:
  - implement
  - done
transitions:
  - from: implement
    on: advance
    to: done
";

struct Recorder {
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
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
        let env = request
            .mcp
            .as_ref()
            .map(|server| server.env.clone())
            .unwrap_or_default();
        self.runs
            .lock()
            .unwrap()
            .push((request.prompt.clone(), env));
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("workflow-wait".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
    root: PathBuf,
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
    _dir: Option<TempDir>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        Self {
            _dir: Some(dir),
            ..Self::at(&path)
        }
    }

    fn at(path: &Path) -> Self {
        std::fs::create_dir_all(path).ok();
        let runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder { runs: runs.clone() }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        core.sessions.set_ipc_port(27699);
        Self {
            core,
            root: path.to_path_buf(),
            runs,
            _dir: None,
        }
    }

    fn home(&self, bot: &str) -> PathBuf {
        let home = self.root.join("bots").join(bot);
        assert!(
            home.join("BOTS.md").exists(),
            "no bot home at {}",
            home.display()
        );
        home
    }

    fn write_template(&self, bot: &str, id: &str, yaml: &str, skill: &str) {
        let dir = self.home(bot).join("workflows");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.yaml")), yaml).unwrap();
        std::fs::write(dir.join(format!("{id}.md")), skill).unwrap();
    }

    fn install_lookup(&mut self, lookup: Arc<ScriptedLookup>, timing: Timing) {
        let service = CheckoutChangeRequests::with_timing(
            self.core.repos.clone(),
            &self.core.device_id,
            lookup,
            timing,
        );
        self.core.set_change_requests(service);
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    fn tools(&self, chat: &str) -> Tools {
        let client = zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ));
        Tools::new(Arc::new(Crosspond::with_client(
            client,
            Origin {
                chat_id: Some(chat.to_owned()),
                device_id: Some(self.core.device_id.clone()),
                bot_id: Some("ada".to_owned()),
                bot_workspace: true,
                ..Default::default()
            },
        )))
    }

    async fn chat(&self, id: &str) -> String {
        let chat_id = format!("{id}-chat");
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": "Ada",
                "backend": { "harness": "mock", "model": "mock-1" },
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

    fn runs(&self) -> Vec<String> {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting: {what}\nruns: {:?}", self.runs());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_state(
        &self,
        tools: &Tools,
        what: &str,
        mut ready: impl FnMut(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let state = call(tools, "workflow_state", json!({})).await;
            if ready(&state) {
                return state;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting for state: {what}\nlast: {state}\nruns: {:?}",
                    self.runs()
                );
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

struct ScriptedLookup {
    source: Mutex<CheckoutSourceContext>,
    result: Mutex<Result<Option<ChangeRequestSummary>, ChangeRequestError>>,
    resolves: AtomicUsize,
    /// Every checkout path the watcher handed to `inspect_checkout`.
    inspected_cwds: Mutex<Vec<PathBuf>>,
}

impl ScriptedLookup {
    fn new(source: CheckoutSourceContext, summary: ChangeRequestSummary) -> Arc<Self> {
        Arc::new(Self {
            source: Mutex::new(source),
            result: Mutex::new(Ok(Some(summary))),
            resolves: AtomicUsize::new(0),
            inspected_cwds: Mutex::new(Vec::new()),
        })
    }

    fn inspected_cwds(&self) -> Vec<PathBuf> {
        self.inspected_cwds.lock().unwrap().clone()
    }

    fn set_summary(&self, summary: ChangeRequestSummary) {
        *self.result.lock().unwrap() = Ok(Some(summary));
    }

    fn set_error(&self, error: ChangeRequestError) {
        *self.result.lock().unwrap() = Err(error);
    }

    fn resolves(&self) -> usize {
        self.resolves.load(Ordering::Acquire)
    }
}

#[async_trait]
impl CheckoutChangeRequestLookup for ScriptedLookup {
    async fn inspect_checkout(
        &self,
        cwd: &Path,
    ) -> Result<CheckoutSourceContext, ChangeRequestError> {
        self.inspected_cwds.lock().unwrap().push(cwd.to_path_buf());
        Ok(self.source.lock().unwrap().clone())
    }

    async fn resolve_github_source(
        &self,
        _source: &CheckoutSourceContext,
    ) -> Result<Option<ChangeRequestSummary>, ChangeRequestError> {
        self.resolves.fetch_add(1, Ordering::AcqRel);
        self.result.lock().unwrap().clone()
    }
}

fn fast_timing() -> Timing {
    Timing {
        with_change_request_ttl: Duration::from_millis(40),
        without_change_request_ttl: Duration::from_millis(30),
        failure_initial_backoff: Duration::from_millis(40),
        failure_max_backoff: Duration::from_millis(120),
        context_poll_interval: Duration::from_millis(10),
        default_branch_ttl: Duration::from_secs(60),
        git_event_settle: Duration::from_millis(5),
    }
}

fn slow_timing() -> Timing {
    Timing {
        with_change_request_ttl: Duration::from_secs(60),
        without_change_request_ttl: Duration::from_secs(60),
        failure_initial_backoff: Duration::from_secs(60),
        failure_max_backoff: Duration::from_secs(60),
        context_poll_interval: Duration::from_millis(10),
        default_branch_ttl: Duration::from_secs(60),
        git_event_settle: Duration::from_millis(5),
    }
}

fn git_repo(root: &Path, branch: &str) -> (PathBuf, String) {
    let path = root.join("repo");
    std::fs::create_dir_all(&path).unwrap();
    let run = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&path)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&["init", "-q", "-b", branch]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    run(&["commit", "--allow-empty", "-q", "-m", "init"]);
    let head = run(&["rev-parse", "HEAD"]);
    assert_eq!(head.len(), 40, "a real HEAD OID");
    (path, head)
}

fn source_for(cwd: &Path, branch: &str) -> CheckoutSourceContext {
    CheckoutSourceContext {
        checkout_root: cwd.to_path_buf(),
        branch: BranchHeadContext::resolve(
            branch,
            Some(&format!("origin/{branch}")),
            Some("origin"),
            Some("git@github.com:acme/zeron.git"),
        ),
        default_branch: Some("main".into()),
    }
}

fn summary(head: &str, ci: CiState, state: ChangeRequestState) -> ChangeRequestSummary {
    ChangeRequestSummary {
        provider: "generic".into(),
        number: 7,
        title: "The change".into(),
        url: "https://forge.example/acme/zeron/7".into(),
        state,
        base_ref: "main".into(),
        head_ref: "feature/wait".into(),
        head_ref_oid: head.into(),
        signals: Some(ChangeRequestSignals {
            review_decision: Default::default(),
            review_requested_of_viewer: None,
            ci,
        }),
    }
}

async fn call(tools: &Tools, name: &str, args: Value) -> Value {
    tools
        .call(name, args)
        .await
        .unwrap_or_else(|error| panic!("{name} failed: {error}"))
}

async fn refused(tools: &Tools, name: &str, args: Value) -> String {
    tools
        .call(name, args)
        .await
        .expect_err("the call should have been refused")
        .to_string()
}

async fn start_wait_rig(
    rig: &mut Rig,
    branch: &str,
    timing: Timing,
) -> (String, String, String, Tools, Arc<ScriptedLookup>) {
    let (repo, head) = git_repo(&rig.root, branch);
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "wait", WAIT_YAML, "# Wait\n");
    rig.core
        .workspace
        .set_chat_cwd(&chat, &repo.to_string_lossy())
        .expect("set chat cwd");
    let lookup = ScriptedLookup::new(
        source_for(&repo, branch),
        summary(&head, CiState::Pending, ChangeRequestState::Open),
    );
    rig.install_lookup(lookup.clone(), timing);
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "wait",
            "criteria": ["the change is landed"],
        }),
    )
    .await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");
    assert_eq!(
        started["run"]["cwd"],
        repo.to_string_lossy().as_ref(),
        "the run records its checkout"
    );
    (
        chat.clone(),
        repo.to_string_lossy().into_owned(),
        head,
        rig.tools(&chat),
        lookup,
    )
}

async fn start_ci_wait(
    tools: &Tools,
    branch: &str,
    head: Option<&str>,
    reason: &str,
    expires_in_secs: Option<u64>,
) -> Value {
    let mut args = json!({
        "action": "start",
        "kind": "ci",
        "expect": "ci-passed",
        "reason": reason,
        "branch": branch,
    });
    if let Some(head) = head {
        args["headOid"] = json!(head);
    }
    if let Some(secs) = expires_in_secs {
        args["expiresInSecs"] = json!(secs);
    }
    call(tools, "workflow_wait", args).await
}

/// Acceptance 1 + 5: declare a `ci-passed` wait with the head defaulting to the
/// run checkout's HEAD, end the turn, see it in `workflow_state.wait` and the
/// chat's `waitingOn` label, then be woken exactly once when that head's checks
/// pass with head + rollup evidence — and no status read forces a forge call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ci_pass_wait_pins_the_head_wakes_once_and_is_visible() {
    let mut rig = Rig::new();
    let (chat, repo, head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/wait", fast_timing()).await;
    let reason = "waiting for CI on the published head";

    let started = start_ci_wait(&tools, "feature/wait", None, reason, None).await;
    assert_eq!(started["wait"]["status"], "open", "{started}");
    assert_eq!(started["wait"]["kind"], "changeRequestCi", "{started}");
    assert_eq!(
        started["wait"]["subject"]["headOid"],
        head.as_str(),
        "{started}"
    );
    assert!(
        started["note"].as_str().unwrap().contains(&head),
        "the reply states the pinned head: {started}"
    );
    let wait_id = started["wait"]["id"].as_str().unwrap().to_string();

    // Visible in workflow_state.wait/waits with reason and evidence-bearing row.
    let state = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(state["run"]["wait"]["id"], wait_id.as_str(), "{state}");
    assert_eq!(state["run"]["wait"]["reason"], reason, "{state}");
    assert_eq!(state["run"]["wait"]["expect"], "ci-passed", "{state}");
    assert_eq!(
        state["run"]["waits"].as_array().map(Vec::len),
        Some(1),
        "{state}"
    );

    // Waiting label on the chat once its turn ends: dispatch a quick turn in
    // the run's chat and let it settle Idle.
    rig.core
        .sessions
        .dispatch(&chat, HarnessId::Mock, turn_in("check in", &repo), None)
        .await
        .expect("dispatch");
    rig.wait_for("the chat to end its turn with the wait label", |rig| {
        rig.core
            .sessions
            .session_status(&chat)
            .and_then(|session| {
                (session.status == SessionStatus::Idle)
                    .then_some(session.waiting)
                    .flatten()
                    .map(|waiting| waiting.on)
            })
            .is_some_and(|on| {
                on.iter().any(|on| {
                    on.kind == WaitingKind::WorkflowWait && on.label == reason && on.id == wait_id
                })
            })
    })
    .await;

    // Wait until the watcher has observed the pending head before changing it.
    rig.wait_state(&tools, "the watcher to observe pending CI", |state| {
        state["run"]["wait"]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("CI pending") && observed.contains(&head))
    })
    .await;

    // The checks pass on the pinned head.
    lookup.set_summary(summary(&head, CiState::Passed, ChangeRequestState::Open));
    rig.wait_for("the CI pass wake", |rig| {
        rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on") && prompt.contains(&head))
    })
    .await;
    let wakes: Vec<String> = rig
        .runs()
        .into_iter()
        .filter(|prompt| prompt.contains("CI passed on"))
        .collect();
    assert_eq!(wakes.len(), 1, "exactly one wake: {wakes:?}");
    assert!(
        wakes[0].contains(head.as_str()) && wakes[0].contains("CI passed"),
        "the wake carries head + rollup evidence: {}",
        wakes[0]
    );
    assert!(
        wakes[0].contains(reason),
        "the wake says what was waited on: {}",
        wakes[0]
    );

    let final_state = rig
        .wait_state(&tools, "the wait to close satisfied", |state| {
            state["run"]["wait"].is_null() && state["run"]["waits"][0]["status"] == "satisfied"
        })
        .await;
    let row = &final_state["run"]["waits"][0];
    assert_eq!(row["status"], "satisfied", "{final_state}");
    assert!(
        row["evidence"]
            .as_str()
            .is_some_and(|evidence| evidence.contains(&head) && evidence.contains("CI passed")),
        "{final_state}"
    );
    assert!(
        row["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains(&head) && observed.contains("CI passed")),
        "{final_state}"
    );

    // The waiting label clears once the wait resolves.
    rig.wait_for("the waiting label to clear", |rig| {
        rig.core
            .sessions
            .session_status(&chat)
            .and_then(|session| session.waiting)
            .is_none_or(|waiting| {
                !waiting
                    .on
                    .iter()
                    .any(|on| on.kind == WaitingKind::WorkflowWait)
            })
    })
    .await;

    // Status reads the closed row too, and the wake is not repeated.
    let status = call(&tools, "workflow_wait", json!({ "action": "status" })).await;
    assert_eq!(status["open"], false, "{status}");
    assert_eq!(status["wait"]["status"], "satisfied", "{status}");
    tokio::time::sleep(Duration::from_millis(250)).await;
    let still: Vec<String> = rig
        .runs()
        .into_iter()
        .filter(|prompt| prompt.contains("CI passed on"))
        .collect();
    assert_eq!(still.len(), 1, "no duplicate wake: {still:?}");
    assert!(lookup.resolves() >= 1);
}

/// Issue #1004: a run started on a `~`-spelled checkout persists the resolved
/// absolute folder; a legacy run still storing `~` has its wait's head read,
/// subject stored and watcher checkout resolved before Git sees them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tilde_cwd_is_resolved_for_a_wait_and_its_watcher() {
    let mut rig = Rig::new();
    let chat = rig.chat("ada").await;
    let (repo, head) = git_repo(&rig.home("ada"), "feature/tilde");
    let tilde_repo = "~/.zeron/bots/ada/repo";
    rig.write_template("ada", "wait", WAIT_YAML, "# Wait\n");
    rig.core
        .workspace
        .set_chat_cwd(&chat, tilde_repo)
        .expect("set chat cwd to a ~-spelled checkout");
    let lookup = ScriptedLookup::new(
        source_for(&repo, "feature/tilde"),
        summary(&head, CiState::Pending, ChangeRequestState::Open),
    );
    rig.install_lookup(lookup.clone(), fast_timing());
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "wait",
            "criteria": ["the tilde checkout resolves"],
        }),
    )
    .await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");
    assert_eq!(
        started["run"]["cwd"].as_str(),
        Some(repo.to_string_lossy().as_ref()),
        "the run persists the resolved absolute cwd: {started}"
    );
    let run_id = started["run"]["id"].as_str().expect("a run id").to_string();
    // Simulate a run written before runs resolved their cwd at start.
    rig.core
        .doc_host
        .workflows()
        .expect("the workflow ledger")
        .set_cwd(&run_id, tilde_repo, chrono::Utc::now())
        .expect("store a legacy ~ cwd");

    let wait = start_ci_wait(
        &tools,
        "feature/tilde",
        None,
        "waiting on a legacy ~ checkout",
        None,
    )
    .await;
    assert_eq!(
        wait["wait"]["subject"]["headOid"], head.as_str(),
        "the HEAD was read through the resolved cwd: {wait}"
    );
    assert_eq!(
        wait["wait"]["subject"]["cwd"].as_str(),
        Some(repo.to_string_lossy().as_ref()),
        "the wait stores the resolved absolute cwd: {wait}"
    );
    rig.wait_state(&tools, "the watcher to inspect the resolved checkout", |state| {
        state["run"]["wait"]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("CI pending"))
    })
    .await;
    let inspected = lookup.inspected_cwds();
    assert!(
        inspected.iter().any(|cwd| cwd == &repo),
        "the watcher inspected the resolved checkout: {inspected:?}"
    );
    assert!(
        inspected
            .iter()
            .all(|cwd| cwd.is_absolute() && !cwd.to_string_lossy().starts_with('~')),
        "no raw `~` path reached the watcher: {inspected:?}"
    );
}

/// `workflow_wait status` reads the watcher's cached observation and does not
/// force a fresh provider call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_status_reads_the_watchers_cache_without_a_fresh_forge_call() {
    let mut rig = Rig::new();
    let (_chat, _repo, head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/cache", slow_timing()).await;
    start_ci_wait(&tools, "feature/cache", Some(&head), "checking cache", None).await;
    rig.wait_state(&tools, "the watcher's first observation", |state| {
        state["run"]["wait"]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("CI pending"))
    })
    .await;
    let before = lookup.resolves();
    for _ in 0..3 {
        let status = call(&tools, "workflow_wait", json!({ "action": "status" })).await;
        assert_eq!(status["wait"]["status"], "open", "{status}");
        assert!(
            status["lastObserved"]
                .as_str()
                .is_some_and(|observed| observed.contains("CI pending")),
            "{status}"
        );
        assert!(
            status["note"]
                .as_str()
                .is_some_and(|note| note.contains("no fresh forge call")),
            "{status}"
        );
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        lookup.resolves(),
        before,
        "status forced no fresh provider call"
    );
    // Cancel disarms cleanly.
    call(
        &tools,
        "workflow_wait",
        json!({ "action": "cancel", "reason": "test cleanup" }),
    )
    .await;
}

/// Acceptance 2: a head change supersedes the wait with old/new head evidence,
/// and a green check on another head never satisfies it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_head_change_supersedes_and_a_green_old_head_never_satisfies() {
    let mut rig = Rig::new();
    let (_chat, _repo, old_head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/head", fast_timing()).await;
    let new_head = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string();
    assert_ne!(old_head, new_head);
    start_ci_wait(
        &tools,
        "feature/head",
        Some(&old_head),
        "waiting on old head",
        None,
    )
    .await;
    rig.wait_state(&tools, "the old head observed pending", |state| {
        state["run"]["wait"]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains(&old_head))
    })
    .await;
    // The branch moves, and the new head is green: that is not the pinned head.
    lookup.set_summary(summary(
        &new_head,
        CiState::Passed,
        ChangeRequestState::Open,
    ));
    rig.wait_for("the supersede wake", |rig| {
        rig.runs().iter().any(|prompt| {
            prompt.contains("superseded")
                && prompt.contains(&old_head)
                && prompt.contains(&new_head)
        })
    })
    .await;
    let state = rig
        .wait_state(&tools, "the wait superseded", |state| {
            state["run"]["waits"][0]["status"] == "superseded"
        })
        .await;
    let row = &state["run"]["waits"][0];
    assert_eq!(row["status"], "superseded", "{state}");
    let evidence = row["evidence"].as_str().unwrap();
    assert!(
        evidence.contains(&old_head) && evidence.contains(&new_head),
        "old/new head evidence: {evidence}"
    );
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on")),
        "a green check on a changed head is not a pass"
    );

    // A second wait pinned to the new head sees a green check on the old head:
    // it must supersede, never satisfy.
    let lookup2 = ScriptedLookup::new(
        source_for(Path::new(&_repo), "feature/head"),
        summary(&old_head, CiState::Passed, ChangeRequestState::Open),
    );
    rig.install_lookup(lookup2.clone(), fast_timing());
    start_ci_wait(
        &tools,
        "feature/head",
        Some(&new_head),
        "waiting on new head",
        None,
    )
    .await;
    rig.wait_for("the second supersede wake", |rig| {
        rig.runs()
            .iter()
            .filter(|prompt| prompt.contains("superseded"))
            .count()
            >= 2
    })
    .await;
    let state = rig
        .wait_state(&tools, "the second wait superseded", |state| {
            state["run"]["waits"].as_array().is_some_and(|waits| {
                waits.iter().filter(|w| w["status"] == "superseded").count() == 2
            })
        })
        .await;
    assert!(
        state["run"]["waits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|wait| wait["status"] != "satisfied"),
        "{state}"
    );
}

/// Acceptance 3: CI failure wakes with failure evidence distinct from
/// satisfaction; `NoChecks` and `Unknown` never satisfy `ci-passed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ci_failure_is_distinct_and_no_checks_or_unknown_never_pass() {
    let mut rig = Rig::new();
    let (_chat, _repo, head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/fail", fast_timing()).await;
    lookup.set_summary(summary(&head, CiState::Failed, ChangeRequestState::Open));
    start_ci_wait(
        &tools,
        "feature/fail",
        Some(&head),
        "waiting for CI, expecting pass",
        None,
    )
    .await;
    rig.wait_for("the failure wake", |rig| {
        rig.runs().iter().any(|prompt| {
            prompt.contains("CI failed on")
                && prompt.contains(&head)
                && prompt.contains("failure wake")
        })
    })
    .await;
    let state = rig
        .wait_state(&tools, "the failed wait closed", |state| {
            state["run"]["waits"][0]["status"] == "failed"
        })
        .await;
    let row = &state["run"]["waits"][0];
    assert_eq!(row["status"], "failed", "{state}");
    assert!(
        row["evidence"]
            .as_str()
            .is_some_and(|evidence| evidence.contains("CI failed") && evidence.contains(&head)),
        "{state}"
    );
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on")),
        "failure is not reported as a pass"
    );

    // NoChecks then Unknown never satisfy ci-passed; the deadline makes the
    // unreadable/unreported state visible as a timeout with last observed.
    lookup.set_summary(summary(&head, CiState::NoChecks, ChangeRequestState::Open));
    start_ci_wait(
        &tools,
        "feature/fail",
        Some(&head),
        "waiting for checks to appear",
        Some(1),
    )
    .await;
    rig.wait_state(&tools, "NoChecks observed", |state| {
        state["run"]["waits"][1]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("No checks reported"))
    })
    .await;
    lookup.set_summary(summary(&head, CiState::Unknown, ChangeRequestState::Open));
    rig.wait_state(&tools, "Unknown observed", |state| {
        state["run"]["waits"][1]["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("CI unavailable"))
    })
    .await;
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on")),
        "NoChecks/Unknown never satisfy ci-passed"
    );
    rig.wait_for("the timeout wake", |rig| {
        rig.runs()
            .iter()
            .any(|prompt| prompt.contains("timed out") && prompt.contains("Last observed"))
    })
    .await;
    let state = rig
        .wait_state(&tools, "the wait timed out", |state| {
            state["run"]["waits"][1]["status"] == "timedOut"
        })
        .await;
    let row = &state["run"]["waits"][1];
    assert_eq!(row["status"], "timedOut", "{state}");
    assert!(
        row["evidence"].as_str().is_some_and(
            |evidence| evidence.contains("timed out") && evidence.contains("last observed")
        ),
        "{state}"
    );
    assert!(
        row["lastObserved"]
            .as_str()
            .is_some_and(|observed| observed.contains("CI unavailable")),
        "{state}"
    );
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on"))
    );
}

/// Acceptance 4: an unreadable forge degrades to a visible timeout — never
/// silent success or a silent hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forge_unreadable_wait_degrades_to_a_visible_timeout() {
    let mut rig = Rig::new();
    let (_chat, _repo, head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/unreadable", fast_timing()).await;
    lookup.set_error(ChangeRequestError::Authentication);
    start_ci_wait(
        &tools,
        "feature/unreadable",
        Some(&head),
        "waiting on an unreadable forge",
        Some(1),
    )
    .await;
    rig.wait_for("the timeout wake", |rig| {
        rig.runs()
            .iter()
            .any(|prompt| prompt.contains("timed out") && prompt.contains("unreadable"))
    })
    .await;
    let state = rig
        .wait_state(&tools, "the unreadable wait timed out", |state| {
            state["run"]["waits"][0]["status"] == "timedOut"
        })
        .await;
    let row = &state["run"]["waits"][0];
    assert_eq!(row["status"], "timedOut", "{state}");
    assert_ne!(row["status"], "satisfied");
    assert!(
        row["evidence"].as_str().is_some_and(|evidence| {
            evidence.contains("timed out") && evidence.contains("unreadable")
        }),
        "{state}"
    );
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on")),
        "an unreadable forge is never a silent pass"
    );
}

/// Acceptance 7 (stage move + cancel) and the concurrent-waits decision: a
/// second wait on the same kind+subject is refused by name, different subjects
/// are allowed up to the small cap, cancel disarms one or all, and a stage move
/// disarms with no stray wake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_duplicate_and_stage_move_disarm_the_watcher() {
    let mut rig = Rig::new();
    let (_chat, _repo, head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/disarm", fast_timing()).await;
    let first = start_ci_wait(&tools, "feature/disarm", Some(&head), "first wait", None).await;
    let first_id = first["wait"]["id"].as_str().unwrap().to_string();
    // Same kind + subject refused by name.
    let refusal = refused(
        &tools,
        "workflow_wait",
        json!({
            "action": "start",
            "kind": "ci",
            "expect": "ci-passed",
            "reason": "duplicate",
            "branch": "feature/disarm",
            "headOid": head,
        }),
    )
    .await;
    assert!(
        refusal.contains("already") && refusal.contains(&first_id),
        "{refusal}"
    );

    // A different subject (an event wait) is allowed concurrently.
    let event = call(
        &tools,
        "workflow_wait",
        json!({
            "action": "start",
            "kind": "event",
            "expect": "event",
            "reason": "also waiting for deploy",
            "source": "deploy",
            "filters": [{ "field": "env", "is": "prod" }],
        }),
    )
    .await;
    let event_id = event["wait"]["id"].as_str().unwrap().to_string();
    let status = call(&tools, "workflow_wait", json!({ "action": "status" })).await;
    assert_eq!(
        status["waits"].as_array().map(Vec::len),
        Some(2),
        "{status}"
    );

    // Cancel one by id; the other stays open.
    let cancelled = call(
        &tools,
        "workflow_wait",
        json!({ "action": "cancel", "wait": first_id, "reason": "no longer waiting on CI" }),
    )
    .await;
    assert_eq!(cancelled["wait"]["status"], "cancelled", "{cancelled}");
    assert!(
        cancelled["wait"]["evidence"]
            .as_str()
            .is_some_and(|evidence| evidence.contains("no longer waiting on CI")),
        "{cancelled}"
    );
    assert_eq!(
        cancelled["run"]["waits"][1]["status"], "open",
        "{cancelled}"
    );
    let status = call(&tools, "workflow_wait", json!({ "action": "status" })).await;
    assert_eq!(status["wait"]["id"], event_id.as_str(), "{status}");
    // Cancel all remaining.
    call(
        &tools,
        "workflow_wait",
        json!({ "action": "cancel", "reason": "done testing cancel" }),
    )
    .await;

    // Fill the small concurrent cap with distinct event subjects; the next is
    // refused by name.
    for i in 0..zeron_engine::workflows::MAX_OPEN_WAITS {
        let started = call(
            &tools,
            "workflow_wait",
            json!({
                "action": "start",
                "kind": "event",
                "expect": "event",
                "reason": format!("waiting for event {i}"),
                "source": format!("src-{i}"),
            }),
        )
        .await;
        assert_eq!(started["wait"]["status"], "open", "{started}");
    }
    let refusal = refused(
        &tools,
        "workflow_wait",
        json!({
            "action": "start",
            "kind": "event",
            "expect": "event",
            "reason": "one too many",
            "source": "src-overflow",
        }),
    )
    .await;
    assert!(refusal.contains("open waits"), "{refusal}");
    call(
        &tools,
        "workflow_wait",
        json!({ "action": "cancel", "reason": "clear cap waits" }),
    )
    .await;

    // A stage move supersedes an open wait, and a later green check never wakes.
    start_ci_wait(
        &tools,
        "feature/disarm",
        Some(&head),
        "waiting before stage move",
        None,
    )
    .await;
    let moved = call(&tools, "advance", json!({ "stage": "done" })).await;
    assert_eq!(moved["run"]["stage"], "done", "{moved}");
    assert_eq!(moved["run"]["wait"], Value::Null, "{moved}");
    let open_row = moved["run"]["waits"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(open_row["status"], "superseded", "{moved}");
    assert!(
        open_row["evidence"]
            .as_str()
            .is_some_and(|evidence| evidence.contains("stage moved")),
        "{moved}"
    );
    lookup.set_summary(summary(&head, CiState::Passed, ChangeRequestState::Open));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on")),
        "a superseded wait never fires into a later stage"
    );
}

/// Acceptance 8: a posted event matching source + filters satisfies an `Event`
/// wait and wakes with the event fields as evidence; a non-matching event does
/// not. Also checks the `At` kind fires when due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_event_wait_matches_source_and_filters_and_an_at_wait_fires_when_due() {
    let mut rig = Rig::new();
    let (_chat, _repo, _head, tools, lookup) =
        start_wait_rig(&mut rig, "feature/event", fast_timing()).await;
    let wait = call(
        &tools,
        "workflow_wait",
        json!({
            "action": "start",
            "kind": "event",
            "expect": "event",
            "reason": "waiting for the prod deploy event",
            "source": "deploy",
            "filters": [{ "field": "env", "is": "prod" }],
        }),
    )
    .await;
    let wait_id = wait["wait"]["id"].as_str().unwrap().to_string();

    // Non-matching event: same source, wrong filter value — stays open.
    let skipped = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-nonmatch",
                "source": "deploy",
                "fields": { "env": "staging", "version": "1.2.3" },
                "body": "staged",
            }),
        )
        .await
        .expect("post event");
    assert!(
        skipped["workflowWaits"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{skipped}"
    );
    let state = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(state["run"]["wait"]["id"], wait_id.as_str(), "{state}");
    assert_eq!(state["run"]["wait"]["status"], "open", "{state}");

    // Matching event satisfies it and carries the fields as evidence.
    let matched = rig
        .rpc(
            methods::POST_AUTOMATION_EVENT,
            json!({
                "eventId": "evt-match",
                "source": "deploy",
                "fields": { "env": "prod", "version": "1.2.3" },
                "body": "deployed",
            }),
        )
        .await
        .expect("post event");
    assert_eq!(
        matched["workflowWaits"],
        json!([wait_id]),
        "the matching event closed the wait: {matched}"
    );
    rig.wait_for("the event wake", |rig| {
        rig.runs().iter().any(|prompt| {
            prompt.contains("deployed")
                && prompt.contains("env=prod")
                && prompt.contains("version=1.2.3")
        })
    })
    .await;
    let state = rig
        .wait_state(&tools, "the event wait satisfied", |state| {
            state["run"]["waits"][0]["status"] == "satisfied"
        })
        .await;
    let evidence = state["run"]["waits"][0]["evidence"].as_str().unwrap();
    assert!(
        evidence.contains("deploy")
            && evidence.contains("env=prod")
            && evidence.contains("version=1.2.3"),
        "event fields in evidence: {evidence}"
    );

    // `At` wait due immediately.
    let due = call(
        &tools,
        "workflow_wait",
        json!({
            "action": "start",
            "kind": "at",
            "expect": "due",
            "reason": "waiting for a due instant",
            "at": (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339(),
        }),
    )
    .await;
    assert_eq!(due["wait"]["kind"], "at", "{due}");
    rig.wait_for("the at wait wake", |rig| {
        rig.runs().iter().any(|prompt| prompt.contains("due at"))
    })
    .await;
    let state = rig
        .wait_state(&tools, "the at wait satisfied", |state| {
            state["run"]["waits"][1]["status"] == "satisfied"
        })
        .await;
    assert_eq!(state["run"]["waits"][1]["status"], "satisfied", "{state}");
    let _ = lookup;
}

/// Acceptance 6: a restart with an open wait re-arms the watcher and wakes
/// exactly once on resolution, with no duplicate wake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_rearms_an_open_wait_and_wakes_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat, head, lookup);
    {
        let mut rig = Rig::at(&path);
        let (c, _repo, h, tools, l) =
            start_wait_rig(&mut rig, "feature/restart", fast_timing()).await;
        chat = c;
        head = h;
        lookup = l;
        start_ci_wait(
            &tools,
            "feature/restart",
            Some(&head),
            "waiting across the restart",
            None,
        )
        .await;
        rig.wait_state(&tools, "the watcher armed before shutdown", |state| {
            state["run"]["wait"]["lastObserved"]
                .as_str()
                .is_some_and(|observed| observed.contains("CI pending"))
        })
        .await;
        rig.core.shutdown().await;
    }

    // Restart on the same profile with the same open wait in the ledger. The
    // head is now green.
    let mut rig = Rig::at(&path);
    lookup.set_summary(summary(&head, CiState::Passed, ChangeRequestState::Open));
    let service = CheckoutChangeRequests::with_timing(
        rig.core.repos.clone(),
        &rig.core.device_id,
        lookup.clone(),
        fast_timing(),
    );
    rig.core.set_change_requests(service);
    rig.wait_for("the restarted watcher's wake", |rig| {
        rig.runs()
            .iter()
            .any(|prompt| prompt.contains("CI passed on") && prompt.contains(&head))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let wakes: Vec<String> = rig
        .runs()
        .into_iter()
        .filter(|prompt| prompt.contains("CI passed on"))
        .collect();
    assert_eq!(
        wakes.len(),
        1,
        "exactly one wake after restart re-arm: {wakes:?}"
    );
    let tools = rig.tools(&chat);
    let state = rig
        .wait_state(&tools, "the wait closed after restart", |state| {
            state["run"]["waits"][0]["status"] == "satisfied"
        })
        .await;
    assert_eq!(state["run"]["waits"][0]["status"], "satisfied", "{state}");
    assert_eq!(state["run"]["wait"], Value::Null, "{state}");
}

fn turn_in(prompt: &str, cwd: &str) -> RunRequest {
    RunRequest {
        reply_to: None,
        mcp: None,
        prompt: prompt.into(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: cwd.into(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: Default::default(),
        plan: false,
        code_mode: false,
        zeron_mcp_only: false,
        attachments: Vec::new(),
        resume: None,
        worktree: None,
        env: Default::default(),
        extra_mcp: Vec::new(),
    }
}
