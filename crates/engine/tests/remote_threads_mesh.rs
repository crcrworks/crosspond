//! The two-engine rig for the remote-thread mesh (ADR 0084, issue #193).
//!
//! S0 is this file: two real engines, each with its own loopback direct
//! listener, paired A → B by approval. S1 is the seam under it: the peer's
//! bearer is minted for A's own device id, `GET /direct/self` teaches A's
//! host book B's device id, and `wss /device/ws` serves the ordinary RPC
//! surface through the same peer guard the edge relay uses.
//!
//! The assertions here are the S1 gate: a pinned peer call reaches B, B
//! answers as itself, a wrong token or pin never gets a method through, and
//! a local-only method is refused to a peer.

use futures::StreamExt as _;
use serde_json::json;
use std::time::Duration;
use zeron_engine::direct_hosts_book::{HostBook, PairedHostRecord};
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope,
};
use zeron_sync::direct::Pairing;

fn host_config(dir: &std::path::Path, port: u16) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        // Nothing here may reach an edge: the profile is local, and the edge
        // URL is a dead port on purpose.
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct: Some(DirectServeConfig::new(port).with_bind(DirectBind::Loopback)),
        direct_host: None,
        direct_hosts_file: None,
    }
}

/// One loopback engine with a known device id. `device-id` is the same file
/// the engine loads at assembly, so the test names the peers a spawn will
/// later name.
async fn assemble(dir: &std::path::Path, device_id: &str, port: u16) -> EngineRuntime {
    std::fs::write(dir.join("device-id"), device_id).expect("device id");
    let config = host_config(dir, port);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    assert_eq!(profile.scope(), WorkspaceScope::Local, "local, not dev");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles with a direct listener")
}

fn book_path(dir: &std::path::Path) -> std::path::PathBuf {
    HostBook::path_for(dir, None)
}

/// Ask `host` to pair `asker`, carrying `asker`'s real engine device id, and
/// write the approved string into the asker's host book. This is the
/// production shape: an approval mints a bearer for that device, and the
/// book learns the host's own id from `GET /direct/self`.
async fn pair(asker: &EngineRuntime, asker_dir: &std::path::Path, host: &EngineRuntime) {
    let asker_id = asker.core().device_id.clone();
    let host_id = host.core().device_id.clone();
    let server = host.direct_server().expect("host listener");
    let approved = server
        .file_pairing_ask(&format!("peer {asker_id}"), &asker_id)
        .await
        .expect("the host pairs the peer after approval");
    assert_eq!(approved.id, asker_id, "the bearer names the asking engine");

    let pairing = Pairing {
        host: "127.0.0.1".into(),
        port: server.port(),
        token: approved.token,
        fingerprint: server.fingerprint().to_owned(),
        name: Some(server.device_name().to_owned()),
    };
    let asker_rpc = zeron_rpc::memory_client(asker.core().rpc_service());
    asker_rpc
        .call(
            zeron_rpc::methods::ADD_DIRECT_HOST,
            json!({ "pairing": pairing.to_string() }),
        )
        .await
        .expect("the asker keeps the approved host");

    let book = HostBook::open(book_path(asker_dir));
    assert!(
        book.peer_pairing(&host_id).is_some(),
        "the host book learnt the host's own device id: {:?}",
        book.hosts()
    );
}

fn write_peer(asker_dir: &std::path::Path, host_id: &str, pairing: Pairing) {
    let address = format!("{}:{}", pairing.host, pairing.port);
    let mut book = HostBook::open(book_path(asker_dir));
    book.upsert(PairedHostRecord {
        id: address.clone(),
        name: pairing.name.clone().unwrap_or_else(|| address.clone()),
        address,
        pairing: pairing.to_string(),
        platform: None,
        device_id: Some(host_id.to_owned()),
        host_device_id: Some(host_id.to_owned()),
        added_at: 0,
        seen_at: None,
    })
    .expect("write the peer row");
}

