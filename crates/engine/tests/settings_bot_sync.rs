//! The built-in Settings bot is per profile (ADR 0015): every device seeds one
//! under the same id, so two direct-synced engines must each keep their own
//! row — device, home and conversation — instead of the later sync replacing
//! the other's. Ordinary bots still sync both ways.

use std::sync::Arc;
use std::time::Duration;

use zeron_engine::bots::BotStore;
use zeron_engine::workspace_host::{WorkspaceHost, WorkspaceHostConfig};
use zeron_engine::{DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope};
use zeron_proto::{Bot, BotBinding, BotChatKind, HarnessId as WireHarness};

fn config(dir: &std::path::Path, direct: Option<DirectServeConfig>, direct_host: Option<String>) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct,
        direct_host,
        direct_hosts_file: None,
    }
}

async fn assemble(config: EngineConfig) -> EngineRuntime {
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles")
}

fn settings(runtime: &EngineRuntime) -> Bot {
    runtime
        .core()
        .workspace
        .bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap()
        .expect("this device's settings bot")
}

fn ordinary(id: &str, device: &str) -> Bot {
    Bot {
        id: id.into(),
        name: id.into(),
        device_id: device.into(),
        home: Some(format!("/tmp/{id}")),
        backend: BotBinding {
            harness: WireHarness::Mock,
            model: None,
            reasoning: None,
        },
        conversation_chat_id: None,
        projects: Vec::new(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        thread_limits: Default::default(),
        threads: Default::default(),
        send_mode: None,
        tool_profile: Default::default(),
        created_at: chrono::Utc::now(),
        updated_at: None,
        archived_at: None,
    }
}

async fn wait_for<F>(mut ok: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_paired_engines_keep_their_own_settings_bot() {
    let host_dir = tempfile::tempdir().unwrap();
    let host = assemble(config(
        host_dir.path(),
        Some(DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback)),
        None,
    ))
    .await;
    let pairing = host
        .direct_server()
        .expect("direct listener")
        .pairing("127.0.0.1")
        .to_string();
    let host_device = host.core().device_id.clone();
    let host_settings = settings(&host);
    assert_eq!(host_settings.device_id, host_device);

    let viewer_dir = tempfile::tempdir().unwrap();
    let viewer = assemble(config(viewer_dir.path(), None, Some(pairing))).await;
    let viewer_device = viewer.core().device_id.clone();
    assert_ne!(viewer_device, host_device, "two engines, two device ids");
    let viewer_settings = settings(&viewer);
    assert_eq!(viewer_settings.device_id, viewer_device);

    // Prove the registries are exchanging rows at all: a normal bot made on the
    // host reaches the viewer (and the other way), unchanged.
    host.core()
        .workspace
        .upsert_bot(&ordinary("ada", &host_device))
        .unwrap();
    viewer
        .core()
        .workspace
        .upsert_bot(&ordinary("bo", &viewer_device))
        .unwrap();
    wait_for(
        || {
            viewer.core().workspace.bot("ada").unwrap().is_some()
                && host.core().workspace.bot("bo").unwrap().is_some()
        },
        "ordinary bots across the pairing",
    )
    .await;

    // The settings rows did not replace each other.
    let host_now = settings(&host);
    assert_eq!(host_now.device_id, host_device);
    assert_eq!(host_now.home, host_settings.home);
    assert_eq!(
        host_now.conversation_chat_id, host_settings.conversation_chat_id
    );
    let viewer_now = settings(&viewer);
    assert_eq!(viewer_now.device_id, viewer_device);
    assert_eq!(viewer_now.home, viewer_settings.home);
    assert_eq!(
        viewer_now.conversation_chat_id, viewer_settings.conversation_chat_id
    );
    assert_ne!(host_now.home, viewer_now.home);
    assert_ne!(
        host_now.conversation_chat_id,
        viewer_now.conversation_chat_id
    );
    // Each conversation is this device's own chat.
    let host_chat = host_now.conversation_chat_id.as_deref().unwrap();
    assert_eq!(
        host.core().workspace.chat(host_chat).unwrap().unwrap().device_id,
        host_device
    );
    let viewer_chat = viewer_now.conversation_chat_id.as_deref().unwrap();
    assert_eq!(
        viewer
            .core()
            .workspace
            .chat(viewer_chat)
            .unwrap()
            .unwrap()
            .device_id,
        viewer_device
    );

    // A device with no Settings row of its own must not adopt the peer's
    // (issue #616): the peer replica is not a fallback for `settings`.
    viewer
        .core()
        .workspace
        .delete_bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap();
    assert!(
        viewer
            .core()
            .workspace
            .bot(zeron_proto::SETTINGS_BOT_ID)
            .unwrap()
            .is_none(),
        "the peer's Settings row never becomes this device's"
    );
    let viewer_ids: Vec<String> = viewer
        .core()
        .workspace
        .read_bots()
        .unwrap()
        .into_iter()
        .map(|bot| bot.id)
        .collect();
    assert!(viewer_ids.contains(&"ada".to_string()), "ordinary peer bot still merges");
    assert!(
        !viewer_ids.contains(&zeron_proto::SETTINGS_BOT_ID.to_string()),
        "no peer Settings row leaks into read_bots: {viewer_ids:?}"
    );
    assert_eq!(settings(&host).device_id, host_device, "the host keeps its own Settings");

    viewer.shutdown().await;
    host.shutdown().await;
}

/// The reported loss: this device's Settings row was replaced by another
/// device's (its `deviceId`, `home` and conversation now point elsewhere). A
/// fixed boot has no row of its own, but its home and its conversation are
/// still here — so it seeds its own row again and keeps that conversation
/// rather than making a second one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_boot_recovers_its_settings_row_and_keeps_its_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let host = assemble(config(dir.path(), None, None)).await;
    let device = host.core().device_id.clone();
    let before = settings(&host);
    let conversation = before.conversation_chat_id.clone().expect("a conversation");

    // The overwritten state: no row of this device's own.
    host.core()
        .workspace
        .delete_bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap();
    assert!(
        host.core()
            .workspace
            .bot(zeron_proto::SETTINGS_BOT_ID)
            .unwrap()
            .is_none()
    );

    let seeded = zeron_engine::settings_bot::ensure(
        &host.core().workspace,
        &zeron_engine::bots::BotStore::new(dir.path()),
        &device,
        HarnessId::Mock,
        || vec![HarnessId::Mock],
    )
    .unwrap();
    assert!(seeded, "the missing row is seeded");
    let after = settings(&host);
    assert_eq!(after.device_id, device);
    assert_eq!(after.home, before.home);
    assert_eq!(
        after.conversation_chat_id, Some(conversation.clone()),
        "the existing Settings conversation is kept, not duplicated"
    );
    assert!(host.core().workspace.chat(&conversation).unwrap().is_some());

    host.shutdown().await;
}

