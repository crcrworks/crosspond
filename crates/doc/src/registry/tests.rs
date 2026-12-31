//! RegistryDoc unit tests. The merge cases mirror
//! `edge/src/registry-core.test.ts` — shared vectors; change both together.
//! The typed-API cases mirror `workspace.rs`'s tests so the drop-in claim is
//! tested, not asserted.

use super::*;
use zeron_proto::{HarnessId, SandboxLevel, SessionStatus};

fn ts(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or(DateTime::UNIX_EPOCH)
}

fn hlc(ms: i64) -> String {
    encode_hlc(ms, 0, "dev-a")
}

fn hlc_by(ms: i64, device: &str) -> String {
    encode_hlc(ms, 0, device)
}

fn upsert(set: &[(&str, Value)], at: i64) -> RowOp {
    RowOp {
        kind: "chats".into(),
        id: "chat-1".into(),
        op: OpKind::Upsert,
        set: Some(
            set.iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        ),
        hlc: hlc(at),
        clocks: None,
    }
}

fn update(set: &[(&str, Value)], hlc: String) -> RowOp {
    RowOp {
        kind: "chats".into(),
        id: "chat-1".into(),
        op: OpKind::Update,
        set: Some(
            set.iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        ),
        hlc,
        clocks: None,
    }
}

fn delete(at: i64) -> RowOp {
    RowOp {
        kind: "chats".into(),
        id: "chat-1".into(),
        op: OpKind::Delete,
        set: None,
        hlc: hlc(at),
        clocks: None,
    }
}

fn applied(row: Option<&RegistryRow>, op: &RowOp) -> RegistryRow {
    let (next, changed) = apply_op(row, op);
    assert!(changed, "expected op to change the row");
    next.expect("row after change")
}

// ── merge semantics (mirror of registry-core.test.ts) ───────────────────────

#[test]
fn hlc_orders_lexicographically() {
    assert!(hlc(2) > hlc(1));
    assert!(encode_hlc(1, 2, "a") > encode_hlc(1, 1, "a"));
    assert!(encode_hlc(1, 1, "b") > encode_hlc(1, 1, "a"));
    assert!(hlc(10_000) > hlc(999));
}

#[test]
fn hlc_clock_is_monotonic_across_regressions() {
    let mut clock = HlcClock::default();
    let a = clock.next(1_000, "d");
    let b = clock.next(500, "d"); // wall clock went backwards
    let c = clock.next(1_000, "d"); // and stalled
    assert!(b > a);
    assert!(c > b);
}

#[test]
fn upsert_creates_update_never_does() {
    let row = applied(None, &upsert(&[("title", json!("hello"))], 1000));
    assert_eq!(row.fields["title"], json!("hello"));
    let (missing, changed) = apply_op(None, &update(&[("title", json!("x"))], hlc(2000)));
    assert!(!changed);
    assert!(missing.is_none());
}

#[test]
fn field_lww_newer_wins_older_and_ties_lose() {
    let row = applied(
        None,
        &upsert(
            &[("title", json!("hello")), ("archived", json!(false))],
            1000,
        ),
    );
    let (_, changed) = apply_op(Some(&row), &update(&[("title", json!("stale"))], hlc(500)));
    assert!(!changed);
    // Exact replay: strict-> compare makes re-pushes idempotent.
    let (_, changed) = apply_op(
        Some(&row),
        &upsert(
            &[("title", json!("hello")), ("archived", json!(false))],
            1000,
        ),
    );
    assert!(!changed);
    let renamed = applied(
        Some(&row),
        &update(&[("title", json!("renamed"))], hlc_by(2000, "dev-b")),
    );
    assert_eq!(renamed.fields["title"], json!("renamed"));
    assert_eq!(renamed.clocks["archived"], hlc(1000));
}

#[test]
fn same_ms_conflicts_settle_by_device_deterministically() {
    let base = applied(None, &upsert(&[("title", json!("hello"))], 1000));
    let from_a = update(&[("title", json!("A"))], hlc_by(5000, "dev-a"));
    let from_b = update(&[("title", json!("B"))], hlc_by(5000, "dev-b"));
    let ab = apply_op(apply_op(Some(&base), &from_a).0.as_ref(), &from_b)
        .0
        .unwrap();
    let ba = apply_op(apply_op(Some(&base), &from_b).0.as_ref(), &from_a)
        .0
        .unwrap();
    assert_eq!(ab.fields["title"], json!("B"));
    assert_eq!(ba.fields["title"], json!("B"));
}

#[test]
fn null_deletes_fields_with_a_clock() {
    let row = applied(
        None,
        &upsert(&[("title", json!("x")), ("name", json!("y"))], 1000),
    );
    let row = applied(Some(&row), &update(&[("name", Value::Null)], hlc(2000)));
    assert!(!row.fields.contains_key("name"));
    assert_eq!(row.clocks["name"], hlc(2000));
    let (_, changed) = apply_op(Some(&row), &update(&[("name", json!("zombie"))], hlc(1500)));
    assert!(!changed);
}

#[test]
fn delete_only_wins_when_causally_newer() {
    let row = applied(None, &upsert(&[("title", json!("hello"))], 1000));
    let (_, changed) = apply_op(Some(&row), &delete(500));
    assert!(!changed);
    let gone = applied(Some(&row), &delete(2000));
    assert!(gone.deleted);
    assert!(gone.fields.is_empty());
    // Updates never touch tombstones.
    let (_, changed) = apply_op(
        Some(&gone),
        &update(&[("title", json!("ghost"))], hlc(3000)),
    );
    assert!(!changed);
    // Older upsert can't revive; newer revives from ONLY its own fields.
    let (_, changed) = apply_op(Some(&gone), &upsert(&[("title", json!("old"))], 1500));
    assert!(!changed);
    let revived = applied(Some(&gone), &upsert(&[("title", json!("back"))], 4000));
    assert!(!revived.deleted);
    assert_eq!(revived.fields.len(), 1);
    assert_eq!(revived.fields["title"], json!("back"));
}

#[test]
fn delete_on_missing_plants_guard_tombstone() {
    let gone = applied(None, &delete(1000));
    assert!(gone.deleted);
    let (_, changed) = apply_op(Some(&gone), &upsert(&[("title", json!("late"))], 500));
    assert!(!changed);
}

#[test]
fn seed_ops_preserve_original_causality() {
    let row = applied(
        None,
        &upsert(&[("title", json!("old")), ("status", json!("idle"))], 1000),
    );
    let row = applied(
        Some(&row),
        &update(&[("status", json!("working"))], hlc(9000)),
    );
    let seeded = applied(None, &row_to_seed_op(&row));
    assert_eq!(seeded.fields, row.fields);
    assert_eq!(seeded.clocks, row.clocks);
    let (_, changed) = apply_op(
        Some(&seeded),
        &update(&[("status", json!("errored"))], hlc(5000)),
    );
    assert!(!changed);
    // Tombstones round-trip too.
    let gone = applied(None, &delete(7000));
    let reseeded = applied(None, &row_to_seed_op(&gone));
    assert!(reseeded.deleted);
    assert_eq!(reseeded.del_hlc.as_deref(), Some(hlc(7000).as_str()));
}

#[test]
fn wire_shapes_match_the_edge() {
    // The exact JSON the TS side produces/consumes (registry-core.ts).
    let op: RowOp = serde_json::from_value(json!({
        "kind": "chats", "id": "chat-1", "op": "upsert",
        "set": {"title": "hi", "gone": null},
        "hlc": "0000000001000-000000-dev-a",
        "clocks": {"title": "0000000002000-000000-dev-b"}
    }))
    .unwrap();
    assert_eq!(op.op, OpKind::Upsert);
    assert_eq!(op.clock_for("title"), "0000000002000-000000-dev-b");
    assert_eq!(op.clock_for("gone"), "0000000001000-000000-dev-a");
    let row: RegistryRow = serde_json::from_value(json!({
        "kind": "chats", "id": "chat-1", "seq": 7, "deleted": false,
        "fields": {"title": "hi"}, "clocks": {"title": "0000000001000-000000-dev-a"}
    }))
    .unwrap();
    assert_eq!(row.seq, 7);
    let back = serde_json::to_value(&row).unwrap();
    assert_eq!(back["delHlc"], Value::Null); // skipped, not "del_hlc"
    assert!(back.get("del_hlc").is_none());
    let del: RowOp = serde_json::from_value(json!({
        "kind": "chats", "id": "c", "op": "delete", "hlc": "0000000001000-000000-d"
    }))
    .unwrap();
    assert_eq!(del.op, OpKind::Delete);
}

// ── doc lifecycle ───────────────────────────────────────────────────────────

fn device(id: &str, name: &str) -> Device {
    Device {
        id: id.into(),
        name: name.into(),
        platform: "linux".into(),
        last_seen_at: Some(ts(1_000)),
        created_at: Some(ts(500)),
        version: Some("0.1.0".into()),
        cursor_sdk_version: Some("1.0.31".into()),
        capabilities: Vec::new(),
    }
}

fn chat(id: &str, device_id: &str) -> Chat {
    Chat {
        bot_chat_kind: None,
        subbot_id: None,
        id: id.into(),
        device_id: device_id.into(),
        title: Some("First chat".into()),
        summary: None,
        archived: false,
        cwd: Some("/tmp/repo".into()),
        branch: Some("main".into()),
        checkout_id: None,
        source_context: None,
        config: Some(ChatConfig {
            harness: HarnessId::Mock,
            model: Some("mock-1".into()),
            reasoning: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: Default::default(),
            plan: false,
        }),
        last_message_preview: None,
        last_message_at: None,
        created_at: ts(2_000),
        harness_session_id: None,
        harness_session_cwd: None,
        harness_session_harness: None,
        parent_chat_id: Some("parent-chat".into()),
        child_kind: None,
        space_id: None,
        last_seen_at: None,
        room_gen: None,
        unread_count: 0,
        unread_from: None,
        sleep: None,
            bot_id: None,
        title_auto: None,
        bot_chat_number: None,
        created_by_chat_id: None,
    }
}

fn space(id: &str, device_id: &str, path: &str) -> Space {
    Space {
        id: id.into(),
        device_id: device_id.into(),
        path: path.into(),
        name: None,
        git_detected: false,
        git_checked_at: None,
        checkout_id: None,
        repository_id: None,
        github_repo: None,
        icon: None,
        created_by_chat_id: None,
        created_at: ts(1_500),
    }
}

fn session(chat_id: &str, device_id: &str, status: SessionStatus) -> Session {
    Session {
        last_completed_turn: None,
        last_turn_outcome: None,
        terminal_activity: None,
        running_subagents: 0,
        background_tasks: Vec::new(),
        chat_id: chat_id.into(),
        device_id: device_id.into(),
        status,
        started_at: Some(ts(3_000)),
        updated_at: ts(3_500),
        waiting: None,
        blocked_on_wait: false,
    }
}

#[test]
fn background_processes_replicate_and_clear() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    let mut row = session("chat", "host", SessionStatus::Idle);
    row.background_tasks = vec![zeron_proto::BackgroundTask {
        id: "bgsh".into(),
        command: "npm run dev".into(),
        description: Some("Start the dev server".into()),
        started_at: ts(3_100),
    }];
    host.upsert_session(&row).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row.clone()]);

    // Every process ended: an empty list replaces the old one.
    row.background_tasks.clear();
    row.updated_at = ts(3_600);
    host.upsert_session(&row).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row]);
}

#[test]
fn program_activity_and_native_outcome_survive_replication_and_restart() {
    use zeron_proto::{
        DoneStatus, ProgramInputKind, ProgramState, ProgramStatus, TerminalActivity,
    };
    let now = ts(3_500);
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    let mut row = session("chat", "host", SessionStatus::Idle);
    row.last_turn_outcome = Some(zeron_proto::NativeTurnOutcome {
        status: DoneStatus::Interrupted,
        finished_at: now,
        resumes: false,
    });
    row.terminal_activity = Some(TerminalActivity {
        terminal_id: "pty".into(),
        updated_at: ts(3_400),
        report: ProgramStatus {
            id: "worker".into(),
            state: ProgramState::Blocked,
            kind: Some(ProgramInputKind::Auth),
            app: Some("demo".into()),
            title: None,
            message: Some("Sign in".into()),
            progress: None,
        },
    });
    host.upsert_session(&row).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row.clone()]);
    let restored = RegistryDoc::from_bytes(&viewer.to_bytes().unwrap(), "viewer").unwrap();
    assert_eq!(restored.read_sessions().unwrap(), vec![row.clone()]);
    row.terminal_activity = None;
    row.last_turn_outcome = Some(zeron_proto::NativeTurnOutcome {
        status: DoneStatus::Completed,
        finished_at: now,
        resumes: false,
    });
    host.upsert_session(&row).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row]);
}

fn settings_bot_of(device: &str, home: &str, conversation: &str) -> zeron_proto::Bot {
    zeron_proto::Bot {
        id: zeron_proto::SETTINGS_BOT_ID.into(),
        name: zeron_proto::SETTINGS_BOT_NAME.into(),
        device_id: device.into(),
        home: Some(home.into()),
        backend: zeron_proto::BotBinding {
            harness: HarnessId::ClaudeCode,
            model: None,
            reasoning: None,
        },
        conversation_chat_id: Some(conversation.into()),
        projects: Vec::new(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        thread_limits: Default::default(),
        threads: Default::default(),
        decision_model: None,
        title_model: None,
        send_mode: None,
        tool_profile: Default::default(),
        development_workflow: true,
        created_at: ts(1_000),
        updated_at: None,
        archived_at: None,
    }
}

fn ordinary_bot(id: &str, device: &str) -> zeron_proto::Bot {
    zeron_proto::Bot {
        id: id.into(),
        name: id.into(),
        ..settings_bot_of(device, "/home", "chat-x")
    }
}

/// The built-in Settings bot is per profile, so every device seeds one under
/// the same id. Two paired devices must each keep their own row — device, home
/// and conversation — instead of the later writer replacing the other's.
#[test]
fn each_devices_settings_row_stays_its_own_across_a_sync() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    let host_settings = settings_bot_of("host", "/host/bots/settings", "chat-host");
    let viewer_settings = settings_bot_of("viewer", "/viewer/bots/settings", "chat-viewer");
    let ada = ordinary_bot("ada", "host");
    host.upsert_bot(&host_settings).unwrap();
    viewer.upsert_bot(&viewer_settings).unwrap();
    host.upsert_bot(&ada).unwrap();

    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);

    // Each device reads its own Settings row on its own row id, while the id a
    // tool gate sees stays `settings`.
    let host_row = host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap().expect("host settings");
    let viewer_row = viewer.bot(zeron_proto::SETTINGS_BOT_ID).unwrap().expect("viewer settings");
    assert_eq!(host_row.device_id, "host");
    assert_eq!(host_row.home.as_deref(), Some("/host/bots/settings"));
    assert_eq!(host_row.conversation_chat_id.as_deref(), Some("chat-host"));
    assert_eq!(viewer_row.device_id, "viewer");
    assert_eq!(viewer_row.home.as_deref(), Some("/viewer/bots/settings"));
    assert_eq!(viewer_row.conversation_chat_id.as_deref(), Some("chat-viewer"));
    assert_eq!(host.read_bots().unwrap().len(), 2, "own settings + ada");
    assert_eq!(viewer.read_bots().unwrap().len(), 2, "own settings + ada");
    // Every settings-row mutator resolves the scoped key, archive included.
    assert!(host.set_bot_archived(zeron_proto::SETTINGS_BOT_ID, true).unwrap());
    assert!(
        host.bot(zeron_proto::SETTINGS_BOT_ID)
            .unwrap()
            .unwrap()
            .is_archived()
    );
    assert!(host.set_bot_archived(zeron_proto::SETTINGS_BOT_ID, false).unwrap());
    assert!(
        !host.bot(zeron_proto::SETTINGS_BOT_ID)
            .unwrap()
            .unwrap()
            .is_archived()
    );
    // An ordinary bot still syncs both ways, unchanged.
    assert_eq!(viewer.bot("ada").unwrap(), Some(ada));

    // A later write to the viewer's own Settings cannot touch the host's row.
    let mut changed = viewer_settings.clone();
    changed.home = Some("/viewer/moved".into());
    changed.updated_at = Some(ts(9_000));
    viewer.upsert_bot(&changed).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    let host_row = host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap().expect("host settings");
    assert_eq!(host_row.home.as_deref(), Some("/host/bots/settings"));
    assert_eq!(host_row.device_id, "host");
    let viewer_row = viewer.bot(zeron_proto::SETTINGS_BOT_ID).unwrap().expect("viewer settings");
    assert_eq!(viewer_row.home.as_deref(), Some("/viewer/moved"));
}

/// Issue #832: a viewer switching back to local mode keeps only this
/// device's execution rows (and authority-less presentation rows), forgets
/// the host's sync cursor, and is idempotent.
#[test]
fn drop_foreign_rows_keeps_only_this_devices_rows() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_device(&device("host", "Studio")).unwrap();
    host.upsert_bot(&ordinary_bot("ada", "host")).unwrap();
    host.upsert_chat(&chat("host-chat", "host")).unwrap();
    viewer.upsert_device(&device("viewer", "Air")).unwrap();
    viewer.upsert_bot(&ordinary_bot("air", "viewer")).unwrap();
    viewer.write(
        KIND_PREFERENCES,
        "sidebar",
        OpKind::Upsert,
        fields([("botOrder", json!(["ada", "air"]))]),
    );
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_bots().unwrap().len(), 2, "both bots synced");
    // The cursor the viewer syncs against the host's room.
    viewer.server_seq = 42;
    viewer.server_instance = Some("host-instance".into());

    let generation = viewer.generation();
    // The host's device row, bot and chat go; this device's rows and the
    // presentation row stay.
    assert_eq!(viewer.drop_foreign_rows(), 3);
    assert_eq!(viewer.generation(), generation + 1);
    assert_eq!(viewer.cursor(), 0, "the host's cursor is forgotten");
    assert_eq!(viewer.server_instance(), None);
    let bots = viewer.read_bots().unwrap();
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0].id, "air");
    assert_eq!(viewer.read_devices().unwrap().len(), 1);
    assert_eq!(viewer.read_devices().unwrap()[0].id, "viewer");
    assert!(viewer.chat("host-chat").unwrap().is_none());
    assert!(viewer.row_exists(KIND_PREFERENCES, "sidebar"));

    assert_eq!(viewer.drop_foreign_rows(), 0, "idempotent");
    assert_eq!(viewer.generation(), generation + 1);
}

/// Issue #832 review: a queued upsert for a foreign row (e.g. a re-seed batch
/// built while the host's rows were still in the snapshot) must not resurrect
/// the row through the pending overlay once the row itself is dropped, while
/// this device's own queued writes survive.
#[test]
fn drop_foreign_rows_strips_pending_ops_for_dropped_rows() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    let ada = ordinary_bot("ada", "host");
    host.upsert_bot(&ada).unwrap();
    viewer.upsert_bot(&ordinary_bot("air", "viewer")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.bot("ada").unwrap(), Some(ada));

    // The viewer's own unsent write, plus two foreign upserts queued as a
    // re-seed would: one for the synced row, one naming a foreign device
    // for a row this snapshot never held.
    let mut renamed = ordinary_bot("air", "viewer");
    renamed.name = "Air Renamed".into();
    viewer.upsert_bot(&renamed).unwrap();
    let ada_op = viewer
        .authoritative
        .get(KIND_BOTS)
        .and_then(|rows| rows.get("ada"))
        .map(|row| RowOp {
            kind: KIND_BOTS.into(),
            id: "ada".into(),
            op: OpKind::Upsert,
            set: Some(row.fields.clone()),
            hlc: hlc(9_000),
            clocks: None,
        })
        .expect("ada row");
    let ghost_op = RowOp {
        kind: KIND_BOTS.into(),
        id: "ghost".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("ghost")),
            ("deviceId", json!("host")),
        ])),
        hlc: hlc(9_001),
        clocks: None,
    };
    viewer.pending.push(PendingBatch {
        batch: "reseed".into(),
        ops: vec![ada_op, ghost_op],
        in_flight: false,
    });
    let queued = viewer.pending_ops_len();

    assert_eq!(viewer.drop_foreign_rows(), 1);
    assert_eq!(
        viewer.pending_ops_len(),
        queued - 2,
        "only this device's queued write remains"
    );
    assert!(viewer.bot("ada").unwrap().is_none(), "no resurrection");
    assert_eq!(viewer.bot("air").unwrap().unwrap().name, "Air Renamed");
}

/// A doc that does not know its own device cannot tell its rows from a
/// foreigner's: it drops nothing rather than every attributed row.
#[test]
fn drop_foreign_rows_without_a_device_id_drops_nothing() {
    let mut doc = RegistryDoc::new("");
    doc.upsert_bot(&ordinary_bot("ada", "host")).unwrap();
    assert_eq!(doc.drop_foreign_rows(), 0);
    assert!(doc.bot("ada").unwrap().is_some());
}

fn write_plain_settings_row(doc: &mut RegistryDoc, bot: &zeron_proto::Bot) {
    let row_fields = fields([
        ("id", serde_json::json!(bot.id)),
        ("name", serde_json::json!(bot.name)),
        ("deviceId", serde_json::json!(bot.device_id)),
        ("home", serde_json::json!(bot.home)),
        ("backend", serde_json::to_value(&bot.backend).unwrap()),
        ("conversationChatId", serde_json::json!(bot.conversation_chat_id)),
        ("createdAt", serde_json::json!(bot.created_at.timestamp_millis())),
    ]);
    doc.write(
        KIND_BOTS,
        zeron_proto::SETTINGS_BOT_ID,
        OpKind::Upsert,
        row_fields,
    );
}

/// A registry written before the Settings row was scoped stores it under the
/// plain id. A boot moves this device's own row (keeping the id tools gate on).
#[test]
fn a_legacy_plain_settings_row_migrates_to_its_own_device_only() {
    let mut host = RegistryDoc::new("host");
    let legacy = settings_bot_of("host", "/host/bots/settings", "chat-host");
    write_plain_settings_row(&mut host, &legacy);
    assert_eq!(host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), Some(legacy.clone()));
    assert!(host.migrate_local_settings_row().unwrap());
    assert_eq!(host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), Some(legacy));
    assert!(!host.row_exists(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID));
    assert!(!host.migrate_local_settings_row().unwrap(), "idempotent");

    let mut viewer = RegistryDoc::new("viewer");
    let own = settings_bot_of("viewer", "/viewer/bots/settings", "chat-viewer");
    write_plain_settings_row(&mut viewer, &own);
    assert!(viewer.migrate_local_settings_row().unwrap());
    assert_eq!(viewer.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), Some(own));
    assert!(!viewer.row_exists(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID));
}

/// A scoped row and a legacy plain row of the same device coexisting: the
/// scoped row wins and the plain leftover is cleaned up.
#[test]
fn a_legacy_plain_row_beside_its_scoped_row_is_cleaned_up() {
    let mut host = RegistryDoc::new("host");
    let legacy = settings_bot_of("host", "/host/bots/settings-old", "chat-old");
    write_plain_settings_row(&mut host, &legacy);
    let scoped = settings_bot_of("host", "/host/bots/settings", "chat-host");
    host.upsert_bot(&scoped).unwrap();
    assert!(host.migrate_local_settings_row().unwrap());
    assert_eq!(host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), Some(scoped));
    assert!(!host.row_exists(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID));
    assert!(!host.migrate_local_settings_row().unwrap());
}

