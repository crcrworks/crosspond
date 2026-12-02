//! Direct sync, end to end and in process (ADR 0017): this engine serves the
//! sync rooms itself — no account, no org, no edge — and a client pairs with
//! it by string alone, then lives exactly as it does against the edge.
//!
//! What the assertions hold to:
//! - the host's workspace reaches the client through the direct listener;
//! - a chat the host ran opens on the client, and both directions move the
//!   same transcript;
//! - cutting every socket is just a network drop: the client redials, resyncs,
//!   and holds each row once (no duplicated version vectors);
//! - a wrong token and a wrong pin both fail to sync.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use zeron_client::events::NullListener;
use zeron_client::{
    Client, ClientConfig, Credentials, MessagePart, SendOutcome, SendRequest,
};
use zeron_doc::{MessageRole, SessionMessageEntry, SessionCommandPayload};
use zeron_engine::{DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId};
use zeron_proto::{RunRequest, SandboxLevel};

const CHAT: &str = "chat-direct";

fn host_config(dir: &std::path::Path, direct: Option<DirectServeConfig>) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        // Nothing here may reach an edge: the profile is local, there is no
        // account, and the edge URL is a dead port on purpose.
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        workos_client_id: None,
        direct,
    }
}

async fn assemble_host(dir: &std::path::Path) -> EngineRuntime {
    let config = host_config(dir, Some(DirectServeConfig { port: 0, host: None }));
    let auth = Engine::build_auth(&config).await;
    let scope = Engine::initial_workspace_scope(&auth);
    let profile = Engine::resolve_profile(&config, &auth, scope)
        .expect("profile resolves")
        .expect("a local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles with a direct listener")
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

fn host_entries(runtime: &EngineRuntime) -> Vec<SessionMessageEntry> {
    runtime
        .core()
        .doc_host
        .open(CHAT)
        .ok()
        .and_then(|handle| handle.doc().read_entries().ok())
        .unwrap_or_default()
}

fn has_text(entries: &[SessionMessageEntry], needle: &str) -> bool {
    entries.iter().any(|entry| {
        entry
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text, .. } if text.contains(needle)))
    })
}

fn client_entries(client: &Client, chat: &str) -> Vec<Arc<zeron_client::Entry>> {
    client
        .session(chat)
        .map(|handle| handle.snapshot().entries.clone())
        .unwrap_or_default()
}

fn client_has_text(client: &Client, chat: &str, needle: &str) -> bool {
    client_entries(client, chat).iter().any(|entry| {
        entry.parts().iter().any(|part| {
            matches!(part, MessagePart::Text { text, .. } if text.contains(needle))
        })
    })
}