/// The reported state, end to end: another device's Settings row is in the
/// registry and this device has none of its own. Boot must seed its own row
/// (not adopt the foreign one) and keep the Settings conversation it still has.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_row_replaced_by_another_devices_sync_is_seeded_again() {
    let dir = tempfile::tempdir().unwrap();
    let host = assemble(config(dir.path(), None, None)).await;
    let device = host.core().device_id.clone();
    let before = settings(&host);
    let conversation = before.conversation_chat_id.clone().expect("a conversation");

    // A foreign Settings row in the shared registry (another device's seed).
    let mut foreign = ordinary("settings", "macbook");
    foreign.name = zeron_proto::SETTINGS_BOT_NAME.into();
    foreign.home = Some("/Users/macbook/.zeron/bots/settings".into());
    foreign.conversation_chat_id = Some("chat-macbook".into());
    host.core().workspace.upsert_bot(&foreign).unwrap();
    // This device's own row gone, as the foreign sync left it.
    host.core()
        .workspace
        .delete_bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap();
    assert!(
        host.core()
            .workspace
            .bot(zeron_proto::SETTINGS_BOT_ID)
            .unwrap()
            .is_none()
    );
    assert!(
        host.core().workspace.has_foreign_settings_row().unwrap(),
        "the foreign row is in the registry"
    );

    let seeded = zeron_engine::settings_bot::ensure(
        &host.core().workspace,
        &zeron_engine::bots::BotStore::new(dir.path()),
        &device,
        HarnessId::Mock,
        || vec![HarnessId::Mock],
    )
    .unwrap();
    assert!(seeded, "a replaced row is seeded again");
    let after = settings(&host);
    assert_eq!(after.device_id, device, "not the foreign device");
    assert_eq!(after.home, before.home);
    assert_eq!(after.conversation_chat_id, Some(conversation.clone()));
    assert!(host.core().workspace.chat(&conversation).unwrap().is_some());

    host.shutdown().await;
}

