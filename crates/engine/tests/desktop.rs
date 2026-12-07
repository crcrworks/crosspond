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
use zeron_rpc::{memory_client, methods};

fn tools_for(core: &EngineCore, origin: Origin) -> Tools {
    Tools::new(Arc::new(Crosspond::with_client(
        memory_client(core.rpc_service()),
        origin,
    )))
}

fn core(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(dir, Arc::new(default_registry()), HarnessId::Mock, None).unwrap()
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
                criteria: vec!["the console is signed in".into()],
                threads: vec![zeron_proto::task::TaskThread {
                    thread_id: "thread-a".into(),
                    chat_id: "chat-thread-a".into(),
                    added_at: chrono::Utc::now(),
                }],
                workflow_run_id: None,
            },
            &templates,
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