/// A host with no scoped row and no own legacy row — only another device's
/// plain Settings row — reads no Settings at all, and migration leaves it
/// alone (issue #617).
#[test]
fn a_host_with_only_a_foreign_plain_settings_row_reads_none() {
    let mut host = RegistryDoc::new("host");
    let foreign = settings_bot_of("macbook", "/macbook/bots/settings", "chat-macbook");
    write_plain_settings_row(&mut host, &foreign);
    assert_eq!(host.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), None);
    assert!(!host.migrate_local_settings_row().unwrap());
    assert!(
        !host
            .read_bots()
            .unwrap()
            .iter()
            .any(|bot| bot.id == zeron_proto::SETTINGS_BOT_ID),
        "a foreign plain Settings row never leaks into read_bots"
    );
    // The plain row is still in the document for its owner to migrate.
    assert!(host.row_exists(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID));
}

/// Issue #699: a retired background inbox row (`bot-inbox-*` or a stored
/// `botChatKind = "background"`) is reclassified as an ordinary user-facing
/// chat on open, preserving its id, title, transcript row and archived state.
/// Idempotent.
#[test]
fn retired_background_chats_become_ordinary_user_facing_chats() {
    let mut doc = RegistryDoc::new("host");
    let mut row = |id: &str, kind: Option<&str>, archived: bool| {
        let mut set = fields([
            ("id", json!(id)),
            ("deviceId", json!("host")),
            ("title", json!("Background")),
            ("archived", json!(archived)),
            ("createdAt", json!(1_000)),
            ("botId", json!("ada")),
        ]);
        if let Some(kind) = kind {
            set.insert("botChatKind".into(), json!(kind));
        }
        doc.write(KIND_CHATS, id, OpKind::Upsert, set);
    };
    row("bot-inbox-ada", Some("background"), false);
    row("bot-inbox-ada-archived", None, true);
    row("bot-inbox-other", Some("thread"), false);
    row("ada-chat", Some("chat"), false);

    assert_eq!(doc.migrate_retired_bot_background_chats(), 2);
    assert_eq!(
        doc.chat("bot-inbox-ada").unwrap().unwrap().bot_chat_kind,
        Some(zeron_proto::BotChatKind::Chat)
    );
    let archived = doc.chat("bot-inbox-ada-archived").unwrap().unwrap();
    assert_eq!(archived.bot_chat_kind, Some(zeron_proto::BotChatKind::Chat));
    assert!(archived.archived, "the archived state is preserved");
    assert_eq!(archived.title.as_deref(), Some("Background"));
    assert_eq!(
        doc.chat("bot-inbox-other").unwrap().unwrap().bot_chat_kind,
        Some(zeron_proto::BotChatKind::Thread),
        "a thread is not a background inbox"
    );
    assert_eq!(
        doc.migrate_retired_bot_background_chats(),
        0,
        "idempotent once reclassified"
    );
}

/// Stand-in for the server: applies every pushable batch from `docs` to a row
/// table with the SAME merge fn, acks, and broadcasts merged rows to all.
fn server_round(
    server: &mut HashMap<(String, String), RegistryRow>,
    seq: &mut u64,
    docs: &mut [&mut RegistryDoc],
) {
    // Collect each doc's pushable batches first (server applies in order).
    let mut acks: Vec<(usize, String, u64)> = Vec::new();
    let mut touched_all: Vec<RegistryRow> = Vec::new();
    let mut batches: Vec<(usize, PendingBatch)> = Vec::new();
    for (i, doc) in docs.iter_mut().enumerate() {
        for batch in doc.take_pushable() {
            batches.push((i, batch));
        }
    }
    for (i, batch) in batches {
        *seq += 1;
        let mut touched: Vec<RegistryRow> = Vec::new();
        let mut applied = 0u64;
        for op in &batch.ops {
            let key = (op.kind.clone(), op.id.clone());
            let (next, changed) = apply_op(server.get(&key), op);
            if let Some(mut next) = next
                && changed
            {
                applied += 1;
                next.seq = *seq;
                server.insert(key, next.clone());
                touched.retain(|r| !(r.kind == next.kind && r.id == next.id));
                touched.push(next);
            }
        }
        acks.push((i, batch.batch, applied));
        touched_all.extend(touched);
    }
    for doc in docs.iter_mut() {
        let _ = doc.apply_rows(*seq, touched_all.clone());
    }
    for (i, batch, applied) in acks {
        docs[i].ack_batch(&batch, *seq, applied);
    }
}

#[test]
fn rows_round_trip_and_upsert_refreshes() {
    let mut doc = RegistryDoc::new("dev-a");
    let mut device = device("dev-a", "laptop");
    device.capabilities = vec![zeron_proto::capabilities::MESSAGE_QUEUE_V1.into()];
    doc.upsert_device(&device).unwrap();
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    doc.upsert_session(&session("chat-1", "dev-a", SessionStatus::Working))
        .unwrap();

    let state = doc.read_all().unwrap();
    assert_eq!(state.devices, vec![device]);
    assert_eq!(state.chats, vec![chat("chat-1", "dev-a")]);
    assert_eq!(
        state.sessions,
        vec![session("chat-1", "dev-a", SessionStatus::Working)]
    );

    let mut updated = chat("chat-1", "dev-a");
    updated.title = None;
    updated.last_message_preview = Some("hello".into());
    updated.last_message_at = Some(ts(9_000));
    doc.upsert_chat(&updated).unwrap();
    let chats = doc.read_chats().unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].title, None);
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("hello"));
}

#[test]
fn own_push_ack_never_advances_the_cursor() {
    // Field incident: on the HTTPS transport, push ran before pull in one
    // cycle — the ack jumped the cursor to OUR batch's seq, and the pull
    // then fetched "since" that jumped cursor, permanently skipping every
    // batch other devices wrote in between (new sessions never appeared in
    // a laptop's sidebar while updates to known rows kept flowing).
    let mut ws = RegistryDoc::new("dev-a");
    ws.apply_state(10, true, 0, Vec::new());
    assert_eq!(ws.cursor(), 10);
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let batch = ws.take_pushable().pop().expect("pending batch");
    // The server assigns our batch seq 15 — batches 11..=14 belong to peers
    // and have not reached us yet.
    assert!(ws.ack_batch(&batch.batch, 15, batch.ops.len() as u64));
    assert_eq!(
        ws.cursor(),
        10,
        "the next pull must still fetch the peers' batches 11..=14"
    );
    assert_eq!(ws.pending_len(), 0, "the ack still retires the batch");
}

#[test]
fn broadcast_seq_gap_applies_rows_but_holds_the_cursor() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.apply_state(10, true, 0, Vec::new());
    let row = |id: &str, seq: u64| RegistryRow {
        kind: "chats".into(),
        id: id.into(),
        seq,
        deleted: false,
        del_hlc: None,
        fields: [
            ("id".to_owned(), json!(id)),
            ("deviceId".to_owned(), json!("dev-b")),
            ("createdAt".to_owned(), json!(1_000)),
        ]
        .into_iter()
        .collect(),
        clocks: Default::default(),
    };
    // Contiguous broadcast advances.
    assert!(ws.apply_rows(11, vec![row("chat-a", 11)]));
    assert_eq!(ws.cursor(), 11);
    // A GAPPED broadcast (12..=14 were missed) applies its rows but must
    // not advance — the caller resyncs and the reconnect hello backfills.
    assert!(!ws.apply_rows(15, vec![row("chat-b", 15)]));
    assert_eq!(ws.cursor(), 11, "cursor holds across the gap");
    assert_eq!(ws.read_chats().unwrap().len(), 2, "fresh rows still apply");
    // Idempotent replay of an already-seen batch is not a gap.
    assert!(ws.apply_rows(11, vec![row("chat-a", 11)]));
}

#[test]
fn pre_epoch_snapshots_resync_in_full_once() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.apply_state(42, true, 0, Vec::new());
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let bytes = ws.to_bytes().unwrap();

    // A current-epoch snapshot keeps its cursor.
    let restored = RegistryDoc::from_bytes(&bytes, "dev-a").unwrap();
    assert_eq!(restored.cursor(), 42);
    assert_eq!(restored.read_chats().unwrap().len(), 1);

    // A snapshot from BEFORE the cursor-integrity fixes (no epoch field)
    // may hide a jumped cursor: it zeroes on load so the next hello/pull is
    // a full state, healing any invisible-row window. Rows are kept.
    let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v.as_object_mut().unwrap().remove("resyncEpoch");
    let old = serde_json::to_vec(&v).unwrap();
    let healed = RegistryDoc::from_bytes(&old, "dev-a").unwrap();
    assert_eq!(
        healed.cursor(),
        0,
        "pre-epoch snapshot forces a full resync"
    );
    assert_eq!(
        healed.read_chats().unwrap().len(),
        1,
        "rows survive the reset"
    );
}

#[test]
fn future_harness_chat_rows_stay_visible_without_their_config() {
    // Field incident: a pre-v0.2.10 client received rows whose
    // config.harness said "opencode" — a variant it didn't have — and
    // dropped the WHOLE row ("skipping malformed registry row"), so new
    // sessions silently never appeared in that device's sidebar. Unknown
    // config values must cost the config, not the row.
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let fields: std::collections::BTreeMap<String, serde_json::Value> = [
        ("id".to_owned(), json!("chat-2")),
        ("deviceId".to_owned(), json!("dev-b")),
        ("createdAt".to_owned(), json!(1_000)),
        (
            "config".to_owned(),
            json!({
                "harness": "harness-from-the-future",
                "model": "novel/model",
                "sandbox": "workspace-write",
            }),
        ),
    ]
    .into_iter()
    .collect();
    let _ = ws.apply_rows(
        7,
        vec![RegistryRow {
            kind: "chats".into(),
            id: "chat-2".into(),
            seq: 7,
            deleted: false,
            del_hlc: None,
            fields,
            clocks: Default::default(),
        }],
    );

    let chats = ws.read_chats().unwrap();
    assert_eq!(chats.len(), 2, "the future-harness row must not vanish");
    let newcomer = chats.iter().find(|c| c.id == "chat-2").expect("visible");
    assert_eq!(
        newcomer.config, None,
        "unknown config degrades, row survives"
    );
    // The well-formed sibling keeps its config untouched.
    assert!(chats.iter().any(|c| c.id == "chat-1" && c.config.is_some()));
}

#[test]
fn field_mutators_round_trip() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_device(&device("dev-a", "laptop")).unwrap();
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();

    assert!(ws.rename_chat("chat-1", "Renamed").unwrap());
    assert!(ws.set_chat_archived("chat-1", true).unwrap());
    assert!(
        ws.set_chat_last_message("chat-1", "preview text", ts(5_000))
            .unwrap()
    );
    assert!(ws.set_chat_summary("chat-1", Some("Short summary")).unwrap());
    assert!(ws.rename_device("dev-a", "workstation").unwrap());
    assert!(ws.set_device_last_seen("dev-a", ts(6_000)).unwrap());
    assert!(!ws.rename_chat("nope", "x").unwrap());
    assert!(!ws.set_chat_archived("nope", true).unwrap());
    assert!(!ws.set_chat_summary("nope", Some("x")).unwrap());
    assert!(!ws.rename_device("nope", "x").unwrap());

    let chat = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(chat.title.as_deref(), Some("Renamed"));
    assert_eq!(chat.summary.as_deref(), Some("Short summary"));
    assert_eq!(
        chat.title_auto,
        Some(false),
        "a person's name is settled (issue #225)"
    );
    assert!(ws.rename_chat_auto("chat-1", "Ada 2").unwrap());
    let chat = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(chat.title.as_deref(), Some("Ada 2"));
    assert_eq!(
        chat.title_auto,
        Some(true),
        "the engine's placeholder may be replaced (issue #225)"
    );
    assert!(!ws.rename_chat_auto("nope", "Ada 2").unwrap());
    // The number a bot's chat was made with is its own field, kept through a
    // person's name and through a clear, so a rename to empty puts that same
    // number back (issue #267).
    assert!(ws.set_chat_bot_number("chat-1", 2).unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().bot_chat_number, Some(2));
    assert!(!ws.set_chat_bot_number("nope", 3).unwrap());
    assert!(chat.archived);
    assert_eq!(chat.last_message_preview.as_deref(), Some("preview text"));
    assert_eq!(chat.last_message_at, Some(ts(5_000)));
    // Its own field: a person's rename or a cleared title leaves the summary.
    assert!(ws.rename_chat("chat-1", "Renamed again").unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().summary.as_deref(), Some("Short summary"));
    assert!(ws.set_chat_summary("chat-1", None).unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().summary, None);
    // Cleared back to no name at all: no title and no engine mark, so the row
    // reads as an untitled chat and the auto-titler may name it again (issue
    // #267).
    assert!(ws.clear_chat_title("chat-1").unwrap());
    let chat = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(chat.title, None, "no name, not a name of nothing");
    assert_eq!(chat.title_auto, None);
    assert_eq!(
        chat.bot_chat_number,
        Some(2),
        "a clear leaves the number it was made with"
    );
    assert!(!ws.clear_chat_title("nope").unwrap());
    let dev = &ws.read_devices().unwrap()[0];
    assert_eq!(dev.cursor_sdk_version.as_deref(), Some("1.0.31"));
    assert_eq!(dev.name, "workstation");
    assert_eq!(dev.last_seen_at, Some(ts(6_000)));
}

/// Host stamps repeat on every turn; one that says nothing new pushes
/// nothing (each push is a stored row in the room and a broadcast).
#[test]
fn repeated_host_stamps_push_only_what_changed() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    ws.take_pushable();
    let pushed = |ws: &mut RegistryDoc| -> Vec<Vec<String>> {
        ws.take_pushable()
            .into_iter()
            .flat_map(|b| b.ops)
            .map(|op| op.set.unwrap_or_default().into_keys().collect())
            .collect()
    };
    let context = |branch: &str, at: i64| zeron_proto::ConversationSourceContext {
        checkout_id: "co-1".into(),
        repo_root: "/repo".into(),
        cwd: "/repo".into(),
        branch: branch.into(),
        head_sha: None,
        observed_at: ts(at),
    };

    assert!(
        ws.set_chat_harness_session("chat-1", "hs-1", "/repo", Some("claude"))
            .unwrap()
    );
    assert_eq!(pushed(&mut ws).len(), 1);
    assert!(
        ws.set_chat_harness_session("chat-1", "hs-1", "/repo", Some("claude"))
            .unwrap()
    );
    assert!(pushed(&mut ws).is_empty(), "the same session again");
    ws.set_chat_harness_session("chat-1", "hs-2", "/repo", Some("claude"))
        .unwrap();
    assert_eq!(pushed(&mut ws), vec![vec!["harnessSessionId".to_string()]]);

    ws.set_chat_source_context("chat-1", &context("main", 1_000))
        .unwrap();
    assert_eq!(pushed(&mut ws).len(), 1);
    ws.set_chat_source_context("chat-1", &context("main", 9_000))
        .unwrap();
    assert!(
        pushed(&mut ws).is_empty(),
        "only the observation time moved"
    );
    ws.set_chat_source_context("chat-1", &context("feature", 9_000))
        .unwrap();
    assert_eq!(
        pushed(&mut ws),
        vec![vec!["branch".to_string(), "sourceContext".to_string()]]
    );

    ws.set_chat_branch("chat-1", "feature").unwrap();
    ws.set_chat_checkout("chat-1", "co-1").unwrap();
    ws.set_chat_room_gen("chat-1", 2).unwrap();
    assert_eq!(pushed(&mut ws), vec![vec!["roomGen".to_string()]]);
    ws.set_chat_room_gen("chat-1", 2).unwrap();
    ws.set_chat_cwd("chat-1", "/tmp").unwrap();
    assert_eq!(pushed(&mut ws), vec![vec!["cwd".to_string()]]);

    // A missing field reads as null: clearing it again is no write either.
    ws.set_chat_harness_session("chat-1", "hs-2", "/repo", None)
        .unwrap();
    assert_eq!(
        pushed(&mut ws),
        vec![vec!["harnessSessionHarness".to_string()]]
    );
    ws.set_chat_harness_session("chat-1", "hs-2", "/repo", None)
        .unwrap();
    assert!(pushed(&mut ws).is_empty());
    let row = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(row.harness_session_id.as_deref(), Some("hs-2"));
    assert_eq!(row.branch.as_deref(), Some("feature"));
}

#[test]
fn delete_chat_tombstones_row_and_session() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    ws.upsert_session(&session("chat-1", "dev-a", SessionStatus::Idle))
        .unwrap();
    assert!(ws.delete_chat("chat-1").unwrap());
    assert!(ws.read_chats().unwrap().is_empty());
    assert!(ws.read_sessions().unwrap().is_empty());
    assert!(!ws.delete_chat("chat-1").unwrap());
}

#[test]
fn a_space_icon_is_set_whole_survives_upserts_and_clears() {
    use zeron_proto::SpaceIcon;
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_space(&space("sp-1", "dev-a", "/home/u/project"))
        .unwrap();
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, None);

    let emoji = SpaceIcon {
        emoji: Some("🚀".into()),
        image: None,
        hue: Some("violet".into()),
    };
    assert!(ws.set_space_icon("sp-1", Some(&emoji)).unwrap());
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, Some(emoji));

    // Another kind replaces it whole: no emoji left beside the image.
    let image = SpaceIcon {
        emoji: None,
        image: Some("https://edge.test/auth/avatars/ab".into()),
        hue: None,
    };
    assert!(ws.set_space_icon("sp-1", Some(&image)).unwrap());
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, Some(image.clone()));

    // An upsert of the row without one (a re-seed, a create) leaves it.
    ws.upsert_space(&space("sp-1", "dev-a", "/home/u/project"))
        .unwrap();
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, Some(image));

    assert!(ws.set_space_icon("sp-1", None).unwrap());
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, None);
    assert!(!ws.set_space_icon("nope", None).unwrap());
}

#[test]
fn a_malformed_space_icon_is_no_icon_not_a_lost_row() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_space(&space("sp-1", "dev-a", "/home/u/project"))
        .unwrap();
    // (As a newer or broken writer might leave it.)
    ws.write(
        KIND_SPACES,
        "sp-1",
        OpKind::Update,
        fields([("icon", json!("🚀"))]),
    );
    let row = ws.space("sp-1").unwrap().expect("the row stays");
    assert_eq!(row.icon, None);
    ws.write(
        KIND_SPACES,
        "sp-1",
        OpKind::Update,
        fields([("icon", json!({ "image": "file:///etc/passwd" }))]),
    );
    assert_eq!(ws.space("sp-1").unwrap().unwrap().icon, None);
}

#[test]
fn spaces_round_trip_and_mutate() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_space(&space("sp-1", "dev-a", "/home/u/project"))
        .unwrap();
    let row = ws.space("sp-1").unwrap().expect("row exists");
    assert_eq!(row.display_name(), "project");
    assert!(!row.git_detected);

    assert!(ws.rename_space("sp-1", Some("My Project")).unwrap());
    assert_eq!(
        ws.space("sp-1").unwrap().unwrap().display_name(),
        "My Project"
    );
    assert!(ws.rename_space("sp-1", None).unwrap());
    assert_eq!(ws.space("sp-1").unwrap().unwrap().display_name(), "project");

    assert!(
        ws.set_space_git(
            "sp-1",
            true,
            Some("checkout-abc"),
            Some("github.com/owner/project"),
            Some("acme/app"),
            ts(4_000),
        )
        .unwrap()
    );
    let row = ws.space("sp-1").unwrap().unwrap();
    assert!(row.git_detected);
    assert_eq!(row.checkout_id.as_deref(), Some("checkout-abc"));
    assert_eq!(
        row.repository_id.as_deref(),
        Some("github.com/owner/project")
    );
    assert_eq!(row.git_checked_at, Some(ts(4_000)));

    assert!(!ws.rename_space("nope", Some("x")).unwrap());
    assert!(
        !ws.set_space_git("nope", true, None, None, None, ts(1))
            .unwrap()
    );
}

fn subbot(id: &str, name: &str, scope: zeron_proto::SubbotScope) -> zeron_proto::Subbot {
    zeron_proto::Subbot {
        id: id.into(),
        name: name.into(),
        description: None,
        scope,
        owner_bot_id: None,
        device_id: "dev-a".into(),
        home: None,
        model: zeron_proto::SubbotModel::default(),
        memory: zeron_proto::SubbotMemory::Inherit,
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        read_only: false,
        done_at: None,
        created_at: ts(1_000),
        updated_at: None,
    }
}

#[test]
fn subbots_round_trip_through_every_mutator() {
    // (Issue #239, ADR 0046: a subbot is a row of its own — id, name, owner,
    // what it runs, how far it may reach — and its retirement is a stamp, not
    // a delete, so its memory and history stay readable.)
    let device = "dev-a";
    let mut ws = RegistryDoc::new(device);
    let mut row = subbot("ada-reviewer", "reviewer", zeron_proto::SubbotScope::Own);
    row.owner_bot_id = Some("ada".into());
    row.read_only = true;
    ws.upsert_subbot(&row).unwrap();

    let read = ws.subbot("ada-reviewer").unwrap().expect("the row");
    assert_eq!(read.name, "reviewer");
    assert!(read.description.is_none(), "nobody described it yet");
    assert_eq!(read.scope, zeron_proto::SubbotScope::Own);
    assert_eq!(read.owner_bot_id.as_deref(), Some("ada"));
    assert_eq!(read.device_id, device);
    assert!(read.model.inherit_parent);
    assert!(read.read_only);
    assert_eq!(read.memory, zeron_proto::SubbotMemory::Inherit);
    assert!(read.done_at.is_none());
    assert_eq!(ws.read_subbots().unwrap().len(), 1);

    assert!(ws.rename_subbot("ada-reviewer", "auditor").unwrap());
    // What it is for (issue #452): the line a parent bot reads beside the name,
    // written alone and taken away again without touching the rest.
    assert!(
        ws.set_subbot_description("ada-reviewer", Some("Reviews a diff, never the author."))
            .unwrap()
    );
    assert_eq!(
        ws.subbot("ada-reviewer").unwrap().expect("the row").description.as_deref(),
        Some("Reviews a diff, never the author.")
    );
    assert!(
        ws.set_subbot_description("ada-reviewer", None).unwrap(),
        "a described row can be undescribed"
    );
    assert!(ws.subbot("ada-reviewer").unwrap().expect("the row").description.is_none());
    assert!(
        ws.set_subbot_model(
            "ada-reviewer",
            &zeron_proto::SubbotModel {
                inherit_parent: false,
                binding: Some(zeron_proto::BotBinding {
                    harness: zeron_proto::HarnessId::Mock,
                    model: Some("mock-narrow".into()),
                    reasoning: None,
                }),
            },
        )
        .unwrap()
    );
    assert!(
        ws.set_subbot_skills("ada-reviewer", &["review".to_string()])
            .unwrap()
    );
    assert!(
        ws.set_subbot_mcp_servers("ada-reviewer", &["github".to_string()])
            .unwrap()
    );
    assert!(
        ws.set_subbot_memory("ada-reviewer", zeron_proto::SubbotMemory::Own)
            .unwrap()
    );
    assert!(ws.set_subbot_read_only("ada-reviewer", false).unwrap());
    assert!(
        ws.set_subbot_home("ada-reviewer", "/home/u/.zeron/bots/ada-reviewer")
            .unwrap()
    );
    assert!(ws.set_subbot_done("ada-reviewer", true).unwrap());

    let read = ws.subbot("ada-reviewer").unwrap().unwrap();
    assert_eq!(read.name, "auditor");
    assert!(!read.model.inherit_parent);
    assert_eq!(
        read.model.binding.as_ref().and_then(|b| b.model.as_deref()),
        Some("mock-narrow")
    );
    assert_eq!(read.skills, vec!["review".to_string()]);
    assert_eq!(read.mcp_servers, vec!["github".to_string()]);
    assert_eq!(read.memory, zeron_proto::SubbotMemory::Own);
    assert!(!read.read_only);
    assert_eq!(
        read.home.as_deref(),
        Some("/home/u/.zeron/bots/ada-reviewer")
    );
    assert!(read.is_done());
    assert!(!read.is_worker(), "the bot's own subbot is not its worker");

    // A done subbot is still a row: reading it is how its memory and history
    // stay reachable, and bringing it back clears the stamp.
    assert!(ws.set_subbot_done("ada-reviewer", false).unwrap());
    assert!(!ws.subbot("ada-reviewer").unwrap().unwrap().is_done());

    // Every mutator refuses an unknown id rather than planting a partial row.
    assert!(!ws.rename_subbot("nope", "x").unwrap());
    assert!(!ws.set_subbot_done("nope", true).unwrap());
    assert!(ws.subbot("nope").unwrap().is_none());
}

