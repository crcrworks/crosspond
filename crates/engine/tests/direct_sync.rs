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

use base64::Engine as _;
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
use zeron_rpc::{LinkCache, LinkCacheConfig, StaticToken};
use zeron_sync::direct::Pairing;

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
        .expect("the local bot chat opens at once");
    assert!(made.created, "the chat was newly made: {made:?}");
    // The host call runs behind the open screen now (issue #1126); wait for
    // the same named chat to be created and completed on the host.
    wait_for(
        || {
            runtime
                .core()
                .workspace
                .chat(&made.chat_id)
                .expect("read host chat row")
                .is_some_and(|row| {
                    row.title.as_deref() == Some("From iPhone") && row.config.is_some()
                })
        },
        "the host has completed the bot chat",
    )
    .await;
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
    link_config.direct_device_id = Some(host_device.clone());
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

/// Issue #817: an approved paired desktop used as a viewer keeps the viewer
/// surface (not the engine-mesh peer allow-list): forwarded UI calls reach the
/// host, while local-only methods stay refused. Its own device id is still
/// attributed to the bearer, and `platform` no longer decides the role.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_paired_desktop_viewer_reaches_host_ui_rpc_but_not_local_only() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");

    // A second desktop pairs by approval, carrying its own engine id and its
    // computer platform, but no engine-peer intent: it is a viewer.
    let http = zeron_sync::direct::pinned_http_client(server.fingerprint()).unwrap();
    let base = server.local_url();
    let first: serde_json::Value = http
        .post(format!("{base}/direct/pair-requests"))
        .json(&json!({
            "name": "Second desktop",
            "platform": "macos",
            "deviceId": "viewer-desktop",
        }))
        .send()
        .await
        .expect("ask reaches host")
        .json()
        .await
        .expect("pending answer");
    assert_eq!(first["outcome"], json!("pending"), "{first}");
    let request_id = first["requestId"].as_str().expect("ask id").to_owned();
    let secret = first["requestSecret"].as_str().expect("ask secret").to_owned();
    let granted = server
        .approve_pairing(&request_id)
        .expect("a fresh ask is approvable");
    let answer: serde_json::Value = http
        .post(format!("{base}/direct/pair-requests"))
        .json(&json!({
            "name": "Second desktop",
            "platform": "macos",
            "deviceId": "viewer-desktop",
            "requestId": request_id,
            "requestSecret": secret,
        }))
        .send()
        .await
        .expect("collect answer")
        .json()
        .await
        .expect("approved answer");
    assert_eq!(answer["outcome"], json!("approved"), "{answer}");
    let device_id = answer["deviceId"].as_str().expect("device id").to_owned();
    let token = answer["token"].as_str().expect("bearer").to_owned();
    assert_eq!(device_id, "viewer-desktop");
    let paired = server
        .devices()
        .into_iter()
        .find(|device| device.id == device_id)
        .expect("the paired desktop row");
    assert_eq!(
        paired.role,
        zeron_sync::direct::DeviceWsRole::Viewer,
        "a computer paired as a viewer is not a mesh peer"
    );
    assert_eq!(granted.role, zeron_sync::direct::DeviceWsRole::Viewer);

    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        token,
        server.fingerprint()
    );

    // Forwarded from the viewer engine's RPC surface to the host: UI methods
    // that the engine-mesh peer allow-list refuses must pass as a viewer.
    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(viewer_dir.path(), &pairing, None, None);
    let viewer = assemble_viewer(viewer_dir.path()).await;
    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::LIST_MODELS,
        json!({ "harness": "mock", "targetDeviceId": host_device }),
    )
    .await
    .expect("ListModels crosses to the approved desktop viewer");
    rpc.call(
        zeron_rpc::methods::LIST_REPOS,
        json!({ "targetDeviceId": host_device }),
    )
    .await
    .expect("ListRepos crosses to the approved desktop viewer");
    rpc.call(
        zeron_rpc::methods::LIST_HARNESSES,
        json!({ "targetDeviceId": host_device }),
    )
    .await
    .expect("ordinary ListHarnesses crosses to the approved desktop viewer");
    for (method, params) in [
        (
            zeron_rpc::methods::RESPOND_INPUT,
            json!({
                "chatId": "no-such-chat",
                "requestId": "no-such-request",
                "answers": [],
                "targetDeviceId": host_device,
            }),
        ),
        (
            zeron_rpc::methods::READ_ATTACHMENT_CHUNK,
            json!({
                "uploadId": "no-such-upload",
                "seq": 0,
                "targetDeviceId": host_device,
            }),
        ),
    ] {
        if let Err(error) = rpc.call(method, params).await {
            let message = error.to_string();
            assert!(
                !message.contains("direct peer method list"),
                "{method} must pass the desktop viewer guard, not the mesh peer list: {message}"
            );
        }
    }

    // The same bearer directly through LinkCache: the desktop viewer is
    // served by RelayGuard, so local-only methods remain refused.
    let mut link_config = LinkCacheConfig::new(
        format!("https://127.0.0.1:{}", server.port()),
        Arc::new(StaticToken(token)),
    );
    link_config.direct_device_id = Some(host_device.clone());
    link_config.direct_tls = Some(
        zeron_sync::direct::pinned_client_config(server.fingerprint()).unwrap(),
    );
    link_config.direct_device_id = Some(host_device.clone());
    let links = LinkCache::new(link_config);
    let direct = links
        .client(&host_device)
        .await
        .expect("direct link + readiness probe");
    direct
        .call(zeron_rpc::methods::LIST_MODELS, json!({ "harness": "mock" }))
        .await
        .expect("desktop viewer may list models");
    let refused = direct
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect_err("a local-only method is refused to a desktop viewer");
    assert!(
        refused.to_string().contains("local IPC"),
        "refusal names local-only surface: {refused}"
    );

    viewer.shutdown().await;
    host.shutdown().await;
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