async fn call_peer(
    asker: &EngineRuntime,
    target_device: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, zeron_engine::EngineError> {
    let client = asker.core().dial_device(target_device).await?;
    client
        .call(method, params)
        .await
        .map_err(|error| zeron_engine::EngineError::Other(error.to_string()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_call_crosses_pinned_direct_links() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;

    let answered = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await
    .expect("the peer call crosses");
    assert_eq!(answered["deviceId"], json!("device-b"));
    assert_eq!(b.direct_server().unwrap().device_id(), "device-b");

    // The second call reuses the cached link, not a fresh approval.
    let again = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await
    .expect("the cached peer link still answers");
    assert_eq!(again["deviceId"], json!("device-b"));

    // S7: the Settings → Devices row says what the link is. A is paired to B
    // only, so the row runs an engine and the reverse arrow is missing — a
    // supported configuration, not a broken one.
    let listed = rpc_direct(&a, zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("listDirectHosts");
    let row = listed["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .find(|host| host["deviceId"] == json!("device-b"))
        .expect("the peer's row");
    assert_eq!(row["runsEngine"], json!(true), "B runs an engine: {row}");
    assert_eq!(row["peer"], json!(true), "the row is an engine peer: {row}");
    assert_eq!(
        row["hostDeviceId"],
        json!("device-b"),
        "the host's own engine id is listed for the UI: {row}"
    );
    assert_eq!(
        row["pairedBack"],
        json!(false),
        "A never paired back into B's listener: {row}"
    );

    // B pairs to A too, and A's row for it says the link is in both
    // directions — what puts A's chats on B's screen.
    pair(&b, b_dir.path(), &a).await;
    let listed = rpc_direct(&a, zeron_rpc::methods::LIST_DIRECT_HOSTS, json!({}))
        .await
        .expect("listDirectHosts again");
    let row = listed["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .find(|host| host["deviceId"] == json!("device-b"))
        .expect("the peer's row");
    assert_eq!(
        row["pairedBack"],
        json!(true),
        "B can read A too, so the row says both ways: {row}"
    );

    // Revocation is a different boundary from a wrong token: it must end the
    // already-cached `/device/ws` link, not merely refuse a new handshake.
    let server = b.direct_server().unwrap();
    let asker_id = a.core().device_id.clone();
    assert!(
        server.revoke_device(&asker_id),
        "the approved peer is revoked"
    );
    assert!(
        !server.devices().iter().any(|device| device.id == asker_id),
        "the revoked device is gone from the host's list"
    );
    let refused = tokio::time::timeout(
        Duration::from_secs(10),
        call_peer(
            &a,
            &b.core().device_id,
            zeron_rpc::methods::LOCAL_DEVICE,
            json!({}),
        ),
    )
    .await
    .expect("a cached link answers or ends; it does not hang");
    assert!(
        refused.is_err(),
        "a revoked bearer ends the cached link: {refused:?}"
    );
    // A fresh dial with the revoked string must fail too: nothing re-admits
    // the device without the host minting a new bearer.
    a.core()
        .peer_links()
        .unwrap()
        .invalidate(&b.core().device_id);
    let redial = tokio::time::timeout(
        Duration::from_secs(10),
        call_peer(
            &a,
            &b.core().device_id,
            zeron_rpc::methods::LOCAL_DEVICE,
            json!({}),
        ),
    )
    .await
    .expect("the revoked peer's dial terminates");
    assert!(
        redial.is_err(),
        "a revoked bearer cannot re-dial: {redial:?}"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_token_or_pin_never_reaches_a_peer_method() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;

    let server = b.direct_server().unwrap();
    let good = HostBook::open(book_path(a_dir.path()));
    let good_pairing = Pairing::parse(
        &good
            .peer_pairing(&b.core().device_id)
            .expect("the peer string"),
    )
    .unwrap();
    assert!(good_pairing.token.len() > 16);

    // A wrong bearer: the pin is right, so TLS finishes and the listener's
    // own auth refuses the socket.
    let mut wrong_token = good_pairing.clone();
    wrong_token.token = "not-the-bearer".into();
    write_peer(a_dir.path(), &b.core().device_id, wrong_token);
    a.core()
        .peer_links()
        .unwrap()
        .invalidate(&b.core().device_id);
    let refused = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await;
    assert!(refused.is_err(), "a wrong bearer is refused: {refused:?}");

    // A wrong pin: the certificate is not the one the string names, so the
    // call never reaches the listener's method surface at all.
    let mut wrong_pin = good_pairing.clone();
    wrong_pin.fingerprint = "00".repeat(32);
    write_peer(a_dir.path(), &b.core().device_id, wrong_pin);
    a.core()
        .peer_links()
        .unwrap()
        .invalidate(&b.core().device_id);
    let refused = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await;
    assert!(refused.is_err(), "a wrong pin is refused: {refused:?}");
    assert_eq!(
        server.devices().len(),
        2,
        "only the host and the approved peer"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_only_method_is_refused_to_a_peer() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;

    // Discovery is peer-allowed: the link itself is proved with it.
    let answer = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await
    .expect("LocalDevice is peer-allowed");
    assert_eq!(answer["deviceId"], json!("device-b"));

    // The host's own pairing string carries B's bearer, so it is local-only
    // even over a link that authenticated.
    let refused = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::GET_DIRECT_SYNC,
        json!({}),
    )
    .await
    .expect_err("a local-only method is refused");
    let message = refused.to_string();
    assert!(
        message.contains("only answered over this device's local IPC"),
        "the refusal names what happened: {message}"
    );

    // The link-dial readiness probe stays reachable under the peer guard,
    // while the ordinary ListHarnesses surface and the person's NewBotChat do
    // not: those belong to the viewer guard, not to an engine peer.
    call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LIST_HARNESSES,
        json!({ "readinessProbe": true }),
    )
    .await
    .expect("the ListHarnesses readiness probe is allowed to a peer");
    for (method, params) in [
        (zeron_rpc::methods::LIST_HARNESSES, json!({})),
        (zeron_rpc::methods::ENGINE_READY, json!({})),
        (zeron_rpc::methods::NEW_BOT_CHAT, json!({ "botId": "ada" })),
    ] {
        let refused = call_peer(&a, &b.core().device_id, method, params)
            .await
            .expect_err("viewer-only surface is refused to an engine peer");
        let message = refused.to_string();
        assert!(
            message.contains("not on the direct peer method list"),
            "{method}: the refusal names the peer guard: {message}"
        );
    }

    a.shutdown().await;
    b.shutdown().await;
}

/// Issue #818 follow-up: `ApplyUpdate` for another device resolves through
/// PeerLinks (not a raw LinkCache pre-check), so a peer-only target reaches
/// the host's DirectPeerGuard and updater instead of looking unreachable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn apply_update_forward_resolves_over_peer_links_without_a_link_cache() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    assert!(a.core().links().is_none(), "A has no edge LinkCache");
    let error = zeron_rpc::memory_client(a.core().rpc_service())
        .call(
            zeron_rpc::methods::APPLY_UPDATE,
            json!({ "targetDeviceId": b.core().device_id }),
        )
        .await
        .expect_err("B has no updater in this test");
    let text = error.to_string();
    assert!(
        text.contains("wasn't installed") || text.contains("updates unavailable"),
        "ApplyUpdate reached B's updater over peer links: {text}"
    );
    assert!(
        !text.contains("can't be reached")
            && !text.contains("remote routing unavailable")
            && !text.contains("direct peer method list"),
        "it was not rejected before reaching B: {text}"
    );
    a.shutdown().await;
    b.shutdown().await;
}

#[test]
fn the_peer_method_list_and_capability_names_are_gated() {
    assert_eq!(zeron_proto::capabilities::ENGINE_HOST, "engine-host");
    assert_eq!(zeron_proto::capabilities::MESH_SPAWN_V1, "mesh-spawn-v1");
    assert!(
        !zeron_proto::capabilities::CURRENT.contains(&zeron_proto::capabilities::ENGINE_HOST),
        "engine-host is a device-row capability, not every engine-info surface"
    );
    assert!(
        !zeron_proto::capabilities::CURRENT.contains(&zeron_proto::capabilities::MESH_SPAWN_V1),
        "mesh-spawn-v1 is a target capability, not every engine-info surface"
    );
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::LOCAL_DEVICE,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::APPLY_ROW_WRITE,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::NUDGE_CHAT,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::UPLOAD_CHUNK,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::UPLOAD_COMMIT,
        &json!({})
    ));
    for method in [
        zeron_rpc::methods::PLUGIN_DELIVER,
        zeron_rpc::methods::SERVE_PLUGIN_CALL,
        zeron_rpc::methods::SERVE_PLUGIN_AGENTS,
        zeron_rpc::methods::CHECK_PLUGIN_KEY,
        zeron_rpc::methods::APPLY_UPDATE,
    ] {
        assert!(
            zeron_rpc::peer_allowed(method, &json!({})),
            "{method} crosses a direct peer link"
        );
    }
    assert!(!zeron_rpc::peer_allowed(
        zeron_rpc::methods::GET_DIRECT_SYNC,
        &json!({})
    ));
    assert!(!zeron_rpc::peer_allowed(
        zeron_rpc::methods::LIST_HARNESSES,
        &json!({})
    ));
    assert!(zeron_rpc::peer_allowed(
        zeron_rpc::methods::LIST_HARNESSES,
        &json!({ "readinessProbe": true })
    ));
    assert!(!zeron_rpc::peer_allowed(
        zeron_rpc::methods::ENGINE_READY,
        &json!({})
    ));
    // Issue #817: the UI surface a paired desktop viewer needs stays off the
    // engine-mesh peer allow-list (it travels over RelayGuard as a viewer).
    for method in [
        zeron_rpc::methods::RESPOND_INPUT,
        zeron_rpc::methods::LIST_MODELS,
        zeron_rpc::methods::OPEN_TERMINAL,
        zeron_rpc::methods::SUBSCRIBE_TERMINAL,
        zeron_rpc::methods::WRITE_TERMINAL,
        zeron_rpc::methods::LIST_REPOS,
        zeron_rpc::methods::FETCH_ALL,
        zeron_rpc::methods::WATCH_WORKSPACE_GIT_STATUS,
        zeron_rpc::methods::OWN_VOICE_V2,
        zeron_rpc::methods::READ_ATTACHMENT_CHUNK,
        zeron_rpc::methods::READ_CHAT_IMAGE_CHUNK,
        zeron_rpc::methods::READ_CHAT_AUDIO_CHUNK,
    ] {
        assert!(
            !zeron_rpc::peer_allowed(method, &json!({})),
            "{method} is a viewer operation, not a mesh seam"
        );
    }
}

// ── S2: read-only peer registries, one writer per row ───────────────────────

async fn wait_for(mut ready: impl FnMut() -> bool, what: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if ready() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

async fn create_bot(engine: &EngineRuntime, id: &str, name: &str) {
    let rpc = zeron_rpc::memory_client(engine.core().rpc_service());
    rpc.call(
        zeron_rpc::methods::CREATE_BOT,
        json!({
            "botId": id,
            "name": name,
            "backend": { "harness": "mock" },
        }),
    )
    .await
    .expect("create the bot row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_bot_row_is_readable_and_never_written_here() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    create_bot(&b, "peer-bot", "Peer Bot").await;

    let b_id = b.core().device_id.clone();
    wait_for(
        || {
            a.core()
                .workspace
                .bot("peer-bot")
                .ok()
                .flatten()
                .is_some_and(|bot| bot.device_id == b_id)
        },
        "A to read B's bot row through the peer replica",
    )
    .await;

    // The row is B's: a write from A is forwarded to B, never applied in A's
    // local registry. B's own row changes, and A's replica follows it.
    assert!(
        a.core()
            .workspace
            .rename_bot("peer-bot", "Renamed on A")
            .expect("the foreign write is forwarded"),
    );
    assert_eq!(
        b.core().workspace.bot("peer-bot").unwrap().unwrap().name,
        "Renamed on A",
        "the owner applied the forwarded write"
    );
    wait_for(
        || {
            a.core()
                .workspace
                .bot("peer-bot")
                .ok()
                .flatten()
                .is_some_and(|bot| bot.name == "Renamed on A")
        },
        "A's replica to receive B's changed row",
    )
    .await;

    // A peer may not write a row this device does not own, even when asked
    // directly on the ApplyRowWrite seam.
    let refused = a
        .core()
        .workspace
        .apply_peer_row_write(
            "bots",
            "peer-bot",
            std::collections::BTreeMap::from([("name".to_string(), json!("not A's"))]),
            false,
        )
        .expect_err("B's bot row does not belong to A");
    assert!(
        refused.to_string().contains("device-b"),
        "the refusal names the owner: {refused}"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_foreign_write_is_forwarded_to_its_owner() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    create_bot(&b, "bot-on-b", "On B").await;
    wait_for(
        || a.core().workspace.bot("bot-on-b").ok().flatten().is_some(),
        "the peer row to arrive",
    )
    .await;

    // `ApplyRowWrite` is the road, and the owner applies the patch under its
    // own clock: A's BTreeMap patch is not merged into A's local doc.
    let answered = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::APPLY_ROW_WRITE,
        json!({
            "kind": "bots",
            "id": "bot-on-b",
            "set": { "name": "Written by its owner" },
        }),
    )
    .await
    .expect("the owner accepts a write to its own row");
    assert_eq!(answered["ok"], json!(true));
    assert_eq!(
        b.core().workspace.bot("bot-on-b").unwrap().unwrap().name,
        "Written by its owner"
    );

    // The same call naming A's row on B is refused: B is not A's authority.
    let refused = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::APPLY_ROW_WRITE,
        json!({
            "kind": "devices",
            "id": "device-a",
            "set": { "name": "renamed from B" },
        }),
    )
    .await;
    assert!(
        refused.is_err(),
        "B cannot write A's device row: {refused:?}"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_that_is_offline_reads_as_stale_not_as_an_error() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    create_bot(&b, "offline-bot", "Offline").await;
    wait_for(
        || {
            a.core()
                .workspace
                .bot("offline-bot")
                .ok()
                .flatten()
                .is_some()
        },
        "the peer row to arrive before B goes away",
    )
    .await;

    b.shutdown().await;
    a.core()
        .peer_links()
        .unwrap()
        .invalidate(&b.core().device_id);

    // The last snapshot still answers, and the read is not an error.
    assert_eq!(
        a.core()
            .workspace
            .bot("offline-bot")
            .expect("an offline peer reads from its last snapshot")
            .expect("its rows are still there")
            .name,
        "Offline"
    );
    assert!(
        a.core()
            .workspace
            .read_bots()
            .unwrap()
            .iter()
            .any(|bot| bot.id == "offline-bot"),
        "the stale row is in the list read too"
    );

    // A write is refused by name, and does not queue for later.
    let refused = a
        .core()
        .workspace
        .rename_bot("offline-bot", "too late")
        .expect_err("an offline owner cannot be written");
    assert!(
        refused.to_string().contains("device-b"),
        "the refusal names the machine: {refused}"
    );

    a.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_registry_replica_keeps_its_cursor_and_rows_across_a_restart() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    create_bot(&b, "restart-bot", "Survives").await;
    wait_for(
        || {
            a.core()
                .workspace
                .bot("restart-bot")
                .ok()
                .flatten()
                .is_some()
        },
        "the peer row to arrive",
    )
    .await;
    let cursor = {
        let peers = a
            .core()
            .workspace
            .peer_registries()
            .expect("peer registries");
        let replica = peers.replica(&b.core().device_id).expect("B's replica");
        let cursor = replica.lock().unwrap().cursor();
        assert!(cursor > 0, "B's replica applied a server state");
        cursor
    };
    // The save follows the applied frame in the same task; give it the
    // snapshot write's moment before closing the store.
    tokio::time::sleep(Duration::from_millis(300)).await;

    b.shutdown().await;
    a.shutdown().await;
    drop(a);

    let a = assemble(a_dir.path(), "device-a", 0).await;
    let peers = a
        .core()
        .workspace
        .peer_registries()
        .expect("peer registries");
    peers.refresh();
    let replica = peers.replica("device-b").expect("the saved replica");
    {
        let replica = replica.lock().unwrap();
        assert_eq!(replica.cursor(), cursor, "the saved cursor came back");
        assert!(replica.is_replica(), "a peer registry stays pull-only");
    }
    let bot = a.core().workspace.bot("restart-bot").unwrap().unwrap();
    assert_eq!(bot.name, "Survives");
    assert_eq!(bot.device_id, "device-b");
    assert_eq!(
        peers.replica("device-b").unwrap().lock().unwrap().cursor(),
        cursor,
        "offline reads do not move the cursor backwards"
    );

    a.shutdown().await;
}

// ── S3: chat2 follows the chat's host ──────────────────────────────────────

/// The S3 checks run beside the whole mesh suite on a small worker pool; a
/// peer chat2 join and a command drain may wait behind other engines' work,
/// so their budget matches `direct_sync`'s reconnect test rather than the
/// registry replica's 20 s.
async fn wait_for_peer_sync(mut ready: impl FnMut() -> bool, what: &str) {
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            if ready() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

fn run_request(prompt: &str, message_id: &str) -> zeron_doc::SessionCommandPayload {
    zeron_doc::SessionCommandPayload::Run {
        request: zeron_proto::RunRequest {
            reply_to: None,
            mcp: None,
            prompt: prompt.into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: "/tmp".into(),
            sandbox: zeron_proto::SandboxLevel::WorkspaceWrite,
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

fn chat_config() -> zeron_proto::ChatConfig {
    serde_json::from_value(json!({
        "harness": "mock",
        "model": null,
        "reasoning": null,
        "sandbox": "workspace-write"
    }))
    .unwrap()
}

fn entries(engine: &EngineRuntime, chat: &str) -> Vec<zeron_doc::SessionMessageEntry> {
    engine
        .core()
        .doc_host
        .open(chat)
        .ok()
        .and_then(|handle| handle.doc().read_entries().ok())
        .unwrap_or_default()
}

fn has_text(entries: &[zeron_doc::SessionMessageEntry], needle: &str) -> bool {
    entries.iter().any(|entry| {
        entry.parts.iter().any(
            |part| matches!(part, zeron_doc::MessagePart::Text { text, .. } if text.contains(needle)),
        )
    })
}

fn command_ids(engine: &EngineRuntime, chat: &str) -> Vec<String> {
    engine
        .core()
        .doc_host
        .open(chat)
        .ok()
        .and_then(|handle| handle.doc().read_commands().ok())
        .unwrap_or_default()
        .into_iter()
        .map(|command| command.id)
        .collect()
}

async fn create_chat_on(engine: &EngineRuntime, chat: &str) {
    let device = engine.core().device_id.clone();
    engine
        .core()
        .workspace
        .create_chat(
            chat,
            None,
            Some(&device),
            Some(chat_config()),
            Some("/tmp".into()),
        )
        .expect("create the chat on its host");
}

/// The host runs one turn so the peer has a transcript to follow.
async fn host_runs(engine: &EngineRuntime, chat: &str, prompt: &str, message_id: &str) {
    engine
        .core()
        .doc_host
        .queue_command(chat, run_request(prompt, message_id))
        .expect("queue the host's turn");
    wait_for_peer_sync(
        || has_text(&entries(engine, chat), prompt),
        "the host's own turn in its transcript",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_written_here_runs_once_on_the_peer_that_hosts_the_chat() {
    const CHAT: &str = "thread-hosted-on-b";
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;

    create_chat_on(&b, CHAT).await;
    host_runs(&b, CHAT, "the host's first word", "msg-host-b-1").await;

    // A learns the row through its S2 replica, then opens B's chat: chat2
    // must dial B, not A's own empty room.
    wait_for_peer_sync(
        || {
            a.core()
                .workspace
                .chat(CHAT)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.device_id == "device-b")
        },
        "B's chat row to reach A's peer replica",
    )
    .await;
    let a_handle = a.core().doc_host.open(CHAT).expect("A opens B's chat");
    wait_for_peer_sync(
        || has_text(&entries(&a, CHAT), "the host's first word"),
        "B's transcript to arrive on A over the peer chat2 room",
    )
    .await;

    // A command written on A is B's to drain. It travels as a chat2 row over
    // the peer link; A never claims it in its own processed ledger.
    let command = a
        .core()
        .doc_host
        .queue_command(CHAT, run_request("a word from A", "msg-from-a"))
        .expect("queue a command on the remote chat");
    assert!(
        !a.core()
            .doc_host
            .store()
            .is_processed(&command)
            .unwrap_or(false),
        "A does not execute a command for a chat B hosts"
    );
    wait_for_peer_sync(
        || {
            has_text(&entries(&b, CHAT), "a word from A")
                && b.core()
                    .doc_host
                    .store()
                    .is_processed(&command)
                    .unwrap_or(false)
        },
        "B to drain the command written on A",
    )
    .await;
    // A read the row through its peer replica, so it never takes ownership
    // and never runs the command itself. A "claim what my own doc lacks"
    // check made this flip intermittently and the host then never saw it.
    assert!(
        !a.core()
            .doc_host
            .store()
            .is_processed(&command)
            .unwrap_or(false),
        "the command ran on A instead of the chat's host"
    );
    assert_eq!(
        a.core().workspace.chat(CHAT).unwrap().unwrap().device_id,
        "device-b",
        "A keeps reading the chat as B's after the turn"
    );
    assert_eq!(
        command_ids(&b, CHAT)
            .into_iter()
            .filter(|id| id == &command)
            .count(),
        1,
        "the command entry reached B exactly once"
    );
    wait_for_peer_sync(
        || has_text(&entries(&a, CHAT), "a word from A"),
        "B's answer to arrive back on A",
    )
    .await;
    assert!(
        a_handle.doc().read_entries().unwrap().iter().any(|entry| {
            entry.parts.iter().any(
                |part| matches!(part, zeron_doc::MessagePart::Text { text, .. } if text.contains("a word from A")),
            )
        }),
        "A's own copy caught up with the turn it asked for"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_peer_transcript_arrives_after_a_forced_socket_drop_without_duplicate_rows() {
    const CHAT: &str = "thread-drop-on-b";
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;

    create_chat_on(&b, CHAT).await;
    host_runs(&b, CHAT, "before the drop", "msg-drop-before").await;
    wait_for_peer_sync(
        || {
            a.core()
                .workspace
                .chat(CHAT)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.device_id == "device-b")
        },
        "B's chat row to reach A's peer replica",
    )
    .await;
    a.core().doc_host.open(CHAT).expect("A opens B's chat");
    wait_for_peer_sync(
        || has_text(&entries(&a, CHAT), "before the drop"),
        "the first transcript on A",
    )
    .await;

    // Cutting every socket on B is a network drop: A redials B's chat2 room,
    // resyncs from B's checkpoint and rows, and holds each row once.
    b.direct_server().unwrap().drop_connections();
    b.core()
        .doc_host
        .queue_command(CHAT, run_request("after the drop", "msg-drop-after"))
        .expect("B queues its post-drop turn");
    wait_for_peer_sync(
        || has_text(&entries(&a, CHAT), "after the drop"),
        "the post-drop turn to arrive on A after the redial",
    )
    .await;

    let host_entries = entries(&b, CHAT);
    let host_ids: Vec<String> = host_entries.iter().map(|entry| entry.id.clone()).collect();
    wait_for_peer_sync(
        || {
            let peer = entries(&a, CHAT);
            host_ids
                .iter()
                .all(|id| peer.iter().any(|entry| &entry.id == id))
        },
        "the whole host transcript on A after the reconnect",
    )
    .await;

    let peer = entries(&a, CHAT);
    let mut ids: Vec<&str> = peer.iter().map(|entry| entry.id.as_str()).collect();
    let total = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        total,
        ids.len(),
        "a row arrived twice across the reconnect: {ids:?}"
    );
    assert!(
        peer.iter()
            .any(|entry| entry.role == zeron_doc::MessageRole::Assistant),
        "B's answer ran and reached A"
    );

    a.shutdown().await;
    b.shutdown().await;
}

// ── S4: a spawn intent and an idempotent accept ─────────────────────────────

const S4_BOT: &str = "ada";
const S4_CONVERSATION: &str = "ada-chat";
const S4_BRIEF: &str = "run the parser suite on the other computer";

async fn rpc(
    engine: &EngineRuntime,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    zeron_rpc::memory_client(engine.core().rpc_service())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

/// The same service a person's Settings → Devices asks: the runtime's, with
/// its direct listener attached, so `ListDirectHosts` can read the reverse
/// arrow (a memory client has no listener to read).
async fn rpc_direct(
    engine: &EngineRuntime,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    zeron_rpc::memory_client(engine.rpc_service_with_direct())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

/// The bot, its conversation, and an identity home with something to bundle.
async fn s4_bot(engine: &EngineRuntime) {
    rpc(
        engine,
        zeron_rpc::methods::CREATE_BOT,
        json!({
            "botId": S4_BOT,
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1" },
            "conversationChatId": S4_CONVERSATION,
        }),
    )
    .await
    .expect("createBot");
    rpc(
        engine,
        zeron_rpc::methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": S4_CONVERSATION,
            "deviceId": engine.core().device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    engine
        .core()
        .workspace
        .rename_chat(S4_CONVERSATION, "Ada")
        .expect("pre-title");
    let home = engine.core().repos.data_dir().join("bots").join(S4_BOT);
    std::fs::create_dir_all(home.join("memory")).expect("home");
    std::fs::write(home.join("BOTS.md"), "You are Ada, a careful engineer.\n").expect("BOTS.md");
    std::fs::write(home.join("MEMORY.md"), "- the parser lives in parser/\n").expect("MEMORY.md");
    std::fs::write(home.join("memory").join("parser.md"), "Parser notes.\n").expect("memory");
}

fn bot_home(engine: &EngineRuntime, bot_id: &str) -> std::path::PathBuf {
    engine.core().repos.data_dir().join("bots").join(bot_id)
}

/// The identity bundle a spawn from `engine` would send for `bot_id` (S5): the
/// same composition the RPC does, so a duplicate delivery carries the real
/// payload rather than a hand-built one.
fn compose_for(engine: &EngineRuntime, bot_id: &str) -> zeron_proto::spawn::SpawnBundle {
    let bot = engine
        .core()
        .workspace
        .bot(bot_id)
        .expect("read bots")
        .expect("the bot row");
    let library = zeron_engine::bot_skills::SkillLibrary::new(engine.core().repos.data_dir());
    zeron_engine::spawn_bundle::compose(&bot, &bot_home(engine, bot_id), &library)
        .expect("the bundle")
}

fn thread_rows(engine: &EngineRuntime) -> Vec<zeron_proto::bot_thread::BotThread> {
    engine
        .core()
        .doc_host
        .bot_threads()
        .map(|threads| threads.pending_dump())
        .unwrap_or_default()
}

/// `WatchChats`, as a person's sidebar reads it: the stream must carry the
/// chat, not only a one-off `read_chats` (S7 — the publish seam used to read
/// this device's own doc alone, so a peer's chat never reached the list).
async fn wait_for_watch_chats(engine: &EngineRuntime, chat_id: &str) {
    let mut chats = engine.core().workspace.watch_chats();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if chats.borrow().iter().any(|chat| chat.id == chat_id) {
                return;
            }
            if chats.changed().await.is_err() {
                panic!("the chat watch closed before {chat_id} appeared");
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("WatchChats never carried {chat_id}"));
}

fn run_message_ids(engine: &EngineRuntime, chat: &str) -> Vec<String> {
    engine
        .core()
        .doc_host
        .open(chat)
        .ok()
        .and_then(|handle| handle.doc().read_commands().ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|command| match command.payload {
            zeron_doc::SessionCommandPayload::Run { message_id, .. } => Some(message_id),
            _ => None,
        })
        .collect()
}

fn user_briefs(engine: &EngineRuntime, chat: &str, brief: &str) -> usize {
    entries(engine, chat)
        .iter()
        .filter(|entry| entry.role == zeron_doc::MessageRole::User)
        .filter(|entry| {
            entry.parts.iter().any(
                |part| matches!(part, zeron_doc::MessagePart::Text { text, .. } if text.contains(brief)),
            )
        })
        .count()
}

async fn wait_for_device(engine: &EngineRuntime, device: &str) {
    wait_for_peer_sync(
        || {
            engine
                .core()
                .workspace
                .read_devices()
                .unwrap_or_default()
                .iter()
                .any(|row| {
                    row.id == device
                        && row.supports(zeron_proto::capabilities::ENGINE_HOST)
                        && row.supports(zeron_proto::capabilities::MESH_SPAWN_V1)
                })
        },
        "the target's device row with its mesh capabilities",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spawn_on_a_paired_engine_makes_one_chat_and_runs_the_brief_once() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    assert_eq!(spawned["deviceId"], "device-b");
    let spawn_id = spawned["spawnId"]
        .as_str()
        .expect("a mesh thread carries its spawn id")
        .to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    assert_eq!(child, format!("thread-{spawn_id}"));

    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .chat(&child)
                .ok()
                .flatten()
                .is_some_and(|chat| {
                    chat.device_id == "device-b"
                        && chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION)
                        && chat.bot_id.as_deref() == Some(S4_BOT)
                })
        },
        "the target to make the one child chat",
    )
    .await;
    wait_for_peer_sync(
        || user_briefs(&b, &child, S4_BRIEF) == 1,
        "the target to run the brief",
    )
    .await;
    wait_for_peer_sync(
        || {
            run_message_ids(&b, &child)
                .into_iter()
                .filter(|id| id == &spawned["messageId"].as_str().unwrap_or_default())
                .count()
                == 1
        },
        "the one Run the target queued",
    )
    .await;
    assert_eq!(
        user_briefs(&b, &child, S4_BRIEF),
        1,
        "the brief runs once on the target"
    );

    // A authored no row in the target's name and ran nothing for the brief.
    assert!(
        !a.core()
            .workspace
            .read_sessions()
            .unwrap_or_default()
            .iter()
            .any(|session| session.chat_id == child && session.device_id == "device-a"),
        "A never ran the target's thread"
    );
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        },
        "A to record its BotThread from the receipt",
    )
    .await;
    let row = thread_rows(&a)
        .into_iter()
        .find(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        .expect("the mesh thread row");
    assert_eq!(row.device_id, "device-b");
    assert_eq!(row.child_chat_id, child);
    assert!(row.sent_at.is_some(), "sent_at comes from the receipt");

    // S7: the row a person and a bot list says which machine the thread is
    // on (`ListBotThreads` already carries `deviceId`; the row gains nothing).
    let listed = rpc(
        &a,
        zeron_rpc::methods::LIST_BOT_THREADS,
        json!({ "botId": S4_BOT }),
    )
    .await
    .expect("listBotThreads");
    let listed_row = listed["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["spawnId"] == json!(spawn_id))
        .expect("the remote thread in the list");
    assert_eq!(
        listed_row["deviceId"],
        json!("device-b"),
        "the listed thread says which machine it runs on: {listed_row}"
    );

    // ...and the peer's child chat reaches this engine's chat list once S2's
    // replica is joined, so a person sees the work where it is.
    wait_for_watch_chats(&a, &child).await;

    a.shutdown().await;
    b.shutdown().await;
}

/// Issue #828: a project thread placed on another engine gets its own worktree
/// on the target too, rather than running the first turn in the project's
/// shared checkout there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remote_project_spawn_cuts_a_worktree_on_the_target() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    let project = b_dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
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
    // The project row is on device-b (the placement), visible on both engines.
    for engine in [&a, &b] {
        engine
            .core()
            .workspace
            .create_space(
                "space-remote-pond",
                "device-b",
                &project_path,
                Some("pond".into()),
                true,
            )
            .expect("create the remote project row");
    }
    rpc(
        &a,
        zeron_rpc::methods::LINK_BOT_PROJECT,
        json!({ "botId": S4_BOT, "projectId": "space-remote-pond" }),
    )
    .await
    .expect("link the remote project");
    let worktrees = b_dir.path().join("worktrees");
    rpc(
        &b,
        zeron_rpc::methods::SET_WORKTREE_SETTINGS,
        json!({ "useCustomDirectory": true, "customDirectory": worktrees }),
    )
    .await
    .expect("choose the target worktree directory");
    let requests = record_runs(&b);

    let brief = "work in the remote project's own checkout";
    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({
            "botId": S4_BOT,
            "brief": brief,
            "project": "pond",
            "device": "device-b",
        }),
    )
    .await
    .expect("the project spawn is accepted");
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || {
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.prompt.contains(brief))
        },
        "the target to run the project brief",
    )
    .await;
    let request = requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| request.prompt.contains(brief))
        .cloned()
        .expect("the target run");
    assert_ne!(
        request.cwd, project_path,
        "the remote thread does not run in the shared checkout"
    );
    assert!(
        std::fs::canonicalize(&request.cwd)
            .unwrap()
            .starts_with(std::fs::canonicalize(&worktrees).unwrap()),
        "{}",
        request.cwd
    );
    let row = b
        .core()
        .workspace
        .chat(&child)
        .unwrap()
        .expect("the target chat row");
    assert_eq!(row.cwd.as_deref(), Some(request.cwd.as_str()));
    assert!(
        row.branch
            .as_deref()
            .is_some_and(|branch| branch.starts_with("zeron/")),
        "the target thread has its own branch: {:?}",
        row.branch
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remote_spawn_cannot_inherit_a_project_that_lives_here() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    let project = a_dir.path().join("pond");
    std::fs::create_dir_all(&project).unwrap();
    a.core()
        .workspace
        .create_space(
            "pond-space",
            &a.core().device_id,
            &project.to_string_lossy(),
            Some("pond".into()),
            false,
        )
        .expect("create the project here");
    rpc(
        &a,
        zeron_rpc::methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": S4_CONVERSATION,
            "spaceId": "pond-space",
            "deviceId": a.core().device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat in the project");
    rpc(
        &a,
        zeron_rpc::methods::CREATE_BOT,
        json!({
            "botId": S4_BOT,
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1" },
            "conversationChatId": S4_CONVERSATION,
        }),
    )
    .await
    .expect("createBot");
    wait_for_device(&a, &b.core().device_id).await;

    let refused = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the inherited project is not on the target");
    assert!(
        refused.contains("cannot inherit it") && refused.contains("pond"),
        "the refusal names the project: {refused}"
    );
    assert!(
        thread_rows(&a)
            .iter()
            .all(|row| row.device_id != "device-b"),
        "a refused remote placement writes no thread row"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offline_target_refuses_within_two_seconds_and_starts_nothing_when_it_returns() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    let port = b.direct_server().unwrap().port();
    // A crash drops the sockets with the process; closing them explicitly is
    // the same signal to the parent's peer registry, without which its replica
    // would keep reading a listener that is gone.
    b.direct_server().unwrap().drop_connections();
    b.shutdown().await;
    drop(b);
    a.core().peer_links().unwrap().invalidate("device-b");

    let started = tokio::time::Instant::now();
    let refused = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("an offline target refuses");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the refusal is fast: {:?}",
        started.elapsed()
    );
    assert!(
        refused.contains("offline"),
        "the refusal says the target is offline: {refused}"
    );
    let intents = a.core().doc_host.spawn_intents().expect("the parent store");
    assert!(
        intents.all().is_empty(),
        "no intent is written for an offline target"
    );
    assert!(
        !thread_rows(&a)
            .iter()
            .any(|row| row.device_id == "device-b"),
        "no thread row is written either"
    );

    let b = assemble(b_dir.path(), "device-b", port).await;
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(
        !b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .any(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION)),
        "nothing starts on the target when it comes back"
    );
    assert!(
        b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .all(|chat| run_message_ids(&b, &chat.id).is_empty()),
        "and no run was queued for the spawn it never received"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_duplicate_intent_returns_the_same_receipt() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the first spawn");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    let intent = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .get(&spawn_id)
        .expect("the parent's intent")
        .intent;
    let bundle = compose_for(&a, S4_BOT);
    let first = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": intent, "bundle": bundle }),
    )
    .await
    .expect("the duplicate is answered");
    let second = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": intent, "bundle": bundle }),
    )
    .await
    .expect("the second duplicate is answered");
    assert_eq!(first["childChatId"], second["childChatId"]);
    assert_eq!(first["childChatId"], json!(child));

    // A restart of the target's store answers the same receipt from the row.
    let port = b.direct_server().unwrap().port();
    // A crash drops the sockets with the process; closing them explicitly is
    // the same signal to the parent's peer registry, without which its replica
    // would keep reading a listener that is gone.
    b.direct_server().unwrap().drop_connections();
    b.shutdown().await;
    drop(b);
    let b = assemble(b_dir.path(), "device-b", port).await;
    a.core().peer_links().unwrap().invalidate("device-b");
    let after_restart = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": intent, "bundle": bundle }),
    )
    .await
    .expect("a reopened target answers from its receipt");
    assert_eq!(after_restart["childChatId"], json!(child));

    let chats = b.core().workspace.read_chats().unwrap();
    assert_eq!(
        chats
            .iter()
            .filter(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION))
            .count(),
        1,
        "one child chat, however often the intent is delivered"
    );
    assert_eq!(
        run_message_ids(&b, &child)
            .into_iter()
            .filter(|id| id == spawned["messageId"].as_str().unwrap())
            .count(),
        1,
        "one run, however often the intent is delivered"
    );
    wait_for_peer_sync(
        || {
            a.core()
                .workspace
                .read_spawn_receipts()
                .unwrap_or_default()
                .iter()
                .filter(|receipt| receipt.spawn_id == spawn_id)
                .count()
                == 1
        },
        "one replicated receipt",
    )
    .await;

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_spawn_starts_no_run_and_names_the_reason() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    // A binding this device can store but the target cannot offer (S5/S7's
    // harness refusal): set it on the row, past the create-time check.
    let missing = zeron_proto::HarnessId::Registry(
        zeron_proto::RegistryAgent::new("definitely-not-installed").expect("a registry id"),
    );
    let missing_name = missing.as_str().to_string();
    let binding = zeron_proto::BotBinding {
        harness: missing,
        model: None,
        reasoning: None,
    };
    a.core()
        .workspace
        .set_bot_backend(S4_BOT, &binding)
        .expect("set the binding");
    wait_for_device(&a, &b.core().device_id).await;

    let refused = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the target refuses a harness it does not offer");
    // The design's wording, exactly: the machine by name, and what it does
    // not run. The receipt's prefix is not repeated around a reason that
    // already names the machine.
    assert_eq!(
        refused,
        format!("device-b does not run `{missing_name}`"),
        "the refusal names the device and the reason, once"
    );
    assert!(
        !thread_rows(&a)
            .iter()
            .any(|row| row.device_id == "device-b"),
        "A wrote no BotThread for a refused spawn"
    );

    wait_for_peer_sync(
        || {
            a.core()
                .workspace
                .read_spawn_receipts()
                .unwrap_or_default()
                .iter()
                .any(|receipt| !receipt.accepted && receipt.target_device == "device-b")
        },
        "the target's refused receipt",
    )
    .await;
    assert!(
        !b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .any(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION)),
        "a refusal makes no chat"
    );
    assert!(
        b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .all(|chat| run_message_ids(&b, &chat.id).is_empty()),
        "and starts no run"
    );

    // S7: with no peer link at all, the bot is told the machine by name and
    // where the arrow is added — the design's wording, before an intent or a
    // row exists.
    let host = HostBook::open(book_path(a_dir.path()))
        .hosts()
        .into_iter()
        .find(|host| host.device_id.as_deref() == Some("device-b"))
        .expect("the peer's book row");
    rpc(
        &a,
        zeron_rpc::methods::REMOVE_DIRECT_HOST,
        json!({ "id": host.id }),
    )
    .await
    .expect("removeDirectHost");
    let name = a
        .core()
        .workspace
        .read_devices()
        .unwrap_or_default()
        .into_iter()
        .find(|device| device.id == "device-b")
        .expect("the target's device row")
        .name;
    let unpaired = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("an unpaired target is refused before the network is touched");
    assert_eq!(
        unpaired,
        format!("{name} is not paired as a peer with this engine — running a thread there needs a peer pairing: open Settings → Devices and enroll it as a peer"),
        "the refusal names the machine, the peer pairing a remote thread needs, and where to enroll it"
    );

    a.shutdown().await;
    b.shutdown().await;
}

/// Issue #1200: a viewer-only row (a pasted host string: `deviceId: "host"`,
/// the host's real engine id in `hostDeviceId`) is not a peer, and a remote
/// spawn there is refused with the peer-pairing enrollment wording — never
/// through a viewer link.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_only_pairing_refuses_a_spawn_by_naming_peer_enrollment() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    let b_id = b.core().device_id.clone();
    let server = b.direct_server().expect("host listener");
    let address = format!("127.0.0.1:{}", server.port());
    // Replace the approved peer row with what pasting the host's own pairing
    // string produces: a viewer-only row naming the host engine in
    // `hostDeviceId`, and `host` as the device id.
    let mut book = HostBook::open(book_path(a_dir.path()));
    let existing = book
        .hosts()
        .into_iter()
        .find(|host| {
            host.device_id.as_deref() == Some(&b_id)
                || host.host_device_id.as_deref() == Some(&b_id)
        })
        .expect("the learned row");
    book.remove(&existing.id).expect("remove peer row");
    book.upsert(PairedHostRecord {
        id: address.clone(),
        name: server.device_name().to_owned(),
        address,
        pairing: server.pairing("127.0.0.1").to_string(),
        platform: None,
        device_id: Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID.to_owned()),
        host_device_id: Some(b_id.clone()),
        added_at: 0,
        seen_at: None,
    })
    .expect("write viewer row");
    a.core().peer_links().unwrap().invalidate(&b_id);

    let refused = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("a viewer-only target is not a peer placement");
    assert_eq!(
        refused,
        format!(
            "{} is paired with this computer only as a viewer — running a thread there needs a peer pairing: open Settings → Devices and enroll it as a peer",
            server.device_name()
        )
    );
    assert!(
        thread_rows(&a).is_empty(),
        "no thread row for a viewer-only refusal"
    );

    a.shutdown().await;
    b.shutdown().await;
}

/// Issue #1200: `EnrollDirectPeer` turns a viewer-only host row into a peer
/// with the host person's approval — asking as `role: "peer"` for this
/// engine's own device id — and then a remote spawn reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enrolling_a_viewer_host_as_a_peer_makes_the_remote_spawn_work() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    let server = b.direct_server().expect("host listener");
    let address = format!("127.0.0.1:{}", server.port());

    // A pastes the host's own pairing string: a viewer-only row.
    rpc(
        &a,
        zeron_rpc::methods::ADD_DIRECT_HOST,
        json!({ "pairing": server.pairing("127.0.0.1").to_string() }),
    )
    .await
    .expect("addDirectHost from the pasted string");
    let row = || {
        HostBook::open(book_path(a_dir.path()))
            .hosts()
            .into_iter()
            .find(|host| host.id == address)
            .expect("the host row")
    };
    assert_eq!(
        row().device_id.as_deref(),
        Some(zeron_sync::direct::pairing::DEFAULT_DEVICE_ID),
        "pasting the host's string gives a viewer pairing"
    );
    assert!(
        HostBook::open(book_path(a_dir.path()))
            .peer_pairing(&b.core().device_id)
            .is_none(),
        "a viewer row is not a peer pairing"
    );

    // The person at B approves the engine's peer ask as it appears.
    let approve = async {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if let Some(ask) = server.pending_pair_requests().into_iter().next() {
                return server.approve_pairing(&ask.id).expect("the ask was live");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the engine never asked to enroll as a peer");
    };
    let (approved, enrolled) = tokio::join!(
        approve,
        rpc_direct(
            &a,
            zeron_rpc::methods::ENROLL_DIRECT_PEER,
            json!({ "id": address }),
        )
    );
    assert_eq!(approved.id, "device-a", "the host minted this engine's peer bearer");
    assert_eq!(
        approved.role,
        zeron_sync::direct::server::DeviceWsRole::Peer,
        "the enrolled bearer is a peer"
    );
    let enrolled = enrolled.expect("EnrollDirectPeer answers");
    assert_eq!(enrolled["ok"], json!(true), "{enrolled}");
    assert_eq!(enrolled["outcome"], json!("approved"), "{enrolled}");

    let book = HostBook::open(book_path(a_dir.path()));
    let row = row();
    assert!(
        book.peer_pairing(&b.core().device_id).is_some(),
        "after enrollment the row is a peer: {row:?}"
    );
    assert_eq!(row.device_id.as_deref(), Some("device-b"));

    // And a call now crosses the enrolled peer link.
    let answered = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::LOCAL_DEVICE,
        json!({}),
    )
    .await
    .expect("the enrolled peer link answers");
    assert_eq!(answered["deviceId"], json!("device-b"));

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_accept_reply_is_adopted_from_the_receipt() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    // The target accepts and writes its receipt, then the reply is lost.
    zeron_engine::spawns::set_spawn_failpoint_next("afterReceipt");
    let lost = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the lost reply is an error to the caller");
    assert!(
        lost.contains("receipt"),
        "the error says what will happen: {lost}"
    );
    zeron_engine::spawns::clear_spawn_failpoints();

    let entry = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .all()
        .into_iter()
        .next()
        .expect("the intent is durable");
    let spawn_id = entry.intent.spawn_id.clone();
    assert_eq!(
        entry.status,
        zeron_proto::spawn::SpawnIntentStatus::Pending,
        "a lost reply leaves the intent pending"
    );
    wait_for_peer_sync(
        || {
            a.core()
                .workspace
                .read_spawn_receipts()
                .unwrap_or_default()
                .iter()
                .any(|receipt| receipt.spawn_id == spawn_id && receipt.accepted)
        },
        "the receipt to replicate back",
    )
    .await;
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        },
        "A to adopt the thread from the receipt",
    )
    .await;
    let adopted = thread_rows(&a)
        .into_iter()
        .find(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        .expect("the adopted row");
    assert_eq!(adopted.device_id, "device-b");
    assert_eq!(
        a.core()
            .doc_host
            .spawn_intents()
            .unwrap()
            .get(&spawn_id)
            .unwrap()
            .status,
        zeron_proto::spawn::SpawnIntentStatus::Accepted
    );
    wait_for_peer_sync(
        || user_briefs(&b, &adopted.child_chat_id, S4_BRIEF) == 1,
        "the one run the receipt promised",
    )
    .await;
    assert_eq!(
        run_message_ids(&b, &adopted.child_chat_id)
            .into_iter()
            .filter(|id| id == &adopted.message_id)
            .count(),
        1,
        "the adoption starts no second run"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_between_the_claim_and_the_run_is_completed_by_boot_recovery() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    zeron_engine::spawns::set_spawn_failpoint_next("afterClaim");
    let _ = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the simulated crash stops after the claim");
    zeron_engine::spawns::clear_spawn_failpoints();
    let entry = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .all()
        .into_iter()
        .next()
        .expect("the parent's intent");
    let spawn_id = entry.intent.spawn_id.clone();
    let child = format!("thread-{spawn_id}");
    // The store root is the profile's; the claim is under it, whichever path
    // the profile chose.
    let claim = find_spawn_file(b_dir.path(), &spawn_id, "claim");
    assert!(claim.is_some(), "the claim survived");
    assert!(
        b.core()
            .workspace
            .spawn_receipt(&spawn_id)
            .unwrap()
            .is_none(),
        "no receipt before recovery"
    );
    assert!(
        b.core().workspace.chat(&child).unwrap().is_none(),
        "no chat"
    );
    let port = b.direct_server().unwrap().port();
    // A crash drops the sockets with the process; closing them explicitly is
    // the same signal to the parent's peer registry, without which its replica
    // would keep reading a listener that is gone.
    b.direct_server().unwrap().drop_connections();
    b.shutdown().await;
    drop(b);

    let b = assemble(b_dir.path(), "device-b", port).await;
    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .spawn_receipt(&spawn_id)
                .ok()
                .flatten()
                .is_some_and(|receipt| receipt.accepted)
        },
        "boot recovery to write the accepted receipt",
    )
    .await;
    // Nothing is done to the replica by hand: the room names its new instance,
    // and the replica asks for full state because the old cursor no longer
    // orders the restarted room (S6, unaided receipt replication).
    let identity = b
        .core()
        .repos
        .data_dir()
        .join("bots")
        .join(S4_BOT)
        .join("spawns")
        .join(&spawn_id);
    wait_for_peer_sync(
        || {
            identity.join("BOTS.md").is_file()
                && identity.join("MEMORY.md").is_file()
                && identity.join("memory").join("parser.md").is_file()
        },
        "recovery to apply the identity copy",
    )
    .await;
    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .chat(&child)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION))
        },
        "recovery to make the chat",
    )
    .await;
    wait_for_peer_sync(
        || user_briefs(&b, &child, S4_BRIEF) == 1,
        "recovery to queue and run the brief once",
    )
    .await;
    assert!(
        entries(&b, &child)
            .iter()
            .any(|entry| entry.role == zeron_doc::MessageRole::User
                && has_text(std::slice::from_ref(entry), "home is a copy taken at spawn")),
        "the brief carries the home-copy note"
    );
    wait_for_peer_receipt(&a, "device-b", &spawn_id).await;
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        },
        "A to adopt the recovered thread",
    )
    .await;

    // Repeating the delivery returns the same receipt and runs nothing again.
    let intent = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .get(&spawn_id)
        .unwrap()
        .intent;
    let bundle = compose_for(&a, S4_BOT);
    let again = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": intent, "bundle": bundle }),
    )
    .await
    .expect("the repeat is answered from the receipt");
    assert_eq!(again["childChatId"], json!(child));
    assert_eq!(
        run_message_ids(&b, &child)
            .into_iter()
            .filter(|id| id == &entry.intent.message_id)
            .count(),
        1
    );
    assert_eq!(user_briefs(&b, &child, S4_BRIEF), 1);

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_between_the_run_and_the_receipt_does_not_run_the_brief_twice() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    zeron_engine::spawns::set_spawn_failpoint_next("afterQueue");
    let _ = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the simulated crash stops after the queue");
    zeron_engine::spawns::clear_spawn_failpoints();
    let entry = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .all()
        .into_iter()
        .next()
        .expect("the parent's intent");
    let spawn_id = entry.intent.spawn_id.clone();
    let child = format!("thread-{spawn_id}");
    let message_id = entry.intent.message_id.clone();
    wait_for_peer_sync(
        || {
            run_message_ids(&b, &child)
                .iter()
                .filter(|id| **id == message_id)
                .count()
                == 1
        },
        "the one queued command before recovery",
    )
    .await;
    assert!(
        b.core()
            .workspace
            .spawn_receipt(&spawn_id)
            .unwrap()
            .is_none(),
        "no receipt before recovery"
    );
    assert!(
        b.core()
            .repos
            .data_dir()
            .join("bots")
            .join(S4_BOT)
            .join("spawns")
            .join(&spawn_id)
            .join("BOTS.md")
            .is_file(),
        "the identity copy was already applied"
    );
    let port = b.direct_server().unwrap().port();
    // A crash drops the sockets with the process; closing them explicitly is
    // the same signal to the parent's peer registry, without which its replica
    // would keep reading a listener that is gone.
    b.direct_server().unwrap().drop_connections();
    b.shutdown().await;
    drop(b);

    let b = assemble(b_dir.path(), "device-b", port).await;
    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .spawn_receipt(&spawn_id)
                .ok()
                .flatten()
                .is_some_and(|receipt| receipt.accepted)
        },
        "recovery to write the receipt it owed",
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    wait_for_peer_sync(
        || user_briefs(&b, &child, S4_BRIEF) == 1,
        "the brief to run exactly once",
    )
    .await;
    assert_eq!(
        run_message_ids(&b, &child)
            .into_iter()
            .filter(|id| id == &message_id)
            .count(),
        1,
        "recovery does not queue the same message again"
    );
    wait_for_peer_receipt(&a, "device-b", &spawn_id).await;
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        },
        "A to adopt the thread of the recovered receipt",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(user_briefs(&b, &child, S4_BRIEF), 1);

    a.shutdown().await;
    b.shutdown().await;
}