/// Issue #639: a stored legacy `worker` row's model moves onto its bot's
/// `threads` setting, and the row is tombstoned. Its old read-only flag is
/// dropped because bot-level read-only was removed. A bot row that already
/// carries a newer `threads` field keeps it; a stale `readOnly` in an older
/// peer's row is ignored rather than refusing the row.
#[test]
fn legacy_worker_rows_move_to_bot_threads_once() {
    let mut doc = RegistryDoc::new("dev-a");
    // A bot row written before `threads` existed: no `threads` field.
    let legacy_bot = RowOp {
        kind: KIND_BOTS.into(),
        id: "ada".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("ada")),
            ("name", json!("Ada")),
            ("deviceId", json!("dev-a")),
            ("backend", json!({ "harness": "mock", "model": "mock-1" })),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let newer_bot = RowOp {
        kind: KIND_BOTS.into(),
        id: "bo".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("bo")),
            ("name", json!("Bo")),
            ("deviceId", json!("dev-a")),
            ("backend", json!({ "harness": "mock", "model": "mock-1" })),
            (
                "threads",
                json!({ "model": { "harness": "mock", "model": "mock-narrow" }, "readOnly": true }),
            ),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let _ = doc.apply_rows(
        1,
        vec![applied(None, &legacy_bot), applied(None, &newer_bot)],
    );

    // Legacy rows still carry `readOnly` in their raw fields: the migration
    // drops it (bot-level read-only was removed) and moves only the model.
    for (id, owner, model) in [
        ("ada:worker", "ada", Some("mock-thread")),
        ("bo:worker", "bo", None),
    ] {
        let mut set = fields([
            ("id", json!(id)),
            ("name", json!("worker")),
            ("scope", json!("own")),
            ("ownerBotId", json!(owner)),
            ("deviceId", json!("dev-a")),
            ("model", json!({ "inheritParent": model.is_none(), "binding": model.map(|m| json!({ "harness": "mock", "model": m })) })),
            ("memory", json!("off")),
            ("skills", json!([])),
            ("mcpServers", json!([])),
            ("readOnly", json!(true)),
            ("createdAt", json!(1_000)),
        ]);
        // (An absent binding on the inheriting one: `null` would decode as
        // no binding either, but omit it so the row matches what an old peer
        // wrote.)
        if model.is_none() {
            set.insert("model".into(), json!({ "inheritParent": true }));
        }
        doc.write(KIND_SUBBOTS, id, OpKind::Upsert, set);
    }

    assert_eq!(doc.migrate_worker_subbots(), 2);
    assert_eq!(doc.migrate_worker_subbots(), 0, "idempotent");
    assert!(doc.subbot("ada:worker").unwrap().is_none());
    assert!(doc.subbot("bo:worker").unwrap().is_none());
    assert!(doc.read_subbots().unwrap().is_empty());

    let ada = doc.bot("ada").unwrap().expect("Ada");
    assert_eq!(
        ada.threads.model.as_ref().and_then(|b| b.model.as_deref()),
        Some("mock-thread")
    );
    assert_eq!(
        ada.threads,
        zeron_proto::BotThreads {
            model: Some(zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: Some("mock-thread".into()),
                reasoning: None,
            }),
        },
        "the worker's read-only flag is not migrated"
    );

    // Bo already had a newer threads setting: the row is removed but the
    // setting it carries is not overwritten, and the stale `readOnly` in the
    // stored row is ignored on load.
    let bo = doc.bot("bo").unwrap().expect("Bo");
    assert_eq!(
        bo.threads.model.as_ref().and_then(|b| b.model.as_deref()),
        Some("mock-narrow")
    );
}

#[test]
fn a_shared_subbot_row_names_no_owner_and_an_old_scope_reads_as_shared() {
    // (ADR 0046: `own` means one bot may use it, `shared` means any. A row
    // written by a peer that spells the scope differently — or not at all —
    // must not silently become somebody's private subbot.)
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_subbot(&subbot(
        "auditor",
        "auditor",
        zeron_proto::SubbotScope::Shared,
    ))
    .unwrap();
    let read = ws.subbot("auditor").unwrap().unwrap();
    assert_eq!(read.scope, zeron_proto::SubbotScope::Shared);
    assert!(read.owner_bot_id.is_none());

    // A peer that spells the scope differently still writes a row this device
    // reads: an unknown spelling is "shared", never "somebody's own".
    let lenient: crate::workspace::RawSubbot = serde_json::from_value(serde_json::json!({
        "id": "legacy",
        "name": "legacy",
        "scope": "team",
        "deviceId": "dev-a",
        "createdAt": 2_000,
    }))
    .expect("an unknown scope is still a row");
    let lenient = zeron_proto::Subbot::from(lenient);
    assert_eq!(lenient.scope, zeron_proto::SubbotScope::Shared);
    assert!(lenient.model.inherit_parent, "and it still inherits");
    assert_eq!(
        lenient.memory,
        zeron_proto::SubbotMemory::Off,
        "a row written before memory was part of the definition keeps none: the narrowest reading"
    );

    // A memory policy this device cannot read is the narrowest one, not the
    // widest: never a silent handover of the parent's knowledge.
    let unknown: crate::workspace::RawSubbot = serde_json::from_value(serde_json::json!({
        "id": "future",
        "name": "future",
        "scope": "shared",
        "deviceId": "dev-a",
        "memory": "distilled",
        "createdAt": 2_001,
    }))
    .unwrap();
    let unknown = zeron_proto::Subbot::from(unknown);
    assert_eq!(unknown.memory, zeron_proto::SubbotMemory::Off);
}

#[test]
fn a_chat_names_the_subbot_it_runs_as() {
    // (ADR 0046: the row is what a thread placed on another device resolves its
    // actor from, so the field has to survive the write and the read.)
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    assert!(ws.chat("chat-1").unwrap().unwrap().subbot_id.is_none());

    assert!(ws.set_chat_subbot("chat-1", Some("ada-reviewer")).unwrap());
    assert_eq!(
        ws.chat("chat-1").unwrap().unwrap().subbot_id.as_deref(),
        Some("ada-reviewer")
    );
    assert!(ws.set_chat_subbot("chat-1", None).unwrap());
    assert!(ws.chat("chat-1").unwrap().unwrap().subbot_id.is_none());
    assert!(!ws.set_chat_subbot("nope", Some("ada-reviewer")).unwrap());
}

#[test]
fn chat_seen_is_monotonic() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    assert!(ws.set_chat_seen("chat-1", ts(5_000)).unwrap());
    assert_eq!(
        ws.chat("chat-1").unwrap().unwrap().last_seen_at,
        Some(ts(5_000))
    );
    // Older stamps are ignored without a write.
    let before = ws.pending_len();
    assert!(ws.set_chat_seen("chat-1", ts(4_000)).unwrap());
    assert_eq!(ws.pending_len(), before);
    assert_eq!(
        ws.chat("chat-1").unwrap().unwrap().last_seen_at,
        Some(ts(5_000))
    );
    assert!(!ws.set_chat_seen("nope", ts(1)).unwrap());
}

#[test]
fn a_chats_unread_count_is_the_hosts_and_reading_it_clears_it() {
    // (Issue #161: the count rides the chat row, so every device's sidebar
    // says how many messages wait; the mark that says they were read clears
    // it in the same write, so no device keeps a stale numeral.)
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().unread_count, 0);
    assert!(ws.set_chat_unread("chat-1", 3).unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().unread_count, 3);
    // The same count again is no write at all.
    let before = ws.pending_len();
    assert!(!ws.set_chat_unread("chat-1", 3).unwrap());
    assert_eq!(ws.pending_len(), before);
    // Seen: the count goes with the stamp.
    assert!(ws.set_chat_seen("chat-1", ts(5_000)).unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().unread_count, 0);
    assert!(!ws.set_chat_unread("nope", 1).unwrap());
}

#[test]
fn a_manual_unread_boundary_rides_the_chat_row_and_seen_clears_it() {
    // (Issue #709: Mark unread on a message records which entry the unread
    // section starts at, beside its count; seeing the chat clears both even
    // when `lastSeenAt` itself is already ahead.)
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    assert!(ws.set_chat_seen("chat-1", ts(5_000)).unwrap());
    assert!(ws.set_chat_unread_from("chat-1", Some("m2"), 2).unwrap());
    let marked = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(marked.unread_count, 2);
    assert_eq!(marked.unread_from.as_deref(), Some("m2"));
    // The same marker and count again is no write.
    let before = ws.pending_len();
    assert!(!ws.set_chat_unread_from("chat-1", Some("m2"), 2).unwrap());
    assert_eq!(ws.pending_len(), before);
    // Seen clears it even with a stamp older than the stored one.
    assert!(ws.set_chat_seen("chat-1", ts(4_000)).unwrap());
    let read = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(read.unread_count, 0);
    assert!(read.unread_from.is_none());
    assert_eq!(read.last_seen_at, Some(ts(5_000)));
    assert!(!ws.set_chat_unread_from("nope", Some("m2"), 1).unwrap());
}

#[test]
fn two_docs_converge_through_a_server() {
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    a.upsert_device(&device("dev-a", "laptop")).unwrap();
    a.upsert_chat(&chat("chat-a", "dev-a")).unwrap();
    a.upsert_session(&session("chat-a", "dev-a", SessionStatus::Working))
        .unwrap();
    b.upsert_device(&device("dev-b", "vps")).unwrap();
    b.upsert_chat(&chat("chat-b", "dev-b")).unwrap();

    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);

    let sa = a.read_all().unwrap();
    let sb = b.read_all().unwrap();
    assert_eq!(sa, sb);
    assert_eq!(
        sa.devices.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        vec!["dev-a", "dev-b"]
    );
    assert_eq!(
        sa.chats.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec!["chat-a", "chat-b"]
    );
    assert_eq!(sa.sessions.len(), 1);
    assert_eq!(a.pending_len(), 0);
    assert_eq!(b.pending_len(), 0);

    // Concurrent same-field rename settles identically on both.
    a.rename_chat("chat-a", "from a").unwrap();
    b.rename_chat("chat-a", "from b").unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    let title_a = a.chat("chat-a").unwrap().unwrap().title;
    let title_b = b.chat("chat-a").unwrap().unwrap().title;
    assert_eq!(title_a, title_b);
    assert!(matches!(
        title_a.as_deref(),
        Some("from a") | Some("from b")
    ));
}

/// The command plane outruns the registry channel: the host's
/// claim-on-first-command lands with NEWER clocks than the viewer's earlier
/// `createChat`. The claim writes only the fields it knows, so the viewer's
/// `config`/`title` must still land on merge (a full-row claim's `Null`
/// writes deleted them — the missing-harness-icon clobber).
#[test]
fn late_create_chat_config_survives_a_prior_claim() {
    let mut viewer = RegistryDoc::new("dev-viewer");
    let mut host = RegistryDoc::new("dev-a");

    // Viewer writes the real row first (older clocks)…
    viewer.upsert_chat(&chat("chat-race", "dev-a")).unwrap();
    // …then the host claims the same chat before that row reaches it. (Real
    // claims trail by whole seconds; the sleep keeps the HLCs out of the
    // same-millisecond device-id tiebreak.)
    std::thread::sleep(std::time::Duration::from_millis(2));
    host.claim_chat(
        "chat-race",
        Some("/tmp/repo"),
        Some("space-1"),
        None,
        ts(9_000),
    );

    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut viewer, &mut host]);

    for doc in [&viewer, &host] {
        let merged = doc.chat("chat-race").unwrap().expect("merged row");
        // Claimed fields (newer clocks) stand…
        assert_eq!(merged.device_id, "dev-a");
        assert_eq!(merged.space_id.as_deref(), Some("space-1"));
        // …and the fields the claim never wrote come from the createChat.
        assert_eq!(merged.config, chat("chat-race", "dev-a").config);
        assert_eq!(merged.title.as_deref(), Some("First chat"));
    }
}

#[test]
fn delete_space_cascades_and_converges() {
    let mut a = RegistryDoc::new("dev-a");
    a.upsert_space(&space("sp-1", "dev-a", "/tmp/one")).unwrap();
    a.upsert_space(&space("sp-2", "dev-a", "/tmp/two")).unwrap();
    let mut in_space = chat("chat-1", "dev-a");
    in_space.space_id = Some("sp-1".into());
    let mut other = chat("chat-2", "dev-a");
    other.space_id = Some("sp-2".into());
    a.upsert_chat(&in_space).unwrap();
    a.upsert_chat(&other).unwrap();
    a.upsert_session(&session("chat-1", "dev-a", SessionStatus::Working))
        .unwrap();
    let mut b = RegistryDoc::new("dev-b");
    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(a.read_all().unwrap(), b.read_all().unwrap());

    let deleted = a.delete_space("sp-1").unwrap();
    assert!(deleted.existed);
    assert_eq!(deleted.chat_ids, vec!["chat-1".to_string()]);
    // Overlay hides the cascade locally before the server even sees it.
    assert_eq!(a.read_spaces().unwrap().len(), 1);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);

    for ws in [&a, &b] {
        let state = ws.read_all().unwrap();
        assert_eq!(
            state
                .spaces
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["sp-2"]
        );
        assert_eq!(
            state
                .chats
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["chat-2"]
        );
        assert!(state.sessions.is_empty());
    }
    let again = b.delete_space("sp-1").unwrap();
    assert!(!again.existed);
    assert!(again.chat_ids.is_empty());
}

#[test]
fn persistence_round_trips_rows_pending_and_cursor() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    // Half-sync: authoritative row + one unacked rename.
    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut doc]);
    doc.rename_chat("chat-1", "unacked").unwrap();
    assert_eq!(doc.pending_len(), 1);

    let bytes = doc.to_bytes().unwrap();
    let restored = RegistryDoc::from_bytes(&bytes, "dev-a").unwrap();
    assert_eq!(restored.cursor(), doc.cursor());
    assert_eq!(restored.pending_len(), 1);
    assert_eq!(restored.read_all().unwrap(), doc.read_all().unwrap());
    assert_eq!(
        restored.chat("chat-1").unwrap().unwrap().title.as_deref(),
        Some("unacked")
    );
}

#[test]
fn state_frames_delta_replace_and_reseed() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut doc]);
    assert_eq!(doc.cursor(), seq);

    // Delta: a row someone else pushed.
    let remote = applied(
        None,
        &RowOp {
            kind: "chats".into(),
            id: "chat-9".into(),
            op: OpKind::Upsert,
            set: Some(
                [
                    ("id".to_string(), json!("chat-9")),
                    ("deviceId".to_string(), json!("dev-b")),
                    ("createdAt".to_string(), json!(1)),
                ]
                .into(),
            ),
            hlc: hlc_by(50, "dev-b"),
            clocks: None,
        },
    );
    let outcome = doc.apply_state(seq + 1, false, 0, vec![remote.clone()]);
    assert_eq!(outcome, StateOutcome::Delta);
    assert_eq!(doc.read_chats().unwrap().len(), 2);
    assert_eq!(doc.cursor(), seq + 1);

    // Full replace at a newer seq drops rows the server no longer has…
    // …except it re-seeds rows the server never saw. Here the server returns
    // only chat-9, so chat-1 (authoritative locally) re-seeds.
    let outcome = doc.apply_state(seq + 2, true, 0, vec![remote]);
    assert_eq!(outcome, StateOutcome::Reseeded);
    assert!(doc.pending_len() > 0);
    let seeded = doc
        .chat("chat-1")
        .unwrap()
        .expect("kept via reseed overlay");
    assert_eq!(seeded.device_id, "dev-a");

    // Server behind us (wiped): local rows kept, reseed enqueued.
    let mut fresh = RegistryDoc::new("dev-a");
    fresh.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let mut server2 = HashMap::new();
    let mut seq2 = 0u64;
    server_round(&mut server2, &mut seq2, &mut [&mut fresh]);
    assert_eq!(fresh.pending_len(), 0);
    let outcome = fresh.apply_state(0, true, 0, vec![]);
    assert_eq!(outcome, StateOutcome::Reseeded);
    assert!(fresh.pending_len() > 0);
    assert_eq!(fresh.read_chats().unwrap().len(), 1);
}

#[test]
fn reconnect_replay_is_idempotent() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0u64;
    // Push once, but the ack is "lost": simulate by applying to the server
    // without acking the doc.
    let batches = doc.take_pushable();
    for batch in &batches {
        seq += 1;
        for op in &batch.ops {
            let key = (op.kind.clone(), op.id.clone());
            let (next, changed) = apply_op(server.get(&key), op);
            if let Some(mut next) = next
                && changed
            {
                next.seq = seq;
                server.insert(key, next);
            }
        }
    }
    // Reconnect: batches become pushable again and re-apply as no-ops.
    doc.mark_disconnected();
    let replay = doc.take_pushable();
    assert_eq!(replay.len(), batches.len());
    for batch in &replay {
        for op in &batch.ops {
            let key = (op.kind.clone(), op.id.clone());
            let (_, changed) = apply_op(server.get(&key), op);
            assert!(!changed, "replayed op must be a no-op");
        }
    }
}

fn pin_sessions(doc: &mut RegistryDoc, ids: &[&str]) {
    for id in ids {
        if doc.chat(id).unwrap().is_none() {
            doc.upsert_chat(&chat(id, "desktop")).unwrap();
        }
        doc.change_sidebar_pin(&zeron_proto::SidebarPinChange::Pin {
            session_id: (*id).into(),
            after: None,
            before: None,
        })
        .unwrap();
    }
}

#[test]
fn sidebar_preferences_preserve_unknown_empty_and_ordered_states() {
    let mut doc = RegistryDoc::new("dev-a");
    assert_eq!(doc.sidebar_preferences(), None);
    assert!(!doc.reconcile_sidebar_pins(false).unwrap());
    assert!(doc.reconcile_sidebar_pins(true).unwrap());
    assert!(
        doc.sidebar_preferences()
            .unwrap()
            .pinned_session_ids
            .is_empty()
    );
    pin_sessions(&mut doc, &["chat-b", "chat-a"]);
    assert_eq!(
        doc.sidebar_preferences().unwrap().pinned_session_ids,
        ["chat-b", "chat-a"]
    );
}

#[test]
fn sidebar_bot_order_syncs_between_devices_and_rejects_bad_lists() {
    use zeron_proto::SidebarPinChange;
    let mut desktop = RegistryDoc::new("desktop");
    let mut phone = RegistryDoc::new("phone");
    assert_eq!(desktop.sidebar_preferences(), None);
    for bad in [
        vec!["".to_string()],
        vec!["bad id".to_string()],
        vec!["bot-a".to_string(), "bot-a".to_string()],
    ] {
        assert!(
            desktop
                .change_sidebar_pin(&SidebarPinChange::BotOrder { bot_ids: bad })
                .is_err()
        );
    }
    assert_eq!(desktop.sidebar_preferences(), None, "rejected writes leave no state");

    desktop
        .change_sidebar_pin(&SidebarPinChange::BotOrder {
            bot_ids: vec!["bot-umi".into(), "bot-sora".into()],
        })
        .unwrap();
    assert_eq!(
        desktop.sidebar_preferences().unwrap().bot_order,
        ["bot-umi", "bot-sora"]
    );
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut desktop, &mut phone]);
    assert_eq!(
        phone.sidebar_preferences().unwrap().bot_order,
        ["bot-umi", "bot-sora"]
    );
    phone
        .change_sidebar_pin(&SidebarPinChange::BotOrder {
            bot_ids: vec!["bot-sora".into(), "bot-umi".into()],
        })
        .unwrap();
    server_round(&mut server, &mut seq, &mut [&mut desktop, &mut phone]);
    assert_eq!(
        desktop.sidebar_preferences().unwrap().bot_order,
        ["bot-sora", "bot-umi"]
    );
}

#[test]
fn sidebar_cleanup_waits_for_authority_and_keeps_archived_pins() {
    let mut doc = RegistryDoc::new("desktop");
    pin_sessions(&mut doc, &["live", "archived", "deleted"]);
    let mut archived = chat("archived", "desktop");
    archived.archived = true;
    doc.upsert_chat(&archived).unwrap();
    doc.delete_chat("deleted").unwrap();
    assert!(!doc.reconcile_sidebar_pins(false).unwrap());
    assert_eq!(
        doc.sidebar_preferences().unwrap().pinned_session_ids.len(),
        3
    );
    assert!(doc.reconcile_sidebar_pins(true).unwrap());
    assert_eq!(
        doc.sidebar_preferences().unwrap().pinned_session_ids,
        ["live", "archived"]
    );
    assert!(!doc.reconcile_sidebar_pins(true).unwrap());
}

#[test]
fn sidebar_ignores_old_whole_list_preferences() {
    let mut doc = RegistryDoc::new("desktop");
    doc.upsert_chat(&chat("old", "desktop")).unwrap();
    doc.write(
        KIND_PREFERENCES,
        "sidebar-v1",
        OpKind::Upsert,
        fields([("pinnedSessionIds", json!(["old"]))]),
    );
    assert!(doc.sidebar_preferences().is_none());
    doc.reconcile_sidebar_pins(true).unwrap();
    assert!(
        doc.sidebar_preferences()
            .unwrap()
            .pinned_session_ids
            .is_empty()
    );
    pin_sessions(&mut doc, &["new"]);
    assert_eq!(
        doc.sidebar_preferences().unwrap().pinned_session_ids,
        ["new"]
    );
}

#[test]
fn sidebar_rejects_invalid_or_missing_sessions_before_writing() {
    use zeron_proto::SidebarPinChange;
    let mut doc = RegistryDoc::new("dev-a");
    for id in ["", "invalid id", "missing"] {
        assert!(
            doc.change_sidebar_pin(&SidebarPinChange::Pin {
                session_id: id.into(),
                after: None,
                before: None
            })
            .is_err()
        );
        assert!(doc.sidebar_preferences().is_none());
    }
}

#[test]
fn sidebar_independent_moves_merge_and_only_write_the_moved_pin() {
    use zeron_proto::SidebarPinChange;
    let mut desktop = RegistryDoc::new("desktop");
    let mut phone = RegistryDoc::new("phone");
    let mut server = HashMap::new();
    let mut seq = 0;
    for id in ["a", "b", "c", "d"] {
        desktop.upsert_chat(&chat(id, "desktop")).unwrap();
    }
    pin_sessions(&mut desktop, &["a", "b", "c", "d"]);
    server_round(&mut server, &mut seq, &mut [&mut desktop, &mut phone]);
    desktop
        .change_sidebar_pin(&SidebarPinChange::Move {
            session_id: "d".into(),
            after: None,
            before: Some("a".into()),
        })
        .unwrap();
    phone
        .change_sidebar_pin(&SidebarPinChange::Move {
            session_id: "b".into(),
            after: Some("d".into()),
            before: None,
        })
        .unwrap();
    for doc in [&desktop, &phone] {
        assert_eq!(doc.pending.len(), 1);
        let ops = &doc.pending[0].ops;
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, KIND_SIDEBAR_PINS);
        assert_eq!(
            ops[0].set.as_ref().unwrap().keys().collect::<Vec<_>>(),
            vec!["orderKey"]
        );
    }
    server_round(&mut server, &mut seq, &mut [&mut desktop, &mut phone]);
    assert_eq!(desktop.sidebar_preferences(), phone.sidebar_preferences());
    assert_eq!(
        desktop.sidebar_preferences().unwrap().pinned_session_ids,
        ["d", "a", "c", "b"]
    );
}

