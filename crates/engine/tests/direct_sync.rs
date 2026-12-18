//! Direct sync, end to end and in process (ADR 0038): this engine serves the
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
use zeron_engine::direct_hosts_book::{HostBook, record_for};
use zeron_engine::{
    DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope,
};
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
        direct,
        direct_host: None,
        direct_hosts_file: None,
    }
}

async fn assemble_host(dir: &std::path::Path) -> EngineRuntime {
    assemble_host_on(dir, 0).await
}

/// The local profile, explicitly: a person who never signed in. No account,
/// no org, no edge — and the same sync rooms.
async fn assemble_host_on(dir: &std::path::Path, port: u16) -> EngineRuntime {
    // Loopback, explicitly: a test must not depend on this machine's tailnet
    // (issue #436 §3 made "a host name" stop meaning "every interface").
    let config = host_config(
        dir,
        Some(
            DirectServeConfig::new(port)
                .with_bind(zeron_engine::DirectBind::Loopback),
        ),
    );
    let auth = Engine::build_auth(&config).await;
    let profile = Engine::resolve_profile(&config, &auth, WorkspaceScope::Local)
        .expect("a local profile");
    assert_eq!(profile.scope(), WorkspaceScope::Local, "local, not dev");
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

    // Issue #603: a paired phone viewer follows the host's device id and shows
    // that host's built-in Settings row, rather than hiding it as "not mine".
    let host_device = core.device_id.clone();
    wait_for(
        || {
            client
                .workspace()
                .bot(zeron_proto::SETTINGS_BOT_ID)
                .is_some_and(|bot| bot.device_id == host_device)
        },
        "the host's Settings row on the phone",
    )
    .await;
    let snapshot = client.workspace();
    let phone_settings = snapshot
        .bot(zeron_proto::SETTINGS_BOT_ID)
        .expect("the host's Settings row is listed");
    assert_eq!(phone_settings.id, zeron_proto::SETTINGS_BOT_ID);
    assert_eq!(phone_settings.device_id, host_device);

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
    // The host's own turn ("after the drop") may still be streaming when the
    // phone answers it, so wait for the transcript to catch up rather than
    // reading the two sides at one instant: what the reconnect owes is that
    // every host entry arrives, and none twice.
    let host_ids: Vec<String> = host_entries(&runtime).iter().map(|e| e.id.clone()).collect();
    wait_for(
        || {
            let phone: Vec<String> = client_entries(&client, CHAT)
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            host_ids.iter().all(|id| phone.contains(id))
        },
        "the whole host transcript on the phone",
    )
    .await;
    assert!(
        handle.snapshot().hydrated,
        "the session rehydrated after the drop"
    );

    // The host posted its own checkpoint to this room (a default HTTP client
    // cannot verify the listener's self-signed certificate, so this is the
    // pinned path working end to end).
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host's checkpoint on its own listener",
    )
    .await;

    // A device that pairs *after* all of that sees the whole transcript: the
    // room's floor never jumps past history no checkpoint covers.
    let late_dir = tempfile::tempdir().unwrap();
    let (late_config, late_credentials) =
        ClientConfig::from_pairing(&pairing, late_dir.path()).expect("pairing parses");
    let late = Client::new(late_config, late_credentials, Arc::new(NullListener))
        .expect("late client starts");
    wait_for(
        || late.workspace().session(CHAT).is_some(),
        "the registry row on the late device",
    )
    .await;
    late.open_session(CHAT).expect("open the hosted chat");
    wait_for(
        || {
            client_has_text(&late, CHAT, "hello from the host")
                && client_has_text(&late, CHAT, "after the drop")
        },
        "the whole transcript on a late-paired device",
    )
    .await;
    let late_ids: Vec<String> = client_entries(&late, CHAT)
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    for id in &host_ids {
        assert!(late_ids.contains(id), "a late device is missing {id}");
    }
    late.shutdown();

    client.shutdown();
    runtime.shutdown().await;
}

