//! Reproduction: a paired *viewer engine* (not `zeron_client`) joins a direct
//! host's chat room, and the host's history must arrive. This is the MacBook
//! + Mac Studio shape from the report.

use std::time::Duration;

use serde_json::json;
use zeron_doc::{
    MessagePart, MessageRole, MessageStatus, SessionCommandPayload, SessionMessageEntry,
};
use zeron_engine::{
    DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope,
};
use zeron_proto::{RunRequest, SandboxLevel};

const CHAT: &str = "chat-direct";

fn config(
    dir: &std::path::Path,
    direct: Option<DirectServeConfig>,
    direct_host: Option<String>,
) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct,
        direct_host,
        direct_hosts_file: None,
    }
}

async fn assemble(config: EngineConfig) -> EngineRuntime {
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles")
}

fn run_request(prompt: &str, message_id: &str) -> SessionCommandPayload {
    SessionCommandPayload::Run {
        request: RunRequest {
            reply_to: None,
            mcp: None,
            prompt: prompt.into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: "/tmp".into(),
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
        },
        message_id: message_id.into(),
    }
}

fn entries(runtime: &EngineRuntime, chat: &str) -> Vec<zeron_doc::SessionMessageEntry> {
    runtime
        .core()
        .doc_host
        .open(chat)
        .ok()
        .and_then(|handle| handle.doc().read_entries().ok())
        .unwrap_or_default()
}

fn has_text(runtime: &EngineRuntime, chat: &str, needle: &str) -> bool {
    entries(runtime, chat).iter().any(|entry| {
        entry
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text, .. } if text.contains(needle)))
    })
}

fn entry(
    id: &str,
    role: MessageRole,
    text: &str,
    created_at: i64,
    device_id: &str,
) -> SessionMessageEntry {
    SessionMessageEntry {
        answers: None,
        speaker_bot_id: None,
        reply_to: None,
        id: id.to_string(),
        role,
        parts: vec![MessagePart::Text {
            id: "t0".into(),
            text: text.to_string(),
        }],
        created_at,
        device_id: device_id.to_string(),
        status: Some(MessageStatus::Complete),
        continuation_of: None,
        duration_ms: None,
    }
}