#[test]
fn sidebar_unpin_survives_concurrent_move_and_replayed_pin() {
    use zeron_proto::SidebarPinChange;
    for reverse in [false, true] {
        let mut a = RegistryDoc::new("a");
        let mut b = RegistryDoc::new("b");
        let mut server = HashMap::new();
        let mut seq = 0;
        a.upsert_chat(&chat("pin", "a")).unwrap();
        pin_sessions(&mut a, &["pin"]);
        let seed = a.pending.last().unwrap().clone();
        server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        a.change_sidebar_pin(&SidebarPinChange::Unpin {
            session_id: "pin".into(),
        })
        .unwrap();
        b.change_sidebar_pin(&SidebarPinChange::Move {
            session_id: "pin".into(),
            after: None,
            before: None,
        })
        .unwrap();
        if reverse {
            server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
        } else {
            server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        }
        b.enqueue_ops(seed.ops);
        server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        assert_eq!(a.sidebar_preferences(), b.sidebar_preferences());
        assert!(
            a.sidebar_preferences()
                .unwrap()
                .pinned_session_ids
                .is_empty()
        );
    }
}

#[test]
fn sidebar_concurrent_additions_keep_overflow_and_allow_removal_and_moves() {
    use zeron_proto::SidebarPinChange;
    let mut a = RegistryDoc::new("a");
    let mut b = RegistryDoc::new("b");
    let mut server = HashMap::new();
    let mut seq = 0;
    let ids: Vec<_> = (0..199).map(|i| format!("pin-{i}")).collect();
    for id in ids
        .iter()
        .map(String::as_str)
        .chain(["extra-a", "extra-b", "extra-c"])
    {
        a.upsert_chat(&chat(id, "a")).unwrap();
    }
    pin_sessions(&mut a, &ids.iter().map(String::as_str).collect::<Vec<_>>());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for (doc, id) in [(&mut a, "extra-a"), (&mut b, "extra-b")] {
        doc.change_sidebar_pin(&SidebarPinChange::Pin {
            session_id: id.into(),
            after: None,
            before: None,
        })
        .unwrap();
    }
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        a.sidebar_preferences().unwrap().pinned_session_ids.len(),
        201
    );
    assert!(!a.reconcile_sidebar_pins(true).unwrap());
    assert!(
        a.change_sidebar_pin(&SidebarPinChange::Pin {
            session_id: "extra-c".into(),
            after: None,
            before: None
        })
        .is_err()
    );
    a.change_sidebar_pin(&SidebarPinChange::Move {
        session_id: "extra-a".into(),
        after: None,
        before: Some("pin-0".into()),
    })
    .unwrap();
    a.change_sidebar_pin(&SidebarPinChange::Unpin {
        session_id: "extra-b".into(),
    })
    .unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        a.sidebar_preferences().unwrap().pinned_session_ids.len(),
        200
    );
    assert_eq!(a.sidebar_preferences(), b.sidebar_preferences());
}

#[test]
fn sidebar_keys_and_pending_membership_survive_restart() {
    use zeron_proto::SidebarPinChange;
    let mut a = RegistryDoc::new("a");
    a.upsert_chat(&chat("pin", "a")).unwrap();
    a.change_sidebar_pin(&SidebarPinChange::Pin {
        session_id: "pin".into(),
        after: None,
        before: None,
    })
    .unwrap();
    let reopened = RegistryDoc::from_bytes(&a.to_bytes().unwrap(), "a").unwrap();
    assert_eq!(a.sidebar_preferences(), reopened.sidebar_preferences());
    assert_eq!(a.ordered_sidebar_pins(), reopened.ordered_sidebar_pins());
}

#[test]
fn sidebar_local_edits_follow_an_observed_future_clock() {
    use zeron_proto::SidebarPinChange;
    let mut doc = RegistryDoc::new("local");
    pin_sessions(&mut doc, &["pin"]);
    let remote = RowOp {
        kind: KIND_SIDEBAR_PINS.into(),
        id: "pin".into(),
        op: OpKind::Upsert,
        set: Some(fields([("pinned", json!(true)), ("orderKey", json!("8"))])),
        hlc: "9999999999999-000001-remote".into(),
        clocks: None,
    };
    let mut row = apply_op(None, &remote).0.unwrap();
    row.seq = 1;
    let _ = doc.apply_rows(1, vec![row]);
    doc.change_sidebar_pin(&SidebarPinChange::Unpin {
        session_id: "pin".into(),
    })
    .unwrap();
    assert!(
        doc.sidebar_preferences()
            .unwrap()
            .pinned_session_ids
            .is_empty()
    );
    doc.change_sidebar_pin(&SidebarPinChange::Pin {
        session_id: "pin".into(),
        after: None,
        before: None,
    })
    .unwrap();
    assert_eq!(
        doc.sidebar_preferences().unwrap().pinned_session_ids,
        ["pin"]
    );
    assert!(doc.pending.last().unwrap().ops[0].hlc > remote.hlc);
}

#[test]
fn sidebar_concurrent_moves_of_one_pin_converge_by_clock_in_either_order() {
    use zeron_proto::SidebarPinChange;
    for reverse in [false, true] {
        let mut a = RegistryDoc::new("a");
        let mut b = RegistryDoc::new("b");
        let mut server = HashMap::new();
        let mut seq = 0;
        pin_sessions(&mut a, &["first", "moved", "last"]);
        server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        a.change_sidebar_pin(&SidebarPinChange::Move {
            session_id: "moved".into(),
            after: None,
            before: Some("first".into()),
        })
        .unwrap();
        b.change_sidebar_pin(&SidebarPinChange::Move {
            session_id: "moved".into(),
            after: Some("last".into()),
            before: None,
        })
        .unwrap();
        let a_wins = a.pending[0].ops[0].hlc > b.pending[0].ops[0].hlc;
        let expected = if a_wins {
            ["moved", "first", "last"]
        } else {
            ["first", "last", "moved"]
        };
        if reverse {
            server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
        } else {
            server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        }
        assert_eq!(a.sidebar_preferences(), b.sidebar_preferences());
        assert_eq!(
            a.sidebar_preferences().unwrap().pinned_session_ids,
            expected
        );
    }
}

#[test]
fn migration_seeds_pending_upserts_that_lose_to_live_writes() {
    // Build a legacy loro workspace doc, materialize, seed.
    let legacy = crate::workspace::WorkspaceDoc::new();
    legacy.upsert_device(&device("dev-a", "laptop")).unwrap();
    legacy
        .upsert_space(&space("sp-1", "dev-a", "/tmp/one"))
        .unwrap();
    let mut legacy_chat = chat("chat-1", "dev-a");
    legacy_chat.space_id = Some("sp-1".into());
    legacy_chat.title = Some("migrated title".into());
    legacy_chat.last_message_at = Some(ts(400_000));
    legacy.upsert_chat(&legacy_chat).unwrap();
    legacy
        .upsert_session(&session("chat-1", "dev-a", SessionStatus::Idle))
        .unwrap();

    let mut doc = RegistryDoc::new("dev-a");
    let seeded = doc
        .seed_from_workspace(&legacy.read_all().unwrap())
        .unwrap();
    assert_eq!(seeded, 4);
    // Instant: the overlay serves the full state before any server contact.
    let state = doc.read_all().unwrap();
    assert_eq!(state, legacy.read_all().unwrap());

    // Two devices seeding the same converged doc = identical result.
    let mut other = RegistryDoc::new("dev-b");
    other
        .seed_from_workspace(&legacy.read_all().unwrap())
        .unwrap();
    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut doc, &mut other]);
    assert_eq!(doc.read_all().unwrap(), other.read_all().unwrap());
    assert_eq!(doc.read_all().unwrap(), legacy.read_all().unwrap());

    // A live rename (now-clock) beats the migrated title everywhere.
    other.rename_chat("chat-1", "live rename").unwrap();
    server_round(&mut server, &mut seq, &mut [&mut doc, &mut other]);
    assert_eq!(
        doc.chat("chat-1").unwrap().unwrap().title.as_deref(),
        Some("live rename")
    );
}

#[test]
fn completion_marker_replicates_and_survives_next_turn() {
    let mut source = RegistryDoc::new("dev-a");
    let mut viewer = RegistryDoc::new("dev-b");
    let mut server = HashMap::new();
    let mut seq = 0;
    let mut row = session("chat-1", "dev-a", SessionStatus::Idle);
    row.last_completed_turn = Some("turn-one".into());
    source.upsert_session(&row).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut source, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row.clone()]);
    row.status = SessionStatus::Working;
    source.upsert_session(&row).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut source, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row]);
}

fn section_change(doc: &mut RegistryDoc, change: zeron_proto::SidebarSectionChange) {
    doc.change_sidebar_pin(&zeron_proto::SidebarPinChange::Section { change })
        .unwrap();
}

#[test]
fn sidebar_sections_keep_placed_order_across_devices() {
    use zeron_proto::SidebarSectionChange::*;
    let mut a = RegistryDoc::new("a");
    let mut b = RegistryDoc::new("b");
    let mut server = HashMap::new();
    let mut seq = 0;
    for id in ["one", "two", "three", "legacy"] {
        a.upsert_chat(&chat(id, "desktop")).unwrap();
    }
    section_change(
        &mut a,
        Create {
            id: "focus".into(),
            name: "Focus".into(),
        },
    );
    let place = |doc: &mut RegistryDoc, id: &str, after: Option<&str>, before: Option<&str>| {
        section_change(
            doc,
            Assign {
                session_id: id.into(),
                section_id: Some("focus".into()),
                after: after.map(Into::into),
                before: before.map(Into::into),
            },
        )
    };
    let order = |doc: &RegistryDoc| {
        doc.sidebar_preferences().unwrap().sections[0]
            .session_ids
            .clone()
    };
    // Anchorless assigns append, so membership no longer sorts by id.
    place(&mut a, "two", None, None);
    place(&mut a, "one", None, None);
    assert_eq!(order(&a), ["two", "one"]);
    // An engine that predates ordering writes a keyless member: it follows
    // the placed ones until the next placement keys it in place.
    a.write_sidebar_location("legacy", "focus");
    assert_eq!(order(&a), ["two", "one", "legacy"]);
    place(&mut a, "three", Some("two"), Some("one"));
    assert_eq!(order(&a), ["two", "three", "one", "legacy"]);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(order(&b), ["two", "three", "one", "legacy"]);
    // A reorder on the other device converges back.
    place(&mut b, "legacy", None, Some("two"));
    server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
    assert_eq!(order(&a), ["legacy", "two", "three", "one"]);
    assert_eq!(order(&a), order(&b));
    // A keyless move into another section never inherits the old key.
    section_change(
        &mut a,
        Create {
            id: "later".into(),
            name: "Later".into(),
        },
    );
    a.write_sidebar_location("one", "later");
    assert_eq!(order(&a), ["legacy", "two", "three"]);
}

#[test]
fn sidebar_sections_reorder_and_converge_across_devices() {
    use zeron_proto::SidebarSectionChange::*;
    let mut a = RegistryDoc::new("a");
    let mut b = RegistryDoc::new("b");
    let mut server = HashMap::new();
    let mut seq = 0;
    let create = |doc: &mut RegistryDoc, id: &str| {
        section_change(
            doc,
            Create {
                id: id.into(),
                name: id.into(),
            },
        )
    };
    let moved = |doc: &mut RegistryDoc, id: &str, after: Option<&str>, before: Option<&str>| {
        section_change(
            doc,
            Move {
                id: id.into(),
                after: after.map(Into::into),
                before: before.map(Into::into),
            },
        )
    };
    let order = |doc: &RegistryDoc| {
        doc.sidebar_preferences()
            .unwrap()
            .sections
            .into_iter()
            .map(|s| s.id)
            .collect::<Vec<_>>()
    };
    for id in ["one", "two", "three"] {
        create(&mut a, id);
    }
    // Unmoved sections keep creation order.
    assert_eq!(order(&a), ["one", "two", "three"]);
    moved(&mut a, "three", None, Some("one"));
    assert_eq!(order(&a), ["three", "one", "two"]);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(order(&b), ["three", "one", "two"]);
    // A section created later, keyless as an older engine writes it, appends.
    create(&mut b, "four");
    assert_eq!(order(&b), ["three", "one", "two", "four"]);
    // Concurrent moves of different sections both survive.
    moved(&mut a, "one", Some("two"), None);
    moved(&mut b, "four", None, Some("three"));
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(order(&a), order(&b));
    assert_eq!(order(&a), ["four", "three", "two", "one"]);
    // Concurrent moves of the same section: the later one wins everywhere.
    moved(&mut a, "two", None, Some("four"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    moved(&mut b, "two", Some("one"), None);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(order(&a), order(&b));
    assert_eq!(order(&a), ["four", "three", "one", "two"]);
    // Moving a deleted section is a no-op, and its anchors may be gone.
    section_change(&mut a, Delete { id: "three".into() });
    moved(&mut a, "three", None, Some("four"));
    moved(&mut a, "one", Some("three"), None);
    assert_eq!(order(&a), ["four", "two", "one"]);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    // Keying a new section leaves the keyed ones alone, so a concurrent
    // move on another device survives a later move that keys it.
    moved(&mut a, "one", None, Some("four"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    create(&mut b, "five");
    moved(&mut b, "two", Some("five"), None);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(order(&a), order(&b));
    assert_eq!(order(&a), ["one", "four", "five", "two"]);
}

#[test]
fn sidebar_sections_sync_metadata_membership_and_delete_without_deleting_sessions() {
    use zeron_proto::SidebarSectionChange::*;
    let mut a = RegistryDoc::new("a");
    let mut b = RegistryDoc::new("b");
    let mut server = HashMap::new();
    let mut seq = 0;
    pin_sessions(&mut a, &["session"]);
    section_change(
        &mut a,
        Create {
            id: "focus".into(),
            name: "Focus".into(),
        },
    );
    section_change(
        &mut a,
        Assign {
            session_id: "session".into(),
            section_id: Some("focus".into()),
            after: None,
            before: None,
        },
    );
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    let prefs = b.sidebar_preferences().unwrap();
    assert!(prefs.pinned_session_ids.is_empty());
    assert_eq!(prefs.sections[0].session_ids, ["session"]);
    section_change(
        &mut b,
        Rename {
            id: "focus".into(),
            name: "Today".into(),
        },
    );
    section_change(
        &mut a,
        Collapse {
            id: "focus".into(),
            collapsed: true,
        },
    );
    server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
    let prefs = a.sidebar_preferences().unwrap();
    assert_eq!(prefs, b.sidebar_preferences().unwrap());
    assert_eq!(prefs.sections[0].name, "Today");
    assert!(prefs.sections[0].collapsed);
    let mut archived = a.chat("session").unwrap().unwrap();
    archived.archived = true;
    a.upsert_chat(&archived).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        b.sidebar_preferences().unwrap().sections[0].session_ids,
        ["session"]
    );
    section_change(&mut b, Delete { id: "focus".into() });
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert!(a.sidebar_preferences().unwrap().sections.is_empty());
    assert!(a.chat("session").unwrap().is_some());
}

#[test]
fn sidebar_sections_concurrent_pin_and_section_moves_converge() {
    use zeron_proto::{SidebarPinChange, SidebarSectionChange::*};
    for reverse in [false, true] {
        let mut a = RegistryDoc::new("a");
        let mut b = RegistryDoc::new("b");
        let mut server = HashMap::new();
        let mut seq = 0;
        pin_sessions(&mut a, &["session"]);
        for id in ["focus", "later"] {
            section_change(
                &mut a,
                Create {
                    id: id.into(),
                    name: id.into(),
                },
            );
        }
        server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        section_change(
            &mut a,
            Assign {
                session_id: "session".into(),
                section_id: Some("focus".into()),
                after: None,
                before: None,
            },
        );
        section_change(
            &mut b,
            Assign {
                session_id: "session".into(),
                section_id: Some("later".into()),
                after: None,
                before: None,
            },
        );
        if reverse {
            server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
        } else {
            server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        }
        let prefs = a.sidebar_preferences().unwrap();
        assert_eq!(prefs, b.sidebar_preferences().unwrap());
        assert_eq!(
            prefs
                .sections
                .iter()
                .map(|s| s.session_ids.len())
                .sum::<usize>(),
            1
        );
        a.change_sidebar_pin(&SidebarPinChange::Pin {
            session_id: "session".into(),
            after: None,
            before: None,
        })
        .unwrap();
        section_change(
            &mut b,
            Assign {
                session_id: "session".into(),
                section_id: Some("focus".into()),
                after: None,
                before: None,
            },
        );
        if reverse {
            server_round(&mut server, &mut seq, &mut [&mut b, &mut a]);
        } else {
            server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        }
        let prefs = a.sidebar_preferences().unwrap();
        assert_eq!(prefs, b.sidebar_preferences().unwrap());
        assert_eq!(
            prefs.pinned_session_ids.len()
                + prefs
                    .sections
                    .iter()
                    .map(|s| s.session_ids.len())
                    .sum::<usize>(),
            1
        );
    }
}

#[test]
fn sidebar_sections_migration_is_replay_safe_and_preserves_newer_remote_intent() {
    use zeron_proto::SidebarSectionChange::*;
    let mut a = RegistryDoc::new("a");
    let mut b = RegistryDoc::new("b");
    let mut server = HashMap::new();
    let mut seq = 0;
    a.upsert_chat(&chat("session", "a")).unwrap();
    let import = Import {
        sections: vec![zeron_proto::SidebarSection {
            id: "focus".into(),
            name: "Focus".into(),
            collapsed: true,
            session_ids: vec!["session".into()],
        }],
    };
    section_change(&mut a, import.clone());
    // Offline outbox survives restart before it reaches the other device.
    let mut a = RegistryDoc::from_bytes(&a.to_bytes().unwrap(), "a").unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert!(b.sidebar_preferences().unwrap().sections[0].collapsed);
    section_change(
        &mut b,
        Assign {
            session_id: "session".into(),
            section_id: None,
            after: None,
            before: None,
        },
    );
    section_change(
        &mut b,
        Rename {
            id: "focus".into(),
            name: "Renamed".into(),
        },
    );
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    section_change(&mut a, import.clone());
    assert_eq!(a.sidebar_preferences().unwrap().sections[0].name, "Renamed");
    assert!(
        a.sidebar_preferences().unwrap().sections[0]
            .session_ids
            .is_empty()
    );
    section_change(&mut b, Delete { id: "focus".into() });
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    section_change(&mut a, import);
    assert!(a.sidebar_preferences().unwrap().sections.is_empty());
    assert!(a.chat("session").unwrap().is_some());
}

#[test]
fn sidebar_sections_honor_pin_toggles_from_older_clients() {
    use zeron_proto::SidebarSectionChange::*;
    let mut doc = RegistryDoc::new("a");
    pin_sessions(&mut doc, &["session"]);
    section_change(
        &mut doc,
        Create {
            id: "focus".into(),
            name: "Focus".into(),
        },
    );
    section_change(
        &mut doc,
        Assign {
            session_id: "session".into(),
            section_id: Some("focus".into()),
            after: None,
            before: None,
        },
    );
    assert!(
        doc.sidebar_preferences()
            .unwrap()
            .pinned_session_ids
            .is_empty()
    );
    // An older client still only writes the existing per-pin fields.
    doc.write(
        KIND_SIDEBAR_PINS,
        "session",
        OpKind::Upsert,
        fields([("pinned", json!(true))]),
    );
    let prefs = doc.sidebar_preferences().unwrap();
    assert_eq!(prefs.pinned_session_ids, ["session"]);
    assert!(prefs.sections[0].session_ids.is_empty());
    doc.write(
        KIND_SIDEBAR_PINS,
        "session",
        OpKind::Upsert,
        fields([("pinned", json!(false))]),
    );
    let prefs = doc.sidebar_preferences().unwrap();
    assert!(prefs.pinned_session_ids.is_empty());
    assert!(prefs.sections[0].session_ids.is_empty());
    section_change(
        &mut doc,
        Assign {
            session_id: "session".into(),
            section_id: Some("focus".into()),
            after: None,
            before: None,
        },
    );
    assert_eq!(
        doc.sidebar_preferences().unwrap().sections[0].session_ids,
        ["session"]
    );
}

#[test]
fn side_chat_origin_syncs_and_survives_updates_and_restart() {
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    let mut side = chat("side", "dev-a");
    side.parent_chat_id = Some("main".into());
    side.room_gen = Some(2);
    a.upsert_chat(&side).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(b.chat("side").unwrap(), Some(side.clone()));
    b.rename_chat("side", "Investigate caching").unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        a.chat("side").unwrap().unwrap().parent_chat_id.as_deref(),
        Some("main")
    );
    let persisted = a.to_bytes().unwrap();
    let restored = RegistryDoc::from_bytes(&persisted, "dev-a").unwrap();
    assert_eq!(
        restored
            .chat("side")
            .unwrap()
            .unwrap()
            .parent_chat_id
            .as_deref(),
        Some("main")
    );
}

#[test]
fn a_child_kind_syncs_and_survives_updates_and_restart() {
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    let mut sub = chat("sub", "dev-a");
    sub.parent_chat_id = Some("main".into());
    sub.child_kind = Some(zeron_proto::ChildKind::Subagent);
    a.upsert_chat(&sub).unwrap();
    // A person's side chat records none.
    let mut side = chat("side", "dev-a");
    side.parent_chat_id = Some("main".into());
    a.upsert_chat(&side).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(b.chat("sub").unwrap(), Some(sub.clone()));
    assert_eq!(b.chat("side").unwrap().unwrap().child_kind, None);
    b.rename_chat("sub", "Survey the tests").unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        a.chat("sub").unwrap().unwrap().child_kind,
        Some(zeron_proto::ChildKind::Subagent)
    );
    let restored = RegistryDoc::from_bytes(&a.to_bytes().unwrap(), "dev-a").unwrap();
    assert_eq!(
        restored.chat("sub").unwrap().unwrap().child_kind,
        Some(zeron_proto::ChildKind::Subagent)
    );
}

// ── bounded pending: local-only folding and tail coalescing ─────────────────

/// Deterministic xorshift — random op shapes without a rand dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn hlc(&mut self) -> String {
        let device = if self.next(2) == 0 { "dev-a" } else { "dev-b" };
        encode_hlc(1 + self.next(12) as i64, 0, device)
    }

    /// An op on `chats/chat-1` with a random kind, field subset (nulls
    /// included), revival clock and per-field clock overrides.
    fn op(&mut self) -> RowOp {
        let kind = match self.next(5) {
            0 => OpKind::Delete,
            1 | 2 => OpKind::Update,
            _ => OpKind::Upsert,
        };
        let mut set = BTreeMap::new();
        let mut clocks = BTreeMap::new();
        for field in ["a", "b", "c"] {
            if self.next(3) == 0 {
                continue;
            }
            let value = match self.next(4) {
                0 => Value::Null,
                v => json!(v),
            };
            set.insert(field.to_string(), value);
            if self.next(3) == 0 {
                clocks.insert(field.to_string(), self.hlc());
            }
        }
        RowOp {
            kind: "chats".into(),
            id: "chat-1".into(),
            op: kind,
            set: (kind != OpKind::Delete).then_some(set),
            hlc: self.hlc(),
            clocks: (kind != OpKind::Delete && !clocks.is_empty()).then_some(clocks),
        }
    }
}