/// Wait for a receipt to replicate to the parent. Polled wider than the other
/// waits: a replica's apply and a tight reader contend for the same lock, and
/// the syncing actor must be given room to land the row.
async fn wait_for_peer_receipt(engine: &EngineRuntime, device: &str, spawn_id: &str) {
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            if let Some(peers) = engine.core().workspace.peer_registries() {
                if let Some(replica) = peers.replica(device) {
                    let doc = replica.lock().unwrap();
                    if doc
                        .spawn_receipt(spawn_id)
                        .ok()
                        .flatten()
                        .is_some_and(|receipt| receipt.accepted)
                    {
                        return;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for the receipt on {device}"));
}

fn find_spawn_file(
    data_dir: &std::path::Path,
    spawn_id: &str,
    name: &str,
) -> Option<std::path::PathBuf> {
    // The profile's store root sits beside the data dir; walk the test's own
    // directories rather than guess the profile layout.
    for entry in walkdir(data_dir) {
        if entry.file_name().is_some_and(|file| file == name)
            && entry
                .parent()
                .and_then(|parent| parent.file_name())
                .is_some_and(|file| file == spawn_id)
        {
            return Some(entry);
        }
    }
    None
}

fn walkdir(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walkdir(&path));
        } else {
            out.push(path);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// S5 — the spawn bundle and the thread-scoped identity
// ---------------------------------------------------------------------------

/// A harness that records what a run was handed, so the mesh test can read the
/// thread's copy the way its run does: the prompt it was given and the folder
/// it stands in. Registered over the mock by id, after assembly.
struct Recorder {
    requests: std::sync::Arc<std::sync::Mutex<Vec<zeron_proto::RunRequest>>>,
    /// When set, a turn waits for a permit before it answers: the parent
    /// restart test holds a remote turn open while it moves A.
    gate: Option<std::sync::Arc<tokio::sync::Semaphore>>,
}

#[async_trait::async_trait]
impl zeron_harness::Harness for Recorder {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Recorder"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> zeron_proto::SteeringMode {
        zeron_proto::SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[zeron_proto::ReasoningLevel] {
        &[zeron_proto::ReasoningLevel::Medium]
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    async fn models(&self) -> Result<Vec<zeron_proto::Model>, zeron_harness::HarnessError> {
        Ok(vec![zeron_proto::Model {
            kind: Default::default(),
            default: true,
            id: "mock-1".into(),
            label: "Mock 1".into(),
            provider: None,
            description: None,
            reasoning_levels: vec![zeron_proto::ReasoningLevel::Medium],
            options: vec![],
        }])
    }
    async fn run(
        &self,
        request: zeron_proto::RunRequest,
        _controls: zeron_harness::RunControls,
    ) -> Result<
        futures::stream::BoxStream<
            'static,
            Result<zeron_proto::AgentEvent, zeron_harness::HarnessError>,
        >,
        zeron_harness::HarnessError,
    > {
        self.requests.lock().expect("lock").push(request);
        if let Some(gate) = &self.gate {
            let permit = gate.acquire().await.expect("a gate permit");
            drop(permit);
        }
        let events = vec![
            Ok(zeron_proto::AgentEvent::TextDelta {
                text: "the remote thread's answer".into(),
            }),
            Ok(zeron_proto::AgentEvent::Done {
                status: zeron_proto::DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("mesh-thread".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

fn record_runs(
    engine: &EngineRuntime,
) -> std::sync::Arc<std::sync::Mutex<Vec<zeron_proto::RunRequest>>> {
    record_runs_with_gate(engine, None)
}

fn record_gated_runs(
    engine: &EngineRuntime,
) -> (
    std::sync::Arc<std::sync::Mutex<Vec<zeron_proto::RunRequest>>>,
    std::sync::Arc<tokio::sync::Semaphore>,
) {
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let requests = record_runs_with_gate(engine, Some(gate.clone()));
    (requests, gate)
}

fn record_runs_with_gate(
    engine: &EngineRuntime,
    gate: Option<std::sync::Arc<tokio::sync::Semaphore>>,
) -> std::sync::Arc<std::sync::Mutex<Vec<zeron_proto::RunRequest>>> {
    let requests: std::sync::Arc<std::sync::Mutex<Vec<zeron_proto::RunRequest>>> =
        std::sync::Arc::default();
    engine
        .core()
        .registry
        .register(std::sync::Arc::new(Recorder {
            requests: requests.clone(),
            gate,
        }));
    requests
}

/// The supervisor's own clock, shortened to the test's: the machinery is the
/// same, only the wait between looks is not five seconds.
fn fast_threads(engine: &EngineRuntime) {
    if let Some(threads) = engine.core().doc_host.bot_threads() {
        threads.set_timing(zeron_engine::bot_threads::Timing {
            tick: Duration::from_millis(100),
            retry: Duration::from_millis(20),
        });
    }
    if let Some(turns) = engine.core().doc_host.bot_turns() {
        turns.set_timing(zeron_engine::bot_turns::Timing {
            tick: Duration::from_millis(100),
            retry: Duration::from_millis(20),
        });
    }
}

/// The bot's `[result for …]` turns in its own conversation: one per report.
fn result_turns(engine: &EngineRuntime, chat: &str) -> usize {
    entries(engine, chat)
        .iter()
        .filter(|entry| entry.role == zeron_doc::MessageRole::User)
        .filter(|entry| has_text(std::slice::from_ref(entry), "[result for"))
        .count()
}

/// B's thread-scoped home for a spawn (`{data}/bots/<owner>/spawns/<id>`).
fn thread_copy(engine: &EngineRuntime, bot_id: &str, spawn_id: &str) -> std::path::PathBuf {
    bot_home(engine, bot_id).join("spawns").join(spawn_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bundle_over_the_limit_is_refused_by_name() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    // One file over the per-file limit: the refusal names it and the number.
    std::fs::write(
        bot_home(&a, S4_BOT).join("memory").join("huge.md"),
        vec![b'x'; 600 * 1024],
    )
    .unwrap();
    let error = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("an over-limit file is refused");
    assert!(
        error.contains("huge.md") && error.contains("512"),
        "the refusal names the file and the limit: {error}"
    );

    // And the whole bundle over 4 MiB is refused too, not truncated: nine
    // 500 KiB files are 4.4 MiB.
    std::fs::remove_file(bot_home(&a, S4_BOT).join("memory").join("huge.md")).unwrap();
    for index in 0..9 {
        std::fs::write(
            bot_home(&a, S4_BOT)
                .join("memory")
                .join(format!("bulk-{index}.md")),
            vec![b'x'; 500 * 1024],
        )
        .unwrap();
    }
    let error = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("an over-limit bundle is refused");
    assert!(
        error.contains("the bundle is 4.5 MiB; the limit is 4 MiB"),
        "the refusal names the size and the limit in the design's wording: {error}"
    );

    // Nothing was claimed on either side: the parent wrote no intent, and the
    // target made no chat.
    assert_eq!(
        a.core()
            .doc_host
            .spawn_intents()
            .map(|intents| intents.pending_of_bot(S4_BOT))
            .unwrap_or_default(),
        0,
        "a refused bundle writes no intent"
    );
    assert!(
        !b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .any(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION)),
        "the target made no chat"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_allow_listed_files_travel() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    let home = bot_home(&a, S4_BOT);
    std::fs::create_dir_all(home.join("workflows")).unwrap();
    std::fs::create_dir_all(home.join(".agents/skills/mine")).unwrap();
    std::fs::create_dir_all(home.join("assets")).unwrap();
    std::fs::write(home.join(".env"), "TOKEN=shh").unwrap();
    std::fs::write(home.join("assets").join("huge.bin"), vec![9u8; 700 * 1024]).unwrap();
    std::fs::write(
        home.join("workflows").join("development.yaml"),
        "id: development\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".agents/skills/mine").join("SKILL.md"),
        "---\nname: mine\ndescription: private\n---\n\nprivate words\n",
    )
    .unwrap();
    // An attached shared skill: the definition lives in this device's library,
    // and only its content may travel.
    let library = a.core().repos.data_dir().join("skills").join("review");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(
        library.join("SKILL.md"),
        "---\nname: review\ndescription: shared\n---\n\nshared review words\n",
    )
    .unwrap();
    rpc(
        &a,
        zeron_rpc::methods::SET_BOT_SKILLS,
        json!({ "botId": S4_BOT, "skills": ["review"] }),
    )
    .await
    .expect("attach the shared skill");

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || thread_copy(&b, S4_BOT, &spawn_id).join("BOTS.md").is_file(),
        "the identity copy on the target",
    )
    .await;
    let copy = thread_copy(&b, S4_BOT, &spawn_id);

    assert!(copy.join("BOTS.md").is_file());
    assert!(copy.join("MEMORY.md").is_file());
    assert!(copy.join("memory/parser.md").is_file());
    assert!(copy.join("workflows/development.yaml").is_file());
    assert!(copy.join(".agents/skills/mine/SKILL.md").is_file());
    // The shared definition travelled by content, as a real file rather than a
    // link into a library this machine does not have.
    let shared = copy.join(".agents/skills/review/SKILL.md");
    assert!(shared.is_file(), "the attached shared skill travelled");
    assert!(
        !std::fs::symlink_metadata(&shared).unwrap().is_symlink(),
        "a shared skill is materialized, not linked"
    );
    assert!(
        std::fs::read_to_string(&shared)
            .unwrap()
            .contains("shared review words")
    );
    // The allow-list held: a secret and a binary stayed behind.
    assert!(!copy.join(".env").exists(), "a .env does not travel");
    assert!(
        !walkdir(&copy).iter().any(|path| path.ends_with("huge.bin")),
        "a binary outside the allow-list does not travel"
    );
    assert!(!copy.join("assets").exists());

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remote_thread_reads_its_copy_and_its_memory_write_never_reaches_the_bots_home() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    let requests = record_runs(&b);
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || {
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.prompt.contains(S4_BRIEF))
        },
        "the target to run the brief",
    )
    .await;

    let copy = thread_copy(&b, S4_BOT, &spawn_id);
    let request = requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| request.prompt.contains(S4_BRIEF))
        .cloned()
        .expect("the thread's run");
    // The run stands in the copy, and its prompt is the copied identity.
    assert_eq!(request.cwd, copy.to_string_lossy());
    assert!(
        request.prompt.contains("the parser lives in parser/"),
        "the copied MEMORY.md is the run's memory: {}",
        request.prompt
    );
    assert!(
        request
            .prompt
            .contains(&copy.join("BOTS.md").to_string_lossy().into_owned()),
        "the prompt names the copy as the home: {}",
        request.prompt
    );
    // The brief says where it runs and that the copy is not the bot's home.
    assert!(
        user_briefs(&b, &child, S4_BRIEF) == 1 && {
            let notes = entries(&b, &child);
            notes.iter().any(|entry| {
                entry.parts.iter().any(|part| {
                    matches!(
                        part,
                        zeron_doc::MessagePart::Text { text, .. }
                            if text.contains("home is a copy taken at spawn")
                                && text.contains("device-b")
                    )
                })
            })
        },
        "the brief carries the target's own note"
    );
    // What the thread writes stays in the copy: `MEMORY.md` there is its own,
    // and the bot's home on A is untouched.
    let before = std::fs::read_to_string(bot_home(&a, S4_BOT).join("MEMORY.md")).unwrap();
    std::fs::write(copy.join("MEMORY.md"), "- learned on the build machine\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(bot_home(&a, S4_BOT).join("MEMORY.md")).unwrap(),
        before,
        "a memory write in the copy never reaches the bot's home"
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_mcp_server_is_named_not_dropped_silently() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    // A server this device holds and attaches to the bot; B has none of it.
    let listed = rpc(
        &a,
        zeron_rpc::methods::UPSERT_MCP_SERVER,
        json!({
            "name": "linear_work",
            "transport": "stdio",
            "command": "/bin/cat",
            "args": [],
        }),
    )
    .await
    .expect("upsertMcpServer");
    let id = listed["servers"]
        .as_array()
        .expect("servers")
        .iter()
        .find(|server| server["name"] == json!("linear_work"))
        .and_then(|server| server["id"].as_str())
        .expect("the server it just wrote")
        .to_string();
    rpc(
        &a,
        zeron_rpc::methods::SET_BOT_MCP_SERVERS,
        json!({ "botId": S4_BOT, "mcpServers": [id] }),
    )
    .await
    .expect("attach the server");

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted without its server");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();

    // The receipt says so, by name, rather than the run discovering it.
    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .spawn_receipt(&spawn_id)
                .ok()
                .flatten()
                .is_some_and(|receipt| receipt.problems.iter().any(|problem| problem.contains(&id)))
        },
        "the target's receipt to name the missing server",
    )
    .await;
    let receipt = b
        .core()
        .workspace
        .spawn_receipt(&spawn_id)
        .unwrap()
        .expect("the receipt");
    assert!(receipt.accepted);
    assert_eq!(
        receipt.problems,
        vec![format!("the MCP server `{id}` is not on `device-b`")]
    );

    // And the thread's brief says the same, so its run reads it and reports.
    wait_for_peer_sync(
        || {
            entries(&b, &child).iter().any(|entry| {
                entry.parts.iter().any(|part| {
                    matches!(
                        part,
                        zeron_doc::MessagePart::Text { text, .. } if text.contains(&id)
                    )
                })
            })
        },
        "the brief to name the missing server",
    )
    .await;

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_payload_that_does_not_verify_is_a_refused_receipt() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    // A spawn whose bundle was tampered in flight: the target verifies before
    // it writes, refuses the intent, and starts nothing.
    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("a first spawn supplies the intent's shape");
    let intent = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .get(spawned["spawnId"].as_str().unwrap())
        .expect("the parent's intent")
        .intent;
    let mut tampered = intent.clone();
    tampered.spawn_id = "spawn-tampered".into();
    tampered.message_id = "message-tampered".into();
    let mut bundle = compose_for(&a, S4_BOT);
    let file = bundle.files.first_mut().expect("the bundle has a file");
    file.bytes = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        b"tampered bytes",
    );

    let receipt = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": tampered, "bundle": bundle }),
    )
    .await
    .expect("the target answers a refusal");
    assert_eq!(receipt["accepted"], json!(false));
    assert!(
        receipt["refusal"]
            .as_str()
            .is_some_and(|reason| reason.contains("did not verify")),
        "the refusal names the failed verification: {receipt}"
    );
    // No chat, no run, and no identity copy for the refused spawn.
    assert!(
        b.core()
            .workspace
            .chat("thread-spawn-tampered")
            .unwrap()
            .is_none(),
        "a refused payload starts no chat"
    );
    assert!(!thread_copy(&b, S4_BOT, "spawn-tampered").exists());
    assert_eq!(
        b.core()
            .workspace
            .spawn_receipt("spawn-tampered")
            .unwrap()
            .expect("the refused receipt")
            .accepted,
        false
    );

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_subbot_whose_home_is_here_bundles_to_the_target() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;

    rpc(
        &a,
        zeron_rpc::methods::CREATE_SUBBOT,
        json!({
            "subbotId": "scout",
            "name": "Scout",
            "scope": "own",
            "ownerBotId": S4_BOT,
            "model": { "inheritParent": true },
        }),
    )
    .await
    .expect("createSubbot");
    let home = bot_home(&a, "scout");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("BOTS.md"), "You are Scout, a careful reader.\n").unwrap();

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b", "subbot": "scout" }),
    )
    .await
    .expect("a subbot home on this engine bundles to the target");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || thread_copy(&b, "scout", &spawn_id).join("BOTS.md").is_file(),
        "the subbot's identity copy on the target",
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(thread_copy(&b, "scout", &spawn_id).join("BOTS.md")).unwrap(),
        "You are Scout, a careful reader.\n"
    );
    wait_for_peer_sync(
        || b.core().workspace.chat(&child).ok().flatten().is_some_and(|chat| {
            chat.device_id == "device-b" && chat.subbot_id.as_deref() == Some("scout")
        }),
        "the target to make the subbot's child chat",
    )
    .await;
    wait_for_peer_sync(
        || user_briefs(&b, &child, S4_BRIEF) == 1,
        "the target to run the subbot's brief",
    )
    .await;

    a.shutdown().await;
    b.shutdown().await;
}

// ---------------------------------------------------------------------------
// S6 — supervision across the mesh
// ---------------------------------------------------------------------------

/// A settles once even when it was restarted while the remote turn was still
/// running: the thread row and intent are on disk, and the session row that
/// says the turn ended arrives over the replica when A comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parent_restart_mid_thread_still_reports_once() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    fast_threads(&a);
    fast_threads(&b);
    let (b_runs, gate) = record_gated_runs(&b);

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    let message_id = spawned["messageId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || b_runs.lock().expect("runs").len() == 1,
        "the target's one run to start",
    )
    .await;
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
                && a.core()
                    .workspace
                    .read_sessions()
                    .unwrap_or_default()
                    .iter()
                    .any(|session| {
                        session.chat_id == child
                            && session.device_id == "device-b"
                            && session.status == zeron_proto::SessionStatus::Working
                    })
        },
        "A to hold the thread and the target's running session row",
    )
    .await;

    // A goes away mid-turn; B finishes while A is down. Its receipt and
    // session rows are durable, so A's next boot has everything it needs.
    let port = a.direct_server().unwrap().port();
    a.direct_server().unwrap().drop_connections();
    a.shutdown().await;
    drop(a);
    gate.add_permits(1);
    wait_for_peer_sync(
        || {
            b.core()
                .workspace
                .read_sessions()
                .unwrap_or_default()
                .iter()
                .any(|session| {
                    session.chat_id == child
                        && session.device_id == "device-b"
                        && session.status == zeron_proto::SessionStatus::Idle
                })
        },
        "the gated turn to end while the parent is down",
    )
    .await;

    let a = assemble(a_dir.path(), "device-a", port).await;
    fast_threads(&a);
    wait_for_peer_sync(
        || result_turns(&a, S4_CONVERSATION) == 1,
        "A to report the finished thread once after its restart",
    )
    .await;
    wait_for_peer_sync(
        || {
            thread_rows(&a).iter().any(|thread| {
                thread.spawn_id.as_deref() == Some(spawn_id.as_str())
                    && thread.status.is_settled()
                    && thread.result_turn_id.is_some()
            })
        },
        "the restarted parent's settled row",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        result_turns(&a, S4_CONVERSATION),
        1,
        "a restart reports the one result once"
    );
    assert_eq!(
        b_runs.lock().expect("runs").len(),
        1,
        "the restart never replays the brief"
    );
    let entry = a
        .core()
        .doc_host
        .spawn_intents()
        .unwrap()
        .get(&spawn_id)
        .expect("the intent survived the restart");
    assert_eq!(
        entry.status,
        zeron_proto::spawn::SpawnIntentStatus::Accepted
    );
    assert_eq!(entry.intent.message_id, message_id);

    a.shutdown().await;
    b.shutdown().await;
}