/// The same host, restarted: the rooms were memory-only, so the listener comes
/// back empty and the host owes a checkpoint. A device that pairs afterwards
/// must still see the whole transcript — which is only true if the host's own
/// checkpoint POST survives the listener's self-signed certificate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_host_rebuilds_its_room_from_its_own_checkpoint() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let port = server.port();
    let pairing = server.pairing("127.0.0.1").to_string();

    {
        let core = runtime.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("before the restart", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(
        || has_text(&host_entries(&runtime), "before the restart"),
        "the host's own turn",
    )
    .await;

    // The host owes its room a checkpoint (the room starts empty), and the
    // only way to post it is the pinned client: a default one cannot verify
    // the listener's own certificate.
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host's checkpoint on its own listener",
    )
    .await;

    // Restart: same data dir, same port — so the pairing string a person
    // copied yesterday is still the one that works. The instance lock is the
    // runtime's, so the old runtime must be dropped, not merely stopped.
    runtime.shutdown().await;
    drop(runtime);
    let runtime = assemble_host_on(host_dir.path(), port).await;
    let server = runtime.direct_server().expect("direct listener runs again");
    assert_eq!(
        server.pairing("127.0.0.1").to_string(),
        pairing,
        "the pairing string survived the restart"
    );

    // The listener's rooms did not survive the restart. Do NOT open the host
    // chat here: the viewer join must wake the host and make it post its
    // bootstrap checkpoint by itself.
    let phone_dir = tempfile::tempdir().unwrap();
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");
    wait_for(
        || client.workspace().session(CHAT).is_some(),
        "the registry row after the restart",
    )
    .await;
    client.open_session(CHAT).expect("open the hosted chat");
    wait_for(
        || client_has_text(&client, CHAT, "before the restart"),
        "the pre-restart turn on a device paired afterwards",
    )
    .await;
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host's re-seeded checkpoint",
    )
    .await;
    assert!(
        client.session(CHAT).is_some_and(|session| {
            session.composer().transcript_load == zeron_client::TranscriptLoad::Ready
        }),
        "the cold chat loaded once the host re-seeded its room"
    );

    client.shutdown();
    runtime.shutdown().await;
}

/// The same cold restart, but the phone sends into the unpublished chat: the
/// wake must reach the host without anyone opening the chat there, the command
/// must run on the host, and the phone's echo must adopt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cold_phone_send_after_host_restart_wakes_the_host_and_adopts_the_echo() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let port = server.port();
    let pairing = server.pairing("127.0.0.1").to_string();

    {
        let core = runtime.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("before the cold send", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(
        || has_text(&host_entries(&runtime), "before the cold send"),
        "the host's own turn",
    )
    .await;
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host's checkpoint before the restart",
    )
    .await;

    runtime.shutdown().await;
    drop(runtime);
    let runtime = assemble_host_on(host_dir.path(), port).await;
    let server = runtime.direct_server().expect("direct listener runs again");
    assert_eq!(server.pairing("127.0.0.1").to_string(), pairing);
    assert!(
        server.rooms().chat(CHAT).checkpoint().is_none(),
        "a restarted direct room starts empty"
    );

    let phone_dir = tempfile::tempdir().unwrap();
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");
    wait_for(
        || client.workspace().session(CHAT).is_some(),
        "the registry row after the restart",
    )
    .await;
    let session = client.open_session(CHAT).expect("open the cold chat");
    let SendOutcome::Started { message_id } = session
        .send(SendRequest::text("from the cold phone"))
        .expect("send into the cold chat")
    else {
        panic!("expected a run");
    };
    // The room receiving a row alone is not enough; only the woken host can
    // post the bootstrap checkpoint.
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host woken by the cold send",
    )
    .await;
    wait_for(
        || has_text(&host_entries(&runtime), "from the cold phone"),
        "the phone's prompt at the woken host",
    )
    .await;
    wait_for(
        || {
            let snap = session.snapshot();
            snap.pending.is_empty()
                && snap.entry(&message_id).is_some_and(|entry| {
                    entry.role() == MessageRole::User && entry.echo.is_none()
                })
        },
        "the phone's echo adopted after the host wake",
    )
    .await;

    client.shutdown();
    runtime.shutdown().await;
}

/// The direct wake path `zeron-client` uses: `NudgeChat` over the paired
/// host's pinned `/device/ws` link works with the right pin, refuses a wrong
/// pin, and wakes `DocHost` without any local IPC call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nudge_chat_over_the_pinned_direct_link_wakes_a_cold_host() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let port = server.port();

    {
        let core = runtime.core();
        zeron_rpc::memory_client(core.rpc_service())
            .call(
                zeron_rpc::methods::MUTATE,
                json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
            )
            .await
            .expect("createChat");
        core.doc_host
            .queue_command(CHAT, run_request("kept for the wake", "msg-host-1"))
            .expect("queue the host's run");
    }
    wait_for(
        || has_text(&host_entries(&runtime), "kept for the wake"),
        "the host's own turn",
    )
    .await;
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host's checkpoint before the restart",
    )
    .await;

    runtime.shutdown().await;
    drop(runtime);
    let runtime = assemble_host_on(host_dir.path(), port).await;
    let server = runtime.direct_server().expect("direct listener runs again");
    let host_device = runtime.core().device_id.clone();
    let url = zeron_rpc::direct_device_ws_url(
        &server.local_url(),
        "client",
        Some("wake-test"),
        &server.token(),
    );
    // A pin that is not this host's certificate cannot open the link at all.
    let other_dir = tempfile::tempdir().unwrap();
    let other = zeron_sync::direct::DirectIdentity::load_or_create(other_dir.path()).unwrap();
    let wrong_pin = zeron_sync::direct::pinned_client_config(&other.fingerprint).unwrap();
    assert!(
        zeron_rpc::DeviceLink::connect_pinned(&url, Some(wrong_pin))
            .await
            .is_err(),
        "a wrong pin must not reach the direct wake link"
    );

    // The right pin opens it, and NudgeChat wakes the cold chat via DocHost.
    let right_pin = zeron_sync::direct::pinned_client_config(server.fingerprint()).unwrap();
    let link = zeron_rpc::DeviceLink::connect_pinned(&url, Some(right_pin))
        .await
        .expect("pinned direct link");
    link.client()
        .call(zeron_rpc::methods::NUDGE_CHAT, json!({ "chatId": CHAT }))
        .await
        .expect("NudgeChat over the direct link");
    wait_for(
        || server.rooms().chat(CHAT).checkpoint().is_some(),
        "the host woken by the direct NudgeChat",
    )
    .await;
    let core = runtime.core();
    assert_eq!(
        core.workspace.chat(CHAT).unwrap().unwrap().device_id,
        host_device
    );

    runtime.shutdown().await;
}

