//! Shared Bot v2 PR 2: member device rows, per-device invite/revoke, same
//! User ID multi-device bundling, owner-device authority, legacy v1 docs, and
//! device-revoke versus direct-pairing bearer revoke.

use chrono::Utc;
use serde_json::{Value, json};
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId,
    SharedMessageDraft, UserIdentityStore, WorkspaceScope,
};
use zeron_proto::{
    DeviceGrant, SharedBot, SharedBotDeviceLinkRequest, SharedBotRole, SharedBotStatus,
    SharedMemberState, SharedSubject, shared_bot_device_link_payload,
    shared_bot_device_nonce_payload,
};
use zeron_rpc::methods;
use zeron_sync::direct::{DeviceTokens, Pairing};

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

async fn assemble(dir: &std::path::Path, device_id: &str) -> EngineRuntime {
    std::fs::write(dir.join("device-id"), device_id).expect("device id");
    let config = host_config(dir, 0);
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
    let host_id = host.core().device_id.clone();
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

async fn rpc(runtime: &EngineRuntime, method: &str, params: Value) -> Result<Value, String> {
    zeron_rpc::memory_client(runtime.core().rpc_service())
        .call(method, params)
        .await
        .map_err(|error| error.to_string())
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

/// Create a User ID on `holder` and self-link its own device key so the
/// holder also has a complete DeviceGrant for its existing device id.
async fn create_holding_identity(
    holder: &EngineRuntime,
) -> (String, DeviceGrant) {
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

/// Link `new_device` to the same User ID held on `holder`, returning the new
/// device's signed grant.
async fn link_new_device_to_holder(
    holder: &EngineRuntime,
    new_device: &EngineRuntime,
    device_name: &str,
) -> DeviceGrant {
    let offer = rpc(
        new_device,
        methods::CREATE_DEVICE_LINK_OFFER,
        json!({"deviceName": device_name, "platform": "macos"}),
    )
    .await
    .expect("new device offer");
    let answer = rpc(
        holder,
        methods::APPROVE_DEVICE_LINK_OFFER,
        json!({"offer": offer}),
    )
    .await
    .expect("holding device approves offer");
    let accepted = rpc(
        new_device,
        methods::ACCEPT_DEVICE_LINK_ANSWER,
        json!({"answer": answer}),
    )
    .await
    .expect("new device accepts grant");
    serde_json::from_value(accepted["grant"].clone()).unwrap()
}

fn signed_add_device_request(
    request: &mut SharedBotDeviceLinkRequest,
    existing_dir: &std::path::Path,
    new_device_dir: &std::path::Path,
) {
    let payload = shared_bot_device_link_payload(request);
    request.existing_device_signature = UserIdentityStore::new(existing_dir)
        .sign_device_payload(&payload)
        .expect("existing device signs link payload");
    request.device_signature = UserIdentityStore::new(new_device_dir)
        .sign_device_payload(&shared_bot_device_nonce_payload(&request.nonce))
        .expect("new device signs nonce payload");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v1_document_reads_as_one_legacy_device_and_binds_only_under_owner_approval() {
    let owner_dir = tempfile::tempdir().unwrap();
    let owner = assemble(owner_dir.path(), "owner-device").await;
    let store = owner.core().shared_bots();

    // A v1 document has no ownerDeviceId, no userId, and no device list.
    let bot_dir = store.bot_dir("team").unwrap();
    std::fs::create_dir_all(&bot_dir).unwrap();
    let doc_path = bot_dir.join("shared-bot.json");
    let v1_doc = json!({
        "bot": {
            "id": "team",
            "title": "Legacy team",
            "ownerMemberId": "owner",
            "status": "active",
            "shareMessages": true,
            "shareMemory": true
        },
        "members": [
            {
                "sharedBotId": "team",
                "memberId": "owner",
                "peerDeviceId": "owner-device",
                "role": "owner",
                "state": "active"
            },
            {
                "sharedBotId": "team",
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
    let original_text = serde_json::to_string_pretty(&v1_doc).unwrap();
    std::fs::write(&doc_path, &original_text).unwrap();

    // Reading a v1 doc synthesizes one legacy row per member and leaves the
    // file itself untouched.
    let devices = store.member_devices("team", None).unwrap();
    assert_eq!(devices.len(), 2);
    let owner_device = devices
        .iter()
        .find(|device| device.device_id == "owner-device")
        .expect("owner legacy device row");
    assert!(owner_device.legacy);
    let legacy_device = devices
        .iter()
        .find(|device| device.device_id == "legacy-device")
        .expect("legacy member device row");
    assert!(legacy_device.legacy);
    assert_eq!(legacy_device.member_id, "legacy");
    assert_eq!(legacy_device.state, SharedMemberState::Active);
    assert_eq!(
        std::fs::read_to_string(&doc_path).unwrap(),
        original_text,
        "reading a v1 doc must not rewrite it"
    );

    // Migration reads ownerDeviceId from the owner member's peerDeviceId.
    let owner_subject = store.owner_subject("team").unwrap();
    assert_eq!(owner_subject.peer_device_id, "owner-device");
    assert_eq!(store.bot("team").unwrap().unwrap().owner_device_id, "owner-device");

    // An existing v1 member keeps working as its one legacy device.
    let (member, device, subject) = store
        .subject_by_device("team", "legacy-device", Some("legacy"))
        .unwrap();
    assert_eq!(member.member_id, "legacy");
    assert!(device.legacy);
    let message = store
        .submit_message(
            &subject,
            "team",
            "legacy-message",
            SharedMessageDraft {
                room_id: "shared".into(),
                author_member_id: "legacy".into(),
                author_device_id: "legacy-device".into(),
                kind: Default::default(),
                text: "legacy still works".into(),
                reply_to: None,
                created_at: Utc::now(),
            },
        )
        .unwrap();
    assert_eq!(message.author_device_id, "legacy-device");

    // The legacy device presents a real grant; it cannot add a second device
    // until the owner binds that legacy row to the grant.
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_second_dir = tempfile::tempdir().unwrap();
    let legacy_engine = assemble(legacy_dir.path(), "legacy-device").await;
    let legacy_second = assemble(legacy_second_dir.path(), "legacy-second").await;
    let (user_id, grant_legacy) = create_holding_identity(&legacy_engine).await;
    let grant_second = link_new_device_to_holder(&legacy_engine, &legacy_second, "Second").await;
    let mut request = SharedBotDeviceLinkRequest {
        shared_bot_id: "team".into(),
        member_id: "legacy".into(),
        user_id,
        device_id: "legacy-second".into(),
        device_public_key: grant_second.device_public_key.clone(),
        nonce: "legacy-add-nonce".into(),
        existing_device_id: "legacy-device".into(),
        existing_device_signature: String::new(),
        device_signature: String::new(),
    };
    signed_add_device_request(&mut request, legacy_dir.path(), legacy_second_dir.path());
    let refused = store
        .link_member_device(&owner_subject, "team", &request, &grant_second, Utc::now())
        .expect_err("legacy member cannot add devices before owner binding");
    assert!(
        refused
            .to_string()
            .contains("legacy member must be bound to its User ID"),
        "{refused}"
    );

    // Local owner approval binds the legacy row to the verified DeviceGrant.
    let approved = rpc(
        &owner,
        methods::APPROVE_SHARED_BOT_MEMBER_DEVICE,
        json!({
            "sharedBotId": "team",
            "memberId": "legacy",
            "deviceId": "legacy-device",
            "grant": serde_json::to_value(&grant_legacy).unwrap(),
        }),
    )
    .await
    .expect("owner approves legacy device binding");
    assert_eq!(approved["memberId"], json!("legacy"));
    assert_eq!(approved["userId"], json!(grant_legacy.user_id.as_str()));
    assert_eq!(approved["grantId"], json!(grant_legacy.grant_id));
    assert_eq!(approved["legacy"], json!(false));
    assert_eq!(approved["approvedByDeviceId"], json!("owner-device"));
    let bound = store
        .member_devices("team", Some("legacy"))
        .unwrap()
        .into_iter()
        .find(|device| device.device_id == "legacy-device")
        .unwrap();
    assert!(!bound.legacy);
    assert_eq!(bound.device_public_key.as_deref(), Some(grant_legacy.device_public_key.as_str()));
    assert_eq!(
        store.member("team", "legacy").unwrap().unwrap().user_id.as_deref(),
        Some(grant_legacy.user_id.as_str())
    );

    // After binding, the same add-device path is available.
    let linked = store
        .link_member_device(&owner_subject, "team", &request, &grant_second, Utc::now())
        .expect("bound member can add a second device");
    assert_eq!(linked.device_id, "legacy-second");
    assert_eq!(linked.state, SharedMemberState::Active);
    assert_eq!(linked.approved_by_device_id.as_deref(), Some("legacy-device"));
    let legacy_devices = store.member_devices("team", Some("legacy")).unwrap();
    assert_eq!(legacy_devices.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_bundle_only_with_both_signatures_and_revocation_keeps_siblings() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_a_dir = tempfile::tempdir().unwrap();
    let alice_b_dir = tempfile::tempdir().unwrap();
    let owner_device = assemble(owner_dir.path(), "owner-device").await;
    let alice_a = assemble(alice_a_dir.path(), "alice-a").await;
    let alice_b = assemble(alice_b_dir.path(), "alice-b").await;
    let store = owner_device.core().shared_bots();
    let owner = owner_subject("owner-device");
    store.create_shared_bot(&owner, new_bot()).unwrap();

    let (user_id, grant_a) = create_holding_identity(&alice_a).await;
    let grant_b = link_new_device_to_holder(&alice_a, &alice_b, "Alice B").await;
    assert_eq!(grant_a.user_id, grant_b.user_id);

    let invited = store
        .invite_member_with_grant(
            &owner,
            "team",
            "alice",
            "alice-a",
            Some(&user_id),
            Some(&grant_a),
        )
        .unwrap();
    assert_eq!(invited.state, SharedMemberState::Invited);
    store
        .transition_member(&owner, "team", "alice", SharedMemberState::Active, Utc::now())
        .unwrap();
    assert_eq!(
        store.member("team", "alice").unwrap().unwrap().user_id.as_deref(),
        Some(user_id.as_str())
    );

    let mut request = SharedBotDeviceLinkRequest {
        shared_bot_id: "team".into(),
        member_id: "alice".into(),
        user_id: user_id.clone(),
        device_id: "alice-b".into(),
        device_public_key: grant_b.device_public_key.clone(),
        nonce: "add-b-nonce".into(),
        existing_device_id: "alice-a".into(),
        existing_device_signature: String::new(),
        device_signature: String::new(),
    };
    let payload = shared_bot_device_link_payload(&request);

    // User-key-only / one-signature requests are rejected, and the nonce is
    // not consumed by a rejected request.
    let mut user_key_only = request.clone();
    user_key_only.device_signature = UserIdentityStore::new(alice_b_dir.path())
        .sign_device_payload(&shared_bot_device_nonce_payload(&request.nonce))
        .unwrap();
    let refused = store
        .link_member_device(&owner, "team", &user_key_only, &grant_b, Utc::now())
        .expect_err("user-key-only request has no existing active device signature");
    assert!(
        refused.to_string().contains("device signature") || refused.to_string().contains("verify"),
        "{refused}"
    );
    let mut only_existing = request.clone();
    only_existing.existing_device_signature = UserIdentityStore::new(alice_a_dir.path())
        .sign_device_payload(&payload)
        .unwrap();
    let refused = store
        .link_member_device(&owner, "team", &only_existing, &grant_b, Utc::now())
        .expect_err("missing new-device signature is rejected");
    assert!(
        refused.to_string().contains("device signature") || refused.to_string().contains("verify"),
        "{refused}"
    );
    let mut wrong_new_signature = request.clone();
    wrong_new_signature.existing_device_signature = only_existing.existing_device_signature.clone();
    wrong_new_signature.device_signature = UserIdentityStore::new(alice_a_dir.path())
        .sign_device_payload(&shared_bot_device_nonce_payload(&request.nonce))
        .unwrap();
    let refused = store
        .link_member_device(&owner, "team", &wrong_new_signature, &grant_b, Utc::now())
        .expect_err("new-device signature must use the new device key");
    assert!(
        refused.to_string().contains("device signature") || refused.to_string().contains("verify"),
        "{refused}"
    );
    assert_eq!(
        store.member_devices("team", Some("alice")).unwrap().len(),
        1,
        "nothing is added before both signatures verify"
    );

    // Both signatures activate the second device without creating a second
    // member row; the User ID and member bundle stay one member.
    signed_add_device_request(&mut request, alice_a_dir.path(), alice_b_dir.path());
    let added = store
        .link_member_device(&owner, "team", &request, &grant_b, Utc::now())
        .expect("both device signatures add the second device");
    assert_eq!(added.member_id, "alice");
    assert_eq!(added.device_id, "alice-b");
    assert_eq!(added.state, SharedMemberState::Active);
    assert_eq!(added.user_id.as_deref(), Some(user_id.as_str()));
    assert_eq!(added.grant_id.as_deref(), Some(grant_b.grant_id.as_str()));
    assert_eq!(added.approved_by_device_id.as_deref(), Some("alice-a"));
    assert_eq!(store.members("team").unwrap().len(), 2, "owner + one alice member");
    assert_eq!(store.member_devices("team", Some("alice")).unwrap().len(), 2);

    // Retrying the same grant/request is idempotent.
    let retried = store
        .link_member_device(&owner, "team", &request, &grant_b, Utc::now())
        .unwrap();
    assert_eq!(retried, added);

    // Both bundled devices can submit while active.
    let (_, _, subject_a) = store.subject_by_device("team", "alice-a", Some("alice")).unwrap();
    let (_, _, subject_b) = store.subject_by_device("team", "alice-b", Some("alice")).unwrap();
    for (subject, device) in [(&subject_a, "alice-a"), (&subject_b, "alice-b")] {
        store
            .submit_message(
                subject,
                "team",
                &format!("message-{device}"),
                SharedMessageDraft {
                    room_id: "shared".into(),
                    author_member_id: "alice".into(),
                    author_device_id: device.into(),
                    kind: Default::default(),
                    text: format!("hello from {device}"),
                    reply_to: None,
                    created_at: Utc::now(),
                },
            )
            .unwrap();
    }

    // Revoking one device leaves the sibling active and posting.
    let revoked_b = store
        .revoke_member_device(&owner, "team", "alice", "alice-b", Utc::now())
        .unwrap();
    assert_eq!(revoked_b.state, SharedMemberState::Revoked);
    assert_eq!(
        store.member("team", "alice").unwrap().unwrap().state,
        SharedMemberState::Active
    );
    let refused_b = store
        .submit_message(
            &subject_b,
            "team",
            "after-revoke-b",
            SharedMessageDraft {
                room_id: "shared".into(),
                author_member_id: "alice".into(),
                author_device_id: "alice-b".into(),
                kind: Default::default(),
                text: "should be refused".into(),
                reply_to: None,
                created_at: Utc::now(),
            },
        )
        .expect_err("revoked device submission is refused");
    assert!(
        refused_b.to_string().contains("not active") || refused_b.to_string().contains("revoked"),
        "{refused_b}"
    );
    let still_a = store
        .submit_message(
            &subject_a,
            "team",
            "after-revoke-a",
            SharedMessageDraft {
                room_id: "shared".into(),
                author_member_id: "alice".into(),
                author_device_id: "alice-a".into(),
                kind: Default::default(),
                text: "sibling still posts".into(),
                reply_to: None,
                created_at: Utc::now(),
            },
        )
        .unwrap();
    assert_eq!(still_a.author_device_id, "alice-a");

    // Revoking the last active device also revokes the member row.
    store
        .revoke_member_device(&owner, "team", "alice", "alice-a", Utc::now())
        .unwrap();
    let member = store.member("team", "alice").unwrap().unwrap();
    assert_eq!(member.state, SharedMemberState::Revoked);
    assert!(store.member_devices("team", Some("alice")).unwrap().iter().all(|d| d.state == SharedMemberState::Revoked));

    // The authoritative owner device cannot be revoked.
    let refused_owner = store
        .revoke_member_device(&owner, "team", "owner", "owner-device", Utc::now())
        .expect_err("ownerDeviceId cannot be revoked");
    assert!(
        refused_owner.to_string().contains("authoritative owner device cannot be revoked"),
        "{refused_owner}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_second_device_is_read_only_and_only_additional_devices_revoke() {
    let owner_dir = tempfile::tempdir().unwrap();
    let owner_b_dir = tempfile::tempdir().unwrap();
    let owner_device = assemble(owner_dir.path(), "owner-device").await;
    let owner_b = assemble(owner_b_dir.path(), "owner-b").await;
    let store = owner_device.core().shared_bots();
    let owner = owner_subject("owner-device");
    store.create_shared_bot(&owner, new_bot()).unwrap();

    // Bind the authoritative owner row to its User ID grant, then link a
    // second device of the same owner User ID.
    let (user_id, grant_owner) = create_holding_identity(&owner_device).await;
    let grant_owner_b = link_new_device_to_holder(&owner_device, &owner_b, "Owner B").await;
    store
        .approve_legacy_member_device(
            &owner,
            "team",
            "owner",
            "owner-device",
            &grant_owner,
            Utc::now(),
        )
        .unwrap();
    let mut request = SharedBotDeviceLinkRequest {
        shared_bot_id: "team".into(),
        member_id: "owner".into(),
        user_id,
        device_id: "owner-b".into(),
        device_public_key: grant_owner_b.device_public_key.clone(),
        nonce: "owner-b-nonce".into(),
        existing_device_id: "owner-device".into(),
        existing_device_signature: String::new(),
        device_signature: String::new(),
    };
    signed_add_device_request(&mut request, owner_dir.path(), owner_b_dir.path());
    let linked = store
        .link_member_device(&owner, "team", &request, &grant_owner_b, Utc::now())
        .unwrap();
    assert_eq!(linked.member_id, "owner");
    assert_eq!(linked.state, SharedMemberState::Active);
    assert_eq!(store.members("team").unwrap().len(), 1, "owner stays one member");

    // The second owner device has the owner role in the ACL but cannot write
    // shared documents: only the authoritative ownerDeviceId can.
    let owner_b_subject = store
        .subject_by_device("team", "owner-b", Some("owner"))
        .unwrap()
        .2;
    assert_eq!(owner_b_subject.role, SharedBotRole::Owner);
    assert_eq!(owner_b_subject.state, SharedMemberState::Active);
    let bot = store.bot("team").unwrap().unwrap();
    let refused = store
        .update_shared_bot(&owner_b_subject, bot)
        .expect_err("non-authoritative owner device is a read-only replica");
    assert!(
        refused
            .to_string()
            .contains("only accepted from the authoritative owner device"),
        "{refused}"
    );

    // The additional owner device is revocable; the authoritative owner
    // device is not.
    store
        .revoke_member_device(&owner, "team", "owner", "owner-b", Utc::now())
        .unwrap();
    assert_eq!(store.member("team", "owner").unwrap().unwrap().state, SharedMemberState::Active);
    let refused_authoritative = store
        .revoke_member_device(&owner, "team", "owner", "owner-device", Utc::now())
        .expect_err("authoritative owner device cannot be revoked");
    assert!(
        refused_authoritative
            .to_string()
            .contains("authoritative owner device cannot be revoked"),
        "{refused_authoritative}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_revoke_rejects_all_shared_rpcs_and_differs_from_direct_bearer_revoke() {
    let owner_dir = tempfile::tempdir().unwrap();
    let alice_a_dir = tempfile::tempdir().unwrap();
    let alice_b_dir = tempfile::tempdir().unwrap();
    let owner = assemble(owner_dir.path(), "owner-device").await;
    let alice_a = assemble(alice_a_dir.path(), "alice-a").await;
    let alice_b = assemble(alice_b_dir.path(), "alice-b").await;

    // Pair each member device with the owner in both directions: the new
    // device calls the owner over its fresh direct pair, and the owner can
    // deliver the revocation notice to it.
    pair(&alice_a, alice_a_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &alice_a).await;
    pair(&alice_b, alice_b_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &alice_b).await;

    let store = owner.core().shared_bots();
    store.create_shared_bot(&owner_subject("owner-device"), new_bot()).unwrap();
    let (user_id, grant_a) = create_holding_identity(&alice_a).await;
    let grant_b = link_new_device_to_holder(&alice_a, &alice_b, "Alice B").await;

    // Invite and accept through RPCs.
    let invited = rpc(
        &owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "peerDeviceId": "alice-a",
            "grant": serde_json::to_value(&grant_a).unwrap(),
        }),
    )
    .await
    .expect("invite delivered with grant");
    assert_eq!(invited["state"], json!("invited"));
    let accepted = rpc(
        &alice_a,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({"sharedBotId": "team", "memberId": "alice"}),
    )
    .await
    .expect("invite accepted");
    assert_eq!(accepted["state"], json!("active"));

    // The second device adds itself over its fresh direct pair connection.
    let mut request = SharedBotDeviceLinkRequest {
        shared_bot_id: "team".into(),
        member_id: "alice".into(),
        user_id: user_id.clone(),
        device_id: "alice-b".into(),
        device_public_key: grant_b.device_public_key.clone(),
        nonce: "fresh-pair-nonce".into(),
        existing_device_id: "alice-a".into(),
        existing_device_signature: String::new(),
        device_signature: String::new(),
    };
    signed_add_device_request(&mut request, alice_a_dir.path(), alice_b_dir.path());
    let linked = call_peer(
        &alice_b,
        "owner-device",
        methods::LINK_SHARED_BOT_DEVICE,
        json!({
            "sharedBotId": "team",
            "grant": serde_json::to_value(&grant_b).unwrap(),
            "request": serde_json::to_value(&request).unwrap(),
        }),
    )
    .await
    .expect("new device linked over direct pair");
    assert_eq!(linked["deviceId"], json!("alice-b"));
    assert_eq!(linked["state"], json!("active"));
    assert_eq!(
        store.member_devices("team", Some("alice")).unwrap().len(),
        2
    );

    // An authenticated peer cannot add a row whose deviceId differs from the
    // authenticated peer_device_id: rejected before saving any body.
    let mut mismatched = SharedBotDeviceLinkRequest {
        shared_bot_id: "team".into(),
        member_id: "alice".into(),
        user_id,
        device_id: "alice-other".into(),
        device_public_key: grant_b.device_public_key.clone(),
        nonce: "mismatch-nonce".into(),
        existing_device_id: "alice-a".into(),
        existing_device_signature: String::new(),
        device_signature: String::new(),
    };
    mismatched.existing_device_signature = UserIdentityStore::new(alice_a_dir.path())
        .sign_device_payload(&shared_bot_device_link_payload(&mismatched))
        .unwrap();
    mismatched.device_signature = UserIdentityStore::new(alice_b_dir.path())
        .sign_device_payload(&shared_bot_device_nonce_payload(&mismatched.nonce))
        .unwrap();
    let mismatch = call_peer(
        &alice_b,
        "owner-device",
        methods::LINK_SHARED_BOT_DEVICE,
        json!({
            "sharedBotId": "team",
            "grant": serde_json::to_value(&grant_b).unwrap(),
            "request": serde_json::to_value(&mismatched).unwrap(),
        }),
    )
    .await
    .expect_err("peer device id must match the device row being added");
    assert!(
        mismatch.contains("does not match the device row being added"),
        "{mismatch}"
    );
    assert_eq!(
        store.member_devices("team", Some("alice")).unwrap().len(),
        2,
        "mismatched request adds no device row"
    );

    // An authenticated peer device also cannot attribute a message to another
    // device of the same member: rejected before the body is saved.
    let forged_device = call_peer(
        &alice_b,
        "owner-device",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "forged-device",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "alice-a",
                "text": "forged device"
            }
        }),
    )
    .await
    .expect_err("a peer cannot claim another device row");
    assert!(
        forged_device.contains("authorDeviceId") && forged_device.contains("alice-a"),
        "{forged_device}"
    );
    assert_eq!(
        store
            .messages("team")
            .unwrap()
            .iter()
            .filter(|message| message.text == "forged device")
            .count(),
        0,
        "mismatched device body was never saved"
    );

    // Before revocation both alice devices can post and pull directly from
    // the owner peer.
    let posted_b = call_peer(
        &alice_b,
        "owner-device",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "b-before-revoke",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "alice-b",
                "text": "before revoke"
            }
        }),
    )
    .await
    .expect("second device posts before revocation");
    assert_eq!(posted_b["authorDeviceId"], json!("alice-b"));
    let pulled_b = call_peer(
        &alice_b,
        "owner-device",
        methods::PULL_SHARED_BOT_DOCUMENT,
        json!({"sharedBotId": "team", "memberId": "alice"}),
    )
    .await
    .expect("second device pulls before revocation");
    assert!(pulled_b["bytes"].is_string());

    // Revoke only the second device.
    let revoked = rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER_DEVICE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "deviceId": "alice-b",
        }),
    )
    .await
    .expect("owner revokes one device");
    assert_eq!(revoked["deviceId"], json!("alice-b"));
    assert_eq!(revoked["state"], json!("revoked"));

    // Every shared RPC from the revoked device is rejected before saving.
    let submit_b = call_peer(
        &alice_b,
        "owner-device",
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "b-after-revoke",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "alice-b",
                "text": "after revoke"
            }
        }),
    )
    .await
    .expect_err("revoked device submission rejected");
    assert!(submit_b.contains("device \"alice-b\" is revoked"), "{submit_b}");
    let profile_b = call_peer(
        &alice_b,
        "owner-device",
        methods::UPDATE_MY_SHARED_MEMBER_PROFILE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "profile": {"memberId": "alice", "displayName": "Revoked"}
        }),
    )
    .await
    .expect_err("revoked device profile update rejected");
    assert!(profile_b.contains("device \"alice-b\" is revoked"), "{profile_b}");
    let pull_b = call_peer(
        &alice_b,
        "owner-device",
        methods::PULL_SHARED_BOT_DOCUMENT,
        json!({"sharedBotId": "team", "memberId": "alice"}),
    )
    .await
    .expect_err("revoked device pull rejected");
    assert!(pull_b.contains("device \"alice-b\" is revoked"), "{pull_b}");
    assert_eq!(
        store
            .messages("team")
            .unwrap()
            .iter()
            .filter(|message| message.text == "after revoke")
            .count(),
        0,
        "revoked device body was never saved"
    );

    // The sibling device keeps posting and pulling.
    let posted_a = rpc(
        &alice_a,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "idempotencyKey": "a-after-revoke",
            "draft": {
                "roomId": "shared",
                "authorMemberId": "alice",
                "authorDeviceId": "alice-a",
                "text": "sibling after revoke"
            }
        }),
    )
    .await
    .expect("sibling device still posts");
    assert_eq!(posted_a["authorDeviceId"], json!("alice-a"));
    let pulled_a = call_peer(
        &alice_a,
        "owner-device",
        methods::PULL_SHARED_BOT_DOCUMENT,
        json!({"sharedBotId": "team", "memberId": "alice"}),
    )
    .await
    .expect("sibling device still pulls");
    assert!(pulled_a["bytes"].is_string());

    // Device revocation is distinct from direct-pairing bearer revocation:
    // revoking the bearer in DeviceTokens leaves the Shared Bot device row
    // revoked/active exactly as it was, and vice versa.
    let mut tokens = DeviceTokens::load(owner_dir.path(), "owner-device").unwrap();
    let paired_ids: Vec<String> = tokens.devices().iter().map(|d| d.id.clone()).collect();
    assert!(paired_ids.iter().any(|id| id == "alice-b"), "{paired_ids:?}");
    let removed = tokens.revoke("alice-b").unwrap();
    assert!(removed);
    assert!(!tokens.devices().iter().any(|d| d.id == "alice-b"));
    assert_eq!(
        store
            .member_devices("team", Some("alice"))
            .unwrap()
            .into_iter()
            .find(|device| device.device_id == "alice-b")
            .unwrap()
            .state,
        SharedMemberState::Revoked
    );
    assert_eq!(
        store
            .member_devices("team", Some("alice"))
            .unwrap()
            .into_iter()
            .find(|device| device.device_id == "alice-a")
            .unwrap()
            .state,
        SharedMemberState::Active
    );

    // Revoking the last active device through Shared Bot revocation revokes
    // the member row and does not touch alice-a's direct bearer row in the
    // owner's DeviceTokens.
    rpc(
        &owner,
        methods::REVOKE_SHARED_BOT_MEMBER_DEVICE,
        json!({
            "sharedBotId": "team",
            "memberId": "alice",
            "deviceId": "alice-a",
        }),
    )
    .await
    .expect("last device revoked");
    assert_eq!(
        store.member("team", "alice").unwrap().unwrap().state,
        SharedMemberState::Revoked
    );
    let tokens = DeviceTokens::load(owner_dir.path(), "owner-device").unwrap();
    assert!(
        tokens.devices().iter().any(|d| d.id == "alice-a"),
        "Shared Bot device revoke must not remove the direct pairing bearer"
    );
}