/// A follow-up into a remote thread's chat is an ordinary command: it reopens
/// the settled row under its own message id, and its answer comes back once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follow_up_on_a_remote_thread_reopens_it_and_reports_once() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    fast_threads(&a);
    fast_threads(&b);
    let b_runs = record_runs(&b);

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || {
            thread_rows(&a).iter().any(|thread| {
                thread.spawn_id.as_deref() == Some(spawn_id.as_str())
                    && thread.status == zeron_proto::bot_thread::BotThreadStatus::Completed
                    && thread.result_turn_id.is_some()
            }) && result_turns(&a, S4_CONVERSATION) == 1
        },
        "the first turn to settle and report",
    )
    .await;
    let first = thread_rows(&a)
        .into_iter()
        .find(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        .expect("the thread row");
    let first_result = first.result_turn_id.clone().expect("the first report");

    const FOLLOW_UP: &str = "now check the parser edge cases";
    const FOLLOW_ID: &str = "follow-up-1";
    a.core()
        .doc_host
        .queue_command(&child, run_request(FOLLOW_UP, FOLLOW_ID))
        .expect("the follow-up command");
    // The command plane reopens the parent's row under the message the send
    // wrote, before the target has even drained it.
    wait_for_peer_sync(
        || {
            thread_rows(&a).iter().any(|thread| {
                thread.spawn_id.as_deref() == Some(spawn_id.as_str())
                    && thread.message_id == FOLLOW_ID
                    && thread.continued
                    && !thread.status.is_settled()
            })
        },
        "the follow-up to reopen the thread row",
    )
    .await;
    wait_for_peer_sync(
        || {
            thread_rows(&a).iter().any(|thread| {
                thread.spawn_id.as_deref() == Some(spawn_id.as_str())
                    && thread.status == zeron_proto::bot_thread::BotThreadStatus::Completed
                    && thread
                        .result_turn_id
                        .as_deref()
                        .is_some_and(|turn| turn != first_result)
            }) && result_turns(&a, S4_CONVERSATION) == 2
        },
        "the follow-up's one report",
    )
    .await;
    assert_eq!(
        b_runs
            .lock()
            .expect("runs")
            .iter()
            .filter(|request| request.prompt.contains(FOLLOW_UP))
            .count(),
        1,
        "the follow-up runs once on the target"
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        result_turns(&a, S4_CONVERSATION),
        2,
        "one report for the brief and one for the follow-up"
    );

    a.shutdown().await;
    b.shutdown().await;
}

