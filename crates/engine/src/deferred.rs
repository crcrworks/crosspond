//! An engine served before its profile is open. Identity (`EngineInfo`) and
//! the auth surface answer at once; every other call waits until the profile
//! assembles — a store open, not an account step: the profile is resolved at
//! startup and assembly never waits for sign-in or organization onboarding
//! (ADR 0042). Existing subscriptions attach to the assembled service without
//! reconnecting.
//!
//! Both owners of a desktop engine use it: the app's background engine
//! ([`crate::Engine::run_managed`]) and the app's in-process fallback.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{Mutex, OnceCell, watch};
use tokio::task::JoinHandle;
use zeron_proto::{EngineInfo, WorkspaceScope};
use zeron_rpc::{RpcError, RpcReply, RpcService, methods};

use crate::rpc::AuthRpc;
use crate::{Auth, Engine, EngineConfig, EngineProfile, EngineRuntime, InstanceLock};

/// Where assembly stands.
#[derive(Clone, Debug)]
pub enum DeferredState {
    /// Assembling (or about to): data calls wait, briefly.
    Waiting,
    Ready,
    Failed(String),
}

/// Serves engine identity and AuthRpc immediately, then holds data calls only
/// until the runtime assembles.
struct DeferredEngineRpc {
    auth: AuthRpc,
    engine_info: EngineInfo,
    state: watch::Receiver<DeferredState>,
    service: Arc<OnceCell<Arc<dyn RpcService>>>,
}

#[async_trait]
impl RpcService for DeferredEngineRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if method == methods::ENGINE_INFO {
            return RpcReply::value(&self.engine_info);
        }
        if method == methods::ENGINE_READY {
            let mut state = self.state.clone();
            return match wait(&mut state).await {
                Ok(()) => RpcReply::value(&serde_json::json!({ "ready": true })),
                Err(message) => Err(RpcError::Failed(message)),
            };
        }
        if AuthRpc::handles(method) {
            return self.auth.handle(method, params).await;
        }

        let mut state = self.state.clone();
        loop {
            let current = { state.borrow().clone() };
            match current {
                DeferredState::Waiting => {}
                DeferredState::Ready => {
                    let service = self.service.get().ok_or_else(|| {
                        RpcError::Failed("engine became ready without an RPC service".into())
                    })?;
                    return service.handle(method, params).await;
                }
                DeferredState::Failed(message) => return Err(RpcError::Failed(message)),
            }
            state.changed().await.map_err(|_| RpcError::Closed)?;
        }
    }
}

/// Wait for assembly's outcome.
pub async fn wait(state: &mut watch::Receiver<DeferredState>) -> Result<(), String> {
    loop {
        let current = { state.borrow().clone() };
        match current {
            DeferredState::Waiting => {}
            DeferredState::Ready => return Ok(()),
            DeferredState::Failed(message) => return Err(message),
        }
        state
            .changed()
            .await
            .map_err(|_| "engine assembly ended without a result".to_string())?;
    }
}

/// A desktop engine between "identity known" and "profile open".
pub struct DeferredEngine {
    /// The service to serve — over the in-memory transport, the IPC port, or
    /// both. Identity and auth now; everything else once assembled.
    pub service: Arc<dyn RpcService>,
    pub engine_info: EngineInfo,
    pub auth: Auth,
    pub workspace_scope: WorkspaceScope,
    /// The profile assembly opens, taken by [`DeferredEngine::spawn_boot`].
    pub profile: Option<EngineProfile>,
    /// The assembled runtime, once there is one.
    pub runtime: Arc<Mutex<Option<EngineRuntime>>>,
    pub refresh_task: JoinHandle<()>,
    state_tx: Option<watch::Sender<DeferredState>>,
    state: watch::Receiver<DeferredState>,
    assembled: Arc<OnceCell<Arc<dyn RpcService>>>,
}

impl DeferredEngine {
    /// Resolve auth and identity (no stores opened yet).
    pub async fn prepare(config: &EngineConfig) -> anyhow::Result<Self> {
        let auth = Engine::build_auth(config).await;
        let workspace_scope = Engine::initial_workspace_scope(&auth);
        // Resolved here, never later: nothing about the account holds assembly
        // (ADR 0042), so the only thing between this and a runtime is opening it.
        let profile = Engine::resolve_profile(config, &auth, workspace_scope)?;
        tracing::info!(
            ?workspace_scope,
            store = %profile.store_root().display(),
            "engine profile resolved"
        );
        let engine_info = Engine::engine_info(config, workspace_scope)?;
        let refresh_task = auth.spawn_refresh_loop();
        let (state_tx, state) = watch::channel(DeferredState::Waiting);
        let assembled = Arc::new(OnceCell::new());
        let service: Arc<dyn RpcService> = Arc::new(DeferredEngineRpc {
            auth: AuthRpc::new(auth.clone()),
            engine_info: engine_info.clone(),
            state: state.clone(),
            service: assembled.clone(),
        });
        Ok(Self {
            service,
            engine_info,
            auth,
            workspace_scope,
            profile: Some(profile),
            runtime: Arc::new(Mutex::new(None)),
            refresh_task,
            state_tx: Some(state_tx),
            state,
            assembled,
        })
    }