/// Issue #436 §4: the machine name is one name. The pairing string's `name=`,
/// `/healthz`'s `name`, and the host's device row all come from
/// `local_device_name`, and none of them is the connection scope `"Local"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_host_names_itself_the_same_way_everywhere() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let name = server.device_name().to_owned();
    assert!(!name.trim().is_empty());
    assert_ne!(name, "Local", "a connection scope is not a machine name");

    // The string a person pastes carries the name.
    let pairing = server.pairing("127.0.0.1").to_string();
    assert!(
        pairing.contains("&name="),
        "the pairing string names the machine: {pairing}"
    );
    let parsed = zeron_sync::direct::Pairing::parse(&pairing).unwrap();
    assert_eq!(parsed.name.as_deref(), Some(name.as_str()));

    // `/healthz` names the same machine — the answer a discovery sweep reads.
    let identity = zeron_client::discovery::identify_host("127.0.0.1", server.port())
        .await
        .unwrap()
        .expect("a Crosspond host");
    assert_eq!(identity.name, name);
    assert_eq!(identity.port, server.port());

    // And the host's own registry row (what the Devices list shows) is the
    // same name, not a second source.
    let devices = runtime.core().workspace.read_devices().expect("device rows");
    let own = devices
        .iter()
        .find(|device| device.id == runtime.core().device_id)
        .expect("the host lists itself");
    assert_eq!(own.name, name);

    runtime.shutdown().await;
}

