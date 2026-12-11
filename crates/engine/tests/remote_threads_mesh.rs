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
    assert!(redial.is_err(), "a revoked bearer cannot re-dial: {redial:?}");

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
    assert!(!zeron_rpc::peer_allowed(
        zeron_rpc::methods::GET_DIRECT_SYNC,
        &json!({})
    ));
    assert!(!zeron_rpc::peer_allowed(
        zeron_rpc::methods::LIST_HARNESSES,
        &json!({})
    ));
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
