//! Settings → Devices' direct-sync toggle (issue #626): the explicit choice
//! is persisted, applied on the next start, and leaves the existing pin /
//! devices.json / pairing.txt material intact across OFF and ON.
//!
//! One test per binary: it owns its process environment so a developer
//! machine's live ZERON_DIRECT_SYNC* vars cannot steer it, and it uses an
//! ephemeral loopback port instead of the fixed default 47821 (which a live
//! host on the machine may already hold).

use std::ffi::OsString;

use serde_json::json;
use zeron_engine::{
    DirectBind, DirectServeConfig, Engine, EngineConfig, EngineRuntime, HarnessId,
    WorkspaceScope,
};

const DIRECT_ENV: [&str; 5] = [
    "ZERON_DIRECT_SYNC",
    "ZERON_DIRECT_SYNC_PORT",
    "ZERON_DIRECT_SYNC_HOST",
    "ZERON_DIRECT_SYNC_BIND",
    "ZERON_DIRECT_SYNC_TAILSCALE",
];

/// Clears the direct-sync environment for this single-test binary and restores
/// it when the guard drops (including on panic).
struct ClearDirectEnv(Vec<(&'static str, Option<OsString>)>);

impl ClearDirectEnv {
    fn new() -> Self {
        let saved = DIRECT_ENV
            .iter()
            .map(|key| {
                let value = std::env::var_os(key);
                // SAFETY: this test binary has one test, no concurrent env use.
                unsafe { std::env::remove_var(key) };
                (*key, value)
            })
            .collect();
        Self(saved)
    }

    fn set_port(&self, port: u16) {
        // SAFETY: as above, single-test binary.
        unsafe {
            std::env::set_var("ZERON_DIRECT_SYNC_PORT", port.to_string());
        }
    }

    fn clear_port(&self) {
        // SAFETY: as above, single-test binary.
        unsafe {
            std::env::remove_var("ZERON_DIRECT_SYNC_PORT");
        }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_direct_sync_toggle_persists_and_keeps_the_pairing_material() {
    let env = ClearDirectEnv::new();
    let host_dir = tempfile::tempdir().unwrap();
    let material_dir = zeron_sync::direct::pairing::material_dir(host_dir.path());
    let read_material = || -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(&material_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        std::fs::read(entry.path()).ok().map(|bytes| (name, bytes))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    // Pick a free loopback port so a live host on the machine's fixed default
    // port cannot make this test flaky.
    let port = {
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).expect("pick a free port");
        listener.local_addr().expect("port").port()
    };

    // First start: explicit ephemeral loopback config, so material exists.
    let host = assemble(host_config(
        host_dir.path(),
        Some(DirectServeConfig::new(port).with_bind(DirectBind::Loopback)),
    ))
    .await;
    let server = host.direct_server().expect("direct listener runs");
    assert_eq!(server.port(), port);
    let before = read_material();
    assert!(before.contains_key("pairing.txt"), "pairing.txt written");
    assert!(before.contains_key("devices.json"), "devices.json written");

    // Toggle ON explicitly (already running here): persists the choice.
    let rpc = zeron_rpc::memory_client(host.core().rpc_service());
    let answer = rpc
        .call(zeron_rpc::methods::SET_DIRECT_SYNC_ENABLED, json!({ "enabled": true }))
        .await
        .expect("SetDirectSyncEnabled answers");
    assert_eq!(answer["preference"], json!(true), "{answer}");
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["preference"], json!(true), "{answer}");
    assert_eq!(
        zeron_engine::direct_sync::DirectSyncSettings::load(host_dir.path()).enabled(),
        Some(true)
    );
    // Keep the connection kind local across the restart so the advertised
    // loopback pairing string stays identical regardless of the machine's
    // tailnet state.
    rpc.call(
        zeron_rpc::methods::SET_DIRECT_SYNC_KIND,
        json!({ "kind": "local" }),
    )
    .await
    .expect("SetDirectSyncKind local");
    host.shutdown().await;
    drop(host);

    // Restart with no explicit config on the independent port: the persisted
    // ON starts the listener again with the same material. (Persisted ON with
    // a completely unset environment is also covered by direct_sync's pure
    // resolve_direct_config unit tests; the port variable here only keeps the
    // fixed 47821 default from colliding with a live host on the machine.)
    env.set_port(port);
    let host = assemble(host_config(host_dir.path(), None)).await;
    let restarted = host.direct_server().expect("persisted ON starts the listener");
    assert_eq!(restarted.port(), port);
    let status = host.direct_sync();
    assert!(status.enabled, "{status:?}");
    assert_eq!(status.preference, Some(true));
    assert_eq!(status.reason, None);
    assert_eq!(
        read_material(),
        before,
        "the same pin, devices.json and pairing.txt survive OFF/ON"
    );

    // Toggle OFF and restart with the environment clear: the persisted OFF
    // keeps the listener off and the material intact.
    let rpc = zeron_rpc::memory_client(host.core().rpc_service());
    rpc.call(zeron_rpc::methods::SET_DIRECT_SYNC_ENABLED, json!({ "enabled": false }))
        .await
        .expect("SetDirectSyncEnabled false answers");
    host.shutdown().await;
    drop(host);
    env.clear_port();

    let off = assemble(host_config(host_dir.path(), None)).await;
    assert!(off.direct_server().is_none(), "persisted OFF does not listen");
    let status = off.direct_sync();
    assert!(!status.enabled, "{status:?}");
    assert_eq!(status.preference, Some(false));
    let rpc = zeron_rpc::memory_client(off.core().rpc_service());
    let answer = rpc
        .call(zeron_rpc::methods::GET_DIRECT_SYNC, json!({}))
        .await
        .expect("GetDirectSync answers");
    assert_eq!(answer["enabled"], json!(false), "{answer}");
    assert_eq!(answer["preference"], json!(false), "{answer}");
    assert_eq!(read_material(), before, "toggling never rewrites pairing material");
    off.shutdown().await;
}
