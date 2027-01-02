//! zeron-engine — the headless backend: sessions engine, doc host + command executor,
//! run journal + crash recovery, and the IPC RPC server.
//!
//! Spec: ARCHITECTURE.md §5 and docs/research/feature-inventory.md §3. M2 surface:
//! sessions + docs + commands + minimal IPC. Terminals, repos/diffs, uploads, auth,
//! agent accounts, and the device-room host land in later milestones.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
pub use zeron_proto::{EngineInfo, HarnessId, WorkspaceScope};
use zeron_rpc::{RpcError, RpcReply, RpcService, methods};

use zeron_sync::DocsStore;

pub mod acp_registry;
pub mod agent_accounts;

/// A `zeron_rpc` bearer source viewed through preview signaling's own
/// [`zeron_preview::signaling::TokenSource`] seam (direct/pairing edges carry
/// a fixed bearer; a cloud edge carries the account auth source).
struct PreviewTokens(Arc<dyn zeron_rpc::TokenSource>);

#[async_trait]
impl zeron_preview::signaling::TokenSource for PreviewTokens {
    async fn token(&self) -> anyhow::Result<String> {
        self.0
            .token()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }
}

/// Which build this engine is: its git commit and when its executable was
/// built (the file's modification time, in seconds), as
/// `"<commit>.<seconds>"`. Read once, as the engine starts: a binary replaced
/// on disk while it runs leaves its id as it was, so a client can compare it
/// with `zeron-engine --build-id` of the binary there now.
pub fn build_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let built = std::env::current_exe()
            .and_then(std::fs::metadata)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        format!("{}.{built}", env!("ZERON_GIT_COMMIT"))
    })
}
pub mod auth;
pub mod automations;
pub mod bot_dashboards;
pub mod bot_memory;
pub mod bot_model_default;
pub mod bot_mentions;
pub mod bot_skills;
mod bot_thread_limits;
pub mod bot_thread_intents;
pub mod bot_thread_spawn;
pub mod bot_threads;
pub mod bot_turns;
pub mod bots;
mod browser_loop;
pub mod bundled_skills;
mod change_request_store;
pub mod change_requests;
mod chat2_checkpoint;
pub mod chat2_host;
mod chat_persistence;
mod cloud_accounts;
pub mod cloud_client;
pub mod cloud_disk;
pub mod worktree_cleanup;
pub mod collaborations;
pub mod commands;
pub mod commit_credit;
pub mod commitments;
pub mod credentials;
pub mod deferred;
pub mod delegation;
pub mod input_ledger;
pub mod desktop_notify;
pub mod device_stats;
pub mod diff_sync;
pub mod direct_hosts;
pub mod direct_hosts_book;
pub mod direct_sync;
pub mod doc_host;
mod fs_watch;
mod git_tree;
pub mod harness_updates;
pub mod heap;
pub(crate) mod home_index;
mod hosted_models;
mod http_error;
pub mod instance_lock;
pub mod keep_running;
pub mod local_import;
pub mod local_vault;
pub mod vault_host;
pub mod managed;
pub mod mcp_servers;
mod model_catalogs;
pub mod model_publish;
pub mod orchestration;
pub mod peer_links;
pub mod peer_registries;
mod plugin_agents;
pub mod plugins;
pub mod presets;
pub mod privileged;
pub mod profile;
pub mod project_actions;
pub mod registry;
mod remote_transport;
pub mod remote_terminals;
mod reply_images;
pub mod reply_expectations;
pub mod repos;
pub mod rpc;
pub mod run_journal;
pub mod runner;
pub mod self_schedule;
mod send_mode;
pub mod secret_redaction;
pub mod sessions;
mod unread;
pub mod settings_bot;
pub mod seeded;
pub mod shared_bots;
pub mod shared_bots_sync;
pub mod shared_quote;
pub mod shared_redaction;
pub mod user_identity;
pub mod sign_in_catalog;
pub mod source_control;
pub mod spaces;
pub mod spawn_bundle;
pub mod spawn_identity;
pub mod spawns;
pub mod subbots;
pub mod tasks;
pub mod terminals;
pub mod titles;
pub mod tool_output;
mod transcript_history;
mod update_trial;
pub mod uploads;
pub mod usage;
pub mod voice;
pub mod wake_trace;
pub mod wake_update;
pub mod workflow_publish;
pub mod workflow_waits;
pub mod workflows;
pub mod workspace_files;
pub mod workspace_host;
pub mod workspace_search;
mod worktree_settings;

pub use agent_accounts::{AgentAccounts, AgentAccountsConfig};
pub use auth::{Auth, AuthConfig, AuthState, AuthUser};
pub use bot_dashboards::{BotDashboard, BotDashboards};
pub use change_requests::{ChangeRequestCacheKey, CheckoutChangeRequests};
pub use diff_sync::{
    CheckoutDiffSync, DiffFileTextPair, DiffSidecar, DiffSnapshot, TreeSnapshot, TurnSnapshot,
    capture_commit_diff, capture_diff, capture_diff_against, capture_turn_diff,
    discard_working_tree, merge_base, read_diff_file_text, snapshot_tree, working_diff_base,
};
pub use doc_host::{ChatDocHandle, DocHost, DocHostConfig, EdgeConfig};
pub use instance_lock::InstanceLock;
pub use mcp_servers::McpServers;
pub use profile::EngineProfile;
pub use project_actions::ProjectActionsStore;
pub use registry::{HarnessDescriptor, HarnessRegistry, default_registry};
pub use repos::{CheckoutIdentity, Repos, worktree_branch_from_title};
pub use rpc::EngineRpc;
pub use run_journal::{JournalError, RunJournal};
pub use sessions::{JournaledEvent, SessionsEngine, SteerOutcome};
pub use shared_bots::{
    LocalSharedMembership, SharedBotMemorySnapshot, SharedBotSnapshot, SharedBotStore,
    SharedBotSyncSource, SharedMessageDraft,
};
pub use shared_bots_sync::SharedBotSync;
pub use shared_quote::{format_shared_memory_quote, format_shared_message_quote};
pub use shared_redaction::SharedRedactionFilter;
pub use user_identity::{
    UserIdentityStore, UserIdentityView, derive_user_id, grant_signing_payload,
    sign_device_grant, user_id_from_public_key, verify_device_grant, verify_user_id,
};
pub use source_control::{
    BranchHeadContext, ChangeRequestError, ChangeRequestProvider, ChangeRequestResolution,
    ChangeRequestResolver, CheckoutChangeRequestLookup, CheckoutSourceContext, GitHubCli,
    GitRemote, parse_git_remote,
};
pub use spaces::SpacesSync;
pub use terminals::Terminals;
pub use titles::TitleGenerator;
pub use uploads::{AttachmentChunk, Uploads};
pub use workflow_publish::{ForgePublisher, PublishReceipt, PublishRequest, PublishRetryPolicy};
pub use workflow_waits::WorkflowWaits;
pub use workspace_files::WorkspaceFiles;
pub use workspace_host::{
    DEFAULT_ORG_ID, DEFAULT_USER_ID, WORKSPACE_DOC_ID, WorkspaceHost, WorkspaceHostConfig,
};
pub use workspace_search::WorkspaceSearch;
pub use zeron_preview::Scope as PreviewScope;

pub(crate) const LEGACY_UNKNOWN_DEVICE_NAME: &str = "unknown-device";

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Token(#[from] zeron_rpc::TokenError),
    #[error("doc: {0}")]
    Doc(#[from] zeron_doc::DocError),
    #[error("journal: {0}")]
    Journal(#[from] run_journal::JournalError),
    #[error("store: {0}")]
    Store(#[from] zeron_sync::StoreError),
    #[error("harness: {0}")]
    Harness(#[from] zeron_harness::HarnessError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("shared redaction blocked: {0}")]
    SharedRedaction(#[from] zeron_proto::SharedRedactionBlocked),
    #[error("{0}")]
    Other(String),
}

/// Epoch millis now — the doc/journal timestamp base.
pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Data directory (default `~/.zeron`, dev `~/.zeron-dev`).
    pub data_dir: PathBuf,
    /// Edge base URL.
    pub edge_url: String,
    /// Explicit development bearer for edge room joins, and the only way a
    /// local engine joins the hosted edge. A Cloud runner obtains its bearer
    /// from [`Auth`]; a local engine stays offline when this is absent.
    pub edge_token: Option<String>,
    /// Localhost IPC port for the UI.
    pub ipc_port: u16,
    /// Harness for doc-command runs on chats without a workspace `config` row.
    pub default_harness: HarnessId,
    /// Workspace-doc org (`ws/{orgId}` room). `None` = `$ZERON_ORG_ID` or the dev default.
    /// In WorkOS mode the signed-in session's org wins.
    pub org_id: Option<String>,
    /// Serve the chat2/relay protocol from this engine (ADR 0038). `None` =
    /// the engine is a client of the public edge (or offline), as before.
    pub direct: Option<DirectServeConfig>,
    /// The host this engine works *through* instead of the public edge
    /// (ADR 0038, issue #436 §3): a whole
    /// `crosspond-sync://host:port?token=…&pin=…` string. `None` = the edge,
    /// or offline — or this device's host book's active entry, which is where
    /// the interface writes a switch (`crate::direct_hosts_book`). A runtime
    /// that serves its own listener ignores this: an edge and a viewer are
    /// one decision each.
    pub direct_host: Option<String>,
    /// Where this device keeps the hosts it paired with. `None` =
    /// `<data dir>/direct-hosts.json`.
    pub direct_hosts_file: Option<PathBuf>,
}

/// Direct sync, host side: this engine listens on its own TLS port and plays
/// the edge's part for the devices that paired with it. No WorkOS account, no
/// org, no edge in between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectServeConfig {
    /// TCP port for the direct listener. `0` binds an ephemeral port (tests).
    pub port: u16,
    /// Host a pairing string advertises (a tailnet name or LAN IP). `None`
    /// advertises this machine's MagicDNS name when Tailscale is up, else its
    /// name.
    ///
    /// It no longer decides *where* the listener binds: see [`Self::bind`].
    pub host: Option<String>,
    /// Where to listen (issue #436 §3). Never `0.0.0.0` by default: a
    /// listener that advertises a tailnet name used to bind every interface,
    /// which is a wider surface than the name suggests.
    pub bind: DirectBind,
    /// Ask Tailscale who this machine is, and advertise its MagicDNS name
    /// when the CLI answers. Off = advertise the machine name.
    pub discover_tailscale: bool,
}

/// Where a direct listener binds (issue #436 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectBind {
    /// `127.0.0.1` only: no other machine can reach it. The default.
    Loopback,
    /// The tailnet address (`tailscale ip -4`), so only the tailnet can
    /// reach it — plus loopback, which a local client uses. The default when
    /// a tailnet is up and the host advertises a MagicDNS name.
    Tailnet,
    /// One address the operator named (`ZERON_DIRECT_SYNC_BIND`): the escape
    /// hatch, `0.0.0.0` included, for a machine behind a tunnel or a LAN.
    Address(std::net::IpAddr),
}

impl DirectServeConfig {
    /// The port a host listens on unless configured otherwise. Fixed so a
    /// pairing string stays valid across restarts (one constant, shared with
    /// a discovery probe that has no config in hand).
    pub const DEFAULT_PORT: u16 = zeron_sync::direct::pairing::DEFAULT_PORT;

    pub fn new(port: u16) -> Self {
        Self {
            port,
            host: None,
            bind: DirectBind::Loopback,
            discover_tailscale: false,
        }
    }

    /// Advertise `host` to peers. The bind stays loopback unless the caller
    /// picks one: a name in a pairing string is not, by itself, a reason to
    /// open a port to every interface.
    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        self.host = Some(host.into());
        self
    }

    /// Listen where `bind` says (see [`DirectBind`]).
    pub fn with_bind(mut self, bind: DirectBind) -> Self {
        self.bind = bind;
        self
    }

    /// Ask Tailscale who this machine is, and advertise its MagicDNS name
    /// when the CLI answers (issue #436 §2).
    pub fn with_discover_tailscale(mut self, discover: bool) -> Self {
        self.discover_tailscale = discover;
        self
    }

    /// Resolve the addresses to bind. Every variant keeps `127.0.0.1` when
    /// it is not itself loopback, so this machine's own client (and the
    /// pairing file's `127.0.0.1` host) keeps working.
    pub fn bind_addrs(&self) -> Vec<std::net::IpAddr> {
        match self.bind {
            DirectBind::Loopback => vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)],
            DirectBind::Tailnet => {
                // No tailnet address to bind (the CLI went away between the
                // decision and the bind): loopback is the safe answer, and
                // the log's bind list says this host is not reachable from
                // the tailnet yet.
                let mut addrs = tailscale_addresses();
                addrs.push(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
                addrs
            }
            DirectBind::Address(addr) => {
                if addr.is_loopback() {
                    vec![addr]
                } else {
                    vec![addr, std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]
                }
            }
        }
    }
}

