//! Shared Bot v1 PR 4: the local read-only RPC the Dashboard's shared-members
//! widget subscribes to (`GetSharedBots` and `WatchSharedBots`).

use serde_json::json;
use std::time::Duration;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, SharedBotStore,
    WorkspaceScope,
};
use zeron_proto::{
    SharedBot, SharedBotRole, SharedBotStatus, SharedMemberProfile, SharedMemberState,
    SharedSubject,
};
use zeron_rpc::methods;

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

fn owner_subject(device: &str) -> SharedSubject {
    SharedSubject {
        member_id: "owner".into(),
        peer_device_id: device.into(),
        role: SharedBotRole::Owner,
        state: SharedMemberState::Active,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_bot_read_rpc_lists_documents_and_watch_emits_changes() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = assemble(dir.path(), "device-owner", 0).await;
    let store: SharedBotStore = runtime.core().shared_bots();
    let owner = owner_subject("device-owner");
    store
        .create_shared_bot(
            &owner,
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
        .unwrap();
    store
        .invite_member(&owner, "team", "alice", "device-member")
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
    let profile = |model: &str, harness: &str| SharedMemberProfile {
        member_id: "owner".into(),
        display_name: "Mina".into(),
        model: Some(model.into()),
        harness: Some(harness.into()),
        reasoning: None,
        updated_at: chrono::Utc::now(),
    };
    store
        .write_profile(&owner, "team", profile("claude-sonnet-4", "claude"))
        .unwrap();
    store
        .link_local_bot("team", "umi", chrono::Utc::now())
        .unwrap();

    let client = zeron_rpc::memory_client(runtime.core().rpc_service());
    let got = client
        .call(methods::GET_SHARED_BOTS, json!({}))
        .await
        .expect("GetSharedBots");
    let doc = &got["sharedBots"][0];
    assert_eq!(got["sharedBots"].as_array().unwrap().len(), 1);
    assert_eq!(doc["id"], json!("team"));
    assert_eq!(doc["title"], json!("Team bot"));
    assert_eq!(doc["ownerMemberId"], json!("owner"));
    assert_eq!(doc["members"].as_array().unwrap().len(), 2);
    assert_eq!(doc["profiles"][0]["displayName"], json!("Mina"));
    assert_eq!(doc["profiles"][0]["model"], json!("claude-sonnet-4"));
    assert_eq!(doc["links"][0]["localBotId"], json!("umi"));
    assert_eq!(doc["replica"], json!(false));
    let text = got.to_string();
    assert!(!text.contains(&dir.path().to_string_lossy().into_owned()));
    assert!(!text.contains("API_KEY"));

    let mut rx = client
        .subscribe(methods::WATCH_SHARED_BOTS, json!({}))
        .await
        .expect("WatchSharedBots");
    let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("first frame in time")
        .expect("first frame");
    assert_eq!(
        first["sharedBots"][0]["profiles"][0]["model"],
        json!("claude-sonnet-4")
    );
    store
        .write_profile(&owner, "team", profile("gpt-5.1", "codex"))
        .unwrap();
    let changed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("changed frame in time")
        .expect("changed frame");
    assert_eq!(
        changed["sharedBots"][0]["profiles"][0]["model"],
        json!("gpt-5.1")
    );
    assert_ne!(first, changed);
}
