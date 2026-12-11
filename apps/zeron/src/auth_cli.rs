//! `zeron login` / `zeron logout` / `zeron status` — the standalone account surface.
//!
//! There is no account any more (ADR 0083, issue #436 phase 4): `login` and
//! `logout` stay as commands so a script or a habit of typing them gets an
//! answer instead of a "no such subcommand", and say what replaced them. `status`
//! reports what a new engine would do — this machine's own workspace, or a Cloud
//! runner's enrolled identity — and whether an engine is running.

use zeron_engine::{AuthState, Engine, EngineConfig, InstanceLock, WorkspaceScope};

#[derive(Debug, PartialEq, Eq)]
struct MachineStatus {
    mode: &'static str,
    auth: String,
    healthy: bool,
}

fn machine_status(scope: WorkspaceScope, auth: &AuthState) -> MachineStatus {
    match scope {
        // The local profile is the whole story for a machine nobody signed in
        // to: it opens its own workspace, and its bearer is its own
        // (`ZERON_DIRECT_SYNC`, a paired host, or a dev `ZERON_EDGE_TOKEN`).
        WorkspaceScope::Local => MachineStatus {
            mode: "local",
            auth: "this machine (no account)".into(),
            healthy: true,
        },
        WorkspaceScope::Development => MachineStatus {
            mode: "development",
            auth: "dev bearer".into(),
            healthy: true,
        },
        WorkspaceScope::Synced => match auth {
            AuthState::SignedIn { user, org_id } => MachineStatus {
                mode: "synced",
                auth: format!(
                    "Cloud device {}{}",
                    user.id,
                    org_id
                        .as_ref()
                        .map(|org| format!(" (workspace {org})"))
                        .unwrap_or_default()
                ),
                healthy: true,
            },
            AuthState::SignedOut => MachineStatus {
                mode: "synced",
                auth: "its enrolled key no longer authenticates — re-enroll the Cloud device".into(),
                healthy: false,
            },
        },
    }
}

/// `zeron login`: there is nothing to sign in to. Says what replaced it.
pub async fn login(config: EngineConfig) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data_dir)?;
    let _lock = engine_lock(&config, "sign in")?;
    let auth = Engine::build_auth(&config).await;
    if let Some(runner) = auth.runner_identity() {
        println!(
            "This is a Cloud device ({}) — it authenticates with its enrolled key; there is nothing to sign in to.",
            runner.device_id()
        );
        return Ok(());
    }
    println!("Crosspond has no accounts, so there is nothing to sign in to.");
    println!(
        "A machine opens its own workspace. To work with another one, pair it in \
         Settings → Devices (`crosspond-sync://…`), or run this engine with \
         ZERON_DIRECT_SYNC=1 to serve its rooms."
    );
    Ok(())
}

/// `zeron logout`: forget a session left over from a build that had accounts.
pub async fn logout(config: EngineConfig) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data_dir)?;
    let _lock = engine_lock(&config, "sign out")?;
    let session = config.data_dir.join("session.json");
    if session.is_file() {
        std::fs::remove_file(&session)?;
        println!(
            "Removed the account session left over from an earlier build ({}).",
            session.display()
        );
    }
    println!("There is no account to sign out of: this machine opens its own workspace.");
    Ok(())
}

/// `zeron status`: report the fixed scope a new engine would select, what its
/// bearer is, and engine liveness.
pub async fn status(config: EngineConfig) -> anyhow::Result<()> {
    let auth = Engine::build_auth(&config).await;
    let next_scope = Engine::initial_workspace_scope(&auth);
    let scope = live_engine_scope(config.ipc_port, &config.data_dir)
        .await
        .unwrap_or(next_scope);
    let machine = machine_status(scope, &auth.state());
    println!("Data dir: {}", config.data_dir.display());
    println!("Edge:     {}", config.edge_url);
    if let Some(runner) = auth.runner_identity() {
        println!(
            "Runner:   Cloud device {} (org {}, user {})",
            runner.device_id(),
            runner.org_id(),
            runner.user_id()
        );
    }
    println!("Mode:     {}", machine.mode);
    println!("Auth:     {}", machine.auth);
    if let Some(sync) = direct_sync_line(&config.data_dir) {
        println!("Direct:   {sync}");
    }
    match InstanceLock::holder(&config.data_dir) {
        Some(pid) => println!("Engine:   running (pid {pid})"),
        None => println!("Engine:   not running"),
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], config.ipc_port));
    let ipc = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500));
    println!(
        "IPC:      {} 127.0.0.1:{}",
        if ipc.is_ok() {
            "listening on"
        } else {
            "not listening on"
        },
        config.ipc_port
    );
    if !machine.healthy {
        std::process::exit(1);
    }
    Ok(())
}