/// Issue #832: switching a viewer back to local mode must not keep showing
/// the remote host's bots from the registry snapshot the viewer cached, while
/// keeping this machine's own bots; switching back to the host shows its bots
/// again.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn switching_to_local_drops_the_remote_hosts_bots() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();
    let host_device = host.core().device_id.clone();

    zeron_rpc::memory_client(host.core().rpc_service())
        .call(
            zeron_rpc::methods::CREATE_BOT,
            json!({ "botId": "studio-bot", "name": "Studio Bot", "backend": { "harness": "mock" } }),
        )
        .await
        .expect("the host owns a bot");

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    wait_for(
        || {
            viewer
                .core()
                .workspace
                .bot("studio-bot")
                .ok()
                .flatten()
                .is_some_and(|bot| bot.device_id == host_device)
        },
        "the host's bot to reach the viewer's registry",
    )
    .await;
    zeron_rpc::memory_client(viewer.core().rpc_service())
        .call(
            zeron_rpc::methods::CREATE_BOT,
            json!({ "botId": "air-bot", "name": "Air Bot", "backend": { "harness": "mock" } }),
        )
        .await
        .expect("the viewer owns a local bot");

    // Switch the viewer back to this machine and restart it on the same data.
    HostBook::open(HostBook::path_for(viewer_dir.path(), None))
        .deactivate()
        .unwrap();
    viewer.shutdown().await;
    drop(viewer);
    let local = assemble_viewer(viewer_dir.path()).await;
    let listed = zeron_rpc::memory_client(local.core().rpc_service())
        .call(zeron_rpc::methods::LIST_BOTS, json!({}))
        .await
        .expect("ListBots after switching to local");
    let mut ids: Vec<String> = listed["bots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bot| bot["id"].as_str().map(str::to_owned))
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        ["air-bot".to_string(), "settings".to_string()],
        "local mode keeps this machine's own bots and drops the remote host's: {listed}"
    );

    // Switching back to the paired host restores that host's rows again.
    let host_id = HostBook::open(HostBook::path_for(viewer_dir.path(), None))
        .hosts()[0]
        .id
        .clone();
    HostBook::open(HostBook::path_for(viewer_dir.path(), None))
        .activate(&host_id)
        .unwrap();
    local.shutdown().await;
    drop(local);
    let viewer = assemble_viewer(viewer_dir.path()).await;
    wait_for(
        || {
            viewer
                .core()
                .workspace
                .bot("studio-bot")
                .ok()
                .flatten()
                .is_some_and(|bot| bot.device_id == host_device)
        },
        "the host's bot to return after switching back to the host",
    )
    .await;
    viewer.shutdown().await;
    host.shutdown().await;
}