    /// Watch assembly's outcome.
    pub fn state(&self) -> watch::Receiver<DeferredState> {
        self.state.clone()
    }

    /// Assemble in the background. `served_ipc_port` is the port this process
    /// actually serves (agents' injected MCP server dials it); `run_tokens`
    /// is the registry the IPC server checks, so a run's own token names its
    /// chat (a server minted against another registry makes every stdio
    /// `zeron mcp` dial with a token it doesn't know); `on_ready` runs once
    /// the runtime is open, before data calls are released. Call once.
    pub fn spawn_boot(
        &mut self,
        config: EngineConfig,
        lock: InstanceLock,
        served_ipc_port: Option<u16>,
        run_tokens: Arc<zeron_rpc::ipc_auth::RunTokens>,
        on_ready: impl FnOnce(&EngineRuntime) + Send + 'static,
    ) -> JoinHandle<()> {
        let state_tx = self.state_tx.take().expect("spawn_boot called twice");
        let profile = self.profile.take().expect("spawn_boot called twice");
        let auth = self.auth.clone();
        let runtime_slot = self.runtime.clone();
        let assembled = self.assembled.clone();
        // Agents' MCP servers get the scoped token, never the app's.
        let ipc_token_file = zeron_rpc::ipc_auth::agent_token_path(&config.data_dir);
        // The instance lock rides into the boot task and is consumed by
        // assembly: this process owns the data dir from the moment it decided
        // to host it.
        tokio::spawn(async move {
            match Engine::assemble_runtime_with_lock(&config, auth, profile, lock).await {
                Ok(runtime) => {
                    // The desktop engine's startup path (managed background and
                    // the app's in-process fallback): reclaim stale managed
                    // worktrees after assembly, as Engine::run does for
                    // headless (issue #1038).
                    runtime.core_arc().start_worktree_sweep();
                    let service: Arc<dyn RpcService> = runtime.rpc_service_with_direct();
                    if let Some(port) = served_ipc_port {
                        // (Its bearer first: a run revived on boot waits
                        // on the port, then reads both.)
                        runtime.core().sessions.set_ipc_token_file(ipc_token_file);
                        runtime
                            .core()
                            .sessions
                            .set_run_tokens(run_tokens, config.data_dir.clone());
                        // Agents' Crosspond tools come from this engine itself.
                        if let Err(err) = runtime.core().sessions.serve_mcp_endpoint(service.clone()).await {
                            tracing::warn!(error = %err, "agent MCP endpoint not served; agents get `zeron mcp`");
                        }
                        runtime.core().sessions.set_ipc_port(port);
                    } else {
                        // None is coming: a revived run needn't wait for one.
                        runtime.core().sessions.set_no_ipc_port();
                    }
                    on_ready(&runtime);
                    *runtime_slot.lock().await = Some(runtime);
                    if assembled.set(service).is_err() {
                        state_tx.send_replace(DeferredState::Failed(
                            "engine RPC service was assembled more than once".into(),
                        ));
                        return;
                    }
                    state_tx.send_replace(DeferredState::Ready);
                }
                Err(err) => {
                    tracing::error!(error = %err, "engine assembly failed");
                    state_tx.send_replace(DeferredState::Failed(format!("{err:#}")));
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn engine(state: watch::Receiver<DeferredState>) -> (tempfile::TempDir, DeferredEngineRpc) {
        let dir = tempfile::tempdir().unwrap();
        let auth = crate::Auth::new(crate::AuthConfig::new("https://edge.invalid", dir.path()));
        let rpc = DeferredEngineRpc {
            auth: AuthRpc::new(auth),
            engine_info: EngineInfo {
                device_id: "device-1".into(),
                workspace_scope: WorkspaceScope::Local,
                cursor_sdk_version: None,
                capabilities: Vec::new(),
                build: None,
            },
            state,
            service: Arc::new(OnceCell::new()),
        };
        (dir, rpc)
    }

    /// Identity answers at once; a data call waits for assembly and for nothing
    /// else — no account step can hold it (ADR 0042).
    #[tokio::test]
    async fn data_calls_wait_for_assembly_only() {
        let (state_tx, state) = watch::channel(DeferredState::Waiting);
        let (_dir, rpc) = engine(state);
        assert!(rpc.handle(methods::ENGINE_INFO, serde_json::json!({})).await.is_ok());
        for method in [
            methods::LIST_PLUGINS,
            methods::WATCH_PLUGINS,
            methods::LIST_TEMPLATES,
            methods::WATCH_CHATS,
            methods::LIST_HARNESSES,
            methods::MUTATE,
            methods::QUEUE_MESSAGE,
        ] {
            let waiting = tokio::time::timeout(Duration::from_millis(100), rpc.handle(method, serde_json::json!({}))).await;
            assert!(waiting.is_err(), "{method} waits for the runtime, not for an account");
        }
        // A failed assembly answers its reason instead of waiting forever.
        state_tx.send_replace(DeferredState::Failed("boom".into()));
        let failed = rpc.handle(methods::LIST_PLUGINS, serde_json::json!({})).await;
        assert!(matches!(failed, Err(RpcError::Failed(m)) if m == "boom"));
    }
}