/// Overlay-style sequential replay (tombstones kept, so they compare too).
fn replay(base: Option<RegistryRow>, ops: &[&RowOp]) -> Option<RegistryRow> {
    let mut row = base;
    for op in ops {
        if let Some(next) = apply_op(row.as_ref(), op).0 {
            row = Some(next);
        }
    }
    row
}

#[test]
fn coalesced_ops_are_exact_on_every_row_state() {
    let mut rng = Rng(0x5eed_cafe_f00d);
    let mut merged = 0;
    for _ in 0..50_000 {
        // Bases: missing, live, tombstoned and revived rows with mixed clocks.
        let history: Vec<RowOp> = (0..rng.next(4)).map(|_| rng.op()).collect();
        let base = replay(None, &history.iter().collect::<Vec<_>>());
        let (a, b) = (rng.op(), rng.op());
        let Some(c) = coalesce_ops(&a, &b) else {
            continue;
        };
        merged += 1;
        assert_eq!(
            replay(base.clone(), &[&c]),
            replay(base.clone(), &[&a, &b]),
            "a={a:?}\nb={b:?}\nc={c:?}\nbase={base:?}"
        );
    }
    assert!(merged > 10_000, "only {merged} pairs coalesced");
}

#[test]
fn steady_state_writers_coalesce_to_a_bounded_queue() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    for i in 0..500 {
        let mut touch = session("chat-1", "dev-a", SessionStatus::Working);
        touch.updated_at = ts(10_000 + i * 10_000);
        doc.upsert_session(&touch).unwrap();
        doc.set_chat_last_message("chat-1", &format!("msg {i}"), ts(10_000 + i))
            .unwrap();
    }
    doc.rename_chat("chat-1", "Renamed").unwrap();
    // chat: the creating upsert (it gates notifications, so it never moves
    // past the session touches) + every later update folded into one;
    // sessions: the run head + one op for the other 499 keepalives.
    assert_eq!(doc.pending_ops_len(), 4);
    let chat = doc.chat("chat-1").unwrap().unwrap();
    assert_eq!(chat.title.as_deref(), Some("Renamed"));
    assert_eq!(chat.last_message_preview.as_deref(), Some("msg 499"));
    assert_eq!(
        doc.read_sessions().unwrap()[0].updated_at,
        ts(10_000 + 499 * 10_000)
    );
}

/// Session statuses of the queued `sessions` ops, in push order.
fn queued_statuses(doc: &RegistryDoc) -> Vec<String> {
    doc.pending_ops()
        .filter(|op| op.kind == KIND_SESSIONS)
        .map(|op| op.set.as_ref().unwrap()["status"].as_str().unwrap().into())
        .collect()
}

#[test]
fn status_changes_never_coalesce_but_keepalives_do() {
    let mut doc = RegistryDoc::new("dev-a");
    let mut at = 10_000;
    let mut touch = |doc: &mut RegistryDoc, status| {
        at += 10_000;
        let mut row = session("chat-1", "dev-a", status);
        row.updated_at = ts(at);
        doc.upsert_session(&row).unwrap();
    };
    touch(&mut doc, SessionStatus::Working);
    touch(&mut doc, SessionStatus::AwaitingInput);
    touch(&mut doc, SessionStatus::Working);
    // working → needs input → working: each transition can raise a push.
    assert_eq!(
        queued_statuses(&doc),
        ["working", "awaitingInput", "working"]
    );
    for _ in 0..50 {
        touch(&mut doc, SessionStatus::Working);
    }
    // The keepalives fold into one op behind the run head.
    assert_eq!(
        queued_statuses(&doc),
        ["working", "awaitingInput", "working", "working"]
    );
}

/// Mirror of `notificationFor` (edge/src/push-notify.ts).
fn notification(
    before: Option<&RegistryRow>,
    after: &RegistryRow,
    now: i64,
) -> Option<&'static str> {
    let before = before.filter(|r| !r.deleted)?;
    if after.deleted {
        return None;
    }
    let indicator = |row: &RegistryRow| {
        let updated = row
            .fields
            .get("updatedAt")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        match row.fields.get("status").and_then(Value::as_str) {
            Some("errored") => "errored",
            Some("working") if now - updated <= 45_000 => "working",
            Some("awaitingInput") if now - updated <= 45_000 => "awaiting",
            _ => "none",
        }
    };
    let (prev, next) = (indicator(before), indicator(after));
    if next == "errored" && prev != "errored" {
        return Some("failed");
    }
    if next == "awaiting" && prev != "awaiting" {
        return Some("input");
    }
    let turn = |row: &RegistryRow| {
        row.fields
            .get("lastCompletedTurn")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let updated = after
        .fields
        .get("updatedAt")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let fresh = now - updated <= 45_000;
    (fresh && turn(after).is_some() && turn(after) != turn(before)).then_some("done")
}

/// Push `batches` the way the room does: apply each atomically, then derive
/// one notification per touched session from its before/after rows.
fn pushed_notifications(
    base: &HashMap<(String, String), RegistryRow>,
    batches: &[Vec<RowOp>],
    now: i64,
) -> Vec<&'static str> {
    let mut rows = base.clone();
    let mut out = Vec::new();
    for batch in batches {
        let mut before: HashMap<String, Option<RegistryRow>> = HashMap::new();
        for op in batch {
            let key = (op.kind.clone(), op.id.clone());
            if op.kind == KIND_SESSIONS {
                before
                    .entry(op.id.clone())
                    .or_insert_with(|| rows.get(&key).cloned());
            }
            if let (Some(next), true) = apply_op(rows.get(&key), op) {
                rows.insert(key, next);
            }
        }
        for (id, prev) in before {
            if let Some(after) = rows.get(&(KIND_SESSIONS.to_string(), id)) {
                out.extend(notification(prev.as_ref(), after, now));
            }
        }
    }
    out
}

#[test]
fn coalescing_preserves_every_push_notification() {
    let mut rng = Rng(0xa1e7_5eed);
    let statuses = ["working", "awaitingInput", "errored", "idle"];
    let mut notified = 0;
    for _ in 0..300 {
        let mut doc = RegistryDoc::new("dev-a");
        let mut base = HashMap::new();
        let mut at = 100_000 + rng.next(100_000) as i64;
        let mut turn = 0;
        let row_for = |rng: &mut Rng, at: &mut i64, turn: &mut i32, ms: i64| {
            *at += 1 + rng.next(30_000) as i64;
            if rng.next(4) == 0 {
                *turn += 1;
            }
            let set: BTreeMap<String, Value> = [
                ("chatId".to_string(), json!("chat-1")),
                ("status".to_string(), json!(statuses[rng.next(4) as usize])),
                ("lastCompletedTurn".to_string(), json!(format!("t{turn}"))),
                ("updatedAt".to_string(), json!(*at)),
            ]
            .into();
            RowOp {
                kind: KIND_SESSIONS.into(),
                id: "chat-1".into(),
                op: OpKind::Upsert,
                set: Some(set),
                hlc: encode_hlc(ms, 0, "dev-a"),
                clocks: None,
            }
        };
        // The room already holds an older version of the row.
        let seed = row_for(&mut rng, &mut at, &mut turn, 1);
        base.insert(
            (KIND_SESSIONS.to_string(), "chat-1".to_string()),
            apply_op(None, &seed).0.unwrap(),
        );
        // Long status runs (keepalives) with occasional transitions.
        let mut ops = Vec::new();
        let mut current = row_for(&mut rng, &mut at, &mut turn, 2);
        for i in 0..20 + rng.next(40) as i64 {
            if rng.next(6) == 0 {
                current = row_for(&mut rng, &mut at, &mut turn, 3 + i);
            } else {
                at += 1 + rng.next(30_000) as i64;
                let set = current.set.as_mut().unwrap();
                set.insert("updatedAt".into(), json!(at));
                current.hlc = encode_hlc(3 + i, 0, "dev-a");
            }
            ops.push(current.clone());
            doc.enqueue_ops(vec![current.clone()]);
        }
        let original: Vec<Vec<RowOp>> = ops.iter().map(|op| vec![op.clone()]).collect();
        let coalesced: Vec<Vec<RowOp>> = doc.pending.iter().map(|b| b.ops.clone()).collect();
        assert!(coalesced.len() <= original.len());
        // Any push time: before, during and after the queued window.
        for _ in 0..8 {
            let now = 100_000 + rng.next((at - 50_000).max(1) as u64 + 200_000) as i64;
            let expected = pushed_notifications(&base, &original, now);
            assert_eq!(
                pushed_notifications(&base, &coalesced, now),
                expected,
                "now={now}"
            );
            notified += expected.len();
        }
    }
    assert!(notified > 500, "only {notified} notifications exercised");
}

#[test]
fn a_session_op_never_moves_past_a_notification_gating_chat_op() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let touch = |doc: &mut RegistryDoc, ms| {
        let mut row = session("chat-1", "dev-a", SessionStatus::Working);
        row.updated_at = ts(ms);
        doc.upsert_session(&row).unwrap();
    };
    touch(&mut doc, 10_000);
    touch(&mut doc, 20_000);
    // Archiving silences the chat's pushes: the follower touch before it
    // must not be carried past it (nor the archive past the next touch).
    doc.set_chat_archived("chat-1", true).unwrap();
    touch(&mut doc, 30_000);
    let order: Vec<(String, bool)> = doc
        .pending_ops()
        .map(|op| {
            (
                op.kind.clone(),
                op.set
                    .as_ref()
                    .is_some_and(|s| s.contains_key("archived") && op.op == OpKind::Update),
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            ("chats".to_string(), false),
            ("sessions".to_string(), false),
            ("sessions".to_string(), false),
            ("chats".to_string(), true),
            ("sessions".to_string(), false),
        ]
    );
    // Freshness writes gate nothing and still fold across session touches.
    let before = doc.pending_ops_len();
    for i in 0..20 {
        doc.set_chat_last_message("chat-1", &format!("m{i}"), ts(40_000 + i))
            .unwrap();
        touch(&mut doc, 40_000 + i * 1_000);
    }
    assert!(
        doc.pending_ops_len() <= before + 2,
        "{}",
        doc.pending_ops_len()
    );
}

#[test]
fn merges_that_would_exceed_the_op_budget_stay_separate() {
    let big = |field: &str, at: i64| {
        let mut op = update(&[(field, json!("x".repeat(9 * 1024)))], hlc(at));
        op.kind = KIND_SPACES.into();
        op
    };
    let (a, b) = (big("name", 1), big("path", 2));
    assert!(fits_op_budget(&a) && fits_op_budget(&b));
    assert_eq!(coalesce_ops(&a, &b), None);
    // Same field: the merge is no larger than `b`, so it folds.
    assert!(coalesce_ops(&a, &big("name", 2)).is_some());

    let mut doc = RegistryDoc::new("dev-a");
    doc.enqueue_ops(vec![a.clone()]);
    doc.enqueue_ops(vec![b.clone()]);
    assert_eq!(doc.pending_ops_len(), 2);
    for batch in doc.take_pushable() {
        assert!(batch.ops.iter().all(fits_op_budget));
    }
}

#[test]
fn multi_op_batches_keep_their_ops_in_place() {
    let mut doc = RegistryDoc::new("dev-a");
    let state = WorkspaceState {
        devices: vec![device("dev-a", "laptop")],
        spaces: vec![space("space-1", "dev-a", "/p")],
        chats: vec![chat("chat-1", "dev-a")],
        sessions: vec![],
        bots: vec![],
    };
    doc.seed_from_workspace(&state).unwrap();
    let seed = doc.pending[0].clone();
    assert_eq!(seed.ops.len(), 3);
    for i in 0..5 {
        doc.rename_chat("chat-1", &format!("t{i}")).unwrap();
    }
    // The migration batch is untouched (id and every op); the renames fold
    // among themselves.
    assert_eq!(doc.pending[0].batch, seed.batch);
    assert_eq!(doc.pending[0].ops, seed.ops);
    assert_eq!(doc.pending_ops_len(), 4);
    assert_eq!(
        doc.chat("chat-1").unwrap().unwrap().title.as_deref(),
        Some("t4")
    );
}

#[test]
fn tail_coalescing_preserves_the_overlay_and_the_server_outcome() {
    let mut rng = Rng(0x0dd_ba11);
    for _ in 0..300 {
        let mut doc = RegistryDoc::new("dev-a");
        let history: Vec<RowOp> = (0..rng.next(4)).map(|_| rng.op()).collect();
        let base = replay(None, &history.iter().collect::<Vec<_>>());
        if let Some(row) = base.clone() {
            doc.put_authoritative(row);
        }
        let ops: Vec<RowOp> = (0..1 + rng.next(30)).map(|_| rng.op()).collect();
        for op in &ops {
            doc.enqueue_ops(vec![op.clone()]);
        }
        let expected = replay(base.clone(), &ops.iter().collect::<Vec<_>>());
        assert!(doc.pending_ops_len() <= ops.len());
        // The local overlay…
        assert_eq!(
            doc.overlay_row("chats", "chat-1"),
            expected.clone().filter(|r| !r.deleted)
        );
        // …and a server holding the same base row applying the pushed queue.
        let pushed: Vec<RowOp> = doc
            .take_pushable()
            .into_iter()
            .flat_map(|b| b.ops)
            .collect();
        assert_eq!(replay(base, &pushed.iter().collect::<Vec<_>>()), expected);
    }
}

#[test]
fn in_flight_batches_are_never_coalesced_and_still_ack() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let sent = doc.take_pushable();
    assert_eq!(sent.len(), 1);
    for i in 0..10 {
        doc.rename_chat("chat-1", &format!("title {i}")).unwrap();
    }
    // The in-flight upsert keeps its id and ops; the ten renames are one op.
    assert_eq!(doc.pending_len(), 2);
    assert_eq!(doc.pending[0].batch, sent[0].batch);
    assert_eq!(doc.pending[0].ops, sent[0].ops);
    assert_eq!(doc.pending[1].ops.len(), 1);
    // The room broadcasts merged rows before the ack.
    assert!(doc.apply_rows(1, vec![applied(None, &sent[0].ops[0])]));
    assert!(doc.ack_batch(&sent[0].batch, 1, sent[0].ops.len() as u64));
    assert_eq!(doc.pending_len(), 1);
    assert_eq!(
        doc.chat("chat-1").unwrap().unwrap().title.as_deref(),
        Some("title 9")
    );
    let renames = doc.take_pushable();
    assert!(doc.ack_batch(&renames[0].batch, 2, renames[0].ops.len() as u64));
    assert_eq!(doc.pending_len(), 0);
}

#[test]
fn a_late_ack_for_a_coalesced_away_batch_cannot_drop_newer_writes() {
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    // Pushed over HTTPS, then the socket drops before the ack lands.
    let raced = doc.take_pushable().pop().unwrap();
    doc.mark_disconnected();
    doc.rename_chat("chat-1", "after the drop").unwrap();
    // The upsert folded forward into a batch under a FRESH id…
    assert_eq!(doc.pending_len(), 1);
    assert_ne!(doc.pending[0].batch, raced.batch);
    // …so the stale ack retires nothing and the rename still pushes.
    assert!(!doc.ack_batch(&raced.batch, 1, raced.ops.len() as u64));
    assert_eq!(doc.pending_ops_len(), 1);
    assert_eq!(
        doc.chat("chat-1").unwrap().unwrap().title.as_deref(),
        Some("after the drop")
    );
}

#[test]
fn local_only_writes_fold_and_keep_pending_empty() {
    let mut local = RegistryDoc::new("dev-a");
    local.set_local_only(true);
    let mut queued = RegistryDoc::new("dev-a");
    for doc in [&mut local, &mut queued] {
        doc.upsert_device(&device("dev-a", "laptop")).unwrap();
        doc.upsert_space(&space("space-1", "dev-a", "/p")).unwrap();
        doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
        doc.upsert_chat(&chat("chat-2", "dev-a")).unwrap();
        for _ in 0..50 {
            doc.upsert_session(&session("chat-1", "dev-a", SessionStatus::Working))
                .unwrap();
        }
        doc.rename_chat("chat-1", "renamed").unwrap();
        doc.delete_chat("chat-2").unwrap();
        pin_sessions(doc, &["chat-1"]);
    }
    assert_eq!(local.pending_len(), 0);
    assert!(queued.pending_len() > 0);
    assert_eq!(local.read_all().unwrap(), queued.read_all().unwrap());
    assert_eq!(local.sidebar_preferences(), queued.sidebar_preferences());
    assert_eq!(local.read_chats().unwrap().len(), 1);
}

/// A pre-fix snapshot: every write its own batch, none ever acked. Marking
/// each batch in flight as it is written keeps the doc from coalescing,
/// and `in_flight` is not persisted, so the snapshot reloads all-unsent.
fn bloated_snapshot() -> (Vec<u8>, Vec<RowOp>) {
    let mut doc = RegistryDoc::new("dev-a");
    let mut ops = Vec::new();
    let mut write = |doc: &mut RegistryDoc, f: &dyn Fn(&mut RegistryDoc)| {
        f(doc);
        ops.extend(doc.take_pushable().into_iter().flat_map(|b| b.ops));
    };
    write(&mut doc, &|d| {
        d.upsert_device(&device("dev-a", "laptop")).unwrap()
    });
    write(&mut doc, &|d| {
        d.upsert_chat(&chat("chat-1", "dev-a")).unwrap()
    });
    write(&mut doc, &|d| {
        d.upsert_chat(&chat("chat-2", "dev-a")).unwrap()
    });
    for i in 0..2_000 {
        write(&mut doc, &|d| {
            d.upsert_session(&session("chat-1", "dev-a", SessionStatus::Working))
                .unwrap()
        });
        if i % 10 == 0 {
            write(&mut doc, &|d| {
                d.set_chat_seen("chat-1", ts(5_000 + i)).unwrap();
            });
        }
    }
    write(&mut doc, &|d| {
        d.delete_chat("chat-2").unwrap();
    });
    assert_eq!(doc.pending_ops_len(), ops.len());
    (doc.to_bytes().unwrap(), ops)
}

#[test]
fn loading_a_bloated_snapshot_coalesces_it() {
    let (bytes, ops) = bloated_snapshot();
    assert!(ops.len() > 2_000);
    let doc = RegistryDoc::from_bytes(&bytes, "dev-a").unwrap();
    // device; chat-1's creating upsert + its folded seen-markers; session-1's
    // run head + folded keepalives; chat-2's upsert and its two-op delete
    // batch (deletes never fold, multi-op batches stay whole) — 8, not 2k.
    assert_eq!(doc.pending_ops_len(), 8);
    let expected = {
        let mut server = HashMap::new();
        for op in &ops {
            let key = (op.kind.clone(), op.id.clone());
            if let Some(next) = apply_op(server.get(&key), op).0 {
                server.insert(key, next);
            }
        }
        server
    };
    // Pushing the compacted queue lands the server on the same rows.
    let mut server = HashMap::new();
    let mut seq = 0;
    let mut doc = doc;
    server_round(&mut server, &mut seq, &mut [&mut doc]);
    assert_eq!(server.len(), expected.len());
    for (key, row) in &expected {
        let got = &server[key];
        assert_eq!(
            (&got.fields, &got.clocks, got.deleted),
            (&row.fields, &row.clocks, row.deleted)
        );
    }
    assert!(doc.to_bytes().unwrap().len() * 50 < bytes.len());
}

#[test]
fn loading_a_bloated_snapshot_local_only_folds_it() {
    let (bytes, _) = bloated_snapshot();
    let queued = RegistryDoc::from_bytes(&bytes, "dev-a").unwrap();
    let mut doc = RegistryDoc::from_bytes(&bytes, "dev-a").unwrap();
    doc.set_local_only(true);
    assert_eq!(doc.pending_len(), 0);
    assert_eq!(doc.read_all().unwrap(), queued.read_all().unwrap());
    // The compacted snapshot round-trips with nothing queued.
    let compact = doc.to_bytes().unwrap();
    assert!(compact.len() * 50 < bytes.len());
    let restored = RegistryDoc::from_bytes(&compact, "dev-a").unwrap();
    assert_eq!(restored.pending_len(), 0);
    assert_eq!(restored.read_all().unwrap(), queued.read_all().unwrap());
}

#[test]
fn attaching_an_edge_after_local_only_writes_reseeds_them() {
    // Synced once, then edited with no edge (e.g. a dev profile run
    // without a token), then attached again.
    let mut doc = RegistryDoc::new("dev-a");
    doc.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut doc]);
    let mut doc = RegistryDoc::from_bytes(&doc.to_bytes().unwrap(), "dev-a").unwrap();
    doc.set_local_only(true);
    doc.rename_chat("chat-1", "offline edit").unwrap();
    doc.upsert_chat(&chat("chat-2", "dev-a")).unwrap();
    assert_eq!(doc.pending_len(), 0);

    // The flag survives a restart; leaving local-only queues a re-seed.
    let mut doc = RegistryDoc::from_bytes(&doc.to_bytes().unwrap(), "dev-a").unwrap();
    doc.set_local_only(false);
    assert!(doc.pending_len() > 0);
    // A full state carrying the server's OLDER chat-1 must not erase the
    // offline rename: the re-seed overlays it and wins LWW on push.
    let rows: Vec<RegistryRow> = server.values().cloned().collect();
    doc.apply_state(seq, true, 0, rows);
    let title = |d: &RegistryDoc| d.chat("chat-1").unwrap().unwrap().title;
    assert_eq!(title(&doc).as_deref(), Some("offline edit"));
    server_round(&mut server, &mut seq, &mut [&mut doc]);
    assert_eq!(doc.pending_len(), 0);
    assert_eq!(title(&doc).as_deref(), Some("offline edit"));
    assert_eq!(doc.read_chats().unwrap().len(), 2);
    let key = ("chats".to_string(), "chat-1".to_string());
    assert_eq!(server[&key].fields["title"], json!("offline edit"));

    // Re-seeding is one-shot: the next attach queues nothing.
    let mut doc = RegistryDoc::from_bytes(&doc.to_bytes().unwrap(), "dev-a").unwrap();
    doc.set_local_only(false);
    assert_eq!(doc.pending_len(), 0);
}

#[test]
fn a_deleted_device_row_reads_as_deleted_not_unknown() {
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_device(&device("laptop", "Laptop")).unwrap();
    assert!(!ws.device_deleted("laptop"));
    assert!(!ws.device_deleted("never-heard-of"));
    // The edge tombstones a deleted Cloud session's device.
    let _ = ws.apply_rows(
        1,
        vec![RegistryRow::tombstone(
            KIND_DEVICES,
            "cloud-1",
            hlc_by(5_000, "cloud-edge"),
        )],
    );
    assert!(ws.device_deleted("cloud-1"));
    assert!(ws.read_devices().unwrap().iter().all(|d| d.id != "cloud-1"));
    // A device that comes back revives its row.
    let mut back = device("cloud-1", "Cloud session");
    back.last_seen_at = Some(ts(9_000));
    ws.upsert_device(&back).unwrap();
    assert!(!ws.device_deleted("cloud-1"));
}