/// The tailnet addresses `tailscale status --json` reports for this machine.
/// Empty when the CLI is absent or the backend is not running — a caller then
/// binds loopback rather than every interface.
pub fn tailscale_addresses() -> Vec<std::net::IpAddr> {
    let Ok(status) = zeron_sync::tailscale::read_status() else {
        return Vec::new();
    };
    if !status.is_running() {
        return Vec::new();
    }
    status
        .this_device
        .as_ref()
        .map(|device| {
            device
                .addresses
                .iter()
                .filter_map(|address| address.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The assembled engine core — also constructible without the IPC server for tests
/// and the in-process (headed) mode.
pub struct EngineCore {
    pub sessions: SessionsEngine,
    pub doc_host: DocHost,
    pub workspace: WorkspaceHost,
    pub registry: Arc<HarnessRegistry>,
    pub repos: Repos,
    pub workspace_files: WorkspaceFiles,
    pub terminals: Terminals,
    /// Agents' shell commands on this device ([`commands`]).
    pub commands: commands::Commands,
    /// GUI machines for agents, one per task or thread ([`crate::desktop`],
    /// issue #412).
    pub desktops: Arc<zeron_desktop::Supervisor>,
    /// I/O routing for terminals on other devices (direct link or relay).
    pub remote_terminals: remote_terminals::RemoteTerminals,
    pub project_actions: ProjectActionsStore,
    pub previews: zeron_preview::PreviewService,
    pub change_requests: CheckoutChangeRequests,
    /// The one GitHub client shared by the board, checkout badges, and forge.
    github: GitHubCli,
    pub diff_sync: CheckoutDiffSync,
    pub spaces_sync: SpacesSync,
    pub uploads: Uploads,
    pub agent_accounts: AgentAccounts,
    pub harness_updates: harness_updates::HarnessUpdateCoordinator,
    pub device_id: String,
    /// Which app windows are focused (desktop banners hold back while one is).
    pub viewport_focus: desktop_notify::ViewportFocus,
    /// Local→synced profile import (account-scoped runtimes only).
    pub local_import: Option<local_import::LocalImporter>,
    /// Plugins under `{data}/plugins/` (the plugins contract).
    pub plugins: plugins::Plugins,
    /// Managed external MCP servers (Vault + local store + OAuth + loopback gateway).
    pub mcp_servers: Arc<mcp_servers::McpServers>,
    /// Device-local Vault (`{data_dir}/vault/`).
    pub local_vault: Arc<local_vault::LocalVault>,
    workspace_scope: WorkspaceScope,
    /// Auth service (attached by [`Engine::run`]; a lazy dev-mode instance otherwise).
    auth: std::sync::Mutex<Option<Auth>>,
    /// Peer link cache for `targetDeviceId` routing (attached when edge+auth are ready).
    links: std::sync::Mutex<Option<Arc<zeron_rpc::LinkCache>>>,
    /// Pinned engine-to-engine links, keyed by the peer's device id: a peer
    /// is an additional link beside this engine's edge (ADR 0084 §1).
    peer_links: std::sync::Mutex<Option<Arc<peer_links::PeerLinks>>>,
    /// Release checker (attached by [`Engine::assemble_runtime`]) — the
    /// UpdateStatus stream + ApplyUpdate.
    updater: std::sync::Mutex<Option<zeron_update::Updater>>,
    /// The updater's token-change wake forwarder — owned so shutdown can end it.
    updater_wake: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Cloud runner only: credential broker + heartbeat (dropped on shutdown).
    cloud: std::sync::Mutex<Option<runner::CloudRunner>>,
    /// Exclusive data-dir lock — held for the engine's lifetime (single-instance).
    /// This process's agents, recorded in the data dir so that whatever
    /// a killed engine leaves running is ended by the next one.
    /// The forge workflow publish steps write to (issue #292). Unset until a
    /// caller substitutes one (a test's scripted forge); the RPC service then
    /// keeps the engine's own `gh`. Shared with the publish-retry RPC factory
    /// so a test's forge also answers an automatic retry (issue #911).
    forge: Arc<std::sync::Mutex<Option<Arc<dyn ForgePublisher>>>>,
    /// How a rate-limited `publish-pr` waits and retries (issue #911), shared
    /// across every RPC service built for this engine.
    publish_retry_policy:
        Arc<std::sync::Mutex<crate::workflow_publish::PublishRetryPolicy>>,
    /// The engine-side watcher for durable workflow waits (issue #845).
    workflow_waits: WorkflowWaits,
    /// Owner/member Shared Bot persistence under this device's data dir.
    shared_bots: shared_bots::SharedBotStore,
    /// The member-side pull-only replica loop for Shared Bots, when peer links exist.
    shared_bot_sync: std::sync::Mutex<Option<Arc<shared_bots_sync::SharedBotSync>>>,
    /// Direct sync as this runtime serves it (`GetDirectSync`, ADR 0038):
    /// off until the runtime's listener starts and records the host it
    /// advertises.
    direct_sync: std::sync::Mutex<direct_sync::DirectSyncStatus>,
    /// The hosts file this device was configured with, when one was named
    /// (`EngineConfig::direct_hosts_file`): `None` is the data dir's own.
    direct_hosts_file: std::sync::Mutex<Option<PathBuf>>,
    /// Whether this runtime dials a host it paired with rather than an edge
    /// (issue #436 §3): no listener of its own, no account.
    viewer: std::sync::Mutex<bool>,
    _agent_ledger: zeron_harness::process::registry::Attachment,
    _instance_lock: InstanceLock,
}

impl EngineCore {
    /// Open stores under `data_dir`, wire sessions ⇄ doc host ⇄ workspace host, and
    /// recover stale journals from a previous crash. Identity comes from
    /// `$ZERON_ORG_ID` / `$ZERON_USER_ID` (dev defaults `dev-org` / `dev-user`);
    /// use [`Self::assemble_with_identity`] to pass one explicitly.
    pub fn assemble(
        data_dir: &Path,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
    ) -> Result<Self, EngineError> {
        let org_id = env_or("ZERON_ORG_ID", DEFAULT_ORG_ID);
        let user_id = env_or("ZERON_USER_ID", DEFAULT_USER_ID);
        let profile = EngineProfile::development(data_dir, &org_id, &user_id);
        Self::assemble_with_profile(profile, registry, default_harness, edge)
    }

    pub fn assemble_with_identity(
        data_dir: &Path,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
        org_id: &str,
        user_id: &str,
    ) -> Result<Self, EngineError> {
        let profile = EngineProfile::synced(data_dir, org_id, user_id);
        Self::assemble_with_profile(profile, registry, default_harness, edge)
    }

    /// Assemble the engine against one resolved, immutable workspace profile.
    pub fn assemble_with_profile(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
    ) -> Result<Self, EngineError> {
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        // Single-instance guard: two engines on one data dir would race the
        // SQLite snapshots + journals. Taken before any store opens or the IPC
        // port binds; held (and kernel-released on crash) for the engine's life.
        let lock = InstanceLock::acquire(data_dir)?;
        Self::assemble_with_profile_locked(profile, registry, default_harness, edge, lock)
    }

    /// Assemble against a pre-acquired [`InstanceLock`]. The headed app takes
    /// the lock before binding the IPC port so the listener owner and the
    /// data-dir owner cannot diverge when several viewports bootstrap at once.
    pub fn assemble_with_profile_locked(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
        lock: InstanceLock,
    ) -> Result<Self, EngineError> {
        // A restart launched from inside an agent turn inherits that turn's
        // per-run scratch root (and the previous engine deletes it on drop).
        // Sanitize before any store, recovery, or child reads a dangling temp
        // path.
        zeron_launch::sanitize_process_temp_env();
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        update_trial::refuse_mid_update(data_dir)?;
        // Agents an engine on this data dir left running when it died (a
        // SIGKILL, a crash) are ended; ours are recorded for the next one
        // to do the same. Only with the data dir's lock held.
        let agent_ledger = zeron_harness::process::registry::attach(data_dir);
        zeron_harness::process::registry::sweep_in_background(data_dir);
        let legacy_uploads_root = profile.claim_legacy_uploads_root()?;
        let device_id = load_or_create_device_id(data_dir)?;
        // This device's harness enablement (Settings → Providers) rides the
        // engine data dir — per-device, like the CLI installs it gates.
        registry.load_prefs(data_dir);
        // (Before the store: a first run has none.)
        let async_delegation = Arc::new(orchestration::AsyncDelegation::open(data_dir));
        let store = Arc::new(DocsStore::open(profile.store_root())?);
        if store.recovery().is_some() {
            runner::note_store_recovered(chrono::Utc::now().timestamp_millis());
        }
        let store_for_import = store.clone();
        let journal = Arc::new(RunJournal::open(profile.store_root().join("journals"))?);
        let sessions = SessionsEngine::new(device_id.clone(), journal, registry.clone());
        sessions.set_tool_output_dir(data_dir.join("tool-outputs"));
        // Token usage and API-equivalent cost live in their own append-only
        // store, outside every chat document (issue #680).
        sessions.set_usage_store(usage::UsageStore::new(data_dir));
        // A bot's turns run in its home, and its attached shared skills are
        // linked into it before each one (ADR 0023).
        sessions.set_bot_store(bots::BotStore::new(data_dir));
        sessions.set_async_delegation(async_delegation.clone());
        sessions.set_delegations(delegation::Delegations::open(profile.store_root()));
        let doc_host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: device_id.clone(),
                default_harness,
                edge: edge.clone(),
            },
        );
        // A new version on trial may yet be undone, and a Cloud machine looking
        // for a release would cut off whatever started now: neither starts
        // work until it's decided (`update_trial`, `wake_update`). Said before
        // the host is given anything to run: a message waiting on disk drains
        // as soon as it has its sessions, while the rest is being assembled.
        let holds_work = zeron_update::transaction::in_trial() || wake_update::armed();
        if holds_work {
            doc_host.hold_work();
        }
        // The device's shared bot default (issue #85, ADR 0026): since issue
        // #641 a creation-time initial value, not a live turn layer. Open it
        // before the workspace so an upgrade can snapshot it onto this device's
        // existing unpinned bots during boot.
        let bot_model_default = bot_model_default::BotModelDefault::open(profile.store_root());
        let workspace = WorkspaceHost::open(
            store,
            WorkspaceHostConfig {
                device_id: device_id.clone(),
                device_name: local_device_name(&device_id),
                // `ZERON_DEVICE_PLATFORM` (a Cloud device stamps `cloud`).
                platform: runner::device_platform(),
                org_id: profile.org_id().to_string(),
                user_id: profile.user_id().to_string(),
                edge: edge.clone(),
                // A direct listener makes even a local profile's workspace
                // sync — with this engine, not an account's edge.
                local_only: matches!(profile.scope(), WorkspaceScope::Local) && edge.is_none(),
                // A local profile not dialing a paired host works as itself;
                // a paired host's rows from a viewer snapshot stay its own
                // (issue #832).
                local_workspace: matches!(profile.scope(), WorkspaceScope::Local)
                    && !edge.as_ref().is_some_and(EdgeConfig::is_paired_host),
            },
        )?;
        if !bot_model_default.existing_bots_snapshotted() {
            let default = bot_model_default.get();
            match workspace.snapshot_shared_default_into_bots(default.as_ref(), &device_id) {
                Ok(0) => {}
                Ok(snapshotted) => tracing::info!(
                    snapshotted,
                    "snapshotted the shared bot default onto existing bots"
                ),
                Err(error) => tracing::warn!(
                    %error,
                    "the shared bot default could not be snapshotted onto existing bots"
                ),
            }
            bot_model_default.mark_existing_bots_snapshotted();
        }
        doc_host.set_workspace(workspace.clone());
        let backfilled = doc_host.reconcile_missing_chat_activity(&workspace);
        if backfilled > 0 {
            if workspace.writes_are_local_only() {
                tracing::info!(
                    backfilled,
                    "chat rows backfilled with lastMessageAt from their documents (local-only, authoritative)"
                );
            } else {
                tracing::info!(
                    queued = backfilled,
                    "chat rows with missing lastMessageAt queued for backfill from their documents (not yet authoritative)"
                );
            }
        }
        async_delegation.set_workspace(workspace.clone());
        // Remote spawns (ADR 0084 §3): the parent's durable intents, and the
        // target's accept state. Both exist before boot recovery, because a
        // claim left by a crash is replayed *before* the command drain.
        let spawn_intents = bot_thread_intents::SpawnIntents::open(profile.store_root());
        doc_host.set_spawn_intents(spawn_intents.clone());
        let spawns = spawns::Spawns::open(profile.store_root(), data_dir, &device_id);
        doc_host.set_spawns(spawns.clone());
        // A Cloud machine is made for one chat: it runs each agent as the
        // person chose for Cloud, which the account's registry holds.
        if runner::is_cloud_platform() {
            let workspace = workspace.clone();
            registry.follow_cloud_choices(move |harness| workspace.cloud_agent_choices(harness));
        }
        doc_host.set_sessions(sessions.clone());
        // Bots' home directories (`{data_dir}/bots/<id>`): plain markdown the
        // person and the bot edit, read into each of its turns' prompts.
        doc_host.set_bots(bots::BotStore::new(data_dir));
        // The search index over each bot's `memory/` folder: a disposable
        // derivative of plain files (issue 28). Files are the truth, so a
        // leftover index from an older build is not trusted — the first sweep
        // is what makes the two agree.
        match bot_memory::MemoryIndex::open(
            &data_dir.join("memory-index.sqlite3"),
            &bots::BotStore::new(data_dir).root().to_path_buf(),
        ) {
            Ok(index) => {
                if let Err(error) = index.sync() {
                    tracing::warn!(%error, "bot memory index could not be built at boot");
                }
                doc_host.set_memory_index(index.clone());
                index.watch(&doc_host);
            }
            Err(error) => {
                tracing::warn!(%error, "bot memory index is unavailable; memory_search will say so");
            }
        }
        sessions.follow_chat_deletions(workspace.watch_chats());
        // The one bot Crosspond ships with (design 3.9, issue 39): a profile
        // with no bots at all gets Settings — row, home, conversation and its
        // bundled skills — so the first launch has somewhere to ask for the
        // second bot. A profile that already has bots keeps them; its
        // Settings, if it has one, only has its skills refreshed.
        // What this device offers, probed only when the seed (or a repair)
        // needs it; kept if it was, so the no-agent guidance below can read it
        // without a second probe.
        let offered = std::cell::RefCell::new(None);
        match settings_bot::ensure(
            &workspace,
            &bots::BotStore::new(data_dir),
            &device_id,
            default_harness,
            // Installed harnesses minus the switched-off ones, which is also
            // what `ListHarnesses` answers.
            || {
                let list = registry.enabled_set();
                *offered.borrow_mut() = Some(list.clone());
                list
            },
        ) {
            Ok(true) => tracing::info!("seeded the settings bot"),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "the settings bot could not be seeded"),
        }
        // Issue #752: when no coding agent is installed, Settings' conversation
        // opens with what to do about it (install or sign in from Settings →
        // Providers), so the person does not meet an empty chat whose first
        // turn would fail before it starts. Idempotent by its key.
        if let Some(available) = offered.into_inner()
            && let Some(settings) = workspace.bot(settings_bot::ID).ok().flatten()
            && settings_bot::harness_missing(settings.backend.harness, &available)
            && let Some(chat_id) = settings.conversation_chat_id.as_deref()
        {
            match doc_host
                .open(chat_id)
                .and_then(|handle| {
                    handle
                        .push_engine_message(
                            settings_bot::NO_AGENT_GUIDANCE_KEY,
                            settings_bot::NO_AGENT_GUIDANCE,
                        )
                        .map_err(|error| EngineError::Other(error.to_string()))
                }) {
                Ok(wrote) => tracing::info!(wrote, "settings conversation carries the no-agent guidance"),
                Err(error) => tracing::warn!(%error, "could not write the no-agent guidance into Settings"),
            }
        }
        // The `development` pair is seeded where a home is *made*, which an
        // existing bot's home never is again: a home from before #421 would
        // wait forever for the seed. This walks the rows this device holds and
        // seeds each home once — the `.seeded` record keeps it a no-op after
        // that, and a deleted pair stays deleted (issue #80).
        {
            let store = bots::BotStore::new(data_dir);
            let bots = workspace.read_bots().unwrap_or_default();
            let subbots = workspace.read_subbots().unwrap_or_default();
            let seeded = workflows::seed_development_for_bots(&store, &bots, &subbots);
            if !seeded.is_empty() {
                tracing::info!(homes = ?seeded, "seeded `development` into existing bot homes");
            }
            // The skills the engine ships for its own tools reach a home the
            // same way: a bot's life is mostly reads, so only this walk sees a
            // home that was made before the skill existed.
            let seeded = bundled_skills::seed_for_bots(&store, &bots, &subbots);
            if !seeded.is_empty() {
                tracing::info!(homes = ?seeded, "seeded bundled skills into existing bot homes");
            }
        }
        let plugins = plugins::Plugins::new(data_dir, &device_id);
        plugins.set_workspace(workspace.clone());
        // A service's `zeron.folders()`: where this device's chats and
        // projects are (the built-in Git service works in these alone).
        {
            let (workspace, device_id) = (workspace.clone(), device_id.clone());
            plugins.set_folders(move || {
                let chats = workspace.read_chats().unwrap_or_default();
                let spaces = workspace.read_spaces().unwrap_or_default();
                let mut folders: Vec<String> = chats
                    .into_iter()
                    .filter(|c| c.device_id == device_id)
                    .filter_map(|c| c.cwd)
                    .chain(
                        spaces
                            .into_iter()
                            .filter(|s| s.device_id == device_id)
                            .map(|s| s.path),
                    )
                    .filter(|f| !f.is_empty())
                    .collect();
                folders.sort();
                folders.dedup();
                folders
            });
        }
        // A plugin service's `zeron.notify`: as `PostNotification` posts.
        let viewport_focus = desktop_notify::ViewportFocus::default();
        {
            let (data_dir, focus) = (data_dir.to_path_buf(), viewport_focus.clone());
            plugins.set_notifier(move |source, title, body, session| {
                let title: String = title
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(120)
                    .collect();
                desktop_notify::post_for(&data_dir, &focus, source, &title, body, session)
                    .to_owned()
            });
        }
        // A Cloud machine's token isn't admitted there (edge/src/runner-policy.ts):
        // it would ask, get a 403, and ask again every 30 s for as long as it's up.
        if let Some(edge) = edge.as_ref().filter(|_| !runner::is_cloud_platform()) {
            plugins.set_directory(Arc::new(plugins::keys::EdgeDirectory::new(
                &edge.url,
                edge.token.clone(),
            )));
        }
        sessions.set_plugins(plugins.clone());
        let mcp_servers =
            mcp_servers::McpServers::new(&profile, data_dir, &device_id, edge.as_ref());
        sessions.set_mcp_servers(mcp_servers.clone());
        // A remote accept names the MCP servers this device does not have
        // (ADR 0084 §5): the spawn store reads this device's own set.
        spawns.set_mcp_servers(mcp_servers.clone());
        sessions.set_doc_host(doc_host.clone());
        // The workflow ledger is wired before boot recovery: a turn revived
        // there asks the run it walks where it works (issue #297), and the
        // ledger is the only record of that which outlives the restart.
        let workflows = workflows::WorkflowStore::open(profile.store_root());
        doc_host.set_workflows(workflows);
        let input_ledger = input_ledger::InputLedger::open(profile.store_root());
        doc_host.set_input_ledger(input_ledger);
        // Recovering clears the journals' marks of what to resume, which a
        // rollback doesn't restore: it waits with all other new work.
        if !holds_work {
            match sessions.recover_stale() {
                Ok(0) => {}
                Ok(recovered) => tracing::info!(recovered, "stale sessions recovered on boot"),
                Err(err) => tracing::error!(error = %err, "stale-session recovery failed"),
            }
            // A spawn claim without a receipt is completed here, before any
            // command drains: identity, chat, queue, receipt.
            spawns.recover(&workspace, &doc_host);
            doc_host.boot_recovery_finished();
        }
        doc_host.spawn_transcript_salvage(profile.store_root().join("journals"));
        let repos = Repos::new(data_dir, &device_id);
        sessions.set_scratch_root(repos.scratch_root());
        doc_host.set_repos(repos.clone());
        let github = GitHubCli::new().with_store(repos.data_dir());
        let change_requests =
            CheckoutChangeRequests::start_with_github(repos.clone(), &device_id, github.clone());
        let workspace_files = WorkspaceFiles::with_cloud_checkout(
            repos.clone(),
            workspace.clone(),
            device_id.clone(),
            runner::session().and_then(|session| {
                Some(workspace_files::CloudCheckout {
                    path: std::path::PathBuf::from(session.path.clone()?),
                    chat_id: session.chat_id.clone(),
                })
            }),
        );
        let terminals = Terminals::new();
        sessions.track_terminal_activity(terminals.clone(), workspace.clone());
        // Turns nothing is driving are settled, not left loading (issue #269).
        sessions.track_turn_reconcile();
        delegation::Supervisor {
            tasks: sessions.delegations(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
        }
        .spawn();
        // Bot turns: queued by the wake machinery (and, later, by messaging and
        // delegation), delivered to a bot's chat exactly once, whether or not
        // the engine was up when they were written.
        let bot_turns = bot_turns::BotTurns::open(profile.store_root());
        doc_host.set_bot_turns(bot_turns.clone());
        // Reply expectations (issue #79): the durable wait under a question one
        // bot asked another. The queue needs it too — a message that can never
        // be delivered closes the wait it opened — so it is wired before the
        // queue starts. The watchdog itself is spawned after the ledger below.
        let reply_expectations =
            reply_expectations::ReplyExpectationStore::open(profile.store_root());
        // Collaboration threads (issue #159): the membership of the shared
        // transcripts bots are invited into. The queue reads it to stamp a
        // run's identity, and the RPC writes it when a thread opens.
        let collaborations = collaborations::CollaborationStore::open(profile.store_root());
        doc_host.set_collaborations(collaborations.clone());
        doc_host.set_reply_expectations(reply_expectations.clone());
        bot_turns::Supervisor {
            turns: bot_turns.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            expectations: Some(reply_expectations.clone()),
            collaborations: Some(collaborations.clone()),
        }
        .spawn();
        // A bot's own threads: its brief is sent by one task, and the result
        // comes back as a `[result for …]` turn in its conversation (queued
        // through the same durable queue as every other wake).
        let bot_threads = bot_threads::BotThreads::open(profile.store_root());
        doc_host.set_bot_threads(bot_threads.clone());
        // Archiving a chat runs the same guarded worktree cleanup as the
        // post-startup sweep (issue #1038): the workspace row flips first, so
        // every referencing chat (including live siblings) is consulted.
        {
            let repos = repos.clone();
            let threads = bot_threads.clone();
            let workflows = doc_host.workflows();
            // The hook lives in the workspace, which the doc host holds, so a
            // strong hold here would keep both graphs alive after shutdown.
            let hook_workspace = workspace.downgrade();
            let hook_doc_host = doc_host.downgrade();
            workspace.set_chat_archive_hook(Arc::new(move |chat_id| {
                // Archiving a chat closes every open task tied to it — its
                // parent conversation, one of its held threads, or a chat its
                // workflow run works in — before the hook returns, so the task
                // ledger and the archive flag cannot disagree. A task already
                // done or cancelled is left untouched.
                if let Some(host) = hook_doc_host.upgrade() {
                    if let Some(tasks) = host.tasks() {
                        match tasks.cancel_for_archived_chat(
                            chat_id,
                            host.workflows().as_ref(),
                            chrono::Utc::now(),
                        ) {
                            Ok(moved) => {
                                for task in &moved {
                                    host.settle_closed_task(task);
                                    tracing::info!(task = %task.task_id, chat = %chat_id,
                                        "a task closed with its archived chat");
                                }
                            }
                            Err(error) => tracing::warn!(chat = %chat_id, %error,
                                "the archived chat's tasks could not be closed"),
                        }
                    }
                }
                let Some(workspace) = hook_workspace.upgrade() else {
                    return;
                };
                let repos = repos.clone();
                let threads = threads.clone();
                let workflows = workflows.clone();
                let chat_id = chat_id.to_owned();
                let Ok(handle) = tokio::runtime::Handle::try_current() else {
                    return;
                };
                handle.spawn(async move {
                    let report = crate::worktree_cleanup::cleanup_after_archive(
                        &workspace,
                        Some(&threads),
                        workflows.as_ref(),
                        &repos,
                        &chat_id,
                        chrono::Utc::now(),
                        crate::worktree_cleanup::DEFAULT_IDLE,
                    )
                    .await;
                    if report.changed() {
                        tracing::info!(
                            chat = %chat_id,
                            removed = report.removed.len(),
                            cleaned_ignored = report.cleaned_ignored.len(),
                            "archived chat's worktree cleanup finished"
                        );
                    }
                });
            }));
        }
        // The device's shared bot default store: a creation-time initial value
        // since issue #641, wired for SetBotModelDefault/GetBotModelDefault and
        // new-bot seeding; turns never resolve through it.
        doc_host.set_bot_model_default(bot_model_default.clone());
        workspace.set_bot_model_default(bot_model_default);
        bot_threads::Supervisor {
            threads: bot_threads.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
        }
        .spawn();
        // The parent side of a remote spawn: adopt a receipt that replicated
        // back, and report an intent whose deadline left it with nothing.
        bot_thread_intents::Supervisor {
            intents: spawn_intents.clone(),
            workspace: workspace.clone(),
            doc_host: doc_host.clone(),
        }
        .spawn();
        // A mention's way back: a message that names a bot is handed to it, and
        // its answer is posted into the conversation that named it, attributed.
        let bot_mentions = bot_mentions::BotMentions::open(profile.store_root());
        doc_host.set_bot_mentions(bot_mentions.clone());
        bot_mentions::Supervisor {
            mentions: bot_mentions.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
        }
        .spawn();
        // Automations: a bot's own standing wirings (a morning report, a
        // reminder, an event trigger). The ledger is written by the calls; one
        // tick fires what is due, and it decides what a restart left open
        // before it fires anything (issue #31, ADR 0017).
        let automations = automations::AutomationStore::open(profile.store_root());
        doc_host.set_automations(automations.clone());
        automations::Supervisor {
            automations: automations.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
            data_dir: data_dir.to_path_buf(),
            viewport_focus: viewport_focus.clone(),
        }
        .spawn();
        // Commitments: the durable obligations a bot still owes (issue #63,
        // ADR 0018). The calls write the ledger; the watchdog wakes an owner
        // with an `[owed]` turn when a check comes due and nothing is closing
        // it. It runs after the turn queue, because a wake is one of its turns.
        let commitments = commitments::CommitmentStore::open(profile.store_root());
        doc_host.set_commitments(commitments.clone());
        commitments::Supervisor {
            commitments: commitments.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
        }
        .spawn();
        // Reply expectations (issue #79): the calls write the ledger and close
        // it as answers, declines, cancellations and undeliverable mail happen;
        // the watchdog raises one `[owed]` turn per window while a wait has
        // gone quiet. It runs after the turn queue, because a wake is one of
        // its turns.
        reply_expectations::Supervisor {
            expectations: reply_expectations.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
        }
        .spawn();
        // Workflows: the thin machine layer under a skill-driven procedure
        // (issue #46, ADR 0021). No supervisor and no driver: the bot follows
        // the bundled skill and records each move through `advance`, and the
        // ledger is what a restart reads back. (Its store is opened above,
        // ahead of boot recovery — issue #297.)
        // Tasks: the durable container a bot groups its threads into (issue
        // #47, ADR 0022). Pure data beside the workflow ledger, and no
        // supervisor: a task runs nothing, its threads do.
        let tasks = tasks::TaskStore::open(profile.store_root());
        doc_host.set_tasks(tasks);
        // A run that reached its terminal stage while the engine was down — or
        // before this rule existed — is read back into its task once (issue
        // #339). Nothing else reconciles them: no supervisor drives a task, and
        // the sidepane must not keep showing finished workflow work as active.
        if let (Some(tasks), Some(workflows)) = (doc_host.tasks(), doc_host.workflows()) {
            match tasks.reconcile_open_tasks(&workflows, chrono::Utc::now()) {
                Ok(0) => {}
                Ok(moved) => tracing::info!(moved, "tasks reconciled with their runs on boot"),
                Err(err) => tracing::error!(error = %err, "task reconciliation failed on boot"),
            }
        }
        let workflow_waits = workflow_waits::WorkflowWaits::new(
            doc_host.clone(),
            sessions.clone(),
            change_requests.clone(),
        );
        let commands = commands::Commands::default();
        // An agent's background commands end with its chat.
        commands.follow_chats(workspace.watch_chats());
        // GUI machines for agents (issue #412): owned here, so a closed task,
        // an idle machine and engine shutdown all stop one, and a boot reclaims
        // what a crash left behind.
        let desktops = zeron_desktop::Supervisor::open(data_dir, &device_id);
        let project_actions = ProjectActionsStore::open(profile.store_root())?;
        doc_host.set_project_action_runtime(project_actions.clone(), terminals.clone());
        let previews = zeron_preview::PreviewService::new(
            profile.store_root().join("previews.json"),
            device_id.clone(),
            local_device_name(&device_id),
        )
        .map_err(|e| EngineError::Other(e.to_string()))?;
        previews.serve_streams(
            terminals::link::SERVICE_PREFIX,
            Arc::new(terminals::link::Service::new(terminals.clone())),
        );
        let uploads = Uploads::from_root_with_fallback(
            profile.uploads_root(),
            legacy_uploads_root.as_deref(),
        );
        // A recorded local→synced import grants this account the local
        // profile's uploads root read-only — transcripts imported earlier
        // embed absolute paths under it (same shape as the legacy adoption).
        if profile.scope() != WorkspaceScope::Local
            && let Some(root) =
                local_import::marker_grants_read_root(data_dir, profile.org_id(), profile.user_id())
        {
            uploads.add_read_only_root(&root);
        }
        // Queued-attachment support: the doc host resolves `pending://` refs
        // against this store and pushes staged bytes to remote hosts.
        doc_host.set_uploads(uploads.clone());
        let agent_accounts_config = AgentAccountsConfig::detect(data_dir);
        // A Cloud device's Codex runs in the broker's managed CODEX_HOME.
        let codex_home = if runner::is_cloud_platform() {
            credentials::managed_codex_home(data_dir)
        } else {
            agent_accounts_config.codex_home.clone()
        };
        sessions.set_generated_images(uploads.clone(), codex_home.join("generated_images"));
        let local_import = (profile.scope() == WorkspaceScope::Synced).then(|| {
            local_import::LocalImporter::new(
                data_dir,
                &device_id,
                profile.org_id(),
                profile.user_id(),
                store_for_import.clone(),
                profile.store_root().join("journals"),
                workspace.clone(),
                uploads.clone(),
            )
        });
        // Logins started from another device publish their callback port to
        // the P2P service, which serves it to that device alone.
        let agent_accounts =
            AgentAccounts::with_callback_routes(agent_accounts_config, previews.callback_routes());
        let local_vault = Arc::new(
            local_vault::LocalVault::open(data_dir)
                .map_err(|err| EngineError::Other(format!("open Local Vault: {err}")))?,
        );
        agent_accounts.attach_local_vault(local_vault.clone());
        registry.set_account_environment(Arc::new(
            local_vault::CompositeRunEnvironment {
                parts: vec![
                    Arc::new(agent_accounts::PinRunEnvironment(agent_accounts.clone())),
                    Arc::new(local_vault::LocalCredentialBroker::open(data_dir)),
                ],
            },
        ));
        // A chat's first run asks the plugins that pin (`run.preparing`).
        {
            let agents = plugins.agents().clone();
            agent_accounts.set_pin_hook(Arc::new(move |harness, chat| {
                let agents = agents.clone();
                Box::pin(async move { agents.preparing(harness, &chat).await })
            }));
        }
        // Plugins' agent ops (usage, accounts, models: plugins/agents) reach
        // the engine as Settings and the composer do, and hear what changes.
        plugins
            .agents()
            .set_host(Arc::new(plugin_agents::EngineAgentHost {
            accounts: agent_accounts.clone(),
            registry: registry.clone(),
            data_dir: repos.data_dir().to_path_buf(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            default_harness,
        }));
        plugins.follow_agents(
            agent_accounts.watch_snapshots(),
            sessions.watch_sessions(),
            workspace.watch_chats(),
        );
        // Agents added from the ACP registry (this engine's own, under its
        // data dir): harnesses before the update coordinator lists them.
        acp_registry::start(data_dir, &registry);
        let harness_updates =
            harness_updates::HarnessUpdateCoordinator::new(data_dir, registry.clone());
        harness_updates.start();
        sessions.set_titles(
            TitleGenerator::new(workspace.clone(), registry.clone(), repos.clone())
                .with_doc_host(doc_host.clone())
                .with_agent_accounts(agent_accounts.clone()),
        );
        let diff_sync = CheckoutDiffSync::start(repos.clone(), workspace.clone(), &device_id, edge);
        // Turn starts snapshot the checkout tree — the "Latest turn" diff base.
        let turn_diff = diff_sync.clone();
        sessions.set_turn_listener(Arc::new(move |chat_id, cwd| {
            turn_diff.note_turn_start(chat_id, cwd);
        }));
        let spaces_sync = SpacesSync::start(repos.clone(), workspace.clone(), &device_id);
        plugins.start();
        let workspace_scope = profile.scope();
        let forge: Arc<std::sync::Mutex<Option<Arc<dyn ForgePublisher>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let publish_retry_policy = Arc::new(std::sync::Mutex::new(
            crate::workflow_publish::PublishRetryPolicy::default(),
        ));
        {
            let (sessions, doc_host, workspace, registry, repos) = (
                sessions.clone(),
                doc_host.clone(),
                workspace.clone(),
                registry.clone(),
                repos.clone(),
            );
            let (
                workspace_files,
                terminals,
                project_actions,
                change_requests,
                diff_sync,
                uploads,
                agent_accounts,
            ) = (
                workspace_files.clone(),
                terminals.clone(),
                project_actions.clone(),
                change_requests.clone(),
                diff_sync.clone(),
                uploads.clone(),
                agent_accounts.clone(),
            );
            let forge_for_rpc = forge.clone();
            let policy_for_rpc = publish_retry_policy.clone();
            workflow_waits.set_publish_retry_rpc(Arc::new(move || {
                let forge: Arc<dyn ForgePublisher> = forge_for_rpc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .unwrap_or_else(|| Arc::new(crate::source_control::GitHubForge::new()));
                Arc::new(
                    EngineRpc::new(
                        sessions.clone(),
                        doc_host.clone(),
                        workspace.clone(),
                        registry.clone(),
                        repos.clone(),
                        workspace_files.clone(),
                        terminals.clone(),
                        project_actions.clone(),
                        change_requests.clone(),
                        diff_sync.clone(),
                        uploads.clone(),
                        agent_accounts.clone(),
                        workspace_scope,
                    )
                    .with_forge(forge)
                    .with_publish_retry_policy(policy_for_rpc.clone()),
                )
            }));
        }
        workflow_waits.start();
        Ok(Self {
            sessions,
            doc_host,
            workspace,
            registry,
            repos,
            workspace_files,
            terminals,
            commands,
            desktops,
            remote_terminals: Default::default(),
            project_actions,
            previews,
            change_requests,
            github,
            diff_sync,
            spaces_sync,
            uploads,
            agent_accounts,
            harness_updates,
            device_id,
            local_import,
            plugins,
            mcp_servers,
            local_vault,
            workspace_scope,
            auth: std::sync::Mutex::new(None),
            links: std::sync::Mutex::new(None),
            peer_links: std::sync::Mutex::new(None),
            updater: std::sync::Mutex::new(None),
            updater_wake: std::sync::Mutex::new(None),
            cloud: std::sync::Mutex::new(None),
            viewport_focus,
            forge,
            publish_retry_policy,
            workflow_waits,
            shared_bots: shared_bots::SharedBotStore::new(data_dir),
            shared_bot_sync: std::sync::Mutex::new(None),
            direct_sync: std::sync::Mutex::new(direct_sync::DirectSyncStatus::off()),
            direct_hosts_file: std::sync::Mutex::new(None),
            viewer: std::sync::Mutex::new(false),
            _agent_ledger: agent_ledger,
            _instance_lock: lock,
        })
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.workspace_scope
    }

    /// Direct sync as Settings → Devices shows it: off, or the listener's
    /// port and pin with the pairing string built on the host it advertises.
    /// A read-only snapshot; calling it changes nothing.
    pub fn direct_sync(&self) -> direct_sync::DirectSyncStatus {
        self.direct_sync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Where the hosts *this device* paired with are kept, when the app named
    /// a file for them (`EngineConfig::direct_hosts_file`).
    pub fn set_direct_hosts_file(&self, path: Option<PathBuf>) {
        *self
            .direct_hosts_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = path;
    }

    /// Whether this runtime dials a host it paired with rather than an edge
    /// (issue #436 §3).
    pub fn set_viewer(&self, viewer: bool) {
        *self
            .viewer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = viewer;
    }

    fn viewer(&self) -> bool {
        *self
            .viewer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Record the listener the runtime started (once, at assembly).
    pub fn set_direct_sync(&self, status: direct_sync::DirectSyncStatus) {
        *self
            .direct_sync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = status;
    }

    /// When an update may restart this engine: never under a live run, an open
    /// terminal or a running command. On a Cloud machine, a message waiting counts too: nothing is
    /// running yet, and a restart would land just as its turn starts.
    pub fn update_quiescence(&self, cloud: bool) -> zeron_update::QuiescentCheck {
        let sessions = self.sessions.clone();
        let terminals = self.terminals.clone();
        let commands = self.commands.clone();
        let doc_host = cloud.then(|| self.doc_host.clone());
        Arc::new(move || {
            !sessions.any_active()
                && !terminals.any_open()
                && commands.running() == 0
                && !doc_host.as_ref().is_some_and(DocHost::has_waiting_commands)
        })
    }

    /// Substitute the forge a workflow's declared publish steps write to
    /// (issue #292): a scripted one in the tests, so `--test workflows` walks
    /// the whole gate without a network. Unset means the engine's own `gh`.
    pub fn set_forge(&self, forge: Arc<dyn ForgePublisher>) {
        *self
            .forge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(forge);
    }

    /// Substitute the rate-limited `publish-pr` retry policy (issue #911):
    /// tests set short waits so the durable retry path runs in milliseconds.
    pub fn set_publish_retry_policy(&self, policy: crate::workflow_publish::PublishRetryPolicy) {
        *self
            .publish_retry_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
    }

    /// Substitute the checkout change-request watch service (its scripted
    /// lookup in the workflow-wait tests) and point the wait watcher at it.
    pub fn set_change_requests(&mut self, change_requests: CheckoutChangeRequests) {
        self.change_requests = change_requests.clone();
        self.workflow_waits.set_change_requests(change_requests);
    }

    fn forge(&self) -> Option<Arc<dyn ForgePublisher>> {
        self.forge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach the auth service (before building the RPC service / relays).
    pub fn set_auth(&self, auth: Auth) {
        self.plugins.attach_auth(auth.clone());
        self.mcp_servers.attach_auth(auth.clone());
        *self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(auth);
    }

    /// The attached auth service, or a lazily-created one for an in-process
    /// embed that never wired a runner: it carries a development bearer (the
    /// `ZERON_EDGE_TOKEN` it was started with, or `dev-user`), so a host relay
    /// and a peer link cache made from it dial with the bearer they were told
    /// to — as they always have in tests and embeds. `AuthStatus` still says
    /// what the engine is; a real engine replaces this with [`Engine::build_auth`]'s.
    pub fn auth(&self) -> Auth {
        let mut slot = self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.get_or_insert_with(|| {
            let mut config =
                AuthConfig::new("http://localhost:27640", std::env::temp_dir());
            config.dev_bearer = Some(
                std::env::var("ZERON_EDGE_TOKEN")
                    .ok()
                    .filter(|token| !token.trim().is_empty())
                    .unwrap_or_else(|| "dev-user".to_owned()),
            );
            Auth::new(config)
        })
        .clone()
    }

    /// Attach the peer link cache — enables `targetDeviceId` routing,
    /// [`Self::dial_device`], and the doc host's queued-attachment transfers.
    pub fn set_links(&self, links: Arc<zeron_rpc::LinkCache>) {
        self.doc_host.set_links(links.clone());
        self.plugins.set_links(links.clone());
        *self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(links);
    }

    pub fn links(&self) -> Option<Arc<zeron_rpc::LinkCache>> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach the pinned peer dialer. A peer is an additional link, not a
    /// re-pointing of this engine's edge, so this is independent of
    /// [`Self::set_links`].
    pub fn set_peer_links(&self, links: Arc<peer_links::PeerLinks>) {
        self.doc_host.set_peer_links(links.clone());
        self.plugins.set_peer_links(links.clone());
        *self
            .peer_links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(links);
    }

    pub fn peer_links(&self) -> Option<Arc<peer_links::PeerLinks>> {
        self.peer_links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The Shared Bot store rooted under this device's data dir.
    pub fn shared_bots(&self) -> shared_bots::SharedBotStore {
        self.shared_bots.clone()
    }

    /// The member-side Shared Bot sync loop, when this engine has peer links.
    pub(crate) fn shared_bot_sync(&self) -> Option<Arc<shared_bots_sync::SharedBotSync>> {
        self.shared_bot_sync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach the release checker (before building the RPC service).
    pub fn set_updater_wake(&self, handle: tokio::task::JoinHandle<()>) {
        *self
            .updater_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    pub fn set_updater(&self, updater: zeron_update::Updater) {
        *self
            .updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(updater);
    }

    pub fn updater(&self) -> Option<zeron_update::Updater> {
        self.updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// A live RPC client to another device's engine through its relay DO (the router's
    /// dial seam). Cached per device; invalidated + re-dialed on failure.
    pub async fn dial_device(
        &self,
        device_id: &str,
    ) -> Result<Arc<zeron_rpc::RpcClient>, EngineError> {
        // Exact peer first, then the configured cache (including a fallback
        // when the peer fails), then unlearnt book rows as a last resort.
        let resolved = crate::remote_transport::resolve_remote_client(
            device_id,
            self.links(),
            self.peer_links(),
        )
        .await
        .map_err(|error| match error {
            crate::remote_transport::RemoteClientError::Unavailable { .. } => {
                EngineError::Other("peer links unavailable (offline)".into())
            }
            other => EngineError::Other(other.to_string()),
        })?;
        Ok(resolved.client)
    }

    /// Start hosting our device room: serve the full RPC surface to relay clients and
    /// warm-open chat docs on nudges (§7 cold-chat command delivery). The token source
    /// re-reads auth on every (re)dial, so token refreshes take effect at reconnect.
    pub fn start_host_relay(&self, edge_url: &str) -> zeron_rpc::HostRelay {
        let auth = self.auth();
        let mut config =
            zeron_rpc::HostRelayConfig::new(edge_url, self.device_id.clone(), Arc::new(auth));
        if runner::is_cloud_platform() {
            // One host per device room, so nothing to decorrelate from, and a
            // message is usually waiting on this very dial.
            config.max_jitter = std::time::Duration::from_millis(100);
            config.on_connected = Some(Arc::new(|| wake_trace::mark(wake_trace::Stage::Relay)));
        }
        let doc_host = self.doc_host.clone();
        let on_nudge: zeron_rpc::NudgeHandler = Arc::new(move |chat_id: String| {
            wake_trace::mark(wake_trace::Stage::Nudge);
            match doc_host.enqueue_wakeup(&chat_id) {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(chat = %chat_id, %err, "nudge: durable admission failed; withholding ACK");
                    false
                }
            }
        });
        let mut service: Arc<dyn RpcService> = self.rpc_service();
        // Cloud runner: requests served to remote devices are the heartbeat's
        // `clients` activity (idle sleep), counted at the relay boundary.
        if let Some(activity) = self.relay_activity() {
            service = activity.wrap(service);
        }
        zeron_rpc::HostRelay::spawn(config, service, on_nudge)
    }

    pub fn rpc_service(&self) -> Arc<EngineRpc> {
        self.rpc_service_with_direct(None)
    }

    /// The same service, with a runtime's direct listener attached: the
    /// direct-device methods ([`methods::LIST_DIRECT_DEVICES`], ...) answer
    /// from it.
    pub fn rpc_service_with_direct(
        &self,
        direct: Option<Arc<zeron_sync::direct::DirectServer>>,
    ) -> Arc<EngineRpc> {
        let mut rpc = EngineRpc::new(
            self.sessions.clone(),
            self.doc_host.clone(),
            self.workspace.clone(),
            self.registry.clone(),
            self.repos.clone(),
            self.workspace_files.clone(),
            self.terminals.clone(),
            self.project_actions.clone(),
            self.change_requests.clone(),
            self.diff_sync.clone(),
            self.uploads.clone(),
            self.agent_accounts.clone(),
            self.workspace_scope,
        )
        .with_auth(self.auth())
        .with_previews(self.previews.clone())
        .with_remote_terminals(self.remote_terminals.clone())
        .with_commands(self.commands.clone())
        .with_desktops(self.desktops.clone())
        .with_harness_updates(self.harness_updates.clone())
        .with_viewport_focus(self.viewport_focus.clone())
        .with_plugins(self.plugins.clone())
        .with_mcp_servers(self.mcp_servers.clone())
        .with_local_vault(self.local_vault.clone())
        .with_github(self.github.clone());
        if let Some(links) = self.links() {
            rpc = rpc.with_links(links);
        }
        if let Some(links) = self.peer_links() {
            rpc = rpc.with_peer_links(links);
        }
        rpc = rpc.with_shared_bots(self.shared_bots(), self.shared_bot_sync());
        if let Some(updater) = self.updater() {
            rpc = rpc.with_updater(updater);
        }
        if let Some(importer) = self.local_import.clone() {
            rpc = rpc.with_local_import(importer);
        }
        if let Some(broker) = self.credentials() {
            rpc = rpc.with_credentials(broker);
        }
        if let Some(forge) = self.forge() {
            rpc = rpc.with_forge(forge);
        }
        rpc = rpc.with_publish_retry_policy(self.publish_retry_policy.clone());
        rpc = rpc.with_workflow_waits(self.workflow_waits.clone());
        // Direct sync's read-only view (Settings → Devices, issue #394): the
        // live listener, or off. The core holds both, so no new state moves.
        rpc = rpc.with_direct_sync(self.direct_sync());
        // The devices this host lets in (issue #436 §4). The runtime's own
        // listener is handed over when there is one, so its approvals and
        // revocations answer from the open list.
        if direct.is_some() {
            rpc = rpc.with_direct_server(direct);
        }
        // The hosts *this device* paired with (issue #436 §3), beside its
        // other own files: the book is a credential store, so it lives in the
        // data dir and never in a workspace's shared store.
        let hosts_file = self
            .direct_hosts_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // (Whether the book is what this runtime dials: the same two
        // decisions the assembly above made.)
        rpc = rpc
            .with_settings_dir(self.repos.data_dir().to_path_buf(), hosts_file)
            .with_viewer(self.viewer());
        let rpc = Arc::new(rpc);
        self.doc_host.set_workflow_rpc(&rpc);
        rpc
    }

    /// Revoke every account-scoped transport before any slower graceful
    /// draining. Connected sockets remain authorized by their handshake, so
    /// clearing credentials alone is not a security boundary.
    pub fn disconnect_edge(&self) {
        self.previews.stop();
        if let Some(links) = self.links() {
            links.disconnect_all();
        }
        self.doc_host.disconnect_edge();
        self.workspace.disconnect_edge();
    }

    /// Graceful teardown: settle live runs (streaming entries stamped `aborted`),
    /// kill live PTYs, stamp our workspace `lastSeenAt`, and flush every open doc
    /// snapshot.
    /// Attach the Cloud runner's background work (before building the RPC
    /// service / relays).
    pub fn set_cloud(&self, cloud: runner::CloudRunner) {
        *self
            .cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cloud);
    }

    /// The Cloud runner's relay activity counter (`None` on every other device).
    pub fn relay_activity(&self) -> Option<runner::RelayActivity> {
        self.cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|cloud| cloud.activity().clone())
    }

    /// The Cloud runner's credential broker (`None` on every other device).
    pub fn credentials(&self) -> Option<credentials::CredentialBroker> {
        self.cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|cloud| cloud.broker().clone())
    }

    /// Apply the worktree cleanup rule now, with production's default idle
    /// window (7 days). Returns what was examined, removed, cleaned or kept.
    pub async fn sweep_worktrees(&self) -> crate::worktree_cleanup::CleanupReport {
        self.sweep_worktrees_at(chrono::Utc::now(), crate::worktree_cleanup::DEFAULT_IDLE)
            .await
    }

    /// [`Self::sweep_worktrees`] with an explicit clock and idle window
    /// (tests backdate activity instead of waiting a week).
    pub async fn sweep_worktrees_at(
        &self,
        now: chrono::DateTime<chrono::Utc>,
        idle: std::time::Duration,
    ) -> crate::worktree_cleanup::CleanupReport {
        let threads = self.doc_host.bot_threads();
        let workflows = self.doc_host.workflows();
        crate::worktree_cleanup::sweep(
            &self.workspace,
            threads.as_ref(),
            workflows.as_ref(),
            &self.repos,
            now,
            idle,
        )
        .await
    }

    /// Run the worktree sweep in the background at engine startup and then
    /// periodically, reclaiming stale checkouts accumulated by older builds.
    pub fn start_worktree_sweep(self: &Arc<Self>) {
        let workspace = self.workspace.clone();
        let repos = self.repos.clone();
        let threads = self.doc_host.bot_threads();
        let workflows = self.doc_host.workflows();
        self.doc_host.spawn_worker(async move {
            const START_DELAY: std::time::Duration = std::time::Duration::from_secs(5);
            const EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
            tokio::time::sleep(START_DELAY).await;
            loop {
                let report = crate::worktree_cleanup::sweep(
                    &workspace,
                    threads.as_ref(),
                    workflows.as_ref(),
                    &repos,
                    chrono::Utc::now(),
                    crate::worktree_cleanup::DEFAULT_IDLE,
                )
                .await;
                if report.changed() || !report.kept.is_empty() {
                    tracing::info!(
                        examined = report.examined,
                        removed = report.removed.len(),
                        cleaned_ignored = report.cleaned_ignored.len(),
                        kept = report.kept.len(),
                        "worktree sweep finished"
                    );
                }
                tokio::time::sleep(EVERY).await;
            }
        });
    }

    /// Install the operation helper, reap orphans from a previous engine, and
    /// keep the reaper going (issue #412). Called once, at boot.
    pub fn start_desktops(self: &Arc<Self>, _data_dir: PathBuf) {
        let desktops = self.desktops.clone();
        let tasks = self.doc_host.tasks();
        let workspace = self.workspace.clone();
        tokio::spawn(async move {
            // The helper is part of this build's distribution: install it from
            // beside the executable (or the checkout's `dist/`), so a clean
            // install can start a machine without a manual copy. Reinstalling
            // per boot is what keeps a machine's helper the engine's own
            // version; `prepare_helper` copies only when the build differs.
            let shipped = zeron_desktop::supervisor::Supervisor::shipped_helper();
            if let Err(err) = desktops.install_shipped_helper(shipped.as_deref()) {
                tracing::info!(error = %err, "desktop: the operation helper is not installed");
            } else if shipped.is_none() {
                tracing::info!(
                    "desktop: no operation helper in this build; \"desktop\" says what to build"
                );
            }
            // Then reclaim what a previous engine left behind, and keep the
            // reaper going.
            desktops.boot(None).await;
            // The runtime (issue #474): say what a start will use, without
            // fetching anything. A clean install has neither a runtime nor a
            // helper yet, so this is an info line, not a warning; the first
            // `desktop` call is what downloads the pinned release.
            match desktops.runtime_status().await {
                Some(status) => tracing::info!(
                    state = %status.state,
                    path = status.path.as_deref().unwrap_or("-"),
                    "desktop: GUI machine runtime"
                ),
                None => tracing::info!(
                    version = zeron_desktop::SMOLVM_VERSION,
                    "desktop: no GUI machine runtime yet; the first \"desktop\" call fetches it"
                ),
            }
            loop {
                tokio::time::sleep(crate::rpc::desktop::REAP_EVERY).await;
                let open = |owner: &str, is_task: bool| -> bool {
                    if is_task {
                        return tasks
                            .as_ref()
                            .and_then(|tasks| tasks.get(owner))
                            .is_some_and(|task| {
                                matches!(
                                    task.status,
                                    zeron_proto::task::TaskStatus::Open
                                        | zeron_proto::task::TaskStatus::InProgress
                                        | zeron_proto::task::TaskStatus::WaitingUser
                                        | zeron_proto::task::TaskStatus::WaitingWorkflow
                                )
                            });
                    }
                    workspace
                        .chat(owner)
                        .ok()
                        .flatten()
                        .is_some_and(|chat| !chat.archived)
                };
                match desktops.reap(open).await {
                    Ok(0) => {}
                    Ok(machines) => {
                        tracing::info!(machines, "desktop: reaped idle GUI machines")
                    }
                    Err(err) => tracing::info!(error = %err, "desktop: the reaper could not run"),
                }
            }
        });
    }

    pub async fn shutdown(&self) {
        // Stop the runner heartbeat + credential refresher first.
        self.cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.plugins.shutdown();
        self.mcp_servers.shutdown();
        self.previews.shutdown().await;
        self.harness_updates.shutdown().await;
        // A run interruption transitions its chat to Idle, and Idle normally
        // releases the next queued row. Freeze first so quitting never starts
        // recovered work while the engine is being torn down.
        self.doc_host.pause_all_queues();
        // Decided here, from the auth state at the stop, so every way an engine
        // goes down (headless, background, in-process) agrees.
        let auth_state = self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .map(|auth| auth.state());
        if forgoes_revival(
            self.workspace_scope,
            auth_state.as_ref(),
        ) {
            self.sessions.forgo_revival();
        }
        self.sessions.shutdown().await;
        self.terminals.shutdown();
        self.commands.shutdown().await;
        // A GUI machine is a micro VM: none may outlive the engine that ran it,
        // and smolvm's own registry is cleaned so the next boot finds nothing.
        self.desktops.stop_all("the engine is shutting down").await;
        self.sessions.stop_activity_projection().await;
        self.agent_accounts.shutdown();
        self.change_requests.shutdown();
        // Cancel + await every worker that can reach Edge before flushing: a
        // replaced synced runtime must not keep polling releases or draining
        // the attachment outbox under the old identity after Local boots.
        let wake = self
            .updater_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(wake) = wake {
            wake.abort();
            let _ = wake.await;
        }
        let updater = self
            .updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(updater) = updater {
            updater.shutdown().await;
        }
        self.diff_sync.shutdown().await;
        self.workspace_files.shutdown().await;
        self.spaces_sync.shutdown().await;
        self.doc_host.shutdown_workers().await;
        self.doc_host.flush_all();
        self.workspace.shutdown();
        // Last: the WAL into the database file, so a stopped engine leaves one
        // self-contained file (a Cloud machine's disk is snapshotted next).
        self.doc_host.checkpoint_store();
        // Break the sessions ⇄ doc-host retain cycle so the replaced graph can
        // actually be freed once the last handle drops.
        self.sessions.clear_doc_host();
    }
}

pub struct Engine {
    pub config: EngineConfig,
}

/// A fully assembled identity-scoped engine plus the relay handle whose lifetime
/// keeps this device reachable. Used by both the headless server and the headed
/// in-process engine so their production authentication paths cannot diverge.
pub struct EngineRuntime {
    core: std::sync::Arc<EngineCore>,
    host_relay: std::sync::Mutex<Option<zeron_rpc::HostRelay>>,
    /// The direct listener this runtime serves, when direct sync is on, and
    /// the `host` it was started advertising (ADR 0038: fixed at startup, the
    /// one the pairing string names).
    direct: Option<(Arc<zeron_sync::direct::DirectServer>, String)>,
    /// Desktop banners for this engine's sessions (desktop engines only).
    notifier: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// Start the direct listener and publish its pairing string: to the log, and
/// to `<data dir>/direct/pairing.txt` (mode 0600) for a person to copy later.
///
/// The advertised `host` comes back with the server: it is fixed here, at
/// assembly, and [`direct_sync::DirectSyncStatus`] shows it rather than
/// re-deriving it.
enum DirectListenerError {
    /// The identity/certificate/device material could not be opened.
    Material(anyhow::Error),
    /// The configured port is already taken (assembly continues without a
    /// listener; the status says why — issue #626).
    PortInUse { port: u16 },
    /// Any other bind failure.
    Bind(std::io::Error),
}

impl std::fmt::Display for DirectListenerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Material(error) => write!(f, "{error:#}"),
            Self::PortInUse { port } => write!(f, "direct sync port {port} is already in use"),
            Self::Bind(error) => write!(f, "direct sync listener could not start: {error}"),
        }
    }
}

impl std::fmt::Debug for DirectListenerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

async fn start_direct_listener(
    config: &DirectServeConfig,
    data_dir: &std::path::Path,
    device_id: &str,
) -> Result<(zeron_sync::direct::DirectServer, String), DirectListenerError> {
    // One name for this machine (issue #436 §4): the identity's default
    // device entry, the pairing string's `name=`, `/healthz` and every device
    // row all read it from here.
    let device_name = local_device_name(device_id);
    let mut identity =
        zeron_sync::direct::DirectIdentity::load_or_create_named(data_dir, &device_name)
            .map_err(|e| {
                DirectListenerError::Material(anyhow::anyhow!(
                    "direct sync material under {}: {e}",
                    data_dir.display()
                ))
            })?;
    // `/direct/self` answers this engine's own device id, which is what a
    // peer's host book keys this machine by (ADR 0084 §1). The sync identity
    // itself does not know an engine's id, so the engine stamps it here.
    identity.device_id = device_id.to_owned();
    let addrs = config.bind_addrs();
    let binds: Vec<std::net::SocketAddr> = addrs
        .iter()
        .map(|addr| std::net::SocketAddr::new(*addr, config.port))
        .collect();
    let server = zeron_sync::direct::DirectServer::start_many(&binds, identity)
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                DirectListenerError::PortInUse { port: config.port }
            } else {
                DirectListenerError::Bind(error)
            }
        })?;
    let host = match config.host.clone() {
        Some(host) => host,
        None => advertise_host(config),
    };
    let pairing = server.pairing(&host);
    if let Err(error) = write_pairing_file(data_dir, &pairing) {
        tracing::warn!(%error, "direct sync: pairing string could not be written");
    }
    // The pairing string carries the bearer: it goes to the file a person
    // copies from, never to a log line that may be shipped or shared.
    tracing::info!(
        port = server.port(),
        host = %host,
        bind = ?addrs,
        name = server.device_name(),
        pin = server.fingerprint(),
        pairing_file = %zeron_sync::direct::pairing::material_dir(data_dir).join("pairing.txt").display(),
        "direct sync listening (the pairing string is in the file named here)"
    );
    Ok((server, host))
}

/// The **address** a pairing string advertises when the operator named none.
///
/// An address is something a device dials, so the answer is the tailnet's
/// MagicDNS name when Tailscale is up and discovery is on (issue #436 §2), and
/// otherwise loopback: `127.0.0.1` is what a local client reaches, and it is
/// deliberately *not* this machine's name (issue #436 §4 keeps the two apart —
/// `CRCRのMac Studio` is a display name, never a host in a URL). The display
/// name rides in the string's `name=` and in `/healthz`.
fn advertise_host(config: &DirectServeConfig) -> String {
    if config.discover_tailscale
        && let Ok(status) = zeron_sync::tailscale::read_status()
        && status.is_running()
        && let Some(host) = status.advertise_host()
    {
        return host;
    }
    "127.0.0.1".to_owned()
}

fn write_pairing_file(
    data_dir: &std::path::Path,
    pairing: &zeron_sync::direct::Pairing,
) -> std::io::Result<()> {
    use std::io::Write;
    let dir = zeron_sync::direct::pairing::material_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("pairing.txt");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    writeln!(file, "{pairing}")
}

/// IPC-only lifecycle control owned by `zeron headless`. The regular
/// [`EngineRpc`] deliberately does not expose this method, so a viewport
/// attached to another headed process cannot shut down that process's engine.
struct HeadlessRpc {
    inner: Arc<dyn RpcService>,
    doc_host: DocHost,
    stop_tx: tokio::sync::mpsc::UnboundedSender<()>,
    data_dir: PathBuf,
}

#[async_trait]
impl RpcService for HeadlessRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if method == methods::QUIESCE_FOR_SLEEP {
            // Local IPC only (never relayed): a Cloud sleep's last check.
            return RpcReply::value(&match self.doc_host.quiesce_for_sleep().await {
                Ok(()) => {
                    // Asleep it can't make room: leave it fitting its size.
                    // Bounded, and never in the sleep's way.
                    cloud_disk::pre_sleep_cleanup(&self.data_dir).await;
                    // The provider snapshots the disk from outside once the
                    // engine stops: the docs written so far go into the store,
                    // and the store's WAL into its file, now. The stop does it
                    // again, and the stop command flushes the disk after.
                    let doc_host = self.doc_host.clone();
                    let checkpointed = tokio::task::spawn_blocking(move || {
                        doc_host.flush_all();
                        doc_host.checkpoint_store()
                    })
                    .await
                    .unwrap_or(false);
                    serde_json::json!({ "quiesced": true, "checkpointed": checkpointed })
                }
                Err(busy) => serde_json::json!({ "quiesced": false, "busy": busy }),
            });
        }
        if method != methods::STOP_ENGINE {
            return self.inner.handle(method, params).await;
        }

        let stop_tx = self.stop_tx.clone();
        // Let the unary success frame reach the client before `Engine::run`
        // aborts the IPC server and drains the runtime.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let _ = stop_tx.send(());
        });
        RpcReply::value(&serde_json::json!({ "ok": true }))
    }
}