/// Issue #436 §4, over the app's own RPC surface: a person lists the devices a
/// host lets in, approves a waiting device, and revokes it — each with its own
/// bearer, so revoking one leaves the others paired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_approves_and_revokes_devices_through_the_rpc_surface() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs").clone();
    let rpc = zeron_rpc::memory_client(runtime.rpc_service_with_direct());

    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_DEVICES, json!({}))
        .await
        .expect("ListDirectDevices");
    assert_eq!(listed["listening"], true);
    assert_eq!(listed["port"], server.port());
    let host_entry = &listed["devices"][0];
    assert_eq!(host_entry["isHost"], true);
    assert_eq!(host_entry["name"], server.device_name());
    assert!(
        host_entry.get("token").is_none(),
        "the list says who is in, never what they hold"
    );
    assert_eq!(listed["requests"], json!([]));

    // A device with no bearer asks to be let in, then polls like a real one
    // (asking answers `202` at once; a click is safe because a device that
    // keeps polling is provably there).
    let ask = {
        let url = server.local_url();
        let fingerprint = server.fingerprint().to_owned();
        tokio::spawn(async move {
            let http = zeron_sync::direct::pinned_http_client(&fingerprint).unwrap();
            let first: serde_json::Value = http
                .post(format!("{url}/direct/pair-requests"))
                .json(&json!({ "name": "Wing's iPhone", "platform": "ios" }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let id = first["requestId"].as_str().expect("an ask id").to_owned();
            let secret = first["requestSecret"]
                .as_str()
                .expect("an ask secret")
                .to_owned();
            loop {
                let answer: serde_json::Value = http
                    .post(format!("{url}/direct/pair-requests"))
                    .json(&json!({
                        "name": "Wing's iPhone",
                        "requestId": id,
                        "requestSecret": secret,
                    }))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if answer["outcome"] != "pending" {
                    return answer;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let request_id = wait_for_request(&server, "Wing's iPhone").await;
    let waiting = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_DEVICES, json!({}))
        .await
        .expect("ListDirectDevices again");
    assert_eq!(waiting["requests"][0]["id"], request_id);
    assert_eq!(waiting["requests"][0]["name"], "Wing's iPhone");

    let approved = rpc
        .call(
            zeron_rpc::methods::RESOLVE_DIRECT_DEVICE,
            json!({ "requestId": request_id, "approve": true }),
        )
        .await
        .expect("approve");
    assert_eq!(approved["ok"], true);
    let answer = ask.await.unwrap();
    assert_eq!(answer["outcome"], "approved");
    let token = answer["token"].as_str().expect("a bearer").to_owned();
    assert_ne!(token, server.token(), "one bearer per device");

    // After approval it syncs, and it is listed by name.
    let phone_dir = tempfile::tempdir().unwrap();
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        token,
        server.fingerprint()
    );
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");
    let core = runtime.core();
    zeron_rpc::memory_client(core.rpc_service())
        .call(
            zeron_rpc::methods::MUTATE,
            json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
        )
        .await
        .expect("createChat");
    wait_for(
        || client.workspace().session(CHAT).is_some(),
        "the registry row on the approved device",
    )
    .await;
    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_DEVICES, json!({}))
        .await
        .expect("ListDirectDevices after approval");
    let names: Vec<&str> = listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| device["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"Wing's iPhone"), "{names:?}");

    // Revoke it: its own bearer stops, the host's keeps working, and the
    // list no longer has it.
    let device_id = answer["deviceId"].as_str().unwrap().to_owned();
    rpc.call(
        zeron_rpc::methods::RESOLVE_DIRECT_DEVICE,
        json!({ "deviceId": device_id }),
    )
    .await
    .expect("revoke");
    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_DEVICES, json!({}))
        .await
        .expect("ListDirectDevices after revoke");
    assert_eq!(listed["devices"].as_array().unwrap().len(), 1);
    let refused = zeron_sync::direct::pinned_http_client(server.fingerprint())
        .unwrap()
        .get(format!("{}/registry/local/rows?since=0", server.local_url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(refused, 401);

    client.shutdown();
    runtime.shutdown().await;
}

/// Pair one device by approval with an explicit platform, as the phone apps
/// do: the host mints a bearer for that device row and the device collects it.
async fn pair_device_with_platform(
    server: &zeron_sync::direct::DirectServer,
    name: &str,
    platform: Option<&str>,
) -> (String, String) {
    let http = zeron_sync::direct::pinned_http_client(server.fingerprint()).unwrap();
    let base = server.local_url();
    let first: serde_json::Value = http
        .post(format!("{base}/direct/pair-requests"))
        .json(&json!({ "name": name, "platform": platform }))
        .send()
        .await
        .expect("ask reaches host")
        .json()
        .await
        .expect("pending answer");
    assert_eq!(first["outcome"], json!("pending"), "{first}");
    let id = first["requestId"].as_str().expect("ask id").to_owned();
    let secret = first["requestSecret"].as_str().expect("ask secret").to_owned();
    let granted = server.approve_pairing(&id).expect("a fresh ask is approvable");
    let answer: serde_json::Value = http
        .post(format!("{base}/direct/pair-requests"))
        .json(&json!({ "name": name, "requestId": id, "requestSecret": secret }))
        .send()
        .await
        .expect("collect answer")
        .json()
        .await
        .expect("approved answer");
    assert_eq!(answer["outcome"], json!("approved"), "{answer}");
    let device_id = answer["deviceId"].as_str().expect("device id").to_owned();
    let token = answer["token"].as_str().expect("bearer").to_owned();
    assert_eq!(device_id, granted.id);
    (device_id, token)
}

/// Issue #660: a direct-paired phone's host RPCs cross the host's own pinned
/// `wss /device/ws` listener. `NewBotChat` works under the viewer guard, the
/// dial readiness probe works, and a local-only method is still refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_paired_phone_creates_a_bot_chat_and_is_refused_local_only_methods() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let host_device = runtime.core().device_id.clone();

    // A bot the person can press '+' on, living on the host.
    zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(
            zeron_rpc::methods::CREATE_BOT,
            json!({ "botId": "ada", "name": "Ada", "backend": { "harness": "mock" } }),
        )
        .await
        .expect("create_bot on the host");

    // A phone paired by approval on a mobile platform: viewer semantics.
    let (_phone_id, token) =
        pair_device_with_platform(server, "Wing's iPhone", Some("ios")).await;
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        token,
        server.fingerprint()
    );
    let phone_dir = tempfile::tempdir().unwrap();
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");

    // This is iOS's bot-row '+' path: Client -> LinkCache -> pinned direct
    // /device/ws -> host NewBotChat.
    let made = client
        .new_bot_conversation(&host_device, "ada", Some("From iPhone"))
        .await
        .expect("NewBotChat crosses the direct link");
    assert!(made.created, "the chat was newly made: {made:?}");
    let row = runtime
        .core()
        .workspace
        .chat(&made.chat_id)
        .expect("read host chat row")
        .expect("the host has the bot chat");
    assert_eq!(row.bot_id.as_deref(), Some("ada"));

    // The same direct pairing through LinkCache: its readiness probe
    // (ListHarnesses {readinessProbe: true}) crosses, ordinary ListHarnesses
    // crosses as a viewer, and a local-only method is refused by RelayGuard.
    let mut link_config = zeron_rpc::LinkCacheConfig::new(
        format!("https://127.0.0.1:{}", server.port()),
        Arc::new(zeron_rpc::StaticToken(token)),
    );
    link_config.direct_tls = Some(
        zeron_sync::direct::pinned_client_config(server.fingerprint()).unwrap(),
    );
    let links = zeron_rpc::LinkCache::new(link_config);
    let direct = links
        .client(&host_device)
        .await
        .expect("direct link + readiness probe");
    direct
        .call(zeron_rpc::methods::LIST_HARNESSES, json!({}))
        .await
        .expect("viewer may list harnesses");
    let refused = direct
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect_err("a local-only method is refused to a phone");
    let message = refused.to_string();
    assert!(
        message.contains("local IPC"),
        "refusal names local-only surface: {message}"
    );

    client.shutdown();
    runtime.shutdown().await;
}

/// The ask a device makes, waited for as a host's Settings would see it.
async fn wait_for_request(
    server: &zeron_sync::direct::DirectServer,
    name: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(request) = server
            .pending_pair_requests()
            .into_iter()
            .find(|request| request.name == name)
        {
            return request.id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no ask from {name} arrived"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
        assert!(
            client.workspace().session(CHAT).is_none(),
            "a wrong {label} read a row"
        );
    }
    for (_label, client, _dir) in clients.drain(..) {
        client.shutdown();
    }
    runtime.shutdown().await;
}

/// Settings → Devices asks the engine for this host's pairing string
/// (`GetDirectSync`) rather than reading `pairing.txt` or guessing the host:
/// the answer is the same string the file holds, built on the host the
/// listener was started advertising, and it is a peer's never — the string
/// carries the bearer the relay itself authenticates with.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pairing_string_is_answered_from_the_live_listener() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let server = runtime.direct_server().expect("direct listener runs");
    let client = zeron_rpc::memory_client(runtime.core().rpc_service());

    let answer = client
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["enabled"], json!(true), "{answer}");
    assert_eq!(answer["host"], json!("127.0.0.1"), "{answer}");
    assert_eq!(answer["port"], json!(server.port()), "{answer}");
    assert_eq!(
        answer["fingerprint"],
        json!(server.fingerprint()),
        "{answer}"
    );
    assert_eq!(answer["loopback"], json!(true), "{answer}");
    let pairing = answer["pairing"].as_str().expect("a pairing string");
    assert!(
        pairing.starts_with("crosspond-sync://127.0.0.1:"),
        "{pairing}"
    );

    // The same string the file holds: one source of truth, two ways to read it.
    let published = std::fs::read_to_string(
        zeron_sync::direct::pairing::material_dir(host_dir.path()).join("pairing.txt"),
    )
    .expect("the pairing file exists");
    assert_eq!(published.trim(), pairing);

    // A peer device never gets it back through the relay.
    assert!(zeron_rpc::peer_refused(
        zeron_rpc::methods::GET_DIRECT_SYNC,
        &json!({})
    ));
    runtime.shutdown().await;
}

/// With no listener there is nothing to copy: `enabled: false` and no string
/// (never a `crosspond-sync://` placeholder), so the row says how to turn it on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_listener_the_answer_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let config = host_config(dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let runtime = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles without a direct listener");
    let answer = zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["enabled"], json!(false), "{answer}");
    assert!(answer.get("pairing").is_none(), "{answer}");
    assert_eq!(answer["loopback"], json!(false), "{answer}");
    runtime.shutdown().await;
}