#[test]
fn a_device_removed_from_another_is_gone_everywhere_and_comes_back_on_its_own_boot() {
    let mut a = RegistryDoc::new("dev-a");
    a.upsert_device(&device("dev-a", "Laptop")).unwrap();
    let mut b = RegistryDoc::new("dev-b");
    b.upsert_device(&device("dev-b", "Old box")).unwrap();
    let mut box_chat = chat("chat-b", "dev-b");
    box_chat.space_id = Some("sp-b".into());
    b.upsert_chat(&box_chat).unwrap();
    b.upsert_space(&space("sp-b", "dev-b", "/srv/app")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0u64;
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(a.read_devices().unwrap().len(), 2);

    // Removed from the laptop: gone there at once, then on the box too.
    assert!(a.delete_device("dev-b").unwrap());
    assert!(a.read_devices().unwrap().iter().all(|d| d.id != "dev-b"));
    assert!(a.device_deleted("dev-b"));
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for ws in [&a, &b] {
        let ids: Vec<String> = ws
            .read_devices()
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(ids, vec!["dev-a".to_string()]);
        assert!(ws.device_deleted("dev-b"));
        // Its chats and projects stay, readable.
        assert_eq!(ws.read_chats().unwrap().len(), 1);
        assert_eq!(ws.read_spaces().unwrap().len(), 1);
    }
    // Already gone: nothing to do, nothing pushed; a rename finds no row.
    assert!(!a.delete_device("dev-b").unwrap());
    assert!(!a.delete_device("never-heard-of").unwrap());
    assert!(!a.rename_device("dev-b", "x").unwrap());
    assert_eq!(a.pending_len(), 0);

    // Crosspond opening on the box again revives its row everywhere.
    b.upsert_device(&device("dev-b", "Old box")).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for ws in [&a, &b] {
        assert!(!ws.device_deleted("dev-b"));
        assert_eq!(ws.read_devices().unwrap().len(), 2);
    }
}

#[test]
fn a_chat_sleeps_wakes_once_and_clears() {
    use zeron_proto::{ChatSleep, SleepState};
    let mut ws = RegistryDoc::new("dev-a");
    ws.upsert_chat(&chat("chat-1", "dev-a")).unwrap();
    assert!(
        !ws.wake_chat("chat-1", ts(2_000)).unwrap(),
        "nothing to wake"
    );

    assert!(
        ws.set_chat_sleep("chat-1", Some(ts(9_000)), ts(1_000))
            .unwrap()
    );
    let sleep = ws.chat("chat-1").unwrap().unwrap().sleep;
    assert_eq!(
        sleep,
        Some(ChatSleep {
            until: ts(9_000),
            at: ts(1_000),
            woke_at: None
        })
    );

    // Woken early, once.
    assert!(ws.wake_chat("chat-1", ts(3_000)).unwrap());
    assert!(
        !ws.wake_chat("chat-1", ts(4_000)).unwrap(),
        "the first wake is the one shown"
    );
    let woke = ws.chat("chat-1").unwrap().unwrap();
    assert_eq!(woke.sleep.as_ref().unwrap().woke_at, Some(ts(3_000)));
    assert_eq!(
        woke.sleep_state(ts(3_500)),
        SleepState::Woke { at: ts(3_000) }
    );

    // Put to sleep again: a fresh sleep, the old wake gone. Cleared: awake.
    assert!(
        ws.set_chat_sleep("chat-1", Some(ts(20_000)), ts(5_000))
            .unwrap()
    );
    assert_eq!(
        ws.chat("chat-1").unwrap().unwrap().sleep.unwrap().woke_at,
        None
    );
    assert!(ws.set_chat_sleep("chat-1", None, ts(6_000)).unwrap());
    assert_eq!(ws.chat("chat-1").unwrap().unwrap().sleep, None);
    assert!(
        !ws.set_chat_sleep("missing", Some(ts(9_000)), ts(1_000))
            .unwrap()
    );
}

#[test]
fn a_sleep_set_on_one_device_and_a_wake_on_its_host_both_land() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_chat(&chat("chat-1", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(
        viewer
            .set_chat_sleep("chat-1", Some(ts(90_000)), ts(1_000))
            .unwrap()
    );
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(
        host.chat("chat-1").unwrap().unwrap().sleep.unwrap().until,
        ts(90_000)
    );
    // (Later than the sleep, as a wake always is: the same millisecond
    // settles by device, and "viewer" would take the tie.)
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(host.wake_chat("chat-1", ts(2_000)).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    let seen = viewer.chat("chat-1").unwrap().unwrap().sleep.unwrap();
    assert_eq!((seen.until, seen.woke_at), (ts(90_000), Some(ts(2_000))));
}

#[test]
fn a_wait_replicates_and_an_unreadable_one_costs_only_the_wait() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    let mut row = session("chat", "host", SessionStatus::Idle);
    row.waiting = Some(zeron_proto::SessionWaiting {
        since: ts(3_000),
        on: vec![zeron_proto::WaitingOn::runtime(
            "bn1",
            zeron_proto::WaitingKind::Agent,
            "Review the diff",
        )],
    });
    host.upsert_session(&row).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.read_sessions().unwrap(), vec![row.clone()]);

    // A newer peer's shape this build can't read: the row stays, waitless.
    host.write(
        KIND_SESSIONS,
        "chat",
        OpKind::Update,
        fields([("waiting", json!({ "since": "soon" }))]),
    );
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    let read = viewer.read_sessions().unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].waiting, None);
}

// ── a repository's name and icon, on every copy ─────────────────────────────

const REPOSITORY: &str = "commit:root1";

/// A copy of a repository as its owner adds it: created, then stamped.
fn add_copy(doc: &mut RegistryDoc, id: &str, path: &str, repository: Option<&str>) {
    let device = doc.device_id().to_owned();
    doc.upsert_space(&space(id, &device, path)).unwrap();
    doc.set_space_git(id, true, None, repository, None, ts(2_000))
        .unwrap();
}

fn shown_name(doc: &RegistryDoc, id: &str) -> String {
    doc.space(id)
        .unwrap()
        .expect("the row")
        .display_name()
        .to_owned()
}

fn rocket() -> zeron_proto::SpaceIcon {
    zeron_proto::SpaceIcon {
        emoji: Some("🚀".into()),
        image: None,
        hue: Some("violet".into()),
    }
}

fn shown_emoji(doc: &RegistryDoc, id: &str) -> Option<String> {
    doc.space(id)
        .unwrap()
        .expect("the row")
        .icon
        .and_then(|icon| icon.emoji)
}

/// A copy already in the registry from before look rows: written at
/// `created_ms`, with what its device chose on each field's own clock.
fn existing_copy(
    doc: &mut RegistryDoc,
    id: &str,
    device: &str,
    path: &str,
    created_ms: i64,
    name: Option<(&str, i64)>,
    icon: Option<(&str, i64)>,
) {
    let mut set = fields([
        ("id", json!(id)),
        ("deviceId", json!(device)),
        ("path", json!(path)),
        ("repositoryId", json!(REPOSITORY)),
        ("createdAt", json!(1_500)),
    ]);
    let mut clocks = BTreeMap::new();
    if let Some((name, ms)) = name {
        set.insert("name".into(), json!(name));
        clocks.insert("name".to_owned(), encode_hlc(ms, 0, device));
    }
    if let Some((emoji, ms)) = icon {
        set.insert("icon".into(), json!({ "emoji": emoji }));
        clocks.insert("icon".to_owned(), encode_hlc(ms, 0, device));
    }
    doc.enqueue_ops(vec![RowOp {
        kind: KIND_SPACES.into(),
        id: id.into(),
        op: OpKind::Upsert,
        set: Some(set),
        hlc: encode_hlc(created_ms, 0, device),
        clocks: Some(clocks),
    }]);
}

#[test]
fn a_rename_on_one_device_shows_on_every_copy_of_the_repository() {
    let mut server = HashMap::new();
    let mut seq = 0;
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    add_copy(&mut a, "sp-a", "/home/a/flint", Some(REPOSITORY));
    add_copy(&mut b, "sp-b", "/Users/b/flint-copy", Some(REPOSITORY));
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(
        shown_name(&a, "sp-b"),
        "flint-copy",
        "no choice yet: its own folder"
    );

    assert!(a.rename_space("sp-a", Some("Flint")).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for doc in [&a, &b] {
        assert_eq!(shown_name(doc, "sp-a"), "Flint");
        assert_eq!(shown_name(doc, "sp-b"), "Flint");
        assert!(
            doc.read_spaces()
                .unwrap()
                .iter()
                .all(|s| s.name.as_deref() == Some("Flint"))
        );
    }

    // Set from the other copy, on a later clock, it moves back the other way.
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(b.rename_space("sp-b", Some("Flint 2")).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(shown_name(&a, "sp-a"), "Flint 2");

    // Cleared, each copy is its own folder again.
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(a.rename_space("sp-a", None).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    assert_eq!(shown_name(&b, "sp-a"), "flint");
    assert_eq!(shown_name(&b, "sp-b"), "flint-copy");
}

#[test]
fn an_icon_set_on_one_device_shows_on_every_copy_and_clears_for_all() {
    let mut server = HashMap::new();
    let mut seq = 0;
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    add_copy(&mut a, "sp-a", "/home/a/flint", Some(REPOSITORY));
    add_copy(&mut b, "sp-b", "/Users/b/flint", Some(REPOSITORY));
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);

    assert!(b.set_space_icon("sp-b", Some(&rocket())).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for doc in [&a, &b] {
        assert_eq!(doc.space("sp-a").unwrap().unwrap().icon, Some(rocket()));
        assert_eq!(doc.space("sp-b").unwrap().unwrap().icon, Some(rocket()));
    }

    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(a.set_space_icon("sp-a", None).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
    for doc in [&a, &b] {
        assert_eq!(shown_emoji(doc, "sp-a"), None);
        assert_eq!(shown_emoji(doc, "sp-b"), None);
    }
}

#[test]
fn a_device_adding_the_repository_later_inherits_both() {
    let mut server = HashMap::new();
    let mut seq = 0;
    let mut a = RegistryDoc::new("dev-a");
    add_copy(&mut a, "sp-a", "/home/a/flint", Some(REPOSITORY));
    server_round(&mut server, &mut seq, &mut [&mut a]);
    a.rename_space("sp-a", Some("Flint")).unwrap();
    a.set_space_icon("sp-a", Some(&rocket())).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a]);

    // Joins well after, and its own create writes `name: null` on a newer
    // clock than the rename: that is no clear.
    std::thread::sleep(std::time::Duration::from_millis(2));
    let mut c = RegistryDoc::new("dev-c");
    c.apply_state(seq, true, 0, server.values().cloned().collect());
    add_copy(&mut c, "sp-c", "/srv/flint-three", Some(REPOSITORY));
    assert_eq!(shown_name(&c, "sp-c"), "Flint");
    assert_eq!(shown_emoji(&c, "sp-c").as_deref(), Some("🚀"));
    server_round(&mut server, &mut seq, &mut [&mut a, &mut c]);
    assert_eq!(
        shown_name(&a, "sp-a"),
        "Flint",
        "the newcomer changes nobody"
    );
    assert_eq!(shown_name(&a, "sp-c"), "Flint");
    assert_eq!(shown_emoji(&a, "sp-a").as_deref(), Some("🚀"));
}

#[test]
fn a_copy_stamped_after_it_was_named_joins_with_its_choice() {
    let mut doc = RegistryDoc::new("dev-a");
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    doc.upsert_space(&space("sp-b", "dev-a", "/b/flint"))
        .unwrap();
    doc.rename_space("sp-b", Some("Named early")).unwrap();
    assert_eq!(shown_name(&doc, "sp-a"), "flint", "not known as a copy yet");
    doc.set_space_git("sp-b", true, None, Some(REPOSITORY), None, ts(2_000))
        .unwrap();
    assert_eq!(shown_name(&doc, "sp-a"), "Named early");
}

#[test]
fn copies_that_already_disagree_settle_on_the_most_recently_set() {
    // Whatever order the rows arrive in, on any reader.
    let mut one = RegistryDoc::new("reader-1");
    existing_copy(
        &mut one,
        "sp-a",
        "dev-a",
        "/a/flint",
        1_000_000_000_000,
        Some(("Older", 1_000_000_000_100)),
        Some(("🆕", 1_000_000_000_400)),
    );
    existing_copy(
        &mut one,
        "sp-b",
        "dev-b",
        "/b/flint",
        1_000_000_000_000,
        Some(("Newer", 1_000_000_000_300)),
        Some(("🐢", 1_000_000_000_200)),
    );
    let mut two = RegistryDoc::new("reader-2");
    existing_copy(
        &mut two,
        "sp-b",
        "dev-b",
        "/b/flint",
        1_000_000_000_000,
        Some(("Newer", 1_000_000_000_300)),
        Some(("🐢", 1_000_000_000_200)),
    );
    existing_copy(
        &mut two,
        "sp-a",
        "dev-a",
        "/a/flint",
        1_000_000_000_000,
        Some(("Older", 1_000_000_000_100)),
        Some(("🆕", 1_000_000_000_400)),
    );
    for doc in [&one, &two] {
        for id in ["sp-a", "sp-b"] {
            // Each field on its own clock: the name from one, the icon from the other.
            assert_eq!(shown_name(doc, id), "Newer");
            assert_eq!(shown_emoji(doc, id).as_deref(), Some("🆕"));
        }
    }

    // And a choice made now beats them all.
    assert!(one.rename_space("sp-a", Some("Now")).unwrap());
    assert_eq!(shown_name(&one, "sp-b"), "Now");
}

#[test]
fn a_name_written_only_at_creation_is_no_choice_unless_it_says_something() {
    // (A create naming the row after its folder, on a newer clock than the
    // real rename: the rename stands.)
    let mut doc = RegistryDoc::new("reader");
    existing_copy(
        &mut doc,
        "sp-a",
        "dev-a",
        "/a/flint",
        1_000_000_000_000,
        Some(("Chosen", 1_000_000_000_100)),
        None,
    );
    let mut folder = space("sp-b", "dev-b", "/b/flint");
    folder.name = Some("flint".into());
    folder.repository_id = Some(REPOSITORY.into());
    doc.upsert_space(&folder).unwrap();
    assert_eq!(shown_name(&doc, "sp-b"), "Chosen");

    // A name migrated from before the registry shares one clock with its row,
    // and is someone's choice: it still counts.
    let mut doc = RegistryDoc::new("reader");
    let migrated = encode_hlc(1_000_000_000_500, 0, "migration");
    doc.enqueue_ops(vec![RowOp {
        kind: KIND_SPACES.into(),
        id: "sp-m".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("sp-m")),
            ("deviceId", json!("dev-m")),
            ("path", json!("/m/flint")),
            ("name", json!("Migrated")),
            ("repositoryId", json!(REPOSITORY)),
            ("createdAt", json!(1_500)),
        ])),
        hlc: migrated,
        clocks: None,
    }]);
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    assert_eq!(shown_name(&doc, "sp-a"), "Migrated");
}

#[test]
fn local_and_folder_projects_keep_their_own_name_and_icon() {
    let mut server = HashMap::new();
    let mut seq = 0;
    let local = Some("local:abc");
    let mut a = RegistryDoc::new("dev-a");
    let mut b = RegistryDoc::new("dev-b");
    add_copy(&mut a, "local-a", "/a/scratch", local);
    add_copy(&mut b, "local-b", "/b/scratch", local);
    a.upsert_space(&space("folder-a", "dev-a", "/a/notes"))
        .unwrap();
    b.upsert_space(&space("folder-b", "dev-b", "/b/notes"))
        .unwrap();
    a.rename_space("local-a", Some("Mine")).unwrap();
    a.set_space_icon("local-a", Some(&rocket())).unwrap();
    a.rename_space("folder-a", Some("My notes")).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);

    for doc in [&a, &b] {
        assert_eq!(
            shown_name(doc, "local-a"),
            "Mine",
            "shown everywhere, as ever"
        );
        assert_eq!(shown_emoji(doc, "local-a").as_deref(), Some("🚀"));
        assert_eq!(shown_name(doc, "local-b"), "scratch");
        assert_eq!(shown_emoji(doc, "local-b"), None);
        assert_eq!(shown_name(doc, "folder-a"), "My notes");
        assert_eq!(shown_name(doc, "folder-b"), "notes");
    }
}

#[test]
fn an_older_engine_writing_only_its_own_row_still_reaches_every_copy() {
    let mut doc = RegistryDoc::new("dev-a");
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    add_copy(&mut doc, "sp-b", "/b/flint", Some(REPOSITORY));
    assert!(doc.rename_space("sp-a", Some("From a new engine")).unwrap());
    doc.set_space_icon("sp-a", Some(&rocket())).unwrap();

    // What 0.2.126 (or a Cloud runner, refused the look row) writes.
    std::thread::sleep(std::time::Duration::from_millis(2));
    doc.write(
        KIND_SPACES,
        "sp-b",
        OpKind::Update,
        fields([("name", json!("From an old engine"))]),
    );
    assert_eq!(shown_name(&doc, "sp-a"), "From an old engine");

    // Its clear is a clock on its own row too, and only a later one.
    std::thread::sleep(std::time::Duration::from_millis(2));
    doc.write(
        KIND_SPACES,
        "sp-b",
        OpKind::Update,
        fields([("icon", Value::Null)]),
    );
    assert_eq!(shown_emoji(&doc, "sp-a"), None);
}

#[test]
fn an_older_engine_still_reads_the_name_and_icon_on_the_row_they_were_set_on() {
    // It reads a Space's row and nothing else, so the row a device changed
    // carries the change, and no other copy's row is touched.
    let mut doc = RegistryDoc::new("dev-a");
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    add_copy(&mut doc, "sp-b", "/b/flint", Some(REPOSITORY));
    let before = doc.overlay_row(KIND_SPACES, "sp-b").unwrap();
    doc.rename_space("sp-a", Some("Flint")).unwrap();
    doc.set_space_icon("sp-a", Some(&rocket())).unwrap();

    let own = doc.overlay_row(KIND_SPACES, "sp-a").unwrap();
    assert_eq!(own.fields.get("name"), Some(&json!("Flint")));
    assert_eq!(own.fields.get("icon"), Some(&json!(rocket())));
    assert_eq!(doc.overlay_row(KIND_SPACES, "sp-b").unwrap(), before);
}

#[test]
fn a_look_outlives_a_deleted_copy_and_comes_back_with_the_next() {
    let mut doc = RegistryDoc::new("dev-a");
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    doc.rename_space("sp-a", Some("Flint")).unwrap();
    doc.delete_space("sp-a").unwrap();
    assert!(doc.read_spaces().unwrap().is_empty());
    add_copy(&mut doc, "sp-b", "/b/flint", Some(REPOSITORY));
    assert_eq!(shown_name(&doc, "sp-b"), "Flint");
}

#[test]
fn an_unreadable_look_never_loses_a_project_row() {
    let mut doc = RegistryDoc::new("dev-a");
    add_copy(&mut doc, "sp-a", "/a/flint", Some(REPOSITORY));
    doc.rename_space("sp-a", Some("Flint")).unwrap();
    doc.set_space_icon("sp-a", Some(&rocket())).unwrap();
    // A later writer's values this build can't read: every look row replaced.
    std::thread::sleep(std::time::Duration::from_millis(2));
    for row in doc.overlay_rows("repositoryLooks") {
        doc.write(
            &row.kind,
            &row.id,
            OpKind::Update,
            fields([("name", json!(7)), ("icon", json!("🚀"))]),
        );
    }
    assert_eq!(doc.read_spaces().unwrap().len(), 1);
    assert_eq!(shown_name(&doc, "sp-a"), "Flint");
    assert_eq!(shown_emoji(&doc, "sp-a").as_deref(), Some("🚀"));

    // Nothing readable left at all: no icon, and still the row.
    doc.write(
        KIND_SPACES,
        "sp-a",
        OpKind::Update,
        fields([("icon", json!({ "image": "file:///etc/passwd" }))]),
    );
    assert_eq!(doc.read_spaces().unwrap().len(), 1);
    assert_eq!(shown_emoji(&doc, "sp-a"), None);
}

/// The publish path reconciles pins against the chats `read_all` already
/// read: same outcome as the self-reading form, and the lists `read_all`
/// returns are the same before and after (pins live in other rows).
#[test]
fn sidebar_reconcile_with_read_chats_matches_and_leaves_lists_alone() {
    let build = || {
        let mut doc = RegistryDoc::new("desktop");
        pin_sessions(&mut doc, &["live", "archived", "deleted"]);
        let mut archived = chat("archived", "desktop");
        archived.archived = true;
        doc.upsert_chat(&archived).unwrap();
        doc.delete_chat("deleted").unwrap();
        doc
    };
    let mut reference = build();
    let mut publishing = build();
    let before = publishing.read_all().unwrap();
    for authoritative in [false, true, true] {
        let expected = reference.reconcile_sidebar_pins(authoritative).unwrap();
        let state = publishing.read_all().unwrap();
        let got = publishing
            .reconcile_sidebar_pins_with(authoritative, state.chats.iter().map(|c| c.id.as_str()))
            .unwrap();
        assert_eq!(got, expected);
        assert_eq!(
            publishing.sidebar_preferences(),
            reference.sidebar_preferences()
        );
    }
    assert_eq!(
        publishing.sidebar_preferences().unwrap().pinned_session_ids,
        ["live", "archived"]
    );
    assert_eq!(publishing.read_all().unwrap(), before);
}

/// Every kind of mutation, in random order, with typed reads after each:
/// the read cache (row_cache) must match a full read every time. In debug
/// builds each cached read checks itself against a full one, so a mutation
/// path that forgets to record its rows panics here.
#[test]
fn cached_reads_match_full_reads_under_every_mutation() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let statuses = [
        SessionStatus::Idle,
        SessionStatus::Working,
        SessionStatus::AwaitingInput,
    ];
    let mut doc = RegistryDoc::new("host");
    // A second replica stands in for the server: its pending ops become
    // authoritative rows for `doc`.
    let mut other = RegistryDoc::new("peer");
    let mut server_seq = 0u64;
    let mut local_only = false;
    for step in 0..3_000 {
        let id = format!("c{}", next(24));
        match next(11) {
            0 => doc.upsert_chat(&chat(&id, "host")).unwrap(),
            1 => {
                doc.rename_chat(&id, &format!("title {step}")).unwrap();
            }
            2 => {
                doc.delete_chat(&id).unwrap();
            }
            3 => doc
                .upsert_session(&session(&id, "host", statuses[next(3) as usize]))
                .unwrap(),
            4 => {
                // The server acks the oldest pushed batch.
                let pushed = doc.take_pushable();
                if let Some(batch) = pushed.first() {
                    server_seq += 1;
                    doc.ack_batch(&batch.batch, server_seq, batch.ops.len() as u64);
                }
            }
            5 | 6 => {
                // A peer's writes arrive as authoritative rows.
                if next(2) == 0 {
                    other.upsert_chat(&chat(&id, "peer")).unwrap();
                } else {
                    other
                        .upsert_session(&session(&id, "peer", statuses[next(3) as usize]))
                        .unwrap();
                }
                let rows: Vec<RegistryRow> = other
                    .take_pushable()
                    .iter()
                    .flat_map(|b| &b.ops)
                    .filter_map(|op| apply_op(None, op).0)
                    .collect();
                server_seq += 1;
                let _ = doc.apply_rows(server_seq, rows);
            }
            7 => {
                // A full state frame: the peer's rows replace ours.
                let rows: Vec<RegistryRow> = other
                    .read_chats()
                    .unwrap()
                    .iter()
                    .map(|c| {
                        let mut row = RegistryRow {
                            kind: KIND_CHATS.into(),
                            id: c.id.clone(),
                            seq: server_seq,
                            deleted: false,
                            del_hlc: None,
                            fields: Default::default(),
                            clocks: Default::default(),
                        };
                        row.fields.insert("id".into(), json!(c.id));
                        row.fields.insert("deviceId".into(), json!(c.device_id));
                        row.fields
                            .insert("createdAt".into(), json!(c.created_at.timestamp_millis()));
                        row
                    })
                    .collect();
                server_seq += 1;
                let _ = doc.apply_state(server_seq, next(2) == 0, 0, rows);
            }
            8 => {
                local_only = !local_only;
                doc.set_local_only(local_only);
            }
            9 => doc.mark_disconnected(),
            _ => {
                doc.set_chat_archived(&id, next(2) == 0).unwrap();
            }
        }
        if next(3) > 0 {
            // Reads in between steps (some steps stack before a read).
            doc.read_chats().unwrap();
            doc.read_sessions().unwrap();
            doc.read_devices().unwrap();
        }
    }
    doc.read_chats().unwrap();
    doc.read_sessions().unwrap();
}

