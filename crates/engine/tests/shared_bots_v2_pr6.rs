//! Shared Bot v2 PR 6: owner-unreachable peer fallback and sync UI state.
//! Covers paired-active-member candidate selection, adopting the highest
//! valid verified release, refusing to use or auto-pair unpaired members,
//! tampered peer releases, owner revocation never falling back, a peer
//! release revoking this device and stopping sync, and the local outbox
//! staying local while the owner is offline and flushing directly on return.

use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId,
    SharedBotSyncSource, SharedMessageDraft, WorkspaceScope,
};
use zeron_proto::{
    DeviceGrant, SharedBot, SharedBotRole, SharedBotStatus, SharedMemberState, SharedMemoryEntry,
    SharedSubject,
};
use zeron_rpc::methods;
use zeron_sync::direct::Pairing;

fn host_config(dir: &std::path::Path, port: u16) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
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

async fn assemble(dir: &std::path::Path, device_id: &str, port: u16) -> EngineRuntime {
    std::fs::write(dir.join("device-id"), device_id).expect("device id");
    let config = host_config(dir, port);
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles with a direct listener")
}

fn book_path(dir: &std::path::Path) -> std::path::PathBuf {
    HostBook::path_for(dir, None)
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
    listener.local_addr().expect("probe addr").port()
}

async fn pair(asker: &EngineRuntime, asker_dir: &std::path::Path, host: &EngineRuntime) {
    let asker_id = asker.core().device_id.clone();
    let host_id = host.core().device_id.clone();
    let server = host.direct_server().expect("host listener");
    let approved = server
        .file_pairing_ask(&format!("peer {asker_id}"), &asker_id)
        .await
        .expect("host pairs peer");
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
            methods::ADD_DIRECT_HOST,
            json!({ "pairing": pairing.to_string() }),
        )
        .await
        .expect("asker keeps approved host");
    let book = HostBook::open(book_path(asker_dir));
    assert!(book.peer_pairing(&host_id).is_some(), "book learnt host id");
}

async fn pair_both(
    asker: &EngineRuntime,
    asker_dir: &std::path::Path,
    host: &EngineRuntime,
    host_dir: &std::path::Path,
) {
    pair(asker, asker_dir, host).await;
    pair(host, host_dir, asker).await;
}

async fn rpc(runtime: &EngineRuntime, method: &str, params: Value) -> Result<Value, String> {
    zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

async fn wait_until<F: FnMut() -> bool>(what: &str, mut check: F) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if check() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn owner_subject(device: &str) -> SharedSubject {
    SharedSubject {
        member_id: "owner".into(),
        peer_device_id: device.into(),
        role: SharedBotRole::Owner,
        state: SharedMemberState::Active,
    }
}

fn new_bot() -> SharedBot {
    SharedBot {
        id: "team".into(),
        title: "Team bot".into(),
        owner_member_id: "owner".into(),
        owner_device_id: String::new(),
        status: SharedBotStatus::Active,
        share_messages: true,
        share_memory: true,
    }
}

async fn create_holding_identity(holder: &EngineRuntime) -> (String, DeviceGrant) {
    let created = rpc(holder, methods::CREATE_USER_ID, json!({}))
        .await
        .expect("user id created");
    let user_id = created["userId"].as_str().expect("user id").to_string();
    let offer = rpc(
        holder,
        methods::CREATE_DEVICE_LINK_OFFER,
        json!({"deviceName": "Holder", "platform": "macos"}),
    )
    .await
    .expect("self offer");
    let answer = rpc(
        holder,
        methods::APPROVE_DEVICE_LINK_OFFER,
        json!({"offer": offer}),
    )
    .await
    .expect("self offer approved by holding key");
    let accepted = rpc(
        holder,
        methods::ACCEPT_DEVICE_LINK_ANSWER,
        json!({"answer": answer}),
    )
    .await
    .expect("self grant accepted");
    let grant: DeviceGrant = serde_json::from_value(accepted["grant"].clone()).unwrap();
    assert_eq!(grant.user_id.as_str(), user_id);
    (user_id, grant)
}

async fn invite_and_accept(
    owner: &EngineRuntime,
    member: &EngineRuntime,
    member_id: &str,
    device_id: &str,
) {
    let (_user_id, grant) = create_holding_identity(member).await;
    rpc(
        owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "team",
            "memberId": member_id,
            "peerDeviceId": device_id,
            "grant": serde_json::to_value(&grant).unwrap(),
        }),
    )
    .await
    .expect("invite delivered");
    rpc(
        member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": member_id }),
    )
    .await
    .expect("invite accepted");
}