/// Settings → Devices' direct-sync toggle (issue #626): the explicit choice
/// is persisted, applied on the next start (no env setting), and leaves the
/// existing pin / devices.json / pairing.txt material intact across OFF and ON.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_direct_sync_toggle_persists_and_keeps_the_pairing_material() {
    let host_dir = tempfile::tempdir().unwrap();
    let material_dir = zeron_sync::direct::pairing::material_dir(host_dir.path());
    let read_material = || -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(&material_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        std::fs::read(entry.path()).ok().map(|bytes| (name, bytes))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let assemble_off_or_persisted = |config: EngineConfig| async move {
        let auth = Engine::build_auth(&config).await;
        let profile = Engine::resolve_profile(&config, &auth, WorkspaceScope::Local)
            .expect("a local profile");
        Engine::assemble_runtime(&config, auth, profile)
            .await
            .expect("engine assembles with or without a listener")
    };

    // First start: explicit config, so the material and pairing file exist.
    let defaults = zeron_engine::direct_sync::serve_config_defaults();
    let port = defaults.port;
    let host = assemble_off_or_persisted(host_config(host_dir.path(), Some(defaults))).await;
    let server = host.direct_server().expect("direct listener runs");
    assert_eq!(server.port(), port);
    let before = read_material();
    assert!(before.contains_key("pairing.txt"), "pairing.txt written");
    assert!(before.contains_key("devices.json"), "devices.json written");

    // Toggle ON explicitly (already running here): persists the choice.
    let rpc = zeron_rpc::memory_client(host.core().rpc_service());
    let answer = rpc
        .call(zeron_rpc::methods::SET_DIRECT_SYNC_ENABLED, json!({ "enabled": true }))
        .await
        .expect("SetDirectSyncEnabled answers");
    assert_eq!(answer["preference"], json!(true), "{answer}");
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["preference"], json!(true), "{answer}");
    assert_eq!(
        zeron_engine::direct_sync::DirectSyncSettings::load(host_dir.path()).enabled(),
        Some(true)
    );
    host.shutdown().await;
    drop(host);

    // Restart with no env setting and no explicit config: the persisted ON
    // starts the listener again, on the same port, with the same material.
    let host = assemble_off_or_persisted(host_config(host_dir.path(), None)).await;
    let restarted = host.direct_server().expect("persisted ON starts the listener");
    assert_eq!(restarted.port(), port);
    let status = host.direct_sync();
    assert!(status.enabled, "{status:?}");
    assert_eq!(status.preference, Some(true));
    assert_eq!(status.reason, None);
    assert_eq!(
        read_material(),
        before,
        "the same pin, devices.json and pairing.txt survive OFF/ON"
    );

    // Toggle OFF and restart: the listener stops, material remains intact.
    let rpc = zeron_rpc::memory_client(host.core().rpc_service());
    rpc.call(zeron_rpc::methods::SET_DIRECT_SYNC_ENABLED, json!({ "enabled": false }))
        .await
        .expect("SetDirectSyncEnabled false answers");
    host.shutdown().await;
    drop(host);

    let off = assemble_off_or_persisted(host_config(host_dir.path(), None)).await;
    assert!(off.direct_server().is_none(), "persisted OFF does not listen");
    let status = off.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(status.preference, Some(false));
    let rpc = zeron_rpc::memory_client(off.core().rpc_service());
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["enabled"], json!(false), "{answer}");
    assert!(answer.get("pairing").is_none(), "{answer}");
    assert_eq!(answer["preference"], json!(false), "{answer}");
    assert_eq!(read_material(), before, "toggling never rewrites pairing material");
    off.shutdown().await;
}