/// A steady stream of session-status changes re-parses only the session
/// that changed, and no chat row: a full read on every change (hundreds of
/// rows each) must not come back.
#[test]
fn a_session_status_stream_parses_only_the_rows_that_changed() {
    let mut doc = RegistryDoc::new("host");
    doc.set_local_only(true);
    for i in 0..300 {
        doc.upsert_chat(&chat(&format!("c{i}"), "host")).unwrap();
        doc.upsert_session(&session(&format!("c{i}"), "host", SessionStatus::Idle))
            .unwrap();
    }
    // Warm: the first reads parse everything once.
    doc.read_chats().unwrap();
    doc.read_sessions().unwrap();
    let chats_version = doc.kind_version(KIND_CHATS);
    let statuses = [SessionStatus::Working, SessionStatus::Idle];
    let before = doc.rows_parsed();
    for turn in 0..200 {
        let id = format!("c{}", turn % 5);
        doc.upsert_session(&session(&id, "host", statuses[turn % 2]))
            .unwrap();
        let sessions = doc.read_sessions().unwrap();
        assert_eq!(sessions.len(), 300);
    }
    let parsed = doc.rows_parsed() - before;
    // Tests also run a full check per read; that one isn't counted.
    assert!(
        parsed <= 200,
        "{parsed} rows parsed for 200 one-row changes"
    );
    assert_eq!(
        doc.kind_version(KIND_CHATS),
        chats_version,
        "a session change counted as a chat change"
    );
}

fn same_replica(a: &RegistryDoc, b: &RegistryDoc) {
    assert_eq!(a.read_chats().unwrap(), b.read_chats().unwrap());
    assert_eq!(a.read_sessions().unwrap(), b.read_sessions().unwrap());
    assert_eq!(a.read_devices().unwrap(), b.read_devices().unwrap());
    assert_eq!(a.cursor(), b.cursor());
    // A load coalesces the queued writes (nothing is in flight after one),
    // as a whole-snapshot load always has: compare what they show and that
    // something still waits to be pushed, not the op count.
    assert_eq!(a.pending_len() == 0, b.pending_len() == 0);
}

/// A whole save, then deltas of what changed: loading them gives back the
/// same replica, rows, cursor and pending writes alike.
#[test]
fn a_registry_saved_as_deltas_loads_back_the_same() {
    let mut doc = RegistryDoc::new("host");
    let mut peer = RegistryDoc::new("peer");
    for i in 0..50 {
        doc.upsert_chat(&chat(&format!("c{i}"), "host")).unwrap();
    }
    let base = doc.to_bytes().unwrap();
    doc.mark_saved();
    let mut deltas = Vec::new();
    for step in 0..60u64 {
        let id = format!("c{}", step % 7);
        match step % 4 {
            0 => doc
                .upsert_session(&session(&id, "host", SessionStatus::Working))
                .unwrap(),
            1 => {
                doc.rename_chat(&id, &format!("t{step}")).unwrap();
            }
            2 => {
                peer.upsert_session(&session(&format!("p{step}"), "peer", SessionStatus::Idle))
                    .unwrap();
                let rows: Vec<RegistryRow> = peer
                    .take_pushable()
                    .iter()
                    .flat_map(|b| &b.ops)
                    .filter_map(|op| apply_op(None, op).0)
                    .collect();
                let _ = doc.apply_rows(step + 1, rows);
            }
            _ => {
                if let Some(batch) = doc.take_pushable().first() {
                    doc.ack_batch(&batch.batch.clone(), step, batch.ops.len() as u64);
                }
            }
        }
        deltas.push(doc.delta_bytes().unwrap().expect("incremental"));
        doc.mark_saved();
    }
    let (loaded, clean) = RegistryDoc::from_saved(&base, &deltas, &[], "host").unwrap();
    assert!(clean);
    same_replica(&doc, &loaded);
}

/// One session-status change is one row in a delta, not the registry.
#[test]
fn a_session_status_change_saves_one_row_not_the_registry() {
    let mut doc = RegistryDoc::new("host");
    doc.set_local_only(true);
    for i in 0..300 {
        doc.upsert_chat(&chat(&format!("c{i}"), "host")).unwrap();
        doc.upsert_session(&session(&format!("c{i}"), "host", SessionStatus::Idle))
            .unwrap();
    }
    let whole = doc.to_bytes().unwrap().len();
    doc.mark_saved();
    let statuses = [SessionStatus::Working, SessionStatus::Idle];
    for turn in 0..100 {
        doc.upsert_session(&session(
            &format!("c{}", turn % 5),
            "host",
            statuses[turn % 2],
        ))
        .unwrap();
        let delta = doc.delta_bytes().unwrap().expect("incremental").len();
        assert!(
            delta < 2_000,
            "a one-row change saved {delta} B (whole registry {whole} B)"
        );
        doc.mark_saved();
    }
    assert!(whole > 100_000, "fixture too small: {whole} B");
}

/// A full state replace changes every row: only a whole save records it.
#[test]
fn a_full_replace_needs_a_whole_save() {
    let mut doc = RegistryDoc::new("host");
    doc.upsert_chat(&chat("c1", "host")).unwrap();
    doc.mark_saved();
    let _ = doc.apply_state(5, true, 0, Vec::new());
    assert!(doc.delta_bytes().unwrap().is_none());
    doc.mark_saved();
    doc.upsert_chat(&chat("c2", "host")).unwrap();
    assert!(doc.delta_bytes().unwrap().is_some());
}

/// A delta that doesn't decode ends the chain: what follows contributes its
/// pending writes (nothing else holds them), not its rows or cursor, and
/// the load says the next save should be whole.
#[test]
fn a_broken_delta_chain_keeps_its_pending_writes() {
    let mut doc = RegistryDoc::new("host");
    let base = doc.to_bytes().unwrap();
    doc.mark_saved();
    doc.upsert_chat(&chat("kept", "host")).unwrap();
    let first = doc.delta_bytes().unwrap().unwrap();
    doc.mark_saved();
    doc.upsert_chat(&chat("after", "host")).unwrap();
    let after = doc.delta_bytes().unwrap().unwrap();
    let (loaded, clean) =
        RegistryDoc::from_saved(&base, &[first, b"not json".to_vec(), after], &[], "host").unwrap();
    assert!(!clean);
    let ids: Vec<String> = loaded
        .read_chats()
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(
        ids,
        ["after", "kept"],
        "the pending write after the break was lost"
    );
}

#[test]
fn cloud_agent_choices_are_kept_per_field_and_written_only_when_changed() {
    let mut doc = RegistryDoc::new("desktop");
    assert_eq!(
        doc.cloud_agent_choices("codex"),
        CloudAgentChoices::default()
    );
    doc.set_cloud_agent_choice("codex", CloudAgentChoice::ZeronMcpOnly, true);
    doc.set_cloud_agent_choice("codex", CloudAgentChoice::CodeMode, false);
    let choices = doc.cloud_agent_choices("codex");
    assert_eq!(choices.zeron_mcp_only, Some(true));
    assert_eq!(choices.code_mode, Some(false));
    assert_eq!(choices.native_subagents, None, "never chosen: no choice");
    // The same choice again writes nothing.
    let pending = doc.pending_ops_len();
    doc.set_cloud_agent_choice("codex", CloudAgentChoice::ZeronMcpOnly, true);
    assert_eq!(doc.pending_ops_len(), pending);
    // Each is an upsert on the agent's row: a first one makes it.
    let ops: Vec<RowOp> = doc
        .take_pushable()
        .into_iter()
        .flat_map(|b| b.ops)
        .collect();
    assert!(
        ops.iter()
            .all(|op| op.kind == KIND_CLOUD_AGENTS && op.id == "codex" && op.op == OpKind::Upsert)
    );
    assert_eq!(doc.all_cloud_agent_choices().len(), 1);
}

#[test]
fn a_cloud_agent_choice_made_elsewhere_keeps_the_others() {
    let mut doc = RegistryDoc::new("cloud-1");
    // Made on the laptop: Claude Code with only Crosspond's servers.
    let row = applied(
        None,
        &RowOp {
        kind: KIND_CLOUD_AGENTS.into(),
        id: "claude-code".into(),
        op: OpKind::Upsert,
            set: Some(fields([
                ("zeronMcpOnly", json!(true)),
                ("codeMode", json!(true)),
            ])),
        hlc: hlc_by(10, "laptop"),
        clocks: None,
        },
    );
    assert!(doc.apply_rows(1, vec![row.clone()]));
    // Then, on the phone, Code Mode turned off alone.
    let row = applied(
        Some(&row),
        &RowOp {
        kind: KIND_CLOUD_AGENTS.into(),
        id: "claude-code".into(),
        op: OpKind::Upsert,
        set: Some(fields([("codeMode", json!(false))])),
        hlc: hlc_by(20, "phone"),
        clocks: None,
        },
    );
    assert!(doc.apply_rows(2, vec![row]));
    let choices = doc.cloud_agent_choices("claude-code");
    assert_eq!(choices.zeron_mcp_only, Some(true));
    assert_eq!(choices.code_mode, Some(false));
}

// ── a bot's linked projects ────────────────────────────────────────────────

fn bot_row(id: &str, device: &str) -> Bot {
    Bot {
        id: id.into(),
        name: "Ada".into(),
        device_id: device.into(),
        home: None,
        backend: BotBinding {
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
        },
        conversation_chat_id: None,
        projects: Vec::new(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        thread_limits: Default::default(),
        threads: Default::default(),
        decision_model: None,
        title_model: None,
        send_mode: None,
        tool_profile: Default::default(),
        development_workflow: true,
        created_at: ts(1_000),
        updated_at: None,
        archived_at: None,
    }
}

fn link(space_id: &str, role: Option<&str>) -> zeron_proto::BotProject {
    zeron_proto::BotProject {
        space_id: space_id.into(),
        role: role.map(str::to_owned),
        linked_at: ts(2_000),
    }
}

#[test]
fn a_bots_linked_projects_travel_with_its_row() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(
        viewer.read_bots().unwrap()[0].projects.is_empty(),
        "a row written before the links existed has none"
    );

    // Linked on the other device: the link is part of the row, so it arrives.
    assert!(
        viewer
            .set_bot_projects("ada", &[link("pond-space", Some("the engine"))])
            .unwrap()
    );
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    let read = host.bot("ada").unwrap().unwrap();
    assert_eq!(read.projects, vec![link("pond-space", Some("the engine"))]);
    assert!(read.links_project("pond-space"));
    assert_eq!(
        read.project_link("pond-space").unwrap().role.as_deref(),
        Some("the engine")
    );

    // Written whole: an update replaces the list rather than appending to it,
    // and an upsert with no links clears them (the row is re-asserted).
    // (A later millisecond, as a person's second edit always is: the same one
    // settles by device, and "viewer" would take the tie.)
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(
        host.set_bot_projects(
            "ada",
            &[
                link("pond-space", None),
                link("site-space", Some("the site"))
            ]
        )
        .unwrap()
    );
    assert_eq!(host.bot("ada").unwrap().unwrap().projects.len(), 2);
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    assert!(host.bot("ada").unwrap().unwrap().projects.is_empty());
    assert!(
        !host.set_bot_projects("nobody", &[]).unwrap(),
        "no such row"
    );
}

/// A bot's own thread limits travel with its row (issue #406), and a row
/// written before the setting existed reads as "nothing overridden here".
#[test]
fn a_bots_thread_limits_travel_with_its_row() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(
        viewer.bot("ada").unwrap().unwrap().thread_limits,
        zeron_proto::BotThreadLimits::default(),
        "a row written before the limits existed overrides nothing"
    );

    // Set on the other device: the limits are part of the row, so they arrive.
    let limits = zeron_proto::BotThreadLimits {
        open_per_bot: None,
        max_per_task: Some(30),
    };
    assert!(viewer.set_bot_thread_limits("ada", &limits).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(host.bot("ada").unwrap().unwrap().thread_limits, limits);

    // Written whole: an update replaces both caps, and an upsert with none
    // clears them (the row is re-asserted).
    std::thread::sleep(std::time::Duration::from_millis(3));
    let only_open = zeron_proto::BotThreadLimits {
        open_per_bot: Some(9),
        max_per_task: None,
    };
    assert!(host.set_bot_thread_limits("ada", &only_open).unwrap());
    assert_eq!(host.bot("ada").unwrap().unwrap().thread_limits, only_open);
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    assert_eq!(
        host.bot("ada").unwrap().unwrap().thread_limits,
        zeron_proto::BotThreadLimits::default()
    );
    assert!(
        !host.set_bot_thread_limits("nobody", &limits).unwrap(),
        "no such row"
    );
}

/// What a mid-turn message does travels with the bot's row (issue #428), and
/// a row written before the setting existed reads as "nothing chosen here" —
/// the device's default, then the built-in Steer.
#[test]
fn a_bots_send_mode_travels_with_its_row_and_clears_back_to_the_device() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(
        viewer.bot("ada").unwrap().unwrap().send_mode,
        None,
        "a row written before the setting existed chooses nothing"
    );

    // Chosen on the other device: part of the row, so it arrives.
    assert!(
        viewer
            .set_bot_send_mode("ada", Some(zeron_proto::SendMode::Steer))
            .unwrap()
    );
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(
        host.bot("ada").unwrap().unwrap().send_mode,
        Some(zeron_proto::SendMode::Steer)
    );

    // `None` hands the choice back to the device, and an upsert re-asserts the
    // whole row (a bot with nothing chosen keeps nothing).
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(
        host.set_bot_send_mode("ada", Some(zeron_proto::SendMode::Queue))
            .unwrap()
    );
    assert_eq!(
        host.bot("ada").unwrap().unwrap().send_mode,
        Some(zeron_proto::SendMode::Queue)
    );
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(host.set_bot_send_mode("ada", None).unwrap());
    assert_eq!(host.bot("ada").unwrap().unwrap().send_mode, None);
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(
        host.set_bot_send_mode("ada", Some(zeron_proto::SendMode::Steer))
            .unwrap()
    );
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    assert_eq!(host.bot("ada").unwrap().unwrap().send_mode, None);
    assert!(
        !host
            .set_bot_send_mode("nobody", Some(zeron_proto::SendMode::Steer))
            .unwrap(),
        "no such row"
    );
}

/// Issue #659: a bot row written before `toolProfile` existed loads with the
/// default core-only profile (no optional categories), and a written profile
/// travels with the row and clears back to default.
#[test]
fn a_legacy_bot_row_without_tool_profile_reads_as_default_and_profile_round_trips() {
    let mut doc = RegistryDoc::new("dev-a");
    let legacy_bot = RowOp {
        kind: KIND_BOTS.into(),
        id: "ada".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("ada")),
            ("name", json!("Ada")),
            ("deviceId", json!("dev-a")),
            ("backend", json!({ "harness": "mock", "model": "mock-1" })),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let _ = doc.apply_rows(1, vec![applied(None, &legacy_bot)]);
    let read = doc.bot("ada").unwrap().expect("legacy bot row loads");
    assert!(read.tool_profile.is_default());
    for category in zeron_proto::ZeronToolCategory::ALL {
        assert!(!read.tool_profile.allows(category), "{category:?} stays off");
    }

    let themes =
        zeron_proto::BotToolProfile::with_categories(&[zeron_proto::ZeronToolCategory::Themes]);
    assert!(doc.set_bot_tool_profile("ada", &themes).unwrap());
    assert_eq!(doc.bot("ada").unwrap().unwrap().tool_profile, themes);
    assert!(doc
        .set_bot_tool_profile("ada", &zeron_proto::BotToolProfile::full())
        .unwrap());
    assert!(doc
        .bot("ada")
        .unwrap()
        .unwrap()
        .tool_profile
        .allows(zeron_proto::ZeronToolCategory::Plugins));
    assert!(doc
        .set_bot_tool_profile("ada", &zeron_proto::BotToolProfile::default())
        .unwrap());
    assert!(doc.bot("ada").unwrap().unwrap().tool_profile.is_default());
    assert!(!doc.set_bot_tool_profile("nobody", &themes).unwrap());
}

/// Issue #999: a bot row written before `developmentWorkflow` existed reads as
/// enabled, so every existing seeded home keeps offering `development`; the
/// setting travels with the row, and turning it back on restores the default.
#[test]
fn a_legacy_bot_row_without_development_workflow_reads_as_enabled_and_round_trips() {
    let mut doc = RegistryDoc::new("dev-a");
    let legacy_bot = RowOp {
        kind: KIND_BOTS.into(),
        id: "ada".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("ada")),
            ("name", json!("Ada")),
            ("deviceId", json!("dev-a")),
            ("backend", json!({ "harness": "mock", "model": "mock-1" })),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let _ = doc.apply_rows(1, vec![applied(None, &legacy_bot)]);
    let read = doc.bot("ada").unwrap().expect("legacy bot row loads");
    assert!(
        read.development_workflow,
        "a row written before the setting existed still offers development"
    );

    let mut viewer = RegistryDoc::new("viewer");
    let mut host = RegistryDoc::new("host");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(viewer.bot("ada").unwrap().unwrap().development_workflow);

    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(host.set_bot_development_workflow("ada", false).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(
        !viewer.bot("ada").unwrap().unwrap().development_workflow,
        "turning it off travels with the bot row"
    );
    assert!(
        !host.set_bot_development_workflow("nobody", false).unwrap(),
        "no such row"
    );

    std::thread::sleep(std::time::Duration::from_millis(3));
    assert!(viewer.set_bot_development_workflow("ada", true).unwrap());
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(host.bot("ada").unwrap().unwrap().development_workflow);
}

/// A word this build has no mode for (a newer peer's, a hand edit) is not a
/// choice: the row still reads, with its send mode unset.
#[test]
fn a_send_mode_this_build_does_not_know_reads_as_unset() {
    let mut doc = RegistryDoc::new("host");
    let row = applied(
        None,
        &RowOp {
            kind: KIND_BOTS.into(),
            id: "ada".into(),
            op: OpKind::Upsert,
            set: Some(fields([
                ("id", json!("ada")),
                ("name", json!("Ada")),
                ("deviceId", json!("host")),
                ("backend", json!({ "harness": "mock" })),
                ("sendMode", json!("brake")),
            ])),
            hlc: hlc_by(20, "phone"),
            clocks: None,
        },
    );
    assert!(doc.apply_rows(1, vec![row]));
    let bot = doc.bot("ada").unwrap().unwrap();
    assert_eq!(bot.send_mode, None);
    assert_eq!(bot.name, "Ada", "the rest of the row is still read");
}

/// The account's role bindings travel like every other row (ADR 0046 §5,
/// issues #241, #310 and #365): one row per role, written by whichever device
/// the person is on, read back by the other — and they belong to the account,
/// not to any one bot's row.
#[test]
fn role_bindings_are_the_accounts_and_travel() {
    let mut host = RegistryDoc::new("host");
    let mut viewer = RegistryDoc::new("viewer");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let mut server = HashMap::new();
    let mut seq = 0;
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert!(viewer.role_bindings().is_empty(), "nothing bound yet");

    host.set_role_binding("reviewer", Some("ada-reviewer"))
        .unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    // The role as a template spells it, whatever the case: one answer per role.
    assert_eq!(
        viewer.role_subbot("reviewer"),
        Some("ada-reviewer".to_string())
    );
    assert_eq!(
        viewer.role_subbot(" Reviewer "),
        Some("ada-reviewer".to_string())
    );
    assert_eq!(viewer.role_subbot("implementer"), None);
    // A binding is the account's: the bot's own row names none of it.
    assert!(viewer.read_bots().unwrap()[0].projects.is_empty());
    assert_eq!(
        viewer.role_bindings(),
        vec![zeron_proto::RoleBinding {
            role: "reviewer".into(),
            subbot_id: "ada-reviewer".into(),
            bot_id: None,
            model: None,
        }]
    );

    // One row per role, so binding a second one adds a row rather than
    // replacing the first; writing a role again replaces its own answer.
    std::thread::sleep(std::time::Duration::from_millis(3));
    host.set_role_binding("implementer", Some("ada-impl"))
        .unwrap();
    host.set_role_binding("reviewer", Some("ada-critic"))
        .unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(
        viewer.role_subbot("reviewer"),
        Some("ada-critic".to_string())
    );
    assert_eq!(
        viewer.role_subbot("implementer"),
        Some("ada-impl".to_string())
    );
    assert_eq!(viewer.role_bindings().len(), 2);

    // Clearing a role removes its row; clearing one nobody bound writes nothing.
    std::thread::sleep(std::time::Duration::from_millis(3));
    host.set_role_binding("reviewer", None).unwrap();
    host.set_role_binding("composer", None).unwrap();
    server_round(&mut server, &mut seq, &mut [&mut host, &mut viewer]);
    assert_eq!(viewer.role_subbot("reviewer"), None);
    assert_eq!(viewer.role_bindings().len(), 1);
}

/// A bot's own override of one workflow role (issue #387): it is the same role
/// key, one scope narrower, so the bot's implementer can run another model
/// while every other bot keeps the account's answer — and the two facts of a
/// row (who acts, what it runs) are written and cleared apart.
#[test]
fn a_bot_overrides_one_role_without_touching_another_bot() {
    let mut host = RegistryDoc::new("host");
    let account_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("account-model".into()),
        reasoning: None,
    };
    let ada_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("ada-model".into()),
        reasoning: None,
    };
    host.write_role_binding(
        None,
        "implementer",
        Some(Some("shared-impl")),
        Some(Some(&account_model)),
    )
    .unwrap();
    host.write_role_binding(
        Some("ada"),
        "implementer",
        None,
        Some(Some(&ada_model)),
    )
    .unwrap();

    // The account's row and Ada's are two rows of one role, each in its scope.
    assert_eq!(host.account_role_binding("implementer").unwrap().subbot_id, "shared-impl");
    assert_eq!(
        host.account_role_binding("implementer").unwrap().model.as_ref().unwrap().model.as_deref(),
        Some("account-model")
    );
    let over = host.bot_role_binding("ada", "implementer").unwrap();
    assert_eq!(over.model.as_ref().unwrap().model.as_deref(), Some("ada-model"));
    assert!(over.subbot_id.is_empty(), "a model-only override names no subbot");
    assert!(host.bot_role_binding("bob", "implementer").is_none());
    // The id is `(bot, role)`, lower-cased, so case variants land on one row.
    assert_eq!(crate::registry::role_binding_id(Some("Ada"), " Implementer "), "ada/implementer");
    assert_eq!(crate::registry::role_binding_id(None, "Implementer"), "implementer");

    // Clearing the model hands the role back to the layer below and keeps the
    // bot's identity; clearing the identity leaves the account's to answer.
    host.set_role_model(Some("ada"), "implementer", None).unwrap();
    assert!(host.bot_role_binding("ada", "implementer").is_none());
    assert_eq!(
        host.account_role_binding("implementer").unwrap().model.as_ref().unwrap().model.as_deref(),
        Some("account-model")
    );
    host.write_role_binding(Some("ada"), "implementer", Some(Some("ada-impl")), None)
        .unwrap();
    assert_eq!(host.bot_role_binding("ada", "implementer").unwrap().subbot_id, "ada-impl");
    assert!(host.bot_role_binding("ada", "implementer").unwrap().model.is_none());
    // A clear of a row nobody wrote is not a write.
    let before = host.role_bindings().len();
    host.set_role_model(Some("bob"), "reviewer", None).unwrap();
    assert_eq!(host.role_bindings().len(), before);
}