/// A target that goes quiet mid-turn leaves the thread open: its session row
/// is the only witness, and a missing row is not a verdict. Nothing starts a
/// second thread or a second run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_target_that_goes_quiet_leaves_the_thread_open_and_never_respawns_it() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    fast_threads(&a);
    fast_threads(&b);
    let (b_runs, _gate) = record_gated_runs(&b);

    let spawned = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the spawn is accepted");
    let spawn_id = spawned["spawnId"].as_str().unwrap().to_string();
    let child = spawned["childChatId"].as_str().unwrap().to_string();
    wait_for_peer_sync(
        || b_runs.lock().expect("runs").len() == 1,
        "the target's one run to start and then hang",
    )
    .await;
    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
                && a.core()
                    .workspace
                    .read_sessions()
                    .unwrap_or_default()
                    .iter()
                    .any(|session| {
                        session.chat_id == child
                            && session.device_id == "device-b"
                            && session.status == zeron_proto::SessionStatus::Working
                    })
        },
        "A to see the target running",
    )
    .await;
    let chat_count = b
        .core()
        .workspace
        .read_chats()
        .unwrap()
        .iter()
        .filter(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION))
        .count();
    let run_count = run_message_ids(&b, &child).len();
    assert_eq!(run_count, 1, "one durable driver on the target");

    // The target disappears without ever answering.
    b.direct_server().unwrap().drop_connections();
    b.shutdown().await;
    drop(b);
    tokio::time::sleep(Duration::from_secs(3)).await;

    let row = thread_rows(&a)
        .into_iter()
        .find(|thread| thread.spawn_id.as_deref() == Some(spawn_id.as_str()))
        .expect("the thread is still there");
    assert!(
        !row.status.is_settled(),
        "a quiet target is not a verdict: {:?}",
        row.status
    );
    assert!(row.result_turn_id.is_none());
    assert_eq!(thread_rows(&a).len(), 1, "no second thread row was made");
    let intents = a.core().doc_host.spawn_intents().expect("intents");
    assert_eq!(intents.all().len(), 1, "no automatic retry intent");
    assert_eq!(
        intents.get(&spawn_id).unwrap().status,
        zeron_proto::spawn::SpawnIntentStatus::Accepted
    );
    assert_eq!(
        result_turns(&a, S4_CONVERSATION),
        0,
        "nothing is reported before the turn ends"
    );
    assert_eq!(
        b_runs.lock().expect("runs").len(),
        1,
        "the parent never replays the brief"
    );
    assert_eq!(chat_count, 1, "the target made exactly its one child chat");
    assert_eq!(run_count, 1, "and never queued a second run");

    a.shutdown().await;
}

