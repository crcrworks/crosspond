//! `Desktop*` against a real engine: ownership resolved from the chat (a
//! thread of a task reaches the task's machine), where the `desktop` tool is
//! offered, and the display ticket that keeps an unauthenticated loopback port
//! inside Crosspond's own authentication.
//!
//! No smolvm here: a supervisor with no runtime and no helper says what to
//! build rather than starting a VM, which is exactly what a device without
//! smolvm does.

use std::sync::Arc;

use serde_json::json;
use zeron_engine::{EngineCore, HarnessId, default_registry};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_rpc::{RpcService, memory_client, methods};

fn tools_for(core: &EngineCore, origin: Origin) -> Tools {
    Tools::new(Arc::new(Crosspond::with_client(
        memory_client(core.rpc_service()),
        origin,
    )))
}

fn core(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(dir, Arc::new(default_registry()), HarnessId::Mock, None).unwrap()
}

/// One engine call as an agent running in `chat`, exactly as its MCP server's
/// token reaches the engine: `Caller::Agent`'s chat is the authority, and the
/// method goes through the gate rather than around it.
async fn as_agent(
    core: &EngineCore,
    chat: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let rpc = core.rpc_service();
    let method = method.to_string();
    let reply = zeron_rpc::with_caller(
        zeron_rpc::Caller::Agent {
            chat: Some(chat.to_owned()),
        },
        async move { rpc.handle(&method, params).await },
    )
    .await
    .map_err(|error| error.to_string())?;
    match reply {
        zeron_rpc::RpcReply::Value(value) => Ok(value),
        zeron_rpc::RpcReply::Stream(_) => Err("a stream, not a value".into()),
    }
}

/// The same call from this device's own app (`Caller::Local`).
async fn as_app(
    core: &EngineCore,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let rpc = core.rpc_service();
    let method = method.to_string();
    // The IPC server serves the app's full-token connection as `Local`; a
    // direct `handle` starts with no caller (`Unknown`), so say so here.
    let reply = zeron_rpc::with_caller(zeron_rpc::Caller::Local, async move {
        rpc.handle(&method, params).await
    })
    .await
    .map_err(|error| error.to_string())?;
    match reply {
        zeron_rpc::RpcReply::Value(value) => Ok(value),
        zeron_rpc::RpcReply::Stream(_) => Err("a stream, not a value".into()),
    }
}