/// Issue #832 with direct sync enabled: local mode starts its own listener
/// (a self-edge) and must still show only this machine's bots, not the remote
/// host's rows cached while it was a viewer.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn switching_to_local_with_a_listener_drops_the_remote_hosts_bots() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();
    let host_device = host.core().device_id.clone();
    zeron_rpc::memory_client(host.core().rpc_service())
        .call(
            zeron_rpc::methods::CREATE_BOT,
            json!({ "botId": "studio-bot", "name": "Studio Bot", "backend": { "harness": "mock" } }),
        )
        .await
        .expect("the host owns a bot");

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    wait_for(
        || viewer.core().workspace.bot("studio-bot").ok().flatten().is_some(),
        "the host's bot to reach the viewer's registry",
    )
    .await;
    HostBook::open(HostBook::path_for(viewer_dir.path(), None))
        .deactivate()
        .unwrap();
    viewer.shutdown().await;
    drop(viewer);

    let mut pref = zeron_engine::direct_sync::DirectSyncSettings::load(viewer_dir.path());
    pref.set_enabled(true).unwrap();
    pref.set_kind(zeron_engine::direct_sync::DirectSyncKind::Local).unwrap();
    let local = assemble_viewer(viewer_dir.path()).await;
    // Give the self-edge room a chance to sync anything it was handed.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let listed = zeron_rpc::memory_client(local.core().rpc_service())
        .call(zeron_rpc::methods::LIST_BOTS, json!({}))
        .await
        .expect("ListBots after switching to local with a listener");
    let ids: Vec<&str> = listed["bots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bot| bot["id"].as_str())
        .collect();
    assert!(
        !ids.contains(&"studio-bot"),
        "the remote host's bot must not return through the self-edge: {listed}"
    );
    local.shutdown().await;
    host.shutdown().await;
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

/// Put an approved pairing into a device's host book before engine assembly.
/// `device_id` is the host's engine id when known, or `None` to model a host
/// that was added while asleep (the id is learnt on the first direct dial).
fn put_pairing_in_book(
    dir: &std::path::Path,
    pairing: &str,
    device_id: Option<&str>,
    host_device_id: Option<&str>,
) {
    let parsed = Pairing::parse(pairing).expect("pairing parses");
    let mut record = record_for(
        &parsed,
        Some("Direct host".into()),
        Some(std::env::consts::OS.into()),
        1,
    );
    record.device_id = device_id.map(str::to_owned);
    record.host_device_id = host_device_id.map(str::to_owned);
    HostBook::open(HostBook::path_for(dir, None))
        .upsert(record)
        .expect("host book write");
}

async fn assemble_viewer(dir: &std::path::Path) -> EngineRuntime {
    let config = host_config(dir, None);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("viewer assembles")
}

/// Issue #816: a `pairing_host` viewer must carry a direct-TLS `LinkCache`
/// even though it hosts no edge, so `targetDeviceId` uploads reach the host
/// it paired with (using the host's own viewer pairing, as a person pasting
/// the host's string does).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_viewer_wires_a_direct_link_cache_and_forwards_uploads() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    // The real viewer shape: the host's own pairing string, whose /direct/self
    // identity is `host` plus the host machine's own device id.
    let pairing = server.pairing("127.0.0.1").to_string();

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    assert!(
        viewer.core().links().is_some(),
        "pairing_host must wire a LinkCache for targetDeviceId forwarding"
    );
    assert!(
        !viewer
            .core()
            .peer_links()
            .expect("peer links")
            .has_peer(&host_device),
        "the pasted viewer row is not a peer entry"
    );
    // The viewer row says it is not a peer and names the host's engine id, so
    // the UI can say a peer pairing is needed instead of claiming it runs an
    // engine (issue #1200).
    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    let listed = rpc
        .call(zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("ListDirectHosts on the viewer");
    let row = listed["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .find(|host| host["hostDeviceId"] == json!(host_device))
        .expect("the viewer row carries the host's engine id");
    assert_eq!(row["peer"], json!(false), "{row}");
    assert_eq!(row["runsEngine"], json!(false), "{row}");
    assert!(row.get("deviceId").is_none(), "{row}");

    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::UPLOAD_CHUNK,
        json!({
            "uploadId": "viewer-upload-1",
            "seq": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(b"image-bytes"),
            "targetDeviceId": host_device,
        }),
    )
    .await
    .expect("UploadChunk crosses the direct LinkCache to the host");
    let committed = rpc
        .call(
            zeron_rpc::methods::UPLOAD_COMMIT,
            json!({
                "uploadId": "viewer-upload-1",
                "fileName": "photo.png",
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("UploadCommit crosses the direct LinkCache to the host");
    let path = committed["path"].as_str().expect("host path");
    assert!(
        std::path::Path::new(path).is_file(),
        "the file landed on the host: {path}"
    );
    assert!(
        std::path::Path::new(path).starts_with(host_dir.path()),
        "the path is the host's own uploads dir, not the viewer's: {path}"
    );

    viewer.shutdown().await;
    host.shutdown().await;
}

/// Issue #816: a direct host has no `LinkCache`, so `forward` must fall back
/// to `peer_links`; and when the host book never learnt the peer's device id,
/// the first authenticated `/direct/self` read learns it and the upload still
/// lands on the Peer-guarded host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_forwards_uploads_over_peer_links_and_learns_an_unknowing_book_row() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let approved = server
        .file_pairing_ask("Peer desktop", "peer-device")
        .await
        .expect("the host pairs the peer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let peer_dir = tempfile::tempdir().unwrap();
    // Added before the host was awake: the book row has no device id yet.
    put_pairing_in_book(peer_dir.path(), &pairing, None, None);
    let peer = assemble_host(peer_dir.path()).await;
    assert!(
        peer.core().links().is_none(),
        "a direct host serves its own listener and has no edge LinkCache"
    );
    let links = peer.core().peer_links().expect("peer links");
    assert!(!links.has_peer(&host_device), "the id was not learnt yet");
    assert!(links.has_unlearnt(), "the unlearnt row is a fallback candidate");

    let rpc = zeron_rpc::memory_client(peer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::UPLOAD_CHUNK,
        json!({
            "uploadId": "peer-upload-1",
            "seq": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(b"peer-bytes"),
            "targetDeviceId": host_device,
        }),
    )
    .await
    .expect("forward falls back to peer links");
    let committed = rpc
        .call(
            zeron_rpc::methods::UPLOAD_COMMIT,
            json!({
                "uploadId": "peer-upload-1",
                "fileName": "attachment.bin",
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("UploadCommit falls back to peer links");
    let path = committed["path"].as_str().expect("host path");
    assert!(std::path::Path::new(path).is_file(), "{path}");
    assert!(
        std::path::Path::new(path).starts_with(host_dir.path()),
        "{path}"
    );
    assert!(
        links.has_peer(&host_device),
        "the dial learnt and saved the host's device id"
    );
    assert!(
        zeron_rpc::peer_allowed(zeron_rpc::methods::UPLOAD_CHUNK, &json!({})),
        "the direct peer guard allows UploadChunk"
    );
    assert!(
        zeron_rpc::peer_allowed(zeron_rpc::methods::UPLOAD_COMMIT, &json!({})),
        "the direct peer guard allows UploadCommit"
    );

    peer.shutdown().await;
    host.shutdown().await;
}

/// Issue #813: an edge-less engine with peer links must persist the wake job
/// (`nudge_remote_host`), start the delivery loop even though `peer_links` was
/// wired after `DocHost::new`, learn an unlearnt book row, and wake the host
/// with `NudgeChat` RPC rather than HTTP.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edge_less_engine_delivers_a_remote_wake_over_nudge_chat() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let approved = server
        .file_pairing_ask("Edge-less desktop", "edgeless-device")
        .await
        .expect("the host pairs the peer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let peer_dir = tempfile::tempdir().unwrap();
    // Assembled with no edge, no listener and no host yet: DocHost::new had
    // nothing to start a wake loop for.
    let peer = assemble_viewer(peer_dir.path()).await;
    assert!(peer.core().links().is_none(), "no edge LinkCache");
    // The host is in the book only afterwards, still with an unlearnt id.
    put_pairing_in_book(peer_dir.path(), &pairing, None, None);
    peer.core()
        .workspace
        .create_chat(CHAT, None, Some(&host_device), None, None)
        .expect("remote chat row");

    peer.core()
        .doc_host
        .retry_delivery(CHAT)
        .expect("retry kicks the remote wake");
    let store = peer.core().doc_host.store().clone();
    assert!(
        store
            .sync_job_version(CHAT, "remote-wake")
            .expect("read wake job")
            .is_some(),
        "nudge_remote_host persists the wake even with edge None"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while store
        .sync_job_version(CHAT, "remote-wake")
        .expect("read wake job")
        .is_some()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the wake loop never started or never delivered NudgeChat"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        HostBook::open(HostBook::path_for(peer_dir.path(), None))
            .peer_pairing(&host_device)
            .is_some(),
        "the wake dial learnt the host's device id"
    );

    peer.shutdown().await;
    host.shutdown().await;
}

/// Issue #813's paired-host variant: a viewer whose edge is a paired host has
/// no HTTP `/device/{target}/nudge` route to fall back to. Its wake goes as
/// `NudgeChat` over the direct LinkCache, even when the host book's row is the
/// host's own viewer pairing (not a keyed peer).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_host_viewer_wakes_with_nudge_chat_not_the_missing_http_route() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    assert!(viewer.core().links().is_some(), "paired host LinkCache");
    viewer
        .core()
        .workspace
        .create_chat(CHAT, None, Some(&host_device), None, None)
        .expect("remote chat row");

    viewer
        .core()
        .doc_host
        .retry_delivery(CHAT)
        .expect("retry kicks the remote wake");
    let store = viewer.core().doc_host.store().clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while store
        .sync_job_version(CHAT, "remote-wake")
        .expect("read wake job")
        .is_some()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake retried the missing HTTP nudge route instead of NudgeChat RPC"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    viewer.shutdown().await;
    host.shutdown().await;
}

/// Warning 5 regression: a direct paired-host LinkCache must not be used to
/// route a call addressed to some other device id to the paired host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forward_does_not_misroute_another_device_to_the_paired_host() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    let error = rpc
        .call(
            zeron_rpc::methods::UPLOAD_CHUNK,
            json!({
                "uploadId": "wrong-target-1",
                "seq": 0,
                "data": base64::engine::general_purpose::STANDARD.encode(b"wrong"),
                "targetDeviceId": "device-elsewhere",
            }),
        )
        .await
        .expect_err("a direct cache for host B must not route device C");
    assert!(
        error.to_string().contains("remote routing unavailable"),
        "got: {error}"
    );
    let stray = host
        .core()
        .uploads
        .dir()
        .join("wrong-ta-wrong.bin");
    assert!(!stray.exists(), "the paired host never received the misrouted bytes");

    viewer.shutdown().await;
    host.shutdown().await;
}

/// Warning 4 regression: a host's own viewer pairing (`host` bearer, id never
/// learnt yet) must stay a viewer row. Its `/direct/self` answer is recorded,
/// but it is never classified as an engine peer for the host's real device id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unlearnt_viewer_pairing_is_not_learned_as_a_peer() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    let peer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(peer_dir.path(), &pairing, None, None);
    let peer = assemble_host(peer_dir.path()).await;
    let rpc = zeron_rpc::memory_client(peer.core().rpc_service());
    let refused = rpc
        .call(
            zeron_rpc::methods::UPLOAD_CHUNK,
            json!({
                "uploadId": "viewer-as-peer-1",
                "seq": 0,
                "data": base64::engine::general_purpose::STANDARD.encode(b"no"),
                "targetDeviceId": host_device,
            }),
        )
        .await;
    assert!(refused.is_err(), "a viewer pairing is not a peer link: {refused:?}");
    let book = HostBook::open(HostBook::path_for(peer_dir.path(), None));
    let record = book.active().expect("the host row");
    assert_eq!(
        record.device_id.as_deref(),
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        "the viewer identity is recorded as `host`, not the engine id"
    );
    assert_eq!(record.host_device_id.as_deref(), Some(host_device.as_str()));
    assert!(
        book.peer_pairing(&host_device).is_none(),
        "the peer lookup keeps viewer rows out"
    );
    assert!(
        !peer
            .core()
            .peer_links()
            .expect("peer links")
            .has_peer(&host_device)
    );

    peer.shutdown().await;
    host.shutdown().await;
}

/// Blocker 1 / Warning 5 regression: when the configured cache fails, forward
/// falls through to the unlearnt peer fallback and the upload still lands on
/// the peer host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forward_falls_back_from_a_failing_cache_to_peer_links() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let approved = server
        .file_pairing_ask("Fallback peer", "fallback-device")
        .await
        .expect("the host pairs the peer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let peer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(peer_dir.path(), &pairing, None, None);
    let peer = assemble_host(peer_dir.path()).await;
    // A configured cache that points at a dead address and fails to dial.
    let mut config = LinkCacheConfig::new(
        "http://127.0.0.1:9",
        Arc::new(StaticToken("dead-edge".into())),
    );
    config.probe_timeout = Duration::from_millis(200);
    config.cooldown_base = Duration::from_millis(10);
    config.cooldown_max = Duration::from_millis(50);
    peer.core().set_links(LinkCache::new(config));

    let rpc = zeron_rpc::memory_client(peer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::UPLOAD_CHUNK,
        json!({
            "uploadId": "fallback-cache-1",
            "seq": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(b"fallback"),
            "targetDeviceId": host_device,
        }),
    )
    .await
    .expect("the failing cache falls back to peer links");
    let committed = rpc
        .call(
            zeron_rpc::methods::UPLOAD_COMMIT,
            json!({
                "uploadId": "fallback-cache-1",
                "fileName": "fallback.bin",
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("commit falls back to peer links");
    let path = committed["path"].as_str().expect("host path");
    assert!(std::path::Path::new(path).is_file(), "{path}");
    assert!(std::path::Path::new(path).starts_with(host_dir.path()), "{path}");

    peer.shutdown().await;
    host.shutdown().await;
}

/// Warning 6 regression: queued `pending://` attachment bytes transfer over
/// the peer link when the sender has no edge LinkCache.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_pending_attachment_transfers_over_peer_links() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let approved = server
        .file_pairing_ask("Attachment peer", "attachment-device")
        .await
        .expect("the host pairs the peer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let peer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(peer_dir.path(), &pairing, Some(&host_device), Some(&host_device));
    let peer = assemble_host(peer_dir.path()).await;
    host.core()
        .workspace
        .create_chat(CHAT, None, Some(&host_device), None, None)
        .expect("host chat row");
    wait_for(
        || peer.core().workspace.chat(CHAT).ok().flatten().is_some(),
        "the remote chat row on the peer",
    )
    .await;

    let upload_id = "attpeer1";
    let file_name = "photo.png";
    let bytes = b"\x89PNG\r\n\x1a\npeer-image";
    peer.core()
        .uploads
        .append(
            upload_id,
            &base64::engine::general_purpose::STANDARD.encode(bytes),
            Some(0),
        )
        .expect("stage attachment");
    peer.core()
        .uploads
        .commit(upload_id, file_name)
        .expect("commit locally");

    let rpc = zeron_rpc::memory_client(peer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::QUEUE_MESSAGE,
        json!({
            "chatId": CHAT,
            "text": "look at this",
            "attachments": ["pending://attpeer1/photo.png"],
            "transfers": [{ "uploadId": upload_id, "fileName": file_name }],
            "holdForTurnEnd": true,
        }),
    )
    .await
    .expect("queue the pending attachment row");

    let landed = host.core().uploads.dir().join("attpeer1-photo.png");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !landed.is_file() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pending attachment never crossed the peer link"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(std::fs::read(&landed).expect("read landed file"), bytes);

    peer.shutdown().await;
    host.shutdown().await;
}

/// Warning 6 regression: the peer relay command road works when the peer is a
/// direct host (no LinkCache) and the chat is on legacy s2 (so the chat2 early
/// return does not bypass the escort).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_relays_over_peer_links_when_rows_are_dark() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let approved = server
        .file_pairing_ask("Relay peer", "relay-device")
        .await
        .expect("the host pairs the peer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let peer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(peer_dir.path(), &pairing, Some(&host_device), Some(&host_device));
    let peer = assemble_host(peer_dir.path()).await;
    host.core()
        .workspace
        .create_chat(CHAT, None, Some(&host_device), None, None)
        .expect("host chat row");
    host.core()
        .workspace
        .set_chat_room_gen(CHAT, 1)
        .expect("legacy s2 chat");
    wait_for(
        || {
            peer.core()
                .workspace
                .chat(CHAT)
                .ok()
                .flatten()
                .is_some_and(|chat| !chat.on_chat2())
        },
        "the legacy s2 chat row on the peer",
    )
    .await;
    peer.core().workspace.upsert_device_row(&zeron_proto::Device {
        id: host_device.clone(),
        name: "Host".into(),
        platform: "linux".into(),
        last_seen_at: Some(chrono::Utc::now()),
        created_at: None,
        version: Some("0.3.21".into()),
        cursor_sdk_version: None,
        capabilities: zeron_proto::capabilities::current(),
    });

    let command = SessionCommandPayload::Run {
        request: RunRequest {
            reply_to: None,
            mcp: None,
            prompt: "relayed over peer".into(),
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
        message_id: "msg-peer-relay-1".into(),
    };
    zeron_rpc::memory_client(peer.core().rpc_service())
        .call(
            zeron_rpc::methods::QUEUE_COMMAND,
            json!({ "chatId": CHAT, "command": command }),
        )
        .await
        .expect("queue command for relay escort");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let landed = host
            .core()
            .doc_host
            .open(CHAT)
            .ok()
            .and_then(|handle| handle.doc().read_entries().ok())
            .unwrap_or_default()
            .iter()
            .any(|entry| {
                entry.role == MessageRole::User
                    && entry.parts.iter().any(|part| {
                        matches!(
                            part,
                            zeron_doc::MessagePart::Text { text, .. }
                                if text.contains("relayed over peer")
                        )
                    })
            });
        if landed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the relayed command never reached the peer host"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    peer.shutdown().await;
    host.shutdown().await;
}
/// Blocker 1 regression: `dial_device` tries an exact peer first, then falls
/// back to the configured cache when that peer dial fails (not only when a
/// peer row is absent).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dial_device_falls_back_to_the_link_cache_after_a_stale_peer_row_fails() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    // A second row claims this device id as a peer, but its endpoint is dead:
    // the exact peer dial fails and the direct LinkCache must still answer.
    let stale = Pairing {
        host: "127.0.0.1".into(),
        port: 1,
        token: server.token(),
        fingerprint: server.fingerprint().to_owned(),
        name: Some("Stale peer".into()),
    };
    let mut stale_record = record_for(
        &stale,
        Some("Stale peer".into()),
        Some(std::env::consts::OS.into()),
        2,
    );
    stale_record.device_id = Some(host_device.clone());
    stale_record.host_device_id = Some(host_device.clone());
    HostBook::open(HostBook::path_for(viewer_dir.path(), None))
        .upsert(stale_record)
        .expect("stale peer row");

    let viewer = assemble_viewer(viewer_dir.path()).await;
    assert!(
        viewer
            .core()
            .peer_links()
            .expect("peer links")
            .has_peer(&host_device),
        "the stale row is an exact peer row"
    );
    assert!(viewer.core().links().is_some(), "the direct cache is wired");
    let client = viewer
        .core()
        .dial_device(&host_device)
        .await
        .expect("peer failure falls back to the direct LinkCache");
    let answer = client
        .call(zeron_rpc::methods::LOCAL_DEVICE, json!({}))
        .await
        .expect("the fallback link reaches the host");
    assert_eq!(answer["deviceId"], json!(host_device));

    viewer.shutdown().await;
    host.shutdown().await;
}
/// Blocker regression: a `pairing_host` viewer booted while its host is offline
/// has `direct_device_id = None`. When the host comes back later, the lazy
/// `/direct/self` refresh must resolve the host id and route through the
/// direct cache without restarting the viewer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pairing_host_viewer_learns_an_offline_host_after_boot() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let port = server.port();
    let pairing = server.pairing("127.0.0.1").to_string();

    let viewer_dir = tempfile::tempdir().unwrap();
    // The older book shape: device_id was learnt as `host`, but the host
    // machine's own id was not recorded. The host is offline at boot.
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        None,
    );
    host.shutdown().await;
    drop(host);
    let viewer = assemble_viewer(viewer_dir.path()).await;
    assert!(viewer.core().links().is_some(), "the direct cache is wired");

    // The host comes back on the same port/data dir; no viewer restart.
    let host = assemble_host_on(host_dir.path(), port).await;
    assert_eq!(host.core().device_id, host_device);

    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::UPLOAD_CHUNK,
        json!({
            "uploadId": "lazy-old-book-1",
            "seq": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(b"late-host"),
            "targetDeviceId": host_device,
        }),
    )
    .await
    .expect("the viewer lazily refreshes the host device id and routes");
    let committed = rpc
        .call(
            zeron_rpc::methods::UPLOAD_COMMIT,
            json!({
                "uploadId": "lazy-old-book-1",
                "fileName": "late.bin",
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("commit routes after lazy refresh");
    let path = committed["path"].as_str().expect("host path");
    assert!(std::path::Path::new(path).is_file(), "{path}");
    assert!(std::path::Path::new(path).starts_with(host_dir.path()), "{path}");

    let book = HostBook::open(HostBook::path_for(viewer_dir.path(), None));
    let record = book.active().expect("the viewer host row");
    assert_eq!(
        record.host_device_id.as_deref(),
        Some(host_device.as_str()),
        "the lazy refresh persisted the host machine id"
    );

    viewer.shutdown().await;
    host.shutdown().await;
}

/// Blocker regression: an unlearnt approved-peer book row while the host is
/// offline at boot is resolved later from `/direct/self`, saved, and used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pairing_host_viewer_learns_an_unlearnt_host_row_after_boot() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    let port = server.port();
    let approved = server
        .file_pairing_ask("Viewer desktop lazy", "lazy-viewer-device")
        .await
        .expect("the host pairs the viewer");
    let pairing = format!(
        "crosspond-sync://127.0.0.1:{}?token={}&pin={}",
        server.port(),
        approved.token,
        server.fingerprint()
    );

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(viewer_dir.path(), &pairing, None, None);
    host.shutdown().await;
    drop(host);
    let viewer = assemble_viewer(viewer_dir.path()).await;

    let host = assemble_host_on(host_dir.path(), port).await;
    assert_eq!(host.core().device_id, host_device);

    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::UPLOAD_CHUNK,
        json!({
            "uploadId": "lazy-unlearnt-1",
            "seq": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(b"unlearnt"),
            "targetDeviceId": host_device,
        }),
    )
    .await
    .expect("the viewer learns the unlearnt host row and routes");
    let committed = rpc
        .call(
            zeron_rpc::methods::UPLOAD_COMMIT,
            json!({
                "uploadId": "lazy-unlearnt-1",
                "fileName": "unlearnt.bin",
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("commit routes after learn");
    let path = committed["path"].as_str().expect("host path");
    assert!(std::path::Path::new(path).is_file(), "{path}");
    assert!(std::path::Path::new(path).starts_with(host_dir.path()), "{path}");

    let book = HostBook::open(HostBook::path_for(viewer_dir.path(), None));
    assert!(
        book.peer_pairing(&host_device).is_some(),
        "the row was learnt and keyed by the host device id"
    );

    viewer.shutdown().await;
    host.shutdown().await;
}

/// Warning regression: a failing configured cache's error must survive the
/// final unlearnt-peer fallback (which may report `not a peer`), so the caller
/// still sees the real transport failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failing_cache_error_is_not_masked_by_the_unlearnt_peer_fallback() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    // Host's own viewer pairing, stored as an unlearnt row in the sender's book.
    let pairing = server.pairing("127.0.0.1").to_string();

    let peer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(peer_dir.path(), &pairing, None, None);
    let peer = assemble_host(peer_dir.path()).await;
    let mut config = LinkCacheConfig::new(
        "http://127.0.0.1:9",
        Arc::new(StaticToken("dead-edge".into())),
    );
    config.probe_timeout = Duration::from_millis(200);
    config.cooldown_base = Duration::from_millis(10);
    config.cooldown_max = Duration::from_millis(50);
    peer.core().set_links(LinkCache::new(config));

    let rpc = zeron_rpc::memory_client(peer.core().rpc_service());
    let error = rpc
        .call(
            zeron_rpc::methods::UPLOAD_CHUNK,
            json!({
                "uploadId": "error-keep-1",
                "seq": 0,
                "data": base64::engine::general_purpose::STANDARD.encode(b"x"),
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect_err("both the dead cache and the viewer row fail");
    let text = error.to_string();
    assert!(
        !text.contains("is not a peer") && !text.contains("not a peer"),
        "the cache failure was overwritten by the unlearnt fallback: {text}"
    );

    peer.shutdown().await;
    host.shutdown().await;
}

/// A fake `smolvm` for the desktop host: records calls and answers the
/// lifecycle commands so the supervisor can make a machine ready without a VM.
fn desktop_fake_smolvm(dir: &std::path::Path) -> std::path::PathBuf {
    let script = dir.join("smolvm");
    let log = dir.join("calls.log");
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
    script
}

/// Just enough RFB on loopback for a screenshot, live stream and input: the
/// version handshake, security type None, one full Raw update per request.
fn fake_rfb(port: u16, width: u16, height: u16) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).expect("bind fake RFB");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let _ = stream.write_all(b"RFB 003.008\n");
                let mut version = [0u8; 12];
                if stream.read_exact(&mut version).is_err() {
                    return;
                }
                let _ = stream.write_all(&[1, 1]);
                let mut chosen = [0u8; 1];
                if stream.read_exact(&mut chosen).is_err() || chosen[0] != 1 {
                    return;
                }
                let _ = stream.write_all(&[0, 0, 0, 0]);
                let mut shared = [0u8; 1];
                if stream.read_exact(&mut shared).is_err() {
                    return;
                }
                let mut init = Vec::new();
                init.extend_from_slice(&width.to_be_bytes());
                init.extend_from_slice(&height.to_be_bytes());
                init.extend_from_slice(&[0u8; 16]);
                init.extend_from_slice(&0u32.to_be_bytes());
                if stream.write_all(&init).is_err() {
                    return;
                }
                loop {
                    let mut kind = [0u8; 1];
                    if stream.read_exact(&mut kind).is_err() {
                        return;
                    }
                    match kind[0] {
                        0 => {
                            // SetPixelFormat: padding + 16-byte pixel format.
                            let mut skip = [0u8; 19];
                            if stream.read_exact(&mut skip).is_err() {
                                return;
                            }
                        }
                        2 => {
                            let mut header = [0u8; 3];
                            if stream.read_exact(&mut header).is_err() {
                                return;
                            }
                            let count = u16::from_be_bytes([header[1], header[2]]);
                            let mut skip = vec![0u8; usize::from(count) * 4];
                            if stream.read_exact(&mut skip).is_err() {
                                return;
                            }
                        }
                        3 => {
                            let mut request = [0u8; 9];
                            if stream.read_exact(&mut request).is_err() {
                                return;
                            }
                            let mut update = vec![0, 0, 0, 1];
                            update.extend_from_slice(&0u16.to_be_bytes());
                            update.extend_from_slice(&0u16.to_be_bytes());
                            update.extend_from_slice(&width.to_be_bytes());
                            update.extend_from_slice(&height.to_be_bytes());
                            update.extend_from_slice(&0i32.to_be_bytes());
                            update.extend_from_slice(
                                &vec![7, 8, 9, 255]
                                    .into_iter()
                                    .cycle()
                                    .take(usize::from(width) * usize::from(height) * 4)
                                    .collect::<Vec<u8>>(),
                            );
                            if stream.write_all(&update).is_err() {
                                return;
                            }
                        }
                        4 => {
                            let mut skip = [0u8; 7];
                            if stream.read_exact(&mut skip).is_err() {
                                return;
                            }
                        }
                        5 => {
                            let mut skip = [0u8; 5];
                            if stream.read_exact(&mut skip).is_err() {
                                return;
                            }
                        }
                        6 => {
                            let mut header = [0u8; 7];
                            if stream.read_exact(&mut header).is_err() {
                                return;
                            }
                            let len = u32::from_be_bytes([
                                header[3], header[4], header[5], header[6],
                            ]);
                            let mut skip = vec![0u8; len as usize];
                            if stream.read_exact(&mut skip).is_err() {
                                return;
                            }
                        }
                        _ => return,
                    }
                }
            });
        }
    });
}

/// Issue #819: a desktop viewer paired as a viewer opens the live machine a
/// remote chat hosts. The engine forwards each desktop call over the direct
/// viewer link (RelayGuard, not the narrower peer list); the host's own
/// supervisor mints and spends the ticket, and WatchDesktop/DesktopFrames stream
/// back through the same route.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_viewer_drives_a_desktop_hosted_by_its_paired_host() {
    let host_dir = tempfile::tempdir().unwrap();
    // Configure the fake runtime before the engine boots: boot's orphan reaper
    // resolves the runtime, and without an explicit `smolvm` there it would
    // start fetching the pinned release in the background.
    let fake = tempfile::tempdir().unwrap();
    let script = desktop_fake_smolvm(fake.path());
    let helper = fake.path().join("zeron-atspi-helper");
    std::fs::write(&helper, b"helper").unwrap();
    let port = (5902..5940)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .expect("a low free display port");
    let settings = zeron_desktop::DesktopSettings {
        smolvm: script.display().to_string(),
        display: "320x240".into(),
        vnc_base_port: port,
        ..Default::default()
    };
    std::fs::write(
        zeron_desktop::DesktopSettings::path(host_dir.path()),
        serde_json::to_vec_pretty(&settings).unwrap(),
    )
    .unwrap();

    let host = assemble_host(host_dir.path()).await;
    let host_device = host.core().device_id.clone();
    let server = host.direct_server().expect("direct listener runs");
    // The host's own pairing string: a viewer pairing, so the direct link gets
    // the edge relay's surface rather than the narrow engine-peer list.
    let pairing = server.pairing("127.0.0.1").to_string();
    host.core()
        .workspace
        .create_chat(CHAT, None, Some(&host_device), None, None)
        .expect("host chat row");
    host.core()
        .desktops
        .install_shipped_helper(Some(&helper))
        .unwrap();
    host.core().desktops.without_display_probe();
    host.core()
        .desktops
        .ensure(CHAT, false)
        .await
        .expect("host machine ready");
    let machine = host.core().desktops.get(CHAT).await.expect("machine row");
    assert_eq!(machine.vnc_port, port);
    fake_rfb(port, 320, 240);

    let viewer_dir = tempfile::tempdir().unwrap();
    put_pairing_in_book(
        viewer_dir.path(),
        &pairing,
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        Some(&host_device),
    );
    let viewer = assemble_viewer(viewer_dir.path()).await;
    // The viewer knows the chat row and its device, as the zgx viewer reads it
    // to choose `targetDeviceId`.
    wait_for(
        || viewer.core().workspace.chat(CHAT).ok().flatten().is_some(),
        "the host's chat row on the viewer",
    )
    .await;
    let row = viewer.core().workspace.chat(CHAT).unwrap().unwrap();
    assert_eq!(row.device_id, host_device);
    let rpc = zeron_rpc::memory_client(viewer.core().rpc_service());
    let target = json!({ "targetDeviceId": host_device });

    let status = rpc
        .call(
            zeron_rpc::methods::DESKTOP_STATUS,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopStatus forwards to the host");
    assert_eq!(status["owner"], CHAT, "{status}");
    assert_eq!(status["state"], "ready", "{status}");
    assert_eq!(status["size"], json!([320, 240]), "{status}");

    let machines = rpc
        .call(
            zeron_rpc::methods::DESKTOP_MACHINES,
            target.clone(),
        )
        .await
        .expect("DesktopMachines forwards to the host");
    assert!(
        machines
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["owner"] == CHAT),
        "{machines}"
    );

    let runtime = rpc
        .call(zeron_rpc::methods::DESKTOP_RUNTIME, target.clone())
        .await
        .expect("DesktopRuntime forwards to the host");
    assert_eq!(runtime["state"], "override", "{runtime}");

    let ticket = rpc
        .call(
            zeron_rpc::methods::DESKTOP_TICKET,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopTicket is minted on the host");
    assert_eq!(ticket["owner"], CHAT, "{ticket}");
    assert_eq!(ticket["width"], 320, "{ticket}");
    assert_eq!(ticket["height"], 240, "{ticket}");
    assert_eq!(ticket["spentOnUse"], true, "{ticket}");
    assert!(ticket.get("url").is_none(), "{ticket}");
    let ticket_id = ticket["ticket"].as_str().expect("ticket id").to_owned();

    let mut watch = rpc
        .subscribe_scoped(
            zeron_rpc::methods::WATCH_DESKTOP,
            json!({ "ticket": ticket_id, "targetDeviceId": host_device }),
        )
        .await
        .expect("WatchDesktop stream forwards to the host");
    let frame = tokio::time::timeout(Duration::from_secs(15), watch.recv())
        .await
        .expect("a frame reaches the viewer before timeout")
        .expect("the forwarded stream carries an item");
    assert_eq!(frame["width"], 320, "{frame}");
    assert_eq!(frame["height"], 240, "{frame}");
    assert_eq!(frame["w"], 320, "{frame}");
    assert_eq!(frame["h"], 240, "{frame}");
    let pixels = base64::engine::general_purpose::STANDARD
        .decode(frame["rgba"].as_str().expect("rgba"))
        .expect("base64 pixels");
    assert_eq!(&pixels[..4], &[7, 8, 9, 255]);
    drop(watch);

    let still = rpc
        .call(
            zeron_rpc::methods::DESKTOP_FRAMES,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopFrames forwards to the host");
    assert_eq!(still["owner"], CHAT, "{still}");
    assert_eq!(still["width"], 320, "{still}");
    assert_eq!(still["height"], 240, "{still}");
    let png = base64::engine::general_purpose::STANDARD
        .decode(still["png"].as_str().expect("png"))
        .expect("base64 png");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "a PNG from the host");

    let taken = rpc
        .call(
            zeron_rpc::methods::DESKTOP_TAKEOVER,
            json!({ "chatId": CHAT, "on": true, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopTakeover forwards to the host");
    assert_eq!(taken["taken"], true, "{taken}");
    let status = rpc
        .call(
            zeron_rpc::methods::DESKTOP_STATUS,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopStatus after takeover");
    assert_eq!(status["taken"], true, "{status}");

    let input = rpc
        .call(
            zeron_rpc::methods::DESKTOP_INPUT,
            json!({
                "chatId": CHAT,
                "kind": "pointer",
                "x": 1,
                "y": 2,
                "buttons": 0,
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("DesktopInput forwards to the host");
    assert_eq!(input["owner"], CHAT, "{input}");

    let tool_status = rpc
        .call(
            zeron_rpc::methods::DESKTOP,
            json!({
                "action": "status",
                "chatId": CHAT,
                "targetDeviceId": host_device,
            }),
        )
        .await
        .expect("Desktop forwards to the host");
    assert_eq!(tool_status["owner"], CHAT, "{tool_status}");

    let stopped = rpc
        .call(
            zeron_rpc::methods::DESKTOP_STOP,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopStop forwards to the host");
    assert_eq!(stopped["owner"], CHAT, "{stopped}");
    let after = rpc
        .call(
            zeron_rpc::methods::DESKTOP_STATUS,
            json!({ "chatId": CHAT, "targetDeviceId": host_device }),
        )
        .await
        .expect("DesktopStatus after stop");
    assert!(after.is_null(), "the host stopped its machine: {after}");

    viewer.shutdown().await;
    host.shutdown().await;
}

/// A direct-paired client (the phones) lists the paired host's harnesses and
/// model catalog — not its own built-in fallback — when the model picker asks
/// for the host's device id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_client_lists_the_paired_hosts_harnesses_and_models() {
    let host_dir = tempfile::tempdir().unwrap();
    let runtime = assemble_host(host_dir.path()).await;
    let host_device = runtime.core().device_id.clone();
    let server = runtime.direct_server().expect("direct listener runs");
    let pairing = server.pairing("127.0.0.1").to_string();

    let phone_dir = tempfile::tempdir().unwrap();
    let (config, credentials) =
        ClientConfig::from_pairing(&pairing, phone_dir.path()).expect("pairing parses");
    let client = Client::new(config, credentials, Arc::new(NullListener)).expect("client starts");
    wait_for(
        || client.workspace().device(&host_device).is_some(),
        "the host device row on the paired phone",
    )
    .await;

    let harnesses = client.list_harnesses(&host_device).await;
    let ids: Vec<&str> = harnesses.iter().map(|h| h.id.as_str()).collect();
    assert!(
        ids.contains(&"opencode") && ids.contains(&"cursor"),
        "the phone listed its local fallback instead of the host's catalog: {ids:?}"
    );

    let models = client.list_models(&host_device, "mock").await;
    let model_ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert!(
        model_ids.contains(&"mock-1"),
        "the phone listed its local fallback models instead of the host's: {model_ids:?}"
    );
    client.shutdown();
    runtime.shutdown().await;
}