async fn wait_for<F>(mut ok: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_pairs_with_this_engine_and_syncs_both_ways() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();
    assert!(
        pairing.starts_with("crosspond-sync://"),
        "pairing string: {pairing}"
    );

    // The host mints a chat and runs one turn, as the desktop app does.
    let core = runtime.core();
    zeron_rpc::memory_client(core.rpc_service())
        .call(
            zeron_rpc::methods::MUTATE,
            json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
        )
        .await
        .expect("createChat");
    core.workspace.rename_chat(CHAT, "Direct chat").expect("title");
    core.doc_host
        .queue_command(CHAT, run_request("hello from the host", "msg-host-1"))
        .expect("queue the host's run");
    wait_for(|| has_text(&host_entries(&runtime), "hello from the host"), "the host's own turn").await;

    // A client that knows nothing but the pairing string.
    let phone_dir = tempfile::tempdir().unwrap();
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    assert!(config.is_direct());
    assert!(matches!(credentials, Credentials::Direct { .. }));
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");

    // The workspace registry reaches the phone through the host.
    wait_for(
        || client.workspace().session(CHAT).is_some(),
        "the registry row on the phone",
    )
    .await;
    assert_eq!(
        client.workspace().session(CHAT).map(|row| row.title.clone()),
        Some("Direct chat".to_owned())
    );

    // The hosted chat opens, with the turn the host ran.
    client.open_session(CHAT).expect("open the hosted chat");
    wait_for(
        || client_has_text(&client, CHAT, "hello from the host"),
        "the host's turn on the phone",
    )
    .await;

    // Host → phone is only half: a send from the phone must reach the host's
    // doc and run there, and its answer come back.
    let handle = client.session(CHAT).expect("session handle");
    let started = handle
        .send(SendRequest::text("hello from the phone"))
        .expect("send");
    let echo_id = match started {
        SendOutcome::Started { message_id } => message_id,
        other => panic!("expected a run, got {other:?}"),
    };
    wait_for(
        || has_text(&host_entries(&runtime), "hello from the phone"),
        "the phone's prompt at the host",
    )
    .await;
    wait_for(
        || {
            host_entries(&runtime)
                .iter()
                .any(|entry| entry.id == echo_id && entry.role == MessageRole::User)
        },
        "the phone's echo id at the host",
    )
    .await;
    assert!(
        host_entries(&runtime)
            .iter()
            .any(|entry| entry.role == MessageRole::Assistant),
        "the host's answer ran"
    );

    // A dropped connection is a network drop: the host keeps its rows, the
    // phone redials, and nothing arrives twice.
    let before = client_entries(&client, CHAT).len();
    assert!(before >= 2, "transcript before the drop: {before}");
    server.drop_connections();

    core.doc_host
        .queue_command(CHAT, run_request("after the drop", "msg-host-2"))
        .expect("queue the post-drop run");
    wait_for(
        || client_has_text(&client, CHAT, "after the drop"),
        "a post-drop turn on the phone",
    )
    .await;

    let entries = client_entries(&client, CHAT);
    let mut ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    let total = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        total,
        ids.len(),
        "a row arrived twice across the reconnect: {ids:?}"
    );
    let host_ids: Vec<String> = host_entries(&runtime).iter().map(|e| e.id.clone()).collect();
    for id in &host_ids {
        assert!(ids.contains(&id.as_str()), "the phone is missing {id}");
    }
    let vv = handle.snapshot();
    assert!(vv.hydrated, "the session rehydrated after the drop");

    client.shutdown();
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_token_or_pin_never_syncs() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    // Same host, one letter changed in the bearer.
    let mut parsed = zeron_sync::direct::Pairing::parse(&pairing).expect("pairing parses");
    parsed.token = format!("{}0", parsed.token);
    let wrong_token = parsed.to_string();

    // Same host, a pin that is not its certificate.
    let mut parsed = zeron_sync::direct::Pairing::parse(&pairing).expect("pairing parses");
    parsed.fingerprint = "0".repeat(64);
    let wrong_pin = parsed.to_string();

    let mut clients = Vec::new();
    for (label, string) in [("token", wrong_token), ("pin", wrong_pin)] {
        let dir = tempfile::tempdir().unwrap();
        let (config, credentials) =
            ClientConfig::from_pairing(&string, dir.path()).expect("pairing parses");
        let client = Client::new(config, credentials, Arc::new(NullListener))
            .unwrap_or_else(|error| panic!("{label}: client starts: {error}"));
        clients.push((label, client, dir));
    }

    // Nothing on the wire ever verifies, so no workspace ever arrives — and
    // no listener task may decide otherwise.
    tokio::time::sleep(Duration::from_secs(3)).await;
    for (label, client, _dir) in &clients {
        assert!(
            !client.workspace().synced,
            "a wrong {label} synced a workspace"
        );
        assert_eq!(
            client.workspace().session(CHAT).is_none(),
            true,
            "a wrong {label} read a row"
        );
    }
    for (_label, client, _dir) in clients.drain(..) {
        client.shutdown();
    }
    runtime.shutdown().await;
}