impl EngineRuntime {
    pub fn core(&self) -> &EngineCore {
        &self.core
    }

    /// The engine core as an `Arc`, for a task that has to keep it (the GUI
    /// machine reaper, issue #412).
    pub fn core_arc(&self) -> std::sync::Arc<EngineCore> {
        self.core.clone()
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.core.workspace_scope()
    }

    /// The direct listener this runtime serves, when direct sync is on
    /// (diagnostics and tests read its port/fingerprint from here).
    pub fn direct_server(&self) -> Option<&zeron_sync::direct::DirectServer> {
        self.direct.as_ref().map(|(server, _)| server.as_ref())
    }

    /// Direct sync as Settings → Devices shows it: off, or the listener's
    /// port and pin with the pairing string built on the host it advertises.
    /// A read-only snapshot; calling it changes nothing.
    pub fn direct_sync(&self) -> direct_sync::DirectSyncStatus {
        self.core.direct_sync()
    }

    /// This runtime's RPC surface with its direct listener attached, so the
    /// direct-device methods answer from here (the app's own IPC service).
    pub fn rpc_service_with_direct(&self) -> Arc<EngineRpc> {
        let direct = self.direct.as_ref().map(|(server, _)| server.clone());
        self.core.rpc_service_with_direct(direct)
    }