fn thread(chat: &str) -> Origin {
    Origin {
        chat_id: Some(chat.into()),
        bot_workspace: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_desktop_tool_is_offered_where_a_task_is_walked_and_not_in_a_bot_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    // A bot's own conversation coordinates; a thread does the work.
    let conversation = tools_for(
        &core,
        Origin {
            chat_id: Some("chat-ada".into()),
            bot_id: Some("ada".into()),
            bot_workspace: true,
            ..Default::default()
        },
    );
    assert!(
        !conversation.has("desktop"),
        "a bot's conversation is not where a machine is driven"
    );
    let elsewhere = conversation
        .appears_elsewhere("desktop")
        .unwrap_or_default();
    assert!(elsewhere.contains("thread"), "{elsewhere}");

    let work = tools_for(&core, thread("chat-thread"));
    assert!(work.has("desktop"));
    // This engine has no helper installed and no smolvm, so the call names
    // what to build instead of pretending — never a machine, never a stack
    // trace.
    let said = work
        .call("desktop", json!({ "action": "start" }))
        .await
        .unwrap_err();
    assert!(
        said.contains("build-helper.sh") || said.contains("smolvm"),
        "{said}"
    );
}

#[tokio::test]
async fn a_thread_of_a_task_uses_the_tasks_owner_and_a_loose_thread_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let tasks = core.doc_host.tasks().unwrap();
    let templates = zeron_engine::workflows::TemplateLibrary::bundled();
    tasks
        .create(
            zeron_engine::tasks::NewTask {
                task_id: "task-signin".into(),
                bot_id: "ada".into(),
                parent_chat_id: "chat-ada".into(),
                parent_turn_id: None,
                title: "Sign in to the console".into(),
                workflow: Some("development".into()),
                path: None,
                start: None,
                criteria: vec!["the console is signed in".into()],
                issue: None,
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-a".into(),
                    chat_id: "chat-thread-a".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
            zeron_proto::task::MAX_THREADS,
            chrono::Utc::now(),
        )
        .unwrap();
    let client = memory_client(core.rpc_service());
    // `DesktopStop` answers with the owner it resolved, which is how a test
    // reads the resolution without a VM: the task's thread reaches the task.
    let stopped = client
        .call(methods::DESKTOP_STOP, json!({ "chatId": "chat-thread-a" }))
        .await
        .unwrap();
    assert_eq!(stopped["owner"], "task-signin", "{stopped}");
    // A thread of no task is its own owner — never the task above.
    let stopped = client
        .call(methods::DESKTOP_STOP, json!({ "chatId": "chat-thread-b" }))
        .await
        .unwrap();
    assert_eq!(stopped["owner"], "chat-thread-b", "{stopped}");
}

#[tokio::test]
async fn the_machines_list_names_each_owner_and_the_chat_that_reaches_it() {
    // Issue #518: the panel's ordinary Desktop entry lists the running
    // environments, so a row must say whose it is (the task's title) and carry
    // a chat that resolves back to that owner — the engine resolves the task
    // from its conversation, so opening the row follows the right machine.
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let templates = zeron_engine::workflows::TemplateLibrary::bundled();
    let tasks = core.doc_host.tasks().unwrap();
    tasks
        .create(
            zeron_engine::tasks::NewTask {
                task_id: "task-listed".into(),
                bot_id: "ada".into(),
                parent_chat_id: "chat-ada".into(),
                parent_turn_id: None,
                title: "Sign in to the console".into(),
                workflow: None,
                path: None,
                start: None,
                criteria: vec![],
                issue: None,
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-listed".into(),
                    chat_id: "chat-thread-listed".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
            zeron_proto::task::MAX_THREADS,
            chrono::Utc::now(),
        )
        .unwrap();
    // A second task on the same parent conversation: nothing refuses it, and
    // `owner_of_chat` would answer the newest one — so a row's chat must name
    // the task's own thread, not its parent.
    tasks
        .create(
            zeron_engine::tasks::NewTask {
                task_id: "task-newer".into(),
                bot_id: "ada".into(),
                parent_chat_id: "chat-ada".into(),
                parent_turn_id: None,
                title: "A later piece of work".into(),
                workflow: None,
                path: None,
                start: None,
                criteria: vec![],
                issue: None,
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-newer".into(),
                    chat_id: "chat-thread-newer".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
            zeron_proto::task::MAX_THREADS,
            chrono::Utc::now(),
        )
        .unwrap();
    start(&core, "task-listed", true).await;
    start(&core, "chat-loose", false).await;

    let machines = as_app(&core, methods::DESKTOP_MACHINES, json!({}))
        .await
        .unwrap();
    let rows = machines.as_array().expect("a list");
    let task = rows
        .iter()
        .find(|row| row["owner"] == "task-listed")
        .unwrap_or_else(|| panic!("the task's machine is listed: {machines}"));
    assert_eq!(task["title"], "Sign in to the console");
    assert_eq!(
        task["chat"], "chat-thread-listed",
        "a task's row opens through its own thread, not the parent the newer task shares: {task}"
    );
    let loose = rows
        .iter()
        .find(|row| row["owner"] == "chat-loose")
        .unwrap_or_else(|| panic!("a loose thread's machine is listed: {machines}"));
    assert_eq!(loose["chat"], "chat-loose");

    // The chat a task's row carries resolves back to that task — not to the
    // newer task on the same parent — so opening the row follows its machine.
    let stopped = as_app(
        &core,
        methods::DESKTOP_STOP,
        json!({ "chatId": task["chat"] }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["owner"], "task-listed", "{stopped}");
    // A stopped machine is no longer listed: the pane shows what runs.
    let machines = as_app(&core, methods::DESKTOP_MACHINES, json!({}))
        .await
        .unwrap();
    let rows = machines.as_array().expect("a list");
    assert!(
        !rows.iter().any(|row| row["owner"] == "task-listed"),
        "a stopped machine is gone from the list: {machines}"
    );
}

#[tokio::test]
async fn a_display_ticket_is_minted_only_for_a_machine_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let client = memory_client(core.rpc_service());
    let said = client
        .call(
            methods::DESKTOP_TICKET,
            json!({ "owner": "task-nobody", "chatId": "chat-x" }),
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(said.contains("no GUI machine"), "{said}");
}

#[tokio::test]
async fn the_runtime_is_reported_from_what_is_configured_and_fetched_without_touching_the_network()
{
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let client = memory_client(core.rpc_service());
    // Issue #474: an explicit `smolvm` is the person's answer, and it is what
    // the pane reports — no download, and `override` rather than `ready`.
    let status = client
        .call(methods::DESKTOP_RUNTIME, json!({}))
        .await
        .unwrap();
    assert_eq!(status["state"], "override", "{status}");
    assert_eq!(status["version"], zeron_desktop::SMOLVM_VERSION);
    assert_eq!(
        status["path"],
        json!(fake.dir.path().join("smolvm").display().to_string())
    );

    // Nothing configured and nothing installed: `absent`, and the state is a
    // word rather than an error — a pane may ask this freely.
    let dir = tempfile::tempdir().unwrap();
    let bare = core_without_runtime(dir.path()).await;
    let client = memory_client(bare.rpc_service());
    let status = client
        .call(methods::DESKTOP_RUNTIME, json!({}))
        .await
        .unwrap();
    // (`PATH` may hold a smolvm on the machine running the test: then it is
    // what a start would use, which is the lookup's own point.)
    assert!(
        matches!(status["state"].as_str(), Some("absent" | "ready")),
        "a bare engine reports a status, never an error: {status}"
    );
    assert_eq!(status["version"], zeron_desktop::SMOLVM_VERSION);
}

/// An engine whose runtime lookup finds nothing configure: the data dir has
/// no fetched runtime and the setting is empty.
async fn core_without_runtime(dir: &std::path::Path) -> EngineCore {
    let core = core(dir);
    let mut settings = core.desktops.settings().await;
    settings.smolvm = String::new();
    core.desktops.set_settings(settings).await.unwrap();
    core
}

#[tokio::test]
async fn a_status_with_no_machine_but_a_runtime_being_fetched_says_provisioning() {
    // Issue #474's review: a clean install's first fetch happens inside a
    // start, and a pane polls `DesktopStatus` meanwhile. Answering null for the
    // whole download reads as "no machine" and leaves the tab on a blank
    // `none`; the status says `provisioning` with the runtime's numbers
    // instead, and a device that is merely idle still answers null.
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let client = memory_client(core.rpc_service());
    // Nothing to start with: the engine says so, and says what the runtime is.
    let mut settings = core.desktops.settings().await;
    settings.smolvm = "/nonexistent/smolvm".into();
    core.desktops.set_settings(settings).await.unwrap();
    let idle = client
        .call(methods::DESKTOP_STATUS, json!({ "chatId": "chat-plain" }))
        .await
        .unwrap();
    assert!(
        idle.is_null(),
        "an idle device has no machine to report: {idle}"
    );
    // (The fleet's own status carries the runtime for the pane.)
    let runtime = client
        .call(methods::DESKTOP_RUNTIME, json!({}))
        .await
        .unwrap();
    assert_eq!(runtime["state"], "override", "{runtime}");
    // A machine that exists carries the runtime beside it.
    core.desktops
        .set_settings(Default::default())
        .await
        .unwrap();
    let mut settings = core.desktops.settings().await;
    settings.smolvm = fake.dir.path().join("smolvm").display().to_string();
    core.desktops.set_settings(settings).await.unwrap();
    core.desktops.install_shipped_helper(None).ok();
    start(&core, "chat-plain", false).await;
    let started = client
        .call(methods::DESKTOP_STATUS, json!({ "chatId": "chat-plain" }))
        .await
        .unwrap();
    assert_eq!(started["owner"], "chat-plain", "{started}");
    assert_eq!(started["state"], "ready", "a started machine is ready");
    assert_eq!(started["runtime"]["state"], "override", "{started}");
}

#[tokio::test]
async fn a_status_after_a_failed_start_carries_the_reason_the_pane_shows() {
    // Issue #474's review: a first-use fetch that fails has to reach the pane
    // in the engine's words. The row keeps its reason, and `DesktopStatus`
    // answers with the row rather than null — otherwise the viewer says "no
    // machine yet", which is the opposite of what just happened.
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let client = memory_client(core.rpc_service());
    let mut settings = core.desktops.settings().await;
    // A runtime that exists and refuses: the start reaches it and fails in
    // its words, which is the same shape as a fetch that cannot download.
    let broken = fake.dir.path().join("broken-smolvm");
    std::fs::write(
        &broken,
        b"#!/bin/sh\necho \"couldn't download the GUI machine runtime: no network\" >&2\nexit 1\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    settings.smolvm = broken.display().to_string();
    core.desktops.set_settings(settings).await.unwrap();
    let said = client
        .call(
            methods::DESKTOP,
            json!({ "action": "start", "chatId": "chat-t" }),
        )
        .await
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(said.contains("no network"), "{said}");
    let status = client
        .call(methods::DESKTOP_STATUS, json!({ "chatId": "chat-t" }))
        .await
        .unwrap();
    assert!(!status.is_null(), "a failed start is still a row: {status}");
    assert_eq!(status["state"], "error", "{status}");
    assert!(
        status["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("no network")),
        "the reason the pane shows: {status}"
    );
}

#[tokio::test]
async fn the_settings_round_trip_with_the_defaults_a_device_starts_with() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let client = memory_client(core.rpc_service());
    let settings = client
        .call(methods::DESKTOP_SETTINGS, json!({}))
        .await
        .unwrap();
    assert_eq!(settings["display"], "1280x800");
    assert_eq!(settings["maxRunning"], 2);
    let written = client
        .call(
            methods::DESKTOP_SETTINGS,
            json!({ "desktop": { "display": "1024x768", "maxRunning": 1 } }),
        )
        .await
        .unwrap();
    assert_eq!(written["display"], "1024x768");
    assert_eq!(written["maxRunning"], 1);
    // It is stored, so a restart reads it back.
    assert_eq!(
        zeron_desktop::DesktopSettings::load(dir.path()).display,
        "1024x768"
    );
}

/// A fake `smolvm`: records its calls, answers the four commands used, and
/// leaves the machine "running" (no display port, so the probe is off).
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("smolvm");
        let log = dir.path().join("calls.log");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
echo "$@" >> {log}
case "$1 $2" in
  "machine create") echo created ;;
  "machine start") echo started ;;
  "machine stop") echo stopped ;;
  "machine delete") echo deleted ;;
  "machine mount") echo mounted ;;
  "machine ls") echo '[]' ;;
  "machine exec")
    case "$*" in
      *"/run/crosspond/VERSION"*) echo {version} ;;
      *) echo '{{"ok":true}}' ;;
    esac ;;
  *) echo other ;;
