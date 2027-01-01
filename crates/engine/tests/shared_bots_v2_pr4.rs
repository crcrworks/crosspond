//! Shared Bot v2 PR 4: shared memory edit proposals. Covers member submission
//! and redaction at both boundaries, idempotent resend and conflict refusal,
//! owner decline and author-device withdraw, approval through the existing
//! diff/apply path, accepted-proposal bookkeeping, read-only replica rows, and
//! the `shareMemory` gate on invitations.

use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    WorkspaceScope,
};
use zeron_proto::{
    SharedBot, SharedBotRole, SharedBotStatus, SharedMemberState, SharedMemoryEntry,
    SharedMemoryProposalState, SharedSubject,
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

fn member_subject(member: &str, device: &str) -> SharedSubject {
    SharedSubject {
        member_id: member.into(),
        peer_device_id: device.into(),
        role: SharedBotRole::Member,
        state: SharedMemberState::Active,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_memory_proposals_flow_from_member_to_owner_diff_approval() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair(&member, member_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &member).await;

    let owner_store: SharedBotStore = owner.core().shared_bots();
    let member_store: SharedBotStore = member.core().shared_bots();
    let owner_actor = owner_subject("device-owner");
    owner_store
        .create_shared_bot(
            &owner_actor,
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
    owner_store
        .write_memory_entry(
            &owner_actor,
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: "Current line one\nCurrent line two".into(),
                revision: 1,
                updated_at: chrono::Utc::now(),
            },
        )
        .expect("initial memory");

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
    .expect("accept delivered");
    wait_until("member installed the replica", || {
        member_store
            .replica_snapshot("team")
            .map(|snapshot| snapshot.is_some())
            .unwrap_or(false)
    })
    .await;

    // A member submission carries the sender-side redaction result, and the
    // owner runs the same boundary again before storing the row.
    let first = rpc(
        &member,
        methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "secret-key",
            "key": "notes",
            "body": "Proposed secret line\nOPENAI_API_KEY=sk-proj-sharedProposal0123456789",
            "baseRevision": 1,
            "note": "token: abc123def",
        }),
    )
    .await
    .expect("member proposal submitted");
    let first_id = first["id"].as_str().expect("proposal id").to_string();
    assert_eq!(first["state"], json!("open"));
    assert_eq!(first["authorMemberId"], json!("alice"));
    assert_eq!(first["authorDeviceId"], json!("device-member"));
    assert_eq!(first["baseRevision"], json!(1));
    let body = first["body"].as_str().unwrap();
    assert!(!body.contains("sk-proj"), "{body}");
    assert!(!first["note"].as_str().unwrap().contains("abc123def"));
    assert_eq!(owner_store.memory_proposals("team").unwrap().len(), 1);
    assert_eq!(
        owner_store.memory_proposals("team").unwrap()[0].id,
        first_id
    );
    wait_until("member replica received the proposal row", || {
        member_store
            .memory_proposals("team")
            .map(|proposals| proposals.len() == 1 && proposals[0].id == first_id)
            .unwrap_or(false)
    })
    .await;

    // Same member + idempotency key and same content returns the same row.
    let idem = json!({
        "sharedBotId": "team",
        "idempotencyKey": "idem-1",
        "key": "notes",
        "body": "Idem body",
        "baseRevision": 1,
        "note": "n",
    });
    let second = rpc(
        &member,
        methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
        idem.clone(),
    )
    .await
    .expect("second proposal");
    let second_id = second["id"].as_str().unwrap().to_string();
    let resent = rpc(&member, methods::SUBMIT_SHARED_MEMORY_PROPOSAL, idem)
        .await
        .expect("idempotent resend");
    assert_eq!(resent["id"], json!(second_id));
    assert_eq!(owner_store.memory_proposals("team").unwrap().len(), 2);
    let conflict = rpc(
        &member,
        methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "idem-1",
            "key": "notes",
            "body": "Different body",
            "baseRevision": 1,
            "note": "n",
        }),
    )
    .await
    .expect_err("different body under the same key is rejected");
    assert!(conflict.contains("already used"), "{conflict}");
    assert_eq!(owner_store.memory_proposals("team").unwrap().len(), 2);

    // Only the owner declines; a declined proposal can neither be declined
    // again nor approved.
    let declined = rpc(
        &owner,
        methods::DECLINE_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": second_id }),
    )
    .await
    .expect("owner declines");
    assert_eq!(declined["state"], json!("declined"));
    assert_eq!(declined["resolvedByDeviceId"], json!("device-owner"));
    let again = rpc(
        &owner,
        methods::DECLINE_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": second_id }),
    )
    .await
    .expect_err("declined proposal is terminal");
    assert!(again.contains("not open"), "{again}");
    let declined_apply = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Idem body",
            "approved": true,
            "baseRevision": 1,
            "proposalId": second_id,
        }),
    )
    .await
    .expect_err("declined proposal cannot be applied");
    assert!(declined_apply.contains("not open"), "{declined_apply}");

    // Only the author device may withdraw; the owner's own app cannot withdraw
    // a member's proposal.
    let wrong_withdraw = rpc(
        &owner,
        methods::WITHDRAW_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": first_id }),
    )
    .await
    .expect_err("owner is not the author device");
    assert!(
        wrong_withdraw.contains("author device"),
        "{wrong_withdraw}"
    );
    let withdrawn = rpc(
        &member,
        methods::WITHDRAW_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": first_id }),
    )
    .await
    .expect("author withdraws");
    assert_eq!(withdrawn["state"], json!("withdrawn"));
    let withdraw_again = rpc(
        &member,
        methods::WITHDRAW_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": first_id }),
    )
    .await
    .expect_err("withdrawn proposal is terminal");
    assert!(withdraw_again.contains("not open"), "{withdraw_again}");
    let withdrawn_apply = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Proposed secret line",
            "approved": true,
            "baseRevision": 1,
            "proposalId": first_id,
        }),
    )
    .await
    .expect_err("withdrawn proposal cannot be applied");
    assert!(withdrawn_apply.contains("not open"), "{withdrawn_apply}");
    wait_until("member replica received both resolutions", || {
        member_store
            .memory_proposals("team")
            .map(|proposals| {
                proposals.iter().any(|p| p.id == first_id
                    && p.state == SharedMemoryProposalState::Withdrawn)
                    && proposals.iter().any(|p| p.id == second_id
                        && p.state == SharedMemoryProposalState::Declined)
            })
            .unwrap_or(false)
    })
    .await;

    // New proposal written against revision 1 while the owner advances the
    // entry to revision 2. The preview for the proposal recomputes the diff
    // against the current text, not the proposal's old base revision.
    let third = rpc(
        &member,
        methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "idem-3",
            "key": "notes",
            "body": "Proposed body\nSecond line",
            "baseRevision": 1,
            "note": "proposal on old base",
        }),
    )
    .await
    .expect("third proposal");
    let third_id = third["id"].as_str().unwrap().to_string();
    owner_store
        .write_memory_entry(
            &owner_actor,
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: "Owner current line".into(),
                revision: 2,
                updated_at: chrono::Utc::now(),
            },
        )
        .expect("owner advances memory");
    let preview = rpc(
        &owner,
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Proposed body\nSecond line",
        }),
    )
    .await
    .expect("preview against current memory");
    assert_eq!(preview["baseRevision"], json!(2));
    assert_eq!(preview["proposedRevision"], json!(3));
    assert_eq!(preview["changes"][0]["before"], json!("Owner current line"));
    assert_eq!(
        preview["changes"][0]["after"],
        json!("Proposed body\nSecond line")
    );
    assert!(
        preview["diff"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["kind"] == json!("-") && line["text"] == json!("Owner current line"))
    );
    assert!(
        preview["diff"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["kind"] == json!("+") && line["text"] == json!("Proposed body"))
    );

    // Approval with proposalId commits the entry and marks the proposal
    // accepted in the same operation; the owner's edit is recorded.
    let applied = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Owner edited proposal",
            "approved": true,
            "baseRevision": 2,
            "proposalId": third_id,
        }),
    )
    .await
    .expect("proposal approved");
    assert_eq!(applied["entry"]["revision"], json!(3));
    assert_eq!(applied["entry"]["body"], json!("Owner edited proposal"));
    assert_eq!(applied["proposal"]["id"], json!(third_id));
    assert_eq!(applied["proposal"]["state"], json!("accepted"));
    assert_eq!(applied["proposal"]["acceptedRevision"], json!(3));
    assert_eq!(applied["proposal"]["editedByOwner"], json!(true));
    assert_eq!(
        applied["proposal"]["resolvedByDeviceId"],
        json!("device-owner")
    );
    let accepted_again = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Owner edited proposal",
            "approved": true,
            "baseRevision": 3,
            "proposalId": third_id,
        }),
    )
    .await
    .expect_err("accepted proposal is terminal");
    assert!(accepted_again.contains("not open"), "{accepted_again}");
    let decline_accepted = rpc(
        &owner,
        methods::DECLINE_SHARED_MEMORY_PROPOSAL,
        json!({ "sharedBotId": "team", "proposalId": third_id }),
    )
    .await
    .expect_err("accepted proposal cannot be declined");
    assert!(decline_accepted.contains("not open"), "{decline_accepted}");

    // An exact-body approval records editedByOwner = false.
    let fourth = rpc(
        &member,
        methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "idem-4",
            "key": "notes",
            "body": "Exact body",
            "baseRevision": 3,
            "note": "",
        }),
    )
    .await
    .expect("fourth proposal");
    let fourth_id = fourth["id"].as_str().unwrap().to_string();
    let exact = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "Exact body",
            "approved": true,
            "baseRevision": 3,
            "proposalId": fourth_id,
        }),
    )
    .await
    .expect("exact proposal approved");
    assert_eq!(exact["entry"]["revision"], json!(4));
    assert_eq!(exact["proposal"]["state"], json!("accepted"));
    assert_eq!(exact["proposal"]["acceptedRevision"], json!(4));
    assert_eq!(exact["proposal"]["editedByOwner"], json!(false));

    // The member still cannot write SharedMemory or roll it back, and the
    // replica refuses owner-side writes. Proposal rows replicate read-only.
    let member_actor = member_subject("alice", "device-member");
    let memory_write = owner_store
        .write_memory_entry(
            &member_actor,
            "team",
            SharedMemoryEntry {
                key: "notes".into(),
                body: "member write".into(),
                revision: 5,
                updated_at: chrono::Utc::now(),
            },
        )
        .unwrap_err();
    assert!(memory_write.to_string().contains("may not write"), "{memory_write}");
    let memory_rollback = owner_store
        .rollback_memory_entry(&member_actor, "team", "notes", 1)
        .unwrap_err();
    assert!(memory_rollback.to_string().contains("may not write"), "{memory_rollback}");
    let member_preview = rpc(
        &member,
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({ "sharedBotId": "team", "key": "notes", "body": "member preview" }),
    )
    .await
    .expect_err("member preview refused");
    assert!(member_preview.contains("pull-only replica"), "{member_preview}");
    let member_apply = rpc(
        &member,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "member apply",
            "approved": true,
            "baseRevision": 4,
        }),
    )
    .await
    .expect_err("member apply refused");
    assert!(member_apply.contains("pull-only replica"), "{member_apply}");
    wait_until("member replica has the accepted proposals", || {
        member_store
            .memory_proposals("team")
            .map(|proposals| {
                proposals.iter().any(|p| p.id == third_id
                    && p.state == SharedMemoryProposalState::Accepted
                    && p.accepted_revision == Some(3))
                    && proposals.iter().any(|p| p.id == fourth_id
                        && p.state == SharedMemoryProposalState::Accepted
                        && p.edited_by_owner == false)
            })
            .unwrap_or(false)
    })
    .await;
    let member_docs = rpc(&member, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("member reads shared docs");
    let doc = member_docs["sharedBots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["id"] == json!("team"))
        .expect("team doc");
    assert_eq!(doc["replica"], json!(true));
    assert_eq!(doc["memoryProposals"].as_array().unwrap().len(), 4);
    assert_eq!(owner_store.memory_entries("team").unwrap()[0].body, "Exact body");

    // Proposals are gated by shareMemory: a bot with shareMemory = false sends
    // no proposal rows in its invite payload.
    owner_store
        .create_shared_bot(
            &owner_actor,
            SharedBot {
                id: "private-memory".into(),
                title: "Private memory".into(),
                owner_member_id: "owner".into(),
                owner_device_id: "device-owner".into(),
                status: SharedBotStatus::Active,
                share_messages: true,
                share_memory: false,
            },
        )
        .expect("private bot created");
    owner_store
        .submit_memory_proposal(
            &owner_actor,
            "private-memory",
            "private-key",
            "notes",
            "hidden proposal",
            None,
            "",
        )
        .expect("owner proposal stored");
    assert_eq!(
        owner_store
            .memory_proposals("private-memory")
            .unwrap()
            .len(),
        1
    );
    rpc(
        &owner,
        methods::SHARED_BOT_INVITE,
        json!({
            "sharedBotId": "private-memory",
            "memberId": "bob",
            "peerDeviceId": "device-member",
        }),
    )
    .await
    .expect("private invite delivered");
    rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "private-memory", "memberId": "bob" }),
    )
    .await
    .expect("private accept delivered");
    wait_until("member installed the private replica", || {
        member_store
            .replica_snapshot("private-memory")
            .map(|snapshot| snapshot.is_some())
            .unwrap_or(false)
    })
    .await;
    assert!(
        member_store
            .memory_proposals("private-memory")
            .unwrap()
            .is_empty(),
        "invite with shareMemory=false must not carry proposals"
    );
    let private_docs = rpc(&member, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("member reads private doc");
    let private_doc = private_docs["sharedBots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["id"] == json!("private-memory"))
        .expect("private doc");
    assert_eq!(private_doc["memoryProposals"], json!([]));
}