/// A taken port is not an assembly failure (issue #626): the runtime
/// continues without a listener, and `GetDirectSync` says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_direct_sync_port_stays_assembled_and_reports_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("hold a port");
    let port = blocker.local_addr().unwrap().port();
    let config = host_config(
        dir.path(),
        Some(
            zeron_engine::DirectServeConfig::new(port)
                .with_bind(zeron_engine::DirectBind::Loopback),
        ),
    );
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let runtime = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("assembly continues when the direct-sync port is taken");
    assert!(runtime.direct_server().is_none());
    let status = runtime.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(
        status.reason.as_deref(),
        Some(zeron_engine::direct_sync::REASON_PORT_IN_USE)
    );
    assert_eq!(status.port, Some(port));
    let answer = zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["enabled"], json!(false), "{answer}");
    assert_eq!(answer["reason"], json!("port_in_use"), "{answer}");
    assert_eq!(answer["port"], json!(port), "{answer}");
    assert!(answer.get("pairing").is_none(), "{answer}");
    runtime.shutdown().await;
    drop(blocker);
}

/// A persisted ON does not turn a viewer (a device with an existing paired
/// host) into a host (issue #626, #625): it keeps dialing its host and says
/// why it is not serving.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_persisted_on_does_not_make_a_viewer_a_host() {
    let dir = tempfile::tempdir().unwrap();
    let pairing = zeron_sync::direct::Pairing {
        host: "127.0.0.1".into(),
        port: 1,
        token: "fixture-not-a-real-token".into(),
        fingerprint: "a".repeat(64),
        name: Some("Studio".into()),
    };
    let mut book = zeron_engine::direct_hosts_book::HostBook::open(
        zeron_engine::direct_hosts_book::HostBook::path_for(dir.path(), None),
    );
    book.upsert(zeron_engine::direct_hosts_book::record_for(
        &pairing,
        Some("Studio".into()),
        Some("macos".into()),
        1,
    ))
    .unwrap();
    let mut pref = zeron_engine::direct_sync::DirectSyncSettings::load(dir.path());
    pref.set_enabled(true).unwrap();
    let config = host_config(dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let runtime = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("viewer assembles");
    assert!(
        runtime.direct_server().is_none(),
        "a viewer with an existing paired host must not become a host"
    );
    let status = runtime.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(status.preference, Some(true));
    assert_eq!(
        status.reason.as_deref(),
        Some(zeron_engine::direct_sync::REASON_VIEWER)
    );
    // Its host book is untouched.
    let after = zeron_engine::direct_hosts_book::HostBook::open(
        zeron_engine::direct_hosts_book::HostBook::path_for(dir.path(), None),
    );
    assert_eq!(after.active().map(|host| host.address), Some("127.0.0.1:1".into()));
    runtime.shutdown().await;
}