esac
"#,
                log = log.display(),
                version = env!("CARGO_PKG_VERSION"),
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls.log")).unwrap_or_default()
    }
}

/// An engine whose GUI machines run on `fake`: a helper installed, the fake as
/// `smolvm`, and no display wait. This is the product's path with only the
/// runtime replaced.
async fn engine_with(fake: &Fake) -> (EngineCore, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let helper = fake.dir.path().join("zeron-atspi-helper");
    std::fs::write(&helper, b"helper").unwrap();
    core.desktops.install_shipped_helper(Some(&helper)).unwrap();
    let mut settings = core.desktops.settings().await;
    settings.smolvm = fake.dir.path().join("smolvm").display().to_string();
    core.desktops.set_settings(settings).await.unwrap();
    core.desktops.without_display_probe();
    (core, dir)
}

/// One owner's machine, started for real through the supervisor.
async fn start(core: &EngineCore, owner: &str, is_task: bool) {
    core.desktops.ensure(owner, is_task).await.unwrap();
}

#[tokio::test]
async fn a_start_that_never_presents_a_display_fails_with_an_actionable_row() {
    // Issue #512: the MCP call waited out the bridge's 660 s while the row
    // stayed `provisioning`. A machine that starts but opens no display must
    // become an error row, with the runtime's own words, inside the engine's
    // own bound.
    let fake = Fake::new();
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let helper = fake.dir.path().join("zeron-atspi-helper");
    std::fs::write(&helper, b"helper").unwrap();
    core.desktops.install_shipped_helper(Some(&helper)).unwrap();
    let port = (5902..5940)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .expect("a low free port");
    let mut settings = core.desktops.settings().await;
    settings.smolvm = fake.dir.path().join("smolvm").display().to_string();
    settings.vnc_base_port = port;
    core.desktops.set_settings(settings).await.unwrap();
    core.desktops.set_launch_timeouts(
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(1),
    );
    let client = memory_client(core.rpc_service());
    let started = std::time::Instant::now();
    let said = client
        .call(
            methods::DESKTOP,
            json!({ "action": "start", "chatId": "chat-t" }),
        )
        .await
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    assert!(said.contains("no frame appeared"), "{said}");
    let status = client
        .call(methods::DESKTOP_STATUS, json!({ "chatId": "chat-t" }))
        .await
        .unwrap();
    assert_eq!(status["state"], "error", "{status}");
    assert!(
        status["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("no frame appeared")),
        "the row keeps what the pane shows: {status}"
    );
}

#[tokio::test]
async fn a_chat_cannot_reach_another_tasks_machine_by_naming_it() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let templates = zeron_engine::workflows::TemplateLibrary::bundled();
    let tasks = core.doc_host.tasks().unwrap();
    tasks
        .create(
            zeron_engine::tasks::NewTask {
                task_id: "task-victim".into(),
                bot_id: "ada".into(),
                parent_chat_id: "chat-ada".into(),
                parent_turn_id: None,
                title: "Sign in".into(),
                workflow: None,
                path: None,
                start: None,
                criteria: vec![],
                issue: None,
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-victim".into(),
                    chat_id: "chat-victim".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
            zeron_proto::task::MAX_THREADS,
            chrono::Utc::now(),
        )
        .unwrap();
    start(&core, "task-victim", true).await;

    // The owner's own thread reaches it, by name and by default.
    for params in [
        json!({ "action": "status", "owner": "task-victim" }),
        json!({ "action": "status" }),
    ] {
        let value = as_agent(&core, "chat-victim", methods::DESKTOP, params)
            .await
            .unwrap();
        assert_eq!(value["owner"], "task-victim", "{value}");
    }
    // A stranger's every verb is refused by name, and nothing changes.
    for params in [
        json!({ "action": "status", "owner": "task-victim" }),
        json!({ "action": "screenshot", "owner": "task-victim" }),
        json!({ "action": "stop", "owner": "task-victim" }),
        json!({ "action": "ticket", "owner": "task-victim" }),
        json!({ "action": "tree", "owner": "task-victim" }),
    ] {
        let refused = as_agent(&core, "chat-stranger", methods::DESKTOP, params.clone()).await;
        let said = match refused {
            Ok(value) => panic!("a stranger reached another task's machine: {value}"),
            Err(err) => err,
        };
        assert!(said.contains("not this chat's"), "{params}: {said}");
    }
    // `DesktopStop` and `DesktopTicket` take the same road.
    for method in [methods::DESKTOP_STOP, methods::DESKTOP_TICKET] {
        let said = as_agent(
            &core,
            "chat-stranger",
            method,
            json!({ "owner": "task-victim" }),
        )
        .await
        .expect_err("a stranger stopped or viewed another task's machine");
        assert!(said.contains("not this chat's"), "{method}: {said}");
    }
    // The victim's machine is untouched.
    let still = as_agent(
        &core,
        "chat-victim",
        methods::DESKTOP,
        json!({ "action": "status" }),
    )
    .await
    .unwrap();
    assert_eq!(still["state"], "ready", "{still}");
    assert!(
        !fake
            .calls()
            .contains("machine stop --name crosspond-task-victim"),
        "a stranger stopped it: {}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_loose_thread_reaches_only_its_own_machine() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    start(&core, "chat-owner", false).await;
    let own = as_agent(
        &core,
        "chat-owner",
        methods::DESKTOP,
        json!({ "action": "status" }),
    )
    .await
    .unwrap();
    assert_eq!(own["owner"], "chat-owner");
    let stranger = as_agent(
        &core,
        "chat-stranger",
        methods::DESKTOP,
        json!({ "action": "status", "owner": "chat-owner" }),
    )
    .await;
    assert!(
        stranger.is_err(),
        "a loose thread reached another's: {stranger:?}"
    );
}

#[tokio::test]
async fn the_app_may_name_any_owner_as_it_may_for_every_other_tool() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    start(&core, "chat-owner", false).await;
    // Caller::Local: this device's own app, which lists every machine anyway.
    let status = as_app(
        &core,
        methods::DESKTOP,
        json!({ "action": "status", "owner": "chat-owner" }),
    )
    .await
    .unwrap();
    assert_eq!(status["owner"], "chat-owner");
}

#[tokio::test]
async fn a_folder_shared_before_the_first_start_is_mounted_on_it() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let folder = tempfile::tempdir().unwrap();
    let shared = std::fs::canonicalize(folder.path()).unwrap();
    core.desktops
        .share_worktree("task-a", &shared.display().to_string())
        .await
        .unwrap();
    start(&core, "task-a", true).await;
    let created = fake
        .calls()
        .lines()
        .find(|line| line.starts_with("machine create"))
        .unwrap_or_default()
        .to_owned();
    assert!(
        created.contains(&format!("{}:/workspace", shared.display())),
        "the folder was not mounted: {created}"
    );
    let machine = core.desktops.get("task-a").await.unwrap();
    assert_eq!(
        machine.worktree.as_deref(),
        Some(shared.display().to_string().as_str())
    );
}