fn write_memory(owner: &EngineRuntime, body: &str, revision: u64) -> u64 {
    let store = owner.core().shared_bots();
    store
        .write_memory_entry(
            &owner_subject(&owner.core().device_id),
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: body.into(),
                revision,
                updated_at: Utc::now(),
            },
        )
        .expect("owner memory write");
    store.latest_release("team").unwrap().unwrap().generation
}

fn release_generation(runtime: &EngineRuntime) -> Option<u64> {
    runtime
        .core()
        .shared_bots()
        .latest_release("team")
        .ok()
        .flatten()
        .map(|release| release.generation)
}

fn replica_has_body(runtime: &EngineRuntime, body: &str) -> bool {
    runtime
        .core()
        .shared_bots()
        .replica_memory("team")
        .ok()
        .flatten()
        .is_some_and(|memory| memory.entries.iter().any(|entry| entry.body == body))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_fallback_adopts_highest_valid_verified_release_from_paired_active_peers() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let carol_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let alice_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let carol = assemble(carol_dir.path(), "device-carol", 0).await;

    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&carol, carol_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &carol, carol_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    invite_and_accept(&owner, &carol, "carol", "device-carol").await;

    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("all members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
            && release_generation(&carol) == Some(baseline)
    })
    .await;

    // Bob goes offline. Alice and Carol advance independently while the owner
    // only stays reachable to them one at a time.
    bob.shutdown().await;
    drop(bob);
    let alice_gen = write_memory(&owner, "line one", 1);
    wait_until("alice and carol adopt generation one", || {
        release_generation(&alice) == Some(alice_gen)
            && release_generation(&carol) == Some(alice_gen)
    })
    .await;
    alice.shutdown().await;
    drop(alice);
    // Carol's final release carries every new shared resource kind a peer
    // fallback must deliver: a room, a message in it, shared memory, and an
    // open memory proposal.
    owner
        .core()
        .shared_bots()
        .create_room(&owner_subject("device-owner"), "team", "planning", "Planning")
        .expect("owner creates a room");
    owner
        .core()
        .shared_bots()
        .submit_message(
            &owner_subject("device-owner"),
            "team",
            "owner-planning-message",
            SharedMessageDraft {
                room_id: "planning".into(),
                author_member_id: "owner".into(),
                author_device_id: "device-owner".into(),
                kind: Default::default(),
                text: "planning message".into(),
                reply_to: None,
                created_at: Utc::now(),
            },
        )
        .expect("owner posts a message");
    owner
        .core()
        .shared_bots()
        .submit_memory_proposal(
            &owner_subject("device-owner"),
            "team",
            "owner-proposal",
            "notes",
            "proposed body",
            None,
            "please review",
        )
        .expect("owner opens a memory proposal");
    let carol_gen = write_memory(&owner, "line two", 2);
    assert!(carol_gen > alice_gen);
    wait_until("carol adopts generation two", || {
        release_generation(&carol) == Some(carol_gen)
            && replica_has_body(&carol, "line two")
    })
    .await;

    // Owner is now unreachable. Bob restarts holding only the baseline and
    // must fall back to a paired active peer, choosing Carol's highest valid
    // generation over Alice's older one.
    owner.shutdown().await;
    drop(owner);
    let _alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let bob_store = bob.core().shared_bots();
    wait_until("bob falls back to the highest paired peer release", || {
        release_generation(&bob) == Some(carol_gen)
            && replica_has_body(&bob, "line two")
            && bob_store
                .local_membership("team")
                .ok()
                .flatten()
                .is_some_and(|membership| {
                    membership.sync_source == Some(SharedBotSyncSource::Peer)
                        && membership.sync_peer_device_id.as_deref() == Some("device-carol")
                })
    })
    .await;
    assert!(
        bob_store
            .rooms("team")
            .unwrap()
            .iter()
            .any(|room| room.id == "planning" && room.title == "Planning"),
        "peer fallback delivers the new shared room"
    );
    assert!(
        bob_store
            .messages("team")
            .unwrap()
            .iter()
            .any(|message| message.room_id == "planning" && message.text == "planning message"),
        "peer fallback delivers the new shared message"
    );
    assert!(
        bob_store
            .memory_proposals("team")
            .unwrap()
            .iter()
            .any(|proposal| proposal.key == "notes" && proposal.body == "proposed body"),
        "peer fallback delivers the new memory proposal"
    );
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.state, SharedMemberState::Active);
    assert_eq!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(
        membership.sync_peer_device_id.as_deref(),
        Some("device-carol")
    );
    assert_eq!(membership.last_verified_epoch, Some(1));
    assert_eq!(membership.last_verified_generation, Some(carol_gen));
    assert!(
        membership
            .last_verified_at
            .is_some_and(|at| Utc::now() - at < ChronoDuration::minutes(1)),
        "last verified timestamp is recent"
    );
    let release = bob_store.latest_release("team").unwrap().unwrap();
    bob_store
        .verify_release(&release)
        .expect("peer fallback release still verifies with the owner trust anchor");
    assert_eq!(release.generation, carol_gen);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpaired_active_member_is_not_a_candidate_and_never_auto_paired() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let carol_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let alice_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let carol = assemble(carol_dir.path(), "device-carol", 0).await;

    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&carol, carol_dir.path(), &owner, owner_dir.path()).await;
    // Bob and Alice are pinned peers; Bob and Carol are not (and sharing a
    // Shared Bot must never create that pairing).
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    invite_and_accept(&owner, &carol, "carol", "device-carol").await;

    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("all members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
            && release_generation(&carol) == Some(baseline)
    })
    .await;

    bob.shutdown().await;
    drop(bob);
    let alice_gen = write_memory(&owner, "paired line", 1);
    wait_until("alice and carol adopt generation one", || {
        release_generation(&alice) == Some(alice_gen)
            && release_generation(&carol) == Some(alice_gen)
    })
    .await;
    alice.shutdown().await;
    drop(alice);
    let carol_gen = write_memory(&owner, "unpaired line", 2);
    wait_until("carol adopts generation two", || {
        release_generation(&carol) == Some(carol_gen)
    })
    .await;

    owner.shutdown().await;
    drop(owner);
    let _alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let bob_store = bob.core().shared_bots();
    wait_until("bob falls back only to its paired peer", || {
        release_generation(&bob) == Some(alice_gen)
            && replica_has_body(&bob, "paired line")
            && bob_store
                .local_membership("team")
                .ok()
                .flatten()
                .is_some_and(|membership| {
                    membership.sync_source == Some(SharedBotSyncSource::Peer)
                        && membership.sync_peer_device_id.as_deref() == Some("device-alice")
                })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(release_generation(&bob), Some(alice_gen));
    assert!(!replica_has_body(&bob, "unpaired line"));
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(
        membership.sync_peer_device_id.as_deref(),
        Some("device-alice")
    );
    assert_eq!(membership.last_verified_generation, Some(alice_gen));
    let book = HostBook::open(book_path(bob_dir.path()));
    assert!(
        book.peer_pairing("device-carol").is_none(),
        "Shared Bot membership never auto-pairs a peer"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_revocation_refusal_does_not_fall_back_to_a_peer_release() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", 0).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("both members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
    })
    .await;

    bob.shutdown().await;
    drop(bob);
    rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER,
        json!({ "sharedBotId": "team", "memberId": "bob" }),
    )
    .await
    .expect("bob revoked on the owner");
    let revoked_gen = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    assert!(revoked_gen > baseline);
    wait_until("alice gets the release that revokes bob", || {
        release_generation(&alice) == Some(revoked_gen)
    })
    .await;

    // Bob restarts while the owner is reachable. The owner answers with a
    // revocation error; that refusal must stop sync without consulting the
    // paired peer that already holds the newer release.
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let bob_store = bob.core().shared_bots();
    wait_until("bob records the owner's revocation", || {
        bob_store
            .local_membership("team")
            .ok()
            .flatten()
            .is_some_and(|membership| membership.state == SharedMemberState::Revoked)
    })
    .await;
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_ne!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(membership.sync_peer_device_id, None);
    assert_eq!(membership.last_verified_generation, Some(baseline));
    assert_eq!(release_generation(&bob), Some(baseline));
    assert_ne!(release_generation(&bob), Some(revoked_gen));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_release_revoking_this_device_marks_revoked_and_stops_sync() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", 0).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("both members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
    })
    .await;

    bob.shutdown().await;
    drop(bob);
    rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER,
        json!({ "sharedBotId": "team", "memberId": "bob" }),
    )
    .await
    .expect("bob revoked on the owner");
    let revoked_gen = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("alice gets the release that revokes bob", || {
        release_generation(&alice) == Some(revoked_gen)
    })
    .await;

    // The owner is offline, so Bob can only learn about its revocation from
    // Alice's newer verified peer release.
    owner.shutdown().await;
    drop(owner);
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let bob_store = bob.core().shared_bots();
    wait_until("bob marks itself revoked from the peer's refusal", || {
        bob_store
            .local_membership("team")
            .ok()
            .flatten()
            .is_some_and(|membership| membership.state == SharedMemberState::Revoked)
    })
    .await;
    // Alice's latest verified release already lists Bob as revoked, so its
    // peer-serving path refuses Bob with a revocation error rather than
    // serving the release. Bob must record revocation and stop syncing.
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_ne!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(membership.last_verified_generation, Some(baseline));
    assert_eq!(release_generation(&bob), Some(baseline));
    assert_ne!(release_generation(&bob), Some(revoked_gen));

    // Sync has stopped: a subscription is refused locally and no further
    // verification runs while the local binding is revoked.
    let refused = rpc(
        &bob,
        methods::ENQUEUE_SHARED_OUTBOX_ITEM,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "after-revoke",
            "draft": { "roomId": "shared", "kind": "user", "text": "blocked" },
        }),
    )
    .await
    .expect_err("revoked member cannot submit");
    assert!(refused.contains("revoked"), "{refused}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(release_generation(&bob), Some(baseline));
    assert_eq!(
        bob_store.local_membership("team").unwrap().unwrap().state,
        SharedMemberState::Revoked
    );
    assert!(bob_store.pending_outbox("team").unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outbox_stays_local_while_owner_offline_and_flushes_directly_on_return() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", 0).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("both members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
    })
    .await;

    owner.shutdown().await;
    drop(owner);
    let enqueued = rpc(
        &alice,
        methods::ENQUEUE_SHARED_OUTBOX_ITEM,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "offline-note",
            "draft": { "roomId": "shared", "kind": "user", "text": "queued offline" },
        }),
    )
    .await
    .expect("enqueue while owner is offline");
    assert_eq!(enqueued["state"], json!("pending"));
    let alice_store = alice.core().shared_bots();
    let bob_store = bob.core().shared_bots();

    // Let several sync ticks run. Alice may fall back to Bob's verified
    // release, but outbox rows never leave Alice for a peer.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(alice_store.pending_outbox("team").unwrap().len(), 1);
    assert!(
        bob_store
            .messages("team")
            .unwrap()
            .iter()
            .all(|message| message.text != "queued offline"),
        "peer must never relay the outbox"
    );
    assert_eq!(release_generation(&bob), Some(baseline));
    assert!(bob_store.pending_outbox("team").unwrap().is_empty());

    // The owner returns: Alice flushes the same idempotency key directly to
    // the owner and returns to owner-sourced sync.
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let owner_store = owner.core().shared_bots();
    wait_until("owner accepts the queued outbox item", || {
        owner_store
            .messages("team")
            .map(|messages| {
                messages
                    .iter()
                    .any(|message| message.text == "queued offline")
            })
            .unwrap_or(false)
            && alice_store.pending_outbox("team").unwrap().is_empty()
    })
    .await;
    wait_until("alice returns to owner-sourced verification", || {
        alice_store
            .local_membership("team")
            .ok()
            .flatten()
            .is_some_and(|membership| {
                membership.sync_source == Some(SharedBotSyncSource::Owner)
                    && membership.sync_peer_device_id.is_none()
                    && membership.last_verified_generation.unwrap_or(0) > baseline
            })
    })
    .await;
    let membership = alice_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.sync_source, Some(SharedBotSyncSource::Owner));
    assert!(membership.last_verified_generation.unwrap() > baseline);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tampered_peer_release_is_not_adopted() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", 0).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;
    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("both members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
    })
    .await;

    bob.shutdown().await;
    drop(bob);
    let newer_gen = write_memory(&owner, "tampered line", 1);
    wait_until("alice adopts the newer release", || {
        release_generation(&alice) == Some(newer_gen)
    })
    .await;

    // The owner leaves; Alice's persisted release is tampered with before Bob
    // can fall back to it.
    owner.shutdown().await;
    drop(owner);
    let release_path = alice_dir
        .path()
        .join("shared-bots")
        .join("team")
        .join("shared-bot-release.json");
    let mut release: Value =
        serde_json::from_slice(&std::fs::read(&release_path).unwrap()).unwrap();
    let signature = release["signature"].as_str().expect("signature").to_string();
    let first = signature.chars().next().expect("sig char");
    let replacement = if first == 'A' { 'B' } else { 'A' };
    let tampered = format!("{replacement}{}", &signature[first.len_utf8()..]);
    release["signature"] = json!(tampered);
    std::fs::write(&release_path, serde_json::to_vec(&release).unwrap()).unwrap();
    assert!(
        alice
            .core()
            .shared_bots()
            .verified_latest_release("team")
            .expect("store reads the tampered release")
            .is_none(),
        "tampered release no longer verifies and is not served by the peer"
    );

    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let bob_store = bob.core().shared_bots();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(release_generation(&bob), Some(baseline));
    assert!(!replica_has_body(&bob, "tampered line"));
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.state, SharedMemberState::Active);
    assert_ne!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(membership.last_verified_generation, Some(baseline));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn older_peer_release_is_not_adopted_and_current_replica_stays() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let alice_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;

    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    owner
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("shared bot created");
    invite_and_accept(&owner, &alice, "alice", "device-alice").await;
    invite_and_accept(&owner, &bob, "bob", "device-bob").await;

    let baseline = owner
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("both members adopt the baseline release", || {
        release_generation(&alice) == Some(baseline)
            && release_generation(&bob) == Some(baseline)
    })
    .await;

    // Alice stays behind at the baseline while Bob follows the owner to a
    // newer release.
    alice.shutdown().await;
    drop(alice);
    let newer_gen = write_memory(&owner, "newer line", 1);
    wait_until("bob adopts the newer owner release", || {
        release_generation(&bob) == Some(newer_gen) && replica_has_body(&bob, "newer line")
    })
    .await;

    // The owner leaves; Alice restarts holding only the older baseline. Bob
    // asks its only paired peer and gets `unchanged` for that older release.
    // It must keep its newer replica and verification metadata.
    owner.shutdown().await;
    drop(owner);
    // Keep Alice paired so she can still serve Bob, but make her own dial to
    // Bob fail so she cannot first pull Bob's newer release and catch up.
    let dead_port = free_loopback_port();
    let mut alice_book = HostBook::open(book_path(alice_dir.path()));
    for mut host in alice_book.hosts() {
        if host.device_id.as_deref() == Some("device-bob") {
            let pairing = Pairing::parse(&host.pairing).expect("alice's bob pairing");
            host.pairing = Pairing {
                port: dead_port,
                ..pairing
            }
            .to_string();
            alice_book.upsert(host).expect("rewrite alice's bob pairing");
        }
    }
    let _alice = assemble(alice_dir.path(), "device-alice", alice_port).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let bob_store = bob.core().shared_bots();
    assert_eq!(release_generation(&bob), Some(newer_gen));
    assert!(replica_has_body(&bob, "newer line"));
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.state, SharedMemberState::Active);
    assert_eq!(membership.sync_source, Some(SharedBotSyncSource::Owner));
    assert_eq!(membership.sync_peer_device_id, None);
    assert_eq!(membership.last_verified_generation, Some(newer_gen));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_owner_peer_release_is_not_adopted_and_current_replica_stays() {
    let owner_a_dir = tempfile::tempdir().unwrap();
    let alice_a_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let owner_b_dir = tempfile::tempdir().unwrap();
    let alice_b_dir = tempfile::tempdir().unwrap();
    let bob_b_dir = tempfile::tempdir().unwrap();
    let owner_a_port = free_loopback_port();
    let alice_a_port = free_loopback_port();
    let bob_port = free_loopback_port();
    let owner_b_port = free_loopback_port();
    let alice_b_port = free_loopback_port();
    let bob_b_port = free_loopback_port();
    let owner_a = assemble(owner_a_dir.path(), "device-owner-a", owner_a_port).await;
    let alice_a = assemble(alice_a_dir.path(), "device-alice", alice_a_port).await;
    let bob = assemble(bob_dir.path(), "device-bob", bob_port).await;
    let owner_b = assemble(owner_b_dir.path(), "device-owner-b", owner_b_port).await;
    let alice_b = assemble(alice_b_dir.path(), "device-alice", alice_b_port).await;
    let bob_b = assemble(bob_b_dir.path(), "device-bob", bob_b_port).await;

    pair_both(&alice_a, alice_a_dir.path(), &owner_a, owner_a_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner_a, owner_a_dir.path()).await;
    let _ = create_holding_identity(&owner_a).await;
    owner_a
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner-a"), new_bot())
        .expect("owner A shared bot created");
    // Bob's owner-A release lists device-alice as an active paired candidate.
    invite_and_accept(&owner_a, &alice_a, "alice", "device-alice").await;
    invite_and_accept(&owner_a, &bob, "bob", "device-bob").await;
    let owner_a_gen = write_memory(&owner_a, "owner a line", 1);
    wait_until("bob adopts owner A's replica", || {
        release_generation(&bob) == Some(owner_a_gen)
            && replica_has_body(&bob, "owner a line")
    })
    .await;

    // Owner B runs another Shared Bot with the same id `team` and a device id
    // `device-alice` that is active in its release. Bob pairs to that Alice
    // engine only; its Shared Bot membership stays bound to owner A.
    pair_both(&alice_b, alice_b_dir.path(), &owner_b, owner_b_dir.path()).await;
    pair_both(&bob_b, bob_b_dir.path(), &owner_b, owner_b_dir.path()).await;
    let _ = create_holding_identity(&owner_b).await;
    owner_b
        .core()
        .shared_bots()
        .create_shared_bot(&owner_subject("device-owner-b"), new_bot())
        .expect("owner B shared bot created");
    invite_and_accept(&owner_b, &alice_b, "alice", "device-alice").await;
    invite_and_accept(&owner_b, &bob_b, "bob", "device-bob").await;
    let owner_b_baseline = owner_b
        .core()
        .shared_bots()
        .latest_release("team")
        .unwrap()
        .unwrap()
        .generation;
    wait_until("owner B members adopt the baseline release", || {
        release_generation(&alice_b) == Some(owner_b_baseline)
            && release_generation(&bob_b) == Some(owner_b_baseline)
    })
    .await;
    // Bob's only paired active candidate is now Alice, which belongs to
    // owner B instead of Bob's owner A.
    pair_both(&bob, bob_dir.path(), &alice_b, alice_b_dir.path()).await;

    owner_a.shutdown().await;
    drop(owner_a);
    alice_a.shutdown().await;
    drop(alice_a);
    owner_b.shutdown().await;
    drop(owner_b);
    bob_b.shutdown().await;
    drop(bob_b);
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let bob_store = bob.core().shared_bots();
    let release = bob_store.latest_release("team").unwrap().unwrap();
    assert_eq!(release.owner_device_id, "device-owner-a");
    assert_eq!(release.generation, owner_a_gen);
    assert!(replica_has_body(&bob, "owner a line"));
    let membership = bob_store.local_membership("team").unwrap().unwrap();
    assert_eq!(membership.state, SharedMemberState::Active);
    assert_eq!(membership.owner_device_id, "device-owner-a");
    assert_ne!(membership.sync_source, Some(SharedBotSyncSource::Peer));
    assert_eq!(membership.last_verified_generation, Some(owner_a_gen));
    drop(alice_b);
}