/// Issue #641: the account role bindings are creation seeds, and a one-shot
/// snapshot copies each seed onto every existing bot's own row — filling only
/// the facts a bot did not already override. Afterwards the account rows can
/// change or be cleared without touching an existing bot, and a later launch
/// does not re-seed a bot the person deliberately cleared.
#[test]
fn account_role_bindings_are_snapshotted_onto_existing_bots_once() {
    let mut host = RegistryDoc::new("host");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    host.upsert_bot(&bot_row("bob", "host")).unwrap();
    let account_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("account-model".into()),
        reasoning: None,
    };
    let ada_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("ada-model".into()),
        reasoning: None,
    };
    host.write_role_binding(
        None,
        "implementer",
        Some(Some("shared-impl")),
        Some(Some(&account_model)),
    )
    .unwrap();
    host.write_role_binding(Some("ada"), "implementer", None, Some(Some(&ada_model)))
        .unwrap();
    assert_eq!(host.migrate_account_role_bindings_to_bots(), 2);
    assert_eq!(host.migrate_account_role_bindings_to_bots(), 0);
    let ada = host.bot_role_binding("ada", "implementer").unwrap();
    assert_eq!(ada.subbot_id, "shared-impl");
    assert_eq!(ada.model.as_ref().unwrap().model.as_deref(), Some("ada-model"));
    let bob = host.bot_role_binding("bob", "implementer").unwrap();
    assert_eq!(bob.subbot_id, "shared-impl");
    assert_eq!(bob.model.as_ref().unwrap().model.as_deref(), Some("account-model"));
    assert_eq!(host.account_role_binding("implementer").unwrap().subbot_id, "shared-impl");
    let other = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("other".into()),
        reasoning: None,
    };
    host.set_role_model(None, "implementer", Some(&other)).unwrap();
    assert_eq!(
        host.bot_role_binding("bob", "implementer")
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some("account-model")
    );
    host.upsert_bot(&bot_row("cy", "host")).unwrap();
    assert_eq!(host.copy_account_role_bindings_to_bot("cy"), 1);
    let cy = host.bot_role_binding("cy", "implementer").unwrap();
    assert_eq!(cy.model.as_ref().unwrap().model.as_deref(), Some("other"));
    host.write_role_binding(Some("bob"), "implementer", Some(None), Some(None))
        .unwrap();
    assert!(host.bot_role_binding("bob", "implementer").is_none());
    assert_eq!(host.migrate_account_role_bindings_to_bots(), 0);
    assert!(host.bot_role_binding("bob", "implementer").is_none());
}

/// Issue #689: workflow roles bind a subbot, not a per-role model. The one-shot
/// migration clears every saved model override (both a bot's own binding and
/// the account seed), keeps the subbot identity, removes model-only rows, and
/// never clears a model a preset writes through the API afterwards.
#[test]
fn saved_role_model_overrides_are_cleared_once_and_stay_cleared() {
    let mut host = RegistryDoc::new("host");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    host.upsert_bot(&bot_row("bob", "host")).unwrap();
    let account_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("account-model".into()),
        reasoning: None,
    };
    let ada_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("ada-model".into()),
        reasoning: None,
    };
    let later_model = zeron_proto::BotBinding {
        harness: zeron_proto::HarnessId::Mock,
        model: Some("later-model".into()),
        reasoning: None,
    };
    host.write_role_binding(
        None,
        "implementer",
        Some(Some("shared-impl")),
        Some(Some(&account_model)),
    )
    .unwrap();
    host.write_role_binding(
        Some("ada"),
        "implementer",
        Some(Some("ada-impl")),
        Some(Some(&ada_model)),
    )
    .unwrap();
    // A bot override that only pinned a model disappears; there is nothing left
    // on the row to keep.
    host.write_role_binding(Some("bob"), "reviewer", None, Some(Some(&ada_model)))
        .unwrap();
    // A subbot-only binding is untouched and does not count as cleared.
    host.set_role_binding("reviewer", Some("shared-rev")).unwrap();

    assert_eq!(host.migrate_clear_role_model_overrides(), 3);
    assert_eq!(
        host.migrate_clear_role_model_overrides(),
        0,
        "the migration is one-shot"
    );
    assert_eq!(
        host.account_role_binding("implementer").unwrap().subbot_id,
        "shared-impl"
    );
    assert!(
        host.account_role_binding("implementer")
            .unwrap()
            .model
            .is_none(),
        "the account seed no longer carries a model override"
    );
    let ada = host.bot_role_binding("ada", "implementer").unwrap();
    assert_eq!(ada.subbot_id, "ada-impl");
    assert!(ada.model.is_none());
    assert!(
        host.bot_role_binding("bob", "reviewer").is_none(),
        "a model-only override row is removed"
    );
    assert_eq!(
        host.account_role_binding("reviewer").unwrap().subbot_id,
        "shared-rev"
    );

    // The API still writes a model (presets use it); the completed marker means
    // the migration does not clear that new value on the next launch.
    host.set_role_model(Some("ada"), "reviewer", Some(&later_model))
        .unwrap();
    assert_eq!(host.migrate_clear_role_model_overrides(), 0);
    assert_eq!(
        host.bot_role_binding("ada", "reviewer")
            .unwrap()
            .model
            .unwrap()
            .model
            .as_deref(),
        Some("later-model")
    );
}

/// A workspace saved before issue #365 kept role bindings on each bot's row,
/// with an optional template on top of a bot-wide fallback. Opening it lifts
/// the bot-wide answers into the account's list, once, in bot order, and drops
/// the per-template ones (there is no such level any more).
#[test]
fn saved_per_bot_role_bindings_are_lifted_once() {
    let mut host = RegistryDoc::new("host");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let legacy = serde_json::json!([
        { "role": "reviewer", "subbotId": "ada-reviewer" },
        { "role": "implementer", "subbotId": "ada-impl", "template": "music" },
    ]);
    host.write(
        KIND_BOTS,
            "ada",
        OpKind::Update,
        fields([("roles", legacy)]),
    );
    assert_eq!(host.migrate_legacy_role_bindings(), 1);
    assert_eq!(
        host.role_bindings(),
        vec![zeron_proto::RoleBinding {
            role: "reviewer".into(),
            subbot_id: "ada-reviewer".into(),
            bot_id: None,
            model: None,
        }],
        "the bot-wide answer is lifted; the per-template one has no level to land on"
    );
    // Once: a second open keeps what the account has.
    host.set_role_binding("reviewer", Some("ada-critic"))
        .unwrap();
    assert_eq!(host.migrate_legacy_role_bindings(), 0);
    assert_eq!(host.role_subbot("reviewer"), Some("ada-critic".to_string()));
}

/// The lift is once even when the person **clears every binding** (issue #365's
/// review). The bot rows keep their legacy `roles` field — nothing writes it any
/// more, so nothing clears it — and a guard that counted only live role rows
/// would read a deliberately emptied account as a fresh workspace and lift the
/// legacy bindings back on every launch. The guard must see the tombstone.
#[test]
fn clearing_every_role_binding_does_not_re_lift_the_legacy_ones() {
    let mut host = RegistryDoc::new("host");
    host.upsert_bot(&bot_row("ada", "host")).unwrap();
    let legacy = serde_json::json!([
        { "role": "reviewer", "subbotId": "ada-reviewer" },
        { "role": "implementer", "subbotId": "ada-impl" },
    ]);
    host.write(
        KIND_BOTS,
        "ada",
        OpKind::Update,
        fields([("roles", legacy)]),
    );
    assert_eq!(host.migrate_legacy_role_bindings(), 2);

    // The person clears both in Settings → Bots.
    host.set_role_binding("reviewer", None).unwrap();
    host.set_role_binding("implementer", None).unwrap();
    assert!(host.role_bindings().is_empty(), "an emptied account stays empty");

    // The next launch (and the one after it) lifts nothing: the legacy rows are
    // still on the bot's row, but this account has had role rows and chose none.
    assert_eq!(host.migrate_legacy_role_bindings(), 0);
    assert!(host.role_bindings().is_empty(), "nothing resurrects");
    assert_eq!(host.migrate_legacy_role_bindings(), 0);
    assert!(host.role_bindings().is_empty());

    // A workspace that never had role rows still lifts: the guard is "has this
    // account written one", not "is any live one here".
    let mut fresh = RegistryDoc::new("fresh");
    fresh.upsert_bot(&bot_row("ada", "fresh")).unwrap();
    fresh.write(
        KIND_BOTS,
        "ada",
        OpKind::Update,
        fields([("roles", serde_json::json!([{ "role": "reviewer", "subbotId": "ada-reviewer" }]))]),
    );
    assert_eq!(fresh.migrate_legacy_role_bindings(), 1);
}

/// A role name is one short word, and the proto refuses the rest by name: an
/// empty one has nothing to bind, and a sentence is a subbot's business.
#[test]
fn a_bound_role_is_one_short_word() {
    assert_eq!(
        zeron_proto::RoleBinding::clean_role("  reviewer ").unwrap(),
        "reviewer"
    );
    assert!(zeron_proto::RoleBinding::clean_role("   ").is_err());
    let long = "r".repeat(zeron_proto::MAX_ROLE_BYTES + 1);
    assert!(zeron_proto::RoleBinding::clean_role(&long).is_err());
    assert!(zeron_proto::RoleBinding::clean_role("implementer").is_ok());
}

/// One binding answers for one role, matched the way a person types it — the
/// per-template level that stood here is gone (issue #365): a role is the
/// account's, and there is nowhere else a second answer could come from.
#[test]
fn a_binding_answers_for_its_role_and_nothing_else() {
    use zeron_proto::RoleBinding;
    let reviewer = RoleBinding {
        role: "reviewer".into(),
        subbot_id: "critic".into(),
        bot_id: None,
        model: None,
    };
    assert!(reviewer.answers("  reviewer "));
    assert!(reviewer.answers(" REVIEWER "));
    assert!(!reviewer.answers("implementer"));
}

#[test]
fn a_role_is_one_short_line_or_nothing() {
    assert_eq!(Bot::normalized_role(None), None);
    assert_eq!(Bot::normalized_role(Some("   ")), None);
    assert_eq!(
        Bot::normalized_role(Some("  the  engine \n and tests ")),
        Some("the engine and tests".into())
    );
    let long = Bot::normalized_role(Some(&"x".repeat(500))).unwrap();
    assert_eq!(long.len(), Bot::MAX_ROLE_BYTES);
    // The cap is bytes, as the constant says: a multi-byte role is cut to fit,
    // on a char boundary (never mid-character, never over the limit).
    let cjk = Bot::normalized_role(Some(&"あ".repeat(200))).unwrap();
    assert!(cjk.len() <= Bot::MAX_ROLE_BYTES, "{} bytes", cjk.len());
    assert!(cjk.len() > Bot::MAX_ROLE_BYTES - 3, "{} bytes", cjk.len());
    assert!(cjk.chars().all(|c| c == 'あ'), "no broken character: {cjk}");
}

// ── peer replicas and row authority (ADR 0084 §2, issue #193 S2) ───────────

fn peer_chat_row(id: &str, device: &str) -> RegistryRow {
    RegistryRow {
        kind: KIND_CHATS.into(),
        id: id.into(),
        seq: 1,
        deleted: false,
        del_hlc: None,
        fields: fields([
            ("id", json!(id)),
            ("deviceId", json!(device)),
            ("title", json!("on the peer")),
        ]),
        clocks: BTreeMap::from([
            ("id".to_string(), hlc_by(10, device)),
            ("deviceId".to_string(), hlc_by(10, device)),
            ("title".to_string(), hlc_by(10, device)),
        ]),
    }
}

#[test]
fn a_peer_replica_never_seeds_a_full_state_and_keeps_its_queue_empty() {
    let mut replica = RegistryDoc::new("device-a");
    replica.set_replica(true);
    let row = peer_chat_row("chat-on-b", "device-b");
    let outcome = replica.apply_state(4, true, 0, vec![row.clone()]);
    assert_eq!(outcome, StateOutcome::Replaced);
    assert_eq!(replica.pending_len(), 0, "a replica queued a seed");
    assert_eq!(replica.pending_ops_len(), 0);
    assert_eq!(
        replica.chat("chat-on-b").unwrap().unwrap().device_id,
        "device-b"
    );

    // A server whose cursor went backwards is re-read, still without a seed.
    let older = peer_chat_row("chat-on-b", "device-b");
    let outcome = replica.apply_state(1, true, 0, vec![older]);
    assert_eq!(outcome, StateOutcome::Replaced);
    assert_eq!(replica.pending_len(), 0);

    // Even a write at this replica is refused, never queued or applied.
    replica
        .upsert_chat(&Chat {
            id: "chat-on-b".into(),
            device_id: "device-b".into(),
            title: Some("local attempt".into()),
            summary: None,
            archived: false,
            cwd: None,
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: ts(20),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            unread_count: 0,
            unread_from: None,
            room_gen: None,
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
            bot_id: None,
            bot_chat_kind: None,
            subbot_id: None,
            title_auto: Some(false),
            bot_chat_number: None,
            created_by_chat_id: None,
        })
        .unwrap();
    assert_eq!(replica.pending_len(), 0);
    assert_eq!(
        replica.chat("chat-on-b").unwrap().unwrap().title.as_deref(),
        Some("on the peer")
    );
    let refused = replica.take_refused_writes();
    assert_eq!(refused.len(), 1, "the replica recorded the refused write");
    assert_eq!(refused[0].authority, "device-b");
}

#[test]
fn a_replica_receiving_its_own_rows_back_stays_identical() {
    let mut replica = RegistryDoc::new("device-a");
    replica.set_replica(true);
    let rows = vec![
        peer_chat_row("chat-on-b", "device-b"),
        RegistryRow {
            kind: KIND_DEVICES.into(),
            id: "device-b".into(),
            seq: 2,
            deleted: false,
            del_hlc: None,
            fields: fields([("id", json!("device-b")), ("name", json!("build machine"))]),
            clocks: BTreeMap::from([("id".to_string(), hlc_by(10, "device-b"))]),
        },
    ];
    replica.apply_state(9, true, 0, rows.clone());
    let before = replica.read_all().unwrap();
    replica.apply_state(9, true, 0, rows);
    assert_eq!(replica.read_all().unwrap(), before);
    assert_eq!(replica.pending_len(), 0);
    assert_eq!(replica.cursor(), 9);
}

#[test]
fn a_local_replica_refuses_a_paired_peers_row_for_forwarding() {
    let mut local = RegistryDoc::new("device-a");
    local.set_peer_authorities(["device-b".to_string()]);
    let row = peer_chat_row("chat-on-b", "device-b");
    local.apply_state(1, true, 0, vec![row]);
    let refused = local.rename_chat("chat-on-b", "renamed here").unwrap();
    assert!(refused, "the row exists in the local view");
    let writes = local.take_refused_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].authority, "device-b");
    assert_eq!(writes[0].op.kind, KIND_CHATS);
    assert_eq!(writes[0].op.id, "chat-on-b");
    assert_eq!(
        writes[0].op.set.as_ref().unwrap().get("title"),
        Some(&json!("renamed here"))
    );
    assert_eq!(
        local.chat("chat-on-b").unwrap().unwrap().title.as_deref(),
        Some("on the peer"),
        "the foreign write was never applied here"
    );
}

#[test]
fn an_own_row_is_still_written_when_peers_are_known() {
    let mut local = RegistryDoc::new("device-a");
    local.set_peer_authorities(["device-b".to_string()]);
    local
        .upsert_chat(&Chat {
            id: "chat-on-a".into(),
            device_id: "device-a".into(),
            title: None,
            summary: None,
            archived: false,
            cwd: None,
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: ts(20),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            unread_count: 0,
            unread_from: None,
            room_gen: None,
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
            bot_id: None,
            bot_chat_kind: None,
            subbot_id: None,
            title_auto: Some(false),
            bot_chat_number: None,
            created_by_chat_id: None,
        })
        .unwrap();
    assert!(local.take_refused_writes().is_empty());
    assert_eq!(
        local.chat("chat-on-a").unwrap().unwrap().device_id,
        "device-a"
    );
}

#[test]
fn a_non_peer_foreign_row_is_still_written_as_before() {
    // The authority guard is scoped to paired peers (ADR 0084 §2): a Cloud
    // session device's chat row is still written by the creating engine.
    let mut local = RegistryDoc::new("device-a");
    local.apply_state(1, true, 0, vec![peer_chat_row("cloud-chat", "cloud-device")]);
    assert!(local.take_refused_writes().is_empty());
    assert!(local.rename_chat("cloud-chat", "created on A").unwrap());
    assert!(
        local.take_refused_writes().is_empty(),
        "an unpaired device is not a peer authority"
    );
    assert_eq!(
        local.chat("cloud-chat").unwrap().unwrap().title.as_deref(),
        Some("created on A")
    );
}

#[test]
fn legacy_preset_threads_rows_read_as_undeclared_and_ignore_readonly() {
    let mut doc = RegistryDoc::new("dev-a");
    let legacy = RowOp {
        kind: KIND_PRESETS.into(),
        id: "legacy".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("legacy")),
            ("name", json!("Legacy")),
            ("threads", json!({ "readOnly": true })),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let with_model = RowOp {
        kind: KIND_PRESETS.into(),
        id: "with-model".into(),
        op: OpKind::Upsert,
        set: Some(fields([
            ("id", json!("with-model")),
            ("name", json!("With model")),
            (
                "threads",
                json!({ "model": { "harness": "mock", "model": "mock-thread" }, "readOnly": true }),
            ),
            ("createdAt", json!(1_000)),
        ])),
        hlc: hlc(1_000),
        clocks: None,
    };
    let _ = doc.apply_rows(
        1,
        vec![applied(None, &legacy), applied(None, &with_model)],
    );

    let legacy = doc.preset("legacy").unwrap().expect("Legacy preset");
    assert_eq!(
        legacy.threads, None,
        "a preset declaring only the removed readOnly field declares no threads setting"
    );
    let with_model = doc.preset("with-model").unwrap().expect("With model preset");
    assert_eq!(
        with_model.threads,
        Some(zeron_proto::BotThreads {
            model: Some(zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: Some("mock-thread".into()),
                reasoning: None,
            }),
        })
    );
}

#[test]
fn presets_are_synced_rows_seeded_once_and_deletable() {
    let mut doc = RegistryDoc::new("device-a");
    assert_eq!(doc.seed_bundled_presets().unwrap(), 1);
    assert_eq!(doc.seed_bundled_presets().unwrap(), 0, "seeding is idempotent");
    let default = doc
        .preset(zeron_proto::DEFAULT_PRESET_ID)
        .unwrap()
        .expect("the Default preset");
    assert_eq!(default.name, "Default");
    assert!(default.bundled, "it is the engine's own recipe");
    // The shipped recipe declares nothing: a new bot starts as it did before
    // there was a preset, and the person declares what every new bot inherits
    // (issue #1081).
    assert!(default.roles.is_empty(), "{default:?}");
    assert!(!default.declares_anything(), "{default:?}");
    assert!(
        doc.read_presets()
            .unwrap()
            .iter()
            .any(|p| p.id == "default")
    );
    assert!(
        !doc.read_presets()
            .unwrap()
            .iter()
            .any(|p| p.id == zeron_proto::RETIRED_DEVELOPMENT_PRESET_ID),
        "the retired Development row is not seeded beside Default"
    );

    let custom = zeron_proto::Preset {
        id: "custom".into(),
        name: "Custom".into(),
        description: Some("A recipe".into()),
        backend: Some(zeron_proto::BotBinding {
            harness: zeron_proto::HarnessId::Mock,
            model: Some("mock-1".into()),
            reasoning: None,
        }),
        threads: Some(zeron_proto::BotThreads {
            model: Some(zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: Some("mock-thread".into()),
                reasoning: None,
            }),
        }),
        tool_profile: Some(zeron_proto::BotToolProfile::full()),
        roles: vec![zeron_proto::PresetRoleBinding {
            role: "reviewer".into(),
            subbot_id: Some("reviewer".into()),
            model: None,
        }],
        bundled: false,
        created_at: DateTime::<Utc>::from_timestamp_millis(1_700_000_000_000).unwrap(),
        updated_at: None,
    };
    doc.upsert_preset(&custom).unwrap();
    assert_eq!(doc.preset("custom").unwrap(), Some(custom.clone()));
    assert!(doc.delete_preset("custom").unwrap());
    assert!(!doc.delete_preset("custom").unwrap());
    assert_eq!(doc.preset("custom").unwrap(), None);
    assert_eq!(
        doc.read_presets().unwrap().len(),
        1,
        "only the bundled preset remains"
    );
}

/// Issue #1081: a workspace seeded before the rename carries the bundled
/// `Development` row. One open moves it onto `default`, keeping everything it
/// declared — its workflow role bindings among them — and leaves a person's own
/// `development` row alone.
#[test]
fn the_bundled_development_preset_moves_onto_default_once() {
    let mut doc = RegistryDoc::new("device-a");
    // The row as an older engine seeded it, with a person's edits on it (a
    // role bound elsewhere, a model pinned): the migration carries all of it.
    let retired = zeron_proto::Preset {
        id: zeron_proto::RETIRED_DEVELOPMENT_PRESET_ID.into(),
        name: "Development".into(),
        description: Some("The Development recipe".into()),
        backend: Some(zeron_proto::BotBinding {
            harness: zeron_proto::HarnessId::Mock,
            model: Some("mock-1".into()),
            reasoning: None,
        }),
        threads: None,
        tool_profile: None,
        roles: vec![zeron_proto::PresetRoleBinding {
            role: "reviewer".into(),
            subbot_id: Some("critic".into()),
            model: None,
        }],
        bundled: true,
        created_at: DateTime::<Utc>::from_timestamp_millis(1_700_000_000_000).unwrap(),
        updated_at: None,
    };
    doc.upsert_preset(&retired).unwrap();

    assert!(doc.migrate_development_preset_to_default().unwrap(), "moved");
    let moved = doc
        .preset(zeron_proto::DEFAULT_PRESET_ID)
        .unwrap()
        .expect("the Default preset");
    assert_eq!(moved.name, "Default");
    assert!(moved.bundled);
    assert_eq!(moved.backend, retired.backend, "a declared model comes across");
    assert_eq!(moved.roles, retired.roles, "and the role bindings");
    assert_eq!(
        doc.preset(zeron_proto::RETIRED_DEVELOPMENT_PRESET_ID).unwrap(),
        None,
        "the retired row is gone, so one recipe stands, not two"
    );

    // Idempotent: a second open moves nothing and re-adds nothing.
    assert!(!doc.migrate_development_preset_to_default().unwrap());
    assert_eq!(doc.seed_bundled_presets().unwrap(), 0);
    assert_eq!(doc.read_presets().unwrap().len(), 1, "one Default");

    // A `development` row that is a person's own (not the engine's) is left
    // exactly as it is.
    let mut own = RegistryDoc::new("device-b");
    let personal = zeron_proto::Preset {
        id: zeron_proto::RETIRED_DEVELOPMENT_PRESET_ID.into(),
        name: "My development".into(),
        description: None,
        backend: None,
        threads: None,
        tool_profile: None,
        roles: vec![zeron_proto::PresetRoleBinding {
            role: "implementer".into(),
            subbot_id: Some("mine".into()),
            model: None,
        }],
        bundled: false,
        created_at: DateTime::<Utc>::from_timestamp_millis(1_700_000_000_000).unwrap(),
        updated_at: None,
    };
    own.upsert_preset(&personal).unwrap();
    assert!(!own.migrate_development_preset_to_default().unwrap());
    assert_eq!(
        own.preset(zeron_proto::RETIRED_DEVELOPMENT_PRESET_ID).unwrap(),
        Some(personal)
    );
    assert_eq!(own.preset(zeron_proto::DEFAULT_PRESET_ID).unwrap(), None);
}