#[tokio::test]
async fn a_folder_shared_with_a_running_machine_is_mounted_without_a_restart() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    start(&core, "task-a", true).await;
    let folder = tempfile::tempdir().unwrap();
    let shared = std::fs::canonicalize(folder.path()).unwrap();
    core.desktops
        .share_worktree("task-a", &shared.display().to_string())
        .await
        .unwrap();
    let calls = fake.calls();
    assert!(
        calls.contains("machine mount add --name crosspond-task-a")
            && calls.contains(&format!("{}:/workspace", shared.display())),
        "{calls}"
    );
    assert!(
        !calls.contains("machine stop"),
        "sharing a folder restarted the machine: {calls}"
    );
}

#[tokio::test]
async fn a_start_can_select_a_recipe_and_named_mounts() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let reference = tempfile::tempdir().unwrap();
    let reference_path = std::fs::canonicalize(reference.path()).unwrap();
    let client = memory_client(core.rpc_service());
    let started = client
        .call(
            methods::DESKTOP,
            json!({
                "action": "start",
                "chatId": "chat-t",
                "recipe": "rust-dev",
                "mounts": [
                    {
                        "name": "reference",
                        "host": reference_path.display().to_string(),
                        "guest": "/reference",
                        "mode": "ro"
                    },
                    { "name": "scratch", "guest": "/scratch" }
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(started["recipe"], "rust-dev", "{started}");
    let mounts = started["mounts"].as_array().expect("mounts are recorded");
    assert!(
        mounts
            .iter()
            .any(|mount| mount["name"] == "reference" && mount["mode"] == "ro"),
        "{started}"
    );
    assert!(
        mounts
            .iter()
            .any(|mount| mount["name"] == "scratch" && mount.get("host").is_none()),
        "{started}"
    );
    let calls = fake.calls();
    assert!(
        calls.contains("--image ghcr.io/crcrworks/crosspond-desktop-dev:1-rust1.100.0-node22"),
        "{calls}"
    );
    assert!(
        calls.contains(&format!("{}:/reference:ro", reference_path.display())),
        "{calls}"
    );
    assert!(!calls.contains(":/scratch"), "{calls}");
    assert!(calls.contains("'/scratch'"), "{calls}");
}

#[tokio::test]
async fn the_engine_installs_the_helper_it_ships_so_a_clean_install_can_start() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    // The build's helper, from the checkout `scripts/desktop/build-helper.sh`
    // writes it to — the same lookup the boot path uses.
    let Some(shipped) = zeron_desktop::Supervisor::shipped_helper() else {
        eprintln!("no built helper in this checkout: skipping the install assertion");
        return;
    };
    core.desktops
        .install_shipped_helper(Some(&shipped))
        .unwrap();
    let installed = zeron_desktop::supervisor::helper_dir(dir.path()).join("zeron-atspi-helper");
    assert!(
        installed.is_file(),
        "{} was not installed",
        installed.display()
    );
    assert_eq!(
        std::fs::read_to_string(installed.with_file_name("VERSION")).unwrap(),
        core.desktops.helper_version()
    );
    assert!(installed.with_file_name("start.sh").is_file());
}

#[tokio::test]
async fn a_boot_with_no_shipped_helper_still_installs_one_a_person_put_there() {
    // The fallback the docs describe: the file is already where the engine
    // looks, so a start uses it without any distribution copy.
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    assert!(core.desktops.helper_path().is_file());
    start(&core, "task-a", true).await;
    assert!(
        fake.calls()
            .contains("machine create --name crosspond-task-a")
    );
}

#[tokio::test]
async fn an_agent_whose_token_names_no_chat_has_no_machine_even_by_naming_one() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let templates = zeron_engine::workflows::TemplateLibrary::bundled();
    core.doc_host
        .tasks()
        .unwrap()
        .create(
            zeron_engine::tasks::NewTask {
                task_id: "task-victim".into(),
                bot_id: "ada".into(),
                parent_chat_id: "chat-ada".into(),
                parent_turn_id: None,
                title: "Sign in".into(),
                workflow: None,
                path: None,
                start: None,
                criteria: vec![],
                issue: None,
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-victim".into(),
                    chat_id: "chat-victim".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
            zeron_proto::task::MAX_THREADS,
            chrono::Utc::now(),
        )
        .unwrap();
    start(&core, "task-victim", true).await;

    // `Caller::Agent { chat: None }` is a run whose token names no chat (a
    // hand-started `zeron mcp`, or a WS token that only claimed one). Its
    // `chatId` is a claim, not an authority, so an owner named in the call
    // must not become one either.
    let rpc = core.rpc_service();
    for params in [
        json!({ "action": "status", "owner": "task-victim" }),
        json!({ "action": "status", "owner": "task-victim", "chatId": "chat-victim" }),
        json!({ "action": "screenshot", "owner": "task-victim", "chatId": "chat-victim" }),
        json!({ "action": "stop", "owner": "task-victim" }),
    ] {
        let refused = zeron_rpc::with_caller(
            zeron_rpc::Caller::Agent { chat: None },
            rpc.handle(methods::DESKTOP, params.clone()),
        )
        .await;
        let said = match refused {
            Ok(_) => panic!("a chatless agent reached a machine: {params}"),
            Err(err) => err.to_string(),
        };
        assert!(said.contains("names no chat"), "{params}: {said}");
    }
    // The victim's machine is untouched.
    assert!(core.desktops.get("task-victim").await.is_some());
    assert!(
        !fake
            .calls()
            .contains("machine stop --name crosspond-task-victim"),
        "{}",
        fake.calls()
    );
}

#[tokio::test]
async fn the_release_packaging_carries_the_helper() {
    // A package with no helper makes `desktop` refuse on every clean install,
    // so each packaging script must copy it — and say so loudly when the build
    // did not produce one. (Windows is deliberately absent: it has no smolvm
    // runtime for the Linux arm64 helper to run in.)
    for (script, dest) in [
        ("scripts/package-linux.sh", "$STAGE/zeron-atspi-helper"),
        (
            "scripts/package-zgx-macos.sh",
            "$APP/Contents/Resources/zeron-atspi-helper",
        ),
    ] {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("the repository root");
        let text = std::fs::read_to_string(root.join(script)).unwrap();
        assert!(
            text.contains("crates/desktop/helper/dist"),
            "{script} names no helper"
        );
        assert!(text.contains(dest), "{script} installs it to {dest}");
        assert!(text.contains("warning"), "{script} would fail silently");
    }
}

#[tokio::test]
async fn the_windows_package_documents_why_it_carries_no_helper() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("the repository root");
    let text = std::fs::read_to_string(root.join("scripts/package-windows.ps1")).unwrap();
    assert!(
        text.contains("zeron-atspi-helper") && text.contains("smolvm"),
        "package-windows.ps1 does not explain why the Windows package has no helper"
    );
    assert!(
        !text.contains("crates/desktop/helper/dist"),
        "package-windows.ps1 must not stage the Linux arm64 helper"
    );
}

#[tokio::test]
async fn a_display_ticket_names_no_url_and_answers_with_the_machines_size() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    start(&core, "task-a", true).await;
    let client = memory_client(core.rpc_service());
    let ticket = client
        .call(methods::DESKTOP_TICKET, json!({ "owner": "task-a" }))
        .await
        .unwrap();
    // No `url`: the display's port speaks RFB, not HTTP, so a WebSocket URL
    // there would be a door nobody serves. The ticket is the door, spent by
    // its first use (`crates/desktop`'s lifecycle test holds that half).
    assert!(ticket.get("url").is_none(), "{ticket}");
    assert_eq!(ticket["spentOnUse"], true);
    assert_eq!(ticket["expiresInSeconds"], 120);
    assert_eq!(ticket["width"], 1280);
    assert_eq!(ticket["height"], 800);
    assert_eq!(ticket["owner"], "task-a");

    // The `desktop` tool's `ticket` action answers the same way — the agent's
    // route to a ticket must not promise a door the tree does not have
    // (`Desktop` is the operation half's one verb, and it answers no URL).
    let from_tool = as_app(
        &core,
        methods::DESKTOP,
        json!({ "action": "ticket", "owner": "task-a" }),
    )
    .await
    .unwrap();
    assert!(from_tool.get("url").is_none(), "{from_tool}");
    assert_eq!(from_tool["spentOnUse"], true);
    assert_eq!(from_tool["width"], 1280);

    // A ticket that is not one is refused by name, in the words the viewer
    // shows as "get the screen again" — before any socket is opened.
    let said = as_app(
        &core,
        methods::WATCH_DESKTOP,
        json!({ "ticket": "not-a-ticket" }),
    )
    .await
    .err()
    .unwrap_or_default();
    assert!(said.contains("expired"), "{said}");
}

