//! The built-in Settings bot is per profile (ADR 0015): every device seeds one
//! under the same id, so two direct-synced engines must each keep their own
//! row — device, home and conversation — instead of the later sync replacing
//! the other's. Ordinary bots still sync both ways.

use std::time::Duration;

use zeron_engine::{DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope};
use zeron_proto::{Bot, BotBinding, HarnessId as WireHarness};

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
        send_mode: None,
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
