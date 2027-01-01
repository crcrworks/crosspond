//! Shared Bot v2 PR 3: multiple shared rooms. Covers v1 default-room
//! backfill, room management RPCs, room-scoped posts and replies with one
//! Shared Bot-wide `seq`, owner-only room writes, and the device-local outbox
//! keeping its target room across restart and archive.

use serde_json::{Value, json};
use std::time::Duration;
use zeron_engine::direct_hosts_book::HostBook;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    SharedMessageDraft, WorkspaceScope,
};
use zeron_proto::{
    SharedBot, SharedBotRole, SharedBotStatus, SharedMemberState, SharedMessageKind,
    SharedOutboxState, SharedSubject,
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

#[test]
fn v1_doc_backfills_shared_room_and_validation_preserves_seq_and_keys() {
    let dir = tempfile::tempdir().unwrap();
    let store = SharedBotStore::new(dir.path());
    let owner = owner_subject("owner-device");
    store.create_shared_bot(&owner, new_bot()).unwrap();

    // Simulate a v1 document on disk: no `rooms` field at all.
    let doc_path = store.root().join("team").join("shared-bot.json");
    let mut raw: Value =
        serde_json::from_str(&std::fs::read_to_string(&doc_path).unwrap()).unwrap();
    raw.as_object_mut().unwrap().remove("rooms");
    std::fs::write(&doc_path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    let rooms = store.rooms("team").unwrap();
    assert_eq!(rooms.len(), 1);
    assert_eq!(rooms[0].id, "shared");
    assert_eq!(rooms[0].title, "Shared");
    assert!(!rooms[0].is_archived());
    assert_eq!(store.export_snapshot("team").unwrap().rooms, rooms);

    // An active member can read rooms but holds no SharedRoom Write.
    store
        .invite_member(&owner, "team", "alice", "alice-device")
        .unwrap();
    store
        .transition_member(
            &owner,
            "team",
            "alice",
            SharedMemberState::Active,
            chrono::Utc::now(),
        )
        .unwrap();
    let alice = store
        .subject_by_device("team", "alice-device", Some("alice"))
        .unwrap()
        .2;
    for refusal in [
        store.create_room(&alice, "team", "blocked", "Blocked"),
        store.update_room(&alice, "team", "shared", "Renamed"),
        store.set_room_archived(&alice, "team", "shared", true),
    ] {
        let error = refusal.expect_err("members cannot manage rooms");
        assert!(error.to_string().contains("may not write"), "{error}");
    }
    assert_eq!(store.rooms("team").unwrap().len(), 1);

    let design = store
        .create_room(&owner, "team", "design", "Design")
        .unwrap();
    assert_eq!(design.id, "design");
    assert_eq!(design.title, "Design");
    assert_eq!(store.rooms("team").unwrap().len(), 2);

    let draft = |room: &str, text: &str, reply_to: Option<&str>| SharedMessageDraft {
        room_id: room.into(),
        author_member_id: "owner".into(),
        author_device_id: "owner-device".into(),
        kind: SharedMessageKind::User,
        text: text.into(),
        reply_to: reply_to.map(str::to_string),
        created_at: chrono::Utc::now(),
    };

    let first = store
        .submit_message(
            &owner,
            "team",
            "key-1",
            draft("shared", "hello shared", None),
        )
        .unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(first.room_id, "shared");

    // Posting to a nonexistent room is rejected without consuming seq or the
    // idempotency key; the same key can still submit a valid room post.
    let missing = store
        .submit_message(
            &owner,
            "team",
            "reused-key",
            draft("ghost", "no room", None),
        )
        .expect_err("nonexistent room is rejected");
    assert!(missing.to_string().contains("does not exist"), "{missing}");
    assert_eq!(store.messages("team").unwrap().len(), 1);
    let second = store
        .submit_message(
            &owner,
            "team",
            "reused-key",
            draft("design", "hello design", None),
        )
        .unwrap();
    assert_eq!(second.seq, 2, "rejected post did not consume a seq");
    assert_eq!(second.room_id, "design");

    // A reply targeting a message in another room is rejected and consumes no
    // seq; a same-room reply is accepted with the next global seq.
    let cross_room = store
        .submit_message(
            &owner,
            "team",
            "cross-room-reply",
            draft("shared", "wrong room reply", Some(&second.id)),
        )
        .expect_err("cross-room reply is rejected");
    assert!(
        cross_room.to_string().contains("belongs to shared room"),
        "{cross_room}"
    );
    assert_eq!(store.messages("team").unwrap().len(), 2);
    let reply = store
        .submit_message(
            &owner,
            "team",
            "cross-room-reply",
            draft("design", "same room reply", Some(&second.id)),
        )
        .unwrap();
    assert_eq!(reply.seq, 3);
    assert_eq!(reply.reply_to.as_deref(), Some(second.id.as_str()));
    assert_eq!(reply.room_id, "design");

    // Archiving rejects new posts to that room without consuming seq, while
    // the room and its history remain readable, and other rooms keep posting.
    let archived = store.archive_room(&owner, "team", "design").unwrap();
    assert!(archived.is_archived());
    let refused = store
        .submit_message(&owner, "team", "to-archived", draft("design", "late", None))
        .expect_err("archived room rejects new posts");
    assert!(refused.to_string().contains("is archived"), "{refused}");
    assert_eq!(store.messages("team").unwrap().len(), 3);
    let fourth = store
        .submit_message(
            &owner,
            "team",
            "after-archive",
            draft("shared", "still open", None),
        )
        .unwrap();
    assert_eq!(fourth.seq, 4, "archived-room rejection consumed no seq");
    assert_eq!(store.messages("team").unwrap().len(), 4);
    assert!(
        store
            .messages("team")
            .unwrap()
            .iter()
            .any(|message| message.room_id == "design" && message.id == reply.id),
        "archived room history stays readable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rooms_sync_outbox_room_survives_restart_and_archived_room_blocks_retry() {
    let owner_dir = tempfile::tempdir().unwrap();
    let member_dir = tempfile::tempdir().unwrap();
    let owner_port = free_loopback_port();
    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let member = assemble(member_dir.path(), "device-member", 0).await;
    pair(&member, member_dir.path(), &owner).await;
    pair(&owner, owner_dir.path(), &member).await;

    let owner_store = owner.core().shared_bots();
    owner_store
        .create_shared_bot(&owner_subject("device-owner"), new_bot())
        .unwrap();

    // Owner manages rooms through the local-only RPCs.
    let created = rpc(
        &owner,
        methods::CREATE_SHARED_ROOM,
        json!({ "sharedBotId": "team", "roomId": "design", "title": "Design" }),
    )
    .await
    .expect("owner creates room");
    assert_eq!(created["id"], json!("design"));
    assert_eq!(created["title"], json!("Design"));
    let renamed = rpc(
        &owner,
        methods::UPDATE_SHARED_ROOM,
        json!({ "sharedBotId": "team", "roomId": "design", "title": "Design Room" }),
    )
    .await
    .expect("owner renames room");
    assert_eq!(renamed["title"], json!("Design Room"));

    let shared_post = rpc(
        &owner,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "owner-shared-1",
            "draft": { "roomId": "shared", "kind": "user", "text": "Hello shared" },
        }),
    )
    .await
    .expect("post to default room");
    assert_eq!(shared_post["seq"], json!(1));
    let design_post = rpc(
        &owner,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "owner-design-1",
            "draft": { "roomId": "design", "kind": "user", "text": "Hello design" },
        }),
    )
    .await
    .expect("post to design room");
    assert_eq!(
        design_post["seq"],
        json!(2),
        "seq spans the whole Shared Bot"
    );
    assert_eq!(design_post["roomId"], json!("design"));

    // Invite and accept one member. The pull-only replica carries the room
    // list and both room histories.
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
    rpc(
        &member,
        methods::ACCEPT_SHARED_BOT_INVITE,
        json!({ "sharedBotId": "team", "memberId": "alice" }),
    )
    .await
    .expect("accept delivered");
    let member_store = member.core().shared_bots();
    wait_until("member replica has both rooms and messages", || {
        member_store
            .rooms("team")
            .map(|rooms| {
                rooms.len() == 2
                    && rooms
                        .iter()
                        .any(|room| room.id == "shared" && !room.is_archived())
                    && rooms
                        .iter()
                        .any(|room| room.id == "design" && room.title == "Design Room")
            })
            .unwrap_or(false)
            && member_store
                .messages("team")
                .map(|messages| {
                    messages.len() == 2
                        && messages[0].room_id == "shared"
                        && messages[1].room_id == "design"
                })
                .unwrap_or(false)
    })
    .await;
    let docs = rpc(&member, methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("member reads rooms");
    assert_eq!(
        docs["sharedBots"][0]["rooms"].as_array().unwrap().len(),
        2,
        "members can read all active rooms"
    );

    // The member cannot create, rename, or archive rooms on the replica.
    for (method, params) in [
        (
            methods::CREATE_SHARED_ROOM,
            json!({ "sharedBotId": "team", "roomId": "mine", "title": "Mine" }),
        ),
        (
            methods::UPDATE_SHARED_ROOM,
            json!({ "sharedBotId": "team", "roomId": "design", "title": "Hers" }),
        ),
        (
            methods::SET_SHARED_ROOM_ARCHIVED,
            json!({ "sharedBotId": "team", "roomId": "design", "archived": true }),
        ),
    ] {
        let refused = rpc(&member, method, params)
            .await
            .expect_err("member cannot manage rooms");
        assert!(
            refused.contains("pull-only replica")
                && refused.contains("only its owner device may manage shared rooms"),
            "{refused}"
        );
    }
    assert_eq!(member_store.rooms("team").unwrap().len(), 2);

    // Owner goes offline; the member enqueues a reply to the non-default room.
    // The row keeps its room id across a member restart, then flush sends it
    // to that room and the Shared Bot's seq stays global.
    owner.shutdown().await;
    drop(owner);
    let enqueued = rpc(
        &member,
        methods::ENQUEUE_SHARED_OUTBOX_ITEM,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "design-outbox-1",
            "draft": { "roomId": "design", "kind": "user", "text": "Queued for design" },
        }),
    )
    .await
    .expect("enqueue design outbox");
    assert_eq!(enqueued["roomId"], json!("design"));
    assert_eq!(enqueued["state"], json!("pending"));

    member.shutdown().await;
    drop(member);
    let member = assemble(member_dir.path(), "device-member", 0).await;
    let member_store = member.core().shared_bots();
    let listed = rpc(
        &member,
        methods::LIST_SHARED_OUTBOX,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect("list outbox after restart");
    assert_eq!(listed["items"][0]["roomId"], json!("design"));
    assert_eq!(listed["items"][0]["state"], json!("pending"));

    let owner = assemble(owner_dir.path(), "device-owner", owner_port).await;
    let owner_store = owner.core().shared_bots();
    let flushed = rpc(
        &member,
        methods::FLUSH_SHARED_OUTBOX,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect("flush after both restart");
    assert_eq!(flushed["accepted"], json!(1));
    wait_until("owner receives the design-room outbox message", || {
        owner_store
            .messages("team")
            .map(|messages| {
                messages.len() == 3
                    && messages[2].seq == 3
                    && messages[2].room_id == "design"
                    && messages[2].text == "Queued for design"
            })
            .unwrap_or(false)
    })
    .await;
    wait_until(
        "member sees accepted row and replicated design message",
        || {
            member_store
                .outbox("team")
                .map(|items| {
                    items.iter().any(|item| {
                        item.idempotency_key == "design-outbox-1"
                            && item.state == SharedOutboxState::Accepted
                            && item.room_id == "design"
                    })
                })
                .unwrap_or(false)
                && member_store
                    .messages("team")
                    .map(|messages| {
                        messages.len() == 3
                            && messages[2].seq == 3
                            && messages[2].room_id == "design"
                    })
                    .unwrap_or(false)
        },
    )
    .await;

    // A second pending row targets the design room. The owner archives the
    // room; the member's replica sync moves the pending row to blocked and a
    // flush does not auto-retry it.
    rpc(
        &member,
        methods::ENQUEUE_SHARED_OUTBOX_ITEM,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "design-outbox-2",
            "draft": { "roomId": "design", "kind": "user", "text": "Must not auto-retry" },
        }),
    )
    .await
    .expect("second design outbox row");
    let archived = rpc(
        &owner,
        methods::SET_SHARED_ROOM_ARCHIVED,
        json!({ "sharedBotId": "team", "roomId": "design", "archived": true }),
    )
    .await
    .expect("owner archives design room");
    assert!(archived["archivedAt"].as_str().is_some(), "{archived}");
    wait_until(
        "member replica sees archived room and blocks pending row",
        || {
            member_store
                .rooms("team")
                .map(|rooms| {
                    rooms
                        .iter()
                        .any(|room| room.id == "design" && room.is_archived())
                })
                .unwrap_or(false)
                && member_store
                    .outbox("team")
                    .map(|items| {
                        items.iter().any(|item| {
                            item.idempotency_key == "design-outbox-2"
                                && item.state == SharedOutboxState::Blocked
                        })
                    })
                    .unwrap_or(false)
        },
    )
    .await;
    let blocked_flush = rpc(
        &member,
        methods::FLUSH_SHARED_OUTBOX,
        json!({ "sharedBotId": "team" }),
    )
    .await
    .expect("flush skips blocked rows");
    assert_eq!(blocked_flush["accepted"], json!(0));
    assert_eq!(
        owner_store.messages("team").unwrap().len(),
        3,
        "blocked outbox row was not auto-retried"
    );
    let blocked = member_store
        .outbox("team")
        .unwrap()
        .into_iter()
        .find(|item| item.idempotency_key == "design-outbox-2")
        .unwrap();
    assert_eq!(blocked.state, SharedOutboxState::Blocked);
    assert_eq!(blocked.room_id, "design");
    assert_eq!(blocked.payload.text, "Must not auto-retry");

    // Archiving rejected new posts to the room as well.
    let refused = rpc(
        &owner,
        methods::SUBMIT_SHARED_MESSAGE,
        json!({
            "sharedBotId": "team",
            "idempotencyKey": "owner-design-archived",
            "draft": { "roomId": "design", "kind": "user", "text": "Late" },
        }),
    )
    .await
    .expect_err("archived room rejects owner post");
    assert!(refused.contains("is archived"), "{refused}");
    assert_eq!(owner_store.messages("team").unwrap().len(), 3);
    assert_eq!(owner_store.messages("team").unwrap()[2].seq, 3);
}