    pub fn disconnect_edge(&self) {
        // Revoke remote reachability before graceful draining. Sessions may
        // need time to settle; no authenticated relay RPC may enter during
        // that window after sign-out.
        self.host_relay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.core.disconnect_edge();
    }

    pub async fn shutdown(&self) {
        self.stop_notifier();
        if let Some((server, _)) = &self.direct {
            server.shutdown().await;
        }
        // While the edge is still reachable: a relaying chat's newest changes may
        // be only here, and a device opening it while this one is off would get
        // an older checkpoint.
        self.core
            .doc_host
            .checkpoint_relayed_chats_before_stop(std::time::Duration::from_secs(5))
            .await;
        self.disconnect_edge();
        self.core.shutdown().await;
    }

    fn stop_notifier(&self) {
        if let Some(task) = self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for EngineRuntime {
    fn drop(&mut self) {
        self.stop_notifier();
        self.host_relay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self { config }
    }

    /// Resolve the shared auth configuration for headed and headless modes.
    ///
    /// A local engine has no hosted session at all (ADR 0083): the bearer it
    /// presents comes from `ZERON_DIRECT_SYNC`, a paired host's string or the
    /// dev `ZERON_EDGE_TOKEN`, each carried by the transport that uses it.
    pub async fn build_auth(config: &EngineConfig) -> Auth {
        // A Cloud runner authenticates with its enrolled key; runner.json
        // wins over every other mode.
        match runner::RunnerIdentity::load(&config.data_dir) {
            Ok(Some(identity)) => {
                let auth_config = AuthConfig::new(identity.edge_url(), config.data_dir.clone());
                return Auth::new_runner(auth_config, Arc::new(identity));
            }
            Ok(None) => {}
            Err(err) => tracing::error!(error = %err, "runner identity unusable; ignoring it"),
        }
        let mut auth_config = AuthConfig::new(config.edge_url.clone(), config.data_dir.clone());
        auth_config.dev_bearer = config
            .edge_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        Auth::new(auth_config)
    }

    /// Capture the workspace boundary once. Two scopes remain: a Cloud runner's
    /// `Synced` {org, user}, and everything else — which is local.
    ///
    /// A host that serves direct sync used to reach `Development` through the
    /// dev bearer; it is `Local` now, and its edge is the listener it started
    /// (`assemble_runtime`'s `EdgeConfig::direct`), not `edge_url`.
    pub fn initial_workspace_scope(auth: &Auth) -> WorkspaceScope {
        if auth.is_runner() {
            // A Cloud runner is synced for its enrolled {org, user}.
            WorkspaceScope::Synced
        } else if auth.has_dev_bearer() {
            // `ZERON_EDGE_TOKEN`: a rig's or an operator's explicit bearer,
            // and not an account. Everything it reaches is the dev profile.
            WorkspaceScope::Development
        } else {
            WorkspaceScope::Local
        }
    }

    /// Resolve the profile for the captured scope.
    ///
    /// Every scope resolves: the local profile never depends on the account,
    /// and a captured `Synced` scope always carries a chosen organization (see
    /// [`Engine::initial_workspace_scope`]). A synced scope without one is a
    /// caller bug — it says so instead of parking assembly.
    pub fn resolve_profile(
        config: &EngineConfig,
        auth: &Auth,
        scope: WorkspaceScope,
    ) -> Result<EngineProfile, EngineError> {
        match scope {
            WorkspaceScope::Local => EngineProfile::local(&config.data_dir),
            WorkspaceScope::Development => {
                // No account is captured in this scope any more: a dev bearer and
                // this machine's own org id are all it scopes by (a host that
                // serves direct sync, and the tests that stand in for one).
                let dev_token_org = config
                    .edge_token
                    .as_deref()
                    .and_then(|token| token.split_once('@'))
                    .map(|(_, org)| org.to_string())
                    .filter(|org| !org.is_empty());
                let org_id = dev_token_org
                    .or(config.org_id.clone())
                    .unwrap_or_else(|| env_or("ZERON_ORG_ID", DEFAULT_ORG_ID));
                let user_id = env_or("ZERON_USER_ID", DEFAULT_USER_ID);
                Ok(EngineProfile::development(
                    &config.data_dir,
                    &org_id,
                    &user_id,
                ))
            }
            WorkspaceScope::Synced => {
                let state = auth.state();
                let Some(user) = state.user() else {
                    return Err(EngineError::Other(
                        "captured synced session no longer exposes its user identity".into(),
                    ));
                };
                let Some(org_id) = state.org_id() else {
                    return Err(EngineError::Other(
                        "a synced workspace was captured without an organization: while the account \
                         has no workspace selected, the local profile is the one that assembles"
                            .into(),
                    ));
                };
                Ok(EngineProfile::synced(&config.data_dir, org_id, &user.id))
            }
        }
    }

    /// Resolve the one-shot identity served before profile stores are available.
    pub fn engine_info(
        config: &EngineConfig,
        workspace_scope: WorkspaceScope,
    ) -> Result<EngineInfo, EngineError> {
        std::fs::create_dir_all(&config.data_dir)?;
        Ok(EngineInfo {
            device_id: load_or_create_device_id(&config.data_dir)?,
            workspace_scope,
            cursor_sdk_version: Some(zeron_harness::CursorHarness::sdk_version().into()),
            capabilities: {
                let mut capabilities = zeron_proto::capabilities::current();
                if desktop_notify::enabled() {
                    capabilities
                        .push(zeron_proto::capabilities::DESKTOP_NOTIFICATIONS_V1.to_string());
                }
                capabilities
            },
            build: Some(crate::build_id().to_owned()),
        })
    }

    /// Open one already-resolved profile. Synced profiles always keep their
    /// Edge supervisors alive; temporary token or network failures are runtime
    /// states, not a reason to permanently assemble an offline engine.
    pub async fn assemble_runtime(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, auth, profile, None).await
    }

    /// Like [`Self::assemble_runtime`], but against an [`InstanceLock`] the
    /// caller already holds on the profile's device root (headed bootstrap
    /// acquires it before binding IPC).
    pub async fn assemble_runtime_with_lock(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
        lock: InstanceLock,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, auth, profile, Some(lock)).await
    }