/// Issue #436 §3, over the app's own RPC surface: this device keeps the hosts
/// it paired with, switches between them, and forgets one — and a pairing
/// string is never handed back by a listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_keeps_its_hosts_switches_and_forgets_one() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let server = host.direct_server().expect("direct listener runs");
    let first = server.pairing("127.0.0.1").to_string();
    let first_port = server.port();

    // A second host, for a second row: its own data dir, its own listener.
    let second_dir = tempfile::tempdir().unwrap();
    let second_config = host_config(
        second_dir.path(),
        Some(zeron_engine::DirectServeConfig::new(0)
            .with_bind(zeron_engine::DirectBind::Loopback)),
    );
    let second_auth = Engine::build_auth(&second_config).await;
    let second_profile =
        Engine::resolve_profile(&second_config, &second_auth, WorkspaceScope::Local)
            .expect("a local profile");
    let second_host_runtime = Engine::assemble_runtime(&second_config, second_auth, second_profile)
        .await
        .expect("the second host assembles");
    let second_server = second_host_runtime
        .direct_server()
        .expect("the second listener runs");
    let second = second_server.pairing("127.0.0.1").to_string();
    let second_name = second_server.device_name().to_owned();

    // The viewer: its own engine, no listener, its own hosts book.
    let viewer_dir = tempfile::tempdir().unwrap();
    let config = host_config(viewer_dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let viewer = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("the viewer assembles");
    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());

    let empty = match rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
    {
        Ok(value) => value,
        Err(error) => panic!("ListDirectHosts: {error}"),
    };
    assert_eq!(empty["hosts"], json!([]));

    let added = rpc
        .call(
            zeron_rpc::methods::ADD_DIRECT_HOST,
            json!({ "pairing": first, "name": "Mac Studio", "platform": "macos" }),
        )
        .await
        .expect("AddDirectHost");
    assert_eq!(added["name"], "Mac Studio");
    assert_eq!(added["address"], format!("127.0.0.1:{first_port}"));
    assert_eq!(added["active"], json!(true), "the first host is the one worked with");
    assert!(
        added["seenAt"].as_u64().is_some(),
        "the host answered, so its row says when it was reached: {added}"
    );
    assert!(
        added.get("pairing").is_none() && added.get("token").is_none(),
        "a row never hands the bearer back: {added}"
    );
    let first_id = added["id"].as_str().unwrap().to_owned();

    let second_row = rpc
        .call(
            zeron_rpc::methods::ADD_DIRECT_HOST,
            json!({ "pairing": second, "name": "MacBook Air", "platform": "macos" }),
        )
        .await
        .expect("AddDirectHost again");
    let second_id = second_row["id"].as_str().unwrap().to_owned();
    assert_eq!(second_row["active"], json!(false), "the first host keeps the seat");

    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts again");
    assert_eq!(listed["hosts"].as_array().unwrap().len(), 2, "{listed}");
    assert_eq!(listed["active"], json!(first_id));
    for row in listed["hosts"].as_array().unwrap() {
        assert!(row.get("pairing").is_none(), "no credential in a row: {row}");
    }

    // Switching: the other one is what the next connection dials.
    rpc.call(
        zeron_rpc::methods::ACTIVATE_DIRECT_HOST,
        json!({ "id": second_id }),
    )
    .await
    .expect("ActivateDirectHost");
    let switched = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts after the switch");
    assert_eq!(switched["active"], json!(second_id));

    // Forgetting one takes its string with it and leaves the other.
    rpc.call(
        zeron_rpc::methods::REMOVE_DIRECT_HOST,
        json!({ "id": first_id }),
    )
    .await
    .expect("RemoveDirectHost");
    let left = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts after the removal");
    assert_eq!(left["hosts"].as_array().unwrap().len(), 1, "{left}");
    assert_eq!(left["active"], json!(second_id));

    // A string that is not a pairing is refused in words, not stored.
    assert!(
        rpc.call(
            zeron_rpc::methods::ADD_DIRECT_HOST,
            json!({ "pairing": "https://example.com" }),
        )
        .await
        .is_err(),
        "a non-pairing string must be refused"
    );

    // A pasted string with no `name=` still names the machine: the host's own
    // `/healthz` says it (issue #436 §4).
    let validated = rpc
        .call(
            zeron_rpc::methods::VALIDATE_DIRECT_PAIRING,
            json!({ "pairing": second_server.pairing("127.0.0.1").to_string() }),
        )
        .await
        .expect("ValidateDirectPairing");
    assert_eq!(validated["reachable"], json!(true), "{validated}");
    assert_eq!(
        validated["name"],
        json!(second_name),
        "a string with no name= takes the machine name the host answers"
    );

    // The book is this device's alone: a peer asking through the relay is
    // refused, because every row can dial a host.
    assert!(zeron_rpc::peer_refused(
        zeron_rpc::methods::LIST_DIRECT_HOSTS,
        &json!({})
    ));

    viewer.shutdown().await;
    second_host_runtime.shutdown().await;
    host.shutdown().await;
}