/// A pending intent counts against the bot's open-thread cap: a spawn whose
/// receipt has not come back is still an open thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_intent_counts_against_the_bots_open_thread_cap() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    rpc(
        &a,
        zeron_rpc::methods::SET_BOT_THREAD_LIMITS,
        json!({ "botId": S4_BOT, "openPerBot": 1 }),
    )
    .await
    .expect("the bot's cap is one");

    zeron_engine::spawns::set_spawn_failpoint_next("afterClaim");
    let _ = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect_err("the lost reply leaves the intent pending");
    zeron_engine::spawns::clear_spawn_failpoints();

    let intents = a.core().doc_host.spawn_intents().expect("intents");
    assert_eq!(intents.all().len(), 1);
    assert_eq!(
        intents.all()[0].status,
        zeron_proto::spawn::SpawnIntentStatus::Pending
    );
    assert_eq!(intents.pending_of_bot(S4_BOT), 1);

    let refused = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": "a second, while the first is in flight", "device": "device-b" }),
    )
    .await
    .expect_err("an in-flight intent holds the one open slot");
    assert!(
        refused.contains("already has 1 threads running") && refused.contains("limit is 1"),
        "the refusal counts the pending intent and names the number: {refused}"
    );
    assert_eq!(
        intents.all().len(),
        1,
        "a refused admission writes no second intent"
    );
    assert!(
        !b.core()
            .workspace
            .read_chats()
            .unwrap_or_default()
            .iter()
            .any(|chat| chat.parent_chat_id.as_deref() == Some(S4_CONVERSATION)),
        "the refused second spawn started nothing"
    );

    a.shutdown().await;
    b.shutdown().await;
}

