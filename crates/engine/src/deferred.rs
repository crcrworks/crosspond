//! An engine served before its profile is open. Identity (`EngineInfo`) and
//! the auth surface answer at once; every other call waits until the profile
//! assembles — immediately for local, development and already-resolved
//! synced profiles, after the viewport finishes organization onboarding for a
//! captured synced session that doesn't have one yet. Existing subscriptions
//! attach to the assembled service without reconnecting.
//!
//! While the account still has setup to finish (signed in, no organization
//! chosen: [`DeferredState::Onboarding`]), plugin and template calls answer
//! at once with `setup_incomplete` (`RpcError::Capability`), the app's cue
//! to say "Finish setting up your account", instead of hanging until setup
//! ends. Every other call waits exactly as before (the GPUI app's onboarding
//! relies on it).
//!
//! Both owners of a desktop engine use it: the app's background engine
//! ([`crate::Engine::run_managed`]) and the app's in-process fallback.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Mutex, OnceCell, watch};
use tokio::task::JoinHandle;
use zeron_proto::{EngineInfo, WorkspaceScope};
use zeron_rpc::{RpcError, RpcReply, RpcService, methods};

use crate::rpc::AuthRpc;
use crate::{Auth, AuthState, Engine, EngineConfig, EngineProfile, EngineRuntime, InstanceLock};