/// Whether this machine serves direct sync, and to what: read from the file the
/// listener leaves behind, never from the service (which may not be running).
fn direct_sync_line(data_dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join("direct").join("pairing.txt")).ok()?;
    let pairing = zeron_sync::direct::Pairing::parse(raw.trim()).ok()?;
    let devices = zeron_sync::direct::DeviceTokens::load(
        data_dir,
        &zeron_sync::device_name::local_device_name("cli"),
    )
    .map(|tokens| tokens.devices().len())
    .unwrap_or(0);
    Some(format!(
        "serving at {} ({devices} paired device(s))",
        pairing.base_url()
    ))
}

/// Prefer the immutable scope of a live runtime. Falling back to the next-boot
/// derivation is correct when no engine is listening and tolerant of old
/// daemons that predate EngineInfo.
async fn live_engine_scope(ipc_port: u16, data_dir: &std::path::Path) -> Option<WorkspaceScope> {
    let client = zeron_rpc::connect_ipc(ipc_port, Some(data_dir))
        .await
        .ok()?;
    let value = client
        .call(zeron_rpc::methods::ENGINE_INFO, serde_json::json!({}))
        .await
        .ok()?;
    serde_json::from_value::<zeron_engine::EngineInfo>(value)
        .ok()
        .map(|info| info.workspace_scope)
}

/// The same exclusive data-dir lock the engine holds for its lifetime: taken for
/// the whole login/logout mutation so we never delete a session out from under a
/// running engine.
fn engine_lock(config: &EngineConfig, verb: &str) -> anyhow::Result<InstanceLock> {
    InstanceLock::acquire(&config.data_dir).map_err(|err| {
        anyhow::anyhow!(
            "{err}\nCannot {verb} while an engine is running — stop it first \
             (`zeron daemon stop`, or quit the Crosspond app), or use the running UI instead."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_engine::{AuthUser, HarnessId};

    fn config(data_dir: &std::path::Path) -> EngineConfig {
        EngineConfig {
            data_dir: data_dir.to_path_buf(),
            edge_url: "http://127.0.0.1:1".into(),
            edge_token: None,
            ipc_port: 0,
            default_harness: HarnessId::Mock,
            org_id: None,
            direct: None,
            direct_host: None,
            direct_hosts_file: None,
        }
    }

    #[test]
    fn a_local_machine_is_healthy_without_an_account() {
        let status = machine_status(WorkspaceScope::Local, &AuthState::SignedOut);
        assert_eq!(status.mode, "local");
        assert_eq!(status.auth, "this machine (no account)");
        assert!(status.healthy);
    }

    #[test]
    fn a_synced_machine_must_still_carry_its_identity() {
        let user = AuthUser {
            id: "user-1".into(),
            email: "user@example.com".into(),
            name: None,
        };
        assert!(
            !machine_status(WorkspaceScope::Synced, &AuthState::SignedOut).healthy
        );
        assert!(
            machine_status(
                WorkspaceScope::Synced,
                &AuthState::SignedIn {
                    user,
                    org_id: Some("org-1".into()),
                },
            )
            .healthy
        );
    }

    #[cfg(unix)]
    #[test]
    fn login_and_logout_lock_out_a_running_engine() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let _engine = InstanceLock::acquire(dir.path()).unwrap();

        for verb in ["sign in", "sign out"] {
            let error = engine_lock(&config, verb).unwrap_err().to_string();
            assert!(error.contains("while an engine is running"));
            assert!(error.contains("stop it first"));
        }
    }

    #[tokio::test]
    async fn logout_removes_a_session_an_older_build_left() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let session = dir.path().join("session.json");
        std::fs::write(
            &session,
            r#"{"refreshToken":"refresh-1","user":{"id":"user-1","email":"user@example.com"},"orgId":"org-1"}"#,
        )
        .unwrap();

        logout(config.clone()).await.unwrap();

        assert!(!session.exists());
        let after = Engine::build_auth(&config).await;
        assert_eq!(
            Engine::initial_workspace_scope(&after),
            WorkspaceScope::Local
        );
    }
}