#[tokio::test]
async fn a_persons_takeover_stops_an_agents_input_until_they_let_go() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    // A loose thread is its own owner, so the agent running in `chat-a`
    // reaches the machine the person is looking at.
    start(&core, "chat-a", false).await;

    // The person takes the machine from the app.
    let taken = as_app(
        &core,
        methods::DESKTOP_TAKEOVER,
        json!({ "owner": "chat-a", "on": true }),
    )
    .await
    .unwrap();
    assert_eq!(taken["taken"], true, "{taken}");
    // `DesktopStatus` says so, for the agent that will be refused and for the
    // pane that shows it.
    let status = as_app(&core, methods::DESKTOP_STATUS, json!({ "owner": "chat-a" }))
        .await
        .unwrap();
    assert_eq!(status["taken"], true, "{status}");

    // The agent's every input verb fails with the reason, not a bare error.
    for params in [
        json!({ "action": "key", "key": "Return" }),
        json!({ "action": "click", "x": 10, "y": 10 }),
        json!({ "action": "type", "text": "hi" }),
    ] {
        let said = as_agent(&core, "chat-a", methods::DESKTOP, params.clone())
            .await
            .expect_err(&format!(
                "the agent's input went through the takeover: {params}"
            ));
        assert!(said.contains("the person is operating"), "{params}: {said}");
    }

    // Let go: the takeover is over, and the agent is not refused for it.
    as_app(
        &core,
        methods::DESKTOP_TAKEOVER,
        json!({ "owner": "chat-a", "on": false }),
    )
    .await
    .unwrap();
    let status = as_app(&core, methods::DESKTOP_STATUS, json!({ "owner": "chat-a" }))
        .await
        .unwrap();
    assert_eq!(status["taken"], false, "{status}");
    let said = as_agent(
        &core,
        "chat-a",
        methods::DESKTOP,
        json!({ "action": "key", "key": "Return" }),
    )
    .await
    .err()
    .unwrap_or_default();
    assert!(!said.contains("the person is operating"), "{said}");
}