/// Issue #615: re-seeding over an existing Settings conversation updates that
/// conversation's binding to the new seed instead of leaving the old harness
/// and model pinned on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reused_settings_conversation_follows_the_new_binding() {
    let dir = tempfile::tempdir().unwrap();
    let host = assemble(config(dir.path(), None, None)).await;
    let device = host.core().device_id.clone();
    let before = settings(&host);
    let conversation = before.conversation_chat_id.clone().expect("a conversation");
    let home = before.home.clone();

    // The old conversation still carries an older harness/model and a stale cwd.
    let mut old_config = host
        .core()
        .workspace
        .chat_config(&conversation)
        .expect("the conversation has a config");
    old_config.harness = HarnessId::ClaudeCode;
    old_config.model = Some("old-model".into());
    host.core()
        .workspace
        .set_chat_config(&conversation, &old_config)
        .unwrap();
    host.core()
        .workspace
        .set_chat_cwd(&conversation, "/tmp/old-settings")
        .unwrap();

    // The row was replaced/lost; the existing conversation is reused.
    host.core()
        .workspace
        .delete_bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap();
    let seeded = zeron_engine::settings_bot::ensure(
        &host.core().workspace,
        &BotStore::new(dir.path()),
        &device,
        HarnessId::Pi,
        || vec![HarnessId::Pi],
    )
    .unwrap();
    assert!(seeded, "the missing row is seeded again");

    let after = settings(&host);
    assert_eq!(after.backend.harness, HarnessId::Pi);
    assert_eq!(after.home, home);
    assert_eq!(after.conversation_chat_id, Some(conversation.clone()));
    let chat = host
        .core()
        .workspace
        .chat(&conversation)
        .unwrap()
        .expect("the reused conversation");
    let cfg = chat.config.expect("the reused conversation is configured");
    assert_eq!(cfg.harness, HarnessId::Pi);
    assert_eq!(cfg.model, None, "the old seed's pinned model is cleared");
    assert_eq!(cfg.reasoning, None);
    assert_eq!(
        chat.cwd.as_deref(),
        Some(BotStore::home_cwd(zeron_proto::SETTINGS_BOT_ID).as_str()),
        "the reused conversation is pointed back at the Settings home"
    );

    host.shutdown().await;
}

/// Issue #615: a seeded row whose conversation still names an older harness is
/// repaired even though the row's own binding no longer matches that stale
/// chat config. A mismatch is not treated as a person's edit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_chat_harness_does_not_block_repairing_the_seeded_binding() {
    let dir = tempfile::tempdir().unwrap();
    let host = assemble(config(dir.path(), None, None)).await;
    let device = host.core().device_id.clone();
    let before = settings(&host);
    let conversation = before.conversation_chat_id.clone().expect("a conversation");

    // The untouched seeded row is on Pi, but its conversation still carries
    // the older Claude Code harness.
    let mut row = before.clone();
    row.backend = BotBinding {
        harness: WireHarness::Pi,
        model: None,
        reasoning: None,
    };
    row.updated_at = None;
    host.core().workspace.upsert_bot(&row).unwrap();
    let mut old_config = host
        .core()
        .workspace
        .chat_config(&conversation)
        .expect("the conversation has a config");
    old_config.harness = HarnessId::ClaudeCode;
    old_config.model = None;
    old_config.reasoning = None;
    host.core()
        .workspace
        .set_chat_config(&conversation, &old_config)
        .unwrap();

    let seeded = zeron_engine::settings_bot::ensure(
        &host.core().workspace,
        &BotStore::new(dir.path()),
        &device,
        HarnessId::Pi,
        || vec![HarnessId::Pi],
    )
    .unwrap();
    assert!(!seeded);
    let cfg = host
        .core()
        .workspace
        .chat_config(&conversation)
        .expect("the conversation is still configured");
    assert_eq!(
        cfg.harness,
        HarnessId::Pi,
        "the stale chat harness follows the untouched seeded row"
    );
    assert_eq!(cfg.model, None);
    assert_eq!(cfg.reasoning, None);

    host.shutdown().await;
}

/// Issue #619: another device's Settings row in the registry is not evidence
/// that this profile ever had its own. A profile with bots and no Settings
/// history stays without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_never_seeded_profile_with_bots_is_not_seeded_by_a_foreign_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(zeron_sync::DocsStore::open(dir.path()).unwrap());
    let workspace = WorkspaceHost::open(
        store,
        WorkspaceHostConfig {
            device_id: "device".into(),
            device_name: "Device".into(),
            platform: "macos".into(),
            org_id: "org".into(),
            user_id: "user".into(),
            edge: None,
            local_only: true,
        },
    )
    .unwrap();
    workspace.upsert_bot(&ordinary("ada", "device")).unwrap();
    let mut foreign = ordinary("settings", "macbook");
    foreign.name = zeron_proto::SETTINGS_BOT_NAME.into();
    foreign.home = Some("/Users/macbook/.zeron/bots/settings".into());
    foreign.conversation_chat_id = Some("chat-macbook".into());
    workspace.upsert_bot(&foreign).unwrap();
    assert!(workspace.has_foreign_settings_row().unwrap());

    let seeded = zeron_engine::settings_bot::ensure(
        &workspace,
        &BotStore::new(dir.path()),
        "device",
        HarnessId::Mock,
        || vec![HarnessId::Mock],
    )
    .unwrap();
    assert!(!seeded, "a profile that never had Settings keeps none");
    assert_eq!(workspace.bot(zeron_proto::SETTINGS_BOT_ID).unwrap(), None);
    assert_eq!(
        workspace
            .read_bots()
            .unwrap()
            .into_iter()
            .map(|bot| bot.id)
            .collect::<Vec<_>>(),
        vec!["ada".to_string()]
    );
}