/// A receipt that arrives after the parent reported the intent expired is
/// still an accepted run: the target says it is durable, so the parent adopts
/// it rather than orphaning it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_accepted_receipt_is_adopted_after_the_intent_expired() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let a = assemble(a_dir.path(), "device-a", 0).await;
    let b = assemble(b_dir.path(), "device-b", 0).await;
    pair(&a, a_dir.path(), &b).await;
    s4_bot(&a).await;
    wait_for_device(&a, &b.core().device_id).await;
    fast_threads(&a);
    fast_threads(&b);

    // A first spawn supplies the intent's real shape (binding, bundle, parent).
    let first = rpc(
        &a,
        zeron_rpc::methods::SPAWN_BOT_THREAD,
        json!({ "botId": S4_BOT, "brief": S4_BRIEF, "device": "device-b" }),
    )
    .await
    .expect("the first spawn");
    let intents = a.core().doc_host.spawn_intents().expect("intents");
    let mut late = intents
        .get(first["spawnId"].as_str().unwrap())
        .expect("the first intent")
        .intent;
    late.spawn_id = "spawn-expired-then-accepted".into();
    late.message_id = "message-expired-then-accepted".into();
    late.brief = "a late accepted run".into();
    late.first_message = late.brief.clone();
    late.created_at = chrono::Utc::now();
    late.deadline = chrono::Utc::now() + chrono::Duration::seconds(30);
    intents.insert(late.clone());
    intents.mark_expired(&late.spawn_id);
    assert_eq!(
        intents.get(&late.spawn_id).unwrap().status,
        zeron_proto::spawn::SpawnIntentStatus::Expired
    );

    let receipt = call_peer(
        &a,
        &b.core().device_id,
        zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
        json!({ "intent": late, "bundle": compose_for(&a, S4_BOT) }),
    )
    .await
    .expect("the target accepts the intent");
    assert_eq!(receipt["accepted"], json!(true));
    assert_eq!(
        receipt["childChatId"],
        json!(format!("thread-{}", late.spawn_id))
    );

    wait_for_peer_sync(
        || {
            thread_rows(&a)
                .iter()
                .any(|thread| thread.spawn_id.as_deref() == Some(late.spawn_id.as_str()))
        },
        "the parent to adopt the late accepted receipt",
    )
    .await;
    assert_eq!(
        intents.get(&late.spawn_id).unwrap().status,
        zeron_proto::spawn::SpawnIntentStatus::Accepted,
        "an expired intent goes to accepted when its late receipt says the run was durable"
    );
    wait_for_peer_sync(
        || {
            thread_rows(&a).iter().any(|thread| {
                thread.spawn_id.as_deref() == Some(late.spawn_id.as_str())
                    && thread.status.is_settled()
            })
        },
        "the adopted run to finish and settle",
    )
    .await;

    a.shutdown().await;
    b.shutdown().await;
}