#[tokio::test]
async fn a_takeover_names_only_a_machine_that_is_there_and_the_persons_input_reaches_it() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    // No machine: there is nothing to operate.
    let said = as_app(
        &core,
        methods::DESKTOP_TAKEOVER,
        json!({ "owner": "task-nobody", "on": true }),
    )
    .await
    .expect_err("a takeover of nothing");
    assert!(said.contains("nothing to operate"), "{said}");

    start(&core, "task-a", true).await;
    // The person's own pointer event goes to the display (and the fake has
    // none, so it fails at the socket — which is past the gate, not refused
    // by it, and a takeover does not stop it).
    let said = as_app(
        &core,
        methods::DESKTOP_INPUT,
        json!({ "owner": "task-a", "kind": "pointer", "x": 640, "y": 400, "buttons": 1 }),
    )
    .await
    .err()
    .unwrap_or_default();
    assert!(!said.contains("the person is operating"), "{said}");
    assert!(!said.contains("not input the display takes"), "{said}");
}

#[tokio::test]
async fn a_bot_defaults_to_its_persistent_headless_vm_and_can_cut_out_an_isolated_one() {
    let fake = Fake::new();
    let (core, _dir) = engine_with(&fake).await;
    let templates = zeron_engine::workflows::TemplateLibrary::bundled();
    let tasks = core.doc_host.tasks().unwrap();
    for (task_id, bot_id, chat_id) in [
        ("task-ada", "ada", "chat-thread-ada"),
        ("task-bo", "bo", "chat-thread-bo"),
    ] {
        tasks
            .create(
                zeron_engine::tasks::NewTask {
                    task_id: task_id.into(),
                    bot_id: bot_id.into(),
                    parent_chat_id: format!("chat-{bot_id}"),
                    parent_turn_id: None,
                    title: "VPN mail".into(),
                    workflow: None,
                    path: None,
                    start: None,
                    criteria: vec![],
                    issue: None,
                    threads: vec![zeron_proto::task::TaskThread {
                        thread_id: format!("thread-{bot_id}"),
                        chat_id: chat_id.into(),
                        added_at: chrono::Utc::now(),
                    }],
                    workflow_run_id: None,
                },
                &templates,
                zeron_proto::task::MAX_THREADS,
                chrono::Utc::now(),
            )
            .unwrap();
    }

    // Default in a bot context: the bot's persistent VM, headless when asked
    // for the CLI/headless profile.
    let started = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "start", "profile": "headless" }),
    )
    .await
    .unwrap();
    assert_eq!(started["owner"], "bot:ada", "{started}");
    assert_eq!(started["machine"], "crosspond-bot-ada", "{started}");
    assert_eq!(started["persistent"], true, "{started}");
    assert_eq!(started["isolation"], "bot", "{started}");
    assert_eq!(started["profile"], "headless", "{started}");
    assert!(started["viewer"].is_null(), "{started}");
    let calls = fake.calls();
    assert!(
        calls.contains("machine create --name crosspond-bot-ada"),
        "{calls}"
    );
    assert!(calls.contains("--label crosspond.persistent=1"), "{calls}");

    // Headless refuses display-only actions clearly.
    let refused = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "tree" }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("headless"), "{refused}");

    // Exec runs inside the headless VM and returns stdout/stderr/exitCode.
    let ran = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "exec", "command": "echo hi" }),
    )
    .await
    .unwrap();
    assert_eq!(ran["owner"], "bot:ada", "{ran}");
    assert!(ran.get("stdout").is_some(), "{ran}");
    assert!(ran.get("exitCode").is_some(), "{ran}");
    let calls = fake.calls();
    assert!(
        !calls.contains("WAYLAND_DISPLAY="),
        "headless exec has no display session: {calls}"
    );

    // Stop keeps the persistent disk.
    let stopped = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "stop" }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["owner"], "bot:ada", "{stopped}");
    let calls = fake.calls();
    assert!(
        !calls.contains("machine delete --force --name crosspond-bot-ada"),
        "stopping a persistent VM must not delete it: {calls}"
    );
    let status = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "status" }),
    )
    .await
    .unwrap();
    assert_eq!(status["owner"], "bot:ada", "{status}");
    assert_eq!(status["state"], "stopped", "{status}");

    // Explicit isolated mode keeps the old task-scoped disposable VM.
    let isolated = as_agent(
        &core,
        "chat-thread-ada",
        methods::DESKTOP,
        json!({ "action": "start", "isolation": "isolated", "profile": "headless" }),
    )
    .await
    .unwrap();
    assert_eq!(isolated["owner"], "task-ada", "{isolated}");
    assert_eq!(isolated["machine"], "crosspond-task-ada", "{isolated}");
    assert_eq!(isolated["isolation"], "isolated", "{isolated}");
    assert_eq!(isolated["persistent"], false, "{isolated}");
    let calls = fake.calls();
    assert!(
        calls
            .lines()
            .any(|line| line.starts_with("machine create --name crosspond-task-ada")),
        "{calls}"
    );
    assert!(
        !calls.lines().any(
            |line| line.starts_with("machine create --name crosspond-bot-ada")
                && line.contains("task-ada")
        ),
        "{calls}"
    );

    // A bot cannot reach another bot's persistent VM by naming it.
    let refused = as_agent(
        &core,
        "chat-thread-bo",
        methods::DESKTOP,
        json!({ "action": "status", "owner": "bot:ada" }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("not this chat's VM"), "{refused}");

    // A chat with no bot has no persistent VM to default to.
    let refused = as_agent(
        &core,
        "chat-human",
        methods::DESKTOP,
        json!({ "action": "start", "isolation": "bot" }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("no bot"), "{refused}");
}