    async fn assemble_runtime_inner(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
        lock: Option<InstanceLock>,
    ) -> anyhow::Result<EngineRuntime> {
        let edge_enabled = match profile.scope() {
            WorkspaceScope::Local => false,
            WorkspaceScope::Synced => {
                // Cloud runner only: warm the single-flight refresh every first
                // dial waits on, off the assembly path (the viewport is blocked
                // on assembly, and everything shown at boot is local anyway).
                let auth_probe = auth.clone();
                tokio::spawn(async move {
                    let _ = auth_probe.access_token().await;
                });
                true
            }
            // A dev bearer opts this runtime into Edge rooms and relays. It is
            // not an account: no session, no organization, no sign-in.
            WorkspaceScope::Development => config
                .edge_token
                .as_deref()
                .is_some_and(|token| !token.trim().is_empty()),
        };
        let device_id = load_or_create_device_id(profile.device_root())?;
        // Direct sync (ADR 0038, issue #626): an explicit environment setting
        // or caller config always decides; with neither, the persisted
        // Settings toggle choice applies (the current default stays OFF).
        // A persisted ON never turns a viewer (a device with an existing
        // paired host) or an edge runtime into a host (#625).
        let env_decision = direct_sync::env_decision();
        let env_override = match env_decision {
            direct_sync::EnvDecision::Enabled => Some(true),
            direct_sync::EnvDecision::Disabled => Some(false),
            direct_sync::EnvDecision::Unset => None,
        };
        let direct_settings = direct_sync::DirectSyncSettings::load(&config.data_dir);
        let preference = direct_settings.enabled();
        let preference_kind = direct_settings.kind();
        let env_kind_override = direct_sync::env_kind_override();
        let host_book_path = direct_hosts_book::HostBook::path_for(
            &config.data_dir,
            config.direct_hosts_file.as_deref(),
        );
        // A book explicitly in local mode (issue #826) has no active pairing,
        // so the paired hosts it keeps do not hold this engine back as a
        // viewer; it runs as itself (a local listener when direct sync is on).
        let has_paired_host = config
            .direct_host
            .as_deref()
            .is_some_and(|pairing| !pairing.trim().is_empty())
            || direct_hosts_book::HostBook::open(host_book_path)
                .active_pairing()
                .is_some();
        let role_block = if has_paired_host {
            Some(direct_sync::REASON_VIEWER)
        } else if edge_enabled {
            Some(direct_sync::REASON_EDGE)
        } else {
            None
        };
        let (direct_config, off_reason) = direct_sync::resolve_direct_config(
            config.direct.as_ref(),
            env_decision,
            preference,
            preference_kind,
            role_block,
        );
        // What Settings → Devices shows as the effective kind: the listener's
        // resolved kind when it was configured, else the same policy applied
        // even while direct sync is off (issue #650).
        let effective_kind = direct_config
            .as_ref()
            .map(direct_sync::kind_of_config)
            .unwrap_or_else(|| direct_sync::resolved_kind(preference_kind));
        // The listener is optional to assembly (issue #626): a port already
        // in use (another engine on this machine) leaves the runtime working
        // with direct sync OFF and the reason in `GetDirectSync`, instead of
        // failing the whole engine.
        let mut direct_failure: Option<(String, Option<u16>)> = None;
        let direct = match direct_config.as_ref() {
            Some(direct) => match start_direct_listener(direct, &config.data_dir, &device_id).await {
                Ok((server, host)) => Some((Arc::new(server), host)),
                Err(error) => {
                    let (reason, port) = match &error {
                        DirectListenerError::PortInUse { port } => (
                            direct_sync::REASON_PORT_IN_USE.to_owned(),
                            Some(*port),
                        ),
                        DirectListenerError::Material(_) | DirectListenerError::Bind(_) => (
                            direct_sync::REASON_LISTENER_FAILED.to_owned(),
                            None,
                        ),
                    };
                    tracing::warn!(
                        %error,
                        reason = %reason,
                        "direct sync listener did not start; continuing without it"
                    );
                    direct_failure = Some((reason, port));
                    None
                }
            },
            None => None,
        };
        // A **viewer** device (issue #436 §3): this engine dials the host the
        // person paired it with, exactly as it dialed the edge before. The
        // string comes from `ZERON_DIRECT_HOST`, else from this device's host
        // book (written by `ActivateDirectHost`), and never when the engine
        // serves its own listener or has an account's edge: those are edges.
        // A book in explicit local mode (issue #826) has no active pairing, so
        // this is `None` and the engine runs locally rather than dialing a
        // remote host.
        let pairing_host = if direct.is_none() && !edge_enabled {
            config
                .direct_host
                .clone()
                .filter(|pairing| !pairing.trim().is_empty())
                .or_else(|| {
                    direct_hosts_book::HostBook::open(direct_hosts_book::HostBook::path_for(
                        &config.data_dir,
                        config.direct_hosts_file.as_deref(),
                    ))
                    .active_pairing()
                })
        } else {
            None
        };
        // Only an EDGE runtime gets the edge's remote-only machinery (device
        // relay, preview signaling, network-path parking): a direct listener
        // serves the sync rooms and nothing else yet.
        let edge_remote = edge_enabled && direct.is_none() && pairing_host.is_none();
        if edge_remote {
            // OS network-path events (macOS NWPathMonitor): the instant the
            // path returns every parked reconnect backoff redials, and while
            // the OS says there is no path the dial loops park instead of
            // burning attempts. No-op on platforms without a monitor.
            zeron_sync::net_path::spawn_path_monitor();
        }
        let edge = match &direct {
            Some((server, _)) => {
                Some(EdgeConfig::direct(server, device_id.clone()).map_err(anyhow::Error::msg)?)
            }
            // A host this device paired with: one string, one pinned
            // certificate, one bearer — the path the edge takes, dialed at a
            // machine instead.
            None if let Some(pairing) = pairing_host.as_deref() => Some(
                EdgeConfig::paired_host(pairing, device_id.clone()).map_err(anyhow::Error::msg)?,
            ),
            None if edge_enabled => Some(
                EdgeConfig::new(config.edge_url.clone(), Arc::new(auth.clone()))
                    .with_device(device_id.clone()),
            ),
            None => None,
        };

        let preview_org = profile.org_id().to_string();
        let device_root = profile.device_root().to_path_buf();
        let registry = Arc::new(default_registry());
        // Assembly's boot recovery may start a killed turn before the broker
        // below is attached: it waits for it.
        if auth.runner_identity().is_some() {
            registry.expect_run_environment();
        }
        let core = match lock {
            Some(lock) => EngineCore::assemble_with_profile_locked(
                profile,
                registry,
                config.default_harness,
                edge.clone(),
                lock,
            )?,
            None => EngineCore::assemble_with_profile(
                profile,
                registry,
                config.default_harness,
                edge.clone(),
            )?,
        };
        core.set_auth(auth.clone());
        // Where this device keeps the hosts it paired with (issue #436 §3),
        // when the app named a file for them.
        core.set_direct_hosts_file(config.direct_hosts_file.clone());
        core.set_viewer(direct.is_none() && !edge_enabled);
        // What Settings → Devices reads (`GetDirectSync`): the listener started
        // above, with the host it advertises — never re-derived from the file.
        // Off says why when there is a reason (port in use, viewer, ...).
        let status = if let Some((server, host)) = &direct {
            direct_sync::DirectSyncStatus::from_server(server, host)
        } else if let Some((reason, port)) = &direct_failure {
            direct_sync::DirectSyncStatus::off_with(
                Some(reason),
                *port,
                preference,
                env_override,
            )
        } else {
            direct_sync::DirectSyncStatus::off_with(
                off_reason,
                None,
                preference,
                env_override,
            )
        };
        core.set_direct_sync(
            status
                .with_preference(preference)
                .with_env_override(env_override)
                .with_kind(Some(effective_kind))
                .with_preference_kind(preference_kind)
                .with_env_kind_override(env_kind_override),
        );
        // Agents' commits credit Crosspond (always on Cloud, else per the
        // device's setting).
        core.registry
            .set_commit_credit(Arc::new(commit_credit::CommitCredit::open(
                &config.data_dir,
                runner::is_cloud_platform(),
            )));
        // Cloud runner: the credential broker fills agent spawns' env (and
        // backs ListGithubRepos / CloneRepo); the heartbeat feeds idle sleep.
        // Attached before the host relay so relayed RPCs see the broker.
        if let Some(identity) = auth.runner_identity() {
            // A Cloud machine's agents run on its newest Node: the image's
            // default `node` can be older than npm-distributed agents need.
            if runner::is_cloud_platform()
                && let Some((dir, (major, minor, patch))) = zeron_harness::newest_node_dir()
            {
                tracing::info!(dir = %dir.display(), version = %format!("{major}.{minor}.{patch}"),
                    "agents run on the machine's newest Node");
                zeron_harness::prefer_node_dir(dir);
            }
            let tokens: Arc<dyn zeron_rpc::TokenSource> = Arc::new(auth.clone());
            wake_trace::report_to(identity.edge_url(), tokens.clone());
            let broker = credentials::CredentialBroker::new(
                credentials::BrokerConfig::detect(&device_root),
                identity.clone(),
                tokens.clone(),
            );
            core.registry.set_run_environment(Arc::new(broker.clone()));
            broker.start();
            // Each agent's models as this machine's credentials list them,
            // kept on the edge for every device's picker while Cloud sleeps.
            let publisher = model_publish::ModelPublisher::new(
                &core.registry,
                Arc::new(model_publish::EdgeSink::new(
                    identity.edge_url(),
                    tokens.clone(),
                )),
            );
            core.registry
                .set_catalog_publisher(Arc::new(publisher.clone()));
            // Connected agents' catalogs, published soon after a boot, so a
            // picker lists them before their first run here.
            publisher.prime();
            let sessions = core.sessions.clone();
            let commands = core.commands.clone();
            let activity = runner::RelayActivity::default();
            let heartbeat = runner::spawn_heartbeat(
                identity.edge_url(),
                tokens,
                // An agent's running commands (a dev server left running)
                // keep the machine awake as background work does.
                Arc::new(move || {
                    let mut counts = sessions.run_counts();
                    counts.background += commands.running();
                    counts
                }),
                Arc::new(cloud_disk::machine_usage),
                activity.clone(),
                runner::HEARTBEAT_INTERVAL,
                runner::HEARTBEAT_BUSY_INTERVAL,
            );
            // A session machine can stop without warning (a provider
            // auto-stop, a crash) after accepting a send: the message is in
            // its chat's room, but the nudge that said so is spent. Look at
            // every chat it hosts once the registry has synced.
            if runner::session().is_some()
                && let Err(err) = core.doc_host.enqueue_wakeup("*")
            {
                tracing::warn!(error = %err, "runner: couldn't schedule the hosted chats' reconcile");
            }
            // Check the session's project out. Runs dispatched meanwhile
            // show the setup steps live and start once it is done
            // (`runner::setup_pending`).
            if let Some(session) = runner::session()
                && session.repo.is_some()
            {
                runner::begin_setup();
                let broker = broker.clone();
                tokio::spawn(async move {
                    if let Err(err) = runner::prepare_checkout(session, Some(&broker)).await {
                        // Runs still start (in the parent folder), so the
                        // agent and the user see the failure in the chat.
                        tracing::error!(error = %err, "runner: session checkout failed");
                    }
                });
            }
            core.set_cloud(runner::CloudRunner::new(broker, activity, heartbeat));
        }
        // The chats as last published (the list every view watches), not a
        // fresh parse of every chat row on each scan.
        let preview_chats = core.workspace.watch_chats();
        let preview_device = core.device_id.clone();
        let preview_terminals = core.terminals.clone();
        let preview_sessions = core.sessions.clone();
        let projects = Arc::new(move || zeron_preview::Scope {
            chats: preview_chats
                .borrow()
                .iter()
                .filter(|chat| chat.device_id == preview_device)
                .filter_map(|chat| {
                    Some((chat.id.clone(), std::path::PathBuf::from(chat.cwd.clone()?)))
                })
                .collect(),
            terminals: preview_terminals.chats(),
            reserved_ports: zeron_harness::agent_ports::reserved(),
            live: preview_sessions.active_count() > 0 || preview_terminals.any_open(),
        });
        // Discovery parks while nothing Crosspond started is alive. A run
        // changing state (a turn starting) or a terminal opening is what can
        // start a server: wake it then. It keeps its cadence from there for
        // as long as the run, the terminal, or anything they started lives.
        // The chats it serves changing (one arriving here with its folder,
        // as the registry loads after a restart) also wakes it: a server
        // one of them left running belongs to it from then on.
        {
            let previews = core.previews.clone();
            let mut sessions = core.sessions.watch_sessions();
            let mut terminals = core.terminals.watch_opened();
            let mut chats = core.workspace.watch_chats();
            let device = core.device_id.clone();
            let folders = move |chats: &[zeron_proto::Chat]| -> Vec<(String, Option<String>)> {
                chats
                    .iter()
                    .filter(|chat| chat.device_id == device)
                    .map(|chat| (chat.id.clone(), chat.cwd.clone()))
                    .collect()
            };
            let mut served = folders(&chats.borrow_and_update());
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = sessions.changed() => if changed.is_err() { break },
                        changed = terminals.changed() => if changed.is_err() { break },
                        changed = chats.changed() => {
                            if changed.is_err() { break }
                            let now = folders(&chats.borrow_and_update());
                            if now == served { continue }
                            served = now;
                        }
                    }
                    previews.rescan();
                }
            });
        }
        // Preview signaling follows the same edge the engine syncs with:
        // the cloud edge when signed in, this engine's direct listener, a
        // paired host's pinned direct server, or — for an edge-less peer
        // engine — the first peer's direct server from the host book. Each
        // carries its own URL and bearer source (not `config.edge_url`/auth,
        // which a direct or local profile does not have).
        let preview_edge = edge.clone().or_else(|| {
            let book = direct_hosts_book::HostBook::open(
                direct_hosts_book::HostBook::path_for(
                    &config.data_dir,
                    config.direct_hosts_file.as_deref(),
                ),
            );
            let pairing = book.active_pairing().or_else(|| {
                book.hosts()
                    .into_iter()
                    .find(|host| !host.pairing.trim().is_empty())
                    .map(|host| host.pairing)
            })?;
            EdgeConfig::paired_host(&pairing, device_id.clone()).ok()
        });
        let preview_signaling = preview_edge.map(|edge| zeron_preview::signaling::Config {
            edge_url: edge.url.clone(),
            org_id: preview_org,
            tokens: Arc::new(PreviewTokens(edge.token.clone())),
            tls: edge.tls_client_config(),
        });
        core.previews.start(projects, preview_signaling).await;
        // Release checker: polls {edge}/releases hourly (wall clock); headless
        // installs with ZERON_AUTO_UPDATE=1 apply + restart themselves — gated
        // on quiescence so a restart never lands under a live run or open PTY.
        // Spawned for every install: application updates must not depend on
        // workspace sync being enabled — the feed is the public release feed
        // (served without authentication), not an edge feature.
        let quiescent = core.update_quiescence(runner::is_cloud_platform());
        core.harness_updates.set_compatibility_feed(format!(
            "{}/releases/harness-compatibility.json",
            config.edge_url.trim_end_matches('/')
        ));
        // The release channel a macOS app install follows lives in the data
        // dir (update-channel.json), so this report follows the app's choice.
        zeron_update::channel::set_data_dir(&config.data_dir);
        let updater = zeron_update::Updater::spawn(config.edge_url.clone(), Some(quiescent));
        // A check that came due while the machine slept runs as it wakes,
        // so the loop needn't look at the clock each minute.
        updater.follow_wakes(zeron_sync::wake::subscribe());
        // Whatever restarts this engine into another version (an update, a
        // newer install, a channel switch's update), the store it leaves is
        // one every version reads.
        // (Held weakly: the hook is process-wide and outlives this graph;
        // a strong hold kept a shut-down engine's whole graph alive.)
        let version_change_docs = core.doc_host.downgrade();
        let version_change_registry = core.workspace.downgrade();
        zeron_update::set_before_restart(move || {
            // Only this process's live engine restarts it: with its graph
            // gone there is nothing left to prepare.
            let (Some(version_change_docs), Some(version_change_registry)) = (
                version_change_docs.upgrade(),
                version_change_registry.upgrade(),
            ) else {
                return;
            };
            // No more deltas from here (a debounced registry save is whole
            // too), the registry saved whole (older builds don't read row
            // deltas), then every chat saved whole and the WAL folded in.
            version_change_docs.store().stop_snapshot_deltas();
            version_change_registry.flush();
            version_change_docs.prepare_for_version_change();
        });
        // (Not on a Cloud machine: every boot's first token would start a
        // release check, and possibly a download, as the message starts its run.
        // Its checks keep their own schedule; its token is never a recovery.)
        if let Some(mut token_changes) = edge
            .as_ref()
            .filter(|_| !runner::is_cloud_platform())
            .and_then(EdgeConfig::token_changes)
        {
            let updater_for_tokens = updater.clone();
            let wake = tokio::spawn(async move {
                while token_changes.changed().await.is_ok() {
                    updater_for_tokens.check_now();
                }
            });
            core.set_updater_wake(wake);
        }
        core.set_updater(updater);
        tracing::info!(device_id = %core.device_id, "engine core assembled");
        // Managed ACP adapters install in the background at boot (agents
        // whose CLI is present but whose adapter isn't yet), so a first chat
        // never waits on — or dies inside — an npm run.
        // Not on a Cloud device: it registers only Codex + Claude Code, and
        // a sandbox's lazy CLI shims install themselves when merely probed.
        if !runner::is_cloud_platform() {
            zeron_harness::acp::prewarm_managed_adapters();
        }
        // GUI machines (issue #412): install the operation helper from this
        // build's distribution, reclaim what a previous engine left behind,
        // then keep watching for idle machines and closed tasks. A device with
        // no smolvm boots exactly as before; `desktop` says what is missing
        // when it is first called.
        let core = std::sync::Arc::new(core);
        if !runner::is_cloud_platform() {
            core.start_desktops(config.data_dir.clone());
        }
        // A hosting engine reads the host book too: peers are additional
        // links beside its edge, not a re-pointing of it (ADR 0084 §1).
        // Installed before the direct peer handler's RPC service is built so
        // that peer-facing RPCs served over the direct connection can check
        // the same pinned host book.
        let book_path = direct_hosts_book::HostBook::path_for(
            &config.data_dir,
            config.direct_hosts_file.as_deref(),
        );
        let peer_links = peer_links::PeerLinks::new(book_path.clone(), core.device_id.clone());
        core.set_peer_links(peer_links.clone());
        // A hosting engine serves peer RPC over its own listener, through the
        // same RelayGuard the edge relay uses (ADR 0084 §1). Installed after
        // the core exists because the service does; until then the route
        // answers 503.
        if let Some((server, _)) = &direct {
            let doc_host = core.doc_host.clone();
            let on_nudge: zeron_rpc::NudgeHandler = Arc::new(move |chat_id: String| {
                wake_trace::mark(wake_trace::Stage::Nudge);
                match doc_host.enqueue_wakeup(&chat_id) {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::warn!(chat = %chat_id, %err, "nudge: durable admission failed; withholding ACK");
                        false
                    }
                }
            });
            server.set_device_ws_handler(zeron_rpc::direct_peer_handler(
                core.rpc_service(),
                on_nudge,
            ));
            // A direct room is memory-only: after a host restart (or for a
            // chat this host has not opened since serving direct sync) a
            // viewer's join finds no checkpoint and would stay unpublished.
            // Wake the host to open the chat and post its bootstrap checkpoint.
            let doc_host = core.doc_host.clone();
            let workspace = core.workspace.clone();
            let host_device = core.device_id.clone();
            server.set_chat_join_handler(Arc::new(move |chat_id: &str, device_id: &str| {
                if device_id == host_device {
                    return;
                }
                let owned = workspace
                    .chat(chat_id)
                    .ok()
                    .flatten()
                    .is_some_and(|chat| chat.device_id == host_device);
                if !owned {
                    return;
                }
                tracing::info!(chat = %chat_id, device = %device_id,
                    "direct viewer joined a cold chat room; waking the host");
                if let Err(err) = doc_host.enqueue_wakeup(chat_id) {
                    tracing::warn!(chat = %chat_id, %err,
                        "direct viewer wake admission failed");
                }
            }));
        }
        // Each paired peer's registry is read-only here (ADR 0084 §2). The
        // replicas persist beside the local registry and keep their cursors,
        // so a peer that is offline reads as stale, never as an error.
        let peer_registries = peer_registries::PeerRegistries::new(
            core.workspace.docs_store(),
            book_path.clone(),
            core.device_id.clone(),
            core.workspace.org_id().to_string(),
            peer_links.clone(),
        );
        peer_registries.set_wake(core.workspace.changed_watch());
        core.workspace.set_peer_registries(peer_registries);
        // Member-side Shared Bot replicas pull from their owner over the same
        // pinned peer links; the loop stops for a membership the owner revokes.
        let shared_bot_sync = shared_bots_sync::SharedBotSync::new(
            core.shared_bots.clone(),
            core.workspace.docs_store(),
            peer_links.clone(),
            core.device_id.clone(),
        );
        shared_bot_sync.start();
        *core
            .shared_bot_sync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(shared_bot_sync);

        // A `pairing_host` viewer rides the paired host's pinned direct
        // `/device/ws`, so it needs a `LinkCache` too (`targetDeviceId`
        // forwarding and queued attachment transfers both dial through it).
        // Only an edge runtime hosts the edge relay seat beside that cache.
        let paired_host_device = if let Some(pairing) = pairing_host.as_deref() {
            let book = direct_hosts_book::HostBook::open(book_path.clone());
            let record = book
                .hosts()
                .into_iter()
                .find(|host| host.pairing == pairing);
            let mut device = record.and_then(|host| {
                host.host_device_id.or_else(|| {
                    host.device_id.filter(|id| {
                        id != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID
                    })
                })
            });
            if device.is_none()
                && let Ok(parsed) = zeron_sync::direct::Pairing::parse(pairing)
                && let Some(identity) = direct_hosts::direct_self(&parsed).await
            {
                let host_id = identity.host_device_id.clone().or_else(|| {
                    (identity.device_id
                        != zeron_sync::direct::pairing::DEFAULT_DEVICE_ID)
                        .then(|| identity.device_id.clone())
                });
                let _ = direct_hosts_book::HostBook::learn_identity_at(
                    &book_path,
                    pairing,
                    &identity.device_id,
                    host_id.as_deref(),
                );
                device = host_id;
            }
            device
        } else {
            None
        };
        if let Some(edge) = edge
            .as_ref()
            .filter(|_| edge_remote || pairing_host.is_some())
        {
            let mut link_config =
                zeron_rpc::LinkCacheConfig::new(edge.url.clone(), edge.token_source());
            link_config.direct_tls = edge.direct_tls();
            link_config.direct_device_id = paired_host_device;
            link_config.direct_pairing = pairing_host.clone();
            if edge_remote {
                // Registry-dark dial gate: devices with no recent presence
                // fail fast with zero dials; presence returning un-parks them
                // (the peer-alive hook below clears any cooldown at the same
                // moment).
                let workspace_for_liveness = core.workspace.clone();
                link_config.liveness = Some(Arc::new(move |device_id: &str| {
                    workspace_for_liveness.peer_liveness(device_id)
                }));
                // Prove which device dials (its registered plugin key), so the
                // peer's edge stamps it and the peer knows who's asking
                // (`Caller::Peer{device}`); without a key, dials go unstamped.
                let (proof_dir, proof_device) = (config.data_dir.clone(), core.device_id.clone());
                link_config.caller_proof =
                    Some(Arc::new(move |target: &str, conn_id: &str, ts: i64| {
                        let (key, signature) = plugins::signing::device_link_proof(
                            &proof_dir,
                            target,
                            conn_id,
                            ts,
                        )?;
                        Some(zeron_rpc::CallerProof {
                            device: proof_device.clone(),
                            key,
                            signature,
                        })
                    }));
            }
            let links = zeron_rpc::LinkCache::new(link_config);
            if edge_remote {
                let links_for_presence = links.clone();
                core.workspace
                    .set_peer_alive_hook(Arc::new(move |device_id: &str| {
                        links_for_presence.reset_cooldown(device_id);
                    }));
            }
            core.set_links(links);
        }
        let host_relay = edge
            .as_ref()
            .filter(|_| edge_remote)
            .map(|edge| core.start_host_relay(&edge.url));

        let notifier = desktop_notify::enabled()
            .then(|| desktop_notify::spawn(&core, config.data_dir.clone()));
        Ok(EngineRuntime {
            core,
            host_relay: std::sync::Mutex::new(host_relay),
            direct,
            notifier: std::sync::Mutex::new(notifier),
        })
    }

    /// Run until ctrl-c: auth (dev or WorkOS), sessions engine + doc host + command
    /// executor, IPC server, and — when edge+auth are ready — the device-room host
    /// relay + peer link cache (targetDeviceId routing).
    pub async fn run(self) -> anyhow::Result<()> {
        let mut config = self.config;
        tracing::info!(data_dir = %config.data_dir.display(), "engine starting");
        sessions::expect_ipc_port(true);

        std::fs::create_dir_all(&config.data_dir)?;
        update_trial::boot(&config.data_dir)?;
        // Cloud runner: runner.json wins; else ZERON_RUNNER_ENROLL enrolls
        // first (retrying network failures; a rejected code is fatal).
        if let Some(identity) = runner::bootstrap(&config.data_dir, &config.edge_url).await? {
            wake_trace::enable(&config.data_dir);
            if identity.edge_url() != config.edge_url.trim_end_matches('/') {
                tracing::info!(edge = %identity.edge_url(), "runner: using the edge this device enrolled with");
                config.edge_url = identity.edge_url().to_string();
            }
            tracing::info!(device = %identity.device_id(), org = %identity.org_id(),
                platform = %runner::device_platform(), "runner: Cloud device mode");
            // A session machine: its project (from the provisioning env, or
            // persisted from a previous boot).
            let session = runner::CloudSession::resolve(&config.data_dir);
            if let Some(session) = &session {
                tracing::info!(chat = %session.chat_id, account = %session.account,
                    "runner: Cloud session machine");
            }
            runner::set_session(session);
            wake_update::arm();
        }
        let auth = Self::build_auth(&config).await;
        let mut auth_state = auth.watch_state();
        let workspace_scope = Self::initial_workspace_scope(&auth);
        // Every scope resolves (ADR 0042): a saved session without a chosen
        // organization is the local profile, so a daemon never waits on a
        // prompt nobody can see.
        let profile = Self::resolve_profile(&config, &auth, workspace_scope)?;
        let _refresh_loop = auth.spawn_refresh_loop();

        let runtime = Self::assemble_runtime(&config, auth, profile).await?;
        // Reclaim stale managed worktrees in the background after startup
        // (issue #1038); the desktop engine spawns the same sweep in
        // DeferredEngine::spawn_boot, and in-process test assemblies do not.
        runtime.core_arc().start_worktree_sweep();
        // The desktop app or `zeron update` may install a newer binary under
        // a running service; restart into it once no run or terminal is live.
        if let Some(updater) = runtime.core().updater() {
            updater.restart_when_superseded();
        }

        // A daemon exists to serve this port, so a bind failure is fatal here —
        // unlike the headed app, which can still work over its in-process
        // transport (see `serve_ipc`).
        let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel();
        let service: Arc<dyn RpcService> = Arc::new(HeadlessRpc {
            inner: runtime.rpc_service_with_direct(),
            doc_host: runtime.core().doc_host.clone(),
            stop_tx,
            data_dir: config.data_dir.clone(),
        });
        // The run tokens this engine's own `zeron mcp` servers present: a
        // token each, naming its chat, so a WS agent's identity is the
        // engine's answer rather than a header it could choose.
        let run_tokens = zeron_rpc::ipc_auth::RunTokens::new();
        let server = serve_ipc_with_run_tokens(
            config.ipc_port,
            &config.data_dir,
            service,
            run_tokens.clone(),
        )
        .await?;
        // Only a port this process actually serves goes to agents: the
        // injected MCP server must dial back into THIS engine. (Its bearer
        // first: a run revived on boot waits on the port, then reads both.)
        runtime
            .core()
            .sessions
            .set_ipc_token_file(zeron_rpc::ipc_auth::agent_token_path(&config.data_dir));
        runtime
            .core()
            .sessions
            .set_run_tokens(run_tokens, config.data_dir.clone());
        // Agents' Crosspond tools come from this engine itself (before the port:
        // a run revived on boot waits on the port, then reads both).
        if let Err(err) = runtime
            .core()
            .sessions
            .serve_mcp_endpoint(runtime.core().rpc_service())
            .await
        {
            tracing::warn!(error = %err, "agent MCP endpoint not served; agents get `zeron mcp`");
        }
        runtime.core().sessions.set_ipc_port(config.ipc_port);
        update_trial::prove_and_commit(runtime.core(), &config);
        wake_update::start(runtime.core());
        let corruption_watch = watch_store_corruption(
            runtime.core().doc_host.store().path().to_path_buf(),
            runner::session().is_some(),
        );

        tokio::select! {
            result = shutdown_signal() => {
                // Stopped from outside mid-trial (a sleep, a restart): not the
                // release's fault, and the record should say so.
                zeron_update::transaction::note_trial_interrupted();
                result?
            }
            requested = stop_rx.recv() => {
                if requested.is_some() {
                    tracing::info!("headless shutdown requested over IPC");
                }
            }
            _ = wait_for_signed_out(&mut auth_state), if workspace_scope == WorkspaceScope::Synced => {
                // A Cloud runner is the only signed-in engine left, and its
                // enrolled key is not revocable from here: this arm stays for
                // the day the edge can reject one, and closes the transports
                // the same way it always did.
                runtime.disconnect_edge();
                tracing::info!("headless authentication revoked; stopping synced runtime");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        tracing::info!("shutting down");
        corruption_watch.abort();
        server.abort();
        // No token refresh mid-exchange when the next engine takes over the
        // session file (a refresh token is single-use).
        runtime
            .core()
            .auth()
            .quiesce_refresh(std::time::Duration::from_secs(10))
            .await;
        runtime.shutdown().await;
        Ok(())
    }
}

/// A docs store that reports corruption while running can't be trusted with
/// another write, and every chat it holds is stuck behind it. Its next open
/// checks it in full and rebuilds it ([`zeron_sync::DocsStore::open`]). A
/// Cloud machine restarts at once for that (its unit starts it again in a
/// second): nobody is there to restart it, and a waiting message would wait for
/// good. Elsewhere the next start does it.
fn watch_store_corruption(store: PathBuf, restart: bool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if zeron_sync::corruption_seen() {
                zeron_sync::request_store_check(&store);
                if restart {
                    tracing::error!("the docs store is damaged; restarting to rebuild it");
                    std::process::exit(STORE_DAMAGED_EXIT);
                }
                tracing::error!("the docs store is damaged; it's rebuilt on the next start");
                return;
            }
        }
    })
}