/// Where assembly stands.
#[derive(Clone, Debug)]
pub enum DeferredState {
    /// Signed in, but the account's setup isn't finished (no organization
    /// chosen): assembly hasn't started and may not for a long while.
    Onboarding,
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
                DeferredState::Onboarding if crate::plugins::handles(method) => {
                    return Err(RpcError::Capability(SETUP_INCOMPLETE.into()));
                }
                DeferredState::Onboarding | DeferredState::Waiting => {}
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

/// What a call that needs the workspace answers while the account's setup
/// isn't finished: the app says "Finish setting up your account".
pub const SETUP_INCOMPLETE: &str = "setup_incomplete";

/// Why assembly has not started, in one line for the log. `None` when nothing
/// stands in the way.
///
/// An engine that answers on its port and assembles nothing looks alive and
/// does nothing: no chats, no sync, no plugins, no direct-sync listener. It
/// has to say which state it is waiting out — issue #206 was a production
/// engine parked here with only "IPC server listening" in its log.
fn deferral_reason(state: &AuthState) -> Option<String> {
    match state {
        AuthState::NeedsOrganization { user } => Some(format!(
            "signed in as {} but no workspace is selected: run `zeron login` on this machine to pick one, \
             or turn on “Keep chats on this device” to run the local profile instead",
            user.email
        )),
        AuthState::SignedOut => Some(
            "not signed in, and no local profile was resolved: sign in, or sign out fully to run the \
             local profile"
                .to_string(),
        ),
        AuthState::SignedIn { .. } => None,
    }
}

/// How often a deferred engine repeats why it is not assembling when nothing
/// has changed (long enough to stay quiet in the app's usual few-second
/// onboarding, short enough that an operator reading the log of a host parked
/// for hours finds the reason near the end of it).
const DEFERRAL_REMINDER: Duration = Duration::from_secs(300);

/// Wait for assembly's outcome.
pub async fn wait(state: &mut watch::Receiver<DeferredState>) -> Result<(), String> {
    loop {
        let current = { state.borrow().clone() };
        match current {
            DeferredState::Onboarding | DeferredState::Waiting => {}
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
    /// The profile was known at startup: no onboarding stands between
    /// startup and assembly.
    pub profile_is_resolved: bool,
    /// The assembled runtime, once there is one.
    pub runtime: Arc<Mutex<Option<EngineRuntime>>>,
    pub refresh_task: JoinHandle<()>,
    state_tx: Option<watch::Sender<DeferredState>>,
    state: watch::Receiver<DeferredState>,
    assembled: Arc<OnceCell<Arc<dyn RpcService>>>,
    initial_profile: Option<Option<EngineProfile>>,
}

impl DeferredEngine {
    /// Resolve auth and identity (no stores opened yet).
    pub async fn prepare(config: &EngineConfig) -> anyhow::Result<Self> {
        let auth = Engine::build_auth(config).await;
        let workspace_scope = Engine::initial_workspace_scope(&auth);
        let initial_profile = Engine::resolve_profile(config, &auth, workspace_scope)?;
        let profile_is_resolved = initial_profile.is_some();
        if !profile_is_resolved {
            // Nothing will be assembled until a workspace is chosen, and this
            // process otherwise serves its port and looks healthy. Say so once,
            // at the moment the decision is made.
            let reason = deferral_reason(&auth.state())
                .unwrap_or_else(|| "the workspace profile could not be resolved".to_string());
            tracing::warn!(
                data_dir = %config.data_dir.display(),
                ?workspace_scope,
                reason = %reason,
                "engine assembly deferred: nothing is served until a workspace is chosen"
            );
            if config.direct.is_some() {
                tracing::warn!(
                    "direct sync is configured but not served until the engine assembles: no listener, \
                     no port, and no <data dir>/direct/pairing.txt until then"
                );
            }
        }
        let engine_info = Engine::engine_info(config, workspace_scope)?;
        let refresh_task = auth.spawn_refresh_loop();
        let (state_tx, state) = watch::channel(if profile_is_resolved {
            DeferredState::Waiting
        } else {
            DeferredState::Onboarding
        });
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
            profile_is_resolved,
            runtime: Arc::new(Mutex::new(None)),
            refresh_task,
            state_tx: Some(state_tx),
            state,
            assembled,
            initial_profile: Some(initial_profile),
        })
    }

    /// Watch assembly's outcome.
    pub fn state(&self) -> watch::Receiver<DeferredState> {
        self.state.clone()
    }

    /// Assemble in the background: first waiting for sign-in to pick an
    /// organization when the captured session has none. `served_ipc_port` is
    /// the port this process actually serves (agents' injected MCP server
    /// dials it); `on_ready` runs once the runtime is open, before data
    /// calls are released. Call once.
    pub fn spawn_boot(
        &mut self,
        config: EngineConfig,
        lock: InstanceLock,
        served_ipc_port: Option<u16>,
        on_ready: impl FnOnce(&EngineRuntime) + Send + 'static,
    ) -> JoinHandle<()> {
        let state_tx = self.state_tx.take().expect("spawn_boot called twice");
        let initial_profile = self
            .initial_profile
            .take()
            .expect("spawn_boot called twice");
        let auth = self.auth.clone();
        let workspace_scope = self.workspace_scope;
        let runtime_slot = self.runtime.clone();
        let assembled = self.assembled.clone();
        // Agents' MCP servers get the scoped token, never the app's.
        let ipc_token_file = zeron_rpc::ipc_auth::agent_token_path(&config.data_dir);
        // The instance lock rides into the boot task and is consumed by
        // assembly — held through sign-in onboarding too, because this
        // process owns the data dir from the moment it decided to host it.
        tokio::spawn(async move {
            let profile = match initial_profile {
                Some(profile) => profile,
                None => {
                    let mut auth_state = auth.watch_state();
                    // Parking here is invisible to every caller (they wait by
                    // design, the app shows its own setup screen), so the log
                    // carries the reason: once at the moment the wait starts
                    // (prepare already said why), again when the account's
                    // state changes, and a reminder while it stays put.
                    let mut announced = {
                        let state = auth_state.borrow().clone();
                        deferral_reason(&state)
                    };
                    let mut reminder = tokio::time::interval(DEFERRAL_REMINDER);
                    reminder.tick().await;
                    loop {
                        let state = auth_state.borrow().clone();
                        if state.is_signed_in() {
                            if announced.is_some() {
                                tracing::info!("workspace chosen: assembling now");
                            }
                            break;
                        }
                        if matches!(state, AuthState::SignedOut) {
                            let reason = "signed out while waiting for workspace onboarding, so nothing \
                                          will be assembled"
                                .to_string();
                            tracing::warn!(reason = %reason, "engine assembly deferred");
                            state_tx.send_replace(DeferredState::Failed(reason));
                            return;
                        }
                        let Some(reason) = deferral_reason(&state) else {
                            break;
                        };
                        if announced.as_deref() != Some(reason.as_str()) {
                            tracing::warn!(
                                reason = %reason,
                                "engine assembly deferred: waiting for the account's workspace onboarding"
                            );
                            announced = Some(reason.clone());
                        }
                        tokio::select! {
                            changed = auth_state.changed() => {
                                if changed.is_err() {
                                    let reason = "authentication state closed before workspace \
                                                  onboarding"
                                        .to_string();
                                    tracing::warn!(reason = %reason, "engine assembly deferred");
                                    state_tx.send_replace(DeferredState::Failed(reason));
                                    return;
                                }
                            }
                            _ = reminder.tick() => {
                                tracing::warn!(
                                    reason = %reason,
                                    "engine assembly still deferred: nothing is served until a workspace is chosen"
                                );
                            }
                        }
                    }
                    match Engine::resolve_profile(&config, &auth, workspace_scope) {
                        Ok(Some(profile)) => {
                            // Set up: assembling now, so calls wait for it.
                            state_tx.send_replace(DeferredState::Waiting);
                            profile
                        }
                        Ok(None) => {
                            state_tx.send_replace(DeferredState::Failed(
                                "workspace onboarding completed without an organization".into(),
                            ));
                            return;
                        }
                        Err(err) => {
                            state_tx.send_replace(DeferredState::Failed(err.to_string()));
                            return;
                        }
                    }
                }
            };

            match Engine::assemble_runtime_with_lock(&config, auth, profile, lock).await {
                Ok(runtime) => {
                    let service: Arc<dyn RpcService> = runtime.core().rpc_service();
                    if let Some(port) = served_ipc_port {
                        // (Its bearer first: a run revived on boot waits
                        // on the port, then reads both.)
                        runtime.core().sessions.set_ipc_token_file(ipc_token_file);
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

    /// The staging pass: signed in with no organization chosen, plugin and
    /// template calls answer at once with `setup_incomplete` instead of
    /// hanging until setup finishes; every other call waits as it always did.
    #[tokio::test]
    async fn calls_answer_setup_incomplete_while_the_account_is_being_set_up() {
        let (state_tx, state) = watch::channel(DeferredState::Onboarding);
        let (_dir, rpc) = engine(state);
        for method in [
            methods::LIST_PLUGINS,
            methods::WATCH_PLUGINS,
            methods::INSTALL_PLUGIN,
            methods::LIST_TEMPLATES,
            methods::USE_TEMPLATE,
            methods::DESCRIBE_APP,
            methods::CHECK_PLUGIN_UPDATES,
        ] {
            let answered = tokio::time::timeout(Duration::from_secs(1), rpc.handle(method, serde_json::json!({})))
                .await
                .unwrap_or_else(|_| panic!("{method} hung during setup"));
            assert!(
                matches!(&answered, Err(RpcError::Capability(code)) if code == SETUP_INCOMPLETE),
                "{method}: {:?}",
                answered.err()
            );
        }
        // Identity still answers; everything else waits, unanswered, as before.
        assert!(rpc.handle(methods::ENGINE_INFO, serde_json::json!({})).await.is_ok());
        for method in [methods::WATCH_CHATS, methods::LIST_HARNESSES, methods::MUTATE, methods::QUEUE_MESSAGE] {
            let waiting = tokio::time::timeout(Duration::from_millis(100), rpc.handle(method, serde_json::json!({}))).await;
            assert!(waiting.is_err(), "{method} waits for the workspace");
        }

        // Set up and assembling: calls wait (briefly) for it, as before.
        state_tx.send_replace(DeferredState::Waiting);
        let waiting = tokio::time::timeout(Duration::from_millis(100), rpc.handle(methods::LIST_PLUGINS, serde_json::json!({}))).await;
        assert!(waiting.is_err(), "assembling: waits rather than refusing");
        // And a failed assembly still answers its reason.
        state_tx.send_replace(DeferredState::Failed("boom".into()));
        let failed = rpc.handle(methods::LIST_PLUGINS, serde_json::json!({})).await;
        assert!(matches!(failed, Err(RpcError::Failed(m)) if m == "boom"));
    }

    fn user() -> crate::AuthUser {
        crate::AuthUser {
            id: "user-1".into(),
            email: "person@example.com".into(),
            name: None,
        }
    }

    /// A deferred engine has to be able to say why it isn't assembling: signed in
    /// with no workspace chosen names the account, the action that resolves it,
    /// and the local-profile alternative (issue #206).
    #[test]
    fn the_deferral_reason_names_the_workspace_and_the_way_out() {
        let reason = deferral_reason(&AuthState::NeedsOrganization { user: user() })
            .expect("signed in without a workspace defers assembly");
        assert!(reason.contains("person@example.com"), "{reason}");
        assert!(reason.contains("no workspace is selected"), "{reason}");
        assert!(reason.contains("zeron login"), "{reason}");
        assert!(reason.contains("Keep chats on this device"), "{reason}");
    }

    /// A resolved profile is the only state that assembles; the other two say
    /// what they are waiting for.
    #[test]
    fn only_a_selected_workspace_assembles() {
        assert!(
            deferral_reason(&AuthState::SignedIn {
                user: user(),
                org_id: Some("org-1".into())
            })
            .is_none()
        );
        let signed_out = deferral_reason(&AuthState::SignedOut).expect("signed out defers");
        assert!(signed_out.contains("not signed in"), "{signed_out}");
    }
}