/// Issue #619, the other side: a profile that *did* have Settings (its local
/// marker/home/conversation is still here) and whose row a foreign sync
/// replaced is seeded again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_had_settings_and_lost_its_row_is_seeded_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(zeron_sync::DocsStore::open(dir.path()).unwrap());
    let workspace = WorkspaceHost::open(
        store,
        WorkspaceHostConfig {
            device_id: "device".into(),
            device_name: "Device".into(),
            platform: "macos".into(),
            org_id: "org".into(),
            user_id: "user".into(),
            edge: None,
            local_only: true,
        },
    )
    .unwrap();
    let bot_store = BotStore::new(dir.path());
    bot_store.mark_settings_seeded().unwrap();
    workspace.upsert_bot(&ordinary("ada", "device")).unwrap();
    let mut foreign = ordinary("settings", "macbook");
    foreign.name = zeron_proto::SETTINGS_BOT_NAME.into();
    workspace.upsert_bot(&foreign).unwrap();

    let seeded = zeron_engine::settings_bot::ensure(
        &workspace,
        &bot_store,
        "device",
        HarnessId::Mock,
        || vec![HarnessId::Mock],
    )
    .unwrap();
    assert!(seeded, "the replaced row is seeded again");
    let after = workspace
        .bot(zeron_proto::SETTINGS_BOT_ID)
        .unwrap()
        .expect("this device's Settings is back");
    assert_eq!(after.device_id, "device");
}

/// Issue #603: the Settings background chat id carries the device, and the
/// legacy unscoped chat on its owner moves to the scoped id with its
/// transcript rather than being abandoned or colliding with another device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_settings_inbox_is_device_scoped_and_migrates_the_legacy_chat() {
    let dir = tempfile::tempdir().unwrap();
    let host = assemble(config(dir.path(), None, None)).await;
    let device = host.core().device_id.clone();
    let bot = settings(&host);
    let expected = format!("bot-inbox-settings@{device}");
    assert_eq!(zeron_engine::bot_inbox::chat_id_for(&bot), expected);

    let legacy = "bot-inbox-settings";
    host.core()
        .workspace
        .create_chat_hosted(
            legacy,
            None,
            Some(&device),
            Some(&device),
            None,
            Some(BotStore::home_cwd(zeron_proto::SETTINGS_BOT_ID)),
            None,
            None,
        )
        .unwrap();
    host.core()
        .workspace
        .set_chat_bot_as(legacy, zeron_proto::SETTINGS_BOT_ID, BotChatKind::Background)
        .unwrap();
    host.core()
        .workspace
        .docs_store()
        .save_snapshot(legacy, b"legacy transcript")
        .unwrap();

    let inbox = zeron_engine::bot_inbox::ensure(&host.core().workspace, &bot, None).unwrap();
    assert_eq!(inbox, expected);
    assert!(
        host.core().workspace.chat(legacy).unwrap().is_none(),
        "the legacy row moved rather than staying beside the scoped one"
    );
    let migrated = host
        .core()
        .workspace
        .chat(&expected)
        .unwrap()
        .expect("the scoped chat exists");
    assert_eq!(migrated.bot_id.as_deref(), Some(zeron_proto::SETTINGS_BOT_ID));
    assert_eq!(migrated.bot_chat_kind, Some(BotChatKind::Background));
    assert_eq!(
        host.core()
            .workspace
            .docs_store()
            .load_snapshot(&expected)
            .unwrap()
            .as_deref(),
        Some(&b"legacy transcript"[..]),
        "the legacy transcript moved with its chat"
    );
    assert_eq!(
        zeron_engine::bot_inbox::ensure(&host.core().workspace, &bot, None).unwrap(),
        expected,
        "migration is idempotent"
    );

    // Another device's legacy row is not this device's to move.
    let dir2 = tempfile::tempdir().unwrap();
    let host2 = assemble(config(dir2.path(), None, None)).await;
    let device2 = host2.core().device_id.clone();
    let bot2 = settings(&host2);
    host2
        .core()
        .workspace
        .create_chat_hosted(
            legacy,
            None,
            Some("other-device"),
            Some("other-device"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let inbox2 = zeron_engine::bot_inbox::ensure(&host2.core().workspace, &bot2, None).unwrap();
    assert_eq!(inbox2, format!("bot-inbox-settings@{device2}"));
    assert!(
        host2.core().workspace.chat(legacy).unwrap().is_some(),
        "another device's legacy chat is left for its owner"
    );

    host.shutdown().await;
    host2.shutdown().await;
}
