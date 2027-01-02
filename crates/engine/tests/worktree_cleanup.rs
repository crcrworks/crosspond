//! Automatic managed-worktree cleanup (issue #1038): reference-based eligibility,
//! clean/dirty semantics, orphan reclamation, archive + sweep entry points,
//! branch-preserving delete, and recreation from a retained branch.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;

use zeron_doc::{MessageRole, MessageStatus, SessionCommandPayload, SessionMessageEntry};
use zeron_engine::workflows::NewRun;
use zeron_engine::{EngineConfig, EngineCore, HarnessRegistry, InstanceLock};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::bot_thread::{BotThread, BotThreadStatus};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel,
    SteeringMode, WorktreeSettings,
};

struct AckHarness {
    cwds: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Harness for AckHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Ack"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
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
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.cwds.lock().unwrap().push(request.cwd.clone());
        let events: Vec<Result<AgentEvent, HarnessError>> = vec![
            Ok(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock-1".into(),
                tools: vec![],
                cwd: request.cwd.clone(),
                session_id: "sess-cleanup".into(),
                assistant_message_id: "a-1".into(),
            }),
            Ok(AgentEvent::TextDelta {
                text: format!("ack: {}", request.prompt),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("sess-cleanup".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {} failed: {}",
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn wait_for<F>(mut predicate: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

fn complete_assistant_count(core: &EngineCore, chat: &str) -> usize {
    let entries: Vec<SessionMessageEntry> = core
        .doc_host
        .open(chat)
        .ok()
        .and_then(|h| h.doc().read_entries().ok())
        .unwrap_or_default();
    entries
        .iter()
        .filter(|e| e.role == MessageRole::Assistant && e.status == Some(MessageStatus::Complete))
        .count()
}

struct Rig {
    core: EngineCore,
    repo: PathBuf,
    cwds: Arc<Mutex<Vec<String>>>,
}

async fn rig() -> (tempfile::TempDir, Rig) {
    let tmp = tempfile::tempdir().unwrap();
    let tmp_path = tmp.path().canonicalize().unwrap();
    let root = tmp_path.join("worktrees");
    let repo = tmp_path.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join(".gitignore"), "ignored.txt\nignored-dir/\n").unwrap();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);

    let cwds = Arc::new(Mutex::new(Vec::new()));
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(AckHarness { cwds: cwds.clone() }));
    let core = EngineCore::assemble(
        &tmp_path.join("data"),
        Arc::new(registry),
        HarnessId::Mock,
        None,
    )
    .expect("engine core assembles");
    core.repos
        .set_worktree_settings(WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(root.to_string_lossy().into_owned()),
        })
        .await
        .expect("custom worktree location");
    core.workspace
        .create_space(
            "space-1",
            core.workspace.device_id(),
            &repo.to_string_lossy(),
            None,
            true,
        )
        .unwrap();
    (tmp, Rig { core, repo, cwds })
}

fn add_chat(core: &EngineCore, id: &str, cwd: &str, branch: &str) {
    core.workspace
        .create_chat(id, Some("space-1"), None, None, Some(cwd.to_string()))
        .unwrap();
    core.workspace.set_chat_branch(id, branch).unwrap();
}

fn backdate(core: &EngineCore, chat: &str, days: i64) {
    let old = (chrono::Utc::now() - chrono::Duration::days(days)).timestamp_millis();
    core.workspace
        .set_chat_activity(chat, Some(old), Some(old))
        .unwrap();
}

async fn archive_via_rpc(core: &EngineCore, chat: &str) {
    let client = zeron_rpc::memory_client(core.rpc_service());
    client
        .call(
            zeron_rpc::methods::MUTATE,
            serde_json::json!({
                "op": "setChatArchived",
                "chatId": chat,
                "archived": true,
            }),
        )
        .await
        .expect("archive chat");
}

#[tokio::test(flavor = "multi_thread")]
async fn archived_chat_cleans_its_worktree_but_a_live_sibling_protects_a_shared_one() {
    let (_tmp, rig) = rig().await;
    let worktree = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    add_chat(&rig.core, "chat-a", &worktree.path, &worktree.branch);
    add_chat(&rig.core, "chat-b", &worktree.path, &worktree.branch);

    // Archiving one sharing chat must consult the live sibling and keep the tree.
    archive_via_rpc(&rig.core, "chat-a").await;
    assert!(
        Path::new(&worktree.path).exists(),
        "a live sibling still references the shared worktree"
    );

    archive_via_rpc(&rig.core, "chat-b").await;
    assert!(
        !Path::new(&worktree.path).exists(),
        "all referencing chats archived: the clean tree is removed"
    );
    assert!(
        rig.core
            .repos
            .branch_exists(&rig.repo, &worktree.branch)
            .await,
        "cleanup keeps the zeron branch as the record of work"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn orphan_and_idle_worktrees_are_reclaimed_while_busy_references_are_kept() {
    let (_tmp, rig) = rig().await;

    // Orphan: no referencing chat at all.
    let orphan = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    let report = rig.core.sweep_worktrees().await;
    assert!(
        report.removed.iter().any(|p| p == Path::new(&orphan.path)),
        "orphan worktree should be reclaimed: {report:?}"
    );
    assert!(!Path::new(&orphan.path).exists());
    assert!(
        rig.core
            .repos
            .branch_exists(&rig.repo, &orphan.branch)
            .await
    );

    // An old, non-archived chat is eligible after 7 idle days.
    let idle_wt = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    add_chat(&rig.core, "chat-idle", &idle_wt.path, &idle_wt.branch);
    backdate(&rig.core, "chat-idle", 8);
    let report = rig.core.sweep_worktrees().await;
    assert!(
        report.removed.iter().any(|p| p == Path::new(&idle_wt.path)),
        "idle active chat's worktree should be reclaimed: {report:?}"
    );
    assert!(!Path::new(&idle_wt.path).exists());
    assert!(
        rig.core
            .repos
            .branch_exists(&rig.repo, &idle_wt.branch)
            .await
    );

    // A recent active chat protects its worktree.
    let recent_wt = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    add_chat(&rig.core, "chat-recent", &recent_wt.path, &recent_wt.branch);
    let report = rig.core.sweep_worktrees().await;
    assert!(
        report.kept.iter().any(|p| p == Path::new(&recent_wt.path)),
        "recent active chat protects its worktree: {report:?}"
    );
    assert!(Path::new(&recent_wt.path).exists());

    // An old chat with an open bot thread is still busy and protected.
    let now = chrono::Utc::now();
    rig.core.doc_host.bot_threads().unwrap().insert(BotThread {
        thread_id: "thread-1".into(),
        bot_id: "bot-1".into(),
        parent_chat_id: "parent-chat".into(),
        parent_turn_id: "turn-1".into(),
        chip_chat_id: None,
        chip_turn_id: None,
        child_chat_id: "chat-recent".into(),
        device_id: rig.core.device_id.clone(),
        title: "running".into(),
        brief: "keep working".into(),
        harness: HarnessId::Mock,
        model: None,
        reasoning: None,
        workspace: None,
        subbot_id: None,
        status: BotThreadStatus::Running,
        message_id: "m-1".into(),
        continued: false,
        spawn_id: None,
        sent_at: None,
        created_at: now,
        updated_at: now,
        settled_at: None,
        result_turn_id: None,
        mention_id: None,
    });
    backdate(&rig.core, "chat-recent", 8);
    let report = rig.core.sweep_worktrees().await;
    assert!(
        report.kept.iter().any(|p| p == Path::new(&recent_wt.path)),
        "an open bot thread protects its chat's worktree: {report:?}"
    );
    assert!(Path::new(&recent_wt.path).exists());

    // An old chat with an unfinished workflow run is protected too.
    let workflow_wt = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    add_chat(
        &rig.core,
        "chat-workflow",
        &workflow_wt.path,
        &workflow_wt.branch,
    );
    backdate(&rig.core, "chat-workflow", 8);
    rig.core
        .doc_host
        .workflows()
        .unwrap()
        .start(
            NewRun {
                task_id: "task-open".into(),
                chat_id: Some("chat-workflow".into()),
                cwd: Some(workflow_wt.path.clone()),
                workflow: "development".into(),
                path: None,
                start: None,
                template: None,
                criteria: vec!["finish".into()],
                note: None,
            },
            now,
        )
        .unwrap();
    let report = rig.core.sweep_worktrees().await;
    assert!(
        report
            .kept
            .iter()
            .any(|p| p == Path::new(&workflow_wt.path)),
        "an unfinished workflow run protects its checkout: {report:?}"
    );
    assert!(Path::new(&workflow_wt.path).exists());
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dirty_worktree_keeps_uncommitted_work_and_only_removes_gitignored_files() {
    let (_tmp, rig) = rig().await;
    let worktree = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    let wt = Path::new(&worktree.path);
    add_chat(&rig.core, "chat-dirty", &worktree.path, &worktree.branch);

    // Dirty state: a tracked modification and a non-ignored untracked file,
    // alongside gitignored build artifacts.
    std::fs::write(wt.join("README.md"), "uncommitted edit\n").unwrap();
    std::fs::write(wt.join("new-source.txt"), "keep me\n").unwrap();
    std::fs::write(wt.join("ignored.txt"), "drop me\n").unwrap();
    std::fs::create_dir_all(wt.join("ignored-dir/deep")).unwrap();
    std::fs::write(wt.join("ignored-dir/deep/artifact.bin"), "drop me too\n").unwrap();

    archive_via_rpc(&rig.core, "chat-dirty").await;
    assert!(wt.exists(), "dirty worktree stays");
    assert_eq!(
        std::fs::read_to_string(wt.join("README.md")).unwrap(),
        "uncommitted edit\n",
        "uncommitted tracked change survives"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("new-source.txt")).unwrap(),
        "keep me\n",
        "non-ignored untracked file survives"
    );
    assert!(!wt.join("ignored.txt").exists(), "ignored file removed");
    assert!(
        !wt.join("ignored-dir").exists(),
        "ignored directory removed by git clean -fdX"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_directories_are_pruned_and_resumed_chat_recreates_from_retained_branch() {
    let (_tmp, rig) = rig().await;
    let worktree = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    let wt = Path::new(&worktree.path);
    add_chat(&rig.core, "chat-resume", &worktree.path, &worktree.branch);

    // Give the branch a commit the restored tree must carry.
    std::fs::write(wt.join("feature.txt"), "work on the branch\n").unwrap();
    git(wt, &["add", "feature.txt"]);
    git(wt, &["commit", "-m", "feature"]);

    // Archive removes the clean tree, retaining the branch.
    archive_via_rpc(&rig.core, "chat-resume").await;
    assert!(!wt.exists());
    assert!(
        rig.core
            .repos
            .branch_exists(&rig.repo, &worktree.branch)
            .await
    );

    // A vanished directory's stale registration is pruned by the sweep.
    let vanished = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    std::fs::remove_dir_all(&vanished.path).unwrap();
    rig.core.sweep_worktrees().await;
    let listed = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&rig.repo)
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&listed.stdout).contains(&vanished.path),
        "prune removed the vanished worktree's metadata"
    );

    // Unarchive and run the chat: the drain restores the same path from the
    // branch it kept, and the harness runs there with the branch's commit.
    rig.core
        .workspace
        .set_chat_archived("chat-resume", false)
        .unwrap();
    let row = rig
        .core
        .workspace
        .chat("chat-resume")
        .unwrap()
        .expect("chat row");
    assert_eq!(row.cwd.as_deref(), Some(worktree.path.as_str()));
    let request = RunRequest {
        reply_to: None,
        mcp: None,
        prompt: "continue".into(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: row.cwd.unwrap(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: Default::default(),
        plan: false,
        code_mode: false,
        zeron_mcp_only: false,
        attachments: Vec::new(),
        worktree: None,
        resume: None,
        env: Default::default(),
        extra_mcp: Vec::new(),
    };
    rig.core
        .doc_host
        .queue_command(
            "chat-resume",
            SessionCommandPayload::Run {
                request,
                message_id: "msg-resume".into(),
            },
        )
        .unwrap();
    wait_for(
        || complete_assistant_count(&rig.core, "chat-resume") == 1,
        "resumed turn",
    )
    .await;
    assert!(wt.exists(), "worktree recreated at its recorded path");
    assert_eq!(
        std::fs::read_to_string(wt.join("feature.txt")).unwrap(),
        "work on the branch\n",
        "recreated from the retained zeron branch, not a fresh base"
    );
    assert_eq!(
        rig.core.repos.current_branch(wt).await.unwrap(),
        worktree.branch,
        "the original branch is checked out again"
    );
    assert_eq!(
        rig.cwds.lock().unwrap().last().map(String::as_str),
        Some(worktree.path.as_str()),
        "the resumed run executed in the restored worktree"
    );

    // Queued sends dispatch through SessionsEngine directly (no command
    // drain): the same restore must happen there too.
    archive_via_rpc(&rig.core, "chat-resume").await;
    assert!(!wt.exists());
    rig.core
        .workspace
        .set_chat_archived("chat-resume", false)
        .unwrap();
    rig.core
        .doc_host
        .queue_message("chat-resume", "queued continue", Vec::new())
        .unwrap();
    wait_for(
        || complete_assistant_count(&rig.core, "chat-resume") == 2,
        "queued resumed turn",
    )
    .await;
    assert!(wt.exists(), "queued send recreated the removed worktree");
    assert_eq!(
        rig.cwds.lock().unwrap().last().map(String::as_str),
        Some(worktree.path.as_str()),
        "the queued resumed run executed in the restored worktree"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_worktree_rpc_keeps_the_branch_by_default_and_deletes_only_when_asked() {
    let (_tmp, rig) = rig().await;
    let first = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    let client = zeron_rpc::memory_client(rig.core.rpc_service());
    client
        .call(
            zeron_rpc::methods::DELETE_WORKTREE,
            serde_json::json!({
                "repoPath": rig.repo.to_string_lossy(),
                "worktreePath": first.path,
            }),
        )
        .await
        .expect("delete worktree");
    assert!(!Path::new(&first.path).exists());
    assert!(
        rig.core.repos.branch_exists(&rig.repo, &first.branch).await,
        "default DELETE_WORKTREE preserves the branch"
    );

    let second = rig
        .core
        .repos
        .create_worktree(&rig.repo, "main")
        .await
        .unwrap();
    client
        .call(
            zeron_rpc::methods::DELETE_WORKTREE,
            serde_json::json!({
                "repoPath": rig.repo.to_string_lossy(),
                "worktreePath": second.path,
                "deleteBranch": true,
            }),
        )
        .await
        .expect("delete worktree and branch");
    assert!(!Path::new(&second.path).exists());
    assert!(
        !rig.core
            .repos
            .branch_exists(&rig.repo, &second.branch)
            .await,
        "an explicit opt-in deletes the zeron branch"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn desktop_deferred_startup_wires_the_background_worktree_sweep() {
    let tmp = tempfile::tempdir().unwrap();
    let tmp_path = tmp.path().canonicalize().unwrap();
    let data = tmp_path.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = tmp_path.join("worktrees");
    let repo = tmp_path.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-m", "init"]);

    // A managed orphan worktree at the custom root the engine's preferences
    // name; no chat references it.
    let orphan = root.join("repo").join("orphan");
    std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "zeron/orphan",
            &orphan.to_string_lossy(),
            "main",
        ],
    );
    std::fs::write(
        data.join("worktree-settings.json"),
        serde_json::json!({
            "useCustomDirectory": true,
            "customDirectory": root.to_string_lossy(),
        })
        .to_string(),
    )
    .unwrap();

    let config = EngineConfig {
        data_dir: data.clone(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct: None,
        direct_host: None,
        direct_hosts_file: None,
    };
    let lock = InstanceLock::acquire(&data).expect("instance lock");
    let mut engine = zeron_engine::deferred::DeferredEngine::prepare(&config)
        .await
        .expect("deferred engine prepares");
    let run_tokens = zeron_rpc::ipc_auth::RunTokens::new();
    let boot = engine.spawn_boot(config, lock, None, run_tokens, |_| {});
    let mut state = engine.state();
    zeron_engine::deferred::wait(&mut state)
        .await
        .expect("deferred engine assembles");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while orphan.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "desktop deferred startup never ran the background worktree sweep"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        git_branch_exists(&repo, "zeron/orphan"),
        "sweep removes the tree but keeps its branch"
    );
    boot.abort();
    engine.refresh_task.abort();
    if let Some(runtime) = engine.runtime.lock().await.take() {
        runtime.shutdown().await;
    }
}

fn git_branch_exists(repo: &Path, branch: &str) -> bool {
    Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}
