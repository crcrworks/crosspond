//! Shared Bot v2 PR 7: local-only Shared Bot creation RPC and its compact
//! invite/accept/revoke path over paired loopback engines.

use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId,
    WorkspaceScope,
};
use zeron_proto::{DeviceGrant, SharedMemberState};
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
    let book = HostBook::open(HostBook::path_for(asker_dir, None));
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

async fn create_holding_identity(holder: &EngineRuntime) -> DeviceGrant {
    let created = rpc(holder, methods::CREATE_USER_ID, json!({}))
        .await
        .expect("user id created");
    assert!(created["userId"].as_str().is_some());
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
    .expect("self offer approved");
    let accepted = rpc(
        holder,
        methods::ACCEPT_DEVICE_LINK_ANSWER,
        json!({"answer": answer}),
    )
    .await
    .expect("self grant accepted");
    serde_json::from_value(accepted["grant"].clone()).expect("grant")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_shared_bot_rpc_invites_and_accepts_a_paired_device() {
    assert!(zeron_rpc::local_only(methods::CREATE_SHARED_BOT));

    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair_both(&member, member_dir.path(), &owner, owner_dir.path()).await;

    let owner_grant = create_holding_identity(&owner).await;
    let member_grant = create_holding_identity(&member).await;

    // Before creation there is no shared bot.
    let before = rpc(&owner, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("list shared bots");
    assert!(
        !before["sharedBots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|doc| doc["id"] == json!("team"))
    );

    // Local-only creation builds the owner member and owner device atomically.
    let created = rpc(
        &owner,
        methods::CREATE_SHARED_BOT,
        json!({
            "sharedBotId": "team",
            "title": "Team bot",
            "shareMessages": true,
            "shareMemory": true,
        }),
    )
    .await
    .expect("shared bot created");
    assert_eq!(created["id"], json!("team"));
    assert_eq!(created["title"], json!("Team bot"));
    assert_eq!(created["ownerMemberId"], json!("owner"));
    assert_eq!(created["ownerDeviceId"], json!("device-owner"));
    assert_eq!(created["shareMessages"], json!(true));
    assert_eq!(created["shareMemory"], json!(true));

    let duplicate = rpc(
        &owner,
        methods::CREATE_SHARED_BOT,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect_err("duplicate refused");
    assert!(duplicate.contains("already exists"), "{duplicate}");

    let invalid = rpc(
        &owner,
        methods::CREATE_SHARED_BOT,
        json!({ "sharedBotId": "../bad" }),
    )
    .await
    .expect_err("invalid id refused");
    assert!(invalid.contains("invalid shared bot id"), "{invalid}");

    // Owner member is active and listed by the local store.
    let owner_store = owner.core().shared_bots();
    let owner_members = owner_store.members("team").unwrap();
    assert_eq!(owner_members.len(), 1);
    assert_eq!(owner_members[0].member_id, "owner");
    assert_eq!(owner_members[0].state, SharedMemberState::Active);
    assert_eq!(owner_store.bot("team").unwrap().unwrap().owner_device_id, "device-owner");
    assert_eq!(
        owner_store.owner_device_grant("team").unwrap().map(|(id, _)| id),
        Some(owner_grant.user_id.clone())
    );

    // Inviting the paired member device records the pending membership on it.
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
    let member_store = member.core().shared_bots();
    let invited = member_store
        .local_membership("team")
        .unwrap()
        .expect("invite recorded locally");
    assert_eq!(invited.state, SharedMemberState::Invited);
    assert_eq!(invited.owner_device_id, "device-owner");

    let accepted = rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("invite accepted");
    assert_eq!(accepted["state"], json!("active"));
    assert_eq!(
        member_store
            .local_membership("team")
            .unwrap()
            .expect("membership")
            .state,
        SharedMemberState::Active
    );

    wait_until("member adopts a signed replica", || {
        member_store
            .replica_snapshot("team")
            .ok()
            .flatten()
            .is_some_and(|snapshot| snapshot.bot.id == "team")
    })
    .await;

    // Revoking the member stops it locally on the owner side.
    rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("member revoked");
    let members = owner_store.members("team").unwrap();
    let alice = members
        .iter()
        .find(|m| m.member_id == "alice")
        .expect("member row");
    assert_eq!(alice.state, SharedMemberState::Revoked);
}
