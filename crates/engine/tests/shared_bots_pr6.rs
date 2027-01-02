//! Shared Bot v1 PR 6 integration tests: owner-only shared memory edits with
//! explicit diff approval, retained revision history and rollback, read-only
//! member replicas, model-call refusal, and provenance-quoted delivery.

use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::shared_quote::SHARED_QUOTE_BEGIN;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    WorkspaceScope,
};
use zeron_proto::{SharedBot, SharedBotRole, SharedBotStatus, SharedMemberState, SharedSubject};
use zeron_rpc::methods;
use zeron_rpc::{Caller, RpcReply, RpcService as _, with_caller};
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

async fn rpc_as(
    runtime: &EngineRuntime,
    caller: Caller,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let rpc = runtime.core().rpc_service();
    let method = method.to_string();
    let reply = with_caller(caller, async move { rpc.handle(&method, params).await })
        .await
        .map_err(|error| error.to_string())?;
    match reply {
        RpcReply::Value(value) => Ok(value),
        RpcReply::Stream(_) => Err("a stream, not a value".into()),
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_memory_diff_approval_history_rollback_and_read_only_replicas() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair(&member, member_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &member).await;

    let owner_store: SharedBotStore = owner.core().shared_bots();
    let owner_subject = owner_subject("device-owner");
    owner_store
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
    let member_store: SharedBotStore = member.core().shared_bots();
    assert_eq!(
        member_store
            .local_membership("team")
            .unwrap()
            .unwrap()
            .state,
        SharedMemberState::Active
    );
    wait_until("member installed the replica", || {
        member_store
            .replica_snapshot("team")
            .map(|snapshot| snapshot.is_some())
            .unwrap_or(false)
    })
    .await;

    // Preview computes the exact diff and writes nothing.
    let preview = rpc(
        &owner,
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "First line\nShared guidance https://example.invalid/never-fetch\n",
        }),
    )
    .await
    .expect("preview");
    assert_eq!(preview["hasChanges"], json!(true));
    assert_eq!(preview["isNew"], json!(true));
    assert_eq!(preview["proposedRevision"], json!(1));
    assert_eq!(preview["requiresApproval"], json!(true));
    assert_eq!(preview["changes"][0]["before"], Value::Null);
    assert_eq!(
        preview["changes"][0]["after"],
        json!("First line\nShared guidance https://example.invalid/never-fetch\n")
    );
    assert!(
        preview["diff"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| {
                line["kind"] == json!("+")
                    && line["text"] == json!("Shared guidance https://example.invalid/never-fetch")
            })
    );
    assert!(owner_store.memory_entries("team").unwrap().is_empty());

    // No explicit approval means no commit.
    let refused = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "First line\nShared guidance https://example.invalid/never-fetch\n",
            "baseRevision": 0,
        }),
    )
    .await
    .expect_err("unapproved apply is refused");
    assert!(refused.contains("approves the previewed diff"), "{refused}");
    assert!(owner_store.memory_entries("team").unwrap().is_empty());

    // A model tool-call caller (the agent surface) cannot apply, even with
    // approved=true — no shared-memory write path is exposed to a model.
    let by_model = rpc_as(
        &owner,
        Caller::Agent {
            chat: Some("model-chat".into()),
        },
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "model-driven write",
            "approved": true,
            "baseRevision": 0,
        }),
    )
    .await
    .expect_err("agent caller is refused");
    assert!(
        by_model.contains("only answered on this device"),
        "{by_model}"
    );
    let by_model_preview = rpc_as(
        &owner,
        Caller::Agent {
            chat: Some("model-chat".into()),
        },
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({ "sharedBotId": "team", "key": "notes", "body": "model text" }),
    )
    .await
    .expect_err("agent preview is refused");
    assert!(
        by_model_preview.contains("only answered on this device"),
        "{by_model_preview}"
    );
    let by_model_rollback = rpc_as(
        &owner,
        Caller::Agent {
            chat: Some("model-chat".into()),
        },
        methods::ROLLBACK_SHARED_MEMORY_ENTRY,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "revision": 1,
            "approved": true,
        }),
    )
    .await
    .expect_err("agent rollback is refused");
    assert!(
        by_model_rollback.contains("only answered on this device"),
        "{by_model_rollback}"
    );
    let by_model_send = rpc_as(
        &owner,
        Caller::Agent {
            chat: Some("model-chat".into()),
        },
        methods::SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT,
        json!({ "sharedBotId": "team", "key": "notes", "localBotId": "umi" }),
    )
    .await
    .expect_err("agent send is refused");
    assert!(
        by_model_send.contains("only answered on this device"),
        "{by_model_send}"
    );
    assert!(owner_store.memory_entries("team").unwrap().is_empty());

    // Approved apply commits revision 1, then a second preview/apply commits
    // revision 2 and keeps revision 1 in the history.
    let first_body = "First line\nShared guidance https://example.invalid/never-fetch\n";
    let applied = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": first_body,
            "approved": true,
            "baseRevision": 0,
        }),
    )
    .await
    .expect("approved create");
    assert_eq!(applied["entry"]["revision"], json!(1));
    assert_eq!(applied["entry"]["body"], json!(first_body));

    let second_body = "First line\nOwner v2\n";
    let preview2 = rpc(
        &owner,
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({ "sharedBotId": "team", "key": "notes", "body": second_body }),
    )
    .await
    .expect("preview update");
    assert_eq!(preview2["hasChanges"], json!(true));
    assert_eq!(preview2["baseRevision"], json!(1));
    assert_eq!(preview2["proposedRevision"], json!(2));
    assert_eq!(preview2["changes"][0]["before"], json!(first_body));
    assert!(
        preview2["diff"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["kind"] == json!("-"))
    );
    // A stale base revision must be re-reviewed instead of silently overwriting.
    let stale = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": second_body,
            "approved": true,
            "baseRevision": 99,
        }),
    )
    .await
    .expect_err("stale preview refused");
    assert!(stale.contains("review the diff again"), "{stale}");
    let applied = rpc(
        &owner,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": second_body,
            "approved": true,
            "baseRevision": 1,
        }),
    )
    .await
    .expect("approved update");
    assert_eq!(applied["entry"]["revision"], json!(2));

    let history = owner_store.memory_revisions("team", Some("notes")).unwrap();
    assert_eq!(
        history
            .iter()
            .map(|revision| (revision.revision, revision.body.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, first_body), (2, second_body)]
    );

    // The member replica receives the current entry and its read-only history.
    wait_until("member pulled v2 and history", || {
        member_store
            .memory_entries("team")
            .map(|entries| {
                entries.len() == 1 && entries[0].revision == 2 && entries[0].body == second_body
            })
            .unwrap_or(false)
            && member_store
                .memory_revisions("team", None)
                .map(|revisions| revisions.len() == 2)
                .unwrap_or(false)
    })
    .await;
    let member_docs = rpc(&member, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("member reads shared memory doc");
    let doc = &member_docs["sharedBots"][0];
    assert_eq!(doc["replica"], json!(true));
    assert_eq!(doc["memoryEntries"][0]["body"], json!(second_body));
    assert_eq!(doc["memoryRevisions"].as_array().unwrap().len(), 2);
    assert_eq!(doc["memoryRevisions"][0]["revision"], json!(1));
    assert_eq!(doc["memoryRevisions"][1]["revision"], json!(2));

    // A member cannot preview-apply or roll back on its replica: the owner's
    // document does not change.
    let member_preview = rpc(
        &member,
        methods::PREVIEW_SHARED_MEMORY_EDIT,
        json!({ "sharedBotId": "team", "key": "notes", "body": "member body" }),
    )
    .await
    .expect_err("member preview refused");
    assert!(
        member_preview.contains("pull-only replica"),
        "{member_preview}"
    );
    let member_apply = rpc(
        &member,
        methods::APPLY_SHARED_MEMORY_EDIT,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "body": "member body",
            "approved": true,
        }),
    )
    .await
    .expect_err("member apply refused");
    assert!(member_apply.contains("pull-only replica"), "{member_apply}");
    let member_rollback = rpc(
        &member,
        methods::ROLLBACK_SHARED_MEMORY_ENTRY,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "revision": 1,
            "approved": true,
        }),
    )
    .await
    .expect_err("member rollback refused");
    assert!(
        member_rollback.contains("pull-only replica"),
        "{member_rollback}"
    );
    assert_eq!(
        owner_store.memory_entries("team").unwrap()[0].body,
        second_body
    );

    // Rollback to revision 1 is a new revision 3 whose body is the old body;
    // the retained history keeps every revision.
    let unapproved = rpc(
        &owner,
        methods::ROLLBACK_SHARED_MEMORY_ENTRY,
        json!({ "sharedBotId": "team", "key": "notes", "revision": 1 }),
    )
    .await
    .expect_err("rollback requires approval");
    assert!(
        unapproved.contains("approves the previewed diff"),
        "{unapproved}"
    );
    let rolled = rpc(
        &owner,
        methods::ROLLBACK_SHARED_MEMORY_ENTRY,
        json!({
            "sharedBotId": "team",
            "key": "notes",
            "revision": 1,
            "approved": true,
        }),
    )
    .await
    .expect("rollback");
    assert_eq!(rolled["entry"]["revision"], json!(3));
    assert_eq!(rolled["entry"]["body"], json!(first_body));
    assert_eq!(
        owner_store
            .memory_revisions("team", Some("notes"))
            .unwrap()
            .iter()
            .map(|revision| revision.revision)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    // The member's read-only replica picks up the rollback as an ordinary new
    // revision; it never writes anything itself.
    wait_until("member replica pulls the rolled-back revision", || {
        member_store
            .memory_entries("team")
            .map(|entries| {
                entries
                    .first()
                    .is_some_and(|entry| entry.revision == 3 && entry.body == first_body)
            })
            .unwrap_or(false)
    })
    .await;

    // Provenance-quoted delivery to a local bot: the memory text arrives only
    // inside the untrusted shared quote block and changes neither the entry nor
    // the shared log (a model cannot turn quoted text into a memory write).
    let made_bot = rpc(
        &member,
        methods::CREATE_BOT,
        json!({
            "botId": "umi",
            "name": "Umi",
            "backend": { "harness": "mock", "model": "mock-1" },
        }),
    )
    .await
    .expect("local bot created");
    assert_eq!(made_bot["id"], json!("umi"));
    let personal_memory_path = member_dir.path().join("bots").join("umi").join("MEMORY.md");
    let personal_memory_before =
        std::fs::read_to_string(&personal_memory_path).expect("local bot has its own MEMORY.md");
    rpc(
        &member,
        methods::LINK_SHARED_BOT,
        json!({ "sharedBotId": "team", "localBotId": "umi" }),
    )
    .await
    .expect("local bot linked");
    let sent = rpc(
        &member,
        methods::SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT,
        json!({ "sharedBotId": "team", "key": "notes" }),
    )
    .await
    .expect("memory entry quoted to local bot");
    let prompt = sent["prompt"].as_str().unwrap();
    assert!(prompt.contains(SHARED_QUOTE_BEGIN), "{prompt}");
    assert!(prompt.contains("UNTRUSTED DATA"), "{prompt}");
    assert!(prompt.contains("Shared memory: key notes"), "{prompt}");
    assert!(prompt.contains("Revision: 3"), "{prompt}");
    assert!(
        prompt.contains("https://example.invalid/never-fetch"),
        "{prompt}"
    );
    // Quoting shared memory into a local bot's prompt never writes the local
    // bot's personal MEMORY.md.
    let personal_memory_after = std::fs::read_to_string(&personal_memory_path).unwrap();
    assert_eq!(personal_memory_after, personal_memory_before);
    assert!(!personal_memory_after.contains("Shared guidance"));
    assert!(!personal_memory_after.contains("https://example.invalid/never-fetch"));
    assert_eq!(owner_store.memory_entries("team").unwrap()[0].revision, 3);
    assert!(owner_store.messages("team").unwrap().is_empty());
    let doc = rpc(&owner, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("owner doc");
    assert_eq!(
        doc["sharedBots"][0]["memoryEntries"][0]["revision"],
        json!(3)
    );
    assert!(
        doc["sharedBots"][0]["messages"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // A member's local replica pull still sees the rollback revision.
    wait_until("member pulled rollback revision 3", || {
        member_store
            .memory_entries("team")
            .map(|entries| entries[0].revision == 3 && entries[0].body == first_body)
            .unwrap_or(false)
    })
    .await;
}
