//! Shared Bot v2 PR 5: signed releases and read-only peer serving. Covers the
//! owner-device signature over both document snapshots, the member trust
//! anchor saved at invite acceptance, generation discipline, tamper/stale/
//! equivocation refusal, owner-only epoch changes, peer serving limited to
//! paired active member devices, unavailable without a release, and legacy v1
//! bots staying off peer release distribution.

use chrono::Utc;
use serde_json::{Value, json};
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    WorkspaceScope,
};
use zeron_proto::{
    DeviceGrant, SharedBot, SharedBotRole, SharedBotStatus, SharedMemberState, SharedMemoryEntry,
    SharedSubject,
};
use zeron_rpc::{RpcService as _, methods};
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

async fn pair_both(asker: &EngineRuntime, asker_dir: &std::path::Path, host: &EngineRuntime, host_dir: &std::path::Path) {
    pair(asker, asker_dir, host).await;
    pair(host, host_dir, asker).await;
}

async fn call_peer(
    asker: &EngineRuntime,
    target_device: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let client = asker
        .core()
        .dial_device(target_device)
        .await
        .map_err(|error| error.to_string())?;
    client
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

async fn rpc(runtime: &EngineRuntime, method: &str, params: Value) -> Result<Value, String> {
    zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

async fn wait_until<F: FnMut() -> bool>(what: &str, mut check: F) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if check() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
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

/// Create a User ID on `holder` and self-link its own device key so the holder
/// has a complete DeviceGrant for its existing device id.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_signed_releases_install_on_member_and_reject_bad_or_stale_releases() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair_both(&member, member_dir.path(), &owner, owner_dir.path()).await;

    let (owner_user_id, owner_grant) = create_holding_identity(&owner).await;
    assert_eq!(owner_grant.device_id, "device-owner");
    let owner_store = owner.core().shared_bots();
    let member_store = member.core().shared_bots();
    let owner_actor = owner_subject("device-owner");
    owner_store
        .create_shared_bot(&owner_actor, new_bot())
        .expect("shared bot created");
    let release_after_create = owner_store
        .latest_release("team")
        .unwrap()
        .expect("create publishes a signed release");
    assert_eq!(release_after_create.epoch, 1);
    assert_eq!(release_after_create.generation, 1);
    assert_eq!(release_after_create.owner_device_id, "device-owner");
    assert_eq!(release_after_create.owner_user_id, owner_user_id);
    assert_eq!(release_after_create.bot_digest.len(), 64);
    assert_eq!(release_after_create.memory_digest.len(), 64);
    assert!(!release_after_create.signature.is_empty());

    owner_store
        .write_memory_entry(
            &owner_actor,
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: "owner line one".into(),
                revision: 1,
                updated_at: Utc::now(),
            },
        )
        .expect("initial memory");
    let release_before_invite = owner_store.latest_release("team").unwrap().unwrap();
    assert_eq!(release_before_invite.generation, 2);

    let (_member_user_id, member_grant) = create_holding_identity(&member).await;
    rpc(
        &owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "peerDeviceId": "device-member",
            "grant": serde_json::to_value(&member_grant).unwrap(),
        }),
    )
    .await
    .expect("invite delivered");
    let membership = member_store
        .local_membership("team")
        .unwrap()
        .expect("member recorded the invite");
    assert_eq!(membership.state, SharedMemberState::Invited);
    assert_eq!(membership.owner_device_id, "device-owner");
    assert_eq!(membership.owner_user_id.as_deref(), Some(owner_user_id.as_str()));
    assert_eq!(
        membership.owner_device_public_key.as_deref(),
        Some(owner_grant.device_public_key.as_str())
    );
    assert_eq!(membership.owner_device_grant.as_ref(), Some(&owner_grant));
    let release_invited = owner_store.latest_release("team").unwrap().unwrap();
    assert!(release_invited.generation > release_before_invite.generation);

    let accepted = rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("invite accepted");
    assert_eq!(accepted["state"], json!("active"));
    let release_after_accept = owner_store.latest_release("team").unwrap().unwrap();
    assert!(release_after_accept.generation > release_invited.generation);

    wait_until("member adopts the owner-signed release", || {
        member_store
            .latest_release("team")
            .ok()
            .flatten()
            .is_some_and(|release| release.generation == release_after_accept.generation)
    })
    .await;
    let member_release = member_store.latest_release("team").unwrap().unwrap();
    assert_eq!(member_release, release_after_accept);
    member_store
        .verify_release(&member_release)
        .expect("member verifies owner signature, trust anchor, and both digests");
    assert_eq!(member_release.owner_device_id, "device-owner");
    assert_eq!(member_release.owner_user_id, owner_user_id);
    assert_eq!(member_release.epoch, 1);
    let (snapshot, memory) = member_store
        .decode_release_snapshots(&member_release)
        .expect("both snapshots decode and match their digests");
    assert_eq!(snapshot.bot.id, "team");
    assert_eq!(memory.entries.len(), 1);
    assert_eq!(
        member_store
            .replica_snapshot("team")
            .unwrap()
            .expect("member has a replica document")
            .bot
            .id,
        "team"
    );

    // The next owner write advances exactly one generation and re-signs both
    // snapshots together; the member's replica follows it.
    owner_store
        .write_memory_entry(
            &owner_actor,
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: "owner line two".into(),
                revision: 2,
                updated_at: Utc::now(),
            },
        )
        .expect("second memory write");
    let release_after_write = owner_store.latest_release("team").unwrap().unwrap();
    assert_eq!(
        release_after_write.generation,
        release_after_accept.generation + 1
    );
    assert_eq!(release_after_write.epoch, 1);
    assert_ne!(release_after_write.memory_digest, release_after_accept.memory_digest);
    wait_until("member follows the next signed generation", || {
        member_store
            .latest_release("team")
            .ok()
            .flatten()
            .is_some_and(|release| release.generation == release_after_write.generation)
            && member_store
                .replica_memory("team")
                .ok()
                .flatten()
                .is_some_and(|memory| {
                    memory
                        .entries
                        .iter()
                        .any(|entry| entry.body == "owner line two")
                })
    })
    .await;

    // A separate offline member store lets us exercise refusal cases without
    // the background sync loop racing the assertions.
    let verifier_dir = tempfile::tempdir().unwrap();
    let verifier = SharedBotStore::new(verifier_dir.path());
    let (invite_snapshot, _) = owner_store
        .decode_release_snapshots(&release_after_accept)
        .unwrap();
    verifier
        .record_invite_for_device(
            "team",
            "device-owner",
            "alice",
            Some("device-member"),
            invite_snapshot,
        )
        .unwrap();
    verifier
        .set_local_owner_trust_anchor(
            "team",
            &owner_user_id,
            &owner_grant.device_public_key,
            Some(&owner_grant),
        )
        .unwrap();
    assert!(
        verifier
            .install_release_from_owner(&release_after_accept)
            .expect("valid release installs")
    );

    // Older generation at the same epoch never overwrites the replica.
    let older = verifier
        .install_release_from_owner(&release_invited)
        .expect_err("older generation is refused");
    assert!(older.to_string().contains("older than the current replica generation"), "{older}");

    assert!(
        verifier
            .install_release_from_owner(&release_after_write)
            .expect("newer generation installs")
    );

    // Tampered signature.
    let mut bad_signature = release_after_write.clone();
    let first = bad_signature.signature.remove(0);
    let replacement = if first == 'A' { 'B' } else { 'A' };
    bad_signature.signature.insert(0, replacement);
    let error = verifier
        .install_release_from_owner(&bad_signature)
        .expect_err("tampered signature is refused");
    assert!(error.to_string().contains("signature"), "{error}");

    // Validly re-signed release whose snapshot digest does not match.
    let mut bad_digest = release_after_write.clone();
    bad_digest.bot_digest = "0".repeat(64);
    owner_store
        .identity()
        .sign_shared_bot_release(&mut bad_digest)
        .unwrap();
    let error = verifier
        .install_release_from_owner(&bad_digest)
        .expect_err("digest mismatch is refused");
    assert!(error.to_string().contains("bot digest does not match"), "{error}");

    // Trust anchor mismatches: User ID, owner device id, and signing key.
    let mut wrong_user = release_after_write.clone();
    wrong_user.owner_user_id = format!("uid:{}", "f".repeat(64));
    let error = verifier
        .install_release_from_owner(&wrong_user)
        .expect_err("wrong User ID is refused");
    assert!(error.to_string().contains("owner User ID"), "{error}");

    let mut wrong_device = release_after_write.clone();
    wrong_device.owner_device_id = "device-other".into();
    let error = verifier
        .install_release_from_owner(&wrong_device)
        .expect_err("wrong owner device id is refused");
    assert!(error.to_string().contains("owner device id"), "{error}");

    let mut wrong_key = release_after_write.clone();
    verifier
        .identity()
        .sign_shared_bot_release(&mut wrong_key)
        .unwrap();
    let error = verifier
        .install_release_from_owner(&wrong_key)
        .expect_err("signature from an untrusted device key is refused");
    assert!(
        error
            .to_string()
            .contains("signature does not verify with the trusted owner device key"),
        "{error}"
    );

    // Owner equivocation: same epoch and generation with different digests.
    let mut equivocated = release_after_accept.clone();
    equivocated.generation = release_after_write.generation;
    equivocated.issued_at = release_after_write.issued_at;
    owner_store
        .identity()
        .sign_shared_bot_release(&mut equivocated)
        .unwrap();
    let before = verifier.latest_release("team").unwrap().unwrap();
    let error = verifier
        .install_release_from_owner(&equivocated)
        .expect_err("same-generation double signature is refused");
    assert!(error.to_string().contains("double-signature"), "{error}");
    assert_eq!(verifier.latest_release("team").unwrap().unwrap(), before);

    // A new owner epoch is adopted only from the owner, never from a peer.
    let new_epoch = owner_store.start_new_epoch("team").unwrap();
    assert_eq!(new_epoch.epoch, 2);
    assert_eq!(new_epoch.generation, 1);
    let error = verifier
        .install_release(&new_epoch)
        .expect_err("peer path may not switch epochs");
    assert!(error.to_string().contains("cannot switch epoch"), "{error}");
    assert_eq!(verifier.latest_release("team").unwrap().unwrap().epoch, 1);
    verifier
        .install_release_from_owner(&new_epoch)
        .expect("owner path switches epochs");
    assert_eq!(verifier.latest_release("team").unwrap().unwrap().epoch, 2);
    assert_eq!(
        verifier
            .verified_latest_release("team")
            .unwrap()
            .expect("latest release verifies"),
        new_epoch
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_replica_serving_returns_only_verified_releases_to_paired_active_devices() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let stranger_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let alice = assemble(alice_dir.path(), "device-alice", 0).await;
    let bob = assemble(bob_dir.path(), "device-bob", 0).await;
    let stranger = assemble(stranger_dir.path(), "device-stranger", 0).await;

    pair_both(&alice, alice_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &owner, owner_dir.path()).await;
    pair_both(&bob, bob_dir.path(), &alice, alice_dir.path()).await;
    pair_both(&stranger, stranger_dir.path(), &owner, owner_dir.path()).await;

    let _ = create_holding_identity(&owner).await;
    let owner_store = owner.core().shared_bots();
    let alice_store = alice.core().shared_bots();
    let bob_store = bob.core().shared_bots();
    owner_store
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .unwrap();
    let (_alice_user_id, alice_grant) = create_holding_identity(&alice).await;
    let (_bob_user_id, bob_grant) = create_holding_identity(&bob).await;

    for (member_id, device_id, grant) in [
        ("alice", "device-alice", &alice_grant),
        ("bob", "device-bob", &bob_grant),
    ] {
        rpc(
            &owner,
            methods::SHARED_BOT_INVITE,
            json!({
                "sharedBotId": "team",
                "memberId": member_id,
                "peerDeviceId": device_id,
                "grant": serde_json::to_value(grant).unwrap(),
            }),
        )
        .await
        .expect("invite delivered");
    }
    for member_id in ["alice", "bob"] {
        let member = if member_id == "alice" { &alice } else { &bob };
        rpc(
            member,
            methods::ACCEPT_SHARED_BOT_INVITE,
            json!({ "sharedBotId": "team", "memberId": member_id }),
        )
        .await
        .expect("invite accepted");
    }
    let owner_latest = owner_store.latest_release("team").unwrap().unwrap();
    wait_until("both member replicas adopt the latest release", || {
        alice_store
            .latest_release("team")
            .ok()
            .flatten()
            .is_some_and(|release| release.generation == owner_latest.generation)
            && bob_store
                .latest_release("team")
                .ok()
                .flatten()
                .is_some_and(|release| release.generation == owner_latest.generation)
    })
    .await;

    // An active paired member serves its verified release to another active
    // paired member; an equal cached generation answers unchanged.
    let served = call_peer(
        &bob,
        "device-alice",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({
            "sharedBotId": "team",
            "haveEpoch": owner_latest.epoch,
            "haveGeneration": 0,
        }),
    )
    .await
    .expect("paired active member is served");
    assert_eq!(served["status"], json!("available"));
    assert_eq!(served["sharedBotId"], json!("team"));
    assert_eq!(served["epoch"], json!(owner_latest.epoch));
    assert_eq!(served["generation"], json!(owner_latest.generation));
    assert_eq!(served["ownerDeviceId"], json!("device-owner"));
    assert_eq!(served["release"]["signature"], json!(owner_latest.signature));
    assert_eq!(
        served["release"]["botDigest"],
        json!(owner_latest.bot_digest)
    );
    assert_eq!(
        served["release"]["memoryDigest"],
        json!(owner_latest.memory_digest)
    );
    assert!(
        served["botSnapshot"]
            .as_str()
            .is_some_and(|snapshot| !snapshot.is_empty())
    );
    assert!(
        served["memorySnapshot"]
            .as_str()
            .is_some_and(|snapshot| !snapshot.is_empty())
    );

    let unchanged = call_peer(
        &bob,
        "device-alice",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({
            "sharedBotId": "team",
            "haveEpoch": owner_latest.epoch,
            "haveGeneration": owner_latest.generation,
        }),
    )
    .await
    .expect("same generation answers unchanged");
    assert_eq!(unchanged["status"], json!("unchanged"));
    assert!(unchanged.get("release").is_none());

    // The peer RPC is read-only; a writer method is refused over the same
    // direct peer link.
    let writer_refused = call_peer(
        &bob,
        "device-alice",
        methods::ENQUEUE_SHARED_OUTBOX_ITEM,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "peer-write",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "bob",
                "authorDeviceId": "device-bob",
                "text": "peer write",
            },
        }),
    )
    .await
    .expect_err("peer cannot write through the replica stream");
    assert!(!writer_refused.is_empty());

    // An unpaired caller is refused even with a Shared Bot id.
    let owner_service = owner.core().rpc_service();
    let unpaired = match zeron_rpc::with_caller(
        zeron_rpc::Caller::Peer {
            device: Some("device-unpaired".into()),
        },
        async move {
            owner_service
                .handle(
                    methods::PULL_SHARED_BOT_REPLICA,
                    json!({ "sharedBotId": "team" }),
                )
                .await
                .map_err(|error| error.to_string())
        },
    )
    .await
    {
        Ok(_) => panic!("no direct pairing, no release"),
        Err(error) => error,
    };
    assert!(
        unpaired.contains("not a paired direct peer device"),
        "{unpaired}"
    );

    // A paired device that is not in the Shared Bot gets nothing.
    let unknown = call_peer(
        &stranger,
        "device-owner",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect_err("unknown device is refused");
    assert!(
        unknown.contains("no shared bot member is bound to the authenticated peer device"),
        "{unknown}"
    );

    // An invited-but-not-accepted device is not active yet and gets nothing.
    rpc(
        &owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "team",
            "memberId": "pending",
            "peerDeviceId": "device-stranger",
        }),
    )
    .await
    .expect("pending invite delivered");
    let invited = call_peer(
        &stranger,
        "device-owner",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect_err("invited device is refused");
    assert!(invited.contains("not active yet"), "{invited}");

    // Revoking bob makes the owner refuse bob and also makes alice's latest
    // verified release list exclude bob before serving it.
    rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER,
        json!({ "sharedBotId": "team", "memberId": "bob" }),
    )
    .await
    .expect("bob revoked");
    let owner_after_revoke = owner_store.latest_release("team").unwrap().unwrap();
    wait_until("alice syncs the release containing bob's revocation", || {
        alice_store
            .latest_release("team")
            .ok()
            .flatten()
            .is_some_and(|release| release.generation == owner_after_revoke.generation)
            && alice_store
                .member_devices("team", Some("bob"))
                .ok()
                .is_some_and(|devices| {
                    devices
                        .iter()
                        .all(|device| device.state == SharedMemberState::Revoked)
                })
    })
    .await;
    let owner_refusal = call_peer(
        &bob,
        "device-owner",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect_err("revoked device gets nothing from owner");
    assert!(owner_refusal.contains("revoked"), "{owner_refusal}");
    let peer_refusal = call_peer(
        &bob,
        "device-alice",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect_err("revoked device gets nothing from a peer");
    assert!(peer_refusal.contains("revoked"), "{peer_refusal}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unavailable_without_release_and_legacy_bots_stay_off_peer_serving() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair_both(&member, member_dir.path(), &owner, owner_dir.path()).await;

    let owner_store = owner.core().shared_bots();
    let member_store = member.core().shared_bots();
    owner_store
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .expect("bot created without identity");
    rpc(
        &owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "peerDeviceId": "device-member",
        }),
    )
    .await
    .expect("invite delivered");
    rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("invite accepted");
    wait_until("legacy document pull installs the replica", || {
        member_store
            .replica_snapshot("team")
            .map(|snapshot| snapshot.is_some())
            .unwrap_or(false)
    })
    .await;
    assert!(owner_store.latest_release("team").unwrap().is_none());

    let unavailable = call_peer(
        &member,
        "device-owner",
        methods::PULL_SHARED_BOT_REPLICA,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect("paired active member reaches the RPC");
    assert_eq!(unavailable["status"], json!("unavailable"));
    assert_eq!(unavailable["sharedBotId"], json!("team"));

    // A legacy v1 document (no ownerDeviceId/userId/device list) can still
    // have a signed snapshot built, but it is never a peer-distributable
    // release until migrated.
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy = SharedBotStore::new(legacy_dir.path());
    legacy.identity().create_user_id().unwrap();
    let bot_dir = legacy.bot_dir("legacy-team").unwrap();
    std::fs::create_dir_all(&bot_dir).unwrap();
    let v1_doc = json!({
        "bot": {
            "id": "legacy-team",
            "title": "Legacy team",
            "ownerMemberId": "owner",
            "status": "active",
            "shareMessages": true,
            "shareMemory": true
        },
        "members": [
            {
                "sharedBotId": "legacy-team",
                "memberId": "owner",
                "peerDeviceId": "owner-device",
                "role": "owner",
                "state": "active"
            },
            {
                "sharedBotId": "legacy-team",
                "memberId": "legacy",
                "peerDeviceId": "legacy-device",
                "role": "member",
                "state": "active"
            }
        ],
        "profiles": [],
        "messages": [],
        "replica": false
    });
    std::fs::write(
        bot_dir.join("shared-bot.json"),
        serde_json::to_string_pretty(&v1_doc).unwrap(),
    )
    .unwrap();
    let release = legacy
        .publish_release("legacy-team")
        .expect("legacy release is signed");
    assert_eq!(release.owner_device_id, "owner-device");
    assert!(
        legacy
            .verified_latest_release("legacy-team")
            .unwrap()
            .is_none(),
        "legacy releases are not distributed to peers"
    );
    let refused = legacy
        .install_release(&release)
        .expect_err("legacy release is refused by release sync");
    assert!(
        refused
            .to_string()
            .contains("legacy v1 Shared Bot releases stay on owner-only pull"),
        "{refused}"
    );
}