async fn wait_for<F>(mut ok: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    while !ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_viewer_engine_sees_the_hosts_history_and_sends_reach_the_host() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    let server = host.direct_server().expect("direct listener");
    let pairing = server.pairing("127.0.0.1").to_string();

    // The host owns a chat with history.
    {
        let core = host.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("history before pairing", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(|| has_text(&host, CHAT, "history before pairing"), "host turn").await;
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "host checkpoint",
    )
    .await;

    // A second *engine* (the MacBook) pairs with the host and dials it.
    let viewer_dir = tempfile::tempdir().unwrap();
    let viewer = assemble(config(viewer_dir.path(), None, Some(pairing))).await;
    wait_for(
        || {
            viewer
                .core()
                .workspace
                .chat(CHAT)
                .ok()
                .flatten()
                .is_some()
        },
        "the chat row on the viewer",
    )
    .await;
    viewer.core().doc_host.open(CHAT).expect("viewer opens the chat");
    wait_for(
        || has_text(&viewer, CHAT, "history before pairing"),
        "the host's history on the paired engine",
    )
    .await;

    // A message sent from the viewer must land on the host.
    viewer
        .core()
        .doc_host
        .queue_command(CHAT, run_request("from the viewer", "msg-viewer-1"))
        .expect("viewer queues a run");
    wait_for(
        || has_text(&host, CHAT, "from the viewer"),
        "the viewer's prompt at the host",
    )
    .await;

    viewer.shutdown().await;
    host.shutdown().await;
}

/// The report's shape: both engines restart, the host's direct rooms come back
/// empty, and the viewer reopens the chat right away. The host owes a checkpoint
/// the viewer must learn about, or it keeps an empty transcript (and its sends
/// never settle).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_that_reopens_as_the_host_reseeds_its_empty_rooms_gets_the_history() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    let port = host.direct_server().expect("direct listener").port();
    let pairing = host.direct_server().expect("direct listener").pairing("127.0.0.1").to_string();

    {
        let core = host.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("kept across restarts", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(|| has_text(&host, CHAT, "kept across restarts"), "host turn").await;
    wait_for(
        || host.direct_server().unwrap().rooms().chat(CHAT).checkpoint().is_some(),
        "host checkpoint",
    )
    .await;

    let viewer_dir = tempfile::tempdir().unwrap();
    let viewer = assemble(config(viewer_dir.path(), None, Some(pairing.clone()))).await;
    wait_for(
        || viewer.core().workspace.chat(CHAT).ok().flatten().is_some(),
        "the chat row on the viewer",
    )
    .await;
    viewer.core().doc_host.open(CHAT).expect("viewer opens");
    wait_for(
        || has_text(&viewer, CHAT, "kept across restarts"),
        "history on the first viewer",
    )
    .await;

    // Both restart, as the report describes. Rooms are memory-only.
    viewer.shutdown().await;
    drop(viewer);
    host.shutdown().await;
    drop(host);

    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(port).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    let server = host.direct_server().expect("direct listener again");
    assert_eq!(
        server.pairing("127.0.0.1").to_string(),
        pairing,
        "the same pairing string"
    );
    // Do NOT open the host chat here: the viewer's join must wake the host
    // and make it post its bootstrap checkpoint by itself.
    let viewer = assemble(config(viewer_dir.path(), None, Some(pairing))).await;
    wait_for(
        || viewer.core().workspace.chat(CHAT).ok().flatten().is_some(),
        "the chat row on the restarted viewer",
    )
    .await;
    viewer.core().doc_host.open(CHAT).expect("viewer reopens");
    wait_for(
        || has_text(&viewer, CHAT, "kept across restarts"),
        "history after both restarts",
    )
    .await;

    viewer
        .core()
        .doc_host
        .queue_command(CHAT, run_request("after the restarts", "msg-viewer-1"))
        .expect("viewer queues a run");
    wait_for(
        || has_text(&host, CHAT, "after the restarts"),
        "the viewer's prompt at the restarted host",
    )
    .await;

    viewer.shutdown().await;
    host.shutdown().await;
}

async fn chat_stats(runtime: &EngineRuntime, chat: &str) -> Option<serde_json::Value> {
    let call = zeron_rpc::memory_client(runtime.core().rpc_service());
    let status = call
        .call(zeron_rpc::methods::SYNC_STATUS, json!({}))
        .await
        .ok()?;
    status
        .get("chats")
        .and_then(|chats| chats.as_array())
        .and_then(|chats| {
            chats
                .iter()
                .find(|row| row.get("chatId").and_then(|v| v.as_str()) == Some(chat))
        })
        .and_then(|row| row.get("room"))
        .cloned()
}

/// Issue #879 follow-up: the local direct listener's RegistryRoom is memory-only,
/// so an engine restart starts it empty. The boot activity reconcile queues an
/// Update for the missing `lastMessageAt` before reconnecting; the main registry
/// doc must reseed the empty room and the queued update must not be retired on
/// `applied=0`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_direct_host_reseeds_the_chat_row_and_lands_its_boot_backfill() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    let port = host.direct_server().expect("direct listener").port();
    {
        let core = host.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        let handle = core.doc_host.open(CHAT).expect("open chat");
        let device = core.device_id.clone();
        handle
            .doc()
            .push_message(&entry("u1", MessageRole::User, "hello", 1_000, &device))
            .unwrap();
        handle
            .doc()
            .push_message(&entry(
                "a1",
                MessageRole::Assistant,
                "the latest reply",
                2_000,
                &device,
            ))
            .unwrap();
        assert!(
            core.workspace
                .chat(CHAT)
                .unwrap()
                .unwrap()
                .last_message_at
                .is_none(),
            "precondition: row is missing lastMessageAt"
        );
    }
    wait_for(
        || {
            host.direct_server()
                .unwrap()
                .rooms()
                .registry()
                .row("chats", CHAT)
                .is_some()
        },
        "the first room holds the chat row",
    )
    .await;
    host.shutdown().await;
    drop(host);

    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(port).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    wait_for(
        || {
            host.direct_server()
                .unwrap()
                .rooms()
                .registry()
                .row("chats", CHAT)
                .and_then(|row| row.fields.get("lastMessageAt").and_then(|v| v.as_i64()))
                == Some(2_000)
        },
        "boot backfill lastMessageAt in the restarted host's registry room",
    )
    .await;
    let row = host.core().workspace.chat(CHAT).unwrap().unwrap();
    assert_eq!(
        row.last_message_at.map(|at| at.timestamp_millis()),
        Some(2_000)
    );
    host.shutdown().await;
}

/// A direct chat room is quiet between turns. The client's socket lease is 45 s;
/// the server must keep the socket alive, or every idle chat's own client is
/// torn down and redialed (the report's flapping rooms).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_direct_chat_room_keeps_its_host_client_connected() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;

    {
        let core = host.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("idle room", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(|| has_text(&host, CHAT, "idle room"), "host turn").await;
    // A transcript is on screen: the viewer receiver keeps this chat's client
    // joined between turns, which is the state the report's rooms are in.
    let _transcript = host
        .core()
        .doc_host
        .open(CHAT)
        .expect("the chat handle")
        .watch_messages();
    let mut ready = false;
    for _ in 0..200 {
        if chat_stats(&host, CHAT)
            .await
            .and_then(|room| room.get("connected").and_then(|v| v.as_bool()))
            .is_some_and(|connected| connected)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "the host's room connected");

    // Wait until the host has posted its checkpoint (its own reconnect from the
    // first checkpoint's rejoin notice is part of joining, not a leak).
    let mut settled = false;
    for _ in 0..400 {
        if chat_stats(&host, CHAT)
            .await
            .is_some_and(|room| room["checkpointSize"].as_u64().unwrap_or(0) > 0)
        {
            settled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(settled, "the host's checkpoint");
    tokio::time::sleep(Duration::from_secs(2)).await;

    let before = chat_stats(&host, CHAT).await.expect("the host's room stats");
    assert_eq!(before["connected"], json!(true), "{before}");
    let rejoins = before["rejoins"].as_u64().unwrap_or(0);
    let disconnects = before["disconnects"].as_u64().unwrap_or(0);

    // Two leases' worth of quiet: no turn, no writes, nothing but keepalive.
    tokio::time::sleep(Duration::from_secs(50)).await;

    let after = chat_stats(&host, CHAT).await.expect("the host's room stats after idling");
    assert_eq!(after["connected"], json!(true), "still connected: {after}");
    assert_eq!(
        after["rejoins"].as_u64().unwrap_or(0),
        rejoins,
        "the idle room must not rejoin: {after}"
    );
    assert_eq!(
        after["disconnects"].as_u64().unwrap_or(0),
        disconnects,
        "the idle room must not be torn down: {after}"
    );

    host.shutdown().await;
}
