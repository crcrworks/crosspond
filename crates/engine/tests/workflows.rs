//! Workflows end to end: a task walks `implement → review → fix ×2 →
//! merge-proposal → merge → done` through the engine's MCP tools, the loop counts land
//! in a durable ledger, an engine restart mid-run resumes at the same stage with
//! the same counts, and the frozen acceptance criteria cannot be rewritten
//! (issue #46, ADR 0021).
//!
//! These run against a real `EngineCore` (registry, doc host, sessions, the
//! workflow ledger) over the in-memory IPC transport, with the agent-scoped
//! client the tools use, so every assertion goes through the same path a bot's
//! run does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use tempfile::TempDir;

use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::workflow_publish::{
    LocalIntegrationRequest, PublishFailure, PublishReceipt, PublishRequest,
};
use zeron_engine::{EngineCore, ForgePublisher, HarnessRegistry, PublishRetryPolicy};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::workflow::{
    ChildOutcome, PublicationStep, PublishStep, WaitKind, WaitStatus,
};
use zeron_proto::{
    AgentEvent, BotBinding, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest,
    SteeringMode,
};
use zeron_rpc::methods;

/// The forge the tests script (issue #292): it records what the engine asked
/// it to write and answers with a URL, so a whole run can be walked to `done`
/// without a network — and a test can refuse the next write to check that the
/// move it gated is refused instead.
#[derive(Default)]
struct RecordingForge {
    published: Mutex<Vec<PublishRequest>>,
    /// Reasons the next writes fail with, newest last (a queue: `pop` from the
    /// back is the next one).
    failures: Mutex<Vec<String>>,
    /// Reasons the next writes find nowhere to publish to (ADR 0061), in the
    /// same order: the gate's `on_unavailable` decides what that means.
    unavailable: Mutex<Vec<String>>,
    /// The pull request URLs the person has merged (issue #354): what
    /// `pull_request_merged` answers `true` for.
    merged: Mutex<Vec<String>>,
    /// Kept empty: the engine no longer executes a merge (issue #844), so a
    /// test asserting this is empty proves no engine merge call was made.
    merges: Mutex<Vec<String>>,
    /// The local-ff integration requests the engine made when the run's
    /// template selected `integration: local-ff` (issue #1146).
    local_integrations: Mutex<Vec<LocalIntegrationRequest>>,
    /// When set, an unexpanded (`~`-prefixed or relative) cwd is answered as
    /// `RepositoryUnavailable` — what `GitHubForge` does when the engine hands
    /// it a literal `~` path instead of resolving the run's folder (issue
    /// #991).
    refuse_unexpanded_cwd: Mutex<bool>,
    counter: Mutex<u32>,
}

impl RecordingForge {
    fn requests(&self) -> Vec<PublishRequest> {
        self.published.lock().unwrap().clone()
    }

    /// Refuse the next forge write with `reason`.
    fn refuse_next(&self, reason: &str) {
        self.failures.lock().unwrap().push(reason.to_string());
    }

    /// Make the next forge write find nowhere to publish to, as a run with no
    /// checkout does.
    fn unavailable_next(&self, reason: &str) {
        self.unavailable.lock().unwrap().push(reason.to_string());
    }

    /// The person merged `url` on the forge (issue #354): the read the engine
    /// makes of a `confirm` run's published pull request answers `true` for it.
    fn merge(&self, url: &str) {
        self.merged.lock().unwrap().push(url.to_string());
    }

    /// The engine merge calls recorded: always empty since issue #844 moved
    /// merge execution to the agent's `merge` stage.
    fn merges(&self) -> Vec<String> {
        self.merges.lock().unwrap().clone()
    }

    /// The local-ff integrations the merge stage asked for (issue #1146).
    fn local_integrations(&self) -> Vec<LocalIntegrationRequest> {
        self.local_integrations.lock().unwrap().clone()
    }

    /// Make the forge behave like the real one before issue #991's fix: a cwd
    /// still spelled with `~` (or relative) cannot be inspected and answers
    /// `Unavailable` (`RepositoryUnavailable`).
    fn refuse_unexpanded_cwd(&self) {
        *self.refuse_unexpanded_cwd.lock().unwrap() = true;
    }
}

#[async_trait]
impl ForgePublisher for RecordingForge {
    async fn publish(&self, request: PublishRequest) -> Result<PublishReceipt, PublishFailure> {
        self.published.lock().unwrap().push(request.clone());
        if let Some(reason) = self.unavailable.lock().unwrap().pop() {
            return Err(PublishFailure::Unavailable(reason));
        }
        if let Some(reason) = self.failures.lock().unwrap().pop() {
            return Err(PublishFailure::Failed(reason));
        }
        if *self.refuse_unexpanded_cwd.lock().unwrap()
            && request.cwd.as_deref().is_none_or(|cwd| {
                !cwd.is_absolute() || cwd.as_os_str().to_string_lossy().starts_with('~')
            })
        {
            return Err(PublishFailure::Unavailable(
                "RepositoryUnavailable: the run's cwd was not resolved".into(),
            ));
        }
        // The issue the run is filed as is one per run, as the pull request is
        // one per branch: a retried start adopts it rather than filing twice,
        // exactly as `GitHubForge` does (issue #362). A reference in the run's
        // own words is the issue it works on, so the scripted forge adopts what
        // the run named instead of filing beside it.
        //
        // It reads `request.references` — never the composed title/body — and
        // scans *every* `#`, which is what the real forge does. The first
        // version of this double looked at `text.find('#')` (the first hash
        // only, which is a Markdown heading in the composed body) and so filed
        // an issue where `GitHubForge` adopted its own provenance footer: the
        // double has to be at least as strict as the real thing to catch that
        // (issue #362, review round 1).
        if request.step == zeron_proto::workflow::PublishStep::Issue {
            // The engine's own composition must never reach the adoption scan:
            // if it does, a provenance footer naming an issue number becomes a
            // "reference" and the run adopts it instead of filing (issue #362,
            // review round 1). Guarding it here means a regression fails the
            // whole integration suite, not only the forge's unit tests.
            for reference in &request.references {
                assert!(
                    !reference.contains("Published by crosspond's engine"),
                    "the engine's composed text reached the adoption scan: {reference}"
                );
            }
            let named = request.references.iter().find_map(|text| {
                text.match_indices('#').find_map(|(index, _)| {
                    let before = &text[..index];
                    // A bare reference, or `acme/zeron#N`: what the real forge
                    // adopts. A hash glued to another word is a Git ref.
                    let named = if before.is_empty()
                        || before
                            .ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | ','))
                    {
                        ""
                    } else {
                        before
                            .rsplit(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | ','))
                            .next()
                            .unwrap_or_default()
                    };
                    if !named.is_empty() && !named.eq_ignore_ascii_case("acme/zeron") {
                        return None;
                    }
                    text[index + 1..]
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect::<String>()
                        .parse::<u64>()
                        .ok()
                        .filter(|number| *number != 0)
                })
            });
            let (number, detail) = match named {
                Some(number) => (
                    number,
                    format!("scripted adopt of #{number} (the run names it)"),
                ),
                None => (9, "scripted publish-issue".to_string()),
            };
            let url = format!("https://github.com/acme/zeron/issues/{number}");
            return Ok(PublishReceipt {
                detail: format!("{detail} ({url})"),
                url,
                number: Some(number),
                head_oid: None,
            });
        }
        let mut counter = self.counter.lock().unwrap();
        *counter += 1;
        let n = *counter;
        // One pull request per branch, however many gates publish to it: the
        // second `publish-pr` (a fix round) adopts it, exactly as `GitHubForge`
        // does (ADR 0061 §2).
        let head_oid = if request.step == zeron_proto::workflow::PublishStep::PullRequest {
            request
                .cwd
                .as_deref()
                .and_then(|cwd| {
                    std::process::Command::new("git")
                        .arg("-C")
                        .arg(cwd)
                        .args(["rev-parse", "HEAD"])
                        .output()
                        .ok()
                        .filter(|out| out.status.success())
                        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
                        .filter(|head| !head.is_empty())
                })
        } else {
            None
        };
        let url = match request.step {
            zeron_proto::workflow::PublishStep::Issue => unreachable!("handled above"),
            zeron_proto::workflow::PublishStep::PullRequest => {
                "https://github.com/acme/zeron/pull/1".to_string()
            }
            zeron_proto::workflow::PublishStep::Review => format!(
                "{}/#pullrequestreview-{n}",
                request.pull_request.clone().unwrap_or_default()
            ),
        };
        Ok(PublishReceipt {
            detail: format!("scripted {}", request.step.as_str()),
            url,
            number: None,
            head_oid,
        })
    }

    async fn pull_request_merged(&self, url: &str) -> Result<bool, PublishFailure> {
        Ok(self
            .merged
            .lock()
            .unwrap()
            .iter()
            .any(|merged| merged == url))
    }

    async fn integrate_local(
        &self,
        request: LocalIntegrationRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        self.local_integrations.lock().unwrap().push(request.clone());
        if let Some(reason) = self.unavailable.lock().unwrap().pop() {
            return Err(PublishFailure::Unavailable(reason));
        }
        if let Some(reason) = self.failures.lock().unwrap().pop() {
            return Err(PublishFailure::Failed(reason));
        }
        Ok(PublishReceipt {
            detail: format!("scripted local integration of `{}`", request.stage),
            url: format!("local:origin/main@{}", "a".repeat(40)),
            number: None,
            head_oid: Some("a".repeat(40)),
        })
    }
}

/// Records every prompt with the MCP environment its run was given, and answers
/// `done: <first line of the prompt>`. The environment is what decides which
/// tools a session is offered, so a test that builds an `Origin` by hand can
/// never show whether a real thread gets `workflow_state` (the reviewer's
/// finding on this issue): this harness reads the session's own marker.
struct Recorder {
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
    /// Every prompt with the working directory its request carried (issue
    /// #297): where a thread actually runs, not only what it was told.
    cwds: Arc<Mutex<Vec<(String, String)>>>,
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
        // Two models, so a test can route a child or a judge to another one
        // and see the difference in the ledger (issue #142).
        Ok(vec![
            Model {
                kind: Default::default(),
                default: true,
                id: "mock-1".into(),
                label: "Mock 1".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
                options: vec![],
            },
            Model {
                kind: Default::default(),
                default: false,
                id: "mock-2".into(),
                label: "Mock 2".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
                options: vec![],
            },
        ])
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
        self.cwds
            .lock()
            .unwrap()
            .push((request.prompt.clone(), request.cwd.clone()));
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: "done: the bot's answer".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("workflow".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

/// A checkout with a GitHub-shaped remote for `workflow_merge` to verify a
/// receipt URL against (issue #844). Idempotent so a second boot on the same
/// profile finds the same checkout.
fn init_test_repo(repo: &std::path::Path) {
    if repo.join(".git").is_dir() {
        return;
    }
    std::fs::create_dir_all(repo).expect("create test repo");
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git run");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["remote", "add", "origin", "https://github.com/acme/zeron.git"]);
    run(&[
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=Test",
        "commit",
        "--allow-empty",
        "-m",
        "init",
    ]);
}

struct Rig {
    core: EngineCore,
    /// The profile directory this rig assembled: the bots' homes hang under
    /// `<root>/bots/<id>` (issue #145).
    root: std::path::PathBuf,
    runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>,
    /// Every prompt with the working directory it ran in (issue #297).
    cwds: Arc<Mutex<Vec<(String, String)>>>,
    /// The forge every publish step in this rig writes to (issue #292).
    forge: Arc<RecordingForge>,
    /// The git checkout the bot's chats work in, with a GitHub remote (issue
    /// #844): `workflow_merge` verifies a receipt URL against it.
    repo: std::path::PathBuf,
    /// Kept alive for a rig that made its own directory; `None` for one on a
    /// directory the test owns (the same profile booted twice).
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

    /// An engine on a directory that is not this `Rig`'s to delete: what a
    /// second boot on the same profile is.
    fn at(path: &std::path::Path) -> Self {
        std::fs::create_dir_all(path).ok();
        let runs: Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>> = Arc::default();
        let cwds: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(Recorder {
            runs: runs.clone(),
            cwds: cwds.clone(),
        }));
        let core = EngineCore::assemble(path, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        // A port, so the run is stamped with the engine's MCP server: which
        // tools a session is offered is decided by that environment, and it is
        // what this file's marker tests read. (Nothing dials it.)
        core.sessions.set_ipc_port(27699);
        // Seconds of default waiting would make a thread test slow; the
        // machinery is the same, only tighter.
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
        let forge = Arc::new(RecordingForge::default());
        core.set_forge(forge.clone());
        let repo = path.join("repo");
        init_test_repo(&repo);
        Self {
            core,
            root: path.to_path_buf(),
            runs,
            cwds,
            forge,
            repo,
            _dir: None,
        }
    }

    /// The bot's home: its own folder on this device, where a workflow template
    /// is a file (`workflows/<id>.yaml`, issue #145).
    fn home(&self, bot: &str) -> std::path::PathBuf {
        // `BotStore::new(data_dir)` is `{data_dir}/bots`, and the profile's
        // device root is the directory this rig assembled on.
        let home = self.root.join("bots").join(bot);
        assert!(
            home.join("BOTS.md").exists(),
            "the bot's home is not at {}",
            home.display()
        );
        home
    }

    /// Write one workflow the way a bot would with its own file tools: the
    /// template and its procedure, side by side.
    fn write_template(&self, bot: &str, id: &str, yaml: &str, skill: &str) {
        let dir = self.home(bot).join("workflows");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.yaml")), yaml).unwrap();
        std::fs::write(dir.join(format!("{id}.md")), skill).unwrap();
    }

    /// Write the bundled `development` template into the bot's own
    /// `workflows/` with `mergeMode: confirm` (issue #379): a bot's file shadows
    /// the bundled template of the same id, so a test about the person's gate
    /// walks a template that declares it. Everything else is the bundled
    /// template, unchanged.
    fn write_confirm_development(&self, bot: &str) {
        let mut template = zeron_engine::workflows::development_template();
        template.merge_mode = zeron_proto::workflow::MergeMode::Confirm;
        let mut value = serde_json::to_value(&template).expect("the template as data");
        value.as_object_mut().expect("an object").remove("id");
        self.write_template(
            bot,
            "development",
            &serde_json::to_string_pretty(&value).expect("the template as YAML"),
            zeron_engine::workflows::DEVELOPMENT_SKILL,
        );
    }

    /// Write the bundled `development` template with local fast-forward
    /// integration (issue #1146), so the same stages walk with no pull request.
    fn write_local_development(&self, bot: &str) {
        let mut template = zeron_engine::workflows::development_template();
        template.integration = zeron_proto::workflow::Integration::LocalFastForward;
        let mut value = serde_json::to_value(&template).expect("the template as data");
        value.as_object_mut().expect("an object").remove("id");
        self.write_template(
            bot,
            "development",
            &serde_json::to_string_pretty(&value).expect("the template as YAML"),
            zeron_engine::workflows::DEVELOPMENT_SKILL,
        );
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    /// The tools a bot's conversation runs with: the agent-scoped client the
    /// engine hands a real run, and the origin its harness is stamped with.
    fn tools(&self, chat: &str) -> Tools {
        self.tools_as(chat, Some("ada"))
    }

    /// The same, from another chat that belongs to a bot: `bot` is `None` in a
    /// thread (the marker that offers the workflow is not the bot's identity).
    fn tools_as(&self, chat: &str, bot: Option<&str>) -> Tools {
        let client = zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ));
        Tools::new(Arc::new(Crosspond::with_client(
            client,
            Origin {
                chat_id: Some(chat.to_owned()),
                device_id: Some(self.core.device_id.clone()),
                bot_id: bot.map(str::to_owned),
                bot_workspace: true,
                ..Default::default()
            },
        )))
    }

    /// A bot with its conversation, as a client makes one. The conversation is
    /// the chat that walks a task's workflow.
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
        self.core
            .workspace
            .set_chat_cwd(&chat_id, &self.repo.to_string_lossy())
            .expect("set chat cwd to the test checkout");
        chat_id
    }

    /// The task ledger: what a sidepane reads (issue #339).
    fn tasks(&self) -> zeron_engine::tasks::TaskStore {
        self.core
            .doc_host
            .tasks()
            .expect("the task ledger is wired")
    }

    fn store(&self) -> zeron_engine::workflows::WorkflowStore {
        self.core
            .doc_host
            .workflows()
            .expect("the workflow ledger is wired")
    }

    /// Every run the harness started, with the MCP environment it was given.
    fn runs(&self) -> Vec<(String, BTreeMap<String, String>)> {
        self.runs.lock().unwrap().clone()
    }

    /// Every run the harness started, with the working directory it ran in.
    fn cwds(&self) -> Vec<(String, String)> {
        self.cwds.lock().unwrap().clone()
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
        .expect_err("the write should have been refused")
}

/// The person's own verdict, recorded through the app's RPC (no agent chat):
/// the separation the ledger checks is between contexts, and a person is one.
async fn rig_verdict(rig: &Rig, run: &str, verdict: &str, reason: &str) -> Value {
    rig.rpc(
        methods::RECORD_WORKFLOW_VERDICT,
        json!({
            "run": run,
            "verdict": verdict,
            "reason": reason,
            "judge": "person",
        }),
    )
    .await
    .expect("recordWorkflowVerdict")
}

/// Hand over the merge stage's verified receipt through `workflow_merge`
/// (issue #844), using the run's published pull request URL when it has one.
async fn record_merge(rig: &Rig, tools: &Tools) -> Value {
    let state = call(tools, "workflow_state", json!({})).await;
    let url = state["run"]["publications"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .rev()
                .find(|row| row["step"] == "publish-pr" && row["url"].is_string())
                .and_then(|row| row["url"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "https://github.com/acme/zeron/pull/1".to_string());
    let _ = rig;
    call(
        tools,
        "workflow_merge",
        json!({ "url": url, "method": "scripted merge" }),
    )
    .await
}

/// Route the entry `triage` gate after a start (issue #810): tests about a
/// subgraph's behavior start through the gate and let the person's verdict
/// select the named route as the reviewer's does.
async fn route_started(rig: &Rig, mut started: Value, outcome: &str) -> Value {
    if started["run"]["stage"] != "triage" {
        return started;
    }
    let run_id = started["run"]["id"]
        .as_str()
        .expect("a started run has an id")
        .to_string();
    let decision_role = started["run"]["contract"]["decisionRole"]
        .as_str()
        .unwrap_or("reviewer");
    let reviewer = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == decision_role)
        .expect("the triage decision thread is open")["chatId"]
        .as_str()
        .expect("a decision chat")
        .to_string();
    let review = review_tools(rig, &reviewer, &run_id);
    let routed = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": outcome,
            "reason": "the entry triage routes this work in the test",
        }),
    )
    .await;
    started["run"] = routed["run"].clone();
    started
}

/// The recorded thread for a role in a run view, so tests do not depend on
/// the order threads happen to be listed in.
fn role_thread<'a>(run: &'a serde_json::Value, role: &str) -> &'a serde_json::Value {
    run["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == role)
        .unwrap_or_else(|| panic!("a `{role}` thread: {run}"))
}

fn role_chat(run: &serde_json::Value, role: &str) -> String {
    role_thread(run, role)["chatId"]
        .as_str()
        .expect("a thread chat")
        .to_string()
}

/// The walk itself: start, freeze, implement, review, two fix rounds, the merge
/// proposal, done — with a restart in the middle of the second fix round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_walks_the_development_workflow_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, run_id);
    {
        let rig = Rig::at(&path);
        chat_id = rig.chat("ada").await;
        let tools = rig.tools(&chat_id);

        // The procedure is data the bot reads — a file in its home (issue #420),
        // not code it guesses at.
        let skill = call(&tools, "workflow_skill", json!({})).await;
        let workflow = &skill["workflow"];
        assert_eq!(workflow["id"], "development");
        assert_eq!(workflow["entry"], "triage");
        assert_eq!(workflow["terminal"], "done");
        let procedure = workflow["skill"].as_str().expect("the markdown");
        for stage in ["implement", "review", "fix", "merge-proposal", "done"] {
            assert!(procedure.contains(stage), "the skill never says `{stage}`");
        }
        let fix_loop = workflow["loops"]
            .as_array()
            .expect("the edges it counts")
            .iter()
            .find(|looped| looped["edge"] == "review-fix")
            .expect("the fix loop is declared");
        assert_eq!(
            fix_loop["limit"], 3,
            "the fix loop's documented limit: {workflow}"
        );

        // Nothing is running yet.
        let empty = call(&tools, "workflow_state", json!({})).await;
        assert!(empty["run"].is_null(), "{empty}");

        // Start with the task's acceptance criteria: frozen with the run.
        let started = route_started(&rig, call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["the parser rejects an unknown stage", "cargo test passes"],
                "note": "the issue is agreed",
            }),
        ).await, "feature").await;
        let run = &started["run"];
        run_id = run["id"].as_str().expect("an id").to_string();
        assert_eq!(run["stage"], "implement");
        assert_eq!(run["taskId"], format!("chat:{chat_id}"));
        assert_eq!(run["workflow"], "development");
        assert_eq!(run["criteria"].as_array().map(Vec::len), Some(2));
        assert!(run["criteriaFrozenAt"].is_string(), "{run}");
        // The template's declared step, not every other stage: `implement` hands
        // over to `review` and nothing else (issue #301).
        assert_eq!(run["nextStages"], json!(["review"]));

        // The criteria are read back through their own tool, and a second write
        // is refused: frozen means frozen.
        let criteria = call(&tools, "workflow_criteria", json!({})).await;
        assert_eq!(criteria["criteria"].as_array().map(Vec::len), Some(2));
        assert_eq!(criteria["frozen"], true);
        let refusal = refused(
            &tools,
            "workflow_criteria",
            json!({ "action": "set", "criteria": ["something easier"] }),
        )
        .await;
        assert!(refusal.contains("read-only"), "{refusal}");

        // implement → review. The stage declares `implementation-report`, and a
        // move without it is refused by name (issue #87): the report is what the
        // next stage and the judgment read, not a sentence about it.
        let refusal = refused(
            &tools,
            "advance",
            json!({ "stage": "review", "edge": "implement-review" }),
        )
        .await;
        assert!(refusal.contains("has not handed over"), "{refusal}");
        assert!(refusal.contains("implementation-report"), "{refusal}");
        let handed = call(
            &tools,
            "workflow_artifact",
            json!({
                "name": "implementation-report",
                "summary": "the parser and its tests",
                "content": "crates/engine/src/workflows.rs: the stage is refused by name.\ncargo test: green.",
            }),
        )
        .await;
        assert_eq!(handed["artifact"]["name"], "implementation-report");
        assert_eq!(handed["artifact"]["stage"], "implement");
        assert_eq!(handed["run"]["owed"], json!([]));
        let moved = call(
            &tools,
            "advance",
            json!({
                "stage": "review",
                "edge": "implement-review",
                "note": "the parser and its tests are in",
            }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "review");
        assert_eq!(moved["run"]["loopsView"]["implement-review"]["count"], 1);

        // `review` is judged: its move needs a verdict from a context that did
        // not do the work. This chat cannot produce one for itself.
        let refusal = refused(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": "review-fix" }),
        )
        .await;
        assert!(refusal.contains("needs a judgment verdict"), "{refusal}");

        // A stage the workflow does not declare is refused, and a stage it is
        // already in is not a move.
        let refusal = refused(&tools, "advance", json!({ "stage": "shipping" })).await;
        assert!(refusal.contains("is not a stage"), "{refusal}");
        let refusal = refused(&tools, "advance", json!({ "stage": "review" })).await;
        assert!(refusal.contains("already in"), "{refusal}");

        // review → fix (round 1), fix → review, review → fix (round 2). The
        // person's verdict is recorded through the app for each judgment; the
        // fix stage hands over its own deliverable each round.
        rig_verdict(&rig, &run_id, "loopBack", "the loop guard is not tested").await;
        call(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": "review-fix" }),
        )
        .await;
        call(
            &tools,
            "workflow_artifact",
            json!({
                "name": "fix-report",
                "content": "review-fix: added the guard test. review-fix edge counts now.",
            }),
        )
        .await;
        call(
            &tools,
            "advance",
            json!({ "stage": "review", "edge": "fix-review" }),
        )
        .await;
        rig_verdict(
            &rig,
            &run_id,
            "loopBack",
            "the same guard is still untested",
        )
        .await;
        let moved = call(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": "review-fix", "note": "the second round" }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "fix");
        assert_eq!(
            moved["run"]["loopsView"]["review-fix"]["count"], 2,
            "two fix rounds: {moved}"
        );
        assert_eq!(moved["run"]["loopsView"]["review-fix"]["limit"], 3);
        assert_eq!(
            moved["run"]["loopsView"]["review-fix"]["limitReached"],
            false
        );
    }

    // The engine stops mid-run (in the second fix round) and comes back on the
    // same profile: the stage, the counts and the frozen criteria are all still
    // there, and the walk goes on from where it was.
    let rig = Rig::at(&path);
    let tools = rig.tools(&chat_id);
    let resumed = call(&tools, "workflow_state", json!({})).await;
    let run = &resumed["run"];
    let review_chat = run["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "reviewer")
        .expect("the reviewer thread survived")["chatId"]
        .as_str()
        .expect("a reviewer chat")
        .to_string();
    let review = review_tools(&rig, &review_chat, &run_id);
    assert_eq!(run["id"], run_id.as_str());
    assert_eq!(run["stage"], "fix", "the restart kept the position: {run}");
    assert_eq!(run["loopsView"]["review-fix"]["count"], 2, "{run}");
    assert_eq!(run["loopsView"]["implement-review"]["count"], 1, "{run}");
    assert_eq!(run["criteria"].as_array().map(Vec::len), Some(2), "{run}");
    // The deliverables and the judgments survive the restart too: the second fix
    // round reads the first round's report and the verdict that sent it there,
    // from the ledger and from the run's own directory.
    let artifacts = run["artifacts"].as_array().expect("the artifacts");
    assert_eq!(
        artifacts.len(),
        2,
        "implement's and the first fix round's: {run}"
    );
    assert_eq!(artifacts[0]["name"], "implementation-report");
    assert_eq!(artifacts[1]["name"], "fix-report");
    let verdicts = run["verdicts"].as_array().expect("the verdicts");
    let reviews: Vec<&Value> = verdicts
        .iter()
        .filter(|verdict| verdict["stage"] == "review")
        .collect();
    assert_eq!(reviews.len(), 2, "one per review: {run}");
    assert!(
        reviews
            .iter()
            .all(|verdict| verdict["verdict"] == "loopBack"),
        "{run}"
    );
    let store = rig.store();
    for artifact in artifacts {
        let file = artifact["file"].as_str().expect("a file");
        let content = std::fs::read_to_string(store.artifact_root().join(file))
            .unwrap_or_else(|error| panic!("{file} did not survive: {error}"));
        assert!(!content.trim().is_empty(), "{file}");
    }
    // Nothing was re-narrated: the second round's report is a different file.
    assert_ne!(artifacts[0]["file"], artifacts[1]["file"]);
    assert_eq!(rig.store().all().len(), 1, "one run, not a second one");
    assert!(rig.store().path().ends_with("workflows.json"));

    // A second start for the same task is refused by name.
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a different goal"] }),
    )
    .await;
    assert!(refusal.contains("already has a run"), "{refusal}");

    // fix → review → merge-proposal → done. The second fix round hands over its
    // own report; the review and the proposal are judged, and the person's
    // verdicts are what let those stages move.
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "fix-report",
            "content": "the guard test the second review asked for",
        }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "fix-review" }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the guard test covers the finding" }),
    )
    .await;
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge", "note": "review passed" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal");
    assert_eq!(moved["run"]["finished"], false);
    assert_eq!(moved["run"]["owed"], json!(["merge-proposal"]));
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "merge-proposal",
            "summary": "the parser change",
            "content": "What changed: the stage machine. Verified: cargo test. Open: nothing.",
        }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal says what the person decides" }),
    )
    .await;
    let merging = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    assert_eq!(merging["run"]["owed"], json!(["merge-receipt"]), "{merging}");
    let merged = record_merge(&rig, &tools).await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    let finished = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(finished["run"]["stage"], "done");
    assert_eq!(finished["run"]["finished"], true);
    assert_eq!(finished["run"]["nextStages"], json!([]));
    assert_eq!(
        finished["run"]["history"].as_array().map(Vec::len),
        Some(10),
        "triage, the entry step and eight moves: {finished}"
    );
    assert_eq!(finished["run"]["loopsView"]["review-fix"]["count"], 2);

    // Done is terminal: the machine refuses to move it again.
    let refusal = refused(&tools, "advance", json!({ "stage": "implement" })).await;
    assert!(refusal.contains("does not move again"), "{refusal}");

    // The current stage per task is a query of its own, which is what a
    // sidepane reads ("this task is in review") without a stream.
    let listed = rig
        .rpc(methods::LIST_WORKFLOW_RUNS, json!({}))
        .await
        .expect("listWorkflowRuns");
    let runs = listed["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["stage"], "done");
    assert_eq!(runs[0]["taskId"], format!("chat:{chat_id}"));
    assert_eq!(runs[0]["finished"], true);
}

/// ADR 0023: the fix loop's cap is a guard the engine keeps, not a number the
/// skill hopes the bot remembers. Three rounds land; the fourth is refused by
/// name while the run stays exactly where it was; the task can still leave the
/// loop for its merge proposal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fix_loop_refuses_the_round_past_its_cap() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["cargo test passes"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the parser change" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    for _ in 0..3 {
        // Each review is judged: the person's verdict is what lets the round
        // land, and each is spent by the move it allowed.
        rig_verdict(&rig, &run_id, "loopBack", "another round").await;
        // The caller's own spelling: an edge is the edge, whatever case it is
        // written in, so it counts under `review-fix` and the cap watches it.
        call(
            &tools,
            "advance",
            json!({ "stage": "fix", "edge": "Review-Fix" }),
        )
        .await;
        call(
            &tools,
            "workflow_artifact",
            json!({ "name": "fix-report", "content": "the finding, fixed" }),
        )
        .await;
        call(
            &tools,
            "advance",
            json!({ "stage": "review", "edge": "Fix-Review" }),
        )
        .await;
    }
    let at_cap = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        at_cap["run"]["loopsView"]["review-fix"]["count"], 3,
        "{at_cap}"
    );
    assert_eq!(
        at_cap["run"]["loopsView"]["review-fix"]["limitReached"], true,
        "{at_cap}"
    );
    assert!(
        at_cap["run"]["loops"]["Review-Fix"].is_null(),
        "one key per edge, the workflow's spelling: {at_cap}"
    );

    // A fourth round is not counted: the declared `on_exhaust` fallback moves
    // the run out of the exhausted loop to its proposal, and the history row
    // records why.
    let moved = rig_verdict(&rig, &run_id, "loopBack", "a fourth round").await;
    assert_eq!(moved["run"]["stage"], "merge-proposal", "{moved}");
    assert_eq!(
        moved["run"]["loopsView"]["review-fix"]["count"], 3,
        "the exhausted edge is not counted again: {moved}"
    );
    assert_eq!(
        moved["run"]["loopsView"]["review-fix"]["onExhaust"]["edge"], "merge-proposal",
        "the structured exit is readable from workflow_state: {moved}"
    );
    let run = rig.store().get(&run_id).expect("the run");
    let last = run.history.last().expect("a history row");
    assert_eq!(last.to, "merge-proposal");
    assert_eq!(last.edge.as_deref(), Some("review-merge"));
    assert!(
        last.note
            .as_deref()
            .is_some_and(|note| note.contains("exhausted") && note.contains("fallback")),
        "the history row records the exhaustion fallback: {last:?}"
    );
}

/// A run is walked by the chat that started it: another session reads nothing
/// about it and cannot move it, however it names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_chats_session_cannot_read_or_move_the_run() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let other = rig.chat("grace").await;
    let tools = rig.tools(&chat);
    let run = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["tests pass"] }),
    ).await, "feature").await;
    let run_id = run["run"]["id"].as_str().expect("an id").to_string();

    let theirs = rig.tools(&other);
    let own = call(&theirs, "workflow_state", json!({})).await;
    assert!(own["run"].is_null(), "another chat has no run of this task");

    let refusal = refused(&theirs, "advance", json!({ "stage": "review" })).await;
    assert!(
        refusal.contains("no workflow run") || refusal.contains("another task's chat"),
        "{refusal}"
    );
    // Even naming the run's id: the engine pins every workflow call to the
    // calling chat, so a session cannot move another task's position.
    let as_other = zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        other.clone(),
    ));
    let refusal = as_other
        .call(
            methods::ADVANCE_WORKFLOW,
            json!({ "run": run_id.clone(), "stage": "review" }),
        )
        .await
        .expect_err("another chat cannot move the run");
    assert!(
        refusal.to_string().contains("another task's chat"),
        "{refusal}"
    );

    // The owner's run did not move.
    let unchanged = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(unchanged["run"]["stage"], "implement");
}

/// The blocking finding on this PR: the tools must reach the session that does
/// the work. A bot's thread carries the task marker on its own run (and not the
/// bot's authority), walks the task's run by itself, and the conversation's
/// session does not see it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_thread_carries_the_task_marker_and_walks_its_own_run() {
    let rig = Rig::new();
    let chat_id = rig.chat("ada").await;
    let spawned = rig
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": "ada", "brief": "fix the failing parser test in pond" }),
        )
        .await
        .expect("spawnBotThread");
    let thread = spawned["childChatId"]
        .as_str()
        .expect("a child chat")
        .to_string();

    // The thread is the bot's, and is not the bot's conversation.
    let row = rig
        .core
        .workspace
        .chat(&thread)
        .unwrap()
        .expect("the thread chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat_id.as_str()));

    // The run's session is stamped where the work happens — and only with that
    // fact: the bot's identity still belongs to the conversation.
    rig.wait_for("the thread ran", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("fix the failing parser test in pond"))
    })
    .await;
    let (prompt, env) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("fix the failing parser test in pond"))
        .expect("the thread's run");
    assert!(prompt.contains("This is a thread you started"), "{prompt}");
    assert_eq!(
        env.get(zeron_proto::McpServer::CHAT_ID_ENV)
            .map(String::as_str),
        Some(thread.as_str()),
        "env: {env:?}"
    );
    assert_eq!(
        env.get(zeron_proto::McpServer::BOT_WORKSPACE_ENV)
            .map(String::as_str),
        Some("1"),
        "the workflow is offered where the work is: {env:?}"
    );
    assert!(
        env.get(zeron_proto::McpServer::BOT_ID_ENV).is_none(),
        "a thread still sends as nobody: {env:?}"
    );
    // The harness reading the declarations is stamped too: it is what hands a
    // runtime that drops oversized declarations (Antigravity, issue #107) the
    // compact form of the same tools.
    assert_eq!(
        env.get(zeron_proto::McpServer::HARNESS_ENV)
            .map(String::as_str),
        Some(zeron_proto::HarnessId::Mock.as_str()),
        "env: {env:?}"
    );

    // The conversation's own session keeps both markers: the bot's identity and
    // the task marker (it walks a run for the work it does itself).
    rig.wait_for("the bot answered the thread's result", |rig| {
        rig.runs().iter().any(|(_, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(chat_id.as_str())
        })
    })
    .await;
    let (prompt, conversation_env) = rig
        .runs()
        .into_iter()
        .find(|(_, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(chat_id.as_str())
        })
        .expect("the conversation's run");
    assert!(prompt.contains("[result for"), "{prompt}");
    assert_eq!(
        conversation_env
            .get(zeron_proto::McpServer::BOT_WORKSPACE_ENV)
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        conversation_env
            .get(zeron_proto::McpServer::BOT_ID_ENV)
            .map(String::as_str),
        Some("ada")
    );

    // The thread's own tools walk the task's run, and it is the thread's run.
    let thread_tools = rig.tools_as(&thread, None);
    for name in [
        "workflow_state",
        "advance",
        "workflow_criteria",
        "workflow_skill",
        "workflow_artifact",
        "workflow_review",
    ] {
        assert!(thread_tools.has(name), "a thread gets {name}");
    }
    assert!(
        !thread_tools.has("workflow_verdict"),
        "but not the verdict: judging is a context the engine builds, not this chat"
    );
    assert!(
        !thread_tools.has("create_thread"),
        "and none of the bot's authority"
    );
    let started = route_started(&rig, call(
        &thread_tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the parser test passes"] }),
    ).await, "feature").await;
    assert_eq!(started["run"]["taskId"], format!("chat:{thread}"));
    assert_eq!(started["run"]["chatId"], thread);
    call(
        &thread_tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the fix, and the test that proves it" }),
    )
    .await;
    let moved = call(
        &thread_tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review", "note": "the fix is in" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review");
    assert_eq!(moved["run"]["loopsView"]["review-fix"]["count"], 0);
    assert_eq!(moved["run"]["loopsView"]["review-fix"]["limit"], 3);

    // The conversation's session has its own (empty) position: the thread's run
    // is not visible as the bot's, and cannot be moved from there.
    let conversation_tools = rig.tools(&chat_id);
    let own = call(&conversation_tools, "workflow_state", json!({})).await;
    assert!(own["run"].is_null(), "{own}");
    let refusal = refused(
        &conversation_tools,
        "advance",
        json!({ "stage": "merge-proposal" }),
    )
    .await;
    assert!(refusal.contains("no workflow run"), "{refusal}");
    // Still in review: the refused moves changed nothing.
    let still = call(&thread_tools, "workflow_state", json!({})).await;
    assert_eq!(still["run"]["stage"], "review");
}

/// Issue #87's second primitive, carried by identity (ADR 0046 §7-9, issue
/// #240): a judged stage moves on a verdict from the reviewer subbot's own
/// thread — a separate chat of the task, read-only, with the frozen criteria and
/// the deliverables as its evidence — and the chat that did the work is refused
/// a verdict on its own run because it is not offered the tool at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_runs_in_the_reviewer_subbots_thread_and_its_verdict_moves_the_stage() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the parser rejects an unknown stage", "cargo test passes"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    // The entry stage is the implementer's, recorded by role: the run's own
    // chat is never a review thread.
    assert_eq!(started["run"]["threads"][0]["role"], "implementer");
    assert_eq!(started["run"]["threads"][0]["chatId"], chat.as_str());
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.\ncargo test: green.",
        }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;

    // The work chat is not offered the verdict, and the ledger refuses one from
    // it even when it is asked for directly.
    assert!(
        !tools.has("workflow_verdict"),
        "the implementer is not offered the verdict"
    );
    let refused_own = refused(
        &tools,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "looks good to me" }),
    )
    .await;
    assert!(
        refused_own.contains("cannot judge it"),
        "the work chat is refused a verdict on its own run: {refused_own}"
    );
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.verdicts.iter().all(|verdict| verdict.stage != "review"),
        "no review verdict was recorded: {:?}",
        run.verdicts
    );

    // The review thread is the reviewer subbot's chat of this task: a child of
    // the one that did the work, in its checkout, following the actor's own
    // read-only setting and normal conversation configuration.
    let begun = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("startWorkflowReview");
    let thread = &begun["thread"];
    assert_eq!(thread["role"], "reviewer");
    let review_chat = thread["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    assert_ne!(review_chat, chat, "a different context, by construction");
    assert!(
        thread["subbotId"].is_null(),
        "an unassigned role falls back to the bot itself: {thread}"
    );
    let row = rig
        .core
        .workspace
        .chat(&review_chat)
        .unwrap()
        .expect("the review chat exists");
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat.as_str()));
    assert_eq!(
        row.bot_id.as_deref(),
        Some("ada"),
        "it runs as the bot's subbot"
    );
    assert_eq!(row.subbot_id, None);
    let config = row.config.clone().expect("a configuration");
    assert_eq!(
        config.sandbox,
        zeron_proto::SandboxLevel::WorkspaceWrite,
        "an unassigned role follows the bot's normal conversation configuration"
    );
    assert_eq!(
        config.access,
        zeron_proto::AccessMode::FullAccess,
        "no reviewer-only permission override"
    );

    // Its session is stamped with the run it reviews — and carries no marker
    // that would offer it the tools of the chat that did the work.
    rig.wait_for("the reviewer ran", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `review` (visit 1)")
        })
    })
    .await;
    let (prompt, env) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `review` (visit 1)")
        })
        .expect("the reviewer's run");
    assert_eq!(
        env.get(zeron_proto::McpServer::WORKFLOW_REVIEW_ENV)
            .map(String::as_str),
        Some(run_id.as_str()),
        "env: {env:?}"
    );
    assert!(env.get(zeron_proto::McpServer::BOT_WORKSPACE_ENV).is_none());
    assert!(
        prompt.contains("the parser rejects an unknown stage"),
        "{prompt}"
    );
    assert!(prompt.contains("implementation-report"), "{prompt}");
    assert!(
        prompt.contains("A finding is a finding only when a run proves it"),
        "the reviewer is told to break the change and to keep only proven findings: {prompt}"
    );

    // What the review thread is offered: the run's read side, and the verdict.
    let review_tools = Tools::new(Arc::new(Crosspond::with_client(
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            rig.core.rpc_service(),
            review_chat.clone(),
        )),
        Origin {
            chat_id: Some(review_chat.clone()),
            device_id: Some(rig.core.device_id.clone()),
            workflow_review: Some(run_id.clone()),
            ..Default::default()
        },
    )));
    for name in ["workflow_state", "workflow_skill", "workflow_verdict"] {
        assert!(review_tools.has(name), "a review thread gets {name}");
    }
    for name in [
        "advance",
        "workflow_artifact",
        "workflow_review",
        "workflow_criteria",
    ] {
        assert!(
            !review_tools.has(name),
            "a review thread writes nothing but the verdict: {name}"
        );
    }

    // It reads the run it reviews, as the chat that walks it — the same
    // position, not another task's.
    let state = call(&review_tools, "workflow_state", json!({})).await;
    assert_eq!(state["run"]["id"], run_id.as_str());
    assert_eq!(state["run"]["stage"], "review");
    assert_eq!(state["run"]["contract"]["judged"], true);
    assert_eq!(state["run"]["contract"]["role"], "reviewer");
    assert_eq!(state["run"]["reviewRunning"], true);
    assert_eq!(state["run"]["owed"], json!([]));

    // The run is not the review thread's to move, though.
    let refusal = refused(
        &review_tools,
        "advance",
        json!({ "stage": "merge-proposal" }),
    )
    .await;
    assert!(refusal.contains("review thread"), "{refusal}");
    assert!(refusal.contains("moves nothing"), "{refusal}");

    // The verdict: identity, reason, and the deliverable it rested on.
    let recorded = call(
        &review_tools,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "reason": "both frozen criteria hold: the parser test is in and green.",
            "inputs": ["implementation-report"],
        }),
    )
    .await;
    let verdict = &recorded["verdict"];
    assert_eq!(verdict["verdict"], "advance");
    assert_eq!(verdict["stage"], "review");
    assert_eq!(verdict["judge"], review_chat);
    assert_eq!(verdict["thread"], review_chat);
    assert!(verdict["subbot"].is_null(), "{verdict}");
    assert_eq!(verdict["inputs"], json!(["implementation-report"]));

    // And the work chat moves on it, spending it: the step names the verdict.
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal");
    assert_eq!(
        moved["run"]["history"]
            .as_array()
            .and_then(|steps| steps.last())
            .and_then(|step| step["verdict"].as_str()),
        Some(verdict["id"].as_str().expect("the verdict's id"))
    );
    // Spent, not reused: the next stage needs its own.
    assert!(moved["run"]["unspentVerdict"].is_null(), "{moved}");
}

/// The tools a review thread is offered: the run's read side and the verdict,
/// addressed as the review chat. The engine gates on the marker, so this is
/// what a real review session sends.
fn review_tools(rig: &Rig, chat: &str, run_id: &str) -> Tools {
    Tools::new(Arc::new(Crosspond::with_client(
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            rig.core.rpc_service(),
            chat.to_string(),
        )),
        Origin {
            chat_id: Some(chat.to_string()),
            device_id: Some(rig.core.device_id.clone()),
            workflow_review: Some(run_id.to_string()),
            ..Default::default()
        },
    )))
}

/// The reviewer is a first-class thread (issue #340): the same task/thread
/// model the implementer has, not a chat only the workflow ledger knows. Its
/// `bot-threads` row is parented to the chat that did the work — the
/// implement → review edge — the task holds its chat beside the
/// implementer's, and the conversation's own `ListBotThreads` answer carries
/// it one level down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_thread_is_a_first_class_thread_of_the_task() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // The conversation turn that asks for the task: the task's `parentTurnId`
    // is this message, and that is where its threads' chips stand (issue #352).
    let asking = "m-ask-352";
    rig.core
        .doc_host
        .open(&chat)
        .expect("the conversation")
        .write_user_message(asking, "fix the parser, please", 0)
        .expect("the prompt");
    // A task walks the workflow in the thread it starts: the run's chat is
    // that thread, a child of the conversation — so the reviewer it opens is
    // a thread of a thread.
    let started = route_started(
        &rig,
        rig.rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"),
        "feature",
    )
    .await;
    let task_id = started["task"]["taskId"]
        .as_str()
        .expect("a task")
        .to_string();
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let triage_chat = role_chat(&started["run"], "triage");
    // The implementer hands its report over; the move into the judged stage
    // is the engine's, and so is opening the reviewer.
    let worker = rig.tools_as(&worker_chat, None);
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "review", "{run:?}");
    let review_chat = run
        .threads
        .iter()
        .find(|thread| thread.role == "reviewer")
        .map(|thread| thread.chat_id.clone())
        .expect("the engine opened the reviewer's thread");
    assert_ne!(
        review_chat, worker_chat,
        "a context that did not do the work"
    );

    // The same row a spawned thread has: born sent, because the brief a
    // supervisor would send is the workflow's own.
    let threads = rig.core.doc_host.bot_threads().expect("the thread ledger");
    let row = threads
        .of_child(&review_chat)
        .expect("the reviewer is listed as a first-class thread");
    assert_eq!(row.parent_chat_id, worker_chat);
    assert_eq!(row.bot_id, "ada");
    assert_eq!(row.title, "Review · review · Fix the parser");
    // The role's `worker` fallback reads as no subbot, like every thread
    // written before subbots existed; the workflow ledger's own row is where
    // the resolved identity is kept.
    assert_eq!(row.subbot_id, None);
    assert!(
        row.sent_at.is_some(),
        "born sent: the brief went out itself"
    );
    assert!(!row.message_id.is_empty());
    // Where its chip stands (issue #352): the conversation turn that started
    // the task — not the implementer chat's own turn, which no message of the
    // conversation's transcript holds, so no chip could be drawn there.
    let task = rig
        .core
        .doc_host
        .tasks()
        .expect("the task ledger")
        .get(&task_id)
        .expect("the task");
    assert_eq!(task.parent_chat_id, chat);
    assert_eq!(task.parent_turn_id.as_deref(), Some(asking));
    assert_eq!(row.chip_chat_id.as_deref(), Some(chat.as_str()));
    assert_eq!(row.chip_turn_id.as_deref(), Some(asking));
    assert_ne!(
        row.chip_turn_id,
        Some(row.parent_turn_id.clone()),
        "the chip's turn is the conversation's, not the implementer chat's"
    );
    assert_ne!(
        row.status,
        zeron_proto::bot_thread::BotThreadStatus::Cancelled
    );
    assert_ne!(row.status, zeron_proto::bot_thread::BotThreadStatus::Failed);
    let first_message = row.message_id.clone();
    let first_created = row.created_at;

    // The conversation's own list carries it: the reviewer is parented to
    // the task's thread, so it arrives one level down — the list a task's
    // threads and the archive both read.
    assert!(
        threads
            .of_parent(&chat)
            .iter()
            .all(|t| t.child_chat_id != review_chat),
        "not the conversation's own child: the edge is implement → review"
    );
    assert_eq!(
        threads.of_parent(&worker_chat).len(),
        2,
        "the task's thread owns the triage decision thread and the reviewer thread"
    );
    let listed = rig
        .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": chat }))
        .await
        .expect("listBotThreads");
    let listed = listed["threads"].as_array().expect("the threads");
    let chats: Vec<&str> = listed
        .iter()
        .filter_map(|thread| thread["childChatId"].as_str())
        .collect();
    assert!(chats.contains(&worker_chat.as_str()), "{listed:?}");
    assert!(
        chats.contains(&review_chat.as_str()),
        "a thread of the task's thread is still the conversation's work: {listed:?}"
    );
    let reviewer = listed
        .iter()
        .find(|thread| thread["childChatId"] == review_chat.as_str())
        .expect("the reviewer's row");
    assert_eq!(reviewer["parentChatId"], worker_chat.as_str());

    // And the task holds it: implementer and reviewer are one task's threads.
    let tasks = rig.core.doc_host.tasks().expect("the task ledger");
    let task = tasks.get(&task_id).expect("the task");
    let held: Vec<&str> = task
        .threads
        .iter()
        .map(|thread| thread.chat_id.as_str())
        .collect();
    assert_eq!(
        held,
        [
            worker_chat.as_str(),
            triage_chat.as_str(),
            review_chat.as_str()
        ],
        "implementer, triage decision and reviewer threads are one task's threads"
    );
    assert_eq!(
        tasks.of_chat(&review_chat).map(|task| task.task_id),
        Some(task_id.clone()),
        "the reviewer's chat resolves to the task it reviews"
    );

    // A new round re-briefs the same thread (issue #240's continuity) and
    // reopens the same first-class row under the new brief's message id —
    // no second row, nothing reported twice.
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "loopBack",
            "reason": "the parser rejects it but the message does not say why",
            "inputs": ["implementation-report"],
        }),
    )
    .await;
    assert_eq!(rig.store().get(&run_id).expect("the run").stage, "fix");
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "fix-report",
            "summary": "the refusal says why",
            "content": "crates/engine/src/workflows.rs: the refusal names the stage it got.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "review", "{run:?}");
    assert_eq!(
        run.threads
            .iter()
            .filter(|thread| thread.role == "reviewer")
            .count(),
        1,
        "one review thread, re-briefed"
    );
    let row = threads
        .of_child(&review_chat)
        .expect("the reviewer is still a first-class thread");
    assert_ne!(row.message_id, first_message, "the new round's brief");
    assert!(row.created_at >= first_created);
    // (The new round's chip stands where the row's did: the task's starting
    // turn has not moved.)
    assert_eq!(row.chip_chat_id.as_deref(), Some(chat.as_str()));
    assert_eq!(row.chip_turn_id.as_deref(), Some(asking));
    // No second row was written for the same chat.
    assert_eq!(
        threads
            .of_parent(&worker_chat)
            .iter()
            .filter(|thread| thread.child_chat_id == review_chat)
            .count(),
        1
    );
}

/// A loop back re-briefs the implementer's thread, and its first-class row goes
/// back to running with it (issue #375): the engine's stage brief is a new turn
/// in a chat whose last one settled the row `completed`, and a row left settled
/// draws the thread as **Done** in the task list while its chat works on the
/// fix. The row is reopened under the new turn's message id — the same way the
/// reviewer's row is — so the supervisor settles it with the fix round's result
/// and not the old round's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_looped_back_run_reopens_the_implementers_thread() {
    use zeron_proto::bot_thread::BotThreadStatus;

    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    // The implementer's first turn ends: implement → review is the engine's,
    // and the thread supervisor settles the row on that turn's outcome.
    let worker = rig.tools_as(&worker_chat, None);
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "review", "{run:?}");
    let review_chat = run
        .threads
        .iter()
        .find(|thread| thread.role == "reviewer")
        .map(|thread| thread.chat_id.clone())
        .expect("the engine opened the reviewer's thread");
    let threads = rig.core.doc_host.bot_threads().expect("the thread ledger");
    // The implementer's row settles on its own turn, as any thread's does.
    threads
        .of_child(&worker_chat)
        .expect("the implementer is a thread");
    rig.wait_for("the implementer's row settled", |rig| {
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&worker_chat))
            .is_some_and(|row| row.status == BotThreadStatus::Completed)
    })
    .await;
    let settled = threads.of_child(&worker_chat).expect("the row");
    assert!(settled.settled_at.is_some(), "it was settled: {settled:?}");
    let settled_message = settled.message_id.clone();

    // (The engine is held from here: the fix round's turn is queued, not run,
    // so what the row says while the thread is briefed is what is checked —
    // the run would otherwise finish the fix before the read.)
    rig.core.doc_host.hold_work();

    // The reviewer sends it back: review → fix is the loop, and the engine
    // briefs the implementer's thread with the fix stage.
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "loopBack",
            "reason": "the refusal does not say which stage it got",
            "inputs": ["implementation-report"],
        }),
    )
    .await;
    let moved = rig.store().get(&run_id).expect("the run");
    assert_eq!(moved.stage, "fix", "{moved:?}");

    // Not Done: the row is back to work under the new brief's message id, with
    // the old round's settle and result spent.
    let row = threads
        .of_child(&worker_chat)
        .expect("the implementer is still a first-class thread");
    assert!(
        !row.status.is_settled(),
        "a looped-back thread is not Done: {row:?}"
    );
    assert_ne!(row.message_id, settled_message, "the fix round's brief");
    assert!(
        row.settled_at.is_none(),
        "the old round's settle is spent: {row:?}"
    );
    assert!(
        row.result_turn_id.is_none(),
        "the old round's result is not the fix round's: {row:?}"
    );
    // And the task list reads it as work in flight, not as done work.
    let listed = rig
        .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": chat }))
        .await
        .expect("listBotThreads");
    let listed = listed["threads"].as_array().expect("the threads");
    let implementer = listed
        .iter()
        .find(|thread| thread["childChatId"] == worker_chat.as_str())
        .expect("the implementer's row");
    assert_ne!(
        implementer["status"], "completed",
        "the task list must not draw a working thread as Done: {implementer}"
    );
}

/// Issue #823: a workflow task's thread starts with the entry stage's brief,
/// so the deliverable it owes is in the first message and not only in the
/// parent's prose. When that thread's turn settles `completed` while the stage
/// still owes the deliverable, the settle hook re-wakes it with the exception
/// brief instead of letting the run sit stranded in `implement`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_settled_workflow_thread_that_still_owes_is_woken_again() {
    let rig = Rig::new();
    let _chat = rig.chat("ada").await;
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let brief = started["thread"]["brief"]
        .as_str()
        .expect("the thread brief");
    assert!(
        brief.contains("starts in stage `triage`")
            && brief.contains("This stage hands over nothing"),
        "start_task appends the entry triage brief: {brief}"
    );

    // The first turn carries the entry stage brief too.
    rig.wait_for("the worker's entry stage brief", |rig| {
        rig.runs().iter().any(|(prompt, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(worker_chat.as_str())
                && prompt.contains("This stage hands over implementation-report")
                && prompt.contains("workflow_artifact")
        })
    })
    .await;

    // The mock thread ends its turn without recording anything: the settle
    // hook sees an owed deliverable and wakes the same thread again.
    rig.wait_for("the exception brief after the thread settled", |rig| {
        rig.runs().iter().any(|(prompt, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(worker_chat.as_str())
                && prompt.contains("This is the exception path")
                && prompt.contains("implementation-report")
        })
    })
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "implement", "the run has not moved: {run:?}");
    let attention = run
        .attention_at("implement")
        .expect("the owed stage is recorded");
    assert!(
        attention.reason.contains("implementation-report"),
        "the exception names the missing deliverable: {}",
        attention.reason
    );

    // Recording the deliverable is still all it takes: the engine moves it on
    // and the settle hook has nothing left to repeat.
    let worker = rig.tools_as(&worker_chat, None);
    let handed = call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
}

/// The reviewer's thread outlives its verdict (issue #240's review): the
/// reviewer that checks the fix is the one that found the problem, and the
/// proposal is read by that same context. A spent verdict does not retire the
/// thread — the next round or the next judged stage is a new brief in it — and
/// a duplicate request for the visit it already has sends no second brief.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_thread_is_briefed_again_for_each_round_and_the_merge_proposal() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the finding is fixed", "the proposal is accurate"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;

    let first = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("startWorkflowReview");
    let review_chat = first["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    assert_eq!(first["run"]["reviewRunning"], true);
    rig.wait_for("the first brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("stage `review` (visit 1)"))
    })
    .await;

    // Asking again for the visit it already has is answered, not sent twice.
    let duplicate = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("the open review");
    assert_eq!(duplicate["thread"]["chatId"], review_chat.as_str());
    assert!(
        duplicate["note"]
            .as_str()
            .unwrap_or_default()
            .contains("already open"),
        "{duplicate}"
    );

    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "the criteria table is missing" }),
    )
    .await;
    let fixed = call(
        &tools,
        "advance",
        json!({ "stage": "fix", "edge": "review-fix" }),
    )
    .await;
    assert_eq!(fixed["run"]["stage"], "fix");
    assert_eq!(
        fixed["run"]["reviewRunning"], false,
        "a spent review is not a review still out: {fixed}"
    );

    // The fix hands over and the run returns to `review`: the same thread is
    // briefed for the new visit, with the fix's report.
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the criteria table, added" }),
    )
    .await;
    // The engine took the step the report completed (issue #301): the same
    // thread, briefed again for the new visit.
    let second_round = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(second_round["run"]["stage"], "review", "{second_round}");
    assert_eq!(
        second_round["run"]["reviewRunning"], true,
        "the engine opened the round: {second_round}"
    );
    assert_eq!(
        role_chat(&second_round["run"], "reviewer"),
        review_chat,
        "one reviewer thread per run, briefed again: {second_round}"
    );
    // A bot that follows the older procedure — read the verdict, then ask for
    // the move it allowed — is answered with the position it meant to reach.
    let late = call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "fix-review" }),
    )
    .await;
    assert_eq!(late["alreadyMoved"], true, "{late}");
    assert_eq!(late["run"]["stage"], "review", "{late}");
    rig.wait_for("the second brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("stage `review` (visit 2)"))
    })
    .await;

    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the criteria table is in and scored" }),
    )
    .await;
    // The verdict moves the run, and the engine does the moving: the advance
    // that older bots make is a no-op that answers with the position.
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal", "{moved}");
    assert_eq!(moved["alreadyMoved"], true, "{moved}");
    assert_eq!(
        moved["run"]["contract"]["decides"], "person",
        "the contract names the person on this confirm template: {moved}"
    );
    rig.wait_for("the confirm merge-proposal brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `merge-proposal` (visit 1)"))
    })
    .await;
    let (stage_brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("into stage `merge-proposal` (visit 1)"))
        .expect("the confirm merge-proposal brief");
    assert!(
        stage_brief.contains("`mergeMode: confirm`")
            && stage_brief.contains("Only `advance` finishes this stage's approval")
            && stage_brief.contains("Ask the person to decide")
            && stage_brief.contains("waits for the person's own verdict"),
        "the worker is told the proposal waits for the person: {stage_brief}"
    );

    // `merge-proposal` is judged too: the same reviewer reads it, and its
    // brief names the proposal rather than the review that passed.
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "merge-proposal",
            "content": "merge the change; the criteria table and its scores are attached",
        }),
    )
    .await;
    let proposal = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("the proposal's review");
    assert_eq!(proposal["thread"]["chatId"], review_chat.as_str());
    rig.wait_for("the proposal's brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `merge-proposal` (visit 1)")
        })
    })
    .await;
    let (brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `merge-proposal` (visit 1)")
        })
        .expect("the proposal's brief");
    assert!(brief.contains("merge-proposal"), "{brief}");
    assert!(
        brief.contains("`mergeMode: confirm`")
            && brief.contains("waits for the person's own verdict")
            && brief.contains("engine wakes the conversation that started the work")
            && !brief.contains("Ask the person to decide")
            && !brief.contains("No person's approval is needed"),
        "the reviewer is told that its advance certifies and waits: {brief}"
    );
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    // The bundled workflow is `confirm` (ADR 0058, issue #298): the reviewer
    // passing the proposal certifies it, and the last move is the person's.
    let nobody_spoke = refused(
        &tools,
        "advance",
        json!({ "stage": "merge", "edge": "merge-proposal-merge" }),
    )
    .await;
    assert!(nobody_spoke.contains("person"), "{nobody_spoke}");
    assert!(nobody_spoke.contains("merge-proposal"), "{nobody_spoke}");
    // The person's `loopBack` is a request for another round, not consent to
    // finish (issue #312 review). The engine takes that step itself: the run is
    // back in `fix`, and the fix stage's brief went to the chat that works it.
    rig_verdict(&rig, &run_id, "loopBack", "not yet: rework the numbers").await;
    let round = rig
        .rpc(methods::GET_WORKFLOW_STATE, json!({ "run": run_id }))
        .await
        .expect("workflowState");
    assert_eq!(
        round["run"]["stage"], "fix",
        "the person's loopBack is another round: {round}"
    );
    assert_eq!(
        round["run"]["finished"], false,
        "an unfinished round is not a finished run: {round}"
    );
    rig.wait_for("the fix stage's brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `fix` (visit 2)"))
    })
    .await;

    // The round the person asked for, walked by the engine: the fix's report
    // moves the run to `review`, the reviewer's pass moves it to
    // `merge-proposal`, and the proposal's re-recorded deliverable opens the
    // review of it — no bot asks for any of it.
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the numbers, reworked" }),
    )
    .await;
    let reviewed = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(reviewed["run"]["stage"], "review", "{reviewed}");
    assert_eq!(reviewed["run"]["reviewRunning"], true, "{reviewed}");
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the numbers hold now" }),
    )
    .await;
    let proposing = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");
    assert_eq!(proposing["run"]["owed"][0], "merge-proposal", "{proposing}");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the reworked change" }),
    )
    .await;
    let judged = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(judged["run"]["reviewRunning"], true, "{judged}");
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    // The reviewer's pass certifies the work; the last move is the person's, so
    // the engine's own attempt was refused and woken, and the run waited.
    let waiting = rig
        .rpc(methods::GET_WORKFLOW_STATE, json!({ "run": run_id }))
        .await
        .expect("workflowState");
    assert_eq!(waiting["run"]["stage"], "merge-proposal", "{waiting}");
    assert!(
        waiting["run"]["attention"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("merge-proposal"),
        "the refused last move is the run's recorded exception: {waiting}"
    );
    rig_verdict(&rig, &run_id, "advance", "I approved the proposal").await;
    let merging = rig
        .rpc(methods::GET_WORKFLOW_STATE, json!({ "run": run_id }))
        .await
        .expect("workflowState");
    assert_eq!(
        merging["run"]["stage"], "merge",
        "the person's word enters the merge stage: {merging}"
    );
    let done = record_merge(&rig, &tools).await;
    assert_eq!(
        done["run"]["stage"], "done",
        "the merge receipt hands the stage over: {done}"
    );
    assert_eq!(done["run"]["finished"], true, "{done}");
}

/// Issue #301: the engine walks the happy path, and the working chat is woken
/// only with the stage it is moved into — never to open a review, never to take
/// the step it just made possible. The implementer's whole part is the
/// deliverable; the reviewer's is the verdict.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_takes_the_happy_path_and_wakes_the_working_chat_only_for_the_new_stage() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the change is right"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // The handover opens the review. Nothing is said to the working chat: the
    // next thing the run needs is a verdict, and the chat that wrote the change
    // is not the one that gives it.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(handed["transition"]["reviewOpened"], true, "{handed}");
    assert_eq!(handed["transition"]["wokeChat"], false, "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    // Wait for the reviewer's brief to be dispatched, then check the working
    // chat got nothing: a prompt to it would be in the same list.
    rig.wait_for("the reviewer's brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("stage `review` (visit 1)"))
    })
    .await;
    assert!(
        !rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("from `implement` into stage `review`")),
        "the working chat was woken about the implement → review step: {:?}",
        rig.runs()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect::<Vec<_>>()
    );

    // The verdict is the next step's trigger, and this one lands the run in a
    // stage the working chat has to do the work of: it is woken with that
    // stage — and told the engine takes the next step, so it does not walk.
    let review = review_tools(&rig, &review_chat, &run_id);
    let judged = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change is right" }),
    )
    .await;
    assert_eq!(judged["run"]["stage"], "merge-proposal", "{judged}");
    assert_eq!(judged["transition"]["wokeChat"], true, "{judged}");
    assert_eq!(judged["run"]["reviewRunning"], false, "{judged}");
    rig.wait_for("the merge-proposal brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `merge-proposal` (visit 1)"))
    })
    .await;
    let (brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("into stage `merge-proposal` (visit 1)"))
        .expect("the merge-proposal brief");
    assert!(
        brief.contains("the change is right"),
        "the verdict travels with the move: {brief}"
    );
    assert!(brief.contains("merge-proposal"), "{brief}");
    assert!(
        brief.contains("Do not ask for a review and do not call `advance`"),
        "the brief says the engine walks: {brief}"
    );
    assert!(
        brief.contains("mergeMode: auto") && brief.contains("No person's approval is needed"),
        "the brief says who finishes, in this template's mode: {brief}"
    );
}

/// Issue #301's exception path: a step the engine cannot take is written down as
/// the run's attention and the working chat is woken about it — once per stage
/// visit, because the row is durable and a restart must not say it twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_step_is_the_runs_recorded_attention_and_wakes_the_chat_once() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the change is right"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    assert!(
        rig.store().get(&run_id).unwrap().attention.is_none(),
        "a stage that has just been entered has nothing waiting"
    );

    // The reviewer cannot decide: the person has to. The run stays in `review`,
    // the exception is on the run, and the chat that did the work is woken.
    let review = review_tools(&rig, &review_chat, &run_id);
    let escalated = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "escalate", "reason": "the criteria contradict each other" }),
    )
    .await;
    assert_eq!(escalated["run"]["stage"], "review", "{escalated}");
    assert_eq!(escalated["transition"]["wokeChat"], true, "{escalated}");
    let run = rig.store().get(&run_id).unwrap();
    let attention = run.attention_at("review").expect("the run's attention");
    assert!(
        attention.reason.contains("escalate"),
        "the exception says what happened: {}",
        attention.reason
    );
    assert!(
        attention
            .reason
            .contains("the criteria contradict each other"),
        "and carries the reviewer's reason: {}",
        attention.reason
    );
    rig.wait_for("the exception brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("This is the exception path"))
    })
    .await;

    // The same exception again — a bot that retries, or a restart that reads the
    // position and asks — does not wake the chat a second time: the row is what
    // remembers, not the wake.
    let second = rig
        .rpc(
            methods::RECORD_WORKFLOW_VERDICT,
            json!({ "run": run_id, "verdict": "escalate", "reason": "still contradictory", "judge": "person" }),
        )
        .await
        .expect("a second verdict");
    assert_eq!(second["run"]["stage"], "review", "{second}");
    let exceptions = rig
        .runs()
        .iter()
        .filter(|(prompt, _)| prompt.contains("This is the exception path"))
        .count();
    assert_eq!(
        exceptions,
        1,
        "the exception was said to the chat once: {:?}",
        rig.runs()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        rig.store()
            .get(&run_id)
            .unwrap()
            .attention_at("review")
            .map(|row| row.at),
        Some(attention.at),
        "the recorded exception is not rewritten by a repeat"
    );
}

/// A stage that declares two deliverables writes them one call at a time, so
/// the first write is only half of the handover (issue #301's review): the
/// engine waits for the rest instead of reporting a step it could not take and
/// waking the chat about a stage that is merely mid-handover.
const CARRIED_YAML: &str = "\
title: Carried
entry: draft
terminal: shipped
stages:
  - draft
  - built
  - shipped
contracts:
  - stage: draft
    produces:
      - draft-report
      - draft-notes
transitions:
  - from: draft
    on: deliverables
    to: built
  - from: built
    on: deliverables
    to: shipped
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stage_that_still_owes_a_deliverable_is_not_an_exception() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template(
        "ada",
        "carried",
        CARRIED_YAML,
        "# Carried\n\nDraft it, then ship it.\n",
    );
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "carried", "criteria": ["the draft is complete"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // Half the handover: nothing has triggered, so nothing is waiting and
    // nobody is woken.
    let first = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    assert_eq!(first["run"]["stage"], "draft", "{first}");
    assert_eq!(first["transition"]["waiting"], json!(null), "{first}");
    assert_eq!(first["transition"]["wokeChat"], false, "{first}");
    assert_eq!(first["run"]["stage"], "draft", "{first}");
    assert!(
        rig.store().get(&run_id).unwrap().attention.is_none(),
        "a stage that still owes a deliverable is not an exception"
    );
    assert!(
        !rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("This is the exception path")),
        "the chat was woken about a half-written stage: {:?}",
        rig.runs()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        first["run"]["contract"]["produces"],
        json!(["draft-report", "draft-notes"]),
        "{first}"
    );

    // The rest of it: the stage's whole handover is in, and the engine takes
    // the declared step itself.
    let second = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-notes", "content": "the notes, in full" }),
    )
    .await;
    assert_eq!(second["run"]["stage"], "built", "{second}");
    assert_eq!(second["transition"]["stage"], "built", "{second}");
    assert!(
        rig.store().get(&run_id).unwrap().attention.is_none(),
        "the walk finished without an exception"
    );
}

/// A bot-written YAML that declares `judged: true` is reviewed by the reviewer
/// role whatever its contract names (issue #240's review): a stage with no
/// role, or with a role of its own, was reviewable before subbots and stays
/// reviewable now. Only the bundled template names roles; a YAML the bot wrote
/// must not need editing to get an agent review.
const JURY_YAML: &str = "\
title: Jury
entry: draft
terminal: done
stages:
  - draft
  - jury
  - bench
  - done
contracts:
  - stage: draft
    produces:
      - draft-report
  - stage: jury
    judged: true
  - stage: bench
    judged: true
    role: auditor
  - stage: done
";

const JURY_SKILL: &str = "# Jury\n\nDraft (`draft`), have it judged (`jury`), audited (`bench`), \
     and ship it (`done`).\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_written_judged_stage_is_reviewed_without_naming_the_reviewer_role() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "jury", JURY_YAML, JURY_SKILL);
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "jury", "criteria": ["the draft is complete"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "draft");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    call(&tools, "advance", json!({ "stage": "jury" })).await;

    // `jury` is judged and names no role: the reviewer role still reviews it.
    let judged = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("a review of a role-less judged stage");
    let review_chat = judged["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    assert_eq!(judged["thread"]["role"], "reviewer");
    assert_eq!(judged["run"]["contract"]["judged"], true);
    assert!(
        judged["run"]["contract"].get("role").is_none(),
        "the YAML named no role, so the view adds none: {judged}"
    );
    rig.wait_for("the jury's brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("stage `jury` (visit 1)"))
    })
    .await;

    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the draft is complete" }),
    )
    .await;
    call(&tools, "advance", json!({ "stage": "bench" })).await;

    // A judged stage with a role of its own: `auditor` is not a subbot this
    // bot has, so the reviewer role reviews it, and the same thread is briefed.
    let audited = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("a review of a judged stage with another role");
    assert_eq!(audited["thread"]["chatId"], review_chat.as_str());
    assert_eq!(audited["run"]["contract"]["role"], "auditor");
    rig.wait_for("the bench's brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("stage `bench` (visit 1)"))
    })
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the audit found nothing" }),
    )
    .await;
    // A YAML that says nothing about the merge mode is `auto` (issue #379):
    // the reviewer's verdict is the last word, and no person verdict is needed.
    assert_eq!(
        audited["run"]["template"]["mergeMode"], "auto",
        "an omitted mergeMode is `auto`: {audited}"
    );
    let done = call(&tools, "advance", json!({ "stage": "done" })).await;
    assert_eq!(done["run"]["stage"], "done");
    assert_eq!(done["run"]["finished"], true, "{done}");
    assert!(
        rig.store()
            .get(&run_id)
            .expect("the run")
            .verdicts
            .iter()
            .all(|verdict| !verdict.is_person()),
        "the reviewer's verdict finished the run, with no person verdict on it"
    );
}

/// The same walk on a template that declares `mergeMode: confirm` (issue #379):
/// the reviewer's verdict certifies `merge-proposal` and the last move waits for
/// the person's own `advance`, which the app records.
const CAUTIOUS_YAML: &str = "\
title: Cautious
entry: draft
terminal: done
mergeMode: confirm
stages:
  - draft
  - jury
  - done
contracts:
  - stage: draft
    produces:
      - draft-report
  - stage: jury
    judged: true
  - stage: done
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_that_declares_confirm_still_waits_for_the_person() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "cautious", CAUTIOUS_YAML, "# Cautious\n");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "cautious", "criteria": ["the draft is complete"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(
        started["run"]["template"]["mergeMode"], "confirm",
        "{started}"
    );
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    let moved = call(&tools, "advance", json!({ "stage": "jury" })).await;
    assert_eq!(moved["run"]["stage"], "jury", "{moved}");
    let judged = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("the jury's review");
    let review_chat = judged["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the draft is complete" }),
    )
    .await;
    let refused = refused(&tools, "advance", json!({ "stage": "done" })).await;
    assert!(refused.contains("confirm"), "{refused}");
    rig_verdict(&rig, &run_id, "advance", "ship it").await;
    let done = call(&tools, "advance", json!({ "stage": "done" })).await;
    assert_eq!(done["run"]["stage"], "done");
    assert_eq!(done["run"]["finished"], true, "{done}");
}

/// A method whose last stage is a formality says so in its own YAML (ADR 0058,
/// issue #298): `mergeMode: auto` finishes on the reviewer's verdict where
/// `confirm` refuses without the person's.
const QUICK_YAML: &str = "\
title: Quick
entry: draft
terminal: shipped
mergeMode: auto
stages:
  - draft
  - shipped
contracts:
  - stage: draft
    produces:
      - draft-report
  - stage: shipped
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_workflow_finishes_without_a_person_verdict() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "quick", QUICK_YAML, "# Quick\n");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "quick", "criteria": ["the draft is in"] }),
    ).await, "feature").await;
    assert_eq!(
        started["run"]["template"]["mergeMode"], "auto",
        "the mode a caller reads back: {started}"
    );
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    let finished = call(&tools, "advance", json!({ "stage": "shipped" })).await;
    assert_eq!(finished["run"]["stage"], "shipped");
    assert_eq!(finished["run"]["finished"], true, "{finished}");
    let state = rig
        .rpc(methods::GET_WORKFLOW_STATE, json!({ "run": run_id }))
        .await
        .expect("workflowState");
    assert!(
        state["run"]["verdicts"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "a person's verdict was not needed: {state}"
    );
}

/// Issue #379: the bundled `development` template is `mergeMode: auto`, so the
/// reviewer's `advance` on `merge-proposal` is the last word — the run reaches
/// `done` on it, with no person verdict anywhere on the ledger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bundled_development_finishes_on_the_reviewers_verdict() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the change is right"] }),
    ).await, "feature").await;
    assert_eq!(
        started["run"]["template"]["mergeMode"], "auto",
        "the bundled template says `auto`: {started}"
    );
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // implement → review is the engine's, on the deliverable.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;

    // The proposal is handed over, its review opened, and the reviewer's pass
    // finishes the run: no person is asked, because `auto` does not.
    let proposing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");
    assert_eq!(
        proposing["run"]["contract"]["decides"], "reviewer",
        "the contract names who finishes on this auto template: {proposing}"
    );
    rig.wait_for("the proposal's brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `merge-proposal` (visit 1)")
        })
    })
    .await;
    let (proposal_brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `merge-proposal` (visit 1)")
        })
        .expect("the proposal's brief");
    assert!(
        proposal_brief.contains("`mergeMode: auto`")
            && proposal_brief.contains("Only `advance` finishes this stage's approval")
            && proposal_brief.contains("workflow_merge")
            && proposal_brief.contains("merge-receipt"),
        "the reviewer is told what its advance moves into: {proposal_brief}"
    );
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        certified["run"]["stage"], "merge",
        "the reviewer's verdict enters the merge stage: {certified}"
    );
    assert_eq!(certified["run"]["finished"], false, "{certified}");
    assert_eq!(certified["transition"]["stage"], "merge", "{certified}");
    assert_eq!(
        certified["transition"]["waiting"],
        json!(null),
        "nothing waited for the person: {certified}"
    );
    let merging = rig.store().get(&run_id).expect("the run");
    assert!(
        merging.verdicts.iter().all(|verdict| !verdict.is_person()),
        "no person verdict is on the run: {merging:?}"
    );
    // Issue #578: the move into `done` wakes the run's own chat with the merge
    // receipt it took, so the worker reports the finish instead of asking for it.
    let merged_url = merging
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("the run published a pull request");
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    assert_eq!(finished["run"]["finished"], true, "{finished}");
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(
        run.history.last().map(|step| step.edge.as_deref()),
        Some(Some("merge-done")),
        "the template's declared last step moved it: {run:?}"
    );
    rig.wait_for("the completion brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("has reached its terminal stage `done`")
                && prompt.contains(&merged_url)
        })
    })
    .await;
    let (completion, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("has reached its terminal stage `done`"))
        .expect("the completion brief");
    assert!(
        completion.contains("merge receipt is on the record") && completion.contains(&merged_url),
        "the completion carries the merge receipt: {completion}"
    );
    assert!(
        completion.contains("do not ask the person to approve or merge"),
        "and says not to ask for a second decision: {completion}"
    );
}

/// A stage that needs several independent contexts (issue #89): the engine
/// builds the children read-only, the stage refuses to move on an unjoined
/// fan-out, and each child's own report is what the join collects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stage_fans_out_into_read_only_children_and_the_join_moves_it() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["both verifiers agree the diff is safe"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "content": "the diff, in full, with the test run",
        }),
    )
    .await;
    let review = call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    // Issue #419: the fan-out stages are the template's, across every path, so
    // the list is the whole vocabulary's rather than the default route's.
    let fanout_stages = review["run"]["fanoutStages"].as_array().expect("a list");
    for stage in ["implement", "review", "fix", "root-cause", "change"] {
        assert!(
            fanout_stages.iter().any(|known| known == stage),
            "the fan-out stages do not name `{stage}`: {fanout_stages:?}"
        );
    }

    // Two independent children, each with its own brief.
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({
            "action": "start",
            "join": "all",
            "children": [
                { "label": "verifier-a", "brief": "check the parsing change for a missing-stage hole" },
                { "label": "verifier-b", "brief": "run the suite and look for a regression" },
            ],
        }),
    )
    .await;
    let fanout = &fanned["fanout"];
    assert_eq!(fanout["stage"], "review");
    assert_eq!(fanout["join"], "all");
    assert_eq!(fanout["children"].as_array().unwrap().len(), 2);
    assert_eq!(fanout["open"], true);
    let per_child: Vec<String> = fanout["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["chatId"].as_str().unwrap().to_string())
        .collect();
    for child in &per_child {
        let row = rig
            .core
            .workspace
            .chat(child)
            .unwrap()
            .expect("the child chat exists");
        assert_eq!(row.parent_chat_id.as_deref(), Some(chat.as_str()));
        assert!(row.bot_id.is_none(), "no bot: none of a bot's authority");
        let config = row.config.clone().expect("a configuration");
        assert_eq!(
            config.sandbox,
            zeron_proto::SandboxLevel::ReadOnly,
            "a child is read-only in its sandbox by default"
        );
        assert_eq!(
            config.access,
            zeron_proto::AccessMode::FullAccess,
            "a child inherits the work chat's access mode"
        );
    }

    // The stage does not move on an unjoined fan-out, and the refusal names
    // the children the join is waiting for.
    let refusal = refused(&tools, "advance", json!({ "stage": "merge-proposal" })).await;
    assert!(refusal.contains("unjoined fan-out"), "{refusal}");
    assert!(
        refusal.contains("verifier-a") && refusal.contains("verifier-b"),
        "{refusal}"
    );

    // Asking to start it again returns the same children rather than building
    // them twice.
    let again = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "verifier-a", "brief": "again" },
            { "label": "verifier-b", "brief": "again" },
        ]}),
    )
    .await;
    assert_eq!(again["fanout"]["id"], fanout["id"]);
    assert_eq!(
        again["run"]["fanout"]["children"].as_array().unwrap().len(),
        2
    );

    // Each child ran in a chat stamped with its own identity, not the work
    // chat's marker.
    rig.wait_for("both children ran", |rig| {
        rig.runs()
            .iter()
            .filter(|(_, env)| env.contains_key(zeron_proto::McpServer::WORKFLOW_CHILD_ENV))
            .count()
            >= 2
    })
    .await;
    let child_runs: Vec<_> = rig
        .runs()
        .into_iter()
        .filter(|(_, env)| env.contains_key(zeron_proto::McpServer::WORKFLOW_CHILD_ENV))
        .collect();
    let mut marked: Vec<String> = child_runs
        .iter()
        .map(|(_, env)| env[zeron_proto::McpServer::WORKFLOW_CHILD_ENV].clone())
        .collect();
    marked.sort();
    let mut expected: Vec<String> = fanout["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["id"].as_str().unwrap().to_string())
        .collect();
    expected.sort();
    assert_eq!(
        marked, expected,
        "every child run is stamped with its own child id"
    );
    for (prompt, env) in &child_runs {
        assert!(env.get(zeron_proto::McpServer::BOT_WORKSPACE_ENV).is_none());
        assert!(
            prompt.contains("You are child `verifier-a`")
                || prompt.contains("You are child `verifier-b`"),
            "{prompt}"
        );
        assert!(prompt.contains("workflow_child_report"), "{prompt}");
        assert!(
            prompt.contains("both verifiers agree the diff is safe"),
            "{prompt}"
        );
    }

    // A child reads the parent's run, reports its own outcome, and is refused
    // everything that moves or writes it.
    let first = per_child[0].clone();
    let child_tools = Tools::new(Arc::new(Crosspond::with_client(
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            rig.core.rpc_service(),
            first.clone(),
        )),
        Origin {
            chat_id: Some(first.clone()),
            device_id: Some(rig.core.device_id.clone()),
            workflow_child: Some(fanout["children"][0]["id"].as_str().unwrap().to_string()),
            ..Default::default()
        },
    )));
    let state = call(&child_tools, "workflow_state", json!({})).await;
    assert_eq!(state["run"]["id"], run_id.as_str());
    assert_eq!(
        state["run"]["fanout"]["children"].as_array().unwrap().len(),
        2
    );
    for name in [
        "advance",
        "workflow_artifact",
        "workflow_review",
        "workflow_fanout",
        "workflow_verdict",
    ] {
        let refusal = refused(&child_tools, name, json!({ "stage": "merge-proposal", "name": "fix-report", "verdict": "advance", "reason": "x", "action": "start" })).await;
        assert!(!refusal.is_empty(), "a child is refused {name}");
    }
    assert!(
        !child_tools.has("workflow_fanout"),
        "a child is offered no fan-out"
    );
    assert!(child_tools.has("workflow_child_report"));

    // It cannot report for its sibling: the ledger resolves it to its own row.
    let reported = call(
        &child_tools,
        "workflow_child_report",
        json!({ "outcome": "succeeded", "reason": "the parser refuses the unknown stage; no hole", "content": "checked the diff" }),
    )
    .await;
    assert_eq!(reported["child"]["label"], "verifier-a");
    assert_eq!(reported["child"]["outcome"]["outcome"], "succeeded");
    let sibling = &fanout["children"][1];
    let refusal = zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        first.clone(),
    ))
    .call(
        methods::RECORD_WORKFLOW_CHILD_OUTCOME,
        json!({ "child": sibling["label"], "outcome": "succeeded", "content": "x" }),
    )
    .await
    .expect_err("a child cannot report for its sibling")
    .to_string();
    assert!(refusal.contains("is not this chat"), "{refusal}");

    // The parent may not claim a child's success for it — only a failure.
    let refusal = zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        chat.clone(),
    ))
    .call(
        methods::RECORD_WORKFLOW_CHILD_OUTCOME,
        json!({ "child": sibling["label"], "outcome": "succeeded", "content": "x" }),
    )
    .await
    .expect_err("the parent cannot report a child's success")
    .to_string();
    assert!(
        refusal.contains("only a child reports its own success"),
        "{refusal}"
    );
    // A child that died is an outcome the parent records through the tool it
    // is offered: `workflow_fanout` `record`, the same tool that joins. The
    // refusals tell this chat to record it, so recording has to be reachable
    // from what this chat is actually given.
    let recorded_failure = call(
        &tools,
        "workflow_fanout",
        json!({
            "action": "record",
            "child": sibling["label"],
            "outcome": "cancelled",
            "reason": "its session died",
        }),
    )
    .await;
    assert_eq!(recorded_failure["child"]["outcome"]["outcome"], "cancelled");

    // The all-join is unsatisfied with a cancelled child, and says which one.
    let refused_join = call(&tools, "workflow_fanout", json!({ "action": "join" })).await;
    assert_eq!(refused_join["joined"], false, "{refused_join}");
    assert!(
        refused_join["refusal"]
            .as_str()
            .unwrap()
            .contains("verifier-b"),
        "{refused_join}"
    );

    // Giving up on the record is the other way out, and it needs its reason.
    let refusal = refused(&tools, "workflow_fanout", json!({ "action": "abandon" })).await;
    assert!(refusal.contains("reason"), "{refusal}");
    let abandoned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "abandon", "reason": "verifier-b's sandbox was broken; one verifier stands" }),
    )
    .await;
    assert_eq!(
        abandoned["fanout"]["abandoned"],
        "verifier-b's sandbox was broken; one verifier stands"
    );
    assert!(
        abandoned["run"]["fanout"].is_null(),
        "nothing is open after abandoning"
    );
    let recorded = rig.store().get(&run_id).unwrap();
    let fanout_row = recorded
        .fanouts
        .last()
        .expect("the abandoned fan-out is kept");
    assert_eq!(fanout_row.succeeded(), 1);
    assert_eq!(
        fanout_row.children[1].outcome.as_ref().unwrap().outcome,
        ChildOutcome::Cancelled
    );
    assert!(fanout_row.abandoned.is_some());

    // The join done, the stage is owed its judgment — which the work chat
    // cannot give itself, so the sealed verdict is the person's.
    rig_verdict(
        &rig,
        &run_id,
        "advance",
        "both verifiers passed the frozen criterion",
    )
    .await;
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal");
}

/// A fan-out survives the engine restarting (issue #89, criterion 5): the
/// children keep their identities and the outcomes they already reported, a
/// second `start` returns them instead of building them again, and nothing
/// completed is sent a brief twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fanout_survives_a_restart_without_duplicating_completed_children() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, run_id, fanout_id, children);
    {
        let rig = Rig::at(&path);
        chat_id = rig.chat("ada").await;
        let tools = rig.tools(&chat_id);
        let started = route_started(&rig, call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["two verifiers pass the diff"] }),
        ).await, "feature").await;
        run_id = started["run"]["id"].as_str().unwrap().to_string();
        call(
            &tools,
            "workflow_artifact",
            json!({ "name": "implementation-report", "content": "the diff" }),
        )
        .await;
        call(
            &tools,
            "advance",
            json!({ "stage": "review", "edge": "implement-review" }),
        )
        .await;
        let fanned = call(
            &tools,
            "workflow_fanout",
            json!({
                "action": "start",
                "children": [
                    { "label": "verifier-a", "brief": "check the diff" },
                    { "label": "verifier-b", "brief": "run the suite" },
                ],
            }),
        )
        .await;
        fanout_id = fanned["fanout"]["id"].as_str().unwrap().to_string();
        children = fanned["fanout"]["children"].clone();
        // The first child reports before the engine stops.
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            rig.core.rpc_service(),
            children[0]["chatId"].as_str().unwrap().to_string(),
        ))
        .call(
            methods::RECORD_WORKFLOW_CHILD_OUTCOME,
            json!({ "outcome": "succeeded", "reason": "checked it", "content": "no findings" }),
        )
        .await
        .expect("the first child reports");
    }

    // The engine comes back on the same profile.
    let rig = Rig::at(&path);
    let tools = rig.tools(&chat_id);
    let resumed = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(resumed["run"]["id"], run_id.as_str());
    let fanout = &resumed["run"]["fanout"];
    assert_eq!(
        fanout["id"],
        fanout_id.as_str(),
        "the same fan-out: {fanout}"
    );
    assert_eq!(fanout["children"].as_array().unwrap().len(), 2);
    let kept: Vec<&str> = fanout["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["label"].as_str().unwrap())
        .collect();
    assert_eq!(kept, vec!["verifier-a", "verifier-b"]);
    assert_eq!(
        fanout["children"][0]["outcome"]["outcome"], "succeeded",
        "the reported outcome survived: {fanout}"
    );
    assert_eq!(fanout["children"][1]["running"], true);
    let child_chats: Vec<&str> = children
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["chatId"].as_str().unwrap())
        .collect();
    for (child, chat) in fanout["children"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&child_chats)
    {
        assert_eq!(child["chatId"], *chat, "the same child chats: {fanout}");
    }

    // Starting it again returns the same children and sends nothing: the
    // completed child's work is not repeated, and neither brief goes out twice.
    let again = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
        { "label": "verifier-a", "brief": "check the diff" },
        { "label": "verifier-b", "brief": "run the suite" },
        ]}),
    )
    .await;
    assert_eq!(again["fanout"]["id"], fanout_id.as_str(), "{again}");
    assert!(
        rig.runs().is_empty(),
        "a restart sends no brief again: {:?}",
        rig.runs()
    );

    // The child that had not reported reports now, and the join collects both.
    zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        child_chats[1].to_string(),
    ))
    .call(
        methods::RECORD_WORKFLOW_CHILD_OUTCOME,
        json!({ "outcome": "succeeded", "reason": "suite green", "content": "1400 passed" }),
    )
    .await
    .expect("the second child reports");
    let joined = call(&tools, "workflow_fanout", json!({ "action": "join" })).await;
    assert_eq!(joined["joined"], true, "{joined}");
    assert_eq!(joined["fanout"]["succeeded"], 2);
    // Every child's content is a file under the run, so the join read a
    // reference rather than a sentence: the reason it is immutable.
    let store = rig.store();
    let run = store.get(&run_id).unwrap();
    for child in &run.fanouts.last().unwrap().children {
        let row = child.outcome.as_ref().expect("an outcome");
        let file = row.file.as_ref().expect("a file");
        let path = store.artifact_root().join(file);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{path:?} is missing: {error}"));
        assert_eq!(
            content,
            child
                .label
                .eq("verifier-a")
                .then(|| "no findings")
                .unwrap_or("1400 passed")
        );
    }
}

/// A workflow the bot wrote itself (issue #145): a YAML file in its home with
/// the procedure beside it. It is read as data — the stage set, the contracts,
/// the counted edges and their limits — and the whole machine (advance, fan-out,
/// verdict, the loop cap, the terminal stage) runs on it exactly as it runs on
/// the bundled one.
const ARENA_YAML: &str = "\
title: Arena
entry: draft
terminal: shipped
mergeMode: confirm
stages:
  - draft
  - duel
  - judge
  - shipped
loops:
  - edge: draft-duel
  - edge: duel-judge
  - edge: judge-duel
    limit: 2
contracts:
  - stage: draft
    produces:
      - draft-report
  - stage: duel
    fanout: true
  - stage: judge
    judged: true
  - stage: shipped
";

const ARENA_SKILL: &str = "# Arena\n\nDraft (`draft`), argue it out (`duel`), have it judged (`judge`), \
     and ship the winner (`shipped`). Two duels, no more: if the judges still disagree, ask the person.\n";

/// A template the bot writes, with the transitions the engine walks (ADR 0060):
/// the deliverable opens the next step and there is no judgment to ask for, so a
/// task started on it reaches its terminal stage in one move.
const SHORT_YAML: &str = "\
title: Short
entry: draft
terminal: shipped
mergeMode: auto
stages:
  - draft
  - shipped
contracts:
  - stage: draft
    produces:
      - draft-report
  - stage: shipped
transitions:
  - from: draft
    on: deliverables
    to: shipped
";

/// Issue #339: a run that reaches its terminal stage closes the task that walks
/// it. No agent is awake to call `SetTaskStatus` — the engine took the last
/// move itself — so the task ledger follows the run, the row is `tasks.json`'s
/// rather than a view's, and an engine restarted on the same profile reads the
/// same status back with no further move to prompt it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_reaching_its_terminal_stage_closes_the_task_that_walks_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, task_id, run_id) = {
        let rig = Rig::at(&path);
        let chat_id = rig.chat("ada").await;
        rig.write_template("ada", "short", SHORT_YAML, "# Short\n");
        let started = route_started(&rig, rig
            .rpc(
                methods::START_TASK,
                json!({
                    "botId": "ada",
                    "title": "Draft the note",
                    "brief": "write the draft",
                    "workflow": "short",
                    "criteria": ["the draft is in"],
                }),
            )
            .await
            .expect("startTask"), "feature").await;
        let task_id = started["task"]["taskId"]
            .as_str()
            .expect("an id")
            .to_string();
        let run_id = started["run"]["id"].as_str().expect("a run").to_string();
        assert_eq!(started["task"]["status"], "inProgress", "{started}");
        assert_eq!(started["task"]["stage"], "draft", "{started}");
        let worker_chat = started["thread"]["childChatId"]
            .as_str()
            .expect("the task's thread")
            .to_string();
        let worker = rig.tools_as(&worker_chat, None);
        // The engine takes `draft -> shipped` itself when the deliverable lands
        // (the template declares that transition, ADR 0060).
        call(
            &worker,
            "workflow_artifact",
            json!({ "name": "draft-report", "content": "the draft, in full" }),
        )
        .await;
        rig.wait_for("the run to finish", |rig| {
            rig.store()
                .get(&run_id)
                .is_some_and(|run| run.stage == "shipped")
        })
        .await;
        // And the task follows it, with nobody calling `update_task`.
        let closed = rig.tasks().get(&task_id).expect("the task");
        assert_eq!(
            closed.status,
            zeron_proto::TaskStatus::Done,
            "a run in `shipped` leaves no work in flight: {closed:?}"
        );
        assert!(closed.closed_at.is_some(), "{closed:?}");
        assert!(!closed.is_open());
        rig.core.shutdown().await;
        (chat_id, task_id, run_id)
    };

    // The restart reads the same pair back: the status is `tasks.json`'s, not a
    // view computed from whatever is in memory.
    let rig = Rig::at(&path);
    let bot_tools = rig.tools(&chat_id);
    let listed = call(&bot_tools, "tasks", json!({})).await;
    let task = listed["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .find(|task| task["taskId"] == task_id.as_str())
        .unwrap_or_else(|| panic!("the task survived: {listed}"));
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["stage"], "shipped", "{task}");
    assert_eq!(task["open"], json!(false), "{task}");
    assert_eq!(
        rig.tasks()
            .get(&task_id)
            .unwrap()
            .workflow_run_id
            .as_deref(),
        Some(run_id.as_str())
    );
    rig.core.shutdown().await;
}

/// The person's wait is the task's too (issue #339): a `confirm` workflow's last
/// move stands the task `waitingUser` rather than `inProgress`, and the person's
/// own verdict — which moves the run on — puts the work back in flight when the
/// run walks again. A `waitingUser` a bot stated is left alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_waiting_on_the_person_stands_the_task_waiting_user() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let task_id = started["task"]["taskId"]
        .as_str()
        .expect("an id")
        .to_string();
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let worker = rig.tools_as(&worker_chat, None);
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    let review_chat = run
        .threads
        .iter()
        .find(|thread| thread.role == "reviewer")
        .map(|thread| thread.chat_id.clone())
        .expect("the engine opened the reviewer's thread");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &worker,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    // The reviewer certifies the proposal: the run waits for the person, so the
    // task says it waits too — as work still owed, not as work in flight.
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    let waiting = rig.tasks().get(&task_id).expect("the task");
    assert_eq!(
        waiting.status,
        zeron_proto::TaskStatus::WaitingUser,
        "{waiting:?}"
    );
    assert!(waiting.is_open(), "waiting is still owed: {waiting:?}");
    assert!(
        waiting.run_waiting,
        "the wait is the run's, so the run may take it back"
    );
    let listed = call(&rig.tools(&chat), "tasks", json!({ "open": true })).await;
    assert_eq!(
        listed["tasks"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );

    // The person decides: the run enters the merge stage, where the worker
    // records the verified receipt and the task closes on done.
    rig_verdict(&rig, &run_id, "advance", "I approved the proposal").await;
    assert_eq!(rig.store().get(&run_id).expect("the run").stage, "merge");
    let merged = record_merge(&rig, &worker).await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    let closed = rig.tasks().get(&task_id).expect("the task");
    assert_eq!(closed.status, zeron_proto::TaskStatus::Done, "{closed:?}");
    assert!(!closed.run_waiting, "{closed:?}");
    assert_eq!(rig.store().get(&run_id).expect("the run").stage, "done");
}

/// A bot's own YAML template walks end to end: listed, started by `start_task`,
/// its stages and contracts in the reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_written_yaml_workflow_runs_end_to_end() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "arena", ARENA_YAML, ARENA_SKILL);
    let tools = rig.tools(&chat);

    // Listing is how a bot chooses (criterion: the MCP surface offers it). The
    // bot's own file is offered beside the bundled template, with everything a
    // choice needs: the stages, the counted edges, the contracts.
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let templates = listed["templates"].as_array().expect("a list");
    assert_eq!(listed["rejected"], json!([]), "{listed}");
    let arena = templates
        .iter()
        .find(|template| template["id"] == "arena")
        .unwrap_or_else(|| panic!("the bot's own workflow is offered: {listed}"));
    assert_eq!(arena["title"], "Arena");
    assert_eq!(arena["description"], "Arena");
    assert_eq!(arena["entry"], "draft");
    assert_eq!(arena["terminal"], "shipped");
    assert_eq!(
        arena["stages"],
        json!(["draft", "duel", "judge", "shipped"])
    );
    assert_eq!(arena["skillFile"], "arena.md");
    assert_eq!(arena["hasSkill"], true);
    assert_eq!(arena["bundled"], false);
    let duel_loop = arena["loops"]
        .as_array()
        .unwrap()
        .iter()
        .find(|looped| looped["edge"] == "judge-duel")
        .expect("the loop the YAML counts");
    assert_eq!(duel_loop["limit"], 2);
    assert_eq!(
        arena["contracts"][0],
        json!({
            "stage": "draft",
            "produces": ["draft-report"],
            "judged": false,
            "fanout": false,
            // Nothing is published at this gate: a template that declares no
            // forge step says so, rather than leaving the reader to infer it.
            "publishes": [],
        })
    );
    assert!(
        templates
            .iter()
            .any(|template| template["id"] == "development")
    );

    // The procedure is the sibling markdown: the machine tracks the position
    // and never grows the prose.
    let skill = call(&tools, "workflow_skill", json!({ "workflow": "arena" })).await;
    assert_eq!(skill["workflow"]["id"], "arena");
    assert_eq!(skill["workflow"]["skill"], ARENA_SKILL);

    // A run on it, at the YAML's entry stage, with the YAML frozen into it.
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "arena",
            "criteria": ["the strongest draft wins", "the judges agree on the winner"],
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["workflow"], "arena");
    assert_eq!(started["run"]["stage"], "draft");
    assert_eq!(started["run"]["template"]["id"], "arena");
    assert_eq!(started["run"]["template"]["title"], "Arena");
    assert_eq!(
        started["run"]["nextStages"],
        json!(["duel", "judge", "shipped"])
    );

    // The `draft` contract's deliverable is owed before the stage moves.
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "duel", "edge": "draft-duel" }),
    )
    .await;
    assert!(refusal.contains("draft-report"), "{refusal}");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    let duel = call(
        &tools,
        "advance",
        json!({ "stage": "duel", "edge": "draft-duel" }),
    )
    .await;
    assert_eq!(duel["run"]["stage"], "duel");
    assert_eq!(duel["run"]["loopsView"]["draft-duel"]["count"], 1);

    // `duel` fans out because the YAML says so, not because the engine knows
    // the word: two independent arguments, joined before the stage moves.
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({
            "action": "start",
            "join": "all",
            "children": [
                { "label": "draft-a", "brief": "argue for the first draft" },
                { "label": "draft-b", "brief": "argue for the second" },
            ],
        }),
    )
    .await;
    assert_eq!(fanned["fanout"]["stage"], "duel");
    assert_eq!(fanned["fanout"]["children"].as_array().unwrap().len(), 2);
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "judge", "edge": "duel-judge" }),
    )
    .await;
    assert!(refusal.contains("unjoined fan-out"), "{refusal}");
    let abandoned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "abandon", "reason": "the drafts settle it; the arena was the point" }),
    )
    .await;
    assert!(abandoned["run"]["fanout"].is_null(), "{abandoned}");

    let judging = call(
        &tools,
        "advance",
        json!({ "stage": "judge", "edge": "duel-judge" }),
    )
    .await;
    assert_eq!(judging["run"]["stage"], "judge");

    // `judge` is judged, so the working chat cannot leave it on its own.
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "duel", "edge": "judge-duel" }),
    )
    .await;
    assert!(refusal.contains("verdict"), "{refusal}");

    // Two loop-backs, which is what the YAML allows.
    for round in 1..=2 {
        rig_verdict(
            &rig,
            &run_id,
            "loopBack",
            &format!("round {round} needs another duel"),
        )
        .await;
        let back = call(
            &tools,
            "advance",
            json!({ "stage": "duel", "edge": "judge-duel" }),
        )
        .await;
        assert_eq!(back["run"]["loopsView"]["judge-duel"]["count"], round);
        let again = call(
            &tools,
            "advance",
            json!({ "stage": "judge", "edge": "duel-judge" }),
        )
        .await;
        assert_eq!(again["run"]["stage"], "judge");
    }

    // The third crossing is the file's limit being enforced: refused, and the
    // verdict that asked for it is not spent by the refusal.
    rig_verdict(
        &rig,
        &run_id,
        "loopBack",
        "a third round, which the file forbids",
    )
    .await;
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "duel", "edge": "judge-duel" }),
    )
    .await;
    assert!(refusal.contains("at most 2 times"), "{refusal}");
    assert!(refusal.contains("judge-duel"), "{refusal}");
    let state = call(&tools, "workflow_state", json!({})).await;
    assert!(state["run"]["unspentVerdict"].is_object(), "{state}");

    // A `loopBack` is a request for a round the file forbids, not the word that
    // ships the work (issue #312 review): the terminal move wants the person's
    // `advance`, and then the run reaches the stage the YAML names.
    let refusal = refused(&tools, "advance", json!({ "stage": "shipped" })).await;
    assert!(refusal.contains("loopBack"), "{refusal}");
    rig_verdict(&rig, &run_id, "advance", "the arena settled it; ship it").await;
    let shipped = call(&tools, "advance", json!({ "stage": "shipped" })).await;
    assert_eq!(shipped["run"]["stage"], "shipped");
    assert_eq!(shipped["run"]["finished"], true);
    assert_eq!(shipped["run"]["nextStages"], json!([]));
    let refusal = refused(&tools, "advance", json!({ "stage": "draft" })).await;
    assert!(refusal.contains("ends it"), "{refusal}");
}

/// The frozen copy (issue #145, criterion 5): a run was born under a template,
/// and editing the file afterwards is editing the next run's workflow, never
/// this one's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yaml_edit_after_birth_does_not_move_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let run_id;
    {
        let rig = Rig::at(&path);
        let chat = rig.chat("ada").await;
        rig.write_template("ada", "arena", ARENA_YAML, ARENA_SKILL);
        let tools = rig.tools(&chat);
        let started = route_started(&rig, call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "workflow": "arena", "criteria": ["the draft stands"] }),
        ).await, "feature").await;
        run_id = started["run"]["id"].as_str().expect("an id").to_string();

        // The bot rewrites its own file: a new title, no `duel` stage (a new
        // `knockout` one instead), another loop limit, another procedure.
        rig.write_template(
            "ada",
            "arena",
            "title: Arena, second cut\nentry: draft\nterminal: shipped\nstages:\n  - draft\n  - knockout\n  - shipped\nloops:\n  - edge: draft-knockout\n    limit: 9\ncontracts:\n  - stage: draft\n    produces:\n      - draft-report\n",
            "the rewritten procedure",
        );

        // The list reads the file as it is now: the next run gets the edit.
        let listed = call(&tools, "workflow_templates", json!({})).await;
        let arena = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|template| template["id"] == "arena")
            .expect("still offered");
        assert_eq!(arena["title"], "Arena, second cut");
        assert_eq!(arena["stages"], json!(["draft", "knockout", "shipped"]));

        // This run keeps the copy it was born with, all the way down.
        let state = call(&tools, "workflow_state", json!({})).await;
        assert_eq!(state["run"]["template"]["title"], "Arena");
        assert_eq!(
            state["run"]["template"]["stages"],
            json!(["draft", "duel", "judge", "shipped"])
        );
        assert_eq!(state["run"]["loopsView"]["judge-duel"]["limit"], 2);
        call(
            &tools,
            "workflow_artifact",
            json!({ "name": "draft-report", "content": "the draft, in full" }),
        )
        .await;
        // A stage the edit removed is still the run's to walk; one it added is
        // not: the write validates against the frozen copy.
        let moved = call(
            &tools,
            "advance",
            json!({ "stage": "duel", "edge": "draft-duel" }),
        )
        .await;
        assert_eq!(moved["run"]["stage"], "duel");
        let refusal = refused(&tools, "advance", json!({ "stage": "knockout" })).await;
        assert!(refusal.contains("is not a stage"), "{refusal}");
        assert!(
            refusal.contains("duel, judge, shipped"),
            "the refusal reads the frozen stage set, not the edited file: {refusal}"
        );
    }

    // A restart reads the same copy out of the ledger rather than the file.
    let rig = Rig::at(&path);
    let stored = rig.store().get(&run_id).expect("the run survived");
    let template = stored
        .template
        .as_ref()
        .expect("the frozen copy is in the ledger");
    assert_eq!(template.id, "arena");
    assert_eq!(template.title, "Arena");
    assert_eq!(template.stages, vec!["draft", "duel", "judge", "shipped"]);
    assert_eq!(template.loop_limit("judge-duel"), Some(2));
}

/// A file that is there and does not load is refused with a named reason and
/// never offered (issue #145, criterion 1): the engine keeps running, the
/// bundled default is untouched, and starting the broken one by name says what
/// is wrong with the file instead of inventing a workflow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_template_is_refused_by_name_and_never_offered() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "arena", ARENA_YAML, ARENA_SKILL);
    let dir = rig.home("ada").join("workflows");
    std::fs::write(dir.join("broken.yaml"), "title: Broken\nstages: [draft\n").unwrap();
    std::fs::write(
        dir.join("noentry.yaml"),
        "stages:\n  - draft\nterminal: draft\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("badedge.yaml"),
        "entry: a\nterminal: b\nstages:\n  - a\n  - b\nloops:\n  - edge: a-c\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("unknowable.yaml"),
        "entry: a\nterminal: a\nstages:\n  - a\ncontracts:\n  - stage: a\n    produdes:\n      - report\n",
    )
    .unwrap();
    let tools = rig.tools(&chat);

    let listed = call(&tools, "workflow_templates", json!({})).await;
    let offered: Vec<&str> = listed["templates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|template| template["id"].as_str().unwrap())
        .collect();
    assert!(offered.contains(&"development"), "{listed}");
    assert!(offered.contains(&"arena"), "{listed}");
    for refused_id in ["broken", "noentry", "badedge", "unknowable"] {
        assert!(
            !offered.contains(&refused_id),
            "`{refused_id}` is not offered: {listed}"
        );
    }

    // Each refusal names the file and what is wrong with it.
    let rejected = listed["rejected"].as_array().expect("the reasons");
    let reason = |id: &str| {
        rejected
            .iter()
            .find(|rejected| rejected["id"] == id)
            .unwrap_or_else(|| panic!("`{id}` is in the refused list: {listed}"))["error"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        reason("broken").contains("not valid workflow YAML"),
        "{listed}"
    );
    assert!(reason("noentry").contains("entry"), "{listed}");
    assert!(reason("badedge").contains("a-c"), "{listed}");
    assert!(reason("unknowable").contains("produdes"), "{listed}");

    // Starting one by name is refused by name, before anything is written.
    let refusal = tools
        .call(
            "workflow_state",
            json!({ "action": "start", "workflow": "noentry", "criteria": ["x"] }),
        )
        .await
        .expect_err("a template that did not load cannot be started")
        .to_string();
    assert!(refusal.contains("noentry.yaml"), "{refusal}");
    assert!(refusal.contains("entry"), "{refusal}");

    // None of it touched the bundled default, or the run the chat can start.
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the default still works"] }),
    ).await, "feature").await;
    assert_eq!(started["run"]["workflow"], "development");
    assert_eq!(started["run"]["stage"], "implement");
}

/// A task attaches a workflow the bot wrote itself (issue #145, criterion 3):
/// `StartTask` resolves the id against that bot's own templates, freezes the
/// criteria, and opens the run at the YAML's entry stage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_task_attaches_a_template_the_bot_wrote() {
    let rig = Rig::new();
    rig.chat("ada").await;
    rig.write_template("ada", "arena", ARENA_YAML, ARENA_SKILL);
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Settle the arena",
                "brief": "settle it",
                "workflow": "arena",
                "criteria": ["the strongest draft wins"],
            }),
        )
        .await
        .expect("a task on the bot's own workflow"), "feature").await;
    assert_eq!(started["task"]["workflow"], "arena");
    assert_eq!(started["run"]["workflow"], "arena");
    assert_eq!(started["run"]["stage"], "draft");
    assert_eq!(started["run"]["template"]["title"], "Arena");

    // An id this bot does not offer is refused by name, and the refusal lists
    // what it does offer — its own file included.
    let refusal = rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Ship it",
                "brief": "ship it",
                "workflow": "release-train",
                "criteria": ["it ships"],
            }),
        )
        .await
        .expect_err("an unknown workflow is refused before any work exists");
    assert!(
        refusal.contains("no such workflow `release-train`"),
        "{refusal}"
    );
    assert!(refusal.contains("arena"), "{refusal}");
}

/// A judgment that scored its rubric and a child that listed findings
/// (issue #144): the rows are written through the tool and the RPC, read back
/// through `workflow_state`, and still there after a restart — the ledger can
/// show what was scored instead of a sentence claiming it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scored_criteria_and_findings_round_trip_through_the_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat_id, run_id);
    {
        let rig = Rig::at(&path);
        chat_id = rig.chat("ada").await;
        let tools = rig.tools(&chat_id);
        let started = route_started(&rig, call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["tests pass", "the issue's list is covered"],
            }),
        ).await, "feature").await;
        run_id = started["run"]["id"].as_str().expect("an id").to_string();
        call(
            &tools,
            "workflow_artifact",
            json!({ "name": "implementation-report", "content": "the diff, in full" }),
        )
        .await;
        call(
            &tools,
            "advance",
            json!({ "stage": "review", "edge": "implement-review" }),
        )
        .await;

        // Two independent verifiers, one of which reports findings.
        let fanned = call(
            &tools,
            "workflow_fanout",
            json!({
                "action": "start",
                "join": "all",
                "children": [
                    { "label": "verifier-a", "brief": "read the diff for a missing test" },
                    { "label": "verifier-b", "brief": "run the suite" },
                ],
            }),
        )
        .await;
        let children = fanned["fanout"]["children"]
            .as_array()
            .expect("the children");
        let child_chats: Vec<String> = children
            .iter()
            .map(|child| child["chatId"].as_str().unwrap().to_string())
            .collect();
        let child_tools = |rig: &Rig, index: usize| {
            Tools::new(Arc::new(Crosspond::with_client(
                zeron_rpc::memory_client(zeron_rpc::agent_service(
                    rig.core.rpc_service(),
                    child_chats[index].clone(),
                )),
                Origin {
                    chat_id: Some(child_chats[index].clone()),
                    device_id: Some(rig.core.device_id.clone()),
                    workflow_child: Some(children[index]["id"].as_str().unwrap().to_string()),
                    ..Default::default()
                },
            )))
        };

        // A child reports the structured half of its report: a status and the
        // findings, next to the prose and the content it hands over.
        let reported = call(
            &child_tools(&rig, 0),
            "workflow_child_report",
            json!({
                "outcome": "succeeded",
                "status": "issues",
                "findings": [
                    "the guard is missing a test",
                    "the error path is untested",
                ],
                "reason": "read the diff: two findings",
                "content": "the findings, in full",
            }),
        )
        .await;
        assert_eq!(reported["child"]["outcome"]["status"], "issues");
        assert_eq!(
            reported["child"]["outcome"]["findings"],
            json!(["the guard is missing a test", "the error path is untested"])
        );
        // A status is one of three, refused by name otherwise.
        let refusal = refused(
            &child_tools(&rig, 1),
            "workflow_child_report",
            json!({ "outcome": "succeeded", "status": "maybe", "reason": "x" }),
        )
        .await;
        assert!(
            refusal.contains("pass") && refusal.contains("blocked"),
            "{refusal}"
        );
        // The other child reports without the structured half: still valid.
        let plain = call(
            &child_tools(&rig, 1),
            "workflow_child_report",
            json!({ "outcome": "succeeded", "reason": "suite green", "content": "1400 passed" }),
        )
        .await;
        assert!(plain["child"]["outcome"]["status"].is_null(), "{plain}");
        assert_eq!(plain["child"]["outcome"]["findings"], json!([]));
        let joined = call(&tools, "workflow_fanout", json!({ "action": "join" })).await;
        assert_eq!(joined["joined"], true, "{joined}");

        // The person's verdict scores the rubric, one row per criterion: a
        // pass for one, a grade for the other.
        rig_verdict_with_scores(
            &rig,
            &run_id,
            "loopBack",
            "one criterion is only partly covered",
            json!([
                { "criterion": "tests pass", "pass": true, "note": "the suite is green" },
                { "criterion": "the issue's list is covered", "score": 40, "note": "1 of 4 items" },
            ]),
        )
        .await;
        let state = call(&tools, "workflow_state", json!({})).await;
        let run = &state["run"];
        let verdict = run["verdicts"]
            .as_array()
            .and_then(|verdicts| verdicts.last())
            .expect("the verdict");
        assert_eq!(verdict["scores"][0]["criterion"], "tests pass");
        assert_eq!(verdict["scores"][0]["pass"], true);
        assert_eq!(verdict["scores"][1]["score"], 40);
        assert_eq!(verdict["scores"][1]["note"], "1 of 4 items");
        let outcome = &run["fanouts"][0]["children"][0]["outcome"];
        assert_eq!(outcome["status"], "issues");
        assert_eq!(
            outcome["findings"].as_array().map(Vec::len),
            Some(2),
            "the findings are in the state view: {outcome}"
        );
        // A malformed score row is refused by name, not read as agreement.
        let refusal = rig
            .rpc(
                methods::RECORD_WORKFLOW_VERDICT,
                json!({
                    "run": run_id,
                    "verdict": "advance",
                    "reason": "trust me",
                    "judge": "person",
                    "scores": [{ "criterion": "tests pass", "note": "no result" }],
                }),
            )
            .await
            .expect_err("a score row without pass or score is refused")
            .to_string();
        assert!(refusal.contains("tests pass"), "{refusal}");
    }

    // Restarted on the same profile: both rows are the ledger's, not the
    // process's.
    let rig = Rig::at(&path);
    let tools = rig.tools(&chat_id);
    let state = call(&tools, "workflow_state", json!({})).await;
    let run = &state["run"];
    assert_eq!(run["id"], run_id.as_str());
    let scored = run["verdicts"]
        .as_array()
        .and_then(|verdicts| verdicts.iter().find(|verdict| verdict["stage"] == "review"))
        .expect("the scored review verdict");
    assert_eq!(scored["scores"][1]["score"], 40, "{run}");
    assert_eq!(
        run["fanouts"][0]["children"][0]["outcome"]["status"], "issues",
        "{run}"
    );
    assert_eq!(
        run["fanouts"][0]["children"][0]["outcome"]["findings"],
        json!(["the guard is missing a test", "the error path is untested"])
    );
}

/// The person's verdict with per-criterion scores, through the app's RPC.
async fn rig_verdict_with_scores(
    rig: &Rig,
    run: &str,
    verdict: &str,
    reason: &str,
    scores: Value,
) -> Value {
    rig.rpc(
        methods::RECORD_WORKFLOW_VERDICT,
        json!({
            "run": run,
            "verdict": verdict,
            "reason": reason,
            "judge": "person",
            "scores": scores,
        }),
    )
    .await
    .expect("recordWorkflowVerdict with scores")
}

/// Children that write need separate checkouts (issue #143): a child runs in the
/// `cwd` the caller names — a worktree it made itself, which the engine honors
/// and records — and a child that names none keeps the work chat's own, which is
/// what every child got before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fanout_child_runs_in_the_checkout_the_caller_names() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let parent_cwd = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the work chat exists")
        .cwd
        .expect("a working folder");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the better candidate is chosen on evidence"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;

    // Two candidates, each in its own tree, and a verifier that keeps the work
    // chat's checkout.
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({
            "action": "start",
            "children": [
                {
                    "label": "candidate-a",
                    "brief": "implement the change in your own worktree",
                    "readOnly": false,
                    "cwd": "/tmp/arena-143/candidate-a",
                },
                {
                    "label": "candidate-b",
                    "brief": "implement the change in your own worktree",
                    "readOnly": false,
                    "cwd": "/tmp/arena-143/candidate-b",
                },
                { "label": "verifier", "brief": "read both and say which is safer" },
            ],
        }),
    )
    .await;
    let fanout = &fanned["fanout"];
    assert_eq!(
        fanout["children"][0]["cwd"], "/tmp/arena-143/candidate-a",
        "{fanout}"
    );
    assert_eq!(
        fanout["children"][1]["cwd"], "/tmp/arena-143/candidate-b",
        "{fanout}"
    );
    assert_eq!(
        fanout["children"][2]["cwd"],
        parent_cwd.as_str(),
        "a child that names no cwd runs where the work chat does: {fanout}"
    );

    // Each child's chat is the checkout its run actually uses.
    for (child, expected) in fanout["children"].as_array().unwrap().iter().zip([
        "/tmp/arena-143/candidate-a",
        "/tmp/arena-143/candidate-b",
        parent_cwd.as_str(),
    ]) {
        let row = rig
            .core
            .workspace
            .chat(child["chatId"].as_str().unwrap())
            .unwrap()
            .expect("the child chat exists");
        assert_eq!(row.cwd.as_deref(), Some(expected), "{child}");
    }
    // And the ledger keeps it: the row says which tree each child ran in, so the
    // independence is readable after the fact.
    let recorded = rig.store().get(&run_id).unwrap();
    let children = &recorded.fanouts.last().expect("a fan-out").children;
    assert_eq!(
        children[0].cwd.as_deref(),
        Some("/tmp/arena-143/candidate-a")
    );
    assert_eq!(
        children[1].cwd.as_deref(),
        Some("/tmp/arena-143/candidate-b")
    );
    assert_eq!(children[2].cwd.as_deref(), Some(parent_cwd.as_str()));
}

/// Issue #243: a fan-out child no longer names a model. The routing slot is
/// gone (ADR 0046): a child runs this chat's configuration, and a subbot that
/// decides its own is named when the stage's thread is started. A caller that
/// still names one is refused by name before any child is built, and every
/// child's chat is built from the work chat's configuration.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fanout_child_runs_the_work_chat_s_model() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the candidates differ in approach"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff, in full" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;

    // A child that names a model is refused, and nothing is built.
    let refusal = refused(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "candidate-a", "brief": "one approach", "model": "review" },
            { "label": "candidate-b", "brief": "another approach" },
        ]}),
    )
    .await;
    assert!(refusal.contains("no longer names a model"), "{refusal}");
    assert!(
        rig.store().get(&run_id).unwrap().live_fanout().is_none(),
        "a refused name starts no fan-out"
    );

    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "candidate-a", "brief": "one approach" },
            { "label": "candidate-b", "brief": "another approach" },
        ]}),
    )
    .await;
    let children = fanned["fanout"]["children"]
        .as_array()
        .expect("the children")
        .clone();
    // No row field claims a model: the children ran on this chat's.
    assert!(children[0]["model"].is_null(), "{children:?}");
    assert!(children[1]["modelLabel"].is_null(), "{children:?}");

    let parent_model = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the work chat")
        .config
        .clone()
        .expect("a configuration")
        .model;
    let config = |child: &Value| {
        let chat = child["chatId"].as_str().expect("a child chat");
        rig.core
            .workspace
            .chat(chat)
            .unwrap()
            .expect("the child chat exists")
            .config
            .clone()
            .expect("a configuration")
    };
    assert_eq!(config(&children[0]).model, parent_model);
    assert_eq!(config(&children[1]).model, parent_model);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fanout_child_inherits_the_work_chat_s_access_mode() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let mut parent_config = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the work chat exists")
        .config
        .clone()
        .expect("a configuration");
    parent_config.sandbox = zeron_proto::SandboxLevel::WorkspaceWrite;
    parent_config.access = zeron_proto::AccessMode::AutoAcceptEdits;
    rig.core
        .workspace
        .set_chat_config(&chat, &parent_config)
        .expect("set parent config");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["both candidates are sound"] }),
    ).await, "feature").await;
    let _run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff, in full" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;

    let writer_cwd = rig.repo.to_str().expect("the repo path").to_string();
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "reader", "brief": "read the diff and report" },
            { "label": "writer", "brief": "edit a candidate change", "readOnly": false, "cwd": writer_cwd },
        ]}),
    )
    .await;
    let children = fanned["fanout"]["children"]
        .as_array()
        .expect("the children");
    let config = |child: &Value| {
        let child_chat = child["chatId"].as_str().expect("a child chat");
        rig.core
            .workspace
            .chat(child_chat)
            .unwrap()
            .expect("the child chat exists")
            .config
            .clone()
            .expect("a configuration")
    };
    assert_eq!(
        config(&children[0]).access,
        zeron_proto::AccessMode::AutoAcceptEdits,
        "a read-only child inherits the access mode"
    );
    assert_eq!(
        config(&children[0]).sandbox,
        zeron_proto::SandboxLevel::ReadOnly
    );
    assert_eq!(
        config(&children[1]).access,
        zeron_proto::AccessMode::AutoAcceptEdits,
        "a writing child inherits the access mode"
    );
    assert_eq!(
        config(&children[1]).sandbox,
        zeron_proto::SandboxLevel::WorkspaceWrite
    );
}

/// The reviewer's capability comes from the subbot row, not from a reviewer-only
/// override: a subbot that is not configured read-only gets the ordinary
/// conversation configuration (write-capable sandbox, full access).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_subbot_that_is_not_read_only_keeps_the_normal_configuration() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({
            "subbotId": "ada-writer-reviewer",
            "name": "writer-reviewer",
            "scope": "own",
            "ownerBotId": "ada",
            "memory": "off",
            "readOnly": false,
        }),
    )
    .await
    .expect("createSubbot");
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({ "role": "reviewer", "bot": "ada", "subbot": "ada-writer-reviewer" }),
    )
    .await
    .expect("setRoleBinding");

    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the diff is safe"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let run = rig.store().get(&run_id).unwrap();
    let thread = run.thread("reviewer").expect("the review thread");
    assert_eq!(
        thread.subbot_id.as_deref(),
        Some("ada-writer-reviewer")
    );
    let row = rig
        .core
        .workspace
        .chat(&thread.chat_id)
        .unwrap()
        .expect("the review chat exists");
    let config = row.config.clone().expect("a configuration");
    assert_eq!(
        config.sandbox,
        zeron_proto::SandboxLevel::WorkspaceWrite,
        "read_only: false is not overridden to read-only for reviewers"
    );
    assert_eq!(
        config.access,
        zeron_proto::AccessMode::FullAccess,
        "no reviewer-only access override"
    );
}

/// ADR 0046 §5: a workflow names only roles, and the role's subbot decides what
/// the review runs on. The thread and the verdict row record that identity, so
/// "an independent reviewer" is checkable rather than claimed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_runs_as_the_subbot_the_role_resolves_to() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    // The reviewer-type subbot ADR 0046's amendment describes: no memory, a
    // narrower model, read-only.
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({
            "subbotId": "ada-reviewer",
            "name": "reviewer",
            "scope": "own",
            "ownerBotId": "ada",
            "model": { "inheritParent": false, "binding": { "harness": "mock", "model": "mock-2", "reasoning": "high" } },
            "memory": "off",
            "readOnly": true,
        }),
    )
    .await
    .expect("createSubbot");
    // And the role's binding (issue #241): the bot's own row says who fills
    // `reviewer`, which is what the sidepane writes and the review reads.
    let bound = rig
        .rpc(
            methods::SET_ROLE_BINDING,
            json!({ "role": "reviewer", "bot": "ada", "subbot": "ada-reviewer" }),
        )
        .await
        .expect("setRoleBinding");
    let reviewer = bound["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "reviewer")
        .expect("reviewer listed");
    assert_eq!(reviewer["overrideSubbotId"], "ada-reviewer", "{bound}");

    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the diff is safe"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // The handover is the whole move (issue #301): recording the deliverable is
    // what opens the review, and the role's binding decides who runs it — the
    // implementer asks for nothing and knows no subbot's name.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(handed["transition"]["reviewOpened"], true, "{handed}");
    assert_eq!(handed["transition"]["wokeChat"], false, "{handed}");

    let run = rig.store().get(&run_id).unwrap();
    let thread = run.thread("reviewer").expect("the review thread");
    assert_eq!(thread.subbot_id.as_deref(), Some("ada-reviewer"));
    let review_chat = thread.chat_id.clone();
    let row = rig
        .core
        .workspace
        .chat(&review_chat)
        .unwrap()
        .expect("the review chat exists");
    assert_eq!(row.subbot_id.as_deref(), Some("ada-reviewer"));
    let config = row.config.clone().expect("a configuration");
    assert_eq!(
        config.model.as_deref(),
        Some("mock-2"),
        "the subbot's model, not only the row"
    );
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    assert_eq!(
        config.sandbox,
        zeron_proto::SandboxLevel::ReadOnly,
        "the reviewer subbot's own read-only setting keeps it from writing"
    );
    assert_eq!(
        config.access,
        zeron_proto::AccessMode::FullAccess,
        "the subbot gets conversation_config's normal access mode"
    );

    // A subbot named but not serving this bot is refused by name, and the
    // refusal leaves the recorded thread exactly as it was.
    let refusal = rig
        .rpc(
            methods::START_WORKFLOW_REVIEW,
            json!({ "run": run_id, "subbot": "nobody" }),
        )
        .await
        .expect_err("a name nothing answers is refused");
    assert!(refusal.contains("nobody"), "{refusal}");
    let run = rig.store().get(&run_id).unwrap();
    let threads = run
        .threads
        .iter()
        .filter(|row| row.role == "reviewer")
        .count();
    assert_eq!(threads, 1, "one review thread, not a second one: {run:?}");
    assert_eq!(
        run.thread("reviewer")
            .and_then(|row| row.subbot_id.clone())
            .as_deref(),
        Some("ada-reviewer")
    );
}

/// A user turn in `chat` that works in `cwd`: what the app dispatches, and the
/// only thing a run's threads — and a turn revived after a restart — take their
/// place from (issue #297). The chat row is not it: a bot's conversation row is
/// its home.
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
        sandbox: zeron_proto::SandboxLevel::WorkspaceWrite,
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

/// Issue #297: a run works where its turn did, not where the chat row says. The
/// run records that checkout durably, and a fan-out child that names none runs
/// there — the dogfood (#296) had every child recorded in the bot's home while
/// the work happened in `/tmp/dogfood296/work/toy2`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_records_the_cwd_its_turn_carried_and_its_children_run_there() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let home = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the work chat exists")
        .cwd
        .expect("the conversation has a folder");
    let work = "/tmp/issue-297/work";
    assert_ne!(
        home, work,
        "the row must not be the answer this test proves"
    );
    rig.core
        .sessions
        .dispatch(
            &chat,
            HarnessId::Mock,
            turn_in("implement the change", work),
            None,
        )
        .await
        .expect("the turn starts");
    rig.wait_for("the turn ran", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("implement the change"))
    })
    .await;

    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the change is in the checkout the turn used"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(
        started["run"]["cwd"], work,
        "the run records the turn's working directory, not the chat row's: {started}"
    );
    assert_eq!(
        rig.store().get(&run_id).unwrap().cwd.as_deref(),
        Some(work),
        "and keeps it durably, so a restart reads the same place"
    );

    // The entry stage fans out; neither child names a checkout, so both run
    // where the run does.
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "candidate-a", "brief": "one approach" },
            { "label": "candidate-b", "brief": "another approach" },
        ]}),
    )
    .await;
    let children = fanned["fanout"]["children"]
        .as_array()
        .expect("children")
        .clone();
    assert_eq!(children.len(), 2);
    for child in &children {
        assert_eq!(
            child["cwd"], work,
            "a child that names no checkout runs in the run's: {child}"
        );
        let row = rig
            .core
            .workspace
            .chat(child["chatId"].as_str().expect("a child chat"))
            .unwrap()
            .expect("the child chat exists");
        assert_eq!(
            row.cwd.as_deref(),
            Some(work),
            "the child's own row is where it runs, not the parent's home"
        );
    }
}

/// Issue #297: the reviewer thread reads the work where it was done. It is a
/// child of the work chat, but its checkout is the run's — the dogfood's
/// reviewer ran in the bot's home for a run that worked in a tmp checkout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_thread_runs_in_the_runs_checkout_not_the_bot_home() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let home = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the work chat exists")
        .cwd
        .expect("the conversation has a folder");
    let work = "/tmp/issue-297/reviewed";
    assert_ne!(home, work);
    rig.core
        .sessions
        .dispatch(
            &chat,
            HarnessId::Mock,
            turn_in("implement the change", work),
            None,
        )
        .await
        .expect("the turn starts");
    rig.wait_for("the turn ran", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("implement the change"))
    })
    .await;

    let tools = rig.tools(&chat);

    // A real reviewer: a subbot of its own, so its home is a folder of its own
    // and ADR 0046 would put its turn there — the run's checkout has to outrank
    // that (issue #297).
    rig.core
        .workspace
        .upsert_subbot(&zeron_proto::Subbot {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            description: Some("Reviews the diff and the run's evidence.".into()),
            scope: zeron_proto::SubbotScope::Own,
            owner_bot_id: Some("ada".into()),
            device_id: rig.core.device_id.clone(),
            home: None,
            model: Default::default(),
            memory: zeron_proto::SubbotMemory::Off,
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            read_only: true,
            done_at: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
        })
        .expect("a reviewer subbot");
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({ "role": "reviewer", "bot": "ada", "subbot": "reviewer" }),
    )
    .await
    .expect("setRoleBinding");
    route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the reviewer can read the change"] }),
    ).await, "feature").await;
    // The handover is what opens the review (issue #301), and the role's
    // binding decides which subbot runs it.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the diff, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    assert_eq!(
        role_thread(&handed["run"], "reviewer")["subbotId"], "reviewer",
        "the role's binding names the reviewer: {handed}"
    );
    let row = rig
        .core
        .workspace
        .chat(&review_chat)
        .unwrap()
        .expect("the review chat exists");
    assert_eq!(row.parent_chat_id.as_deref(), Some(chat.as_str()));
    assert_eq!(
        row.cwd.as_deref(),
        Some(work),
        "the reviewer reads the run's checkout, not the work chat's home"
    );
    // And it runs there: the brief reaches the harness in the run's checkout,
    // not in the subbot's home, which is where a subbot's thread would stand.
    rig.wait_for("the reviewer's brief was dispatched", |rig| {
        rig.cwds()
            .iter()
            .any(|(prompt, _)| prompt.contains("the reviewer can read the change"))
    })
    .await;
    let brief = rig
        .cwds()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("the reviewer can read the change"))
        .expect("the reviewer's brief");
    assert_eq!(
        brief.1, work,
        "the reviewer's turn stands where the run worked, not in its subbot home"
    );
}

/// Issue #959: a workflow task started in a project opens its triage reviewer
/// before the drain has cut the thread's worktree, so the reviewer is born in
/// the shared checkout and reads whatever branch sits there. The reviewer must
/// stand in the run's linked worktree, like the implementer's thread does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_triage_reviewer_for_a_project_task_stands_in_the_threads_worktree() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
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
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(project.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let project_path = project.to_string_lossy().into_owned();
    let worktrees = dir.path().join("worktrees");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "path": project_path,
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
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the worktree directory");

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "fix the importer",
            "brief": "Make the importer accept the sample file.",
            "workflow": "development",
            "criteria": ["the importer accepts the sample file"],
            "project": "pond",
        }),
    )
    .await;
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task thread's chat")
        .to_string();
    let reviewer_chat = role_chat(&started["run"], "triage");

    // The drain cuts the implementer's worktree and stamps every checkout
    // field; the reviewer's row must follow it.
    rig.wait_for("the task thread's worktree is cut and stamped", |rig| {
        let Some(row) = rig.core.workspace.chat(&worker_chat).ok().flatten() else {
            return false;
        };
        let Some(cwd) = row.cwd.filter(|cwd| *cwd != project_path) else {
            return false;
        };
        let workspace = rig
            .core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&worker_chat))
            .and_then(|thread| thread.workspace)
            .and_then(|workspace| workspace.path);
        row.source_context.as_ref().map(|context| context.cwd.as_str()) == Some(cwd.as_str())
            && workspace.as_deref() == Some(cwd.as_str())
    })
    .await;
    let worker_row = rig
        .core
        .workspace
        .chat(&worker_chat)
        .unwrap()
        .unwrap();
    let worker_cwd = worker_row.cwd.clone().expect("the worker's cwd");
    assert_ne!(worker_cwd, project_path, "the worker left the shared checkout");
    let branch = worker_row.branch.clone().expect("the worker's branch");
    assert!(branch.starts_with("zeron/"), "the worktree branch: {branch}");
    let worker_context = worker_row
        .source_context
        .as_ref()
        .expect("the worker's source context");
    assert_eq!(worker_context.cwd, worker_cwd);
    assert_eq!(worker_context.branch, branch);
    assert_eq!(
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&worker_chat))
            .and_then(|thread| thread.workspace)
            .and_then(|workspace| workspace.path)
            .as_deref(),
        Some(worker_cwd.as_str()),
        "the worker's BotThread workspace.path follows the worktree"
    );

    let reviewer_row = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .expect("the reviewer chat exists");
    assert_eq!(
        reviewer_row.cwd.as_deref(),
        Some(worker_cwd.as_str()),
        "the triage reviewer must stand in the thread's worktree ({worker_cwd}), \
         not the shared checkout ({project_path})"
    );
    let reviewer_context = reviewer_row
        .source_context
        .as_ref()
        .expect("the reviewer's source context");
    assert_eq!(reviewer_context.cwd, worker_cwd);
    assert_eq!(reviewer_context.branch, branch);
    assert_eq!(
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&reviewer_chat))
            .and_then(|thread| thread.workspace)
            .and_then(|workspace| workspace.path)
            .as_deref(),
        Some(worker_cwd.as_str()),
        "the reviewer's BotThread workspace.path follows the worktree"
    );
    // And the reviewer's turn runs in that worktree, not the shared checkout.
    rig.wait_for("the reviewer's brief was dispatched", |rig| {
        rig.cwds().iter().any(|(prompt, cwd)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("the importer accepts the sample file")
                && *cwd == worker_cwd
        })
    })
    .await;
}

/// Issue #959: an existing reviewer thread re-pointed at a moved run checkout
/// gets the checkout's cwd, branch, source context and BotThread workspace path,
/// not only its cwd.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_reviewer_is_restamped_when_the_runs_checkout_moves() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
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
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(project.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let project_path = project.to_string_lossy().into_owned();
    let worktrees = dir.path().join("worktrees");
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "path": project_path,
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
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the worktree directory");

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "fix the importer",
            "brief": "Make the importer accept the sample file.",
            "workflow": "development",
            "criteria": ["the importer accepts the sample file"],
            "project": "pond",
        }),
    )
    .await;
    let run_id = started["run"]["id"]
        .as_str()
        .expect("a run id")
        .to_string();
    let reviewer_chat = role_chat(&started["run"], "triage");

    // The initial triage review was opened in the task's own worktree.
    let initial = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .expect("the reviewer chat exists");
    assert_ne!(
        initial.cwd.as_deref(),
        Some(project_path.as_str()),
        "the initial reviewer must not stand in the shared checkout"
    );
    let moved = worktrees.join("pond").join("second");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    git(&[
        "worktree",
        "add",
        "-b",
        "zeron/second",
        &moved.to_string_lossy(),
        "HEAD",
    ]);
    let moved_path = moved.to_string_lossy().into_owned();
    rig.store()
        .set_cwd(&run_id, &moved_path, chrono::Utc::now())
        .expect("move the run's checkout");
    rig.rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("re-open the existing review");

    let row = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .expect("the reviewer chat exists");
    assert_eq!(
        row.cwd.as_deref(),
        Some(moved_path.as_str()),
        "the reviewer chat follows the run's checkout"
    );
    assert_eq!(
        row.branch.as_deref(),
        Some("zeron/second"),
        "the reviewer branch follows the run's checkout"
    );
    let context = row
        .source_context
        .as_ref()
        .expect("the reviewer's source context");
    assert_eq!(context.cwd, moved_path);
    assert_eq!(context.branch, "zeron/second");
    assert_eq!(
        rig.core
            .doc_host
            .bot_threads()
            .and_then(|threads| threads.of_child(&reviewer_chat))
            .and_then(|thread| thread.workspace)
            .and_then(|workspace| workspace.path)
            .as_deref(),
        Some(moved_path.as_str()),
        "the reviewer's BotThread workspace.path follows the run's checkout"
    );
}

/// Issue #959: when the drain cannot cut the task's worktree, `triage` still
/// opens its reviewer in bounded time instead of waiting forever for a checkout
/// that will never appear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_triage_reviewer_opens_when_the_worktree_cannot_be_cut() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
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
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(project.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let project_path = project.to_string_lossy().into_owned();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "pond-space",
            "deviceId": rig.core.device_id,
            "path": project_path,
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
    // A worktree root that contains the repository makes `git worktree add`
    // refuse, so the drain cannot cut a checkout for this task.
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": dir.path() }),
    )
    .await
    .expect("choose the worktree directory");

    let tools = rig.tools(&chat);
    let started_at = std::time::Instant::now();
    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "fix the importer",
            "brief": "Make the importer accept the sample file.",
            "workflow": "development",
            "criteria": ["the importer accepts the sample file"],
            "project": "pond",
        }),
    )
    .await;
    assert!(
        started_at.elapsed() < Duration::from_secs(15),
        "triage must not stall when the worktree cannot be cut"
    );
    let reviewer_chat = role_chat(&started["run"], "triage");
    let row = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .expect("the reviewer chat exists");
    assert_eq!(
        row.cwd.as_deref(),
        Some(project_path.as_str()),
        "the reviewer falls back to the run's current checkout"
    );
}

/// A stage's declared forge steps run at its gate (issue #292): the pull
/// request before the work is reviewed, the reviewer's verdict on that pull
/// request before the run walks past it. The engine takes the stage's declared
/// transitions itself now (issue #301), so the gate binds on the engine's own
/// moves too: a forge that refuses stops the move it gated, the refusal is the
/// exception the run's chat is woken about, and `advance` is how the chat
/// retries the step once the forge answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stage_publishes_its_declared_forge_steps_at_its_gate() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the gate holds", "the verdict lands"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // A forge that refuses: the deliverable is still recorded, the engine tries
    // the gate `implement` declares, and the refused write keeps the run where
    // it was — named in the reply's `transition`, recorded as the run's
    // attention, and kept as a `publications` row.
    rig.forge.refuse_next("the forge is unreachable");
    let recorded = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the gate and its tests",
            "content": "recording the handover publishes before it moves.",
        }),
    )
    .await;
    assert_eq!(
        recorded["run"]["stage"], "implement",
        "a refused gate does not move the run: {recorded}"
    );
    let waiting = recorded["transition"]["waiting"]
        .as_str()
        .expect("the refusal the engine woke the chat about");
    assert!(
        waiting.contains("`publish-pr` on stage `implement` was not published"),
        "{waiting}"
    );
    assert!(waiting.contains("unreachable"), "{waiting}");
    let run = rig.store().resolve(&run_id).expect("the run");
    // The run was filed as an issue when it started (issue #362), and the gate
    // that refused is the pull request's: two rows, the issue first.
    assert_eq!(run.publications.len(), 2, "{run:?}");
    assert_eq!(
        (run.publications[1].step, run.publications[1].published),
        (PublicationStep::PullRequest, false)
    );
    assert!(run.publications[1].detail.contains("unreachable"));
    let attention = run
        .attention_at("implement")
        .expect("the refusal is the run's recorded exception");
    assert!(attention.reason.contains("unreachable"), "{attention:?}");

    // The chat takes the step the engine could not: `advance` retries the
    // gate, a forge that answers publishes and moves the run, and the move
    // clears the exception the wait recorded.
    let moved = call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review");
    assert_eq!(
        moved["transition"]["reviewOpened"], true,
        "the judged stage's reviewer is opened on entry: {moved}"
    );
    let rows = moved["run"]["publications"].as_array().expect("the trace");
    assert_eq!(
        rows.len(),
        3,
        "the issue, the refusal and the publication: {moved}"
    );
    let published = rows.last().expect("the row");
    assert_eq!(published["step"], "publish-pr");
    assert_eq!(published["stage"], "implement");
    assert_eq!(published["published"], true);
    assert_eq!(published["url"], "https://github.com/acme/zeron/pull/1");
    assert_eq!(published["by"], chat, "whose move ran the step");
    let run = rig.store().resolve(&run_id).expect("the run");
    assert!(
        run.attention.is_none(),
        "a stage left clears the wait it recorded: {run:?}"
    );
    let request = rig.forge.requests().pop().expect("the pull request");
    assert_eq!(request.step, PublishStep::PullRequest);
    assert_eq!(request.stage, "implement");
    // The body is the run's own record, not a summary of it.
    assert!(request.body.contains("the gate holds"), "{}", request.body);
    assert!(
        request.body.contains("`implementation-report`"),
        "{}",
        request.body
    );

    // `review` declares `post-review`: recording the verdict is the trigger
    // now, and the judgment the move consumes is posted to the pull request
    // `publish-pr` opened before the run walks past it.
    let judged = rig_verdict(&rig, &run_id, "loopBack", "the guard is not tested").await;
    assert_eq!(judged["run"]["stage"], "fix");
    assert_eq!(judged["transition"]["stage"], "fix");
    let request = rig.forge.requests().pop().expect("the review");
    assert_eq!(request.step, PublishStep::Review);
    assert_eq!(request.stage, "review");
    assert_eq!(
        request.pull_request.as_deref(),
        Some("https://github.com/acme/zeron/pull/1"),
        "the review goes to the pull request the run published"
    );
    assert!(request.body.contains("`loopBack`"), "{}", request.body);
    assert!(
        request.body.contains("the guard is not tested"),
        "{}",
        request.body
    );
    let run = rig.store().resolve(&run_id).expect("the run");
    let review = run.publications.last().expect("the review row");
    assert_eq!((review.step, review.published), (PublicationStep::Review, true));
    assert!(
        review
            .url
            .as_deref()
            .unwrap_or_default()
            .starts_with("https://github.com/acme/zeron/pull/1"),
        "{review:?}"
    );
    assert_eq!(
        review.verdict.as_deref(),
        run.history.last().and_then(|step| step.verdict.as_deref()),
        "the row names the verdict the move consumed"
    );

    // The gate is where the stage's own contract still binds: `fix` owes its
    // report before the run goes back to review, and a move asked for early is
    // refused before anything is written to the forge.
    let before = rig.forge.requests().len();
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "fix-review" }),
    )
    .await;
    assert!(refusal.contains("fix-report"), "{refusal}");
    assert_eq!(
        rig.forge.requests().len(),
        before,
        "a move refused before the gate writes nothing to the forge"
    );

    // A fix round's commits reach the pull request (ADR 0061 §2): `fix`
    // declares `publish-pr` too, so recording its report pushes the branch and
    // adopts the pull request the first gate opened — the same URL, not a
    // second one. Without this the second review and the merge proposal
    // certify a tree the forge does not hold.
    let recorded = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "fix-report",
            "summary": "the guard has a test",
            "content": "added the test the first review asked for.",
        }),
    )
    .await;
    assert_eq!(recorded["run"]["stage"], "review");
    assert_eq!(recorded["transition"]["stage"], "review");
    let request = rig.forge.requests().pop().expect("the fix's push");
    assert_eq!(request.step, PublishStep::PullRequest);
    assert_eq!(request.stage, "fix", "the gate of the stage being left");
    let run = rig.store().resolve(&run_id).expect("the run");
    let published: Vec<&str> = run
        .publications
        .iter()
        .filter(|row| row.step == PublishStep::PullRequest && row.published)
        .filter_map(|row| row.url.as_deref())
        .collect();
    assert_eq!(
        published, ["https://github.com/acme/zeron/pull/1"; 2],
        "one pull request, published at both gates: {run:?}"
    );
    assert_eq!(
        run.publications
            .iter()
            .filter(|row| row.step == PublishStep::PullRequest && row.published)
            .map(|row| row.stage.as_str())
            .collect::<Vec<&str>>(),
        ["implement", "fix"]
    );

    // The second review lands on that same pull request, and the run reaches
    // the stage whose certification the person reads.
    let judged = rig_verdict(&rig, &run_id, "advance", "the guard is tested now").await;
    assert_eq!(judged["run"]["stage"], "merge-proposal");
    let request = rig.forge.requests().pop().expect("the second review");
    assert_eq!(request.step, PublishStep::Review);
    assert_eq!(
        request.pull_request.as_deref(),
        Some("https://github.com/acme/zeron/pull/1"),
        "the second verdict lands on the pull request the fix was pushed to"
    );
    assert!(
        request.body.contains("the guard is tested now"),
        "{}",
        request.body
    );
}

/// Issue #338: on a `confirm` workflow the reviewer's certification of
/// `merge-proposal` reaches the person's forge *before* the merge decision, and
/// the person's own `advance` is never posted as though the reviewer wrote it.
///
/// The two facts are separate (ADR 0058): the reviewer thread's `advance`
/// certifies the stage, and the person's `advance` answers the merge gate. The
/// engine used to refuse the last move at its preview — the person had not
/// decided — and publish nothing, then publish the person's decision note as
/// the `merge-proposal` review once it finally moved. Now the stage's declared
/// gate runs as soon as the reviewer certifies it, carrying the reviewer's
/// verdict, and the person's later move reads the row back instead of writing a
/// second, relabelled review.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirm_merge_proposal_publishes_the_reviewers_verdict_before_the_person_decides() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // The bundled `development` is `auto` (issue #379); this test is about the
    // `confirm` wait, so the template says so in the bot's own file.
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the proposal is certified before the decision"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // Walk to `merge-proposal`: the implementation is published and reviewed,
    // the reviewer's pass lands the run in the proposal stage.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    let proposing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");

    // The reviewer certifies the proposal. The run cannot move into `done` — the
    // bundled template is `confirm` and the person has not spoken — but the
    // stage's `post-review` still goes out, because that certification is what
    // the person is being asked to read and decide on.
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        certified["run"]["stage"], "merge-proposal",
        "the person's word is still missing: {certified}"
    );
    assert!(
        certified["transition"]["waiting"]
            .as_str()
            .unwrap_or_default()
            .contains("confirm"),
        "the run records the confirm wait: {certified}"
    );
    let published = rig.forge.requests().pop().expect("the proposal's review");
    assert_eq!(published.step, PublishStep::Review);
    assert_eq!(published.stage, "merge-proposal");
    assert!(
        published
            .body
            .contains("the proposal matches what was reviewed"),
        "the forge holds the reviewer's certification, not a decision note: {}",
        published.body
    );
    assert!(
        !published.body.contains("I merged"),
        "nothing the person said is in the phase before they decide: {}",
        published.body
    );
    let reviewer_verdict = rig
        .store()
        .get(&run_id)
        .expect("the run")
        .verdicts
        .last()
        .expect("the reviewer's verdict")
        .id
        .clone();
    let run = rig.store().get(&run_id).expect("the run");
    let row = run
        .publications
        .iter()
        .rev()
        .find(|row| row.step == PublishStep::Review && row.stage == "merge-proposal")
        .expect("the proposal's publication row");
    assert!(row.published, "{row:?}");
    assert_eq!(
        row.verdict.as_deref(),
        Some(reviewer_verdict.as_str()),
        "the row names the reviewer's verdict, not a later person verdict: {row:?}"
    );

    // The person decides. The move now goes through, and the review step is not
    // run a second time: the row at this stage visit is the certification the
    // proposal already published.
    let before = rig
        .forge
        .requests()
        .iter()
        .filter(|request| request.step == PublishStep::Review && request.stage == "merge-proposal")
        .count();
    rig_verdict(&rig, &run_id, "advance", "I merged the proposal").await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(
        run.stage, "merge",
        "the person's word enters the merge stage: {run:?}"
    );
    assert_eq!(
        rig.forge
            .requests()
            .iter()
            .filter(
                |request| request.step == PublishStep::Review && request.stage == "merge-proposal"
            )
            .count(),
        before,
        "the person's decision posted no second review"
    );
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    let run = rig.store().get(&run_id).expect("the run");
    let rows: Vec<&zeron_proto::workflow::WorkflowPublication> = run
        .publications
        .iter()
        .filter(|row| {
            row.step == PublishStep::Review && row.stage == "merge-proposal" && row.published
        })
        .collect();
    assert_eq!(rows.len(), 1, "one certification per stage visit: {run:?}");
    assert_eq!(
        rows[0].verdict.as_deref(),
        Some(reviewer_verdict.as_str()),
        "the person's verdict never becomes the stage's review: {rows:?}"
    );
}

/// Issue #354: merging the pull request in a `confirm` workflow settles the run
/// itself. In the #349 dogfooding the bot merged PR #350 on the person's
/// instruction and was then asked a second time whether it could close the task,
/// because `mergeMode: confirm` still waited for a separate person verdict.
///
/// Merging is the person's word already given: the run published the pull
/// request, the person merged it, and the last gate was only waiting to be told
/// they had. The forge is the record of that — so the read that notices the wait
/// (`workflow_state`) asks the forge about the pull request the run published,
/// records the person's own verdict when it is merged, and drives the template's
/// declared last step. A pull request that is not merged writes nothing, and a
/// person who asked for another round is never overwritten by it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_pull_request_settles_a_confirm_run_without_asking_the_person_again() {
    let rig = Rig::new();
    let _chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the merged pull request settles the run"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let task_id = started["task"]["taskId"]
        .as_str()
        .expect("an id")
        .to_string();
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let tools = rig.tools_as(&worker_chat, None);

    // Walk to the person's gate: implement, review, the proposal, and the
    // reviewer's certification of it.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    let proposing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        certified["run"]["stage"], "merge-proposal",
        "the person's word is still missing: {certified}"
    );
    let pull_request = rig
        .store()
        .get(&run_id)
        .expect("the run")
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("the run published its pull request");

    // The pull request is still open: the read changes nothing, and the run
    // waits for the person exactly as it did.
    let waiting = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(waiting["run"]["stage"], "merge-proposal", "{waiting}");
    assert_eq!(
        rig.tasks().get(&task_id).expect("the task").status,
        zeron_proto::TaskStatus::WaitingUser,
        "the task says who the wait is for (ADR 0064, #339)"
    );
    assert!(
        rig.store()
            .get(&run_id)
            .expect("the run")
            .unspent_person_verdict("merge-proposal")
            .is_none(),
        "an open pull request records no person verdict"
    );
    assert!(
        rig.store()
            .get(&run_id)
            .expect("the run")
            .attention
            .is_some(),
        "the run records the exception it is waiting on"
    );

    // The person merges it on the forge. The next read settles the run: the
    // person's own verdict is on the ledger, and the template's `merge-done`
    // step has been taken — no second question, and no second review posted.
    rig.forge.merge(&pull_request);
    let reviews_before = rig
        .forge
        .requests()
        .iter()
        .filter(|request| request.step == PublishStep::Review)
        .count();
    let settled = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        settled["run"]["stage"], "done",
        "the merged pull request finished the run: {settled}"
    );
    let run = rig.store().get(&run_id).expect("the run");
    let verdict = run
        .verdicts
        .iter()
        .rev()
        .find(|verdict| verdict.stage == "merge-proposal" && verdict.is_person())
        .expect("the person's own verdict");
    assert!(
        verdict.reason.contains(&pull_request),
        "the verdict names the merge it stands on: {verdict:?}"
    );
    assert_eq!(
        run.history.last().map(|step| step.edge.as_deref()),
        Some(Some("merge-done")),
        "the template's last step is what moved it: {run:?}"
    );
    assert_eq!(
        rig.forge
            .requests()
            .iter()
            .filter(|request| request.step == PublishStep::Review)
            .count(),
        reviews_before,
        "settling posts no review the reviewer did not write"
    );
    // The task follows the run (ADR 0064, #339): the settlement's move is the
    // ordinary one, so the task closes with it — the same fact the person's own
    // verdict produces, reached without asking them twice.
    let task = rig.tasks().get(&task_id).expect("the task");
    assert_eq!(
        task.status,
        zeron_proto::TaskStatus::Done,
        "the merged pull request closed the task with the run: {task:?}"
    );
    assert!(!task.run_waiting, "nothing is waiting: {task:?}");

    // Once, not once per read: the run is finished and stays finished.
    let again = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(again["run"]["stage"], "done", "{again}");
    assert_eq!(
        rig.store()
            .get(&run_id)
            .expect("the run")
            .verdicts
            .iter()
            .filter(|verdict| verdict.stage == "merge-proposal" && verdict.is_person())
            .count(),
        1,
        "a second read records no second verdict"
    );
}

/// A person who asked for another round is the person's word too (issue #354):
/// their `loopBack` on `merge-proposal` is an answer, so a merged pull request
/// must not overwrite it with a settlement they did not give.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_loop_back_is_not_overwritten_by_a_merge() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["another round is the answer"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    let pull_request = rig
        .store()
        .get(&run_id)
        .expect("the run")
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("the run published its pull request");

    // The person asks for another round, and the pull request ends up merged
    // anyway (they merged it elsewhere, or it was merged as it stood). The
    // answer on the run is theirs: the engine records no verdict over it.
    rig_verdict(&rig, &run_id, "loopBack", "not yet: one more round").await;
    rig.forge.merge(&pull_request);
    let state = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        state["run"]["stage"], "fix",
        "the person's loopBack moved the run to fix and stays the answer: {state}"
    );
    assert_eq!(
        rig.store()
            .get(&run_id)
            .expect("the run")
            .verdicts
            .iter()
            .filter(|verdict| verdict.stage == "merge-proposal" && verdict.is_person())
            .count(),
        1,
        "no settlement verdict is added over the person's own"
    );
}

/// A run with nowhere to publish to is a legitimate run (issue #292, ADR 0061):
/// the gate does not silently retire every non-repository task. `publish-pr`
/// is skipped, the omission is a ledger row saying so (`skipped/no-repo`), and
/// the stage still moves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_with_no_forge_skips_its_publish_step_and_the_ledger_says_so() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the walk survives", "the omission is recorded"] }),
    ).await, "feature").await;

    // The bundled template omits the policy on `implement`, and omitting it
    // means `skip`: the state view says so before the gate is met — after the
    // deliverable lands the engine has already moved the run, and `contract`
    // shows the stage it is in. The issue was filed at `triage`; `implement`
    // declares the pull request, and its omitted policy means `skip` (issue
    // #362).
    let before = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        before["run"]["contract"]["publishes"][0]["step"],
        "publish-pr"
    );
    assert_eq!(
        before["run"]["contract"]["publishes"][0]["onUnavailable"], "skip",
        "the bundled template omits the policy, which means skip"
    );

    rig.forge
        .unavailable_next("this run names no checkout, so there is nowhere to publish from");
    let moved = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "an investigation with no repository",
            "content": "nothing to push: this task never becomes a pull request.",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review");
    assert_eq!(moved["transition"]["stage"], "review");
    let skipped = moved["run"]["publications"]
        .as_array()
        .expect("the ledger's forge rows")
        .last()
        .expect("the skipped step");
    assert_eq!(skipped["step"], "publish-pr");
    assert_eq!(skipped["stage"], "implement");
    assert_eq!(skipped["published"], false);
    assert_eq!(
        skipped["skipped"], true,
        "the row says it was skipped: {skipped}"
    );
    assert_eq!(skipped["url"], json!(null));
    let detail = skipped["detail"].as_str().unwrap_or_default();
    assert!(detail.starts_with("skipped/no-repo"), "{detail}");
    assert!(detail.contains("names no checkout"), "{detail}");
    // The run walked on: nothing was published, so the row is provenance and
    // not a cache a retry would read back.
    assert_eq!(
        moved["run"]["publications"].as_array().map(Vec::len),
        Some(2)
    );
}

/// Issue #362: the bundled `development` files the task as an issue when the
/// run starts, from the criteria frozen with it, and a start the forge refuses
/// is refused whole — no run is written, so nothing claims a task the forge
/// does not have. The pull request the gate opens is linked to that issue, and
/// the ledger reads both back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_files_its_issue_at_start_and_the_pull_request_closes_it() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);

    // A forge that refuses the issue refuses the start.
    rig.forge.refuse_next("the token cannot file issues");
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the issue is filed", "the pull request closes it"],
        }),
    )
    .await;
    assert!(
        refusal.contains("`publish-issue` on the entry stage `triage` was not published"),
        "{refusal}"
    );
    assert!(refusal.contains("cannot file issues"), "{refusal}");
    let requests = rig.forge.requests();
    assert_eq!(
        requests.len(),
        1,
        "only the issue was attempted: {requests:?}"
    );
    assert_eq!(requests[0].step, PublishStep::Issue);
    let state = call(&tools, "workflow_state", json!({})).await;
    assert!(
        state["run"].is_null(),
        "a refused start wrote no run: {state}"
    );

    // The forge answers: the run starts, and the issue is its first row.
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the issue is filed", "the pull request closes it"],
        }),
    ).await, "feature").await;
    assert_eq!(started["run"]["stage"], "implement");
    let issue = &started["run"]["issue"];
    assert_eq!(issue["step"], "publish-issue");
    assert_eq!(issue["stage"], "triage");
    assert_eq!(issue["published"], true);
    assert_eq!(issue["url"], "https://github.com/acme/zeron/issues/9");
    assert_eq!(issue["number"], 9);
    assert_eq!(started["run"]["publications"][0]["step"], "publish-issue");
    let request = rig.forge.requests().pop().expect("the issue");
    assert_eq!(request.step, PublishStep::Issue);
    assert_eq!(request.stage, "triage", "the entry stage files it");
    // The text is the run's own record, so the person's forge shows the
    // criteria the work is judged against rather than a paraphrase.
    assert!(request.title.contains("the issue is filed"), "{request:?}");
    assert!(
        request.body.contains("the pull request closes it"),
        "{request:?}"
    );

    // The pull request's body names the issue, so merging it closes the task.
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the issue-first flow",
            "content": "the run files its issue at start and the pull request closes it.",
        }),
    )
    .await;
    let pull = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::PullRequest)
        .expect("the pull request");
    assert!(
        pull.body.starts_with("Closes #9\n"),
        "the pull request closes the issue the run filed: {}",
        pull.body
    );
    // And a fix round's gate composes the same link, from the ledger rather
    // than from anything the work chat remembered.
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    rig_verdict(&rig, &run_id, "loopBack", "the link is not tested").await;
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "fix-report",
            "summary": "the link has a test",
            "content": "added the test the review asked for.",
        }),
    )
    .await;
    let fix = rig
        .forge
        .requests()
        .into_iter()
        .filter(|request| request.step == PublishStep::PullRequest)
        .next_back()
        .expect("the fix's gate");
    assert!(fix.body.starts_with("Closes #9\n"), "{}", fix.body);
    let run = rig.store().resolve(&run_id).expect("the run");
    assert_eq!(
        run.published_issue_number(),
        Some(9),
        "the ledger keeps the issue across the loop: {run:?}"
    );
    assert_eq!(
        run.publications
            .iter()
            .filter(|row| row.step == PublishStep::Issue)
            .count(),
        1,
        "one issue per run, however many gates publish: {run:?}"
    );
}

/// Issue #861: a workflow task started by `start_task` runs the entry stage's
/// forge step at birth too, so the issue it files is linked on the task — and an
/// issue the caller named explicitly is never overwritten by that automatic link.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_task_started_by_start_task_links_the_issue_it_files() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);

    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "file its issue",
            "brief": "Do the work with the issue on the task.",
            "workflow": "development",
            "criteria": ["the issue is linked to the task"],
        }),
    )
    .await;
    assert_eq!(started["task"]["issue"]["number"], 9, "{started}");
    assert_eq!(
        started["task"]["issue"]["url"],
        "https://github.com/acme/zeron/issues/9"
    );
    assert_eq!(started["run"]["issue"]["number"], 9, "{started}");

    let explicit = call(
        &tools,
        "start_task",
        json!({
            "title": "keep the explicit issue",
            "brief": "Do the work against the issue named already.",
            "workflow": "development",
            "criteria": ["the explicit issue stays linked"],
            "issue": "acme/crosspond#861",
        }),
    )
    .await;
    assert_eq!(
        explicit["task"]["issue"]["number"], 861,
        "the explicit link is not overwritten by the workflow's filed issue: {explicit}"
    );
    assert_eq!(
        explicit["run"]["issue"]["number"], 9,
        "the run still filed its own issue: {explicit}"
    );
    let issue_requests = rig
        .forge
        .requests()
        .into_iter()
        .filter(|request| request.step == PublishStep::Issue)
        .count();
    assert_eq!(issue_requests, 2, "both task starts ran publish-issue");
}

/// A person who already has an issue gets it adopted rather than a second one
/// filed beside it (issue #362): the reference in the criteria is what the
/// engine reads, and the row says which one it came from.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_adopts_the_issue_its_criteria_already_name() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["implement #292", "the tests are green"],
        }),
    ).await, "feature").await;
    let issue = &started["run"]["issue"];
    assert_eq!(issue["step"], "publish-issue");
    assert_eq!(
        issue["number"], 292,
        "the issue the criteria name is the one the run works on: {issue}"
    );
    assert_eq!(issue["url"], "https://github.com/acme/zeron/issues/292");
    assert!(
        issue["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("adopt"),
        "the row says it adopted rather than filed: {issue}"
    );
    // Nothing was filed beside it: the one forge write is the adoption.
    assert_eq!(
        rig.forge
            .requests()
            .iter()
            .filter(|request| request.step == PublishStep::Issue)
            .count(),
        1
    );
}

/// The engine's own composed text is never what a run "already names" (issue
/// #362, review round 1). The first version put `(issue #362)` in every issue
/// body's footer; the forge scanned the body it was handed, matched that bare
/// reference, and adopted #362 instead of filing — in crosspond itself, and in
/// any repository with an open #362. The composed text and the run's words are
/// separate fields now, and this test is the end-to-end one that would have
/// caught the bug: the body is the real composition, the references are the
/// run's own criteria, and nothing the engine wrote is up for adoption.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engines_composed_issue_text_is_never_adopted_as_a_reference() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the limiter survives a burst", "the drop is logged"],
        }),
    ).await, "feature").await;
    let issue = &started["run"]["issue"];
    assert_eq!(
        issue["number"], 9,
        "a run that names no issue files one, even though the engine's own text
         carries a number: {issue}"
    );

    let request = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::Issue)
        .expect("the issue step");
    // The run's words are the criteria and nothing else: the engine's
    // provenance footer is not one of them.
    assert_eq!(
        request.references,
        vec![
            "the limiter survives a burst".to_string(),
            "the drop is logged".to_string()
        ],
        "the adoption scan reads only what the run said"
    );
    assert!(
        request.body.contains("crosspond issue 362"),
        "the footer still names its provenance, without a bare reference: {}",
        request.body
    );
    assert!(
        !request.body.contains("#362"),
        "the composed body carries no `#N` for an adoption scan to find: {}",
        request.body
    );
    // And the pull request closes the run's own issue, not the engine's.
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the issue is ours" }),
    )
    .await;
    let pull = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::PullRequest)
        .expect("the pull request");
    assert!(
        pull.body.starts_with("Closes #9\n"),
        "the link names the issue the run filed: {}",
        pull.body
    );
}

/// A start with nowhere to publish to still starts (issue #362, ADR 0061): the
/// issue step is skipped under the bundled `skip`, the row says so, and the run
/// is open — a task with no repository is a legitimate task. A template that
/// means "no issue, no run" writes `on_unavailable: fail` and gets the refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_with_no_forge_skips_the_issue_and_still_opens_the_run() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    rig.forge
        .unavailable_next("this run names no checkout, so there is nowhere to file an issue");
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the walk survives"] }),
    ).await, "feature").await;
    assert_eq!(started["run"]["stage"], "implement");
    let row = &started["run"]["publications"][0];
    assert_eq!(row["step"], "publish-issue");
    assert_eq!(row["published"], false);
    assert_eq!(row["skipped"], true, "{row}");
    assert_eq!(row["number"], json!(null));
    assert!(
        started["run"]["issue"].is_null(),
        "nothing was filed: {started}"
    );
    let detail = row["detail"].as_str().unwrap_or_default();
    assert!(detail.starts_with("skipped/no-repo"), "{detail}");
}

/// A template that wants the issue as a hard gate says so, and a run with
/// nowhere to publish to is not started at all (issue #362).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_that_requires_the_issue_refuses_a_start_with_no_forge() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template(
        "ada",
        "filed",
        concat!(
            "title: Filed\n",
            "entry: report\n",
            "terminal: shipped\n",
            "mergeMode: auto\n",
            "stages: [report, shipped]\n",
            "contracts:\n",
            "  - stage: report\n",
            "    publishes:\n",
            "      - step: publish-issue\n",
            "        on_unavailable: fail\n",
        ),
        "# Filed\n\nNothing starts until the task has an issue.\n",
    );
    let tools = rig.tools(&chat);
    rig.forge
        .unavailable_next("this run names no checkout, so there is nowhere to file an issue");
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "filed",
            "criteria": ["the issue exists before the work"],
        }),
    )
    .await;
    assert!(
        refusal.contains("`publish-issue` on the entry stage `report` was not published"),
        "{refusal}"
    );
    assert!(refusal.contains("names no checkout"), "{refusal}");
    let state = call(&tools, "workflow_state", json!({})).await;
    assert!(
        state["run"].is_null(),
        "the refused start wrote no run: {state}"
    );
}

/// The policy is the template's (issue #292, ADR 0061): `on_unavailable: fail`
/// says the stage is not done until the forge has its copy, so a run with
/// nowhere to publish to is refused — and the ledger records the attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_that_requires_the_forge_refuses_a_run_with_no_checkout() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template(
        "ada",
        "gated",
        concat!(
            "title: Gated\n",
            "entry: draft\n",
            "terminal: shipped\n",
            // Nothing judged here: the person's word is not what this test is
            // about, so the terminal move does not wait for it.
            "mergeMode: auto\n",
            "stages: [draft, shipped]\n",
            "loops:\n",
            "  - edge: draft-shipped\n",
            "contracts:\n",
            "  - stage: draft\n",
            "    publishes:\n",
            "      - step: publish-pr\n",
            "        on_unavailable: fail\n",
        ),
        "# Gated\n\nNothing ships without a pull request.\n",
    );
    let tools = rig.tools(&chat);
    route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "gated", "criteria": ["the forge has it"] }),
    ).await, "feature").await;

    rig.forge
        .unavailable_next("this run names no checkout, so there is nowhere to publish from");
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "shipped", "edge": "draft-shipped" }),
    )
    .await;
    assert!(
        refusal.contains("`publish-pr` on stage `draft` was not published"),
        "{refusal}"
    );
    assert!(refusal.contains("names no checkout"), "{refusal}");
    let state = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        state["run"]["stage"], "draft",
        "the refused move did not happen"
    );
    let row = state["run"]["publications"]
        .as_array()
        .expect("the ledger's forge rows")
        .last()
        .expect("the refused attempt");
    assert_eq!(row["published"], false);
    assert_eq!(row["skipped"], false, "fail is not a skip: {row}");
}

/// Issue #787: a workflow's `publish-pr` stamps the run chat's checkout source
/// at the branch it just pushed, so the chat's own PR watch (and its thread
/// surfaces) follow the published pull request without waiting for another turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publishing_a_pull_request_stamps_the_chats_checkout_source() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "zeron/issue-787"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(repo.join("README.md"), "published\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-q", "-m", "init"]);
    let repo_path = repo.to_string_lossy().into_owned();
    rig.core
        .sessions
        .dispatch(
            &chat,
            HarnessId::Mock,
            turn_in("implement the published change", &repo_path),
            None,
        )
        .await
        .expect("the turn starts");
    rig.wait_for("the dispatch recorded its turn", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("implement the published change"))
    })
    .await;
    // The chat row follows the checkout too, so a later briefed turn does not
    // stamp the rig's own repo over the published branch.
    rig.core
        .workspace
        .set_chat_cwd(&chat, &repo_path)
        .expect("set chat cwd to the test checkout");
    // A stale stamp from an earlier branch: the publish gate replaces it.
    rig.core
        .workspace
        .set_chat_source_context(
            &chat,
            &zeron_proto::ConversationSourceContext {
                checkout_id: "stale".into(),
                repo_root: "/stale".into(),
                cwd: "/stale".into(),
                branch: "old-branch".into(),
                head_sha: None,
                observed_at: chrono::Utc::now(),
            },
        )
        .unwrap();

    let tools = rig.tools(&chat);
    route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the published pull request follows the chat's branch"] }),
    ).await, "feature").await;
    let moved = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "stamps the checkout source at publish",
            "content": "The pull request was published on the chat's branch.",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review");
    let row = rig
        .core
        .workspace
        .chat(&chat)
        .unwrap()
        .expect("the chat row");
    let source = row.source_context.expect("publish-pr stamped the source");
    assert_eq!(source.branch, "zeron/issue-787");
    assert_eq!(source.cwd, repo_path);
    assert_eq!(
        source.repo_root,
        std::fs::canonicalize(&repo).unwrap().to_string_lossy()
    );
    assert_ne!(source.checkout_id, "stale");
    assert!(source.head_sha.is_some());
}

/// Issue #317: a repository URL is intake, not a conversation. The bot clones it
/// into its home, registers the project and starts the task naming it — and the
/// thread the task starts gets the worktree, while the clone stays a clean
/// source. The run was written before the host cut that worktree, so it named
/// the clone; its reviewer then read the clone rather than the work. The drain
/// stamps the worktree on the run now, and a second task on the same project
/// reuses the clone and cuts a worktree of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_in_a_git_project_works_in_its_threads_worktree_not_the_clone() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // A clone in the bot's home, where the intake procedure (development skill
    // §0) leaves it, and a project registered for that folder.
    let clone = rig.home("ada").join("repos").join("pond");
    std::fs::create_dir_all(&clone).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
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
    // Issue #828: occupy every adjective-noun worktree branch, as a long-lived
    // repository does. The task must still get its own suffixed worktree.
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
    let clone_path = clone.to_string_lossy().into_owned();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "space-pond",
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
        json!({ "botId": "ada", "name": "pond" }),
    )
    .await
    .expect("link the project");
    // Worktrees under the rig, so the test touches no `~/.zeron`.
    let worktrees = rig.root.join("worktrees");
    rig.rpc(
        methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the worktree directory");

    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "start_task",
        json!({
            "title": "add a greeting",
            "brief": "add GREETING.md and commit it",
            "workflow": "development",
            "criteria": ["GREETING.md is in the thread's checkout"],
            "project": "pond",
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let thread_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("a thread chat")
        .to_string();

    // The thread's first turn: the host cuts the worktree before it runs.
    // (`create_worktree` answers with the canonical path, so the rows carry
    // `/private/var/…` under a macOS tempdir while `rig.root` keeps `/var/…`:
    // compare canonical paths, not the strings we wrote.)
    rig.wait_for("the implementer runs in a worktree", |rig| {
        rig.cwds().iter().any(|(prompt, cwd)| {
            prompt.contains("add GREETING.md") && cwd.contains("worktrees/pond/")
        })
    })
    .await;
    let row = rig
        .core
        .workspace
        .chat(&thread_chat)
        .unwrap()
        .expect("the thread chat exists");
    let worktree = row.cwd.clone().expect("the thread has a folder");
    assert_ne!(
        worktree, clone_path,
        "the thread does not work in the clone"
    );
    assert!(
        std::fs::canonicalize(&worktree)
            .unwrap()
            .starts_with(std::fs::canonicalize(&worktrees).unwrap()),
        "{worktree}"
    );
    assert!(
        row.branch
            .as_deref()
            .is_some_and(|branch| branch.starts_with("zeron/")),
        "the thread's branch is its own: {:?}",
        row.branch
    );
    // The run follows the worktree: that is where its reviewer will read.
    assert_eq!(
        rig.store().get(&run_id).unwrap().cwd.as_deref(),
        Some(worktree.as_str())
    );

    // The clone is a source: the work did not touch its tree or its branch.
    assert_eq!(git(&["status", "--porcelain"]), "", "the clone stays clean");
    assert_eq!(git(&["branch", "--show-current"]), "main");

    // The reviewer reads the checkout the work happened in, not the clone.
    let thread_tools = rig.tools_as(&thread_chat, None);
    call(
        &thread_tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "GREETING.md, added" }),
    )
    .await;
    call(
        &thread_tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    let begun = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("startWorkflowReview");
    let review_chat = begun["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    let review_row = rig
        .core
        .workspace
        .chat(&review_chat)
        .unwrap()
        .expect("the review chat exists");
    assert_eq!(
        review_row.cwd.as_deref(),
        Some(worktree.as_str()),
        "the reviewer reads the task's worktree, not the clone it was cut from"
    );
    rig.wait_for("the reviewer's brief was dispatched", |rig| {
        rig.cwds().iter().any(|(prompt, cwd)| {
            prompt.contains("GREETING.md is in the thread's checkout") && cwd == &worktree
        })
    })
    .await;

    // A second task on the same project reuses the clone and cuts its own
    // worktree; no second clone appears.
    let second = route_started(&rig, call(
        &tools,
        "start_task",
        json!({
            "title": "add a farewell",
            "brief": "add GOODBYE.md and commit it",
            "workflow": "development",
            "criteria": ["GOODBYE.md is in the thread's checkout"],
            "project": "pond",
        }),
    ).await, "feature").await;
    let second_chat = second["thread"]["childChatId"]
        .as_str()
        .expect("a thread chat")
        .to_string();
    rig.wait_for("the second thread runs", |rig| {
        rig.cwds()
            .iter()
            .any(|(prompt, _)| prompt.contains("add GOODBYE.md"))
    })
    .await;
    let second_row = rig
        .core
        .workspace
        .chat(&second_chat)
        .unwrap()
        .expect("the second thread's chat exists");
    let second_tree = second_row.cwd.clone().expect("a folder");
    assert_ne!(second_tree, worktree, "each task gets its own worktree");
    assert_eq!(
        std::fs::read_dir(rig.home("ada").join("repos"))
            .unwrap()
            .count(),
        1,
        "the second task reused the clone instead of cloning again"
    );
}

/// Issue #299: a chat that is not a bot conversation used to be offered no
/// workflow tool at all. In the #296 dogfood the plain chat did the work and
/// committed it, and only then discovered from its own tool list that no run
/// existed to record it. The position is offered there now, and answers with
/// where a workflow lives; starting one from a chat that could never move it is
/// refused by the same words rather than opening a run nothing can advance.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plain_chat_is_told_where_a_workflow_lives_and_starts_none() {
    let rig = Rig::new();
    let chat = "chat-plain".to_string();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": chat,
            "deviceId": rig.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    // A plain chat: the person's own, no bot row behind it — so nothing stamps
    // `ZERON_BOT_WORKSPACE` on its session, which is what left it without a
    // single workflow tool.
    let tools = Tools::new(Arc::new(Crosspond::with_client(
        zeron_rpc::memory_client(zeron_rpc::agent_service(
            rig.core.rpc_service(),
            chat.clone(),
        )),
        Origin {
            chat_id: Some(chat.clone()),
            device_id: Some(rig.core.device_id.clone()),
            ..Default::default()
        },
    )));
    assert!(
        tools.has("workflow_state"),
        "a chat that holds no task is still offered the question"
    );
    for name in [
        "advance",
        "workflow_criteria",
        "workflow_artifact",
        "workflow_review",
        "workflow_skill",
        "workflow_templates",
    ] {
        assert!(
            !tools.has(name),
            "a plain chat walks no run, so it is offered no {name}"
        );
    }

    let nowhere = call(&tools, "workflow_state", json!({})).await;
    assert!(nowhere["run"].is_null(), "{nowhere}");
    let note = nowhere["note"].as_str().unwrap_or_default();
    assert!(note.contains("start_task"), "{nowhere}");
    assert!(note.contains("bot's task"), "{nowhere}");
    assert!(
        !note.contains("start one"),
        "a chat that can start nothing is not told to start one: {nowhere}"
    );

    let refusal = refused(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["tests pass"] }),
    )
    .await;
    assert!(refusal.contains("start_task"), "{refusal}");
    assert!(
        rig.store().of_chat(&chat).is_none(),
        "a refused start opened a run nothing in this chat could move"
    );
}

/// Issue #353: a step only the person can take wakes the conversation that
/// started the work, not the worker thread. In the #349 dogfooding the reviewer
/// certified `merge-proposal`, the run stopped for the person's word in
/// `mergeMode: confirm`, and the wake landed in the `implement` thread — which
/// ran a turn and stopped, while the bot the person actually talks to heard
/// nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_facing_wait_wakes_the_conversation_that_started_the_work() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let worker = rig.tools_as(&worker_chat, None);
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    let review_chat = run
        .threads
        .iter()
        .find(|thread| thread.role == "reviewer")
        .map(|thread| thread.chat_id.clone())
        .expect("the engine opened the reviewer's thread");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    let proposing = call(
        &worker,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");
    rig.wait_for("the merge-proposal brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `merge-proposal` (visit 1)"))
    })
    .await;

    // The reviewer certifies the proposal; the run cannot move into `done`
    // because the person has not spoken. The wait is the person's, so the wake
    // is the conversation's — with the verdict that brought the run there and
    // the pull request it is about.
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(certified["run"]["stage"], "merge-proposal", "{certified}");
    assert_eq!(certified["transition"]["wokeChat"], true, "{certified}");
    assert_eq!(
        certified["transition"]["wokePerson"], true,
        "the conversation that started the work is the one woken: {certified}"
    );
    rig.wait_for("the person's wake", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("waiting for the person's decision"))
    })
    .await;
    let (prompt, env) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("waiting for the person's decision"))
        .expect("the conversation's wake");
    assert_eq!(
        env.get(zeron_proto::McpServer::CHAT_ID_ENV)
            .map(String::as_str),
        Some(chat.as_str()),
        "the wake landed in the conversation the person talks to: {env:?}"
    );
    assert!(
        env.get(zeron_proto::McpServer::BOT_ID_ENV).is_some(),
        "it is the bot's own conversation, not a thread of it: {env:?}"
    );
    assert!(
        prompt.contains("waiting for the person's decision"),
        "the bot the person talks to is told what is waiting: {prompt}"
    );
    assert!(
        prompt.contains("the proposal matches what was reviewed"),
        "the verdict travels with the wake: {prompt}"
    );
    assert!(
        prompt.contains("https://github.com/acme/zeron/pull/1"),
        "and the work's place: {prompt}"
    );
    assert!(
        prompt.contains("no advance of yours will move it"),
        "the bot is told the decision is not its own: {prompt}"
    );
    // The worker thread is not woken about a decision it cannot take: its own
    // exception brief is for the steps it can still make.
    assert!(
        !rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("This is the exception path")
                && prompt.contains("is `confirm`")
        }),
        "the worker was asked for the person's word: {:?}",
        rig.runs()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect::<Vec<_>>()
    );

    // The person decides, from the app: the run moves into the merge stage,
    // and no thread is handed the decision again.
    rig_verdict(&rig, &run_id, "advance", "I approved the proposal").await;
    let settled = rig.store().get(&run_id).expect("the run");
    assert_eq!(settled.stage, "merge", "{settled:?}");
}

/// The other half of issue #353: a step the worker *can* take still wakes the
/// worker. A `loopBack` walks the run into `fix`, which is the worker's stage,
/// and an escalated verdict is not the worker's question — it is the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_step_still_wakes_the_worker_and_an_escalation_is_the_persons() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let started = route_started(&rig, rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "Fix the parser",
                "brief": "make the parser refuse an unknown stage",
                "workflow": "development",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await
        .expect("startTask"), "feature").await;
    let run_id = started["run"]["id"].as_str().expect("a run").to_string();
    let worker_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread")
        .to_string();
    let worker = rig.tools_as(&worker_chat, None);
    call(
        &worker,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the parser change",
            "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
        }),
    )
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    let review_chat = run
        .threads
        .iter()
        .find(|thread| thread.role == "reviewer")
        .map(|thread| thread.chat_id.clone())
        .expect("the engine opened the reviewer's thread");
    let review = review_tools(&rig, &review_chat, &run_id);

    // A `loopBack` is a round of work, and the round is the worker's: the fix
    // brief lands in the thread that does the work.
    let sent_back = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "the refusal does not say why" }),
    )
    .await;
    assert_eq!(sent_back["run"]["stage"], "fix", "{sent_back}");
    assert_eq!(sent_back["transition"]["wokeChat"], true, "{sent_back}");
    assert_eq!(
        sent_back["transition"]["wokePerson"], false,
        "a round of work is the worker's: {sent_back}"
    );
    rig.wait_for("the fix brief in the worker", |rig| {
        rig.runs().iter().any(|(prompt, env)| {
            prompt.contains("into stage `fix` (visit 1)")
                && env
                    .get(zeron_proto::McpServer::CHAT_ID_ENV)
                    .map(String::as_str)
                    == Some(worker_chat.as_str())
        })
    })
    .await;

    // The fix hands over again, the reviewer cannot judge it: the question is
    // the person's, and the conversation is told.
    call(
        &worker,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the refusal names the reason now." }),
    )
    .await;
    let escalated = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "escalate", "reason": "the criteria contradict each other" }),
    )
    .await;
    assert_eq!(escalated["run"]["stage"], "review", "{escalated}");
    assert_eq!(escalated["transition"]["wokeChat"], true, "{escalated}");
    assert_eq!(escalated["transition"]["wokePerson"], true, "{escalated}");
    rig.wait_for("the person's question", |rig| {
        rig.runs().iter().any(|(prompt, env)| {
            prompt.contains("the reviewer of stage `review` escalated")
                && env
                    .get(zeron_proto::McpServer::CHAT_ID_ENV)
                    .map(String::as_str)
                    == Some(chat.as_str())
        })
    })
    .await;
    assert!(
        !rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("This is the exception path")
                && prompt.contains("the reviewer of stage `review` escalated")),
        "the escalation was not also handed to the worker: {:?}",
        rig.runs()
            .iter()
            .map(|(prompt, _)| prompt.clone())
            .collect::<Vec<_>>()
    );
}
/// Issue #844: the agent merges in the dedicated `merge` stage after the
/// approval verdict, and the engine verifies the receipt instead of calling
/// GitHub itself. The auto run enters `merge`, records `merge-receipt` through
/// `workflow_merge`, and only then reaches `done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_merges_in_the_merge_stage_and_the_engine_records_the_receipt() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the approved pull request is merged"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // Walk through implement, review, and the merge proposal.
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let standard = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    assert_eq!(standard["run"]["stage"], "merge-proposal", "{standard}");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        merging["run"]["stage"], "merge",
        "the reviewer's approval enters the merge stage, not done directly: {merging}"
    );
    assert_eq!(merging["run"]["finished"], false, "{merging}");
    assert_eq!(merging["run"]["owed"], json!(["merge-receipt"]), "{merging}");
    assert!(
        rig.forge.merges().is_empty(),
        "the engine did not call the forge to merge: {:?}",
        rig.forge.merges()
    );
    rig.wait_for("the merge stage brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("into stage `merge`")
                && prompt.contains("workflow_merge")
                && prompt.contains("workflow_wait")
                && prompt.contains("glab")
        })
    })
    .await;

    let pull_request = rig
        .store()
        .get(&run_id)
        .expect("the run")
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("the run published its pull request");
    let merged = call(
        &tools,
        "workflow_merge",
        json!({
            "url": pull_request,
            "method": "gh pr merge --merge",
        }),
    )
    .await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    assert_eq!(merged["run"]["finished"], true, "{merged}");
    assert_eq!(merged["publication"]["step"], "merge", "{merged}");
    assert_eq!(merged["publication"]["stage"], "merge", "{merged}");
    assert_eq!(merged["publication"]["published"], true, "{merged}");
    assert_eq!(merged["publication"]["url"], pull_request.as_str(), "{merged}");
    assert_eq!(merged["artifact"]["name"], "merge-receipt", "{merged}");
    assert_eq!(merged["artifact"]["stage"], "merge", "{merged}");
    let run = rig.store().get(&run_id).expect("the run");
    let row = run
        .publications
        .iter()
        .rev()
        .find(|row| row.step == PublicationStep::Merge)
        .expect("the merge receipt row");
    assert_eq!(row.stage, "merge");
    assert_eq!(row.url.as_deref(), Some(pull_request.as_str()));
    assert_eq!(row.by.as_deref(), Some(chat.as_str()), "{row:?}");
    assert!(
        row.verdict
            .as_deref()
            .is_some_and(|id| run.verdicts.iter().any(|v| v.id == id && !v.is_person())),
        "the receipt names the reviewer approval it stands on: {row:?}"
    );
    assert!(
        rig.forge.merges().is_empty(),
        "still no engine merge call: {:?}",
        rig.forge.merges()
    );
    let again = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(again["run"]["stage"], "done", "{again}");
}

/// Issue #1146: a template with `integration: local-ff` keeps the same stages,
/// frozen criteria, independent reviewer and loop caps but opens no pull
/// request: publication steps record their omission, verdicts stay in the
/// ledger, and `workflow_merge` at the merge stage has the engine integrate
/// locally via `ForgePublisher::integrate_local` instead of merging a PR.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_integration_mode_walks_the_same_gates_without_a_pull_request() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_local_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the change lands without a pull request"] }),
    ).await, "feature").await;
    assert_eq!(
        started["run"]["template"]["integration"], "local-ff",
        "the template declares the local integration strategy: {started}"
    );
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let run = rig.store().resolve(&run_id).expect("the run");
    let pr_rows: Vec<_> = run
        .publications
        .iter()
        .filter(|row| row.step == PublicationStep::PullRequest)
        .collect();
    assert_eq!(pr_rows.len(), 1, "the implement gate recorded the omission");
    assert!(pr_rows[0].skipped && !pr_rows[0].published, "{pr_rows:?}");
    assert!(
        pr_rows[0].detail.contains("local-ff"),
        "{}",
        pr_rows[0].detail
    );
    assert!(
        rig.forge
            .requests()
            .iter()
            .all(|request| request.step == PublishStep::Issue),
        "no pull request or review write reaches the PR forge: {:?}",
        rig.forge.requests()
    );

    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let reviewed = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "standard",
            "reason": "the change meets the criteria"
        }),
    )
    .await;
    assert_eq!(reviewed["run"]["stage"], "merge-proposal", "{reviewed}");
    let run = rig.store().resolve(&run_id).expect("the run");
    let review_rows: Vec<_> = run
        .publications
        .iter()
        .filter(|row| row.step == PublicationStep::Review)
        .collect();
    assert!(
        review_rows.iter().all(|row| row.skipped && !row.published),
        "the review stayed in the ledger: {review_rows:?}"
    );

    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "integrate the change locally" }),
    )
    .await;
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        merging["run"]["stage"], "merge",
        "the approval enters the merge stage: {merging}"
    );
    rig.wait_for("the local-ff merge brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("into stage `merge`") && prompt.contains("integration: local-ff")
        })
    })
    .await;

    let merged = call(&tools, "workflow_merge", json!({ "method": "local-ff" })).await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    assert_eq!(merged["run"]["finished"], true, "{merged}");
    assert_eq!(merged["publication"]["step"], "merge", "{merged}");
    assert_eq!(merged["publication"]["stage"], "merge", "{merged}");
    assert_eq!(merged["publication"]["published"], true, "{merged}");
    assert!(
        merged["publication"]["url"]
            .as_str()
            .unwrap_or_default()
            .starts_with("local:"),
        "{merged}"
    );
    assert_eq!(merged["artifact"]["name"], "merge-receipt", "{merged}");
    let integrations = rig.forge.local_integrations();
    assert_eq!(integrations.len(), 1, "one local integration at the merge stage");
    assert_eq!(integrations[0].stage, "merge");
    assert_eq!(integrations[0].visit, 1);
    assert_eq!(integrations[0].run_id, run_id);
    assert!(integrations[0].cwd.is_some(), "{integrations:?}");
    assert!(
        rig.forge
            .requests()
            .iter()
            .all(|request| request.step == PublishStep::Issue),
        "the PR forge still saw only the issue: {:?}",
        rig.forge.requests()
    );
}

/// Issue #844 acceptance: the engine refuses a merge receipt by name with
/// nothing written for every invalid case — outside `merge`, wrong repository,
/// contradictory published row, mismatched head — and only records it when the
/// approval and repository checks hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merge_receipt_is_refused_by_name_and_writes_nothing() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["only a verified merge receipt finishes"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    let url = "https://github.com/acme/zeron/pull/1";

    // Outside the merge stage: refused, nothing written.
    let outside = refused(
        &tools,
        "workflow_merge",
        json!({ "url": url }),
    )
    .await;
    assert!(outside.contains("merge stage"), "{outside}");
    assert!(rig.store().get(&run_id).unwrap().publications.iter().all(|r| r.step != PublicationStep::Merge));

    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    let fake = refused(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-receipt", "content": "a hand-written receipt" }),
    )
    .await;
    assert!(fake.contains("workflow_merge"), "{fake}");

    // A URL on another repository: refused, nothing written.
    let other_repo = refused(
        &tools,
        "workflow_merge",
        json!({ "url": "https://github.com/other/repo/pull/9" }),
    )
    .await;
    assert!(other_repo.contains("checkout's repository"), "{other_repo}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.publications.iter().all(|row| row.step != PublicationStep::Merge),
        "a refused receipt writes no publication row: {run:?}"
    );
    assert!(run.artifacts.iter().all(|a| a.name != "merge-receipt"));

    // A URL contradicting the published pull request row for the covering
    // head: refused.
    let contradictory = refused(
        &tools,
        "workflow_merge",
        json!({ "url": "https://github.com/acme/zeron/pull/99" }),
    )
    .await;
    assert!(contradictory.contains("contradicts"), "{contradictory}");

    // A pinned head that is not the checkout HEAD: refused.
    let wrong_head = refused(
        &tools,
        "workflow_merge",
        json!({ "url": url, "headOid": "0".repeat(40) }),
    )
    .await;
    assert!(wrong_head.contains("checkout HEAD"), "{wrong_head}");
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.stage, "merge");
    assert!(run.publications.iter().all(|row| row.step != PublicationStep::Merge));
    assert!(run.artifacts.iter().all(|a| a.name != "merge-receipt"));

    // The valid receipt records once and hands the stage over.
    let head = rig
        .core
        .repos
        .head_sha(&rig.repo)
        .await
        .expect("HEAD")
        .expect("a commit");
    let accepted = call(
        &tools,
        "workflow_merge",
        json!({ "url": url, "headOid": head, "method": "gh pr merge" }),
    )
    .await;
    assert_eq!(accepted["run"]["stage"], "done", "{accepted}");
    assert_eq!(accepted["publication"]["headOid"], head.as_str(), "{accepted}");
}

/// Issue #844: a GitLab-shaped remote merges through the agent's receipt even
/// when the engine's GitHub-only `publish-pr` was skipped; `skipped/no-repo` no
/// longer means the run finishes unmerged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gitlab_remote_merges_with_an_agent_receipt_without_a_published_pull_request() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let gitlab = tempfile::tempdir().unwrap();
    let gitlab_repo = gitlab.path().join("repo");
    std::fs::create_dir_all(&gitlab_repo).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["remote", "add", "origin", "https://gitlab.com/acme/zeron.git"],
        vec![
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&gitlab_repo)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }
    rig.core
        .workspace
        .set_chat_cwd(&chat, &gitlab_repo.to_string_lossy())
        .expect("set chat cwd");
    let tools = rig.tools(&chat);
    rig.forge.unavailable_next("the remote is gitlab, not github");
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a GitLab remote can still merge"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    rig.forge.unavailable_next("the remote is gitlab, not github");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    rig.forge.unavailable_next("the remote is gitlab, not github");
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    rig.forge.unavailable_next("the remote is gitlab, not github");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    rig.forge.unavailable_next("the remote is gitlab, not github");
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(run.published_pull_request().is_none(), "GitHub publish-pr skipped");
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublicationStep::PullRequest && row.skipped),
        "the ledger says publish-pr was skipped: {run:?}"
    );

    let wrong_host = refused(
        &tools,
        "workflow_merge",
        json!({ "url": "https://github.com/acme/zeron/pull/1" }),
    )
    .await;
    assert!(wrong_host.contains("checkout's repository"), "{wrong_host}");
    let merged = call(
        &tools,
        "workflow_merge",
        json!({
            "url": "https://gitlab.com/acme/zeron/-/merge_requests/7",
            "method": "glab mr merge 7",
        }),
    )
    .await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    assert_eq!(
        merged["publication"]["url"],
        "https://gitlab.com/acme/zeron/-/merge_requests/7",
        "{merged}"
    );
    assert_eq!(merged["publication"]["stage"], "merge", "{merged}");
}

/// Issue #844: `confirm` still gates entry to `merge` on the person's own
/// verdict; a rejected proposal merges nothing, and the agent's receipt then
/// finishes the approved run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirm_run_waits_for_the_person_to_enter_merge_and_a_rejection_merges_nothing() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a confirm run merges only after the person approves"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(
        certified["run"]["stage"], "merge-proposal",
        "the reviewer certifies, and the person's word is still missing: {certified}"
    );
    assert!(rig.forge.merges().is_empty());

    // Rejected by the person: no merge stage, no receipt, no merge.
    let rejected = rig_verdict(&rig, &run_id, "loopBack", "not yet").await;
    assert_eq!(rejected["run"]["stage"], "fix", "{rejected}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(run.history.iter().all(|step| step.to != "merge"));
    assert!(run.publications.iter().all(|row| row.step != PublicationStep::Merge));
    assert!(run.artifacts.iter().all(|a| a.name != "merge-receipt"));

    // Fix round, proposal again, reviewer certifies, then the person approves.
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the finding, fixed" }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the fix holds" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge it, now fixed" }),
    )
    .await;
    let re_certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the revised proposal is sound" }),
    )
    .await;
    assert_eq!(re_certified["run"]["stage"], "merge-proposal", "{re_certified}");
    let approved = rig_verdict(&rig, &run_id, "advance", "approved: merge it").await;
    assert_eq!(
        approved["run"]["stage"], "merge",
        "the person's verdict enters the merge stage, not done: {approved}"
    );
    let pull_request = rig
        .store()
        .get(&run_id)
        .unwrap()
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("published pull request");
    let merged = call(
        &tools,
        "workflow_merge",
        json!({ "url": pull_request, "method": "gh pr merge" }),
    )
    .await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    let run = rig.store().get(&run_id).unwrap();
    let row = run
        .publications
        .iter()
        .rev()
        .find(|row| row.step == PublicationStep::Merge)
        .expect("the receipt row");
    assert!(
        row.verdict
            .as_deref()
            .is_some_and(|id| run.verdicts.iter().any(|v| v.id == id && v.is_person())),
        "the receipt stands on the person's approval: {row:?}"
    );
}

/// Issue #844: a person merging the pull request by hand on the forge still
/// settles a `confirm` run in the merge stage — idempotent receipt, no error,
/// no second merge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_merging_by_hand_settles_a_confirm_run_in_merge() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["person merged"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    let approved = rig_verdict(&rig, &run_id, "advance", "approved: merge it").await;
    assert_eq!(approved["run"]["stage"], "merge", "{approved}");
    let url = rig
        .store()
        .get(&run_id)
        .unwrap()
        .published_pull_request()
        .and_then(|row| row.url.clone())
        .expect("published pull request");
    rig.forge.merge(&url);
    let settled = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        settled["run"]["stage"], "done",
        "the forge read is the receipt and the run settles: {settled}"
    );
    let run = rig.store().get(&run_id).unwrap();
    let row = run
        .publications
        .iter()
        .rev()
        .find(|row| row.step == PublicationStep::Merge)
        .expect("the settled receipt row");
    assert!(row.published);
    assert_eq!(row.url.as_deref(), Some(url.as_str()));
    assert_eq!(row.stage, "merge");
    assert!(
        row.detail.contains("merged https://github.com/acme/zeron/pull/1")
            && row.detail.contains("person merged on the forge")
            && row.verdict.as_deref().is_some_and(|id| {
                run.verdicts.iter().any(|v| v.id == id && v.is_person())
            }),
        "the receipt names the person's forged merge and verdict: {row:?}"
    );
    // A second read finds the finished run and writes nothing more.
    let again = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(again["run"]["stage"], "done");
    assert_eq!(
        rig.store()
            .get(&run_id)
            .unwrap()
            .publications
            .iter()
            .filter(|row| row.step == PublicationStep::Merge)
            .count(),
        1,
        "one receipt, not two"
    );
}

/// Issue #844: when the published pull request row's head has been superseded
/// by a newer checkout head, a receipt may name the new change request; the
/// covering-head check is what distinguishes contradiction from a new round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_superseded_publish_row_allows_a_new_change_request_url() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a new head may have a new change request"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    let run = rig.store().get(&run_id).unwrap();
    let row = run.published_pull_request().expect("published pull request");
    assert!(row.head_oid.is_some(), "the publish row records its head: {row:?}");

    // A new commit moves the checkout HEAD past the published row's head.
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&rig.repo)
        .args([
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "--allow-empty",
            "-m",
            "supersede",
        ])
        .status()
        .expect("git commit");
    assert!(status.success());

    let merged = call(
        &tools,
        "workflow_merge",
        json!({
            "url": "https://github.com/acme/zeron/pull/99",
            "method": "gh pr merge",
        }),
    )
    .await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    assert_eq!(merged["publication"]["url"], "https://github.com/acme/zeron/pull/99");
}

/// Issue #844: a `loopBack` from `review` or `merge-proposal` never enters
/// `merge` and records no receipt, leaving the change for another round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loop_back_never_enters_merge_or_records_a_receipt() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["a rejected change merges nothing"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let back = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "not yet: the finding is untested" }),
    )
    .await;
    assert_eq!(back["run"]["stage"], "fix", "{back}");
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the finding is fixed and tested" }),
    )
    .await;
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the fix holds" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let rejected = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "still not ready: rework the proposal" }),
    )
    .await;
    assert_eq!(rejected["run"]["stage"], "fix", "{rejected}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.history.iter().all(|step| step.to != "merge"),
        "a loopBack never enters merge: {:?}",
        run.history
    );
    assert!(
        run.publications
            .iter()
            .all(|row| row.step != PublicationStep::Merge),
        "a loopBack records no merge receipt: {:?}",
        run.publications
    );
    assert!(run.artifacts.iter().all(|a| a.name != "merge-receipt"));
}

/// Issue #420: the engine's default method is the same kind of thing as a
/// method a bot writes — a file in its home, seeded once. A new bot's home
/// carries `workflows/development.yaml` and `.md`; listing reports it exactly
/// as it reports a hand-written template (`bundled: false`, `hasSkill: true`),
/// `workflow_skill` returns the file's markdown, and an edit to the file is
/// what the next run reads — with no restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_development_workflow_is_a_seeded_file_in_the_bots_home() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // Creating the bot made the home: the pair is there, seeded, and readable.
    let workflows = rig.home("ada").join("workflows");
    let yaml = workflows.join("development.yaml");
    let md = workflows.join("development.md");
    assert!(yaml.is_file(), "the template is seeded, not compiled in");
    assert!(md.is_file(), "the procedure is seeded beside it");
    let seeded_yaml = std::fs::read_to_string(&yaml).unwrap();
    assert!(seeded_yaml.contains("# zeron-seed: "), "{seeded_yaml}");
    assert_eq!(
        std::fs::read_to_string(&md).unwrap(),
        zeron_engine::workflows::seeded_skill_text()
    );
    let tools = rig.tools(&chat);

    // Listed like any other template: the bot's own file, not the engine's.
    let listed = call(&tools, "workflow_templates", json!({})).await;
    assert_eq!(listed["rejected"], json!([]), "{listed}");
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .unwrap_or_else(|| panic!("the seeded development is offered: {listed}"));
    assert_eq!(development["bundled"], json!(false), "{development}");
    assert_eq!(
        development["description"],
        json!(
            "Use by default for repository work (features, bug fixes, perf, \"why\", \
             refactoring, swarm-race, prototypes, specs, evals, visual parity): run via \
             start_task, not a plain thread. Skip only for quick Q&A or non-repo tasks; \
             clarify unclear criteria with the person before starting. Triage picks the path."
        ),
        "{development}"
    );
    assert_eq!(development["hasSkill"], json!(true), "{development}");
    assert_eq!(development["skillFile"], json!("development.md"));
    assert_eq!(development["staleSeeded"], json!(false));
    // Issue #419: the one template carries every route's stages and names them
    // as paths, so the default route is a path rather than the whole stage list.
    assert_eq!(
        development["paths"][0]["name"],
        json!("feature"),
        "{development}"
    );
    assert_eq!(
        development["paths"][0]["stages"],
        json!(["triage", "implement", "review", "fix", "merge-proposal", "merge", "done"])
    );

    // The procedure the tool hands back is the file's own text: editing the
    // markdown at home changes what the bot reads, with no engine in between.
    std::fs::write(&md, "# Development, as we do it here\n").unwrap();
    let skill = call(
        &tools,
        "workflow_skill",
        json!({ "workflow": "development" }),
    )
    .await;
    assert_eq!(
        skill["workflow"]["skill"],
        "# Development, as we do it here\n"
    );

    // Editing the seeded YAML changes the next run's stages, and a run already
    // in flight keeps the copy it was born with (ADR 0030). The edit is while
    // the engine is running: no restart, no second store.
    std::fs::write(&yaml, seeded_yaml.replace("    limit: 3", "    limit: 5")).unwrap();
    let edited = call(&tools, "workflow_templates", json!({})).await;
    let development = edited["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("still offered");
    let fix_loop = development["loops"]
        .as_array()
        .expect("the edges it counts")
        .iter()
        .find(|looped| looped["edge"] == "review-fix")
        .expect("the fix loop");
    assert_eq!(fix_loop["limit"], json!(5), "{development}");
    assert_eq!(development["bundled"], json!(false));

    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the edit is what runs"] }),
    ).await, "feature").await;
    assert_eq!(started["run"]["template"]["id"], "development");
    let started_loop = started["run"]["template"]["loops"]
        .as_array()
        .expect("the frozen edges")
        .iter()
        .find(|looped| looped["edge"] == "review-fix")
        .expect("the fix loop");
    assert_eq!(
        started_loop["limit"],
        json!(5),
        "the file's edit is the run"
    );

    // A second listing after a fresh assembly is still the bot's file: nothing
    // reseeded over the edit.
    let again = call(&rig.tools(&chat), "workflow_templates", json!({})).await;
    let development = again["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("offered");
    assert_eq!(development["bundled"], json!(false));
}

/// Issue #444: a home made before #421 has no `workflows/` pair, and it never
/// gets one from being made again — so the boot walk seeds it, and a home made
/// after the boot is seeded as it is made. The `.seeded` record still keeps a
/// deleted pair deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_home_is_seeded_at_boot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    // The shape a pre-#421 profile has: a bot and its home, with no pair, made
    // before the engine that seeds one.
    {
        let rig = Rig::at(&path);
        rig.chat("ada").await;
        rig.core.workspace.flush();
    }
    let home = path.join("bots").join("ada");
    let workflows = home.join("workflows");
    // Delete the seeded pair and the record, and put an empty `workflows/`
    // folder there instead — a home this device shows for a bot that existed
    // before the seed shipped.
    std::fs::remove_dir_all(&workflows).unwrap();
    std::fs::create_dir_all(&workflows).unwrap();
    assert!(std::fs::read_dir(&workflows).unwrap().next().is_none());

    // A shutdown saves the registry a second boot reads back; the boot then
    // walks the rows and seeds the home that is already there.
    let rig = Rig::at(&path);
    assert!(workflows.join("development.yaml").is_file());
    assert!(workflows.join("development.md").is_file());
    assert!(workflows.join(".seeded").is_file());
    // The home's own files are untouched: the seed is not an `ensure_home`.
    assert!(home.join("BOTS.md").is_file());

    // A new bot made after the boot is seeded by its create, and a subbot's own
    // home as its row is made.
    let chat = rig.chat("bob").await;
    let bob = path.join("bots").join("bob").join("workflows");
    assert!(bob.join("development.yaml").is_file());
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({
            "subbotId": "ada-reviewer",
            "name": "reviewer",
            "scope": "own",
            "ownerBotId": "ada",
        }),
    )
    .await
    .expect("createSubbot");
    let reviewer = path.join("bots").join("ada-reviewer").join("workflows");
    assert!(
        reviewer.join("development.yaml").is_file(),
        "a subbot home is seeded as it is made"
    );

    // A pair deleted after the record is there stays deleted (issue #80): the
    // seed never writes it back, and the engine's own copy answers.
    std::fs::remove_file(bob.join("development.yaml")).unwrap();
    std::fs::remove_file(bob.join("development.md")).unwrap();
    let tools = rig.tools(&chat);
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("the engine's copy");
    assert_eq!(development["bundled"], json!(true), "{development}");
    assert!(!bob.join("development.yaml").exists());

    // And the first bot's pair is still the file it was seeded with: an
    // existing home is seeded once, not synced.
    assert!(workflows.join("development.yaml").is_file());
}

/// Issue #849: the IPC behind Settings → Workflow lists locally modified
/// seeded pairs with diffs, records Keep mine, and explicitly updates a pair
/// with the bundled copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locally_modified_seeded_workflows_are_listed_kept_and_explicitly_updated() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let yaml = rig.home("ada").join("workflows").join("development.yaml");
    let old_body = zeron_engine::workflows::DEVELOPMENT_YAML.replace("    limit: 3", "    limit: 4");
    let old_hash = zeron_engine::seeded::content_hash(&old_body);
    let edited = format!(
        "{}{}\n{}",
        zeron_engine::workflows::SEED_MARKER,
        old_hash,
        old_body.replace("    limit: 4", "    limit: 6")
    );
    std::fs::write(&yaml, &edited).unwrap();

    let tools = rig.tools(&chat);
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("development");
    assert_eq!(development["locallyModified"], json!(true), "{development}");
    assert_eq!(development["updateAvailable"], json!(true), "{development}");
    assert_eq!(development["staleSeeded"], json!(false), "{development}");

    let updates = rig
        .rpc(methods::LIST_WORKFLOW_UPDATES, json!({}))
        .await
        .expect("listWorkflowUpdates");
    let update = updates["updates"]
        .as_array()
        .expect("updates")
        .iter()
        .find(|update| update["botId"] == "ada")
        .expect("ada's update");
    assert_eq!(update["templateId"], "development");
    assert_eq!(update["locallyModified"], json!(true));
    assert_eq!(update["updateAvailable"], json!(true));
    assert_eq!(update["kept"], json!(false));
    let files = update["files"].as_array().expect("files");
    let template = files
        .iter()
        .find(|file| file["name"] == "development.yaml")
        .expect("the template diff");
    assert_eq!(template["locallyModified"], json!(true));
    assert!(
        template["diff"]["lines"]
            .as_array()
            .expect("diff lines")
            .iter()
            .any(|line| line["kind"] == "-" || line["kind"] == "+"),
        "{template}"
    );

    rig.rpc(
        methods::KEEP_WORKFLOW_SEED,
        json!({ "botId": "ada", "templateId": "development" }),
    )
    .await
    .expect("keepWorkflowSeed");
    let kept = rig
        .rpc(methods::LIST_WORKFLOW_UPDATES, json!({}))
        .await
        .expect("listWorkflowUpdates");
    let kept_update = kept["updates"]
        .as_array()
        .expect("updates")
        .iter()
        .find(|update| update["botId"] == "ada")
        .expect("ada's update");
    assert_eq!(kept_update["kept"], json!(true), "{kept_update}");
    assert_eq!(std::fs::read_to_string(&yaml).unwrap(), edited, "Keep mine leaves the file");

    rig.rpc(
        methods::UPDATE_WORKFLOW_SEED,
        json!({ "botId": "ada", "templateId": "development" }),
    )
    .await
    .expect("updateWorkflowSeed");
    assert_eq!(
        std::fs::read_to_string(&yaml).unwrap(),
        zeron_engine::workflows::seeded_template_text(),
        "explicit Update writes the bundled copy"
    );
    let after = rig
        .rpc(methods::LIST_WORKFLOW_UPDATES, json!({}))
        .await
        .expect("listWorkflowUpdates");
    assert!(
        !after["updates"]
            .as_array()
            .expect("updates")
            .iter()
            .any(|update| update["botId"] == "ada"),
        "{after}"
    );
}

/// Issue #444: the boot walk is not the only path an existing home has to take.
/// A home that is unseeded when the engine is already running — a bot whose
/// `workflows/` was made by something else, or a home that appeared later — is
/// seeded before its turn, from the skill sync every turn already goes through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unseeded_home_reaches_the_pair_before_its_turn() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let workflows = rig.home("ada").join("workflows");
    // The home a pre-#421 device shows: no pair, no record, nothing seeded.
    std::fs::remove_dir_all(&workflows).unwrap();

    // A thread of the bot runs: its turn's skill sync seeds the home it stands
    // in, with no restart and no create.
    rig.rpc(
        methods::SPAWN_BOT_THREAD,
        json!({ "botId": "ada", "brief": "walk the parser fix to a review" }),
    )
    .await
    .expect("spawnBotThread");
    // The record is written last, so waiting for it waits for the whole seed.
    rig.wait_for("the thread's turn reached the skill sync", |_| {
        workflows.join(".seeded").is_file()
    })
    .await;
    assert!(workflows.join("development.yaml").is_file());
    assert!(workflows.join("development.md").is_file());
    // The home's files are the person's, untouched by the seed.
    assert!(rig.home("ada").join("BOTS.md").is_file());

    // Deleted after the record, it stays deleted even as turns keep running.
    std::fs::remove_file(workflows.join("development.yaml")).unwrap();
    rig.rpc(
        methods::SPAWN_BOT_THREAD,
        json!({ "botId": "ada", "brief": "and one more turn, to be sure" }),
    )
    .await
    .expect("spawnBotThread");
    rig.wait_for("the second thread ran", |rig| {
        rig.runs()
            .iter()
            .filter(|(prompt, _)| prompt.contains("one more turn"))
            .count()
            == 1
    })
    .await;
    assert!(
        !workflows.join("development.yaml").exists(),
        "a deleted pair stays deleted (issue #80)"
    );
    let listed = call(&rig.tools(&chat), "workflow_templates", json!({})).await;
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("the engine's copy");
    assert_eq!(development["bundled"], json!(true), "{development}");
}

/// Issue #420: deleting the seeded file is answered by the engine's own copy,
/// and the reply says which copy answered — the fallback is named rather than
/// silent. A file that does not load is the same case, with its reason kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_or_broken_seeded_development_falls_back_to_the_engines_copy() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let workflows = rig.home("ada").join("workflows");
    let yaml = workflows.join("development.yaml");
    let md = workflows.join("development.md");
    let tools = rig.tools(&chat);
    // The file carries the seed marker; the tool lends the procedure without
    // it, so the engine's fallback and the seeded copy read the same (issue
    // #578).
    assert!(
        std::fs::read_to_string(&md)
            .unwrap()
            .starts_with("# zeron-seed: ")
    );
    let seeded_skill = zeron_engine::workflows::development_skill_body();

    // Deleted: the engine's copy answers, and the list says so. The engine
    // never writes the file back (issue #80).
    std::fs::remove_file(&yaml).unwrap();
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("the engine's copy");
    assert_eq!(development["bundled"], json!(true), "{development}");
    assert_eq!(development["hasSkill"], json!(true));
    let skill = call(
        &tools,
        "workflow_skill",
        json!({ "workflow": "development" }),
    )
    .await;
    assert_eq!(skill["workflow"]["skill"], seeded_skill);
    assert!(
        seeded_skill.starts_with("# Development workflow\n"),
        "the procedure body starts at the heading, without frontmatter"
    );
    assert!(!seeded_skill.starts_with("---"), "{seeded_skill}");
    // A run with no workflow named still starts: the default is not something a
    // deleted file can take away.
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the default still walks"] }),
    ).await, "feature").await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");

    // Broken: refused by name with its reason, and the engine's copy still
    // answers. Which copy answered is the `bundled` flag.
    std::fs::write(&yaml, "title: Development\nstages: [implement, review\n").unwrap();
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let rejected = listed["rejected"]
        .as_array()
        .expect("rejected")
        .iter()
        .find(|row| row["id"] == "development")
        .expect("the broken file is named");
    assert!(
        rejected["error"]
            .as_str()
            .unwrap_or_default()
            .contains("YAML"),
        "{rejected}"
    );
    let development = listed["templates"]
        .as_array()
        .expect("templates")
        .iter()
        .find(|template| template["id"] == "development")
        .expect("the engine's copy");
    assert_eq!(development["bundled"], json!(true), "{development}");
    // A second start is refused because one run is live, not because the file
    // is broken: the default is still the default.
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["another"] }),
    )
    .await;
    assert!(refusal.contains("already"), "{refusal}");
}

/// Issue #419: one template, named routes. A run started on a path begins where
/// that path begins, and a stage the path excludes is never entered, never
/// offered by `nextStages`, and never recorded in history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_on_a_path_starts_where_it_starts_and_keeps_its_route() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "feature",
            "criteria": ["the parser rejects an unknown stage"],
        }),
    ).await, "feature").await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");
    assert_eq!(started["run"]["path"], "feature", "{started}");
    assert_eq!(
        started["run"]["pathView"]["entry"], "triage",
        "{started}"
    );
    // The path is a name over stages the template already declares.
    assert_eq!(started["run"]["paths"][0], "feature", "{started}");
    assert_eq!(started["run"]["nextStages"], json!(["review"]));
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // Issue #1206: the path no longer hard-blocks a destination stage set;
    // what stops a move here is the missing deliverable, not the path.
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "measure", "edge": "implement-review" }),
    )
    .await;
    assert!(refusal.contains("implementation-report"), "{refusal}");
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.stage, "implement");

    // The default walk is unchanged: the same deliverables and edges as before
    // paths existed, because `feature` is the route the template always walked.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the parser refuses it by name" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(handed["run"]["loopsView"]["implement-review"]["count"], 1);
}

/// Issue #419's acceptance: a `bug-fix` run whose `root-cause` verdict is
/// `no-change` reaches `done` with the report as its conclusion and never enters
/// `fix`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bug_fix_run_reaches_done_on_no_change_without_entering_fix() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "bug-fix",
            "criteria": ["the parser accepts the documented spelling"],
        }),
    ).await, "bug-fix").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "reproduce", "{started}");
    assert_eq!(started["run"]["nextStages"], json!(["root-cause"]));

    // `reproduce` hands over the reproduction, and the engine walks to
    // `root-cause` by itself.
    let reproduced = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "repro-report",
            "content": "cargo test rejects_unknown_stage: it passes; no defect.",
        }),
    )
    .await;
    assert_eq!(reproduced["run"]["stage"], "root-cause", "{reproduced}");
    assert_eq!(
        reproduced["run"]["contract"]["outcomes"],
        json!(["defect", "no-change", "escalate"])
    );
    rig.wait_for("the root-cause brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `root-cause` (visit 1)"))
    })
    .await;
    let (root_brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("into stage `root-cause` (visit 1)"))
        .expect("the root-cause brief");
    assert!(
        root_brief.contains("Only the outcome `no-change` ends the run")
            && root_brief.contains("Every other move out of this stage continues the walk")
            && !root_brief.contains("`root-cause` is the run's last gate"),
        "a branching stage names only the concluding outcome: {root_brief}"
    );

    let rooted = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "root-cause-report",
            "content": "the documented spelling is accepted on main; the report says so.",
        }),
    )
    .await;
    assert_eq!(rooted["run"]["stage"], "root-cause", "{rooted}");
    let review_chat = role_chat(&rooted["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);

    // The named outcome ends the run: the report is the conclusion, and no pull
    // request is proposed for a change nobody made.
    let judged = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "no-change",
            "reason": "the reproduction shows no defect; the report is the answer",
        }),
    )
    .await;
    assert_eq!(judged["run"]["stage"], "done", "{judged}");
    assert_eq!(judged["run"]["finished"], true, "{judged}");
    assert_eq!(
        judged["run"]["loopsView"]["root-cause-done"]["count"], 1,
        "{judged}"
    );
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.history.iter().all(|step| step.to != "fix"),
        "a no-change run never enters `fix`: {:?}",
        run.history
    );
    assert!(
        run.history.iter().all(|step| step.to != "merge-proposal"),
        "a no-change run proposes no merge: {:?}",
        run.history
    );
    assert_eq!(
        run.artifacts
            .iter()
            .filter(|artifact| artifact.name == "root-cause-report")
            .count(),
        1,
        "the report is the run's conclusion"
    );
}

/// Issue #419's acceptance: a `perf` run whose measurement finds the budget
/// already met reaches `done` with the measurement, without a merge proposal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_perf_run_reaches_done_when_the_budget_is_already_met() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "perf",
            "criteria": ["the import runs in under 200 ms"],
        }),
    ).await, "perf").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "baseline", "{started}");
    let baselined = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "baseline-report", "content": "the import takes 180 ms" }),
    )
    .await;
    assert_eq!(baselined["run"]["stage"], "change", "{baselined}");
    let measured = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "change-report", "content": "the change, smallest possible" }),
    )
    .await;
    assert_eq!(measured["run"]["stage"], "measure", "{measured}");
    let evidence = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "measurement-report",
            "content": "the same measurement on main: 180 ms, inside the 200 ms budget",
        }),
    )
    .await;
    assert_eq!(evidence["run"]["stage"], "measure", "{evidence}");
    rig.wait_for("the measure brief", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("into stage `measure` (visit 1)"))
    })
    .await;
    let (measure_brief, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| prompt.contains("into stage `measure` (visit 1)"))
        .expect("the measure brief");
    assert!(
        measure_brief.contains("Only the outcome `budget-met` ends the run")
            && !measure_brief.contains("Only the outcome `improved` ends the run"),
        "a branching stage does not mistake `improved` for the conclusion: {measure_brief}"
    );
    let review_chat = role_chat(&evidence["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let judged = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "budget-met",
            "reason": "the baseline was already inside the budget; the measurement is the result",
        }),
    )
    .await;
    assert_eq!(judged["run"]["stage"], "done", "{judged}");
    assert_eq!(judged["run"]["loopsView"]["measure-done"]["count"], 1);
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.history.iter().all(|step| step.to != "merge-proposal"),
        "a budget-met run merges nothing: {:?}",
        run.history
    );
    // Issue #419, review round 1: `measure` declares `publish-pr`, but the
    // `budget-met` outcome is a *conclusion*, not a proposal — the run ends on
    // the measurement it handed over. So the forge sees the issue the start
    // filed and no pull request at all: an orphan PR here would claim a change
    // nobody made, which is the opposite of what `budget-met` says.
    assert!(
        run.publications
            .iter()
            .all(|row| row.step != zeron_proto::workflow::PublishStep::PullRequest),
        "a budget-met run opens no pull request: {:?}",
        run.publications
    );
    assert!(
        !rig.forge
            .requests()
            .iter()
            .any(|request| request.step == zeron_proto::workflow::PublishStep::PullRequest),
        "the forge was asked for no pull request: {:?}",
        rig.forge
            .requests()
            .iter()
            .map(|request| request.step.as_str())
            .collect::<Vec<_>>()
    );
}

/// Issue #419's acceptance (`why`, issue #248's no-change): a `why` run's
/// `decide` verdict `conclusion` reaches `done` with the decision report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_why_run_reaches_done_with_a_conclusion() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "why",
            "criteria": ["the cause of the slow sync is named"],
        }),
    ).await, "why").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "observe", "{started}");

    let observed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "evidence-report", "content": "the sync takes 40 s; logs at 10:01" }),
    )
    .await;
    assert_eq!(observed["run"]["stage"], "interrogate", "{observed}");
    let chained = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "why-chain", "content": "why 40 s? -> a whole-file rewrite per row" }),
    )
    .await;
    assert_eq!(chained["run"]["stage"], "cause", "{chained}");
    let rooted = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "cause-report",
            "content": "the rewrite is per row; the experiment that excluded the network",
        }),
    )
    .await;
    let review_chat = role_chat(&rooted["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let confirmed = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "confirmed",
            "reason": "the cause and its mechanism are proven",
        }),
    )
    .await;
    assert_eq!(confirmed["run"]["stage"], "decide", "{confirmed}");
    let decided = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "decision-report",
            "content": "accept for now: the rewrite is safe; watch the next release",
        }),
    )
    .await;
    assert_eq!(decided["run"]["stage"], "decide", "{decided}");
    let second_chat = role_chat(&decided["run"], "reviewer");
    assert_eq!(
        second_chat, review_chat,
        "one reviewer thread across stages"
    );
    let judged = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "conclusion",
            "reason": "the decision follows from the proven cause",
        }),
    )
    .await;
    assert_eq!(judged["run"]["stage"], "done", "{judged}");
    assert_eq!(judged["run"]["finished"], true, "{judged}");
    // Issue #810: the investigation subgraph is structurally separated from
    // implementation and publication, so the why run never reaches a change
    // stage or opens a pull request.
    let run = rig.store().get(&run_id).expect("the run");
    assert!(
        run.history.iter().all(|step| {
            !matches!(
                step.to.as_str(),
                "implement" | "fix" | "merge-proposal" | "parity" | "restructure"
            )
        }),
        "a why run never enters a change stage: {:?}",
        run.history
    );
    assert!(
        run.publications
            .iter()
            .all(|row| row.step != PublishStep::PullRequest),
        "a why run opens no pull request: {:?}",
        run.publications
    );
}

/// Issue #419: a verdict naming an outcome its stage does not declare is
/// refused by name, with nothing counted or moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undeclared_outcome_is_refused_by_name_and_nothing_moves() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "perf",
            "criteria": ["the import runs in under 200 ms"],
        }),
    ).await, "perf").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "baseline-report", "content": "180 ms" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "change-report", "content": "the change" }),
    )
    .await;
    let evidence = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "measurement-report", "content": "still 180 ms" }),
    )
    .await;
    let review_chat = role_chat(&evidence["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let refusal = refused(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "good-enough",
            "reason": "it will do",
        }),
    )
    .await;
    assert!(refusal.contains("good-enough"), "{refusal}");
    assert!(refusal.contains("budget-met"), "{refusal}");
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.stage, "measure", "nothing moved");
    assert!(
        run.verdicts.iter().all(|verdict| verdict.stage != "measure"),
        "nothing was counted for `measure`: {:?}",
        run.verdicts
    );
    assert_eq!(run.loops.get("measure-done"), None);

    // A word `review` does not declare is refused by name: it lists its
    // outcomes (`trivial`, `standard`, `escalate`).
    let other_chat = rig.chat("ada-secondary").await;
    let plain_tools = rig.tools(&other_chat);
    let plain = route_started(&rig, call(
        &plain_tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["review is judged with the words it always had"],
        }),
    ).await, "feature").await;
    let plain_id = plain["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &plain_tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(
        handed["run"]["contract"]["outcomes"],
        json!(["trivial", "standard", "escalate"]),
        "{handed}"
    );
    let plain_review = role_chat(&handed["run"], "reviewer");
    let plain_review = review_tools(&rig, &plain_review, &plain_id);
    let refusal = refused(
        &plain_review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "no-change",
            "reason": "nothing is broken",
        }),
    )
    .await;
    assert!(refusal.contains("no-change"), "{refusal}");
    assert!(refusal.contains("standard"), "{refusal}");
    let run = rig.store().get(&plain_id).unwrap();
    assert_eq!(run.stage, "review");
    assert!(
        run.verdicts.iter().all(|verdict| verdict.stage != "review"),
        "nothing was recorded for `review`: {:?}",
        run.verdicts
    );
}

/// Issue #419: an unknown path is refused at start by name, and a template that
/// names a path with an undeclared stage is not offered (`rejected`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_path_and_a_broken_one_are_refused_by_name() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "hotfix",
            "criteria": ["it stops doing that"],
        }),
    )
    .await;
    assert!(refusal.contains("hotfix"), "{refusal}");
    assert!(refusal.contains("bug-fix"), "{refusal}");
    assert!(
        rig.store().of_chat(&chat).is_none(),
        "a refused start opened no run"
    );

    // A template whose path names a stage it does not declare is a load error,
    // reported under `rejected` with its reason rather than offered.
    rig.write_template(
        "ada",
        "broken-paths",
        concat!(
            "title: Broken paths\n",
            "entry: draft\n",
            "terminal: shipped\n",
            "stages: [draft, shipped]\n",
            "paths:\n",
            "  - name: quick\n",
            "    entry: draft\n",
            "    stages: [draft, shipping]\n",
        ),
        "# Broken paths\n",
    );
    let listed = call(&tools, "workflow_templates", json!({})).await;
    let rejected = listed["rejected"]
        .as_array()
        .expect("rejected")
        .iter()
        .find(|row| row["id"] == "broken-paths")
        .unwrap_or_else(|| panic!("the broken template is reported: {listed}"));
    assert!(
        rejected["error"]
            .as_str()
            .unwrap_or_default()
            .contains("shipping"),
        "the reason names the undeclared stage: {rejected}"
    );
    assert!(
        !listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|template| template["id"] == "broken-paths"),
        "a template that does not load is never offered: {listed}"
    );
}

/// Issue #419: `start_task` takes the path too, and the task's run begins where
/// it begins. A task naming a path the workflow does not declare is refused by
/// name before any thread exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_started_on_a_path_walks_that_path() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);

    let refused_start = refused(
        &tools,
        "start_task",
        json!({
            "title": "fix the parser",
            "brief": "reproduce and fix it",
            "workflow": "development",
            "path": "hotfix",
            "criteria": ["the parser accepts the documented spelling"],
        }),
    )
    .await;
    assert!(refused_start.contains("hotfix"), "{refused_start}");
    assert!(refused_start.contains("bug-fix"), "{refused_start}");

    let started = route_started(&rig, call(
        &tools,
        "start_task",
        json!({
            "title": "fix the parser",
            "brief": "reproduce and fix it",
            "workflow": "development",
            "path": "bug-fix",
            "criteria": ["the parser accepts the documented spelling"],
        }),
    ).await, "bug-fix").await;
    let run = &started["run"];
    assert_eq!(run["stage"], "reproduce", "{started}");
    assert_eq!(run["path"], "bug-fix", "{started}");
    assert_eq!(run["nextStages"], json!(["root-cause"]), "{started}");
    let run_id = run["id"].as_str().expect("a run").to_string();
    assert_eq!(
        rig.store().get(&run_id).unwrap().path.as_deref(),
        Some("bug-fix"),
        "the path is frozen on the run"
    );
}

/// Issue #648: the lightweight `tiny` path reuses implement → review → fix and
/// finishes on the reviewer's advance out of `review` into `done`, keeping the
/// issue, pull request and merge steps while skipping `merge-proposal`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_decides_trivial_on_the_diff_and_merges_without_a_proposal() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the typo is fixed", "cargo test passes"],
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    // Issue #810: every run enters the triage gate; no `tiny` path is named at
    // start, and the triage decision thread is already open at the gate.
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    assert_eq!(started["run"]["path"], json!(null), "{started}");
    assert_eq!(started["run"]["threads"][1]["role"], "triage");
    assert_eq!(started["run"]["publications"][0]["step"], "publish-issue");
    assert_eq!(started["run"]["publications"][0]["stage"], "triage");

    let started = route_started(&rig, started, "feature").await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");
    assert_eq!(started["run"]["nextStages"], json!(["review"]));

    // implement → review: publish-pr opens the pull request and the judged
    // stage opens its reviewer; the trivial/standard split is decided on the
    // real diff here, not by a start-time path.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "fixed the typo in the parser." }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(
        handed["run"]["nextStages"],
        json!(["merge", "merge-proposal", "fix"]),
        "{handed}"
    );
    assert_eq!(
        handed["run"]["contract"]["outcomes"],
        json!(["trivial", "standard", "escalate"]),
        "{handed}"
    );
    let rows = handed["run"]["publications"]
        .as_array()
        .expect("publications");
    assert_eq!(
        rows.iter()
            .map(|row| row["step"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["publish-issue", "publish-pr"],
        "{handed}"
    );
    assert_eq!(rows[1]["published"], true);
    assert_eq!(rows[1]["url"], "https://github.com/acme/zeron/pull/1");

    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);

    // loopBack → fix → review stays on the shared capped loop and publishes the
    // fix's commits to the same pull request.
    let looped = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "loopBack",
            "reason": "the typo is fixed but the test is missing",
            "inputs": ["implementation-report"],
        }),
    )
    .await;
    assert_eq!(looped["run"]["stage"], "fix", "{looped}");
    let fixed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "added the regression test." }),
    )
    .await;
    assert_eq!(fixed["run"]["stage"], "review", "{fixed}");
    let rows = fixed["run"]["publications"]
        .as_array()
        .expect("publications");
    let pushes: Vec<&str> = rows
        .iter()
        .filter(|row| row["step"] == "publish-pr" && row["published"] == true)
        .filter_map(|row| row["stage"].as_str())
        .collect();
    assert_eq!(pushes, ["implement", "fix"], "{fixed}");

    // The reviewer sees the actual diff is genuinely trivial: `trivial` goes
    // straight to the merge stage (not through a proposal), posting the review;
    // the agent records the receipt and the run reaches `done`.
    let merging = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "trivial",
            "reason": "the actual diff is a one-line typo fix and its test",
            "inputs": ["implementation-report", "fix-report"],
        }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    assert_eq!(merging["run"]["finished"], false, "{merging}");
    assert_eq!(merging["run"]["owed"], json!(["merge-receipt"]), "{merging}");
    assert_eq!(merging["run"]["loopsView"]["review-merge"]["count"], 1);
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    assert_eq!(finished["run"]["finished"], true, "{finished}");
    assert_eq!(finished["run"]["nextStages"], json!([]));
    let run = rig.store().get(&run_id).expect("the run");
    assert!(run.history.iter().all(|step| step.to != "merge-proposal"));
    assert_eq!(
        run.publications
            .iter()
            .filter(|row| row.stage == "review" && row.step == PublicationStep::Review)
            .count(),
        2,
        "both verdicts posted to the pull request: {run:?}"
    );
    let merge = run
        .publications
        .iter()
        .find(|row| row.step == PublicationStep::Merge)
        .expect("the verified merge receipt is on the ledger");
    assert_eq!(merge.stage, "merge", "{merge:?}");
    assert_eq!(merge.published, true, "{merge:?}");
    assert_eq!(
        merge.url.as_deref(),
        Some("https://github.com/acme/zeron/pull/1"),
        "{merge:?}"
    );
    assert!(
        rig.forge.merges().is_empty(),
        "the engine did not merge: the agent did, and recorded the receipt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirm_review_trivial_outcome_finishes_after_the_person_approves() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the typo is fixed", "cargo test passes"],
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "fixed the typo in the parser." }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let trivial = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "trivial",
            "reason": "the actual diff is a one-line typo fix",
        }),
    )
    .await;
    assert_eq!(
        trivial["run"]["stage"], "review",
        "a confirm template waits for the person before done: {trivial}"
    );
    assert!(
        trivial["run"]["attention"]["forPerson"] == true,
        "the wait is the person's: {trivial}"
    );
    let approved = rig_verdict(&rig, &run_id, "advance", "approved").await;
    assert_eq!(approved["run"]["stage"], "merge", "{approved}");
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    let run = rig.store().get(&run_id).expect("the run");
    assert!(
        run.history.iter().any(|step| step.to == "merge" && step.edge.as_deref() == Some("review-merge")),
        "the person's approval enters the merge stage on the reviewer's trivial route: {:?}",
        run.history
    );
    assert!(
        run.history.iter().any(|step| step.to == "done" && step.edge.as_deref() == Some("merge-done")),
        "the receipt hands over to done: {:?}",
        run.history
    );
    assert!(
        !run.history.iter().any(|step| step.to == "merge-proposal"),
        "the trivial change does not detour through a proposal: {:?}",
        run.history
    );
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublicationStep::Merge && row.stage == "merge" && row.published),
        "the verified receipt is on the ledger: {:?}",
        run.publications
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_pull_request_settles_a_confirm_trivial_review() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the typo is fixed", "cargo test passes"],
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "fixed the typo in the parser." }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let trivial = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "trivial",
            "reason": "the actual diff is a one-line typo fix",
        }),
    )
    .await;
    assert_eq!(trivial["run"]["stage"], "review", "{trivial}");
    let url = trivial["run"]["publications"]
        .as_array()
        .expect("publications")
        .iter()
        .find(|row| row["step"] == "publish-pr")
        .and_then(|row| row["url"].as_str())
        .expect("the published pull request")
        .to_string();
    rig.forge.merge(&url);
    let settled = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        settled["run"]["stage"], "done",
        "merging the PR is the person's word on the confirm trivial gate: {settled}"
    );
    let run = rig.store().get(&run_id).expect("the run");
    assert!(
        run.history.iter().any(|step| step.to == "merge")
            && run.history.iter().any(|step| step.to == "done" && step.edge.as_deref() == Some("merge-done")),
        "{:?}",
        run.history
    );
    assert!(
        run.publications.iter().any(|row| row.step == PublicationStep::Merge && row.published),
        "the forge read recorded the receipt: {:?}",
        run.publications
    );
    assert!(
        !run.history.iter().any(|step| step.to == "merge-proposal"),
        "{:?}",
        run.history
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_triage_outcome_outside_the_frozen_path_is_refused() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "feature",
            "criteria": ["the parser change is behaviour-preserving"],
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    let review_chat = role_chat(&started["run"], "triage");
    let review = review_tools(&rig, &review_chat, &run_id);
    let refusal = refused(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "visual-parity",
            "reason": "the work is visual",
        }),
    )
    .await;
    assert!(refusal.contains("visual-parity"), "{refusal}");
    assert!(refusal.contains("feature"), "{refusal}");
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "triage", "the run did not enter feature: {run:?}");
    assert_eq!(run.path.as_deref(), Some("feature"));
    assert!(run.verdicts.is_empty(), "nothing was recorded: {:?}", run.verdicts);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn triage_visual_parity_without_a_start_path_enters_parity_and_confirm() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the button matches the visual reference"],
        }),
    ).await, "visual-parity").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(
        started["run"]["path"], "visual-parity",
        "the triage outcome selects the visual-parity route: {started}"
    );
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the button matches the reference" }),
    )
    .await;
    assert_eq!(
        handed["run"]["stage"], "parity",
        "implementation enters the parity subgraph without a start path: {handed}"
    );
    let parity = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "parity-report", "content": "viewport captures match the reference" }),
    )
    .await;
    assert_eq!(parity["run"]["stage"], "visual-review", "{parity}");
    let review_chat = role_chat(&parity["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let visual = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "parity evidence matches" }),
    )
    .await;
    assert_eq!(visual["run"]["stage"], "review", "{visual}");
    let trivial = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "trivial",
            "reason": "the change is genuinely trivial",
        }),
    )
    .await;
    assert_eq!(trivial["run"]["stage"], "review", "{trivial}");
    assert!(
        trivial["run"]["attention"]["forPerson"] == true,
        "visual-parity keeps mergeMode confirm: {trivial}"
    );
    let approved = rig_verdict(&rig, &run_id, "advance", "approved").await;
    assert_eq!(approved["run"]["stage"], "merge", "{approved}");
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    let run = rig.store().get(&run_id).expect("the run");
    assert!(run.history.iter().any(|step| step.to == "parity"));
    assert!(
        run.history.iter().any(|step| step.to == "merge" && step.edge.as_deref() == Some("review-merge")),
        "{:?}",
        run.history
    );
    assert!(
        run.history.iter().any(|step| step.to == "done" && step.edge.as_deref() == Some("merge-done")),
        "{:?}",
        run.history
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_standard_outcome_goes_through_merge_proposal() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the parser drops the deprecated flag"],
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the flag is gone; tests pass." }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let standard = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "standard",
            "reason": "the real diff changes behaviour and needs a merge proposal",
        }),
    )
    .await;
    assert_eq!(standard["run"]["stage"], "merge-proposal", "{standard}");
    assert!(standard["run"]["nextStages"].is_array());
    let proposed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "the change, its checks and the diff." }),
    )
    .await;
    assert_eq!(proposed["run"]["stage"], "merge-proposal", "{proposed}");
    let review_chat = role_chat(&proposed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal is ready" }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");
    let done = record_merge(&rig, &tools).await;
    assert_eq!(done["run"]["stage"], "done", "{done}");
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.loop_count("review-merge"), 1);
    assert_eq!(run.loop_count("merge-proposal-merge"), 1);
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublicationStep::Merge && row.stage == "merge" && row.published),
        "the verified receipt finishes the merge stage: {run:?}"
    );
}

/// Issue #653: the YAML graph extensions work together end to end — a `path`
/// modifier chooses the route, a declarative `when` condition gates an exit on
/// ledger facts, and an exhausted capped loop takes its declared `on_exhaust`
/// fallback automatically.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_when_and_on_exhaust_template_walks_the_declared_graph() {
    const GRAPH_YAML: &str = "\
title: Graph
entry: draft
terminal: shipped
stages: [draft, review, fix, shipped]
paths:
  - name: tiny
    entry: draft
    stages: [draft, review, shipped]
  - name: full
    entry: draft
    stages: [draft, review, fix, shipped]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
  - stage: fix
    produces: [fix-report]
loops:
  - edge: draft-review
  - edge: fix-shipped
  - edge: shipped-review
  - edge: review-fix
    limit: 1
    on_exhaust: review-shipped
  - edge: fix-review
  - edge: review-shipped
transitions:
  - { from: draft, on: deliverables, to: review, edge: draft-review }
  - { from: review, on: advance, to: fix, edge: fix-shipped, path: full }
  - { from: review, on: advance, to: shipped, edge: shipped-review, path: tiny }
  - { from: review, on: advance, to: shipped, edge: review-shipped }
  - { from: review, on: loopBack, to: fix, edge: review-fix }
  - from: fix
    on: deliverables
    to: review
    edge: fix-review
    when: path == full and artifact:fix-report and loops.review-fix >= 1
";
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "graph", GRAPH_YAML, "# Graph\n");
    let tools = rig.tools(&chat);

    // The `tiny` route's path modifier wins on `review`'s advance.
    let tiny = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "graph",
            "path": "tiny",
            "criteria": ["the small route finishes without a fix round"],
        }),
    ).await, "feature").await;
    let tiny_id = tiny["run"]["id"].as_str().expect("a run").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    let tiny_done = rig_verdict(&rig, &tiny_id, "advance", "the draft is sound").await;
    assert_eq!(tiny_done["run"]["stage"], "shipped", "{tiny_done}");
    assert_eq!(tiny_done["run"]["finished"], true, "{tiny_done}");

    // The `full` route falls back to its own advance edge, then loops once.
    let full = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "graph",
            "path": "full",
            "criteria": ["the full route loops once and then ships"],
        }),
    ).await, "feature").await;
    let full_id = full["run"]["id"].as_str().expect("a run").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    let first_review = rig_verdict(&rig, &full_id, "loopBack", "one fix round").await;
    assert_eq!(first_review["run"]["stage"], "fix", "{first_review}");
    // `fix`'s exit is gated on the artifact and the loop fact; both hold.
    let back_in_review = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "the finding, fixed" }),
    )
    .await;
    assert_eq!(back_in_review["run"]["stage"], "review", "{back_in_review}");
    assert_eq!(
        back_in_review["run"]["loopsView"]["review-fix"]["count"], 1,
        "{back_in_review}"
    );
    // The second loopBack finds `review-fix` at its cap and takes the declared
    // `on_exhaust: review-shipped` fallback instead of asking a fourth time.
    let exhausted = rig_verdict(&rig, &full_id, "loopBack", "still a finding").await;
    assert_eq!(exhausted["run"]["stage"], "shipped", "{exhausted}");
    let run = rig.store().get(&full_id).expect("the run");
    let last = run.history.last().expect("a history row");
    assert_eq!(last.to, "shipped", "{last:?}");
    assert_eq!(last.edge.as_deref(), Some("review-shipped"), "{last:?}");
    assert!(
        last.note
            .as_deref()
            .is_some_and(|note| note.contains("exhausted") && note.contains("fallback")),
        "the history row records the exhaustion fallback: {last:?}"
    );
    assert_eq!(
        run.loop_count("review-fix"),
        1,
        "the exhausted edge was not counted"
    );
}

/// Issue #745: an escalated judgment is issued as a generic, person-only
/// approval card in the ledger (listed from the conversation), and answering
/// it records the person's verdict through the same path as the sidebar —
/// `judge: "person"`, the ledger's `check_move`, and the declared next step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_escalated_review_is_a_person_only_approval_card() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the criteria are checked"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "escalate", "reason": "the criteria contradict each other" }),
    )
    .await;

    // The card exists in the durable ledger for the conversation, person-only,
    // with its structured kind and workflow consumer address.
    let card = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": chat }))
        .await
        .expect("list cards")["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["kind"] == "workflow_escalate"
                && r["metadata"]["consumer"]["workflowRunId"] == run_id.as_str()
        })
        .cloned()
        .expect("a workflow_escalate card");
    assert_eq!(card["requiresHuman"], true, "{card}");
    assert_eq!(card["metadata"]["consumer"]["stage"], "review", "{card}");
    let card_chat = card["chatId"].as_str().expect("chat id").to_string();
    let request_id = card["id"].as_str().expect("request id").to_string();
    let question_id = card["questions"][0]["id"]
        .as_str()
        .expect("question id")
        .to_string();

    // A bot/MCP caller cannot resolve the person-only card.
    let agent = zeron_rpc::memory_client(zeron_rpc::agent_service(
        rig.core.rpc_service(),
        chat.clone(),
    ));
    let refused = agent
        .call(
            methods::QUEUE_COMMAND,
            json!({
                "chatId": card_chat,
                "command": {
                    "kind": "respondInput",
                    "requestId": request_id,
                    "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
                }
            }),
        )
        .await
        .expect("queue agent answer");
    let command_id = refused["commandId"].as_str().expect("command id");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let commands = rig
            .core
            .doc_host
            .open(&card_chat)
            .unwrap()
            .doc()
            .read_commands()
            .unwrap();
        if let Some(entry) = commands.into_iter().find(|c| c.id == command_id)
            && entry.status != zeron_doc::SessionCommandStatus::Pending
        {
            assert_ne!(entry.status, zeron_doc::SessionCommandStatus::Applied);
            let resolution = entry.resolution.unwrap_or_default();
            assert!(resolution.contains("requires a person"), "{resolution}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "agent answer settled"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "review");

    // The person answers through the card: recorded as the person's verdict
    // (`judge: "person"`) and the run takes the declared advance out of review.
    rig.rpc(
        methods::RESPOND_INPUT,
        json!({
            "chatId": card_chat,
            "requestId": request_id,
            "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
        }),
    )
    .await
    .expect("person answers the card");
    rig.wait_for("the run to take the person's verdict", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage != "review")
    })
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    let person = run
        .verdicts
        .iter()
        .rev()
        .find(|v| v.is_person())
        .expect("the person's verdict on the ledger");
    assert_eq!(person.stage, "review");
    assert_eq!(person.verdict, zeron_proto::Verdict::Advance);
    let row = rig
        .core
        .doc_host
        .input_ledger()
        .unwrap()
        .get(&request_id, chrono::Utc::now().timestamp_millis())
        .unwrap()
        .expect("the card row");
    assert_eq!(row.status, zeron_proto::InputRequestStatus::Approved);
    assert_eq!(
        row.answered_by.as_ref().map(|a| a.kind.as_str()),
        Some("human")
    );
    assert!(
        rig.core
            .doc_host
            .open(&card_chat)
            .unwrap()
            .doc()
            .read_entries()
            .unwrap()
            .iter()
            .flat_map(|e| e.parts.clone())
            .any(|p| matches!(
                p,
                zeron_doc::MessagePart::Input { request_id: rid, resolved: true, .. }
                    if rid == request_id
            )),
        "the transcript card is resolved with the ledger"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_triage_escalation_card_answer_moves_the_run() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the task is routed into a subgraph"],
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    let review_chat = role_chat(&started["run"], "triage");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "escalate",
            "outcome": "escalate",
            "reason": "the triage needs the person to decide",
        }),
    )
    .await;
    let card = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": chat }))
        .await
        .expect("list cards")["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["kind"] == "workflow_escalate"
                && r["metadata"]["consumer"]["workflowRunId"] == run_id.as_str()
        })
        .cloned()
        .expect("a workflow_escalate card on triage");
    let card_chat = card["chatId"].as_str().expect("chat id").to_string();
    let request_id = card["id"].as_str().expect("request id").to_string();
    let question_id = card["questions"][0]["id"]
        .as_str()
        .expect("question id")
        .to_string();
    rig.rpc(
        methods::RESPOND_INPUT,
        json!({
            "chatId": card_chat,
            "requestId": request_id,
            "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
        }),
    )
    .await
    .expect("person answers the triage escalation card");
    rig.wait_for("the run to leave triage", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage != "triage")
    })
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "implement", "{run:?}");
    assert_eq!(run.path.as_deref(), Some("feature"), "{run:?}");
    let person = run
        .verdicts
        .iter()
        .rev()
        .find(|verdict| verdict.is_person())
        .expect("the person's verdict");
    assert_eq!(person.outcome.as_deref(), Some("feature"), "{person:?}");
}

/// Issue #745: a `confirm` workflow's last gate is also a generic approval
/// card; approving it records the person's verdict and drives the same merge
/// step the sidebar's `RecordWorkflowVerdict` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirm_gate_is_an_approval_card_that_merges_and_finishes() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the approved proposal is merged"] }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
    )
    .await;
    let proposing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    assert_eq!(proposing["run"]["stage"], "merge-proposal", "{proposing}");
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(certified["run"]["stage"], "merge-proposal", "{certified}");

    let card = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": chat }))
        .await
        .expect("list cards")["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["kind"] == "workflow_confirm"
                && r["metadata"]["consumer"]["workflowRunId"] == run_id.as_str()
        })
        .cloned()
        .expect("a workflow_confirm card");
    assert_eq!(card["requiresHuman"], true, "{card}");
    assert_eq!(
        card["metadata"]["consumer"]["stage"], "merge-proposal",
        "{card}"
    );
    let card_chat = card["chatId"].as_str().expect("chat id").to_string();
    let request_id = card["id"].as_str().expect("request id").to_string();
    let question_id = card["questions"][0]["id"]
        .as_str()
        .expect("question id")
        .to_string();

    let before = rig.forge.requests().len();
    rig.rpc(
        methods::RESPOND_INPUT,
        json!({
            "chatId": card_chat,
            "requestId": request_id,
            "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
        }),
    )
    .await
    .expect("person approves the confirm card");
    rig.wait_for("the confirm to enter merge", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage == "merge")
    })
    .await;
    let merging = rig.store().get(&run_id).expect("the run");
    assert_eq!(merging.stage, "merge");
    let person = merging
        .verdicts
        .iter()
        .rev()
        .find(|v| v.is_person())
        .expect("a person verdict");
    assert_eq!(person.stage, "merge-proposal");
    assert_eq!(person.verdict, zeron_proto::Verdict::Advance);
    assert!(
        rig.forge.merges().is_empty(),
        "the engine does not merge: the agent records the receipt: {:?}",
        rig.forge.merges()
    );
    let finished = record_merge(&rig, &tools).await;
    assert_eq!(finished["run"]["stage"], "done", "{finished}");
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "done");
    assert!(rig.forge.requests().len() >= before);
    let row = rig
        .core
        .doc_host
        .input_ledger()
        .unwrap()
        .get(&request_id, chrono::Utc::now().timestamp_millis())
        .unwrap()
        .expect("the card row");
    assert_eq!(row.status, zeron_proto::InputRequestStatus::Approved);
    assert_eq!(
        row.answered_by.as_ref().map(|a| a.kind.as_str()),
        Some("human")
    );
}

/// Issue #1041: closing a task clears the wait its workflow run left on the
/// person — the run keeps its history and position, its attention goes, and
/// the pending workflow card is cancelled with the task so a later answer can
/// never move the closed run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_task_closes_its_runs_attention_and_pending_workflow_cards() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_confirm_development("ada");
    for (status, expected) in [
        ("cancelled", zeron_proto::TaskStatus::Cancelled),
        ("done", zeron_proto::TaskStatus::Done),
    ] {
        let started = route_started(
            &rig,
            rig.rpc(
                methods::START_TASK,
                json!({
                    "botId": "ada",
                    "title": format!("Fix the parser ({status})"),
                    "brief": "make the parser refuse an unknown stage",
                    "workflow": "development",
                    "criteria": ["the parser rejects an unknown stage"],
                }),
            )
            .await
            .expect("startTask"),
            "feature",
        )
        .await;
        let task_id = started["task"]["taskId"]
            .as_str()
            .expect("an id")
            .to_string();
        let run_id = started["run"]["id"].as_str().expect("a run").to_string();
        let worker_chat = started["thread"]["childChatId"]
            .as_str()
            .expect("the task's thread")
            .to_string();
        let worker = rig.tools_as(&worker_chat, None);
        call(
            &worker,
            "workflow_artifact",
            json!({
                "name": "implementation-report",
                "summary": "the parser change",
                "content": "crates/engine/src/workflows.rs: an unknown stage is refused by name.",
            }),
        )
        .await;
        let run = rig.store().get(&run_id).expect("the run");
        let review_chat = run
            .threads
            .iter()
            .find(|thread| thread.role == "reviewer")
            .map(|thread| thread.chat_id.clone())
            .expect("the engine opened the reviewer's thread");
        let review = review_tools(&rig, &review_chat, &run_id);
        call(
            &review,
            "workflow_verdict",
            json!({ "verdict": "advance", "reason": "the change meets the criteria" }),
        )
        .await;
        call(
            &worker,
            "workflow_artifact",
            json!({ "name": "merge-proposal", "content": "merge the change" }),
        )
        .await;
        call(
            &review,
            "workflow_verdict",
            json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
        )
        .await;

        let waiting = rig.store().get(&run_id).expect("the run");
        assert_eq!(waiting.stage, "merge-proposal", "the confirm gate waits");
        assert!(
            waiting.attention.as_ref().is_some_and(|row| row.for_person),
            "the person's confirm wait is recorded as attention: {waiting:?}"
        );
        assert_eq!(
            rig.tasks().get(&task_id).expect("the task").status,
            zeron_proto::TaskStatus::WaitingUser,
        );
        let history_len = waiting.history.len();

        let card = rig
            .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": chat }))
            .await
            .expect("list cards")["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| {
                r["kind"] == "workflow_confirm"
                    && r["metadata"]["consumer"]["workflowRunId"] == run_id.as_str()
            })
            .cloned()
            .expect("a workflow_confirm card");
        assert_eq!(card["status"], "pending", "{card}");
        assert_eq!(card["requiresHuman"], true, "{card}");
        let card_id = card["id"].as_str().expect("request id").to_string();
        let card_chat = card["chatId"].as_str().expect("chat id").to_string();
        let question_id = card["questions"][0]["id"]
            .as_str()
            .expect("question id")
            .to_string();

        rig.rpc(
            methods::SET_TASK_STATUS,
            json!({ "task": task_id, "status": status }),
        )
        .await
        .expect("close the task");
        assert_eq!(
            rig.tasks().get(&task_id).expect("the task").status,
            expected,
        );

        let after = rig.store().get(&run_id).expect("the run");
        assert_eq!(after.stage, "merge-proposal", "the run keeps its position");
        assert_eq!(
            after.history.len(),
            history_len,
            "the run keeps its history"
        );
        assert!(
            after.attention.is_none(),
            "{status} closes the person's wait: {after:?}"
        );

        let now = chrono::Utc::now().timestamp_millis();
        let row = rig
            .core
            .doc_host
            .input_ledger()
            .unwrap()
            .get(&card_id, now)
            .unwrap()
            .expect("the card row");
        assert_eq!(
            row.status,
            zeron_proto::InputRequestStatus::Cancelled,
            "the pending workflow card closes with the task"
        );
        assert_eq!(row.requires_human, true, "the row still requires a person");

        // A late answer to the closed card is refused and moves nothing.
        let refused = rig
            .rpc(
                methods::RESPOND_INPUT,
                json!({
                    "chatId": card_chat,
                    "requestId": card_id,
                    "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
                }),
            )
            .await;
        let refused_now = rig.store().get(&run_id).expect("the run");
        assert_eq!(
            refused_now.stage, "merge-proposal",
            "a closed task's card cannot move the run (answer: {refused:?})"
        );
        assert_eq!(
            rig.tasks().get(&task_id).expect("the task").status,
            expected
        );
    }
}

/// Issue #784: a path's `mergeMode` overrides the template's in end-to-end
/// workflow RPC — an `auto` path finishes on the reviewer's verdict while a
/// `confirm` path waits for the person even on an `auto` template.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paths_merge_mode_overrides_the_templates_end_to_end() {
    const PATH_MODE_YAML: &str = "\
title: Path Mode
entry: draft
terminal: shipped
mergeMode: auto
stages: [draft, review, shipped]
paths:
  - name: quick
    entry: draft
    stages: [draft, review, shipped]
  - name: careful
    entry: draft
    stages: [draft, review, shipped]
    mergeMode: confirm
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
loops:
  - edge: draft-review
  - edge: review-shipped
transitions:
  - { from: draft, on: deliverables, to: review, edge: draft-review }
  - { from: review, on: advance, to: shipped, edge: review-shipped }
";

    // The `quick` path inherits `auto`: the reviewer's advance finishes it.
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "path-mode", PATH_MODE_YAML, "# Path Mode\n");
    let tools = rig.tools(&chat);
    let quick = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "path-mode",
            "path": "quick",
            "criteria": ["the quick path finishes on the review"],
        }),
    ).await, "feature").await;
    assert_eq!(quick["run"]["contract"]["decides"], json!(null), "{quick}");
    let quick_id = quick["run"]["id"].as_str().expect("an id").to_string();
    let reviewing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    assert_eq!(reviewing["run"]["stage"], "review", "{reviewing}");
    assert_eq!(
        reviewing["run"]["contract"]["decides"], "reviewer",
        "the quick path finishes on the reviewer: {reviewing}"
    );
    assert!(
        reviewing["run"]["pathView"].get("mergeMode").is_none(),
        "an unset path inherits the template's mode: {reviewing}"
    );
    let opened = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": quick_id }))
        .await
        .expect("open the quick review");
    let quick_review_chat = opened["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    let quick_review = review_tools(&rig, &quick_review_chat, &quick_id);
    let shipped = call(
        &quick_review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the draft meets the criteria" }),
    )
    .await;
    assert_eq!(shipped["run"]["stage"], "shipped", "{shipped}");
    assert_eq!(shipped["run"]["finished"], true, "{shipped}");

    // The `careful` path overrides the template to `confirm`: the reviewer's
    // advance certifies the stage and the person's own word finishes it.
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "path-mode", PATH_MODE_YAML, "# Path Mode\n");
    let tools = rig.tools(&chat);
    let careful = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "path-mode",
            "path": "careful",
            "criteria": ["the careful path waits for the person"],
        }),
    ).await, "feature").await;
    assert_eq!(
        careful["run"]["template"]["paths"][1]["mergeMode"], "confirm",
        "{careful}"
    );
    let careful_id = careful["run"]["id"].as_str().expect("an id").to_string();
    let reviewing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    assert_eq!(reviewing["run"]["stage"], "review", "{reviewing}");
    assert_eq!(
        reviewing["run"]["contract"]["decides"], "person",
        "the careful path waits for the person: {reviewing}"
    );
    assert_eq!(
        reviewing["run"]["pathView"]["mergeMode"], "confirm",
        "{reviewing}"
    );
    let opened = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": careful_id }))
        .await
        .expect("open the careful review");
    let review_chat = opened["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    let review = review_tools(&rig, &review_chat, &careful_id);
    let certified = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the draft meets the criteria" }),
    )
    .await;
    assert_eq!(
        certified["run"]["stage"], "review",
        "the path's confirm gate keeps it here: {certified}"
    );
    let refused_move = refused(&tools, "advance", json!({ "stage": "shipped" })).await;
    assert!(refused_move.contains("confirm"), "{refused_move}");
    assert!(refused_move.contains("person"), "{refused_move}");

    rig_verdict(&rig, &careful_id, "advance", "ship it").await;
    rig.wait_for("the careful path to finish on the person's word", |rig| {
        rig.store()
            .get(&careful_id)
            .is_some_and(|run| run.stage == "shipped")
    })
    .await;
    let run = rig.store().get(&careful_id).expect("the run");
    assert_eq!(run.stage, "shipped");
    assert!(run.verdicts.iter().any(|verdict| verdict.is_person()));
}

/// Issue #784: a manual `advance` through the workflow RPC cannot jump to a
/// stage the declared transitions do not allow on the run's path, while a
/// declared path-modified transition is still taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_advance_follows_declared_path_transitions_and_allows_dynamic_destinations() {
    const STRICT_YAML: &str = "\
title: Strict
entry: draft
terminal: shipped
mergeMode: auto
stages: [draft, review, fix, shipped]
paths:
  - name: full
    entry: draft
    stages: [draft, review, fix, shipped]
  - name: tiny
    entry: draft
    stages: [draft, review, fix, shipped]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
  - stage: fix
    produces: [fix-report]
loops:
  - edge: draft-review
  - edge: review-shipped
  - edge: review-fix
  - edge: fix-shipped
transitions:
  - { from: draft, on: deliverables, to: review, edge: draft-review }
  - { from: review, on: advance, to: shipped, edge: review-shipped }
  - { from: review, on: advance, to: fix, edge: review-fix, path: tiny }
  - { from: review, on: advance, to: fix, edge: review-fix, path: full }
  - { from: fix, on: deliverables, to: shipped, edge: fix-shipped }
";
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "strict", STRICT_YAML, "# Strict\n");
    let tools = rig.tools(&chat);
    let started = route_started(&rig, call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "strict",
            "path": "tiny",
            "criteria": ["only declared path-aware transitions move the run"],
        }),
    ).await, "feature").await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();

    // Issue #1206: a stage with no declared transition out of `draft` is a
    // dynamic destination the working AI may name; what refuses this move is
    // the missing draft-report, not the absence of a declared transition.
    let refusal = refused(&tools, "advance", json!({ "stage": "fix" })).await;
    assert!(refusal.contains("draft-report"), "{refusal}");
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "draft");

    let reviewing = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    assert_eq!(reviewing["run"]["stage"], "review", "{reviewing}");
    // The tiny path's `review -> fix` modifier replaces the unqualified
    // `review -> shipped`, so `shipped` is not a declared move on this path
    // even though both stages are in the path's stage set.
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "shipped", "edge": "review-shipped" }),
    )
    .await;
    assert!(refusal.contains("declared transition"), "{refusal}");
    assert!(refusal.contains("fix"), "{refusal}");
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "review");

    // The declared tiny transition still moves it: the reviewer's advance takes
    // `review -> fix` on `review-fix`.
    rig_verdict(&rig, &run_id, "advance", "fix the finding").await;
    rig.wait_for("the declared tiny advance to fix", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage == "fix")
    })
    .await;
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "fix");
    assert_eq!(run.loop_count("review-fix"), 1);
}


/// Issue #1206: the compact ledger snapshot reaches the work thread (purpose,
/// criteria, route so far, gates not yet passed), and the reviewer's brief
/// carries neither it nor the destination the parent deposited: the reviewer
/// judges the criteria and the deliverables alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ledger_snapshot_reaches_the_work_thread_but_never_the_reviewer() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "path": "feature",
                "criteria": ["the parser rejects an unknown stage"],
            }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    rig.wait_for("the work thread's ledger snapshot", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("### Ledger snapshot (compact)")
                && prompt.contains("the parser rejects an unknown stage")
                && prompt.contains("Route so far")
                && prompt.contains("Gates not yet passed")
        })
    })
    .await;

    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    let opened = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("startWorkflowReview");
    let review_chat = opened["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    rig.wait_for("the reviewer's brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `review` (visit 1)")
        })
    })
    .await;
    let (reviewer_prompt, _) = rig
        .runs()
        .into_iter()
        .find(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `review` (visit 1)")
        })
        .expect("the reviewer's brief");
    assert!(
        !reviewer_prompt.contains("Ledger snapshot")
            && !reviewer_prompt.contains("Route so far")
            && !reviewer_prompt.contains("Gates not yet passed"),
        "the reviewer gets no ledger snapshot: {reviewer_prompt}"
    );

    // The parent deposits the destination with the engine; the reviewer is
    // not told it, and its OK moves the run there.
    let deposited = call(
        &tools,
        "advance",
        json!({ "deposit": "merge-proposal" }),
    )
    .await;
    assert_eq!(
        deposited["run"]["destination"], "merge-proposal",
        "{deposited}"
    );
    assert_eq!(
        rig.store().get(&run_id).unwrap().destination.as_deref(),
        Some("merge-proposal")
    );
    let review = review_tools(&rig, &review_chat, &run_id);
    // The parent sees the deposited destination; the reviewer's view hides it
    // so nothing it reads can steer the judgment.
    let parent_state = call(&tools, "workflow_state", json!({})).await;
    assert_eq!(
        parent_state["run"]["destination"], "merge-proposal",
        "the parent sees its deposit: {parent_state}"
    );
    let reviewer_state = call(&review, "workflow_state", json!({})).await;
    assert!(
        reviewer_state["run"]
            .get("destination")
            .is_none_or(Value::is_null),
        "the reviewer's view hides the deposited destination: {reviewer_state}"
    );
    let refusal = refused(
        &review,
        "advance",
        json!({ "deposit": "merge" }),
    )
    .await;
    assert!(
        refusal.contains("review thread") || refusal.contains("deposit"),
        "a review thread cannot deposit a destination: {refusal}"
    );
    assert_eq!(
        rig.store().get(&run_id).unwrap().destination.as_deref(),
        Some("merge-proposal"),
        "the refused deposit changed nothing"
    );
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "OK", "reason": "the criteria hold" }),
    )
    .await;
    rig.wait_for("the deposited destination", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage == "merge-proposal" && run.destination.is_none())
    })
    .await;
    // The next work brief carries the deposit instruction, and the ledger
    // snapshot's "gates not yet passed" drops the gates already passed.
    rig.wait_for("the merge-proposal work brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("stage `merge-proposal` (visit 1)")
                && prompt.contains("deposit")
                && prompt.contains("### Ledger snapshot (compact)")
        })
    })
    .await;
    let (merge_proposal_prompt, _) = rig
        .runs()
        .into_iter()
        .rev()
        .find(|(prompt, _)| {
            prompt.contains("stage `merge-proposal` (visit 1)")
                && prompt.contains("### Ledger snapshot (compact)")
        })
        .expect("the merge-proposal brief");
    assert!(
        merge_proposal_prompt.contains("deposit"),
        "the parent's judged-stage brief explains the deposit: {merge_proposal_prompt}"
    );
    assert!(
        merge_proposal_prompt.contains(
            "Do not ask for a review and do not call `advance` to move the run"
        ) && merge_proposal_prompt
            .contains("the one `advance` call this stage asks of you is the `deposit` above"),
        "the judged-stage brief does not contradict its deposit instruction: {merge_proposal_prompt}"
    );
    let gates = merge_proposal_prompt
        .split("- Gates not yet passed:")
        .nth(1)
        .expect("the snapshot lists gates not yet passed")
        .split("\n\n")
        .next()
        .expect("the gates list ends the snapshot");
    assert!(
        gates.contains("merge-proposal"),
        "the current gate still lies ahead: {gates}"
    );
    assert!(
        !gates.contains("`review`") && !gates.contains("`triage`"),
        "passed gates are not listed again: {gates}"
    );
}

/// Issue #1206 blocker: an unknown named start is refused before the forge is
/// called, a named start owns its own start publication instead of the
/// template's entry, and a template may declare `publish-issue` on a stage a
/// run starts in directly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_start_is_refused_before_the_forge_and_a_named_start_owns_its_issue() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let refusal = refused(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "start": "shipping",
            "criteria": ["the start is validated first"],
        }),
    )
    .await;
    assert!(refusal.contains("shipping"), "{refusal}");
    assert!(refusal.contains("implement"), "lists the stages: {refusal}");
    assert!(
        rig.forge.requests().is_empty(),
        "an unknown start files nothing on the forge: {:?}",
        rig.forge.requests()
    );
    let state = call(&tools, "workflow_state", json!({})).await;
    assert!(state["run"].is_null(), "no run was written: {state}");

    // Starting directly at `implement` does not run `triage`'s publish-issue
    // and stamps the draft history with `implement`, not `triage`.
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "start": "implement",
            "criteria": ["start at implement directly"],
        }),
    )
    .await;
    assert_eq!(started["run"]["stage"], "implement");
    assert_eq!(started["run"]["history"][0]["to"], "implement");
    assert_eq!(started["run"]["history"][0]["from"], json!(null));
    assert!(
        rig.forge.requests().is_empty(),
        "implement declares no at-start forge step: {:?}",
        rig.forge.requests()
    );

    // A directly named start stage may own its publish-issue.
    let bob = rig.chat("bob").await;
    rig.write_template(
        "bob",
        "issue-start",
        "\
title: Issue Start
entry: draft
terminal: shipped
stages: [draft, review, shipped]
contracts:
  - stage: draft
    produces: [draft-report]
    publishes: [publish-issue]
",
        "A procedure that starts at draft.",
    );
    let bob_tools = rig.tools(&bob);
    let custom = call(
        &bob_tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "issue-start",
            "start": "draft",
            "criteria": ["the named start files its own issue"],
        }),
    )
    .await;
    assert_eq!(custom["run"]["stage"], "draft");
    assert_eq!(custom["run"]["publications"][0]["step"], "publish-issue");
    assert_eq!(custom["run"]["publications"][0]["stage"], "draft");
    let request = rig.forge.requests().pop().expect("the named start's issue");
    assert_eq!(request.stage, "draft");
}

/// Issue #1206 blocker: starting directly on a judged stage whose work role is
/// also its decision role must not deadlock. The work chat is not recorded as
/// the reviewer; the engine opens a separate review thread whose verdict moves
/// the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_start_on_a_judged_reviewer_stage_is_reviewed_by_a_separate_thread() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "start": "review",
            "criteria": ["start directly at the reviewer stage"],
        }),
    )
    .await;
    assert_eq!(started["run"]["stage"], "review");
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let run = rig.store().get(&run_id).expect("the run");
    let review_thread = run
        .thread("reviewer")
        .expect("the engine opened a separate reviewer thread");
    assert_ne!(
        review_thread.chat_id, chat,
        "the work chat is never its own reviewer"
    );
    assert_eq!(
        run.thread_of_chat(&chat)
            .map(|thread| thread.role.as_str()),
        None,
        "the work chat is not recorded as the decision role"
    );
    let review = review_tools(&rig, &review_thread.chat_id, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "OK", "reason": "the criteria hold" }),
    )
    .await;
    rig.wait_for("the reviewer's OK to move the direct start", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage == "merge-proposal")
    })
    .await;
}

/// Issue #1206 blocker: an NG on a deposited gate returns to the parent even
/// when the verdict also names a declared outcome; the outcome's own route
/// must not send the rejected work forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deposited_gates_ng_with_an_outcome_returns_to_the_parent() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "path": "feature",
                "criteria": ["an NG with an outcome returns to the parent"],
            }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    call(
        &tools,
        "advance",
        json!({ "stage": "review", "edge": "implement-review" }),
    )
    .await;
    let opened = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect("startWorkflowReview");
    let review_chat = opened["thread"]["chatId"]
        .as_str()
        .expect("a review chat")
        .to_string();
    call(
        &tools,
        "advance",
        json!({ "deposit": "merge-proposal" }),
    )
    .await;
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "NG",
            "outcome": "standard",
            "reason": "the edge case is untested",
        }),
    )
    .await;
    rig.wait_for("NG with an outcome to return to the parent", |rig| {
        rig.store().get(&run_id).is_some_and(|run| {
            run.stage == "implement" && run.destination.is_none()
        })
    })
    .await;
    let returned = rig.store().get(&run_id).unwrap();
    assert_eq!(
        returned.verdicts.last().unwrap().outcome.as_deref(),
        Some("standard")
    );
    assert_eq!(
        returned.verdicts.last().unwrap().reason,
        "the edge case is untested"
    );
}

/// Issue #810's follow-up: a judged stage can name a dedicated decision role,
/// and that role's per-bot binding supplies both its model and identity. Triage
/// runs on the decision role's model; a later stage that keeps the default
/// reviewer role gets the reviewer thread and model instead, and the verdict,
/// outcome and score validation is the same whichever role decides.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_judged_stage_decides_on_the_decision_roles_model_and_thread() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let mut template = zeron_engine::workflows::development_template();
    for contract in &mut template.contracts {
        if contract.stage == "triage" {
            contract.decision_role = Some("decision".into());
        }
    }
    let mut value = serde_json::to_value(&template).expect("the template as data");
    value.as_object_mut().expect("an object").remove("id");
    rig.write_template(
        "ada",
        "development",
        &serde_json::to_string_pretty(&value).expect("the template as JSON"),
        zeron_engine::workflows::DEVELOPMENT_SKILL,
    );
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "decision",
            "bot": "ada",
            "model": { "harness": "mock", "model": "mock-2", "reasoning": "high" },
        }),
    )
    .await
    .expect("bind the decision role's model");
    // The stage-specific role binding outranks the bot's decision model; set
    // one here so the test proves the stage override wins.
    rig.rpc(
        methods::SET_BOT_DECISION_MODEL,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-1" },
        }),
    )
    .await
    .expect("set the bot decision model");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["triage picks the right route"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    assert_eq!(
        started["run"]["contract"]["decisionRole"], "decision",
        "the triage contract says which role decides it: {started}"
    );
    let threads = started["run"]["threads"].as_array().expect("threads");
    let decision_thread = threads
        .iter()
        .find(|thread| thread["role"] == "decision")
        .expect("the triage decision thread is open");
    assert!(
        threads.iter().all(|thread| thread["role"] != "reviewer"),
        "triage's reviewer default was replaced by its decision role: {threads:?}"
    );
    let decision_chat = decision_thread["chatId"]
        .as_str()
        .expect("the decision chat")
        .to_string();
    assert!(decision_thread["subbotId"].is_null(), "{decision_thread}");
    let row = rig
        .core
        .workspace
        .chat(&decision_chat)
        .unwrap()
        .expect("the decision chat exists");
    let config = row.config.clone().expect("a configuration");
    assert_eq!(config.model.as_deref(), Some("mock-2"));
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    assert_eq!(
        config.sandbox,
        zeron_proto::SandboxLevel::WorkspaceWrite,
        "an unassigned decision role follows the normal conversation configuration"
    );
    assert_eq!(
        config.access,
        zeron_proto::AccessMode::FullAccess,
        "no decision- or reviewer-only permission override"
    );
    rig.wait_for("the decision thread's triage brief", |rig| {
        rig.runs().iter().any(|(prompt, _)| {
            prompt.contains("You are the reviewer thread")
                && prompt.contains("stage `triage` (visit 1)")
        })
    })
    .await;

    let decision = review_tools(&rig, &decision_chat, &run_id);
    // The existing judgment contract is enforced on the decision model too: a
    // word the gate does not declare and a malformed score row are refused by
    // name, with nothing moved or counted.
    let bad_outcome = refused(
        &decision,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "not-a-route",
            "reason": "an undeclared word",
        }),
    )
    .await;
    assert!(bad_outcome.contains("not-a-route"), "{bad_outcome}");
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "triage");
    let bad_scores = refused(
        &decision,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "feature",
            "reason": "the score row names no result",
            "scores": [{ "criterion": "route", "note": "no result" }],
        }),
    )
    .await;
    assert!(
        bad_scores.contains("score") || bad_scores.contains("pass"),
        "{bad_scores}"
    );
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "triage");
    assert!(
        rig.store()
            .get(&run_id)
            .unwrap()
            .verdicts
            .is_empty(),
        "no refused verdict was counted"
    );

    let routed = call(
        &decision,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "feature",
            "reason": "the frozen criteria ask for new behaviour",
        }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");

    // `review` keeps the default reviewer role: it gets its own thread, on the
    // bot's ordinary model, and the triage decision thread cannot judge it.
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "content": "the parser change; tests pass.",
        }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(
        handed["run"]["contract"]["decisionRole"], "reviewer",
        "{handed}"
    );
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.thread("decision").unwrap().chat_id, decision_chat);
    let reviewer_chat = run
        .thread("reviewer")
        .expect("the review stage opened its own reviewer thread")
        .chat_id
        .clone();
    assert_ne!(reviewer_chat, decision_chat);
    let reviewer_config = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .unwrap()
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        reviewer_config.model.as_deref(),
        Some("mock-1"),
        "the default reviewer role kept the bot's ordinary model"
    );
    let old_decision = review_tools(&rig, &decision_chat, &run_id);
    let wrong_thread = refused(
        &old_decision,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "standard",
            "reason": "trying to judge another stage from the triage thread",
        }),
    )
    .await;
    assert!(
        wrong_thread.contains("thread") || wrong_thread.contains("reviewer"),
        "{wrong_thread}"
    );
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "review");

    let review = review_tools(&rig, &reviewer_chat, &run_id);
    let moved = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "standard",
            "reason": "the change needs a normal proposal",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "merge-proposal", "{moved}");
}

/// The bundled `development` template names `triage` as the entry gate's
/// decision role: binding that role gives triage its own model (and subbot)
/// without touching the reviewer used by later judged stages.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bundled_triage_stage_decides_on_its_own_role_binding() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "reviewer",
            "bot": "ada",
            "model": { "harness": "mock", "model": "mock-1" },
        }),
    )
    .await
    .expect("bind the reviewer role's model");
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "triage",
            "bot": "ada",
            "model": { "harness": "mock", "model": "mock-2", "reasoning": "high" },
        }),
    )
    .await
    .expect("bind the triage role's model");
    // The role listing discovers `triage` from the bundled template and shows
    // its resolved model, so the existing settings surface can select it.
    let listed = rig
        .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
        .await
        .expect("listRoleBindings");
    let triage_row = listed["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "triage")
        .expect("the bundled template's triage role is listed: {listed}");
    assert_eq!(triage_row["templates"], json!(["development"]), "{triage_row}");
    assert_eq!(triage_row["resolved"]["role"], "triage", "{triage_row}");
    assert_eq!(triage_row["resolved"]["model"], "mock-2", "{triage_row}");

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["triage picks the right route"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    assert_eq!(
        started["run"]["contract"]["decisionRole"], "triage",
        "the bundled triage gate names its own decision role: {started}"
    );
    let triage_thread = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "triage")
        .expect("the triage decision thread is open: {started}");
    let triage_chat = triage_thread["chatId"]
        .as_str()
        .expect("the triage chat")
        .to_string();
    let triage_config = rig
        .core
        .workspace
        .chat(&triage_chat)
        .unwrap()
        .expect("the triage chat exists")
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        triage_config.model.as_deref(),
        Some("mock-2"),
        "triage ran on its own role's model, not the reviewer's"
    );
    assert_eq!(triage_config.reasoning, Some(ReasoningLevel::High));

    let triage = review_tools(&rig, &triage_chat, &run_id);
    let routed = call(
        &triage,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "feature",
            "reason": "the work is a feature",
        }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change and its test" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    assert_eq!(handed["run"]["contract"]["decisionRole"], "reviewer", "{handed}");
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.thread("triage").unwrap().chat_id, triage_chat);
    let reviewer_chat = run
        .thread("reviewer")
        .expect("review opened its own reviewer thread")
        .chat_id
        .clone();
    assert_ne!(reviewer_chat, triage_chat);
    let reviewer_config = rig
        .core
        .workspace
        .chat(&reviewer_chat)
        .unwrap()
        .expect("the reviewer chat exists")
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        reviewer_config.model.as_deref(),
        Some("mock-1"),
        "the reviewer kept its own role's model"
    );
}

/// With no `triage` role binding, the bundled entry gate falls back to the
/// `reviewer` role exactly as it did before the dedicated role existed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bundled_triage_stage_falls_back_to_the_reviewer_when_unbound() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "reviewer",
            "bot": "ada",
            "model": { "harness": "mock", "model": "mock-2" },
        }),
    )
    .await
    .expect("bind the reviewer role's model");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["triage picks the right route"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["contract"]["decisionRole"], "triage", "{started}");
    let triage_thread = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "triage")
        .expect("the declared triage role keys the thread: {started}");
    let triage_chat = triage_thread["chatId"]
        .as_str()
        .expect("the triage chat")
        .to_string();
    let config = rig
        .core
        .workspace
        .chat(&triage_chat)
        .unwrap()
        .expect("the triage chat exists")
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        config.model.as_deref(),
        Some("mock-2"),
        "the unbound triage role fell back to the reviewer role's model"
    );
    let listed = rig
        .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
        .await
        .expect("listRoleBindings");
    let triage_row = listed["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "triage")
        .expect("the triage role is listed: {listed}");
    assert_eq!(triage_row["resolved"]["role"], "reviewer", "{triage_row}");
    assert_eq!(triage_row["resolved"]["model"], "mock-2", "{triage_row}");

    let triage = review_tools(&rig, &triage_chat, &run_id);
    let routed = call(
        &triage,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "feature",
            "reason": "the work is a feature",
        }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");
}

/// A stage may declare its decision role before the bot binds it: the declared
/// role is recorded as the stage's decision thread, but with no binding it
/// resolves through the reviewer role (a bound reviewer subbot here), keeping
/// the existing reviewer → bot fallback intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_decision_role_without_a_binding_falls_back_to_the_reviewer() {
    const GATE_YAML: &str = "\
title: Decision gate
entry: gate
terminal: done
stages: [gate, done]
contracts:
  - stage: gate
    judged: true
    decisionRole: decision
    outcomes: [go, escalate]
  - stage: done
loops:
  - edge: gate-done
transitions:
  - from: gate
    on: outcome
    outcome: go
    to: done
    edge: gate-done
";
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "gate", GATE_YAML, "# Gate\n");
    rig.rpc(
        methods::CREATE_SUBBOT,
        json!({
            "subbotId": "ada-reviewer",
            "name": "reviewer",
            "scope": "own",
            "ownerBotId": "ada",
            "model": {
                "inheritParent": false,
                "binding": { "harness": "mock", "model": "mock-2" },
            },
            "memory": "off",
            "readOnly": true,
        }),
    )
    .await
    .expect("createSubbot");
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({ "role": "reviewer", "bot": "ada", "subbot": "ada-reviewer" }),
    )
    .await
    .expect("bind reviewer");

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "gate",
            "criteria": ["the gate routes the work"],
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "gate", "{started}");
    assert_eq!(started["run"]["contract"]["decisionRole"], "decision");
    let thread = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "decision")
        .expect("the declared decision role is the thread's key");
    assert_eq!(
        thread["subbotId"], "ada-reviewer",
        "the unbound decision role fell back to the reviewer binding: {thread}"
    );
    let decision_chat = thread["chatId"].as_str().expect("a chat").to_string();
    let config = rig
        .core
        .workspace
        .chat(&decision_chat)
        .unwrap()
        .unwrap()
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        config.model.as_deref(),
        Some("mock-2"),
        "the reviewer subbot's model answered the fallback"
    );
    // The binding listing surfaces the decision role and says what answers it.
    let listed = rig
        .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
        .await
        .expect("listRoleBindings");
    let decision_row = listed["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "decision")
        .expect("the decision role is listed for binding: {listed}");
    assert_eq!(decision_row["resolved"]["role"], "reviewer", "{decision_row}");
    assert_eq!(
        decision_row["resolved"]["subbotId"], "ada-reviewer",
        "{decision_row}"
    );
    assert_eq!(decision_row["resolved"]["model"], "mock-2", "{decision_row}");

    let decision = review_tools(&rig, &decision_chat, &run_id);
    let done = call(
        &decision,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "go",
            "reason": "the gate routes the work",
        }),
    )
    .await;
    assert_eq!(done["run"]["stage"], "done", "{done}");
}

/// The bot's own dedicated decision model setting: when set, every judged
/// stage's decision thread runs it even if the reviewer role names another
/// model; the identity stays the reviewer role's, the contract is unchanged,
/// and clearing the setting returns the bot to the existing resolution.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bots_decision_model_decides_every_judged_stage() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // The reviewer role's own model is mock-1; the dedicated decision model is
    // mock-2 and must win on triage and review.
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "reviewer",
            "bot": "ada",
            "model": { "harness": "mock", "model": "mock-1" },
        }),
    )
    .await
    .expect("bind the reviewer role's model");
    let updated = rig
        .rpc(
            methods::SET_BOT_DECISION_MODEL,
            json!({
                "botId": "ada",
                "model": { "harness": "mock", "model": "mock-2", "reasoning": "high" },
            }),
        )
        .await
        .expect("set the bot decision model");
    assert_eq!(
        updated["decisionModel"]["model"], "mock-2",
        "the bot row carries the decision model: {updated}"
    );
    let stored = rig.core.workspace.bot("ada").unwrap().expect("bot row");
    assert_eq!(
        stored
            .decision_model
            .as_ref()
            .and_then(|model| model.model.as_deref()),
        Some("mock-2"),
        "the bot row persists the decision model"
    );

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the decision model judges triage"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    assert_eq!(started["run"]["contract"]["decisionRole"], "triage");
    let triage_thread = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "triage")
        .expect("the triage role thread carries the decision model");
    let decision_chat = triage_thread["chatId"]
        .as_str()
        .expect("the decision chat")
        .to_string();
    let config = rig
        .core
        .workspace
        .chat(&decision_chat)
        .unwrap()
        .expect("the decision chat exists")
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(
        config.model.as_deref(),
        Some("mock-2"),
        "the bot's decision model won over the reviewer role's model"
    );
    assert_eq!(config.reasoning, Some(ReasoningLevel::High));

    let review = review_tools(&rig, &decision_chat, &run_id);
    let routed = call(
        &review,
        "workflow_verdict",
        json!({
            "verdict": "advance",
            "outcome": "feature",
            "reason": "the work is a feature",
        }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change and its test" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.thread("triage").unwrap().chat_id, decision_chat);
    let reviewer_chat = run
        .thread("reviewer")
        .expect("review has its own reviewer-role thread")
        .chat_id
        .clone();
    assert_ne!(
        reviewer_chat, decision_chat,
        "the triage role and the reviewer role keep separate threads"
    );
    assert_eq!(
        rig.core
            .workspace
            .chat(&reviewer_chat)
            .unwrap()
            .unwrap()
            .config
            .unwrap()
            .model
            .as_deref(),
        Some("mock-2"),
        "review also runs on the bot's decision model"
    );

    let cleared = rig
        .rpc(
            methods::SET_BOT_DECISION_MODEL,
            json!({ "botId": "ada", "clearModel": true }),
        )
        .await
        .expect("clear the bot decision model");
    assert!(
        cleared["decisionModel"].is_null(),
        "clearing removes the setting: {cleared}"
    );
    let cleared_row = rig.core.workspace.bot("ada").unwrap().expect("bot row");
    assert!(
        cleared_row.decision_model.is_none(),
        "clearing removes the decision model from the row"
    );
}

/// The device-wide common Decision Model (Settings → Bot): when set, every
/// bot's judged stages run it, winning over a legacy per-bot value and the
/// reviewer role. Clearing it leaves a legacy per-bot value to decide as it
/// did before the move.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_common_decision_model_decides_every_bot_and_clears_back_to_legacy() {
    let rig = Rig::new();
    let ada_chat = rig.chat("ada").await;
    let umi_chat = rig.chat("umi").await;
    let kai_chat = rig.chat("kai").await;
    for bot in ["ada", "umi", "kai"] {
        rig.rpc(
            methods::SET_BOT_DECISION_MODEL,
            json!({
                "botId": bot,
                "model": { "harness": "mock", "model": "mock-1", "reasoning": "minimal" },
            }),
        )
        .await
        .expect("set the bot's legacy decision model");
    }
    let saved = rig
        .rpc(
            methods::SET_DECISION_MODEL,
            json!({
                "model": { "harness": "mock", "model": "mock-2", "reasoning": "high" },
            }),
        )
        .await
        .expect("set the common decision model");
    assert_eq!(saved["model"]["model"], "mock-2", "{saved}");
    let read = rig
        .rpc(methods::GET_DECISION_MODEL, json!({}))
        .await
        .expect("read the common decision model");
    assert_eq!(read["model"]["model"], "mock-2", "{read}");
    assert!(
        rig.rpc(
            methods::SET_DECISION_MODEL,
            json!({ "model": { "harness": "mock", "model": "not-offered" } }),
        )
        .await
        .is_err(),
        "the common setting is checked exactly as a bot's binding"
    );

    // Every bot uses the common value, over its legacy per-bot value and the
    // reviewer role.
    for (bot, chat) in [("ada", &ada_chat), ("umi", &umi_chat)] {
        let tools = rig.tools_as(chat, Some(bot));
        let started = call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["the common decision model judges triage"],
            }),
        )
        .await;
        let triage = started["run"]["threads"]
            .as_array()
            .expect("threads")
            .iter()
            .find(|thread| thread["role"] == "triage")
            .expect("the triage decision thread");
        let decision_chat = triage["chatId"].as_str().expect("a chat").to_string();
        let config = rig
            .core
            .workspace
            .chat(&decision_chat)
            .unwrap()
            .unwrap()
            .config
            .clone()
            .expect("a configuration");
        assert_eq!(
            config.model.as_deref(),
            Some("mock-2"),
            "{bot}'s judged stage did not use the common decision model"
        );
        assert_eq!(config.reasoning, Some(ReasoningLevel::High));
    }

    let cleared = rig
        .rpc(methods::SET_DECISION_MODEL, json!({ "clearModel": true }))
        .await
        .expect("clear the common decision model");
    assert!(cleared["model"].is_null(), "{cleared}");
    let read = rig
        .rpc(methods::GET_DECISION_MODEL, json!({}))
        .await
        .expect("read the cleared common decision model");
    assert!(read["model"].is_null(), "{read}");

    // Clearing returns each bot to its legacy per-bot value (read-through).
    let kai_tools = rig.tools_as(&kai_chat, Some("kai"));
    let started = call(
        &kai_tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "development",
            "criteria": ["the legacy per-bot value still decides"],
        }),
    )
    .await;
    let triage = started["run"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["role"] == "triage")
        .expect("the triage decision thread");
    let decision_chat = triage["chatId"].as_str().expect("a chat").to_string();
    let config = rig
        .core
        .workspace
        .chat(&decision_chat)
        .unwrap()
        .unwrap()
        .config
        .clone()
        .expect("a configuration");
    assert_eq!(config.model.as_deref(), Some("mock-1"));
    assert_eq!(config.reasoning, Some(ReasoningLevel::Minimal));
}

/// The device-wide common Title Model round-trips through its RPC, is checked
/// exactly as a bot's binding, and clears back to unset (legacy per-bot,
/// device Thread naming, then Auto).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_common_title_model_round_trips_and_is_checked() {
    let rig = Rig::new();
    let saved = rig
        .rpc(
            methods::SET_TITLE_MODEL,
            json!({
                "model": { "harness": "mock", "model": "mock-2", "reasoning": "high" },
            }),
        )
        .await
        .expect("set the common title model");
    assert_eq!(saved["model"]["model"], "mock-2", "{saved}");
    let read = rig
        .rpc(methods::GET_TITLE_MODEL, json!({}))
        .await
        .expect("read the common title model");
    assert_eq!(read["model"]["model"], "mock-2", "{read}");
    assert!(
        rig.rpc(
            methods::SET_TITLE_MODEL,
            json!({ "model": { "harness": "mock", "model": "not-offered" } }),
        )
        .await
        .is_err(),
        "the common title model is checked exactly as a bot's binding"
    );
    let cleared = rig
        .rpc(methods::SET_TITLE_MODEL, json!({ "clearModel": true }))
        .await
        .expect("clear the common title model");
    assert!(cleared["model"].is_null(), "{cleared}");
    let read = rig
        .rpc(methods::GET_TITLE_MODEL, json!({}))
        .await
        .expect("read the cleared common title model");
    assert!(read["model"].is_null(), "{read}");
}

/// A decision role bound to a model this device cannot run is refused by name
/// when the stage opens its decision thread; the stage stays where it is with
/// the refusal recorded, and the reviewer fallback is not silently used.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unavailable_decision_model_is_refused_and_not_swapped_for_the_reviewer() {
    const JURY_YAML: &str = "\
title: Decision jury
entry: draft
terminal: done
stages: [draft, jury, done]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: jury
    judged: true
    decisionRole: decision
  - stage: done
loops:
  - edge: draft-jury
  - edge: jury-done
transitions:
  - from: draft
    on: deliverables
    to: jury
    edge: draft-jury
  - from: jury
    on: advance
    to: done
    edge: jury-done
";
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "jury", JURY_YAML, "# Jury\n");
    // A stale binding (for example one synced from a device that had the
    // harness): the API refuses it on write, but the run must refuse it too
    // rather than quietly running the reviewer instead.
    let unavailable = BotBinding {
        harness: HarnessId::Grok,
        model: Some("grok-1".into()),
        reasoning: None,
    };
    rig.core
        .workspace
        .write_role_binding(Some("ada"), "decision", None, Some(Some(&unavailable)))
        .expect("write a stale role binding");
    let refused_write = rig
        .rpc(
            methods::SET_ROLE_BINDING,
            json!({
                "role": "decision",
                "bot": "ada",
                "model": { "harness": "grok", "model": "grok-1" },
            }),
        )
        .await
        .expect_err("the API refuses a model this device cannot run");
    assert!(
        refused_write.to_lowercase().contains("grok"),
        "the write refusal names the harness: {refused_write}"
    );
    let refused_decision = rig
        .rpc(
            methods::SET_BOT_DECISION_MODEL,
            json!({
                "botId": "ada",
                "model": { "harness": "grok", "model": "grok-1" },
            }),
        )
        .await
        .expect_err("the bot decision-model write checks availability too");
    assert!(
        refused_decision.to_lowercase().contains("grok"),
        "the refusal names the harness: {refused_decision}"
    );

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "jury", "criteria": ["the draft is judged"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    let moved = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "the draft, in full" }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "jury", "{moved}");
    let run = rig.store().get(&run_id).expect("the run");
    assert!(
        run.threads
            .iter()
            .all(|thread| thread.role != "decision" && thread.role != "reviewer"),
        "no decision or fallback reviewer thread was opened: {:?}",
        run.threads
    );
    let attention = run.attention.expect("the refusal is recorded on the run");
    assert!(
        attention.reason.contains("`decision`") && attention.reason.contains("cannot run"),
        "the refusal names the decision role and why: {}",
        attention.reason
    );
    let refusal = rig
        .rpc(methods::START_WORKFLOW_REVIEW, json!({ "run": run_id }))
        .await
        .expect_err("explicitly opening the review reports the same refusal");
    assert!(
        refusal.contains("`decision`") && refusal.contains("cannot run"),
        "{refusal}"
    );
    assert_eq!(
        rig.store().get(&run_id).unwrap().stage,
        "jury",
        "the run did not move past a refused decision model"
    );
}


/// A `decisionRole` naming the role the work chat is recorded under must not
/// adopt that chat as the decision thread: the work context cannot judge its
/// own stage. The ledger leaves that role unrecorded for the work chat, so
/// opening the gate creates a separate review thread under the decision role
/// (issue #1206 blocker).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_role_naming_the_work_thread_opens_a_separate_reviewer_thread() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let mut template = zeron_engine::workflows::development_template();
    template
        .contracts
        .iter_mut()
        .find(|contract| contract.stage == "triage")
        .unwrap()
        .decision_role = Some("implementer".into());
    let mut value = serde_json::to_value(&template).expect("the template as data");
    value.as_object_mut().expect("an object").remove("id");
    rig.write_template(
        "ada",
        "development",
        &serde_json::to_string_pretty(&value).expect("the template as JSON"),
        zeron_engine::workflows::DEVELOPMENT_SKILL,
    );
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the decision role is usable"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    assert_eq!(started["run"]["stage"], "triage", "{started}");
    assert_eq!(
        started["run"]["contract"]["decisionRole"], "implementer",
        "{started}"
    );
    assert_eq!(
        started["run"]["reviewRunning"], true,
        "a separate decision thread is open: {started}"
    );
    let run = rig.store().get(&run_id).expect("the run");
    assert_eq!(run.stage, "triage");
    assert!(
        run.threads.iter().all(|thread| thread.chat_id != chat),
        "the work chat is not recorded as the decision thread: {:?}",
        run.threads
    );
    let decision = run
        .thread("implementer")
        .expect("the decision role's own thread");
    assert_ne!(decision.chat_id, chat);
    assert_eq!(decision.role, "implementer");
    assert!(
        run.attention.is_none(),
        "the separate thread needs no collision attention: {:?}",
        run.attention
    );
}

/// Issue review: `start_task` runs the entry stage's declared forge steps too,
/// so the task it starts files (or adopts) its issue before the run exists;
/// a forge that refuses refuses the start and leaves no task or run behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_task_files_its_issue_at_start_and_a_refusal_leaves_nothing() {
    let rig = Rig::new();
    let _chat = rig.chat("ada").await;
    let started = rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "ada",
                "title": "File the issue",
                "brief": "do the work",
                "workflow": "development",
                "criteria": ["the task has an issue before the work"],
            }),
        )
        .await
        .expect("startTask");
    let issue = &started["run"]["issue"];
    assert_eq!(issue["step"], "publish-issue", "{started}");
    assert_eq!(issue["stage"], "triage", "{started}");
    assert_eq!(issue["published"], true, "{started}");
    assert_eq!(issue["number"], 9, "{started}");
    let request = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::Issue)
        .expect("the issue request");
    assert!(request.title.contains("the task has an issue"), "{request:?}");

    // A refused start releases the held thread row: no task, no run, and the
    // thread never sent.
    let rig = Rig::new();
    let _chat = rig.chat("bob").await;
    rig.forge.refuse_next("the token cannot file issues");
    let refusal = rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "bob",
                "title": "Refused start",
                "brief": "do not run",
                "workflow": "development",
                "criteria": ["this must not start"],
            }),
        )
        .await
        .expect_err("a refused issue refuses the start")
        .to_string();
    assert!(refusal.contains("publish-issue"), "{refusal}");
    assert!(refusal.contains("cannot file issues"), "{refusal}");
    assert!(rig.tasks().all().is_empty(), "no task was written");
    assert!(rig.store().all().is_empty(), "no run was written");

    // A task whose criteria already name an issue adopts it through the same
    // start path, rather than filing a second issue beside it.
    let rig = Rig::new();
    let _chat = rig.chat("carol").await;
    let adopted = rig
        .rpc(
            methods::START_TASK,
            json!({
                "botId": "carol",
                "title": "Adopt the issue",
                "brief": "work the existing issue",
                "workflow": "development",
                "criteria": ["implement #292", "the tests are green"],
            }),
        )
        .await
        .expect("startTask adopts the named issue");
    assert_eq!(adopted["run"]["issue"]["number"], 292, "{adopted}");
    assert_eq!(adopted["run"]["issue"]["published"], true, "{adopted}");
}

/// Issue review: a manual `advance` is bound to the verdict it consumes and
/// cannot jump across triggers; the declared edge is derived and counted even
/// when the caller omits it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_advance_follows_the_verdict_word_and_counts_its_edge() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the guard is fixed"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    let review_chat = role_chat(&handed["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    // The `post-review` publish is refused so the verdict stays unspent on the
    // stage while the caller tries to move it by hand.
    rig.forge.refuse_next("permanent refusal");
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "a finding" }),
    )
    .await;
    assert_eq!(rig.store().get(&run_id).unwrap().stage, "review");
    let refusal = refused(
        &tools,
        "advance",
        json!({ "stage": "merge-proposal", "edge": "review-merge" }),
    )
    .await;
    assert!(
        refusal.contains("routes that word to `fix`"),
        "a loopBack cannot be advanced along the advance route: {refusal}"
    );
    let moved = call(&tools, "advance", json!({ "stage": "fix" })).await;
    assert_eq!(moved["run"]["stage"], "fix", "{moved}");
    assert_eq!(
        moved["run"]["loopsView"]["review-fix"]["count"], 1,
        "the declared edge is counted even without the caller naming it: {moved}"
    );
}

/// Issue review: a hand `advance` along a judgement's conclusion outcome keeps
/// the conclusion's publication semantics — no `publish-pr` for a conclusion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_advance_on_a_conclusion_runs_no_publish_pr() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "path": "perf", "criteria": ["the budget is met"] }),
        )
        .await,
        "perf",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "baseline-report", "content": "baseline" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "change-report", "content": "change" }),
    )
    .await;
    let at_measure = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "measurement-report", "content": "already in budget" }),
    )
    .await;
    assert_eq!(at_measure["run"]["stage"], "measure", "{at_measure}");
    let run = rig.store().get(&run_id).unwrap();
    let reviewer = run.thread("reviewer").expect("the measure reviewer thread");
    rig.store()
        .record_verdict(
            &run_id,
            zeron_proto::workflow::Verdict::Advance,
            Some("budget-met"),
            "the baseline already met the budget",
            &[],
            &[],
            &reviewer.chat_id,
            Some(&reviewer.chat_id),
            reviewer.subbot_id.as_deref(),
            chrono::Utc::now(),
        )
        .unwrap();
    let done = call(
        &tools,
        "advance",
        json!({ "stage": "done", "edge": "measure-done" }),
    )
    .await;
    assert_eq!(done["run"]["stage"], "done", "{done}");
    assert!(
        rig.forge
            .requests()
            .iter()
            .all(|request| request.step != PublishStep::PullRequest),
        "a conclusion opened no pull request: {:?}",
        rig.forge.requests()
    );
}

/// Issue review: a contradictory triage outcome is refused without recording
/// anything, and the same review thread recovers by naming the frozen path's
/// outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frozen_path_triage_refusal_is_recoverable() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "path": "feature",
            "criteria": ["the parser change is behaviour-preserving"],
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    let review_chat = role_chat(&started["run"], "triage");
    let review = review_tools(&rig, &review_chat, &run_id);
    let refused = refused(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "visual-parity", "reason": "visual" }),
    )
    .await;
    assert!(refused.contains("feature"), "{refused}");
    assert!(refused.contains("visual-parity"), "{refused}");
    assert!(rig.store().get(&run_id).unwrap().verdicts.is_empty());
    let routed = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "feature", "reason": "the path is feature" }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");
    assert_eq!(routed["run"]["path"], "feature", "{routed}");
}

/// Issue review: a capped loop with no eligible `on_exhaust` fallback leaves a
/// person-only `workflow_force_advance` card, and approving it moves the run
/// out of the exhausted loop without a fourth traversal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_loop_without_a_fallback_issues_a_force_advance_card() {
    const CAPPED_YAML: &str = "\
title: Capped
entry: draft
terminal: done
stages: [draft, review, fix, done]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
  - stage: fix
    produces: [fix-report]
loops:
  - edge: draft-review
  - edge: review-fix
    limit: 1
  - edge: fix-review
  - edge: review-done
transitions:
  - { from: draft, on: deliverables, to: review, edge: draft-review }
  - { from: review, on: loopBack, to: fix, edge: review-fix }
  - { from: fix, on: deliverables, to: review, edge: fix-review }
  - { from: review, on: advance, to: done, edge: review-done }
";
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "capped", CAPPED_YAML, "# Capped\n");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "workflow": "capped",
            "criteria": ["capped twice"]
        }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "draft-report", "content": "draft" }),
    )
    .await;
    let run = rig.store().get(&run_id).unwrap();
    let review_chat = run.thread("reviewer").unwrap().chat_id.clone();
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "one finding" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "fix-report", "content": "fixed" }),
    )
    .await;
    let exhausted = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "loopBack", "reason": "still a finding" }),
    )
    .await;
    assert_eq!(exhausted["run"]["stage"], "review", "{exhausted}");
    assert_eq!(
        exhausted["run"]["attention"]["forPerson"], true,
        "an exhausted loop is the person's: {exhausted}"
    );
    let card = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": chat }))
        .await
        .expect("list cards")["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["kind"] == "workflow_force_advance"
                && r["metadata"]["consumer"]["workflowRunId"] == run_id.as_str()
        })
        .cloned()
        .expect("a workflow_force_advance card");
    let card_chat = card["chatId"].as_str().unwrap().to_string();
    let request_id = card["id"].as_str().unwrap().to_string();
    let question_id = card["questions"][0]["id"].as_str().unwrap().to_string();
    rig.rpc(
        methods::RESPOND_INPUT,
        json!({
            "chatId": card_chat,
            "requestId": request_id,
            "answers": [{ "questionId": question_id, "labels": ["Yes"] }]
        }),
    )
    .await
    .expect("person answers the force-advance card");
    rig.wait_for("the force-advance card to finish the run", |rig| {
        rig.store()
            .get(&run_id)
            .is_some_and(|run| run.stage == "done")
    })
    .await;
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.stage, "done");
    assert_eq!(run.loop_count("review-fix"), 1);
}

/// Issue review: a reviewer thread that settles without recording a verdict is
/// re-woken once for that brief with a reminder of the one call it owes, and
/// the run is not stranded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_settled_reviewer_thread_without_a_verdict_is_woken_again() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the task is routed"] }),
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    let review_chat = role_chat(&started["run"], "triage");
    rig.wait_for("the reviewer watchdog reminder", |rig| {
        rig.runs().iter().any(|(prompt, env)| {
            env.get(zeron_proto::McpServer::CHAT_ID_ENV)
                .map(String::as_str)
                == Some(review_chat.as_str())
                && prompt.contains("without recording a verdict")
                && prompt.contains("workflow_verdict")
        })
    })
    .await;
    let review = review_tools(&rig, &review_chat, &run_id);
    let routed = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "feature", "reason": "feature" }),
    )
    .await;
    assert_eq!(routed["run"]["stage"], "implement", "{routed}");
}

/// Issue review: a transient `publish-pr` failure is retried automatically; a
/// permanent refusal still fails fast.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transient_publish_pr_failure_is_retried() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the gate holds"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    rig.forge.refuse_next("HTTP 503 service unavailable");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(
        handed["run"]["stage"], "review",
        "the transient failure was retried and the gate moved: {handed}"
    );
    let pulls = rig
        .forge
        .requests()
        .into_iter()
        .filter(|request| request.step == PublishStep::PullRequest)
        .count();
    assert_eq!(pulls, 2, "one failed attempt and one retry");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublishStep::PullRequest && row.published),
        "{run:?}"
    );
}

/// Issue #911: a rate-limited `publish-pr` (429 / API rate limit) is not a
/// short 5xx: the gate parks a durable `publishRetry` wait, the run stays in
/// its stage, and when the window passes the engine retries by itself and
/// records the receipt and the move without a manual `advance`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rate_limited_publish_pr_parks_a_durable_wait_and_recovers_without_advance() {
    let rig = Rig::new();
    rig.core.set_publish_retry_policy(PublishRetryPolicy {
        short_attempts: 2,
        short_delay: Duration::from_millis(5),
        min_wait: Duration::from_millis(20),
        default_wait: Duration::from_millis(40),
        max_wait: Duration::from_secs(2),
        max_attempts: 3,
    });
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the gate recovers"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    rig.forge
        .refuse_next("HTTP 429 Too Many Requests: API rate limit exceeded (Retry-After: 0)");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(
        handed["run"]["stage"], "implement",
        "a rate limit parks the gate instead of moving or failing immediately: {handed}"
    );
    let wait_id = handed["transition"]["wait"]
        .as_str()
        .expect("the reply names the parked wait")
        .to_string();
    let state = call(&tools, "workflow_state", json!({})).await;
    let wait = &state["run"]["wait"];
    assert_eq!(wait["id"], wait_id.as_str(), "{state}");
    assert_eq!(wait["kind"], "publishRetry", "{state}");
    assert_eq!(wait["status"], "open", "{state}");
    assert_eq!(wait["publishRetry"]["step"], "publish-pr", "{state}");
    assert!(
        wait["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("rate limit")),
        "{state}"
    );
    assert!(
        state["run"]["attention"].is_null(),
        "a parked rate limit is not an exception wake: {state}"
    );

    rig.wait_for("the rate-limited publish to recover automatically", |rig| {
        rig.store().get(&run_id).is_some_and(|run| {
            run.stage == "review"
                && run
                    .publications
                    .iter()
                    .any(|row| row.step == PublishStep::PullRequest && row.published)
        })
    })
    .await;
    let run = rig.store().get(&run_id).unwrap();
    let closed = run
        .waits
        .iter()
        .find(|wait| wait.id == wait_id)
        .expect("the publish retry wait row");
    assert_eq!(closed.status, WaitStatus::Satisfied, "{closed:?}");
    assert!(
        closed
            .evidence
            .as_deref()
            .is_some_and(|evidence| evidence.contains("rate-limit window passed")),
        "{closed:?}"
    );
    let pulls = rig
        .forge
        .requests()
        .into_iter()
        .filter(|request| request.step == PublishStep::PullRequest)
        .count();
    assert_eq!(pulls, 2, "the initial failure and one automatic retry");
}

/// Issue #911: a permanent refusal still fails fast on one attempt with no
/// durable wait — the retry budget is for transient/rate-limit conditions only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permanent_publish_pr_refusal_does_not_wait_or_retry() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the gate fails fast"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    rig.forge
        .refuse_next("the checkout is on a detached HEAD: publish a branch first");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "implement", "{handed}");
    assert!(
        handed["transition"]["waiting"]
            .as_str()
            .is_some_and(|waiting| waiting.contains("detached HEAD")),
        "{handed}"
    );
    assert!(handed["transition"]["wait"].is_null(), "{handed}");
    let state = call(&tools, "workflow_state", json!({})).await;
    assert!(state["run"]["wait"].is_null(), "{state}");
    let pulls = rig
        .forge
        .requests()
        .into_iter()
        .filter(|request| request.step == PublishStep::PullRequest)
        .count();
    assert_eq!(pulls, 1, "a permanent refusal is not retried");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        !run.waits
            .iter()
            .any(|wait| wait.kind == WaitKind::PublishRetry),
        "{run:?}"
    );
}

/// Issue #911: the retry budget is bounded; when it is exhausted the wait
/// closes as failed, the chat is woken with the refusal, and a manual
/// `advance` still finishes the gate once the forge is healthy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_rate_limit_retry_falls_back_to_manual_advance() {
    let rig = Rig::new();
    rig.core.set_publish_retry_policy(PublishRetryPolicy {
        short_attempts: 2,
        short_delay: Duration::from_millis(5),
        min_wait: Duration::from_millis(15),
        default_wait: Duration::from_millis(25),
        max_wait: Duration::from_secs(2),
        max_attempts: 1,
    });
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the fallback still works"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    // Two failures: the first schedule and the single automatic retry.
    rig.forge
        .refuse_next("HTTP 429 Too Many Requests: API rate limit exceeded");
    rig.forge
        .refuse_next("HTTP 429 Too Many Requests: API rate limit exceeded");
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "implement", "{handed}");
    rig.wait_for("the exhausted retry wait to close", |rig| {
        rig.store().get(&run_id).is_some_and(|run| {
            run.waits
                .iter()
                .any(|wait| wait.kind == WaitKind::PublishRetry && !wait.status.is_open())
        })
    })
    .await;
    let run = rig.store().get(&run_id).unwrap();
    let closed = run
        .waits
        .iter()
        .find(|wait| wait.kind == WaitKind::PublishRetry)
        .unwrap();
    assert_eq!(closed.status, WaitStatus::Failed, "{closed:?}");
    assert_eq!(
        run.stage, "implement",
        "exhaustion leaves the run for a manual move"
    );
    rig.wait_for("the chat to be woken with the exhausted retry", |rig| {
        rig.runs()
            .iter()
            .any(|(prompt, _)| prompt.contains("rate-limit retry is exhausted"))
    })
    .await;

    // The forge is healthy now; the fallback manual advance retries the gate
    // and moves the run.
    let moved = call(
        &tools,
        "advance",
        json!({
            "stage": "review",
            "edge": "implement-review",
            "note": "the forge is healthy again",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review", "{moved}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublishStep::PullRequest && row.published),
        "{run:?}"
    );
}

/// Issue #911: a `publishRetry` wait open across an engine restart re-arms from
/// the ledger and still recovers automatically, with no manual advance.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rate_limit_publish_wait_rearms_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat, run_id);
    {
        let rig = Rig::at(&path);
        rig.core.set_publish_retry_policy(PublishRetryPolicy {
            short_attempts: 2,
            short_delay: Duration::from_millis(5),
            min_wait: Duration::from_millis(400),
            default_wait: Duration::from_millis(400),
            max_wait: Duration::from_secs(5),
            max_attempts: 3,
        });
        chat = rig.chat("ada").await;
        let tools = rig.tools(&chat);
        let started = route_started(
            &rig,
            call(
                &tools,
                "workflow_state",
                json!({ "action": "start", "criteria": ["the wait survives a restart"] }),
            )
            .await,
            "feature",
        )
        .await;
        run_id = started["run"]["id"].as_str().unwrap().to_string();
        rig.forge
            .refuse_next("HTTP 429 Too Many Requests: API rate limit exceeded");
        let handed = call(
            &tools,
            "workflow_artifact",
            json!({ "name": "implementation-report", "content": "the change" }),
        )
        .await;
        assert_eq!(handed["run"]["stage"], "implement", "{handed}");
        let state = call(&tools, "workflow_state", json!({})).await;
        assert_eq!(state["run"]["wait"]["kind"], "publishRetry", "{state}");
        rig.core.shutdown().await;
    }
    let rig = Rig::at(&path);
    rig.wait_for("the restarted watcher to retry and move the run", |rig| {
        rig.store().get(&run_id).is_some_and(|run| {
            run.stage == "review"
                && run
                    .publications
                    .iter()
                    .any(|row| row.step == PublishStep::PullRequest && row.published)
        })
    })
    .await;
    let run = rig.store().get(&run_id).unwrap();
    let closed = run
        .waits
        .iter()
        .find(|wait| wait.kind == WaitKind::PublishRetry)
        .unwrap();
    assert_eq!(closed.status, WaitStatus::Satisfied, "{closed:?}");
}

/// Issue #911: a publish retry wait that outlives its deadline expires across a
/// restart, waking the chat and leaving the run in its stage where a manual
/// `advance` still retries the gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_publish_retry_wait_falls_back_to_manual_advance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (chat, run_id, wait_id);
    {
        let rig = Rig::at(&path);
        rig.core.set_publish_retry_policy(PublishRetryPolicy {
            short_attempts: 2,
            short_delay: Duration::from_millis(5),
            min_wait: Duration::from_millis(1000),
            default_wait: Duration::from_millis(1000),
            max_wait: Duration::from_millis(1200),
            max_attempts: 5,
        });
        chat = rig.chat("ada").await;
        let tools = rig.tools(&chat);
        let started = route_started(
            &rig,
            call(
                &tools,
                "workflow_state",
                json!({ "action": "start", "criteria": ["the expiry leaves a fallback"] }),
            )
            .await,
            "feature",
        )
        .await;
        run_id = started["run"]["id"].as_str().unwrap().to_string();
        rig.forge
            .refuse_next("HTTP 429 Too Many Requests: API rate limit exceeded");
        let handed = call(
            &tools,
            "workflow_artifact",
            json!({ "name": "implementation-report", "content": "the change" }),
        )
        .await;
        assert_eq!(handed["run"]["stage"], "implement", "{handed}");
        wait_id = handed["transition"]["wait"]
            .as_str()
            .expect("the rate-limit wait is open")
            .to_string();
        rig.core.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(1400)).await;
    let rig = Rig::at(&path);
    rig.wait_for("the expired publish wait to close", |rig| {
        rig.store().get(&run_id).is_some_and(|run| {
            run.waits
                .iter()
                .any(|wait| wait.id == wait_id && wait.status == WaitStatus::TimedOut)
        })
    })
    .await;
    let run = rig.store().get(&run_id).unwrap();
    assert_eq!(run.stage, "implement", "expiry does not move the run");
    assert!(
        !run.publications
            .iter()
            .any(|row| row.step == PublishStep::PullRequest && row.published),
        "no automatic retry succeeded past the deadline: {run:?}"
    );
    let tools = rig.tools(&chat);
    let moved = call(
        &tools,
        "advance",
        json!({
            "stage": "review",
            "edge": "implement-review",
            "note": "the forge is healthy again",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review", "{moved}");
    let run = rig.store().get(&run_id).unwrap();
    assert!(
        run.publications
            .iter()
            .any(|row| row.step == PublishStep::PullRequest && row.published),
        "{run:?}"
    );
}

/// Issue review: each writing fan-out child needs its own distinct `cwd`; a
/// missing or shared checkout is refused before any child chat is built.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writing_fanout_children_need_distinct_checkouts() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["two attempts"] }),
        )
        .await,
        "feature",
    )
    .await;
    let missing = refused(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "a", "brief": "do a", "readOnly": false },
            { "label": "b", "brief": "do b", "readOnly": false },
        ]}),
    )
    .await;
    assert!(missing.contains("cwd"), "{missing}");
    let shared = refused(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "a", "brief": "do a", "readOnly": false, "cwd": "/tmp/same" },
            { "label": "b", "brief": "do b", "readOnly": false, "cwd": "/tmp/same" },
        ]}),
    )
    .await;
    assert!(shared.contains("distinct"), "{shared}");
    let started = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "a", "brief": "do a", "readOnly": false, "cwd": "/tmp/one" },
            { "label": "b", "brief": "do b", "readOnly": false, "cwd": "/tmp/two" },
        ]}),
    )
    .await;
    assert_eq!(started["fanout"]["children"].as_array().unwrap().len(), 2);
}

/// Issue review: a verdict recorded while a judged stage's fan-out is still
/// open is held for the join, which then takes the verdict's route instead of
/// dangling the stage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_judged_stage_fanout_consumes_the_verdict_at_join() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the change is reviewed"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().unwrap().to_string();
    let handed = call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change" }),
    )
    .await;
    assert_eq!(handed["run"]["stage"], "review", "{handed}");
    let review_chat = role_chat(&handed["run"], "reviewer");
    let fanned = call(
        &tools,
        "workflow_fanout",
        json!({ "action": "start", "children": [
            { "label": "a", "brief": "verify a" },
            { "label": "b", "brief": "verify b" },
        ]}),
    )
    .await;
    let children = fanned["fanout"]["children"].as_array().unwrap().clone();
    let review = review_tools(&rig, &review_chat, &run_id);
    let judged = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "normal change" }),
    )
    .await;
    assert_eq!(
        judged["run"]["stage"], "review",
        "the live fan-out holds the verdict: {judged}"
    );
    for child in &children {
        let child_chat = child["chatId"].as_str().unwrap().to_string();
        let child_tools = Tools::new(Arc::new(Crosspond::with_client(
            zeron_rpc::memory_client(zeron_rpc::agent_service(
                rig.core.rpc_service(),
                child_chat.clone(),
            )),
            Origin {
                chat_id: Some(child_chat),
                device_id: Some(rig.core.device_id.clone()),
                workflow_child: Some(child["id"].as_str().unwrap().to_string()),
                ..Default::default()
            },
        )));
        call(
            &child_tools,
            "workflow_child_report",
            json!({ "outcome": "succeeded", "reason": "checked", "content": "ok" }),
        )
        .await;
    }
    let joined = call(&tools, "workflow_fanout", json!({ "action": "join" })).await;
    assert_eq!(
        joined["run"]["stage"], "merge-proposal",
        "the join takes the held verdict's route: {joined}"
    );
}

/// Issue #991: a run's cwd may be stored home-relative (`~/.zeron/bots/<name>`
/// for a projectless task, or a `~`-spelled checkout). The publish path used to
/// hand that literal path to `git`, which failed with `RepositoryUnavailable`
/// and silently skipped every forge step. The cwd is resolved through
/// `resolve_chat_cwd` before the forge sees it, so both `publish-issue` at start
/// and `publish-pr` at the implement gate reach the forge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tilde_cwd_is_resolved_before_publishing() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    // Rig::chat points at the test repo; put this chat back on a `~`-spelled
    // bot-home cwd, which is what a projectless task used to publish from.
    rig.core
        .workspace
        .set_chat_cwd(&chat, "~/.zeron/bots/ada")
        .expect("set the chat to its ~ bot home");
    let tools = rig.tools(&chat);
    // The scripted forge now refuses an unexpanded cwd the way GitHubForge
    // did: without the resolution this start would record `skipped/no-repo`.
    rig.forge.refuse_unexpanded_cwd();

    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["the publish path resolves the run's cwd"],
            }),
        )
        .await,
        "feature",
    )
    .await;

    assert_eq!(
        started["run"]["cwd"].as_str(),
        Some(rig.root.join("bots").join("ada").to_string_lossy().as_ref()),
        "the run persists the resolved absolute cwd, never the `~` spelling: {started}"
    );
    let issue_row = &started["run"]["publications"][0];
    assert_eq!(issue_row["step"], "publish-issue", "{started}");
    assert_eq!(
        issue_row["published"], true,
        "the ~-derived RepositoryUnavailable no longer skips publish-issue: {issue_row}"
    );
    assert_eq!(issue_row["skipped"], false);

    let issue_request = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::Issue)
        .expect("publish-issue reached the forge");
    let issue_cwd = issue_request.cwd.expect("publish-issue had a cwd");
    assert!(issue_cwd.is_absolute(), "{issue_cwd:?}");
    assert_eq!(issue_cwd, rig.root.join("bots").join("ada"));

    let moved = call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "content": "the publish path now resolves ~ before calling the forge",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review", "{moved}");
    let pr_row = moved["run"]["publications"]
        .as_array()
        .expect("publications")
        .iter()
        .find(|row| row["step"] == "publish-pr")
        .expect("publish-pr row");
    assert_eq!(pr_row["published"], true, "{pr_row}");
    assert_eq!(pr_row["skipped"], false, "{pr_row}");
    let pr_request = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::PullRequest)
        .expect("publish-pr reached the forge");
    let pr_cwd = pr_request.cwd.expect("publish-pr had a cwd");
    assert!(pr_cwd.is_absolute(), "{pr_cwd:?}");
    assert_eq!(pr_cwd, rig.root.join("bots").join("ada"));
}

/// Issue #991: a template that declares forge publish steps, starting a thread
/// with no project in a folder that is not a GitHub checkout, warns in the
/// start reply — for both `start_task` and `workflow_state action start` — but
/// still starts the run. The warning is advice, not a refusal: the run walks on
/// and the publish step skips as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_projectless_run_warns_at_start_that_publish_will_skip() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    rig.core
        .workspace
        .set_chat_cwd(&chat, "~/.zeron/bots/ada")
        .expect("set the chat to its ~ bot home");
    let tools = rig.tools(&chat);

    let started = call(
        &tools,
        "start_task",
        json!({
            "title": "local investigation",
            "brief": "investigate the local folder",
            "workflow": "development",
            "criteria": ["the local investigation completes"],
        }),
    )
    .await;
    let warning = started["warning"]
        .as_str()
        .unwrap_or_else(|| panic!("start_task warned: {started}"));
    assert!(warning.contains("skipped"), "{warning}");
    assert!(warning.contains("project"), "{warning}");
    assert!(warning.contains("GitHub"), "{warning}");
    assert_eq!(
        started["run"]["stage"], "triage",
        "the warning did not refuse the start: {started}"
    );
    assert_eq!(
        started["run"]["cwd"].as_str(),
        Some(rig.root.join("bots").join("ada").to_string_lossy().as_ref()),
        "start_task persists the resolved absolute cwd, never the `~` spelling: {started}"
    );
    assert_eq!(started["run"]["finished"], false, "{started}");
    let task_id = started["task"]["taskId"]
        .as_str()
        .expect("the task exists")
        .to_string();
    assert_eq!(
        rig.tasks().get(&task_id).expect("stored task").title,
        "local investigation"
    );
    let thread_chat = started["thread"]["childChatId"]
        .as_str()
        .expect("the task's thread chat")
        .to_string();
    let thread_tools = rig.tools_as(&thread_chat, None);

    // It walks on as before: when the forge has nowhere to publish to, the
    // implement gate records `skipped/no-repo` and still moves to review.
    let started = route_started(&rig, started, "feature").await;
    assert_eq!(started["run"]["stage"], "implement", "{started}");
    rig.forge
        .unavailable_next("RepositoryUnavailable: no GitHub checkout");
    let moved = call(
        &thread_tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "content": "the local investigation is done",
        }),
    )
    .await;
    assert_eq!(moved["run"]["stage"], "review", "{moved}");
    let skipped = moved["run"]["publications"]
        .as_array()
        .expect("publications")
        .iter()
        .find(|row| row["step"] == "publish-pr")
        .expect("publish-pr row");
    assert_eq!(skipped["skipped"], true, "{skipped}");
    assert!(
        skipped["detail"]
            .as_str()
            .unwrap_or_default()
            .starts_with("skipped/no-repo"),
        "{skipped}"
    );

    // The same warning reaches `start_workflow` (the `workflow_state` start
    // action) from another projectless bot conversation.
    let second = rig.chat("bob").await;
    rig.core
        .workspace
        .set_chat_cwd(&second, "~/.zeron/bots/bob")
        .expect("set bob's chat to its ~ bot home");
    let second_tools = rig.tools_as(&second, Some("bob"));
    let workflow_started = call(
        &second_tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["a local run still starts with a warning"],
        }),
    )
    .await;
    let warning = workflow_started["warning"]
        .as_str()
        .unwrap_or_else(|| panic!("start_workflow warned: {workflow_started}"));
    assert!(warning.contains("skipped"), "{warning}");
    assert!(warning.contains("project"), "{warning}");
    assert_eq!(
        workflow_started["run"]["stage"], "triage",
        "the warning did not refuse the start: {workflow_started}"
    );
}

/// Issue #991: the warning is only for the projectless, non-GitHub case. A
/// thread started in a project (even a local-only folder), or a projectless
/// chat whose folder is a GitHub checkout, starts with no warning — those are
/// the normal cases.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_or_github_checkout_starts_without_publish_warning() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);

    // A project folder that is not a GitHub checkout: the project is named, so
    // the start is the deliberate local-project case and carries no warning.
    let project_dir = rig.root.join("local-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    rig.rpc(
        methods::MUTATE,
        json!({
            "op": "createSpace",
            "spaceId": "space-local",
            "deviceId": rig.core.device_id,
            "path": project_dir.to_string_lossy(),
            "name": "local",
            "gitDetected": false,
        }),
    )
    .await
    .expect("createSpace");
    rig.rpc(
        methods::LINK_BOT_PROJECT,
        json!({ "botId": "ada", "name": "local" }),
    )
    .await
    .expect("link the project");

    let in_project = call(
        &tools,
        "start_task",
        json!({
            "title": "work in the local project",
            "brief": "edit the project folder",
            "workflow": "development",
            "criteria": ["the local project task runs"],
            "project": "local",
        }),
    )
    .await;
    assert!(
        in_project.get("warning").is_none(),
        "a task naming a project does not warn: {in_project}"
    );
    assert_eq!(in_project["run"]["stage"], "triage", "{in_project}");

    // A projectless chat whose folder is a GitHub checkout: publish can work,
    // so there is no warning either — for both start doors.
    let checkout = rig.root.join("github-checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&checkout)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/pond.git",
    ]);
    let checkout_path = checkout.to_string_lossy().into_owned();

    let github_chat = rig.chat("bob").await;
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatCwd", "chatId": github_chat, "cwd": checkout_path }),
    )
    .await
    .expect("setChatCwd");
    let github_tools = rig.tools_as(&github_chat, Some("bob"));
    let started = call(
        &github_tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the GitHub checkout publishes normally"],
        }),
    )
    .await;
    assert!(
        started.get("warning").is_none(),
        "a projectless GitHub checkout does not warn: {started}"
    );
    assert_eq!(started["run"]["stage"], "triage", "{started}");

    let third_chat = rig.chat("cleo").await;
    rig.rpc(
        methods::MUTATE,
        json!({ "op": "setChatCwd", "chatId": third_chat, "cwd": checkout_path }),
    )
    .await
    .expect("setChatCwd");
    let third_tools = rig.tools_as(&third_chat, Some("cleo"));
    let task_started = call(
        &third_tools,
        "start_task",
        json!({
            "title": "work on the GitHub checkout",
            "brief": "open the change",
            "workflow": "development",
            "criteria": ["the GitHub checkout task publishes"],
        }),
    )
    .await;
    assert!(
        task_started.get("warning").is_none(),
        "a task in a GitHub checkout does not warn: {task_started}"
    );
    assert_eq!(task_started["run"]["stage"], "triage", "{task_started}");
}

/// Issue #1004: a run that still stores its checkout home-relative (a legacy
/// `~` spelling from before runs resolved their cwd at start) can still record
/// its merge receipt: both the remote URL check and the HEAD pin resolve the
/// folder before asking Git.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_tilde_cwd_still_records_its_merge_receipt() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["a legacy ~ run can merge"] }),
        )
        .await,
        "feature",
    )
    .await;
    let run_id = started["run"]["id"].as_str().expect("an id").to_string();
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "implementation-report", "content": "the change, in full" }),
    )
    .await;
    let review_state = call(&tools, "workflow_state", json!({})).await;
    let review_chat = role_chat(&review_state["run"], "reviewer");
    let review = review_tools(&rig, &review_chat, &run_id);
    call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "outcome": "standard", "reason": "the change meets the criteria" }),
    )
    .await;
    call(
        &tools,
        "workflow_artifact",
        json!({ "name": "merge-proposal", "content": "merge the change" }),
    )
    .await;
    let merging = call(
        &review,
        "workflow_verdict",
        json!({ "verdict": "advance", "reason": "the proposal matches what was reviewed" }),
    )
    .await;
    assert_eq!(merging["run"]["stage"], "merge", "{merging}");

    // A checkout under the bot home, reachable through the stored `~` spelling
    // legacy runs kept, with the same GitHub remote the published PR names.
    let tilde_repo = rig.home("ada").join("repo");
    init_test_repo(&tilde_repo);
    let head = rig
        .core
        .repos
        .head_sha(&tilde_repo)
        .await
        .expect("HEAD")
        .expect("a commit");
    rig.store()
        .set_cwd(&run_id, "~/.zeron/bots/ada/repo", chrono::Utc::now())
        .expect("store a legacy ~ cwd");

    let merged = call(
        &tools,
        "workflow_merge",
        json!({
            "url": "https://github.com/acme/zeron/pull/1",
            "headOid": head,
            "method": "scripted merge",
        }),
    )
    .await;
    assert_eq!(merged["run"]["stage"], "done", "{merged}");
    assert_eq!(merged["publication"]["step"], "merge", "{merged}");
    assert_eq!(merged["publication"]["headOid"], head.as_str(), "{merged}");
}

/// Issue #999: the `development` workflow is enabled per bot by default and can
/// be turned off. A disabled bot's `workflow_templates` does not offer it, its
/// `workflow_skill`/`workflow_state`/`start_task` refuse it by name, its role
/// listing stays empty even with the seeded home file present (issue #987),
/// the setting survives a restart, and turning it back on restores the seeded
/// workflow without reseeding anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_bot_is_not_offered_or_started_on_development() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    {
        let rig = Rig::at(&path);
        let chat = rig.chat("ada").await;
        let tools = rig.tools(&chat);

        // The default for a new bot is enabled: the seeded file is offered and
        // the default skill/start paths work.
        let listed = call(&tools, "workflow_templates", json!({})).await;
        let offered = listed["templates"].as_array().expect("templates");
        assert!(
            offered.iter().any(|template| template["id"] == "development"),
            "{listed}"
        );
        let skill = call(&tools, "workflow_skill", json!({})).await;
        assert_eq!(skill["workflow"]["id"], "development");

        // Turning it off lands on the bot row and is what BotSettings reports.
        let updated = rig
            .rpc(
                methods::SET_BOT_DEVELOPMENT_WORKFLOW,
                json!({ "botId": "ada", "enabled": false }),
            )
            .await
            .expect("setBotDevelopmentWorkflow");
        assert_eq!(updated["developmentWorkflow"], json!(false));
        let row = rig.core.workspace.bot("ada").unwrap().unwrap();
        assert!(!row.development_workflow);

        // It is gone from the template list, and naming it is refused by name.
        let listed = call(&tools, "workflow_templates", json!({})).await;
        let ids: Vec<&str> = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|template| template["id"].as_str())
            .collect();
        assert!(
            !ids.contains(&"development"),
            "a disabled bot is not offered development: {listed}"
        );
        assert_eq!(listed["rejected"], json!([]), "{listed}");
        let refusal = refused(&tools, "workflow_skill", json!({})).await;
        assert!(refusal.contains("disabled for this bot"), "{refusal}");
        let refusal = refused(
            &tools,
            "workflow_skill",
            json!({ "workflow": "development" }),
        )
        .await;
        assert!(refusal.contains("disabled for this bot"), "{refusal}");

        // A workflow run cannot start on it either: not by default, not named.
        let refusal = refused(
            &tools,
            "workflow_state",
            json!({ "action": "start", "criteria": ["the default is refused"] }),
        )
        .await;
        assert!(refusal.contains("disabled for this bot"), "{refusal}");
        let refusal = refused(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "workflow": "development",
                "criteria": ["the default is refused"],
            }),
        )
        .await;
        assert!(refusal.contains("disabled for this bot"), "{refusal}");

        // start_task refuses it before any task or thread is written.
        let refusal = tools
            .call(
                "start_task",
                json!({
                    "title": "Ship the thing",
                    "brief": "ship it",
                    "workflow": "development",
                    "criteria": ["it ships"],
                }),
            )
            .await
            .expect_err("a disabled bot cannot start a development task")
            .to_string();
        assert!(refusal.contains("disabled for this bot"), "{refusal}");
        assert!(
            rig.tasks().all().is_empty(),
            "a refused workflow wrote no task"
        );

        // Issue #987 still holds: a disabled bot has no role rows, even though
        // the seeded development file still exists in its home.
        let roles = rig
            .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
            .await
            .expect("listRoleBindings");
        assert_eq!(roles["roles"], json!([]), "{roles}");
        assert!(
            rig.home("ada")
                .join("workflows")
                .join("development.yaml")
                .is_file(),
            "turning it off does not delete the seeded home files"
        );
        rig.core.shutdown().await;
    }

    // A restart reads the setting from the bot row, and turning it back on
    // offers the seeded workflow again without a reseed.
    {
        let rig = Rig::at(&path);
        let chat = "ada-chat".to_string();
        let tools = rig.tools(&chat);
        let row = rig.core.workspace.bot("ada").unwrap().unwrap();
        assert!(
            !row.development_workflow,
            "the setting survived the restart on the bot row"
        );
        let listed = call(&tools, "workflow_templates", json!({})).await;
        let ids: Vec<&str> = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|template| template["id"].as_str())
            .collect();
        assert!(!ids.contains(&"development"), "{listed}");

        let updated = rig
            .rpc(
                methods::SET_BOT_DEVELOPMENT_WORKFLOW,
                json!({ "botId": "ada", "enabled": true }),
            )
            .await
            .expect("re-enable");
        assert_eq_or_true(&updated, "developmentWorkflow");
        let listed = call(&tools, "workflow_templates", json!({})).await;
        let ids: Vec<&str> = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|template| template["id"].as_str())
            .collect();
        assert!(ids.contains(&"development"), "{listed}");
        let skill = call(&tools, "workflow_skill", json!({})).await;
        assert_eq!(skill["workflow"]["id"], "development");
        rig.core.shutdown().await;
    }
}

/// `developmentWorkflow` is serialized only when false (the default true is
/// omitted), so re-enabling it reads back as the enabled default.
fn assert_eq_or_true(updated: &Value, key: &str) {
    assert!(
        updated.get(key).is_none() || updated[key] == json!(true),
        "{key} should be true or omitted: {updated}"
    );
}


/// A decision model over its provider's API (ADR 0091's Decision Model
/// setting): a judged entry gate sends structured `choice`/`noul`/`score`
/// questions, maps the answers through the existing verdict/outcome and score
/// validation, and advances the run with no chat reviewer turn. A standard
/// binding refuses the decision-only model in the other direction.
///
/// It answers as the Decision Model harness does: the model it was asked for
/// chooses the provider, and the questions arrive in the canonical shape.
struct DecisionRecorder {
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
    choice: Option<String>,
    /// Whether the harness asks the engine for a stored key before judging,
    /// as the real Decision Model harness does (`decision_needs_api_key`).
    needs_key: bool,
}

#[async_trait]
impl Harness for DecisionRecorder {
    fn id(&self) -> HarnessId {
        HarnessId::DecisionModel
    }
    fn display_name(&self) -> &str {
        "Decision Model"
    }
    fn decision_providers(&self) -> &'static [zeron_proto::decision::DecisionProvider] {
        &zeron_proto::decision::DECISION_PROVIDERS
    }
    fn decision_needs_api_key(&self) -> bool {
        self.needs_key
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(zeron_proto::decision::DECISION_PROVIDERS
            .iter()
            .map(|provider| Model {
                kind: zeron_proto::ModelKind::Decision,
                default: provider.model == zeron_proto::decision::decision_default_model(),
                id: provider.model.into(),
                label: provider.model_label.into(),
                provider: None,
                description: None,
                reasoning_levels: vec![],
                options: vec![],
            })
            .collect())
    }
    async fn decide_for(
        &self,
        key: Option<&str>,
        model: Option<&str>,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        self.requests.lock().unwrap().push(json!({
            "key": key,
            "model": model,
            "input": input,
            "questions": questions,
        }));
        let mut answers = serde_json::Map::new();
        for (id, question) in questions.as_object().into_iter().flatten() {
            let kind = question["type"].as_str().unwrap_or_default();
            let answer = match kind {
                "choice" => {
                    let chosen = self.choice.clone().unwrap_or_else(|| {
                        question["criteria"]
                            .as_object()
                            .into_iter()
                            .flatten()
                            .map(|(name, _)| name)
                            .find(|name| name.as_str() == "feature")
                            .cloned()
                            .unwrap_or_else(|| "advance".into())
                    });
                    json!({ "type": "choice", "choice": chosen, "confidence": 0.91 })
                }
                "noul" => json!({ "type": "noul", "noul": 0.93, "confidence": 0.93 }),
                "score" => json!({ "type": "score", "score": 3.0, "confidence": 0.8 }),
                _ => continue,
            };
            answers.insert(id.clone(), answer);
        }
        Ok(serde_json::Value::Object(answers))
    }
    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Err(HarnessError::Protocol(
            "decision models cannot hold a conversation".into(),
        ))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_model_judges_triage_through_typed_questions() {
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: None,
        needs_key: false,
    }));
    let chat = rig.chat("ada").await;
    let refused = rig
        .rpc(
            methods::SET_BOT_BINDING,
            json!({
                "botId": "ada",
                "backend": { "harness": "gemini-decision", "model": "gemini-decision-2" },
            }),
        )
        .await
        .expect_err("a conversation cannot bind a decision model");
    assert!(
        refused.to_lowercase().contains("decision"),
        "conversation refusal names the kind: {refused}"
    );
    rig.rpc(
        methods::SET_DECISION_MODEL,
        json!({
            "model": { "harness": "gemini-decision", "model": "gemini-decision-2" },
        }),
    )
    .await
    .expect("the Decision Model setting accepts Gemini Decision 2");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({
            "action": "start",
            "criteria": ["the parser rejects an unknown stage", "cargo test passes"],
        }),
    )
    .await;
    let run = &started["run"];
    assert_eq!(run["stage"], "implement", "triage judged and advanced: {started}");
    let run_id = run["id"].as_str().expect("an id").to_string();
    let stored = rig.store().get(&run_id).expect("the run");
    let verdict = stored.verdicts.last().expect("the recorded verdict");
    assert_eq!(verdict.word(), "feature");
    assert_eq!(verdict.verdict.as_str(), "advance");
    assert_eq!(verdict.scores.len(), 2);
    assert_eq!(verdict.scores[0].pass, Some(true));
    assert_eq!(verdict.scores[0].score, Some(75));
    assert!(
        verdict.reason.contains("Google Gemini (gemini-decision-2)"),
        "the verdict names the provider and the model that judged: {}",
        verdict.reason
    );
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let question_kinds: Vec<&str> = requests[0]["questions"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|q| q["type"].as_str())
        .collect();
    for kind in ["choice", "noul", "score"] {
        assert!(question_kinds.contains(&kind), "missing {kind} question: {question_kinds:?}");
    }
    assert!(requests[0]["input"].as_str().unwrap().contains("the parser rejects an unknown stage"));
}


/// A stage's decision role carries a direct model binding too: the binding is
/// capability checked (a Decision Model row such as Jev is accepted, never
/// hardcoded to one Gemini slug), and the stage's thread judges through that
/// provider's model. Clearing the model returns the role to the layer below.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_roles_direct_model_binding_accepts_jev_and_judges_with_it() {
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: None,
        needs_key: false,
    }));
    let chat = rig.chat("ada").await;
    // The bundled `development` entry gate names `triage` as its decision role;
    // binding it directly to the second provider's model must be accepted.
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({
            "role": "triage",
            "bot": "ada",
            "model": { "harness": "gemini-decision", "model": "jev-latest" },
        }),
    )
    .await
    .expect("a decision role accepts a Jev binding");
    let listed = rig
        .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
        .await
        .expect("listRoleBindings");
    let triage = listed["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "triage")
        .cloned()
        .expect("triage is listed");
    assert_eq!(triage["decision"], json!(true), "{triage}");
    assert_eq!(triage["overrideModel"]["model"], "jev-latest", "{triage}");

    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the parser rejects an unknown stage"] }),
    )
    .await;
    let run = &started["run"];
    assert_eq!(run["stage"], "implement", "triage judged and advanced: {started}");
    let stored = rig.store().get(run["id"].as_str().unwrap()).unwrap();
    let verdict = stored.verdicts.last().expect("the recorded verdict");
    assert!(
        verdict.reason.contains("TypeSafe AI Jev (jev-latest)"),
        "the verdict names the provider and model that judged: {}",
        verdict.reason
    );
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0]["model"], json!("jev-latest"), "{requests:?}");

    // Clearing the role's model hands it back to the existing judgment chain,
    // while the other provider's row remains a valid decision-role binding.
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({ "role": "triage", "bot": "ada", "clearModel": true }),
    )
    .await
    .expect("clear the triage model");
    let cleared = rig
        .rpc(methods::LIST_ROLE_BINDINGS, json!({ "bot": "ada" }))
        .await
        .expect("listRoleBindings");
    let triage = cleared["roles"]
        .as_array()
        .expect("roles")
        .iter()
        .find(|row| row["role"] == "triage")
        .cloned()
        .expect("triage is listed");
    assert!(triage["overrideModel"].is_null(), "{triage}");
    rig.core.shutdown().await;
}

/// A stage that declares outcomes keeps its bare verdict routes: a Decision
/// Model can choose `loopBack` on a stage with an `on: loopBack` transition
/// even when it also declares named outcomes, and the existing verdict ledger
/// routes it normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_model_can_choose_bare_loopback_on_an_outcomes_gate() {
    const GATE_YAML: &str = "\
title: Gate
entry: gate
terminal: done
stages: [gate, done]
contracts:
  - stage: gate
    judged: true
    outcomes: [go, escalate]
  - stage: done
transitions:
  - from: gate
    on: outcome
    outcome: go
    to: done
  - from: gate
    on: loopBack
    to: done
";
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: Some("loopBack".into()),
        needs_key: false,
    }));
    let chat = rig.chat("ada").await;
    rig.write_template("ada", "gate", GATE_YAML, "# Gate\n");
    rig.rpc(
        methods::SET_DECISION_MODEL,
        json!({
            "model": { "harness": "gemini-decision", "model": "gemini-decision-2" },
        }),
    )
    .await
    .expect("set the common decision model");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "workflow": "gate", "criteria": ["the gate decides"] }),
    )
    .await;
    let run = &started["run"];
    assert_eq!(run["stage"], "done", "loopBack took the gate's loopBack route: {started}");
    let stored = rig.store().get(run["id"].as_str().unwrap()).unwrap();
    let verdict = stored.verdicts.last().expect("recorded verdict");
    assert_eq!(verdict.word(), "loopBack");
    assert_eq!(verdict.outcome, None);
    assert!(stored.attention.is_none(), "{:?}", stored.attention);
    let requests = requests.lock().unwrap().clone();
    let keys = requests[0]["questions"]["verdict"]["criteria"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    assert!(keys.iter().any(|key| key == "go"), "{keys:?}");
    assert!(keys.iter().any(|key| key == "escalate"), "{keys:?}");
    assert!(keys.iter().any(|key| key == "loopBack"), "{keys:?}");
}


/// One decision key of `provider` saved on this device, as Settings → Providers
/// saves it: the device's own `agent-accounts/gemini-decision/<slot>.json`, at
/// 0600, selected for its provider.
fn write_decision_key(rig: &Rig, account_key: &str, provider: &str, key: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    let digest = Sha256::digest(format!("gemini-decision:{account_key}").as_bytes());
    let slot: String = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .chars()
        .take(16)
        .collect();
    let dir = rig
        .root
        .join("agent-accounts")
        .join("gemini-decision");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{slot}.json"));
    let json = json!({
        "id": slot,
        "harness": "gemini-decision",
        "accountKey": account_key,
        "profile": { "email": "", "authKind": "api-key" },
        "credentials": { "type": "api_key", "key": key },
        "savedAt": 1_000,
        "createdAt": 1_000,
        "storeKey": provider,
    });
    std::fs::write(&file, json.to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    // Selected for its provider, the way a key added in Settings is.
    let active = rig.root.join("agent-accounts").join("decision-model-active.json");
    let mut map: BTreeMap<String, String> = std::fs::read_to_string(&active)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    map.insert(provider.to_string(), account_key.to_string());
    std::fs::write(&active, serde_json::to_vec(&map).unwrap()).unwrap();
    slot
}

/// `ListModels` for the Decision Model offers only providers whose API key this
/// device has saved: no key lists nothing, Gemini's key alone lists Gemini's
/// model (never Jev's), adding Jev's lists both, removing each key through the
/// Settings RPC drops that provider's model, and a legacy
/// `gemini-decision-active` selection keeps Gemini's model listed without
/// rewriting either selection file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decision_model_list_offers_only_providers_with_a_saved_key() {
    let rig = Rig::new();
    rig.core
        .registry
        .register(Arc::new(zeron_harness::decision::DecisionHarness::new()));
    let list = || async {
        rig.rpc(
            methods::LIST_MODELS,
            json!({ "harness": "gemini-decision" }),
        )
        .await
        .expect("ListModels")
    };
    let ids = |models: &Value| -> Vec<String> {
        models
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| model["id"].as_str().map(str::to_owned))
            .collect()
    };
    let models = list().await;
    assert!(
        ids(&models).is_empty(),
        "with no key saved, no decision model is offered: {models}"
    );
    let gemini = write_decision_key(
        &rig,
        "gemini:key:aaaaaaaaaaaaaaaa",
        "gemini",
        "AIza-gemini-0001",
    );
    let models = list().await;
    assert_eq!(ids(&models), ["gemini-decision-2"], "{models}");
    assert_eq!(models[0]["label"], "Gemini Decision 2");
    let jev = write_decision_key(
        &rig,
        "jev:key:bbbbbbbbbbbbbbbb",
        "jev",
        "apikey_jev_0002",
    );
    let models = list().await;
    assert_eq!(
        ids(&models),
        ["gemini-decision-2", "jev-latest"],
        "{models}"
    );
    // Removing Gemini's key through the settings RPC drops Gemini's row and
    // leaves Jev's.
    rig.rpc(
        methods::FORGET_AGENT_ACCOUNT,
        json!({ "harness": "gemini-decision", "accountId": gemini }),
    )
    .await
    .expect("forget Gemini's key");
    let models = list().await;
    assert_eq!(ids(&models), ["jev-latest"], "{models}");
    // Removing Jev's key leaves an empty list.
    rig.rpc(
        methods::FORGET_AGENT_ACCOUNT,
        json!({ "harness": "gemini-decision", "accountId": jev }),
    )
    .await
    .expect("forget Jev's key");
    let models = list().await;
    assert!(ids(&models).is_empty(), "no keys left: {models}");
    // The legacy single-selection file still keeps Gemini's model listed.
    write_decision_key(
        &rig,
        "gemini:key:cccccccccccccccc",
        "gemini",
        "AIza-gemini-0003",
    );
    let active = rig
        .root
        .join("agent-accounts")
        .join("decision-model-active.json");
    std::fs::remove_file(&active).expect("drop the JSON selection");
    let legacy = rig
        .root
        .join("agent-accounts")
        .join("gemini-decision-active");
    std::fs::write(&legacy, "gemini:key:cccccccccccccccc\n").unwrap();
    let models = list().await;
    assert_eq!(ids(&models), ["gemini-decision-2"], "{models}");
    assert!(legacy.exists(), "a read does not rewrite the legacy file");
    assert!(!active.exists(), "a read does not write the JSON selection");
}

/// A `jev-latest` binding decides with the Jev key and never Gemini's, and its
/// verdict names Jev — while a Gemini binding beside it keeps reading its own
/// (Decision Model spec, §7.2/§7.4). The key file is the device's own
/// `agent-accounts/` root, which the rig owns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_model_binding_reads_the_key_of_the_provider_it_names() {
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: None,
        needs_key: true,
    }));
    // Two decision keys on this device: one per provider.
    write_decision_key(&rig, "gemini:key:aaaaaaaaaaaaaaaa", "gemini", "AIza-gemini-0001");
    write_decision_key(&rig, "jev:key:bbbbbbbbbbbbbbbb", "jev", "apikey_jev_0002");
    let chat = rig.chat("ada").await;
    rig.rpc(
        methods::SET_DECISION_MODEL,
        json!({
            "model": { "harness": "gemini-decision", "model": "jev-latest" },
        }),
    )
    .await
    .expect("the Decision Model setting offers Jev");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the work is judged"] }),
    )
    .await;
    let run = &started["run"];
    assert_eq!(run["stage"], "implement", "judged and advanced: {started}");
    let stored = rig.store().get(run["id"].as_str().unwrap()).unwrap();
    let verdict = stored.verdicts.last().expect("the recorded verdict");
    assert!(
        verdict.reason.contains("TypeSafe AI Jev (jev-latest)"),
        "the verdict names Jev, never Gemini: {}",
        verdict.reason
    );
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "{requests:?}");
    // The binding's model travelled with the call, and so did the Jev key.
    assert_eq!(requests[0]["model"], "jev-latest");
    assert_eq!(requests[0]["key"], "apikey_jev_0002");
}

/// A Jev binding with no Jev key is refused before a review chat exists,
/// naming Jev and where to add the key — Gemini's key beside it is no
/// substitute, and no stray thread is left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_jev_binding_with_no_jev_key_is_refused_before_a_review_chat() {
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: None,
        needs_key: true,
    }));
    // Gemini's key alone: it decides for Gemini's models, not Jev's.
    write_decision_key(&rig, "gemini:key:aaaaaaaaaaaaaaaa", "gemini", "AIza-gemini-0001");
    let chat = rig.chat("ada").await;
    rig.rpc(
        methods::SET_DECISION_MODEL,
        json!({
            "model": { "harness": "gemini-decision", "model": "jev-latest" },
        }),
    )
    .await
    .expect("Jev is a model this device offers");
    let tools = rig.tools(&chat);
    let refused = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the work is judged"] }),
    )
    .await;
    let text = refused.to_string();
    assert!(
        text.contains("TypeSafe AI Jev"),
        "the refusal names the provider whose key is missing: {text}"
    );
    assert!(
        text.contains("Settings → Providers"),
        "the refusal says where to add it: {text}"
    );
    assert!(requests.lock().unwrap().is_empty(), "no API call was made");
    // No review thread was made for the refused judgment.
    let chats = rig.core.workspace.read_chats().expect("chats");
    let review: Vec<_> = chats
        .iter()
        .filter(|chat| chat.title.as_deref().is_some_and(|title| title.starts_with("Review ·")))
        .collect();
    assert!(review.is_empty(), "a missing key leaves no stray thread: {review:?}");
}


/// A saved binding that names no model keeps deciding with the catalog's
/// default — Gemini's model and Gemini's key — with no rewrite (Decision Model
/// spec, §7.3). The verdict names the provider and model that answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_binding_naming_no_model_decides_with_the_frozen_default() {
    let rig = Rig::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    rig.core.registry.register(Arc::new(DecisionRecorder {
        requests: requests.clone(),
        choice: None,
        needs_key: true,
    }));
    write_decision_key(&rig, "gemini:key:aaaaaaaaaaaaaaaa", "gemini", "AIza-gemini-0001");
    let chat = rig.chat("ada").await;
    rig.rpc(
        methods::SET_DECISION_MODEL,
        json!({
            "model": { "harness": "gemini-decision" },
        }),
    )
    .await
    .expect("the Decision Model setting accepts a nameless model");
    let tools = rig.tools(&chat);
    let started = call(
        &tools,
        "workflow_state",
        json!({ "action": "start", "criteria": ["the work is judged"] }),
    )
    .await;
    let run = &started["run"];
    assert_eq!(run["stage"], "implement", "judged and advanced: {started}");
    let stored = rig.store().get(run["id"].as_str().unwrap()).unwrap();
    let verdict = stored.verdicts.last().expect("the recorded verdict");
    assert!(
        verdict.reason.contains("Google Gemini (gemini-decision-2)"),
        "the verdict names the default provider and model: {}",
        verdict.reason
    );
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "{requests:?}");
    // No model was pinned, and the default provider's key was the one used.
    assert!(requests[0]["model"].is_null(), "{:?}", requests[0]);
    assert_eq!(requests[0]["key"], "AIza-gemini-0001");
}

/// A report's local image references reach the pull request body the engine
/// hands the forge, from the durable deliverable file rather than a summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publish_pr_body_carries_the_reports_local_image_references() {
    let rig = Rig::new();
    let chat = rig.chat("ada").await;
    let tools = rig.tools(&chat);
    let started = route_started(
        &rig,
        call(
            &tools,
            "workflow_state",
            json!({
                "action": "start",
                "criteria": ["the report images appear on the pull request"],
            }),
        )
        .await,
        "feature",
    )
    .await;
    assert_eq!(started["run"]["stage"], "implement");
    call(
        &tools,
        "workflow_artifact",
        json!({
            "name": "implementation-report",
            "summary": "the before/after evidence",
            "content": "Not applicable - no UI surface changed.\n\n![Before](shots/before.png)\n",
        }),
    )
    .await;
    let pull = rig
        .forge
        .requests()
        .into_iter()
        .find(|request| request.step == PublishStep::PullRequest)
        .expect("the pull request");
    assert!(pull.body.contains("### Report images"), "{}", pull.body);
    assert!(
        pull.body.contains("![Before](shots/before.png)"),
        "{}",
        pull.body
    );
}
