//! Shared Bot v1 PR 3 integration tests over the real pinned direct peer seam:
//! invite → accept → pull-only replica sync → owner-verified profile/submission
//! → revocation stops both sync and submissions.

use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    WorkspaceScope,
};
use zeron_proto::{
    SharedBot, SharedBotRole, SharedBotStatus, SharedMemberProfile, SharedMemberState, SharedMemoryEntry,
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

async fn rpc(
    runtime: &EngineRuntime,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
}

async fn wait_until<F: FnMut() -> bool>(what: &str, mut check: F) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_bot_invite_accept_sync_submit_and_revoke_over_direct_peers() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner = assemble(owner_dir.path(), "device-owner", 0).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    // Member calls the owner (accept/profile/submit/pull); owner calls the
    // member (invite delivery and revocation notice).
    pair(&member, member_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &member).await;

    let store: SharedBotStore = owner.core().shared_bots();
    let owner_subject = owner_subject("device-owner");
    store
        .create_shared_bot(
            &owner_subject,
            SharedBot {
                id: "team".into(),
                title: "Team bot".into(),
                owner_member_id: "owner".into(),
                owner_device_id: "device-owner".into(),
                status: SharedBotStatus::Active,
                share_messages: true,
                share_memory: true,
            },
        )
        .expect("shared bot created");

    // Invite travels owner → member over the pinned direct link.
    let invited = rpc(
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
    assert_eq!(invited["state"], json!("invited"));
    let member_store = member.core().shared_bots();
    let membership = member_store
        .local_membership("team")
        .unwrap()
        .expect("member recorded invite");
    assert_eq!(membership.state, SharedMemberState::Invited);
    assert_eq!(membership.owner_device_id, "device-owner");
    assert_eq!(membership.member_id, "alice");
    assert!(member_store.replica_snapshot("team").unwrap().is_some());
    assert!(member_store.messages("team").unwrap().is_empty());

    // Accept travels member → owner; both rows become active.
    let accepted = rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("accept delivered");
    assert_eq!(accepted["state"], json!("active"));
    assert_eq!(
        member_store.local_membership("team").unwrap().unwrap().state,
        SharedMemberState::Active
    );
    assert_eq!(
        store.member("team", "alice").unwrap().unwrap().state,
        SharedMemberState::Active
    );

    // A member replica refuses local shared writes in the engine store.
    let member_subject = SharedSubject {
        member_id: "alice".into(),
        peer_device_id: "device-member".into(),
        role: SharedBotRole::Member,
        state: SharedMemberState::Active,
    };
    let refused = member_store
        .write_profile(
            &member_subject,
            "team",
            SharedMemberProfile {
                member_id: "alice".into(),
                display_name: "Local edit".into(),
                model: None,
                harness: None,
                reasoning: None,
                updated_at: chrono::Utc::now(),
            },
        )
        .expect_err("member replica must refuse local shared writes");
    assert!(
        refused.to_string().contains("pull-only replica"),
        "refusal names the replica boundary: {refused}"
    );
    let submit_refused = member_store
        .submit_message(
            &member_subject,
            "team",
            "local-replica-submit",
            zeron_engine::SharedMessageDraft {
                room_id: "shared".into(),
                author_member_id: "alice".into(),
                author_device_id: "device-member".into(),
                kind: Default::default(),
                text: "local replica submit".into(),
                reply_to: None,
                created_at: chrono::Utc::now(),
            },
        )
        .expect_err("member replica must refuse local submission append");
    assert!(
        submit_refused.to_string().contains("pull-only replica"),
        "submission refusal names the replica boundary: {submit_refused}"
    );

    // Owner writes shared memory; the pull loop synchronizes the member
    // replica's Shared Bot document and Shared Memory checkpoint.
    store
        .write_memory_entry(
            &owner_subject,
            "team",
            SharedMemoryEntry {
                key: "team-note".into(),
                body: "owner memory".into(),
                revision: 1,
                updated_at: chrono::Utc::now(),
            },
        )
        .expect("owner writes shared memory");
    wait_until("member replica memory sync", || {
        member_store
            .memory_entries("team")
            .map(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.key == "team-note" && entry.body == "owner memory")
            })
            .unwrap_or(false)
    })
    .await;

    // Owner-verified profile update from the member's authenticated device.
    let profile = rpc(
        &member,
        methods::UPDATE_MY_SHARED_MEMBER_PROFILE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "profile": {
                "memberId": "alice",
                "displayName": "Alice",
                "model": "mock-model",
            },
        }),
    )
    .await
    .expect("profile updated");
    assert_eq!(profile["displayName"], json!("Alice"));
    assert_eq!(
        store
            .export_snapshot("team")
            .unwrap()
            .profiles
            .into_iter()
            .find(|profile| profile.member_id == "alice")
            .unwrap()
            .display_name,
        "Alice"
    );

    // Impersonation is refused by the owner before any body is stored: a
    // peer bound to alice cannot write another member's profile or submit
    // as another member even though bob exists in the same shared bot.
    store
        .invite_member(&owner_subject, "team", "bob", "device-other")
        .expect("second member bound to another device");
    let forged_profile = call_peer(
        &member,
        "device-owner",
        methods::UPDATE_MY_SHARED_MEMBER_PROFILE,
        json!({
            "sharedBotId": "team",
            "memberId": "bob",
            "profile": { "memberId": "bob", "displayName": "Mallory" },
        }),
    )
    .await
    .expect_err("impersonated profile refused");
    assert!(
        forged_profile.contains("not bound to the authenticated peer device"),
        "impersonation refusal names the binding: {forged_profile}"
    );
    let forged_submit = call_peer(
        &member,
        "device-owner",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "bob",
            "idempotencyKey": "forged-1",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "bob",
                "authorDeviceId": "device-member",
                "text": "impersonated message",
            },
        }),
    )
    .await
    .expect_err("impersonated submission refused");
    assert!(
        forged_submit.contains("not bound to the authenticated peer device"),
        "submission impersonation refusal names the binding: {forged_submit}"
    );
    assert!(store.messages("team").unwrap().is_empty());

    // Idempotent submission: repeating the key returns the same accepted row
    // and never appends a duplicate.
    let submit = json!({
        "sharedBotId": "team",
        "memberId": "alice",
        "idempotencyKey": "alice-1",
        "draft": {
            "roomId": "shared",
            "authorMemberId": "alice",
            "authorDeviceId": "device-member",
            "kind": "user",
            "text": "hello from member",
        },
    });
    let first = rpc(&member, methods::SUBMIT_SHARED_MESSAGE, submit.clone())
        .await
        .expect("first submission accepted");
    let second = rpc(&member, methods::SUBMIT_SHARED_MESSAGE, submit)
        .await
        .expect("retry accepted idempotently");
    assert_eq!(first["id"], second["id"]);
    assert_eq!(first["seq"], second["seq"]);
    assert_eq!(store.messages("team").unwrap().len(), 1);
    // Redaction runs at both boundaries: the member's sender pass and the
    // owner's append pass. Even a direct peer submission bypassing the
    // member's local filter is redacted by the owner before append.
    let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let redacted = rpc(
        &member,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "alice-secret",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "device-member",
                "text": format!("token {secret} end"),
            },
        }),
    )
    .await
    .expect("secret-shaped submission is accepted redacted");
    assert!(
        !redacted["text"].as_str().unwrap().contains(secret),
        "sender/owner redaction removed the secret: {redacted}"
    );
    let direct_redacted = call_peer(
        &member,
        "device-owner",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "alice-secret-direct",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "device-member",
                "text": format!("direct token {secret} end"),
            },
        }),
    )
    .await
    .expect("owner filters a directly submitted secret");
    assert!(
        !direct_redacted["text"].as_str().unwrap().contains(secret),
        "owner append redaction removed the secret: {direct_redacted}"
    );
    assert_eq!(store.messages("team").unwrap().len(), 3);
    wait_until("member replica message sync", || {
        member_store
            .messages("team")
            .map(|messages| messages.iter().any(|message| message.text == "hello from member"))
            .unwrap_or(false)
    })
    .await;

    // Revocation on the owner stops future submissions and pull sync.
    let revoked = rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("member revoked");
    assert_eq!(revoked["state"], json!("revoked"));
    wait_until("member replica records revocation", || {
        member_store
            .local_membership("team")
            .ok()
            .flatten()
            .is_some_and(|membership| membership.state == SharedMemberState::Revoked)
    })
    .await;

    let stopped = rpc(
        &member,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "alice-2",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "device-member",
                "text": "after revoke",
            },
        }),
    )
    .await
    .expect_err("revoked member cannot submit");
    assert!(
        stopped.contains("revoked"),
        "revoked submission error says why: {stopped}"
    );
    // Even a direct owner call by the revoked authenticated device is refused.
    let owner_refused = call_peer(
        &member,
        "device-owner",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "alice-3",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "device-member",
                "text": "direct after revoke",
            },
        }),
    )
    .await
    .expect_err("owner refuses revoked direct submission");
    assert!(
        owner_refused.contains("revoked"),
        "owner refusal says revoked: {owner_refused}"
    );
    let pull_refused = call_peer(
        &member,
        "device-owner",
        methods::PULL_SHARED_BOT_DOCUMENT,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect_err("owner refuses revoked pull");
    assert!(
        pull_refused.contains("revoked"),
        "owner pull refusal says revoked: {pull_refused}"
    );
    assert_eq!(store.messages("team").unwrap().len(), 3);

    owner.shutdown().await;
    member.shutdown().await;
}