/// A Cloud engine restarting to rebuild a damaged store.
const STORE_DAMAGED_EXIT: i32 = 70;

/// Whether a stopping engine's cut-off turns stay ended rather than revive on
/// the next boot ([`EngineCore::shutdown`] asks): a synced engine whose
/// identity is gone by the time it stops — a Cloud runner the edge has
/// rejected. A runner still signed in revives its cut-off turns as it always
/// has (docs/design/cloud-device.md, "A killed turn"), and a local engine is
/// not synced at all.
pub(crate) fn forgoes_revival(scope: WorkspaceScope, auth: Option<&AuthState>) -> bool {
    scope == WorkspaceScope::Synced && matches!(auth, Some(AuthState::SignedOut))
}

async fn wait_for_signed_out(state: &mut tokio::sync::watch::Receiver<AuthState>) {
    loop {
        if matches!(&*state.borrow(), AuthState::SignedOut) {
            return;
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// Ctrl-C or SIGTERM. systemd/launchd stop (and the auto-updater's service
/// restart) deliver SIGTERM — without catching it the daemon dies mid-write
/// and every stop takes the crash-recovery path instead of the graceful drain.
async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = sigterm.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

/// Serve the typed RPC on the localhost IPC port.
///
/// Both engines call this: the headless daemon, and the headed app's embedded
/// engine. That second case is the point — an embedded engine that keeps the
/// port to itself forces anyone wanting a second viewport (the terminal app) to
/// stop the desktop app, start a daemon, and start it again in the right order.
/// Serving here means any viewport can just attach.
///
/// Localhost only, exactly as before: this widens *which process* can serve the
/// port, not who can reach it.
///
/// Every call mints a fresh bearer at `{data_dir}/ipc-token` (0600) that each
/// handshake must present ([`zeron_rpc::ipc_auth`]); viewports and the CLI
/// read it at dial time. Agents' `zeron mcp` servers get the agent-scoped
/// one (`{data_dir}/ipc-token-agent`), which reaches only their tools'
/// methods ([`zeron_rpc::agent_allowed`]). The caller owns `data_dir` (it holds the
/// [`InstanceLock`]), so rotating the file before binding cannot strand
/// another engine's clients — and a client that sees the port open always
/// finds the new token already published.
pub async fn serve_ipc(
    port: u16,
    data_dir: &Path,
    service: std::sync::Arc<dyn zeron_rpc::RpcService>,
) -> std::io::Result<tokio::task::JoinHandle<()>> {
    serve_ipc_with_run_tokens(port, data_dir, service, zeron_rpc::ipc_auth::RunTokens::new()).await
}

/// [`serve_ipc`] with the run-token registry an engine's runs are minted
/// against. Hand the same `runs` to the engine
/// ([`SessionsEngine::set_run_tokens`]) or every stdio `zeron mcp` dials with
/// a token the server doesn't know.
pub async fn serve_ipc_with_run_tokens(
    port: u16,
    data_dir: &Path,
    service: std::sync::Arc<dyn zeron_rpc::RpcService>,
    runs: std::sync::Arc<zeron_rpc::ipc_auth::RunTokens>,
) -> std::io::Result<tokio::task::JoinHandle<()>> {
    let tokens = zeron_rpc::ipc_auth::issue_tokens(data_dir)?.with_runs(runs);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!(port, "IPC server listening");
    Ok(tokio::spawn(zeron_rpc::serve_ws_listener_scoped(
        listener, service, tokens,
    )))
}

/// Nothing to sign in to: there is no account (ADR 0083).
///
/// The subcommand stays for callers that still ask (`zeron login`), and says
/// what replaced it instead of waiting on a session that cannot arrive. A Cloud
/// runner is already its machine's identity, and answers nothing.
pub async fn terminal_sign_in(auth: &Auth) -> Result<(), EngineError> {
    if auth.is_runner() {
        return Ok(());
    }
    Err(EngineError::Other(
        "Crosspond has no accounts: pair this machine with a host in Settings → Devices, or run \
         with ZERON_DIRECT_SYNC=1 to serve its rooms yourself"
            .into(),
    ))
}

/// Best-effort human name for this device's registry row, its pairing
/// string and `/healthz`: one source (`zeron_sync::device_name`, issue #436
/// §4), so the same machine cannot be three names.
fn local_device_name(device_id: &str) -> String {
    zeron_sync::device_name::local_device_name(device_id)
}

#[cfg(all(test, windows))]
mod identity_lock_retry_tests {
    use super::*;

    /// A concurrent holder of the lock file (share_mode(0)) fails the open
    /// with ERROR_SHARING_VIOLATION, which Rust reports as
    /// ErrorKind::Uncategorized, not PermissionDenied. acquire must retry
    /// through that error until the holder releases; before the fix the
    /// retry loop never matched it and startup failed outright.
    #[test]
    fn acquire_retries_through_sharing_violations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-id.lock");

        // Hold the file exclusively for 50ms, then release. The retry loop
        // has a 200 x 5ms budget, so the timing is comfortable.
        {
            use std::os::windows::fs::OpenOptionsExt;
            let holder = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                drop(holder);
            });
        }

        let lock = DeviceIdentityLock::acquire(dir.path());
        assert!(
            lock.is_ok(),
            "acquire did not retry through the sharing violation"
        );
    }
}