/// Issue #826: a device can switch back to local (this machine) over RPC
/// without forgetting its paired hosts, and startup then runs locally rather
/// than dialing a remote host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_can_work_locally_again_without_forgetting_its_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let one = zeron_sync::direct::Pairing {
        host: "127.0.0.1".into(),
        port: 1,
        token: "fixture-not-a-real-token".into(),
        fingerprint: "a".repeat(64),
        name: Some("Studio".into()),
    };
    let two = zeron_sync::direct::Pairing {
        host: "127.0.0.1".into(),
        port: 2,
        token: "fixture-not-a-real-token-either".into(),
        fingerprint: "b".repeat(64),
        name: Some("Air".into()),
    };
    let mut book = HostBook::open(HostBook::path_for(dir.path(), None));
    book.upsert(record_for(&one, Some("Studio".into()), Some("macos".into()), 1))
        .unwrap();
    book.upsert(record_for(&two, Some("Air".into()), Some("macos".into()), 2))
        .unwrap();
    let first_id = book.hosts()[0].id.clone();
    let second_id = book.hosts()[1].id.clone();
    assert_eq!(book.active().map(|host| host.id), Some(first_id.clone()));

    let config = host_config(dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let runtime = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles");
    let rpc = zeron_rpc::memory_client(runtime.core().rpc_service());

    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts");
    assert_eq!(listed["local"], json!(false), "{listed}");
    assert_eq!(listed["active"], json!(first_id));

    let local = rpc
        .call(zeron_rpc::methods::DEACTIVATE_DIRECT_HOST, json!({}))
        .await
        .expect("DeactivateDirectHost");
    assert_eq!(local["ok"], json!(true), "{local}");
    assert_eq!(local["local"], json!(true), "{local}");
    assert!(local["active"].is_null(), "{local}");

    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts after deactivate");
    assert_eq!(listed["local"], json!(true), "{listed}");
    assert!(listed.get("active").is_none_or(serde_json::Value::is_null), "{listed}");
    assert_eq!(listed["hosts"].as_array().unwrap().len(), 2, "hosts kept: {listed}");
    for row in listed["hosts"].as_array().unwrap() {
        assert_eq!(row["active"], json!(false), "no remote host active: {row}");
    }

    // Switching back to a paired host still works, and clears local mode.
    rpc.call(
        zeron_rpc::methods::ACTIVATE_DIRECT_HOST,
        json!({ "id": second_id }),
    )
    .await
    .expect("ActivateDirectHost");
    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts after reactivate");
    assert_eq!(listed["local"], json!(false), "{listed}");
    assert_eq!(listed["active"], json!(second_id));

    runtime.shutdown().await;
}

/// Issue #826: local mode is a real startup mode, not just UI state. With a
/// paired host in the book but local mode active, the engine runs as itself
/// (a local listener from the persisted ON) instead of being held as a viewer
/// and dialing the remote host; the paired hosts stay in the book.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_starts_as_local_even_with_paired_hosts_in_the_book() {
    let dir = tempfile::tempdir().unwrap();
    let pairing = zeron_sync::direct::Pairing {
        host: "127.0.0.1".into(),
        port: 1,
        token: "fixture-not-a-real-token".into(),
        fingerprint: "a".repeat(64),
        name: Some("Studio".into()),
    };
    let mut book = HostBook::open(HostBook::path_for(dir.path(), None));
    book.upsert(record_for(&pairing, Some("Studio".into()), Some("macos".into()), 1))
        .unwrap();
    book.deactivate().unwrap();
    let mut pref = zeron_engine::direct_sync::DirectSyncSettings::load(dir.path());
    pref.set_enabled(true).unwrap();
    pref.set_kind(zeron_engine::direct_sync::DirectSyncKind::Local).unwrap();
    let config = host_config(dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let runtime = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("local engine assembles");
    // (The host shell may export ZERON_DIRECT_SYNC* for a live listener, so a
    // port conflict is possible here; what local mode changes is that this
    // device is not held back as a viewer by the paired host in its book.)
    let status = runtime.direct_sync();
    assert_ne!(
        status.reason.as_deref(),
        Some(zeron_engine::direct_sync::REASON_VIEWER),
        "{status:?}"
    );
    assert_eq!(status.preference, Some(true), "{status:?}");
    let after = HostBook::open(HostBook::path_for(dir.path(), None));
    assert!(after.is_local());
    assert!(after.active().is_none());
    assert_eq!(after.hosts().len(), 1, "the paired host was kept");
    runtime.shutdown().await;
}

/// Issue #436 §3's review question: a host's own engine does not dial its book
/// (it serves), and it says so in the list, so a screen can say a switch waits
/// instead of looking done. A viewer does dial it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_says_its_host_book_is_not_what_it_dials() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let listed = zeron_rpc::memory_client(host.rpc_service_with_direct())
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts on a host");
    assert_eq!(listed["applies"], json!(false), "a host serves, it does not dial");

    let viewer_dir = tempfile::tempdir().unwrap();
    let config = host_config(viewer_dir.path(), None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    let viewer = Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("the viewer assembles");
    let listed = zeron_rpc::memory_client(viewer.core().rpc_service())
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts on a viewer");
    assert_eq!(listed["applies"], json!(true), "a viewer dials its active host");

    viewer.shutdown().await;
    host.shutdown().await;
}
