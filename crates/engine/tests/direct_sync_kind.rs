//! Settings → Devices' direct-sync connection kind (issue #650) across RPC,
//! `direct-sync.json` and a restart. This test owns its process environment
//! (one test per binary): the host shell may export ZERON_DIRECT_SYNC* for a
//! live host, and a restart must be judged with those unset.

use std::ffi::OsString;

use serde_json::json;
use zeron_engine::{
    DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId, WorkspaceScope,
};

const DIRECT_ENV: [&str; 5] = [
    "ZERON_DIRECT_SYNC",
    "ZERON_DIRECT_SYNC_PORT",
    "ZERON_DIRECT_SYNC_HOST",
    "ZERON_DIRECT_SYNC_BIND",
    "ZERON_DIRECT_SYNC_TAILSCALE",
];

/// Removes the direct-sync environment variables for the test and restores
/// them when the guard drops (including on panic).
struct ClearDirectEnv(Vec<(&'static str, Option<OsString>)>);

impl ClearDirectEnv {
    fn new() -> Self {
        let saved = DIRECT_ENV
            .iter()
            .map(|key| {
                let value = std::env::var_os(key);
                // SAFETY: this test binary has a single test, so no other
                // thread reads or writes the environment concurrently.
                unsafe { std::env::remove_var(key) };
                (*key, value)
            })
            .collect();
        Self(saved)
    }
}

impl Drop for ClearDirectEnv {
    fn drop(&mut self) {
        for (key, value) in &self.0 {
            // SAFETY: as above, single-test binary.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn host_config(dir: &std::path::Path, direct: Option<DirectServeConfig>) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_path_buf(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
        direct,
        direct_host: None,
        direct_hosts_file: None,
    }
}

async fn assemble(config: EngineConfig) -> EngineRuntime {
    let auth = Engine::build_auth(&config).await;
    let profile =
        Engine::resolve_profile(&config, &auth, WorkspaceScope::Local).expect("a local profile");
    Engine::assemble_runtime(&config, auth, profile)
        .await
        .expect("engine assembles with or without a listener")
}

/// Settings → Devices' connection-kind picker (issue #650): the chosen kind
/// persists beside ON/OFF, an unknown kind is refused, and a restart reads the
/// saved kind back (local or Tailscale) even while the listener is off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_direct_sync_kind_persists_and_applies_on_restart() {
    let _env = ClearDirectEnv::new();
    let host_dir = tempfile::tempdir().unwrap();
    let settings_kind = || {
        zeron_engine::direct_sync::DirectSyncSettings::load(host_dir.path()).kind()
    };

    // First start: explicit ephemeral loopback listener so the RPC surface is
    // live without depending on the default port.
    let host = assemble(host_config(
        host_dir.path(),
        Some(
            DirectServeConfig::new(0).with_bind(zeron_engine::DirectBind::Loopback),
        ),
    ))
    .await;
    let rpc = zeron_rpc::memory_client(host.core().rpc_service());

    // A typo is refused rather than silently dropped or persisted.
    assert!(
        rpc.call(
            zeron_rpc::methods::SET_DIRECT_SYNC_KIND,
            json!({ "kind": "tailnet" })
        )
        .await
        .is_err(),
        "an unknown kind is refused"
    );
    assert_eq!(settings_kind(), None);

    let answer = rpc
        .call(
            zeron_rpc::methods::SET_DIRECT_SYNC_KIND,
            json!({ "kind": "local" }),
        )
        .await
        .expect("SetDirectSyncKind answers");
    assert_eq!(answer["kind"], json!("local"), "{answer}");
    assert_eq!(answer["preferenceKind"], json!("local"), "{answer}");
    assert_eq!(
        settings_kind(),
        Some(zeron_engine::direct_sync::DirectSyncKind::Local)
    );
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["preferenceKind"], json!("local"), "{answer}");
    host.shutdown().await;
    drop(host);

    // The file carries the kind choice.
    let stored: serde_json::Value = serde_json::from_slice(
        &std::fs::read(zeron_engine::direct_sync::DirectSyncSettings::path_for(
            host_dir.path(),
        ))
        .expect("direct-sync.json written"),
    )
    .expect("direct-sync.json is JSON");
    assert_eq!(stored["kind"], json!("local"), "{stored}");

    // Restart with no explicit config and no env setting: the saved kind is
    // what the engine resolves (even while the enable choice stays untouched),
    // and the RPC reports it.
    let local = assemble(host_config(host_dir.path(), None)).await;
    let status = local.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(
        status.kind,
        Some(zeron_engine::direct_sync::DirectSyncKind::Local)
    );
    assert_eq!(
        status.preference_kind,
        Some(zeron_engine::direct_sync::DirectSyncKind::Local)
    );
    let rpc = zeron_rpc::memory_client(local.core().rpc_service());
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["kind"], json!("local"), "{answer}");
    assert_eq!(answer["preferenceKind"], json!("local"), "{answer}");

    // Switch to Tailscale through the RPC; the answer already carries it and
    // the next start honors it.
    let answer = rpc
        .call(
            zeron_rpc::methods::SET_DIRECT_SYNC_KIND,
            json!({ "kind": "tailscale" }),
        )
        .await
        .expect("SetDirectSyncKind tailscale answers");
    assert_eq!(answer["preferenceKind"], json!("tailscale"), "{answer}");
    assert_eq!(answer["kind"], json!("tailscale"), "{answer}");
    local.shutdown().await;
    drop(local);

    let tailscale = assemble(host_config(host_dir.path(), None)).await;
    let status = tailscale.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(
        status.kind,
        Some(zeron_engine::direct_sync::DirectSyncKind::Tailscale)
    );
    assert_eq!(
        status.preference_kind,
        Some(zeron_engine::direct_sync::DirectSyncKind::Tailscale)
    );
    tailscale.shutdown().await;
}