#[cfg(test)]
mod direct_bind_tests {
    use super::{DirectBind, DirectServeConfig};
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn a_host_name_in_a_pairing_string_does_not_open_every_interface() {
        // The #436 §3 trap: `with_host("mac.tail.ts.net")` used to bind
        // 0.0.0.0. A name alone is now loopback, and the operator has to ask
        // for anything wider.
        let config = DirectServeConfig::new(47821).with_host("mac.tail.ts.net");
        assert_eq!(config.bind_addrs(), vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        assert!(!config.bind_addrs().contains(&IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
    }

    #[test]
    fn a_tailnet_bind_keeps_loopback_for_this_machines_own_client() {
        let config = DirectServeConfig::new(1).with_bind(DirectBind::Tailnet);
        let addrs = config.bind_addrs();
        assert!(
            addrs.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)),
            "the engine's self-client dials 127.0.0.1: {addrs:?}"
        );
        // Whatever else it binds is a real address, never the wide one.
        for addr in addrs {
            assert_ne!(addr, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        }
    }

    /// A display name is not an address: with no tailnet and no operator-set
    /// host, the string advertises loopback, never the machine name (a review
    /// caught the first cut putting `CRCRのMac Studio` into a URL).
    #[test]
    fn with_no_tailnet_the_advertised_address_is_loopback_not_the_machine_name() {
        let config = DirectServeConfig::new(47821);
        assert_eq!(
            super::advertise_host(&config),
            "127.0.0.1",
            "a machine name resolves nowhere"
        );
    }

    #[test]
    fn an_operator_can_still_ask_for_every_interface_by_name() {
        let config = DirectServeConfig::new(1)
            .with_bind(DirectBind::Address(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        let addrs = config.bind_addrs();
        assert!(addrs.contains(&IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        assert!(addrs.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }

    #[test]
    fn one_explicit_address_is_what_it_says() {
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let config = DirectServeConfig::new(1).with_bind(DirectBind::Address(lan));
        assert_eq!(
            config.bind_addrs(),
            vec![lan, IpAddr::V4(Ipv4Addr::LOCALHOST)]
        );
        // Loopback is not doubled.
        let config = DirectServeConfig::new(1)
            .with_bind(DirectBind::Address(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert_eq!(config.bind_addrs(), vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }
}

#[cfg(test)]
mod device_name_tests {
    use zeron_sync::device_name::select_local_device_name;

    fn name(candidates: &[Option<&str>], device_id: &str, platform: &str) -> String {
        select_local_device_name(
            candidates
                .iter()
                .map(|candidate| candidate.map(str::to_string)),
            device_id,
            platform,
        )
    }

    #[test]
    fn explicit_override_wins_and_is_trimmed() {
        assert_eq!(
            name(
                &[Some("  Studio Mac  "), Some("system-host")],
                "17bc0aa2-rest",
                "macos"
            ),
            "Studio Mac"
        );
    }

    #[test]
    fn native_friendly_name_wins_over_hostnames() {
        assert_eq!(
            name(
                &[
                    None,
                    Some("MacBook Pro de Jose"),
                    None,
                    Some("MacBook-Pro.local"),
                ],
                "17bc0aa2-rest",
                "macos"
            ),
            "MacBook Pro de Jose"
        );
    }

    #[test]
    fn windows_computer_name_is_used_when_present() {
        assert_eq!(
            name(
                &[None, Some("DESKTOP-123"), Some("shell-host")],
                "17bc0aa2-rest",
                "windows"
            ),
            "DESKTOP-123"
        );
    }

    #[test]
    fn blank_candidates_are_ignored() {
        assert_eq!(
            name(
                &[Some("  "), None, Some("\n"), Some("linux-box")],
                "17bc0aa2-rest",
                "linux"
            ),
            "linux-box"
        );
    }

    #[test]
    fn final_fallback_is_platform_specific_and_distinct() {
        assert_eq!(
            name(&[None, Some(" ")], "17bc0aa2-rest", "linux"),
            "Linux device 17bc0aa2"
        );
    }

    /// "Local" is a connection scope (`WorkspaceScope::Local`), not a machine:
    /// issue #436 §4 removes it from every place a host is *named*.
    #[test]
    fn no_fallback_is_ever_named_local() {
        for platform in ["macos", "windows", "linux", "ios", "android", "plan9"] {
            assert!(!name(&[None, None], "17bc0aa2-rest", platform).contains("Local"));
        }
    }
}

/// Trimmed env var or the given default.
fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// Stable per-installation device id, persisted at `{data_dir}/device-id`.
fn load_or_create_device_id(data_dir: &Path) -> Result<String, EngineError> {
    std::fs::create_dir_all(data_dir)?;
    // EngineInfo is resolved before the lifetime InstanceLock is acquired, so
    // identity creation and legacy repair need their own short critical section.
    // The OS releases this lock after a crash; unlike a create_new lockfile it
    // cannot strand an installation permanently.
    let _identity_lock = DeviceIdentityLock::acquire(data_dir)?;
    let path = data_dir.join("device-id");
    let recovering_empty = match std::fs::read_to_string(&path) {
        Ok(id) if !id.trim().is_empty() => return Ok(id.trim().to_string()),
        // Older releases used truncate+write. A crash between those operations
        // left a zero-byte file that is safe to replace with a fresh identity.
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };

    let id = new_id();
    let temp_path = data_dir.join(format!(
        ".device-id.tmp-{}-{}",
        std::process::id(),
        new_id()
    ));
    let write_result = (|| -> Result<(), EngineError> {
        let mut temp = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        temp.write_all(id.as_bytes())?;
        temp.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }

    // Fresh installs use create-if-absent. Legacy empty files need an atomic
    // same-directory replacement on Unix; the Windows fallback runs under the
    // identity lock and remains recoverable if interrupted.
    let publish_result = if recovering_empty {
        match std::fs::read_to_string(&path) {
            Ok(id) if !id.trim().is_empty() => {
                let _ = std::fs::remove_file(&temp_path);
                return Ok(id.trim().to_string());
            }
            Ok(_) => replace_empty_device_id(&temp_path, &path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::hard_link(&temp_path, &path)
            }
            Err(err) => Err(err),
        }
    } else {
        std::fs::hard_link(&temp_path, &path)
    };
    let _ = std::fs::remove_file(&temp_path);
    match publish_result {
        Ok(()) => Ok(id),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let winner = std::fs::read_to_string(&path)?;
            if winner.trim().is_empty() {
                Err(EngineError::Other(format!(
                    "invalid device identity {}: file is empty",
                    path.display()
                )))
            } else {
                Ok(winner.trim().to_string())
            }
        }
        Err(err) => Err(err.into()),
    }
}

struct DeviceIdentityLock {
    _file: std::fs::File,
}

impl DeviceIdentityLock {
    fn acquire(data_dir: &Path) -> Result<Self, EngineError> {
        let path = data_dir.join("device-id.lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
            let mut retries = 200;
            let file = loop {
                match options.open(&path) {
                    Ok(file) => break file,
                    // share_mode(0) means a concurrent holder fails the open
                    // with ERROR_SHARING_VIOLATION (raw os error 32), which
                    // Rust maps to ErrorKind::Uncategorized, not
                    // PermissionDenied. Retry through both.
                    Err(err)
                        if (err.raw_os_error()
                            == Some(
                                windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32,
                            )
                            || err.kind() == std::io::ErrorKind::PermissionDenied)
                            && retries > 0 =>
                    {
                        retries -= 1;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(err) => return Err(err.into()),
                }
            };
            return Ok(Self { _file: file });
        }

        #[cfg(not(windows))]
        let file = options.open(&path)?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            loop {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(err.into());
                }
            }
        }

        #[cfg(not(windows))]
        Ok(Self { _file: file })
    }
}

fn replace_empty_device_id(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(temp_path, path)
    }
    #[cfg(not(unix))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        std::fs::hard_link(temp_path, path)
    }
}

#[cfg(test)]
mod revival_tests {
    use super::*;

    #[test]
    fn only_a_synced_engine_forgoes_revival() {
        let user = crate::AuthUser {
            id: "u".into(),
            email: "u@example.com".into(),
            name: None,
        };
        let signed_in = AuthState::SignedIn {
            user,
            org_id: Some("o".into()),
        };
        // A Cloud runner still signed in revives its cut-off turns.
        assert!(!forgoes_revival(WorkspaceScope::Synced, Some(&signed_in)));
        // One whose identity is gone does not.
        assert!(forgoes_revival(
            WorkspaceScope::Synced,
            Some(&AuthState::SignedOut)
        ));
        assert!(!forgoes_revival(WorkspaceScope::Synced, None));
        for scope in [WorkspaceScope::Local, WorkspaceScope::Development] {
            assert!(!forgoes_revival(scope, Some(&AuthState::SignedOut)));
        }
    }
}
