//! DocHost — per-chat `SessionDoc` handles: snapshot persistence (debounced), edge room
//! sync (offline-tolerant), and the HOST-ONLY durable command executor.
//!
//! Pragmatic port of zeron's `session-docs.ts` + the `main.ts` executor (spec:
//! feature-inventory §3.3, ARCHITECTURE §2 "command plane"):
//! - the doc IS the outbox: commands and user entries commit locally and sync whenever a
//!   room connection exists; the engine is fully functional with sync disabled;
//! - on every doc change (local commit or remote import) the handle re-emits the joined
//!   transcript to watchers, drains pending commands, and schedules a snapshot save;
//! - command drain: evaluate via `evaluate_command` (with the DocsStore processed
//!   ledger), mark processed BEFORE execute, execute through the sessions engine, then
//!   write the outcome status back into the doc as the sole outcome writer.
//!
//! Chat ownership is gated on the workspace doc (`chats[chat_id].deviceId`), with
//! claim-on-first-command for unknown chats. Queueing a command for a chat hosted on
//! another device POSTs a durable nudge to that device's room (§7 cold-chat delivery);
//! the host's relay receives it and warm-opens the doc, which drains the queue.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use base64::Engine as _;
use chrono::Utc;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use zeron_doc::{
    CommandBasedOn, CommandDisposition, DocError, EvaluationContext, MessagePart, MessageRole,
    MessageStatus, QueueDeliveryGate, QueuedMessage, SessionCommandEntry, SessionCommandPayload,
    SessionCommandStatus, SessionDoc, SessionMessageEntry, SubagentStatus, evaluate_command,
};
use zeron_proto::{ConversationSourceContext, HarnessId, UserInputAnswer, UserInputQuestion};
use zeron_sync::DocsStore;

use crate::chat2_checkpoint::{CheckpointPost, chat2_checkpoint_parts, post_chat2_checkpoint};
use crate::http_error::describe_http_error;
use crate::project_actions::{
    ProjectActionSetupHandoff, ProjectActionsStore, launch_project_setup_action,
};
use crate::sessions::{SessionsEngine, SteerOutcome};
use crate::workspace_host::WorkspaceHost;
use crate::{EngineError, Terminals, new_id, now_ms};

/// Debounce window for local snapshot saves after a doc change.
const SNAPSHOT_DEBOUNCE_MS: u64 = 1_000;
/// The largest checkpoint a chat room takes, in parts past one request's most
/// (`MAX_STAGED_CHECKPOINT_BYTES` in the edge).
const ROOM_CHECKPOINT_LIMIT: usize = 256 * 1024 * 1024;

fn checkpoint_fits(bytes: usize) -> bool {
    bytes <= ROOM_CHECKPOINT_LIMIT
}

/// An edit client renews every 20s. Sixty seconds tolerates two missed
/// heartbeats without turning a vanished client into an invisible permanent
/// lock. Expiry fails closed into ReviewRequired rather than releasing.
pub const QUEUE_EDIT_LEASE_MS: i64 = 60_000;

/// A Cloud machine woken on the person's say-so takes a while to boot and read
/// its chat: a waiting message whose clock runs out within this long goes
/// again with a fresh one rather than expire on the way.
const WAKE_BOOT_MARGIN_MS: i64 = 60 * 60 * 1000;

/// Warm-doc LRU: how many unwatched, run-less docs stay fully open. Everything
/// beyond this (and beyond [`zeron_doc::DOC_LRU_BYTE_BUDGET`]) is evicted
/// oldest-access-first. A real chat's doc is large (a long one 15-80 MB, 3-24M
/// ops), and reopening one from its SQLite snapshot reads its whole state:
/// 45 ms for 15 MB, 280 ms for 80 MB (M5 Max, 2026-11-17), past the 400 ms
/// that shows a skeleton on slower Macs. Three kept (0.3.8) made switching
/// among a few chats freeze and show skeletons; the interface shows a chat
/// from its own rows only while it keeps them. Each kept doc's memory is the
/// price until reopening is cheap of its own accord.
const WARM_DOC_CAP: usize = 12;

/// A stored transcript this large (its snapshot's bytes) takes a while to
/// read whole: ~3 ms a MB (an 80 MB chat's 250 ms, M5 Max). A viewer holding
/// its rows is sent what changed among its newest entries first
/// ([`ChatDocHandle::transcript_is_long`]).
const LONG_TRANSCRIPT_BYTES: usize = 1 << 20;

/// Resident-memory estimate per compressed snapshot byte. Loro snapshots are
/// columnar+compressed; the in-memory doc plus mirror runs well above the blob
/// size. A rough multiplier is enough here — the budget is a safety ceiling,
/// the count cap does the day-to-day work.
const RESIDENT_BYTES_PER_SNAPSHOT_BYTE: usize = 6;

/// Floor per open doc (room socket buffers, tasks) regardless of content size.
const DOC_RESIDENT_FLOOR_BYTES: usize = 512 * 1024;

/// Connection reuse grace is independent of document eviction. Caller-owned
/// handles and explicit writers protect the open-to-subscribe handoff.
const SYNC_IDLE_MS: i64 = 10_000;
const SYNC_QUANTUM_MS: i64 = 30_000;
const ACTIVE_SYNC_CAP: usize = 28;
const SYNC_ADMISSION_BATCH: usize = 4;
/// The least time between two sync dispatcher passes, and the retry delay
/// while a pass leaves work in flight.
const SYNC_PASS_SPACING: std::time::Duration = std::time::Duration::from_millis(100);
const SYNC_CATCH_UP_QUANTUM_MS: i64 = 300_000;
/// A chat opened again while its client still runs ([`ReopenRefresh`]) asks
/// the room at most this often: switching between chats asks once each.
const REOPEN_REFRESH_SPACING_MS: i64 = 15_000;
/// How long that ask may take. A client that hasn't caught up by then is
/// redialed: a fresh join, whose hello also wakes a relayed chat's host.
const REOPEN_REFRESH_DEADLINE_MS: i64 = 20_000;
/// A quiesce for a Cloud sleep the stop never followed lifts after this.
const QUIESCE_LEASE: std::time::Duration = std::time::Duration::from_secs(180);

// All live-transport scenarios share the process budget, including tests in
// sibling modules. Hold through shutdown so one fixture cannot rotate another.
#[cfg(test)]
static SYNC_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncAdmission {
    Join,
    Seed,
}

/// Queued-attachment transfer pacing: chunk pushes are bounded per call (a
/// stalled-but-open relay link never fails on its own) and a timeout marks
/// the link suspect; attempts retry on this backoff, cut short by the online
/// bus / system wake.
const TRANSFER_CHUNK_B64: usize = 60_000;
const TRANSFER_CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const TRANSFER_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const TRANSFER_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(2);
const TRANSFER_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
/// A command whose attachment bytes are still in transit waits at most this
/// long before the drain rejects it loudly (and the transfer task gives up on
/// the same clock) — a chat must never wedge behind bytes that aren't coming.
/// Bytes safely in the edge's store ARE coming: a Cloud host checks there
/// before this cap applies (doc_host_attachments.rs), however long it slept.
const ATTACHMENT_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const ATTACHMENT_WAIT_MAX_MS: i64 = ATTACHMENT_WAIT_MAX.as_millis() as i64;
/// Re-check cadence while a chat's queue is deferred on in-transit bytes
/// (the happy path is event-driven — UploadCommit kicks the drain — this
/// timer only covers the give-up transition and missed kicks).
const ATTACHMENT_WAIT_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// Transfer attempt outcome: transient failures retry (the link may heal),
/// permanent ones stop (the host actively refused, or the bytes are gone).
enum TransferError {
    Transient(String),
    Permanent(String),
}

/// Peer-relay delivery fallback pacing (`spawn_command_delivery`): the grace
/// the normal rows→edge path gets before the relay road opens, the poll while
/// waiting, the relay retry curve, its per-call deadline, and the give-up cap
/// (the command stays durably queued in the doc regardless).
const ROWS_GRACE: std::time::Duration = std::time::Duration::from_secs(10);
const ROWS_POLL: std::time::Duration = std::time::Duration::from_secs(1);
const RELAY_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(5);
const RELAY_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
const RELAY_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const RELAY_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Hosts below this stamped engine version don't serve `RelayCommand`.
const RELAY_MIN_VERSION: (u64, u64, u64) = (0, 2, 12);

/// Edge connection config. The bearer is a **provider**, never a snapshot:
/// every room (re)connect and HTTP request re-reads it, so WorkOS access-token
/// refreshes (~1h expiry) take effect without an engine restart. Dev bearers
/// (which never expire) ride the same seam as a [`zeron_rpc::StaticToken`].
#[derive(Clone)]
pub struct EdgeConfig {
    /// Edge base URL (`http(s)://…`); rewritten to `ws(s)` for the room socket.
    pub url: String,
    /// Fresh-bearer provider (the relay's `TokenSource`), consulted per
    /// connect/request. Temporary failures preserve the signed-in session.
    pub token: Arc<dyn zeron_rpc::TokenSource>,
    /// This engine's device id, carried on room dials (`&device=`) so the
    /// edge can attribute sockets in logs. Debugging the 2026-08-04 deaf
    /// socket meant reverse-engineering devices from rotating IPv6 privacy
    /// addresses; never again. Empty = omitted (tests).
    pub device_id: String,
    /// Direct sync (ADR 0038): the host's pinned certificate, used for every
    /// room dial. `None` = the public edge, which uses the system roots.
    tls: Option<std::sync::Arc<rustls::ClientConfig>>,
    /// Direct sync's HTTPS client: same pin, for checkpoints/rows/registry.
    /// `None` = a fresh default client at each call site.
    http: Option<reqwest::Client>,
    /// A paired remote host (ADR 0081 §2), rather than this engine's own
    /// direct listener or an account edge: this workspace shows that host's
    /// registry, not this machine's own (issue #832).
    paired_host: bool,
}

impl std::fmt::Debug for EdgeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeConfig")
            .field("url", &self.url)
            .field("token", &"<provider>")
            .field("pinned", &self.tls.is_some())
            .finish()
    }
}

impl EdgeConfig {
    pub fn new(url: impl Into<String>, token: Arc<dyn zeron_rpc::TokenSource>) -> Self {
        Self {
            url: url.into(),
            token,
            device_id: String::new(),
            tls: None,
            http: None,
            paired_host: false,
        }
    }

    /// The engine as its own edge (ADR 0038): a direct listener's URL and
    /// bearer token, with its self-signed certificate pinned by fingerprint.
    /// Everything above this seam — room dials, checkpoint fetches, rows
    /// pulls/pushes — is byte-for-byte the edge path.
    pub fn direct(
        server: &zeron_sync::direct::DirectServer,
        device_id: impl Into<String>,
    ) -> Result<Self, String> {
        let tls = zeron_sync::direct::pinned_client_config(server.fingerprint())?;
        let http = zeron_sync::direct::pinned_http_client(server.fingerprint())?;
        Ok(Self {
            url: server.local_url(),
            token: Arc::new(zeron_rpc::StaticToken(server.token().to_owned())),
            device_id: device_id.into(),
            tls: Some(tls),
            http: Some(http),
            paired_host: false,
        })
    }

    /// A host this device paired with (issue #436 §3, ADR 0038): its whole
    /// `crosspond-sync://host:port?token=…&pin=…` string, so this engine
    /// dials that machine exactly as it dialed the edge — one pinned
    /// certificate, one bearer, the same rooms.
    ///
    /// The string is a credential: nothing here prints it.
    pub fn paired_host(pairing: &str, device_id: impl Into<String>) -> Result<Self, String> {
        let paired = zeron_sync::direct::Pairing::parse(pairing.trim())?;
        let tls = zeron_sync::direct::pinned_client_config(&paired.fingerprint)?;
        let http = zeron_sync::direct::pinned_http_client(&paired.fingerprint)?;
        Ok(Self {
            url: paired.base_url(),
            token: Arc::new(zeron_rpc::StaticToken(paired.token)),
            device_id: device_id.into(),
            tls: Some(tls),
            http: Some(http),
            paired_host: true,
        })
    }

    /// The HTTPS client every edge call should use: the pinned one in direct
    /// mode, the caller's default otherwise.
    pub fn http(&self) -> Option<&reqwest::Client> {
        self.http.as_ref()
    }

    /// Whether this edge is a direct listener (this engine's own or a paired
    /// host's): it has no `/device/{id}/nudge` relay route and dials its pinned
    /// `/device/ws` directly.
    pub fn is_direct(&self) -> bool {
        self.tls.is_some()
    }

    /// Whether this edge is a paired remote host rather than this engine's own
    /// listener or an account edge.
    pub fn is_paired_host(&self) -> bool {
        self.paired_host
    }

    /// The pinned TLS config for direct links, for a `LinkCache` dialing this
    /// edge's `/device/ws`.
    pub fn direct_tls(&self) -> Option<zeron_sync::direct::PinnedClientConfig> {
        self.tls.clone()
    }

    /// The bearer source for a `LinkCache` dialing this edge.
    pub fn token_source(&self) -> Arc<dyn zeron_rpc::TokenSource> {
        self.token.clone()
    }

    /// The pinned TLS config for direct/paired edges (`None` for the public
    /// edge, which uses system roots); preview signaling dials the same edge.
    pub fn tls_client_config(&self) -> Option<Arc<rustls::ClientConfig>> {
        self.tls.clone()
    }

    /// Attribute this engine's room sockets in edge logs.
    pub fn with_device(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = device_id.into();
        self
    }

    /// Fixed bearer — dev mode and tests, where tokens never expire.
    pub fn with_static_token(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::new(url, Arc::new(zeron_rpc::StaticToken(token.into())))
    }

    /// The current bearer, or a distinct signed-out/temporarily-unavailable error.
    pub async fn bearer(&self) -> Result<String, zeron_rpc::TokenError> {
        self.token.token().await
    }

    pub fn token_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.token.subscribe()
    }

    /// A per-dial room URL provider for `path` (e.g. `/session/{chatId}/ws`):
    /// the bearer is re-fetched before every connect, so reconnects after a
    /// token expiry present a fresh `?token=` instead of the boot-time one.
    pub fn room_url(&self, path: impl Into<String>) -> Arc<dyn zeron_sync::UrlProvider> {
        self.room_url_with_host(path, None)
    }

    fn room_url_with_host(
        &self,
        path: impl Into<String>,
        host_device: Option<String>,
    ) -> Arc<dyn zeron_sync::UrlProvider> {
        let ws_base = self.url.replacen("http", "ws", 1);
        Arc::new(EdgeRoomUrl {
            base: format!("{}{}", ws_base.trim_end_matches('/'), path.into()),
            token: self.token.clone(),
            device_id: self.device_id.clone(),
            host_device,
            tls: self.tls.clone(),
        })
    }
}

struct EdgeRoomUrl {
    base: String,
    token: Arc<dyn zeron_rpc::TokenSource>,
    device_id: String,
    host_device: Option<String>,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl zeron_sync::UrlProvider for EdgeRoomUrl {
    fn url(&self) -> futures::future::BoxFuture<'static, Result<String, zeron_sync::SyncError>> {
        let token = self.token.clone();
        let base = self.base.clone();
        let device = self.device_id.clone();
        let host = self.host_device.clone();
        Box::pin(async move {
            let token = token.token().await.map_err(zeron_sync::SyncError::from)?;
            let mut url = format!("{base}?token={token}");
            if !device.is_empty() {
                url.push_str(&format!("&device={device}"));
            }
            if let Some(host) = host {
                let mut parsed = reqwest::Url::parse(&url)
                    .map_err(|e| zeron_sync::SyncError::Protocol(e.to_string()))?;
                parsed.query_pairs_mut().append_pair("hostDevice", &host);
                url = parsed.into();
            }
            Ok(url)
        })
    }

    fn tls(&self) -> Option<Arc<rustls::ClientConfig>> {
        self.tls.clone()
    }
}

mod relay;
pub use relay::relay_layer_enabled;

#[derive(Debug, Clone)]
pub struct DocHostConfig {
    pub device_id: String,
    /// Harness for doc-command runs on chats without a workspace `config` row.
    pub default_harness: HarnessId,
    /// When present, each opened chat joins its edge session room. `None` = fully
    /// offline operation (local snapshots only).
    pub edge: Option<EdgeConfig>,
}

struct DocHostInner {
    /// Opens direct links to other devices. Set only with the relay layer on.
    store: Arc<DocsStore>,
    config: DocHostConfig,
    /// Set-once (first wins), cleared by `shutdown_workers`: sessions and
    /// doc-host reference each other through Arcs, so a retired runtime's
    /// graph only drops once this back-edge is severed.
    sessions: Mutex<Option<SessionsEngine>>,
    /// Quiesced for a Cloud sleep ([`DocHost::quiesce_for_sleep`]): drains
    /// leave new work pending in the room, for the machine once it wakes.
    quiesced: AtomicBool,
    boot_recovery_finished: AtomicBool,
    /// Bumped per quiesce: only the newest one's lease lifts it.
    quiesce_generation: AtomicU64,
    /// How many times the sync scheduler ran [`DocHost::wakeup_is_durable`].
    #[cfg(test)]
    wake_checks: AtomicUsize,
    /// Drains between their quiesce check and the end of their dispatch (a
    /// run they start is registered — and Working — by then).
    dispatching: Arc<AtomicUsize>,
    workspace: OnceLock<WorkspaceHost>,
    /// Worktree materialization for Run commands (see `set_repos`).
    repos: OnceLock<crate::repos::Repos>,
    project_action_runtime: OnceLock<(ProjectActionsStore, Terminals)>,
    /// Cancels every worker spawned through `spawn_worker` — the loops'
    /// own exit conditions (weak handle death, closed channels) don't cover
    /// runtime replacement, where Edge-capable tasks must stop doing
    /// network work even while something still pins the graph.
    shutdown: CancellationToken,
    edge_disconnected: AtomicBool,
    /// Wakes the sync dispatcher ([`DocHost::spawn_sync_scheduler`]) when
    /// something it serves changed outside the store: a sync request, a
    /// failed publication, a new handle, the workspace being wired. Store
    /// changes arrive through [`DocsStore::watch_sync_jobs`]/`watch_outbox`.
    /// Shared rather than owned, so the waiting loops hold no strong ref to
    /// this graph; dropping it notifies both so they see it gone and end.
    sync_kick: Arc<tokio::sync::Notify>,
    /// Wakes remote-wake delivery once the workspace it needs is wired.
    remote_wake_kick: Arc<tokio::sync::Notify>,
    /// Passes the sync dispatcher has run (idle tests count them).
    #[cfg(test)]
    scheduler_passes: AtomicUsize,
    /// Remote-wake delivery has one loop, started once its first transport
    /// (an edge or peer links) is wired.
    remote_wake_started: AtomicBool,
    /// Pages remote-wake delivery has read (idle tests count them).
    #[cfg(test)]
    remote_wake_scans: AtomicUsize,
    /// Tracks every spawned worker so `shutdown_workers` can await them.
    tasks: TaskTracker,
    handles: Mutex<HashMap<String, Arc<ChatDocHandle>>>,
    document_loads: AtomicU64,
    focus_clock: AtomicU64,
    /// Serialize cold opens without blocking access to already-live handles.
    opening: Mutex<()>,
    /// chat2 seeds in flight (one per chat — reopen storms must not race
    /// duplicate rebuild+checkpoint POSTs; benign server-side, wasteful).
    seeding: Mutex<HashSet<String>>,
    /// chat2 quiet-waiters armed (one per chat): the cutover watcher re-arms
    /// on every registry change, and a long run would stack a tick loop per
    /// change without this.
    seed_waiting: Mutex<HashSet<String>>,
    /// Attachment-wait re-drain timers armed (one per chat): a command
    /// deferred on in-transit attachment bytes re-checks on a cadence, and
    /// each deferral must not stack another timer.
    drain_waiting: Mutex<HashSet<String>>,
    /// Uploads store (engine assembly) — resolves `pending://` attachment
    /// refs and jails transfer reads to the uploads dir.
    uploads: OnceLock<crate::uploads::Uploads>,
    /// Bots' home directories (engine assembly), read when a bot's turn is
    /// assembled into its prompt.
    bots: OnceLock<crate::bots::BotStore>,
    /// Bot turns waiting for their chats (engine assembly): the wake RPC puts
    /// one here, and the queue's supervisor delivers it.
    bot_turns: OnceLock<crate::bot_turns::BotTurns>,
    /// Room decision wakes (issue #917, Unit 4): routing without a mention,
    /// batching, loop limit, duplicate guard and metrics.
    room_decider: OnceLock<crate::room_decision::WeakRoomDecider>,
    /// Collaboration threads (engine assembly): the shared transcripts bots
    /// were invited into, read by the run's identity and by addressing
    /// (issue #159).
    collaborations: OnceLock<crate::collaborations::CollaborationStore>,
    /// Whose turn a room's current run is (issue #917): set before the turn
    /// queue hands a room's turn over, read while the run assembles its
    /// identity and writes its utterance's `speakerBotId`.
    room_speakers: Mutex<HashMap<String, String>>,
    bot_threads: OnceLock<crate::bot_threads::BotThreads>,
    /// The parent's durable remote spawn intents (ADR 0084 §3).
    spawn_intents: OnceLock<crate::bot_thread_intents::SpawnIntents>,
    /// The target's durable spawn accepts (ADR 0084 §3.5).
    spawns: OnceLock<crate::spawns::Spawns>,
    /// A mesh thread's identity snapshot, by child chat id (ADR 0084 §3.5):
    /// the run reads the bot (and subbot) it was born as, without waiting for
    /// the target's replica of the parent's row. The record also names the
    /// thread-scoped home the run stands in.
    spawn_identities: Mutex<HashMap<String, crate::spawn_identity::SpawnIdentity>>,
    /// The device's shared bot default (engine assembly): `SetBotModelDefault`
    /// writes it, and every turn that resolves an unpinned binding reads it
    /// (issue #85, ADR 0026).
    bot_model_default: OnceLock<crate::bot_model_default::BotModelDefault>,
    /// The search index over the bots' `memory/` folders (engine assembly).
    memory_index: OnceLock<crate::bot_memory::MemoryIndex>,
    bot_mentions: OnceLock<crate::bot_mentions::BotMentions>,
    /// Automations (engine assembly): the ledger an automation is written to
    /// and the tick that fires it (issue #31, ADR 0017).
    automations: OnceLock<crate::automations::AutomationStore>,
    /// Commitments (engine assembly): the durable ledger of open obligations,
    /// and the watchdog that raises them (issue #63, ADR 0018).
    commitments: OnceLock<crate::commitments::CommitmentStore>,
    /// Reply expectations (engine assembly): the durable ledger of questions
    /// bots are waiting on, and the watchdog that raises the quiet ones
    /// (issue #79).
    reply_expectations: OnceLock<crate::reply_expectations::ReplyExpectationStore>,
    /// Workflows (engine assembly): the thin ledger of where a task stands in a
    /// skill-driven procedure — its stage, its loop counts and its frozen
    /// acceptance criteria (issue #46, ADR 0021).
    workflows: OnceLock<crate::workflows::WorkflowStore>,
    /// Durable input/approval request ledger and "Always allow" grants (issue
    /// #745): outlives the run and engine restarts, independent of the
    /// transcript that displays it.
    input_ledger: OnceLock<crate::input_ledger::InputLedger>,
    /// The RPC service a resolved workflow approval card is handed to (issue
    /// #745): the engine wires a weak reference here, so a card resolves
    /// through the same `RecordWorkflowVerdict` / `check_confirm` /
    /// `check_move` route as the sidebar without keeping the RPC service (and
    /// through it this host) alive after the engine retires.
    workflow_rpc: Mutex<Option<std::sync::Weak<crate::rpc::EngineRpc>>>,
    /// Tasks (engine assembly): the durable containers a bot groups its threads
    /// into — pure data, with a workflow attachment at most (issue #47, ADR
    /// 0022).
    task_ledger: OnceLock<crate::tasks::TaskStore>,
    /// Connectivity watch (`WatchConnectivity`): lazily-started monitor
    /// publishes the edge posture on change (see `watch_connectivity`).
    connectivity: OnceLock<watch::Sender<zeron_proto::Connectivity>>,
    connectivity_started: AtomicBool,
    /// Told as the workspace is wired (`set_workspace`): a connectivity
    /// monitor started before then learns whether there is an edge to watch.
    workspace_wired: tokio::sync::Notify,
    /// In-flight queued-attachment transfers, published per landed chunk
    /// (see `watch_transfers`). Entries live exactly as long as bytes are
    /// moving: added when a file's push starts, removed on commit or failure
    /// (a retry re-adds), so consumers can render a real percent while the
    /// relay leg runs and fall back to indeterminate otherwise.
    transfers: watch::Sender<Vec<zeron_proto::TransferProgress>>,
    connectivity_grace: Mutex<DegradeGrace>,
    /// Command ids currently BETWEEN mark-processed and their resolution in a
    /// drain. Distinguishes "executing right now" from "consumed by the
    /// ledger but dead" (a crash between mark and resolve): the drain
    /// terminalizes the latter as Rejected instead of leaving a forever-
    /// Pending entry no retry could ever reach (2026-08-19 swallowed-send).
    executing: Mutex<HashSet<String>>,
    /// Opens direct links to other devices (edge and paired-host runtimes) —
    /// the transport that pushes queued attachment bytes and forwards RPCs.
    links: OnceLock<Arc<zeron_rpc::LinkCache>>,
    /// The pinned peer dialer (ADR 0084 §1): chat2 follows a chat's host to
    /// the peer that hosts it, even though this engine keeps its own edge.
    peer_links: OnceLock<Arc<crate::peer_links::PeerLinks>>,
    /// Peer `EdgeConfig`s by device id, with the pairing they were built
    /// from: a book change is seen as a different string and rebuilds the
    /// entry, so a re-pairing never keeps dialing the old bearer.
    peer_edges: Mutex<HashMap<String, (String, EdgeConfig)>>,
    /// Shared client for sidecar blob PUT/GET (30s timeout, uploads.rs
    /// discipline — diff_sync's untimed client hung on dead links).
    http: reqwest::Client,
    /// Chats with a worker draining their held sends (doc_host_attachments.rs).
    held_active: Mutex<HashSet<String>>,
    /// Releasing a held send and removing one exclude each other: a removed
    /// send never goes out, and a send that went out reads as not removed.
    held_gate: Mutex<()>,
    /// Cuts a held send's backoff short on the user's retry.
    held_kick: tokio::sync::Notify,
    /// The outbox as the local interface shows it.
    held_status: watch::Sender<Vec<zeron_proto::HeldSendStatus>>,
    /// A Cloud host's looks in the attachment store, by `pending://` ref.
    store_looks: Mutex<HashMap<String, attachment_store::StoreLook>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The queued-attachment transfers a command's `pending://` refs imply —
/// shared by the retry escort and the retry re-issue.
fn command_transfers(entry: &SessionCommandEntry) -> Vec<crate::uploads::AttachmentTransfer> {
    let refs: Vec<String> = match &entry.payload {
        SessionCommandPayload::Run { request, .. } => request
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect(),
        SessionCommandPayload::Steer { prompt, .. } => crate::uploads::pending_refs_in(prompt),
        _ => Vec::new(),
    };
    refs.iter()
        .filter_map(|r| crate::uploads::parse_pending_ref(r))
        .map(
            |(upload_id, file_name)| crate::uploads::AttachmentTransfer {
                upload_id: upload_id.to_string(),
                file_name: file_name.to_string(),
            },
        )
        .collect()
}

/// Retires a transfer's progress entry on drop — the one exit point for
/// `push_attachments`' many returns (commit landed, chunk timeout, host
/// refusal), so no failure path can leave a phantom ring behind.
struct TransferProgressGuard<'a> {
    host: &'a DocHost,
    upload_id: &'a str,
}

impl Drop for TransferProgressGuard<'_> {
    fn drop(&mut self) {
        self.host.transfer_progress_clear(self.upload_id);
    }
}

/// How long raw degradation must persist before connectivity reports it.
/// Room joins, idle-link wakes, and navigation dials resolve well under a
/// second on healthy networks; real outages outlive this comfortably. Recovery
/// is never delayed.
const DEGRADE_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

/// How often the connectivity monitor looks once the posture has held
/// healthy for [`CONNECTIVITY_SETTLE_TICKS`] seconds. A fresh degradation is
/// then seen up to this late, on top of its [`DEGRADE_GRACE`]; recovery from
/// one is still seen within a second, as the monitor looks every second
/// while anything is degraded.
const CONNECTIVITY_STEADY: std::time::Duration = std::time::Duration::from_secs(5);
const CONNECTIVITY_SETTLE_TICKS: u32 = 3;

/// Nothing degraded: local, or connected with every open chat connected.
fn connectivity_healthy(posture: &zeron_proto::Connectivity) -> bool {
    use zeron_proto::ConnectivityState as S;
    matches!(posture.state, S::Connected | S::Disabled)
        && posture.chats.iter().all(|chat| chat.connected)
}

/// One tracked degradation source in [`DegradeGrace`].
enum GraceKey<'a> {
    OsPath,
    Registry,
    Chat(&'a str),
}

/// Show-slow / hide-fast hysteresis over raw connectivity signals. Pure over
/// injected `Instant`s so the grace window is unit-testable.
#[derive(Default)]
struct DegradeGrace {
    os_path: Option<std::time::Instant>,
    registry: Option<std::time::Instant>,
    chats: HashMap<String, std::time::Instant>,
}

impl DegradeGrace {
    /// Feed one raw sample; returns whether to REPORT the source as degraded.
    /// Healthy clears the timer instantly; degraded reports only once it has
    /// persisted for [`DEGRADE_GRACE`].
    fn degraded(&mut self, key: GraceKey, raw: bool, now: std::time::Instant) -> bool {
        let slot: &mut Option<std::time::Instant> = match key {
            GraceKey::OsPath => &mut self.os_path,
            GraceKey::Registry => &mut self.registry,
            GraceKey::Chat(id) => {
                if raw && !self.chats.contains_key(id) {
                    self.chats.insert(id.to_string(), now);
                }
                match self.chats.get_mut(id) {
                    Some(_) if !raw => {
                        self.chats.remove(id);
                        return false;
                    }
                    Some(since) => return now.duration_since(*since) >= DEGRADE_GRACE,
                    None => return false,
                }
            }
        };
        if !raw {
            *slot = None;
            return false;
        }
        let since = *slot.get_or_insert(now);
        now.duration_since(since) >= DEGRADE_GRACE
    }

    /// A degradation is being timed: the report may change with time alone.
    fn timing(&self) -> bool {
        self.os_path.is_some() || self.registry.is_some() || !self.chats.is_empty()
    }

    /// Drop timers for chats that no longer have open docs.
    fn retain_chats(&mut self, keep: impl Fn(&str) -> bool) {
        self.chats.retain(|id, _| keep(id));
    }
}

/// One read of an open chat's admission flags and client. Connectivity and
/// sync-state reporting share it so a tick does not re-fetch each handle.
struct ChatConnectionSnapshot {
    sync_started: bool,
    sync_requested: bool,
    stats: Option<zeron_sync::ChatStatsSnapshot>,
    delivery_live: bool,
}

impl ChatConnectionSnapshot {
    fn read(handle: &ChatDocHandle) -> Self {
        let sync_started = handle.sync_started.load(Ordering::Acquire);
        let sync_requested = handle.sync_requested.load(Ordering::Acquire);
        let client = lock(&handle.chat2);
        Self {
            sync_started,
            sync_requested,
            stats: client.as_ref().map(|client| client.stats()),
            delivery_live: sync_started
                && client.as_ref().is_some_and(|client| client.delivery_live()),
        }
    }

    fn sync_expected(&self) -> bool {
        self.sync_started || self.sync_requested
    }
}

#[derive(Clone)]
pub struct DocHost {
    inner: Arc<DocHostInner>,
}

/// A [`DocHost`] that doesn't keep it alive: for what outlives the engine
/// graph (a process-wide hook), so a shut-down graph can still be freed.
#[derive(Clone)]
pub(crate) struct WeakDocHost(Weak<DocHostInner>);

impl WeakDocHost {
    pub(crate) fn upgrade(&self) -> Option<DocHost> {
        self.0.upgrade().map(|inner| DocHost { inner })
    }
}

/// How a taken queue row reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueSend {
    /// Nothing is running: start a turn with it.
    NextTurn,
    /// Something is running and can take input mid-turn: steer it in.
    Steer,
    /// The user said now: stop what is running first.
    Interrupt,
}

const ATTACHMENT_ONLY_PROMPT: &str = "See the attached image(s).";
const ATTACHMENT_PROMPT_HEADER: &str = "Attached images (local files — open them to view):";

/// Queue rows keep the user's editable text separate from attachment paths.
/// Rebuild the transcript/harness transport only when the row is dispatched.
///
/// Older clients stored the already-expanded prompt in `text`; recognize the
/// exact trailer implied by `attachments` so those rows are not expanded a
/// second time after an upgrade.
fn queued_message_prompt(text: &str, attachments: &[String]) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let refs = attachments
        .iter()
        .map(|path| format!("- {path}"))
        .collect::<Vec<_>>()
        .join("\n");
    let trailer = format!("\n\n{ATTACHMENT_PROMPT_HEADER}\n{refs}");
    let body = text.strip_suffix(&trailer).unwrap_or(text);
    let body = if body.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        body
    };
    format!("{body}{trailer}")
}

/// What a queue row says: its words, or for files with no words, what a run
/// of them says. A row needs text on every device (one without is refused and
/// dropped as read), so files alone must not come to an empty one.
fn queued_row_text(text: &str, has_files: bool) -> &str {
    if has_files && text.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        text
    }
}

fn queue_text_hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BeginQueueEditOutcome {
    Acquired {
        lease_id: String,
        text: String,
        attachments: Vec<String>,
        base_text_hash: String,
        expires_at_ms: i64,
    },
    Locked {
        owner_device_id: String,
        expires_at_ms: i64,
    },
    Missing,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RenewQueueEditOutcome {
    Renewed { expires_at_ms: i64 },
    Lost,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishQueueEditAction {
    Commit,
    Cancel,
    Discard,
    ReleaseUnchanged,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FinishQueueEditOutcome {
    Committed,
    Cancelled,
    Discarded,
    Released,
    Conflict { current_text: String },
    Lost,
    Missing,
}

/// Content and its historical presentation cutoff travel atomically, even
/// when the watch coalesces several backfill and live commits.
#[derive(Clone, Default)]
pub struct TranscriptSnapshot {
    /// Shared with the doc's entry cache: a commit copies none of them.
    pub entries: Arc<Vec<Arc<SessionMessageEntry>>>,
    pub replay_baseline: Arc<zeron_doc::TranscriptBaseline>,
}

/// Whose memory a run reads and writes (ADR 0046, amendment 2026-12-03).
pub(crate) enum RunMemory {
    /// The bot id whose home holds the `MEMORY.md` and `memory/` this run uses:
    /// the parent bot's for a `worker`, the subbot's own for an `own` one.
    Folder(String),
    /// The run keeps no memory; the name is the subbot's, for the refusal.
    Off(String),
    /// The memory is a mesh thread's copy, not a folder under the bots' root:
    /// it is read from `home`, and nothing written there is the bot's.
    SpawnCopy(std::path::PathBuf),
}

/// One open chat doc: the `SessionDoc`, its change plumbing, and the room client.
pub struct ChatDocHandle {
    chat_id: String,
    device_id: String,
    /// Registry host for stamping the chat row's activity at canonical
    /// document writes. `None` only in tests that assemble DocHost alone.
    workspace: Option<WorkspaceHost>,
    doc: Arc<SessionDoc>,
    /// The host's [`DocHostInner::sync_kick`]: a connected chat losing its
    /// last viewer or writer may now close, so the dispatcher looks again.
    sync_kick: Arc<tokio::sync::Notify>,
    /// A task waits for this chat's viewers to leave ([`Self::note_viewer`]).
    unwatch_waiter: Arc<AtomicBool>,
    /// Cancelled as the handle drops: that waiter holds sender clones, and
    /// must let them go then, so its viewers' streams end (and resubscribe)
    /// exactly as if it weren't there.
    unwatch_cancel: CancellationToken,
    /// The runtime this handle was opened on, for that waiter: a view may
    /// attach from a plain thread.
    runtime: Option<tokio::runtime::Handle>,
    messages_tx: watch::Sender<TranscriptSnapshot>,
    /// Serialize historical imports with publication so an async doc-change
    /// task cannot publish recovered content before its presentation cutoff.
    transcript_import: Mutex<()>,
    transcript_history: Arc<Mutex<crate::transcript_history::TranscriptHistory>>,
    /// Pending-message queue watch (WatchQueue). Cheap to rebuild — a handful
    /// of short rows — so unlike the transcript mirror it publishes on every
    /// change without a dirty flag.
    queue_tx: watch::Sender<Vec<QueuedMessage>>,
    /// Bumped on every change to the doc (`WatchWaitingMessages` follows it).
    changes: watch::Receiver<u64>,
    /// Serializes everything that TAKES from the queue. Both the doc-change
    /// task and the turn-end status watcher call `drain_queue`, and nothing
    /// keeps those two apart: without this they interleave across the
    /// `dispatch` await, each taking a different head and each sending, so a
    /// queue meant to release one message releases all of them.
    ///
    /// It also covers the gap a send-now's interrupt opens — between stopping
    /// the turn and starting its own the chat reads Idle, and an idle chat with
    /// a queue is exactly what the flush drains.
    drain_lock: tokio::sync::Mutex<()>,
    /// Serialize prompt commands while still allowing interrupt/input controls.
    command_drain_lock: tokio::sync::Mutex<()>,
    /// Queue rows held as explicit steers for a turn-boundary agent. They
    /// lead ordinary queued rows, in the order they were steered.
    steered_rows: Mutex<Vec<String>>,
    /// Sends held for a turn-boundary agent's turn end (rather than queued
    /// by the user), with the run configuration each was sent with: the row
    /// carries only its text and images.
    held_sends: Mutex<HashMap<String, zeron_proto::RunRequest>>,
    /// The latest Stop command that has acted. A prompt sent before it that
    /// only executes now (a loaded host, a slow agent) was cancelled by it:
    /// running it would start the stopped work again in a fresh runtime.
    stopped_by: Mutex<Option<String>>,
    /// An explicit user interrupt freezes automatic queue delivery. The next
    /// explicit prompt or queue send resumes it; incidental doc/status changes
    /// must not turn Cancel into "send the next row".
    queue_paused: AtomicBool,
    /// The queue is paused because it was restored from disk, not by a person.
    queue_frozen_by_recovery: AtomicBool,
    /// True when the doc changed while nobody watched: the mirror rebuild is
    /// deferred to the next `watch_messages` attach instead of paid per commit.
    mirror_dirty: AtomicBool,
    /// Epoch ms of the last open/watch touch — the LRU eviction key.
    last_access: AtomicI64,
    /// User navigation only. Opens, watches, writes and reconnects never bump it.
    last_focus: AtomicU64,
    sync_focus_served: AtomicU64,
    /// Last known snapshot blob size — the eviction budget estimate's input.
    snapshot_bytes: AtomicUsize,
    /// The sync generation this handle was BUILT for (1 = legacy s2,
    /// 2 = chat2). Gen-1 handles no longer join any room (the s2 client is
    /// gone); they serve the local fat doc read-only until the host's seed
    /// flips the chat to chat2. The staleness checks compare this against
    /// the registry — inferring mode from `chat2_local_sub` misread
    /// edge-less chat2 handles (no subscription is ever installed offline)
    /// as stale s2 and retired them on every open, dropping the doc out
    /// from under live runs.
    room_gen: u32,
    /// A threshold checkpoint POST is in flight (review H1: the quiesce
    /// tick must not stack concurrent full-snapshot uploads).
    checkpointing: Arc<AtomicBool>,
    /// Set when a chat2 seed replaced this handle's lineage on disk: every
    /// further snapshot save from this handle is a stale FAT doc that would
    /// clobber the thin one — retired handles never persist again (unless no
    /// thin lineage exists on disk at all; `save_snapshot` double-checks, so
    /// a doc that was never seeded can't lose its only copy).
    retired: AtomicBool,
    /// chat2 relay client (docs/chat2-sync.md C3) — populated once the
    /// registry names roomGen 2 for this chat and the join resolves.
    chat2: Mutex<Option<zeron_sync::ChatClient>>,
    sync_started: AtomicBool,
    sync_requested: AtomicBool,
    sync_background: AtomicBool,
    sync_last_started: AtomicI64,
    sync_wait_since: AtomicI64,
    /// A fairness admission gets a full turn, even under repeated navigation.
    sync_service_until: AtomicI64,
    sync_wake_version: AtomicI64,
    sync_wake_ticket: AtomicU64,
    /// The captured wake's durability mark: 1 + the persister's change count
    /// when the wake was first checked after its catch-up. 0 = not set.
    wake_durable_mark: AtomicU64,
    sync_cancel: Mutex<CancellationToken>,
    writers: Arc<AtomicUsize>,
    pub(crate) persistence: Option<Arc<crate::chat_persistence::ChatPersistence>>,
    /// Local commits made before the relay connects (the dial can take up
    /// to a minute; offline, forever): buffered here by the subscription
    /// below and drained into the client on join (review B3 — a user
    /// message typed during the dial must not silently never sync).
    chat2_pending_local: Mutex<Vec<(String, Vec<u8>)>>,
    publication_failed: AtomicBool,
    /// Local-update feed into the chat2 client (drop = unsubscribe).
    chat2_local_sub: Mutex<Option<loro::Subscription>>,
    /// The relay layer's state for this chat. None with the flag off.
    relay: Mutex<Option<Arc<relay::ChatRelayState>>>,
    /// An open of this chat while its client already runs (see [`ReopenRefresh`]).
    reopen: Mutex<ReopenRefresh>,
    /// This admission's client has been logged as caught up.
    sync_caught_up_logged: AtomicBool,
    /// Doc subscription (drop = unsubscribe) — bumps the change watch on every commit.
    _sub: loro::Subscription,
}

/// A chat opened (a transcript watch, a focus) while its client already runs.
/// A running client is otherwise never asked whether it's current: it was
/// admitted once, and only a new admission joins the room again. One whose
/// socket stopped delivering, or that missed a relayed chat's last frames
/// while its host has since left the room, kept showing that stale copy to
/// every viewer until this device wrote (2026-11-19: a remote turn read
/// "Interrupted" until a send pulled its whole end in at once). Each such
/// open of a chat another device hosts has the dispatcher ask the room
/// again, and, on a relayed chat, ask the host directly; the room wakes a
/// host that isn't there.
#[derive(Default)]
struct ReopenRefresh {
    /// When an open asked, epoch ms. 0 = nothing to serve.
    opened: i64,
    /// When the dispatcher last asked the room ([`REOPEN_REFRESH_SPACING_MS`]).
    asked_at: i64,
    pending: Option<PendingRefresh>,
}

#[derive(Clone, Copy)]
struct PendingRefresh {
    /// [`zeron_sync::ChatClient::request_catch_up`]'s ticket.
    catch_up: u64,
    /// [`zeron_sync::chat_relay::RelayHandle::ask_host`]'s, on a relayed chat.
    host: Option<u64>,
    since: i64,
}

/// A running agent explicitly owns a writer lease until its final cleanup.
/// Reference counting remains a conservative compatibility guard for read APIs.
struct ResetFlag(Arc<AtomicBool>);
impl Drop for ResetFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One drain counted in [`DocHostInner::dispatching`] until dropped.
struct DispatchGuard(Arc<AtomicUsize>);
impl Drop for DispatchGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct DocWriter {
    doc: Arc<SessionDoc>,
    writers: Arc<AtomicUsize>,
    sync_kick: Arc<tokio::sync::Notify>,
    /// The bot whose utterance this run writes (issue #917). Fixed at dispatch
    /// so concurrent actors in one room each stamp their own `speakerBotId`.
    speaker_bot_id: Option<String>,
}
impl DocWriter {
    /// The speaker stamped on this run's assistant entries, captured when the
    /// run was dispatched.
    pub(crate) fn speaker_bot_id(&self) -> Option<String> {
        self.speaker_bot_id.clone()
    }
}
impl std::ops::Deref for DocWriter {
    type Target = SessionDoc;
    fn deref(&self) -> &Self::Target {
        &self.doc
    }
}
impl Drop for DocWriter {
    fn drop(&mut self) {
        if self.writers.fetch_sub(1, Ordering::AcqRel) == 1 {
            // The last writer: its connection may close now.
            self.sync_kick.notify_one();
        }
    }
}
impl Drop for DocHostInner {
    fn drop(&mut self) {
        // The dispatch loops wait on these alone when idle: let them see the
        // host gone and end, as their old polling did.
        self.sync_kick.notify_one();
        self.remote_wake_kick.notify_one();
    }
}

/// The next change of a followed watch; never resolves while unset.
async fn changed<T>(
    rx: &mut Option<watch::Receiver<T>>,
) -> Option<Result<(), watch::error::RecvError>> {
    match rx {
        Some(rx) => Some(rx.changed().await),
        None => std::future::pending().await,
    }
}

impl Drop for ChatDocHandle {
    fn drop(&mut self) {
        lock(&self.sync_cancel).cancel();
        self.unwatch_cancel.cancel();
    }
}

/// The provider the chat's own latest switch seam moved to: `None` when the
/// chat never switched, `Some(None)` for a seam naming no known harness.
/// Seams above a fork's seam were copied from the source chat and don't
/// count: the fork's own provider history starts there.
pub(crate) fn latest_switch(
    entries: &[impl std::borrow::Borrow<SessionMessageEntry>],
) -> Option<Option<HarnessId>> {
    for entry in entries.iter().rev().map(std::borrow::Borrow::borrow) {
        for part in &entry.parts {
            match part {
                MessagePart::Switch { to_harness, .. } => {
                    return Some(to_harness.as_deref().and_then(HarnessId::from_slug));
                }
                MessagePart::Fork { .. } => return None,
                _ => {}
            }
        }
    }
    None
}

impl ChatDocHandle {
    /// The outbox entries a join should upload. With the relay layer off, all.
    pub(crate) fn uploadable_updates(
        &self,
        pending: Vec<(String, Vec<u8>)>,
    ) -> Vec<(String, Vec<u8>)> {
        match &*lock(&self.relay) {
            Some(state) => state.uploadable(pending),
            None => pending,
        }
    }

    /// This host is storing a chat: what it imports must go into rows as well.
    pub(crate) fn republishes_imports(&self) -> bool {
        lock(&self.relay)
            .as_ref()
            .is_some_and(|state| state.republishes_queue_rows())
    }

    pub(crate) fn republish(&self, bytes: Vec<u8>) {
        if let Some(client) = &*lock(&self.chat2) {
            client.enqueue_batch(uuid::Uuid::new_v4().to_string(), bytes);
        }
    }

    /// The turn ending now is followed at once by a message the user has
    /// already sent: one still on its way through the command log (a burst
    /// the agent outran), or one held for a turn-boundary agent's turn end.
    /// The work goes on, so the end is not a completion to notify.
    pub(crate) fn continues_with_sent_message(&self) -> bool {
        // Not yet in the transcript: delivery writes the user's message
        // before dispatching it, so the command that started the turn now
        // ending (still marked pending a moment longer) never counts.
        let in_flight = self.doc.read_commands().is_ok_and(|commands| {
            let pending: Vec<&str> = commands
                .iter()
                .filter(|c| c.status == SessionCommandStatus::Pending)
                .filter_map(|c| match &c.payload {
                    SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                    SessionCommandPayload::Steer { message_id, .. } => {
                        Some(message_id.as_deref().unwrap_or(c.id.as_str()))
                    }
                    _ => None,
                })
                .collect();
            !pending.is_empty()
                && self.doc.read_entries_shared().is_ok_and(|entries| {
                    pending
                        .iter()
                        .any(|id| !entries.iter().any(|e| e.id == *id))
                })
        });
        if in_flight {
            return true;
        }
        if self.queue_paused.load(Ordering::Acquire) {
            return false;
        }
        let Ok(Some(head)) = self.doc.read_queue().map(|q| q.into_iter().next()) else {
            return false;
        };
        head.delivery_gate.is_none()
            && (lock(&self.held_sends).contains_key(&head.id)
                || lock(&self.steered_rows).contains(&head.id))
    }

    /// Live views and agents retain their documents and resist idle retirement.
    /// At capacity their transports can yield without dropping these leases.
    fn sync_protected(&self) -> bool {
        self.messages_tx.receiver_count() > 0
            || self.queue_tx.receiver_count() > 0
            || self.writers.load(Ordering::Acquire) > 0
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub(crate) fn commit_voice(
        &self,
        transcript: &zeron_proto::voice::VoiceTranscript,
    ) -> Result<Option<String>, EngineError> {
        let _owner = lock(&self.transcript_import);
        let at = chrono::Utc::now();
        let written = zeron_doc::voice::commit_voice_transcript(
            &self.doc,
            transcript,
            &self.device_id,
            at.timestamp_millis(),
        )
        .map_err(EngineError::from)?;
        if written.is_some() {
            self.stamp_written_message(&transcript.text, at.timestamp_millis());
        }
        Ok(written)
    }

    pub fn doc(&self) -> &SessionDoc {
        &self.doc
    }

    pub fn writer(&self) -> DocWriter {
        self.writer_with_speaker(None)
    }

    /// A run's writer carrying the bot whose utterances it writes (issue #917):
    /// concurrent room actors may finish in any order, and each entry names
    /// its own speaker.
    pub fn writer_with_speaker(&self, speaker_bot_id: Option<&str>) -> DocWriter {
        self.writers.fetch_add(1, Ordering::AcqRel);
        DocWriter {
            doc: self.doc.clone(),
            writers: self.writers.clone(),
            sync_kick: self.sync_kick.clone(),
            speaker_bot_id: speaker_bot_id.map(str::to_owned),
        }
    }

    pub fn doc_arc(&self) -> Arc<SessionDoc> {
        self.doc.clone()
    }

    /// Joined transcript watch — re-sent on every doc change (WatchDocMessages).
    ///
    /// Attach-time refresh: the mirror is only maintained while watched, so a
    /// doc that changed unwatched materializes here, once, instead of on every
    /// commit it sat through in the background.
    pub fn watch_messages(&self) -> watch::Receiver<TranscriptSnapshot> {
        self.touch();
        // Attach is a user signal: verify a quiet room is actually alive
        // (a doc-wedged DO keeps answering pings while delivering nothing,
        // and the background probe cadence can be hours out). Coalescing
        // no-op on a healthy or recently-active room.
        if let Some(chat2) = lock(&self.chat2).as_ref() {
            chat2.probe();
        }
        // Subscribe BEFORE the dirty check: a commit racing this attach then
        // sees a live receiver and publishes, instead of re-marking dirty
        // after our refresh and leaving the new watcher a cleared mirror.
        let _import = lock(&self.transcript_import);
        let rx = {
            if self.messages_tx.receiver_count() == 0 {
                // A new viewing session must not inherit the former viewer's
                // live-part protection, even if no commit happened while away.
                *lock(&self.transcript_history) = Default::default();
            }
            self.messages_tx.subscribe()
        };
        self.note_viewer();
        // Watched: its every commit reads the transcript, so reads keep it.
        self.doc.set_keep_read_cache(true);
        if self.mirror_dirty.load(Ordering::Acquire) {
            self.publish_messages_locked();
        }
        rx
    }

    /// Queue watch — the composer's held messages, re-sent on every doc change.
    pub fn watch_queue(&self) -> watch::Receiver<Vec<QueuedMessage>> {
        self.touch();
        let rx = self.queue_tx.subscribe();
        self.note_viewer();
        self.publish_queue();
        rx
    }

    /// A viewer protects this chat's connection; when the last one leaves,
    /// kick the dispatcher, which no longer polls for it. One waiter per
    /// chat at a time, however often views attach.
    fn note_viewer(&self) {
        let Some(runtime) = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime.clone())
        else {
            return;
        };
        if self.unwatch_waiter.swap(true, Ordering::AcqRel) {
            return;
        }
        let (messages, queue) = (self.messages_tx.clone(), self.queue_tx.clone());
        let (waiter, kick) = (self.unwatch_waiter.clone(), self.sync_kick.clone());
        let gone = self.unwatch_cancel.clone();
        runtime.spawn(async move {
            loop {
                // The handle dropping ends the waiter (and its sender
                // clones) at once: the streams must close with the handle.
                tokio::select! {
                    _ = gone.cancelled() => return,
                    _ = async { messages.closed().await; queue.closed().await } => {}
                }
                waiter.store(false, Ordering::Release);
                kick.notify_one();
                // A view that attached meanwhile saw the waiter still set and
                // started none: stay for it, unless one has since started.
                if (messages.receiver_count() > 0 || queue.receiver_count() > 0)
                    && !waiter.swap(true, Ordering::AcqRel)
                {
                    continue;
                }
                break;
            }
        });
    }

    /// Where a newly steered row goes: after the rows already steered, ahead
    /// of every ordinary row. Records `id` as steered.
    fn steer_slot(&self, id: &str) -> Result<usize, DocError> {
        let mut steered = lock(&self.steered_rows);
        let queue = self.doc.read_queue()?;
        steered.retain(|row| queue.iter().any(|q| &q.id == row));
        let slot = queue
            .iter()
            .take_while(|row| steered.contains(&row.id))
            .count();
        steered.push(id.to_string());
        Ok(slot)
    }

    fn publish_queue(&self) {
        match self.doc.read_queue() {
            Ok(items) => {
                self.queue_tx.send_if_modified(|slot| {
                    if *slot == items {
                        false
                    } else {
                        *slot = items;
                        true
                    }
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "queue read failed");
            }
        }
    }

    fn touch(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }

    pub fn connected(&self) -> bool {
        lock(&self.chat2).is_some()
    }

    /// Write a complete user message entry, idempotent by id (the client-minted message
    /// id — a re-executed command or optimistic echo never duplicates the entry).
    pub fn write_user_message(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
    ) -> Result<(), DocError> {
        self.write_user_message_with_reply(message_id, text, created_at, None)
    }

    /// [`Self::write_user_message`], carrying what the message answers (issue
    /// #64): the target's id and the snapshot the sender took of it. The
    /// snapshot is data, never inferred from the words.
    pub fn write_user_message_with_reply(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
        reply_to: Option<&zeron_proto::ReplyTarget>,
    ) -> Result<(), DocError> {
        self.push_user_entry(message_id, text, created_at, reply_to)?;
        self.stamp_written_message(text, created_at);
        Ok(())
    }

    /// Write the canonical user entry without stamping the registry row yet,
    /// for a dispatch that must publish `Working` before `lastMessageAt` moves
    /// (the causal-order invariant). The dispatch stamps it or its early-return
    /// guard does.
    pub(crate) fn write_user_message_with_reply_unstamped(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
        reply_to: Option<&zeron_proto::ReplyTarget>,
    ) -> Result<(), DocError> {
        self.push_user_entry(message_id, text, created_at, reply_to)
    }

    fn push_user_entry(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
        reply_to: Option<&zeron_proto::ReplyTarget>,
    ) -> Result<(), DocError> {
        let entries = self.doc.read_entries_shared()?;
        if entries.iter().any(|e| e.id == message_id) {
            return Ok(());
        }
        // The snapshot's moment, where the sender couldn't know it (a row
        // that only says its time as a clock does): the doc's own, from the
        // entry the reply names. The rest of the snapshot is the sender's.
        let reply_to = reply_to.cloned().map(|mut target| {
            if target.created_at == 0
                && let Some(answered) = entries.iter().find(|e| e.id == target.id)
            {
                target.created_at = answered.created_at;
            }
            target
        });
        self.doc.push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: None,
            reply_to,
            id: message_id.to_string(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.to_string(),
            }],
            created_at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        })
    }

    fn message_time(created_at: i64) -> chrono::DateTime<chrono::Utc> {
        (created_at > 0)
            .then(|| chrono::DateTime::from_timestamp_millis(created_at))
            .flatten()
            .unwrap_or_else(chrono::Utc::now)
    }

    /// Stamp the registry row at a canonical document write (user message,
    /// assistant segment/engine message, voice transcript). Wake notices move
    /// `lastMessageAt` without replacing the preview.
    pub(crate) fn stamp_written_message(&self, text: &str, created_at: i64) {
        let Some(ws) = self.workspace.as_ref() else {
            tracing::warn!(chat = %self.chat_id,
                "registry last-message stamp skipped: workspace unavailable");
            return;
        };
        let at = Self::message_time(created_at);
        if zeron_proto::delegation::wake_notice(text).is_some() || text.is_empty() {
            ws.note_activity_at(&self.chat_id, at);
        } else {
            ws.note_message_at(&self.chat_id, text, at);
        }
    }

    /// Stamp an error-only assistant entry's activity.
    pub(crate) fn stamp_activity(&self, created_at: i64) {
        let Some(ws) = self.workspace.as_ref() else {
            tracing::warn!(chat = %self.chat_id,
                "registry activity stamp skipped: workspace unavailable");
            return;
        };
        ws.note_activity_at(&self.chat_id, Self::message_time(created_at));
    }

    /// Stamp a prewritten canonical user entry on a dispatch that returned
    /// before starting a run. Advances `lastSeenAt` too so a cancelled send
    /// never reads as an unseen Completed reply.
    pub(crate) fn stamp_existing_entry_early(&self, entry_id: &str) -> bool {
        let Ok(entries) = self.doc.read_entries_shared() else {
            return false;
        };
        let Some(entry) = entries.iter().find(|entry| entry.id == entry_id) else {
            return false;
        };
        let text = entry
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        // Advance the seen marker first so the brief interval between the two
        // writes never shows this as an unseen Completed reply.
        if let Some(ws) = self.workspace.as_ref()
            && let Err(err) = ws.mark_chat_seen(&self.chat_id, Self::message_time(entry.created_at))
        {
            tracing::warn!(chat = %self.chat_id, error = %err,
                "early user-message seen mark failed");
        }
        self.stamp_written_message(&text, entry.created_at);
        true
    }

    /// Record that the chat moved from provider `from` to provider `to`: a
    /// system entry carrying the [`MessagePart::Switch`] seam, plus the
    /// `providerSwitched` meta flag that makes the next fresh provider session
    /// owe the transcript. Idempotent against a retried dispatch: nothing is
    /// written while the chat's latest seam already points at `to`. Returns
    /// whether a seam was written.
    pub fn write_provider_switch(
        &self,
        from: (HarnessId, &str),
        to: (HarnessId, &str),
        created_at: i64,
        before_message_id: Option<&str>,
    ) -> Result<bool, DocError> {
        let ((from_id, from), (to_id, to)) = (from, to);
        let entries = self.doc.read_entries_shared()?;
        if entries.is_empty() {
            return Ok(false);
        }
        if latest_switch(&entries) == Some(Some(to_id)) {
            return Ok(false);
        }
        let id = format!("switch:{created_at}");
        // Place the seam directly above the message that triggers this switch.
        // If that message is already in the transcript (e.g., written by the
        // client before dispatch), insert right before it; otherwise append at
        // the end so the message written next lands right below the seam. Never
        // walk back past an earlier unanswered user message that belonged to
        // the outgoing provider (such as an interrupted turn).
        let before = match before_message_id {
            Some(msg_id) => entries
                .iter()
                .rposition(|entry| entry.id == msg_id)
                .map_or(0, |ix| entries.len() - ix),
            None => entries
                .iter()
                .rev()
                .take_while(|entry| entry.role == MessageRole::User)
                .count(),
        };
        self.doc.insert_message_before_last(
            before,
            &SessionMessageEntry {
            answers: None,
            speaker_bot_id: None,
            reply_to: None,
            id: id.clone(),
            role: MessageRole::System,
            parts: vec![MessagePart::Switch {
                id,
                from: from.to_string(),
                to: to.to_string(),
                from_harness: Some(from_id.as_str().to_owned()),
                to_harness: Some(to_id.as_str().to_owned()),
            }],
            created_at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            },
        )?;
        self.doc.mark_provider_switched()?;
        Ok(true)
    }

    /// Recovery sweep: settle this device's running subagent chips (including
    /// chips in completed parent turns), then stamp abandoned `streaming`
    /// entries `aborted`, appending
    /// `note` as a visible error part so the transcript says WHY the turn
    /// ended (zeron folded "Run interrupted by backend restart" the same
    /// way). Returns the stamped entries' `(id, created_at)` — recovery uses
    /// them for the resume-freshness check.
    pub fn mark_abandoned_streams(&self, note: &str) -> Result<Vec<(String, i64)>, DocError> {
        let mut stamped = Vec::new();
        let mut chips_changed = false;
        for entry in self.doc.read_entries_shared()? {
            if entry.role != MessageRole::Assistant || entry.device_id != self.device_id {
                continue;
            }
            for part in &entry.parts {
                if let MessagePart::Tool {
                    id,
                    subagent_status: Some(SubagentStatus::Running),
                    ..
                } = part
                {
                    chips_changed |=
                        self.doc
                            .update_subagent_chip(id, None, Some("failed"), None)?;
                }
            }
            if entry.status == Some(MessageStatus::Streaming)
                && self
                    .doc
                    .set_message_status(&entry.id, MessageStatus::Aborted)?
            {
                let part_id = format!("{}-recovery", entry.id);
                if let Err(err) = self.doc.append_error_part(&entry.id, &part_id, note) {
                    tracing::warn!(chat = %self.chat_id, error = %err, "recovery note append failed");
                }
                stamped.push((entry.id.clone(), entry.created_at));
            }
        }
        if chips_changed || !stamped.is_empty() {
            self.publish_messages();
        }
        Ok(stamped)
    }

    /// Put a finished message into this transcript from the engine itself, in
    /// the chat's own voice (issue #303): the close of a `passthrough`
    /// collaboration is the person-facing answer, so it is written here as the
    /// host's own closing words and no run follows it. Idempotent by `key`: one
    /// closing, one message.
    pub(crate) fn push_engine_message(
        &self,
        key: &str,
        text: &str,
        speaker: Option<&str>,
    ) -> Result<bool, DocError> {
        if self
            .doc
            .read_entries_shared()?
            .iter()
            .any(|entry| entry.id == key)
        {
            return Ok(false);
        }
        self.doc.push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: speaker.map(str::to_owned),
            reply_to: None,
            id: key.to_string(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: format!("{key}-text"),
                text: text.to_string(),
            }],
            created_at: now_ms(),
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        })?;
        self.stamp_written_message(text, now_ms());
        self.publish_messages();
        Ok(true)
    }

    /// Record mail this chat's bot sent to another bot (issue #580), in the
    /// sender's transcript: a `system` row whose `BotMail` part carries the
    /// words, who they went to and which chat they landed in. The mirror of
    /// #112's incoming speaker card, so a person can audit what their bot
    /// actually said and open the chat the exchange happens in.
    ///
    /// Idempotent by `key` (the queued turn's id): a crashed send that is
    /// retried writes one row, not two.
    #[allow(dead_code)] // kept for reading old mirrors; new writes stopped (issue #917 Unit 2)
    #[allow(clippy::too_many_arguments)] // the attribution is the row: each is named
    pub(crate) fn push_bot_mail(
        &self,
        key: &str,
        bot_id: &str,
        bot_name: &str,
        to_bot_id: &str,
        to_bot_name: &str,
        chat_id: &str,
        chat_title: &str,
        mail: &str,
        text: &str,
    ) -> Result<bool, DocError> {
        if self
            .doc
            .read_entries_shared()?
            .iter()
            .any(|entry| entry.id == key)
        {
            return Ok(false);
        }
        self.doc.push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: Some(bot_id.to_owned()),
            reply_to: None,
            id: key.to_string(),
            role: MessageRole::System,
            parts: vec![MessagePart::BotMail {
                id: format!("{key}-mail"),
                bot_id: bot_id.to_owned(),
                bot_name: bot_name.to_owned(),
                to_bot_id: to_bot_id.to_owned(),
                to_bot_name: to_bot_name.to_owned(),
                chat_id: chat_id.to_owned(),
                chat_title: chat_title.to_owned(),
                mail: mail.to_owned(),
                text: text.to_owned(),
            }],
            created_at: now_ms(),
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        })?;
        self.publish_messages();
        Ok(true)
    }

    /// A turn ended with nothing in the transcript to say so (its reply never
    /// reached this disk, or it never got to run): write that it failed, so
    /// the chat doesn't just stop at the user's message. Idempotent per `key`.
    ///
    /// `speaker` is the collaboration member whose turn it was, when this chat
    /// is one (issue #159): the note is an assistant row, so it must name a
    /// speaker like the run's own entries do — otherwise a shared thread reads
    /// it as the host's (the chat's bot) or as nobody at all ("A bot", issue
    /// #184). Every other chat passes `None`: its row says which bot.
    /// `DocHost::note_turn_failure` is the way in: it reads the speaker.
    pub(crate) fn push_turn_failure_note(
        &self,
        key: &str,
        note: &str,
        speaker: Option<&str>,
    ) -> Result<(), DocError> {
        let id = format!("{key}-interrupted");
        if self
            .doc
            .read_entries_shared()?
            .iter()
            .any(|entry| entry.id == id)
        {
            return Ok(());
        }
        let at = now_ms();
        self.doc.push_message(&SessionMessageEntry {
            answers: None,
            speaker_bot_id: speaker.map(str::to_owned),
            reply_to: None,
            id: id.clone(),
            role: MessageRole::Assistant,
            parts: Vec::new(),
            created_at: at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Aborted),
            continuation_of: None,
            duration_ms: None,
        })?;
        self.doc
            .append_error_part(&id, &format!("{id}-note"), note)?;
        self.stamp_activity(at);
        self.publish_messages();
        Ok(())
    }

    pub(crate) fn publish_messages(&self) {
        let _import = lock(&self.transcript_import);
        self.publish_messages_locked();
    }

    // Caller holds transcript_import, shared with attach and mirror clearing.
    fn publish_messages_locked(&self) {
        self.mirror_dirty.store(false, Ordering::Release);
        match self.doc.read_entries_shared() {
            Ok(entries) => {
                let replay_baseline =
                    lock(&self.transcript_history).snapshot(self.doc.doc(), &entries);
                let joined = zeron_doc::join_continuation_shared(entries);
                // send_replace: update the watch even with no subscribers yet, so a
                // late subscriber's first borrow sees the current transcript.
                self.messages_tx.send_replace(TranscriptSnapshot {
                    entries: Arc::new(joined),
                    replay_baseline: replay_baseline.clone(),
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "transcript read failed");
            }
        }
    }

    pub(crate) fn import_transcript<T>(&self, import: impl FnOnce() -> T) -> T {
        let _guard = lock(&self.transcript_import);
        import()
    }

    /// Per-commit publish path: unwatched docs just mark the mirror dirty —
    /// rebuilding a full transcript nobody reads was a per-tick cost on every
    /// open doc (and kept a second transcript copy hot).
    fn publish_messages_if_watched(&self) {
        // Serialize the receiver check AND clear with attach. Otherwise an
        // unwatched worker can clear the mirror after a new watcher rebuilt it.
        let _import = lock(&self.transcript_import);
        if self.messages_tx.receiver_count() == 0 {
            self.mirror_dirty.store(true, Ordering::Release);
            // Shrink the stale mirror: watch_messages rebuilds on attach.
            self.messages_tx.send_replace(TranscriptSnapshot::default());
            // And the doc's read cache, which the mirror shared: a chat
            // nobody shows holds its transcript no more than it used to.
            self.doc.set_keep_read_cache(false);
            *lock(&self.transcript_history) = Default::default();
        } else {
            self.publish_messages_locked();
        }
    }

    /// Whether this chat's transcript is long enough that what goes with all
    /// of it takes a while: reading it whole (a doc just opened, or one
    /// nobody has watched since it changed, reads every entry from the doc),
    /// and even with its entries kept, summing each to tell a reader what
    /// changed. A viewer holding rows is sent what changed among the newest
    /// entries first (`WatchDocMessages`).
    pub(crate) fn transcript_is_long(&self) -> bool {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        bytes >= LONG_TRANSCRIPT_BYTES
    }

    /// Rough resident cost for the LRU budget.
    fn resident_estimate(&self) -> usize {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        // (The read cache a watched chat keeps comes on top.)
        (bytes * RESIDENT_BYTES_PER_SNAPSHOT_BYTE).max(DOC_RESIDENT_FLOOR_BYTES)
            + self.doc.cached_bytes()
    }
}

/// The checkout a chat really works in, when it is an isolated worktree of the
/// project whose folder is `project_path` (ADR 0060): its own `cwd` if that is
/// a linked worktree cut from that repository, else `None` (the project's own
/// folder is the folder it works in).
///
/// The prompt has to print the folder a run's commands start in. A thread told
/// it stands in the clone `cd`s into its worktree before every command; that
/// habit is what this reads the row for (issue #357).
fn checkout_of(chat: &zeron_proto::Chat, project_path: &str) -> Option<String> {
    chat.cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty() && *cwd != project_path)
        .filter(|cwd| {
            crate::workspace_host::linked_worktree_root(std::path::Path::new(cwd))
                .is_some_and(|root| same_file::is_same_file(&root, project_path).unwrap_or(false))
        })
        .map(str::to_owned)
}

impl DocHost {
    pub(crate) fn downgrade(&self) -> WeakDocHost {
        WeakDocHost(Arc::downgrade(&self.inner))
    }

    pub fn new(store: Arc<DocsStore>, config: DocHostConfig) -> Self {
        let host = Self {
            inner: Arc::new(DocHostInner {
                store,
                config,
                sessions: Mutex::new(None),
                quiesced: AtomicBool::new(false),
                boot_recovery_finished: AtomicBool::new(false),
                quiesce_generation: AtomicU64::new(0),
                #[cfg(test)]
                wake_checks: AtomicUsize::new(0),
                dispatching: Arc::new(AtomicUsize::new(0)),
                workspace: OnceLock::new(),
                repos: OnceLock::new(),
                project_action_runtime: OnceLock::new(),
                shutdown: CancellationToken::new(),
                edge_disconnected: AtomicBool::new(false),
                sync_kick: Arc::new(tokio::sync::Notify::new()),
                remote_wake_kick: Arc::new(tokio::sync::Notify::new()),
                remote_wake_started: AtomicBool::new(false),
                #[cfg(test)]
                scheduler_passes: AtomicUsize::new(0),
                #[cfg(test)]
                remote_wake_scans: AtomicUsize::new(0),
                tasks: TaskTracker::new(),
                handles: Mutex::new(HashMap::new()),
                document_loads: AtomicU64::new(0),
                focus_clock: AtomicU64::new(0),
                opening: Mutex::new(()),
                seeding: Mutex::new(HashSet::new()),
                seed_waiting: Mutex::new(HashSet::new()),
                drain_waiting: Mutex::new(HashSet::new()),
                uploads: OnceLock::new(),
                bots: OnceLock::new(),
                bot_turns: OnceLock::new(),
                room_decider: OnceLock::new(),
                collaborations: OnceLock::new(),
                room_speakers: Mutex::new(HashMap::new()),
                bot_threads: OnceLock::new(),
                spawn_intents: OnceLock::new(),
                spawns: OnceLock::new(),
                spawn_identities: Mutex::new(HashMap::new()),
                bot_model_default: OnceLock::new(),
                memory_index: OnceLock::new(),
                bot_mentions: OnceLock::new(),
                automations: OnceLock::new(),
                commitments: OnceLock::new(),
                reply_expectations: OnceLock::new(),
                workflows: OnceLock::new(),
                input_ledger: OnceLock::new(),
                workflow_rpc: Mutex::new(None),
                task_ledger: OnceLock::new(),
                connectivity: OnceLock::new(),
                connectivity_started: AtomicBool::new(false),
                workspace_wired: tokio::sync::Notify::new(),
                transfers: watch::channel(Vec::new()).0,
                held_active: Mutex::new(HashSet::new()),
                held_gate: Mutex::new(()),
                held_kick: tokio::sync::Notify::new(),
                held_status: watch::channel(Vec::new()).0,
                store_looks: Mutex::new(HashMap::new()),
                connectivity_grace: Mutex::new(DegradeGrace::default()),
                executing: Mutex::new(HashSet::new()),
                links: OnceLock::new(),
                peer_links: OnceLock::new(),
                peer_edges: Mutex::new(HashMap::new()),
                http: reqwest::Client::builder()
                    .pool_max_idle_per_host(2)
                    .pool_idle_timeout(std::time::Duration::from_secs(10))
                    .connect_timeout(std::time::Duration::from_secs(15))
                    .read_timeout(std::time::Duration::from_secs(30))
                    .timeout(std::time::Duration::from_secs(30))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new()),
            }),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            host.spawn_sync_scheduler();
            host.spawn_remote_wake_delivery();
        }
        host
    }

    /// Every background task rides the tracker, raced against the shutdown
    /// token: the loops' own exits stay authoritative in normal operation;
    /// the token is the retirement override.
    pub(crate) fn spawn_worker(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = fut => {}
            }
        });
    }

    /// `spawn_worker` for sites that pre-resolve a runtime handle (callers
    /// reachable from bare sync contexts, where `tasks.spawn` would panic).
    fn spawn_worker_on(
        &self,
        runtime: &tokio::runtime::Handle,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn_on(
            async move {
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = fut => {}
                }
            },
            runtime,
        );
    }

    /// The sessions engine, once wired. `None` before assembly or after
    /// `shutdown_workers` — callers treat both as "executor unavailable".
    fn sessions(&self) -> Option<SessionsEngine> {
        lock(&self.inner.sessions).clone()
    }

    /// Entered by a drain that may start work; `None` while quiesced. Count
    /// first, check second (both SeqCst): a quiesce that set its flag then
    /// either sees this drain counted or this drain sees the flag.
    fn dispatch_guard(&self) -> Option<DispatchGuard> {
        self.inner.dispatching.fetch_add(1, Ordering::SeqCst);
        let guard = DispatchGuard(self.inner.dispatching.clone());
        (!self.inner.quiesced.load(Ordering::SeqCst)).then_some(guard)
    }

    /// Before a Cloud sleep stops this engine: start nothing the stop would
    /// cut off. Commands arriving from here on stay pending in their chat's
    /// room and run on the woken machine (its boot reconcile finds them).
    /// `Err(why)` when a turn is in flight or a command is already waiting:
    /// the sleep is declined and work resumes at once. A quiesce the stop
    /// never follows lifts itself after [`QUIESCE_LEASE`].
    pub async fn quiesce_for_sleep(&self) -> Result<(), String> {
        let generation = self.inner.quiesce_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.quiesced.store(true, Ordering::SeqCst);
        // Drains already past their check finish dispatching first.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.inner.dispatching.load(Ordering::SeqCst) > 0 {
            if tokio::time::Instant::now() >= deadline {
                self.lift_quiesce();
                return Err("work is still being dispatched".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let running = self
            .sessions()
            .map_or(0, |sessions| sessions.active_count());
        // Sleeping stops the engine, and a parked chat's subagents with it.
        let background = self
            .sessions()
            .map_or(0, |sessions| sessions.background_count());
        let busy = if running > 0 {
            Some(format!("{running} chat(s) have a turn in flight"))
        } else if background > 0 {
            Some(format!("{background} chat(s) have background work running"))
        } else if self.has_waiting_commands() {
            Some("a message is waiting to run".to_string())
        } else {
            None
        };
        if let Some(why) = busy {
            self.lift_quiesce();
            return Err(why);
        }
        if let Err(why) = self.checkpoint_relayed_chats_for_sleep().await {
            self.lift_quiesce();
            return Err(why);
        }
        let host = self.clone();
        self.spawn_worker(async move {
            tokio::time::sleep(QUIESCE_LEASE).await;
            if host.inner.quiesce_generation.load(Ordering::SeqCst) == generation {
                tracing::warn!(
                    "quiesced for a sleep that never stopped this engine; resuming work"
                );
                host.lift_quiesce();
            }
        });
        Ok(())
    }

    /// Start no new work until [`Self::lift_quiesce`]: a new version trying out
    /// an update, whose changes may yet be undone. Controls keep working, as
    /// they do in a quiesce, and what queues meanwhile runs when it's lifted.
    pub fn hold_work(&self) {
        self.inner.quiesced.store(true, Ordering::SeqCst);
    }

    /// End a quiesce and run everything that queued meanwhile. A boot that held
    /// work has done its recovery by now, whatever it was holding for.
    pub fn lift_quiesce(&self) {
        self.inner
            .boot_recovery_finished
            .store(true, Ordering::Release);
        if !self.inner.quiesced.swap(false, Ordering::SeqCst) {
            return;
        }
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
    }

    /// Boot recovery reads this disk, and a machine that died can come back
    /// with a disk older than its chat's room: a turn that was running then
    /// has no open journal here, so recovery never saw it. Once the room has
    /// caught up, a reply still streaming from this device with no run behind
    /// it, or a message marked delivered that this disk's ledger has never
    /// heard of, is such a turn. It says so; a message still pending just runs.
    async fn settle_rolled_back_turn(&self, weak: Weak<ChatDocHandle>) {
        const CATCH_UP_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
        let deadline = tokio::time::Instant::now() + CATCH_UP_WAIT;
        let handle = loop {
            let Some(handle) = weak.upgrade() else {
                return;
            };
            let caught_up = self.edge_for_chat_id(&handle.chat_id).is_none()
                || lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up());
            if caught_up {
                break handle;
            }
            drop(handle);
            if tokio::time::Instant::now() >= deadline {
                return; // the next boot looks again
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        };
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id)
            || sessions.has_run(&handle.chat_id)
            || sessions.reviving(&handle.chat_id)
        {
            return;
        }
        let Ok(commands) = handle.doc.read_commands() else {
            return;
        };
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(true);
        // Running or about to: this isn't a lost turn.
        if commands.iter().any(|c| {
            c.status == SessionCommandStatus::Pending || lock(&self.inner.executing).contains(&c.id)
        }) {
            return;
        }
        let stamped = match handle.mark_abandoned_streams(ROLLED_BACK_NOTE) {
            Ok(stamped) => stamped,
            Err(err) => {
                tracing::warn!(chat = %handle.chat_id, error = %err, "settling a lost turn failed");
                return;
            }
        };
        if !stamped.is_empty() {
            tracing::warn!(chat = %handle.chat_id, "a turn was lost with this machine's disk");
            return;
        }
        let Ok(entries) = handle.doc.read_entries_shared() else {
            return;
        };
        let Some(last) = entries
            .last()
            .filter(|entry| entry.role == MessageRole::User)
        else {
            return;
        };
        let lost = commands.iter().any(|c| {
            matches!(&c.payload, SessionCommandPayload::Run { message_id, .. } if *message_id == last.id)
                && c.status == SessionCommandStatus::Applied
                && !is_processed(&c.id)
        });
        if lost {
            tracing::warn!(chat = %handle.chat_id, "a turn was lost with this machine's disk");
            if let Err(err) = self.note_turn_failure(&handle.chat_id, &last.id, ROLLED_BACK_NOTE) {
                tracing::warn!(chat = %handle.chat_id, error = %err, "noting a lost turn failed");
            }
        }
    }

    /// Whether this chat's transcript has caught up with its room: the rows
    /// the room holds have been applied here, so a reader sees what the host
    /// wrote. No edge means no rows arrive at all, and nothing is waited for.
    ///
    /// A reader of a chat hosted on another device asks this before believing
    /// a silence: the turn-ended signal (the registry's session row) and the
    /// words themselves (chat2's rows) are different channels with no ordering
    /// between them, so "its turn ended" can arrive while the reply has not.
    pub(crate) fn chat_caught_up(&self, chat_id: &str) -> bool {
        if self.edge_for_chat_id(chat_id).is_none() {
            return true;
        }
        match self.open(chat_id) {
            Ok(handle) => lock(&handle.chat2).as_ref().is_none_or(|c| c.caught_up()),
            Err(_) => false,
        }
    }

    /// A hosted chat has a command no drain has executed yet.
    pub(crate) fn has_waiting_commands(&self) -> bool {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
        handles.iter().any(|handle| {
            self.is_host(&handle.chat_id)
                && handle.doc.read_commands().is_ok_and(|commands| {
                    commands
                        .iter()
                        .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id))
                })
        })
    }

    /// Wire the sessions engine (engine assembly; see `SessionsEngine::set_doc_host`).
    pub fn set_sessions(&self, sessions: SessionsEngine) {
        let statuses = sessions.watch_sessions();
        {
            // First set wins (the OnceLock contract this slot replaced).
            let mut slot = lock(&self.inner.sessions);
            if slot.is_none() {
                *slot = Some(sessions);
            }
        }
        // Commands may already be pending in warm-opened docs.
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
        self.spawn_queue_flush_watcher(statuses);
    }

    /// The turn-end hook for held messages. Doc changes drive `drain_queue` for
    /// everything else, but a turn ENDING is not a doc change the queue can
    /// see — so watch session status instead and re-drain every warm chat.
    /// `drain_queue` is a cheap no-op for empty queues and busy agents, which
    /// is why this can afford to be indiscriminate.
    fn spawn_queue_flush_watcher(&self, mut statuses: watch::Receiver<Vec<zeron_proto::Session>>) {
        let host = self.clone();
        self.spawn_worker(async move {
            while statuses.changed().await.is_ok() {
                let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                for handle in handles {
                    host.drain_queue(&handle).await;
                }
            }
        });
    }

    /// Retire this host's workers (runtime replacement, e.g. sign-out): cancel
    /// and await every spawned task, drop every open chat handle (ending the
    /// weak-keyed room/join loops and watcher streams), and sever the sessions
    /// back-edge so the replaced engine graph can actually drop. Idempotent.
    pub async fn shutdown_workers(&self) {
        self.inner.shutdown.cancel();
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        // Stop room actors before the final snapshot so shutdown does not
        // leave a scheduled debounce behind an already-dropped document.
        let clients: Vec<_> = lock(&self.inner.handles)
            .values()
            .filter_map(|handle| lock(&handle.chat2).take())
            .collect();
        futures::future::join_all(clients.into_iter().map(|client| client.shutdown())).await;
        // Snapshot open docs BEFORE releasing their handles: the handles map
        // holds the only strong doc refs, and an unflushed doc dies with it.
        let host = self.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || host.flush_all()).await {
            tracing::error!(%error, "shutdown snapshot flush failed");
        }
        // Take the map under the lock, drop the handles outside it.
        let handles = std::mem::take(&mut *lock(&self.inner.handles));
        drop(handles);
        lock(&self.inner.seeding).clear();
        lock(&self.inner.seed_waiting).clear();
        lock(&self.inner.sessions).take();
    }

    /// Freeze every open queue before settling live runs during shutdown.
    /// Interrupting a run publishes Idle, which normally wakes the turn-end
    /// queue drainer; without this barrier quitting the host could promote a
    /// queued row in the narrow window before workers are retired.
    pub fn pause_all_queues(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            handle.queue_paused.store(true, Ordering::Release);
        }
    }

    /// Test-only retirement sentinel: reports true once the doc-host graph
    /// has actually been freed.
    #[doc(hidden)]
    pub fn retirement_probe(&self) -> Box<dyn Fn() -> bool + Send + Sync> {
        let weak = Arc::downgrade(&self.inner);
        Box::new(move || weak.upgrade().is_none())
    }

    /// Wire the repos engine (engine assembly) — worktree materialization for
    /// Run commands carrying a [`zeron_proto::WorktreeSpec`].
    pub fn set_repos(&self, repos: crate::repos::Repos) {
        let _ = self.inner.repos.set(repos);
    }

    /// This device's thread limits for bots (issue #406), as an admission check
    /// reads them: the tier under a bot's own overrides. An assembly with no
    /// repos engine has no device tier, and the built-in defaults answer.
    pub fn thread_limit_settings(&self) -> zeron_proto::BotThreadLimits {
        self.inner
            .repos
            .get()
            .map(|repos| repos.thread_limit_settings())
            .unwrap_or_default()
    }

    /// Wire the bots' home directories (engine assembly): a bot's turn reads
    /// its `BOTS.md` / `MEMORY.md` from here as the run starts.
    pub fn set_bots(&self, bots: crate::bots::BotStore) {
        let _ = self.inner.bots.set(bots);
    }

    /// Wire the bot turn queue (engine assembly): `WakeBot` writes to it, and
    /// its supervisor hands each turn to the chat it names.
    pub fn set_bot_turns(&self, turns: crate::bot_turns::BotTurns) {
        let _ = self.inner.bot_turns.set(turns);
    }

    /// The bot turn queue, when this assembly has one (also how a test
    /// shortens its waits).
    pub fn bot_turns(&self) -> Option<crate::bot_turns::BotTurns> {
        self.inner.bot_turns.get().cloned()
    }

    /// Wire the collaboration ledger (engine assembly): a thread is written
    /// here when it opens, and its membership is what a run in it reads to know
    /// whose turn it is (issue #159).
    pub fn set_collaborations(&self, collaborations: crate::collaborations::CollaborationStore) {
        let _ = self.inner.collaborations.set(collaborations);
    }

    /// The collaboration ledger, when this assembly has one.
    pub fn collaborations(&self) -> Option<crate::collaborations::CollaborationStore> {
        self.inner.collaborations.get().cloned()
    }

    /// Wire the store of threads bots started (engine assembly): `SpawnBotThread`
    /// writes to it, and its supervisor sends each brief and reports what came
    /// back.
    pub fn set_bot_threads(&self, threads: crate::bot_threads::BotThreads) {
        let _ = self.inner.bot_threads.set(threads);
    }

    /// The threads bots started, when this assembly has one.
    pub fn bot_threads(&self) -> Option<crate::bot_threads::BotThreads> {
        self.inner.bot_threads.get().cloned()
    }

    /// Wire the parent's spawn-intent store (engine assembly).
    pub fn set_spawn_intents(&self, intents: crate::bot_thread_intents::SpawnIntents) {
        let _ = self.inner.spawn_intents.set(intents);
    }

    /// The parent's spawn intents, when this assembly has any.
    pub fn spawn_intents(&self) -> Option<crate::bot_thread_intents::SpawnIntents> {
        self.inner.spawn_intents.get().cloned()
    }

    /// Wire the target's spawn accept state (engine assembly).
    pub fn set_spawns(&self, spawns: crate::spawns::Spawns) {
        let _ = self.inner.spawns.set(spawns);
    }

    /// The target's spawn accepts, when this assembly has them.
    pub fn spawns(&self) -> Option<crate::spawns::Spawns> {
        self.inner.spawns.get().cloned()
    }

    /// Wire the device's shared bot default (engine assembly): every turn that
    /// resolves an unpinned binding reads it (issue #85, ADR 0026).
    pub fn set_bot_model_default(&self, store: crate::bot_model_default::BotModelDefault) {
        let _ = self.inner.bot_model_default.set(store);
    }

    /// That setting, when this assembly has one.
    pub fn bot_model_default(&self) -> Option<crate::bot_model_default::BotModelDefault> {
        self.inner.bot_model_default.get().cloned()
    }

    /// Wire the search index over the bots' `memory/` folders (engine
    /// assembly): `memory_search` reads it, and it keeps itself current.
    pub fn set_memory_index(&self, index: crate::bot_memory::MemoryIndex) {
        let _ = self.inner.memory_index.set(index);
    }

    /// That index, when this assembly has one.
    pub fn memory_index(&self) -> Option<crate::bot_memory::MemoryIndex> {
        self.inner.memory_index.get().cloned()
    }

    /// Wire the store of mentions (`MentionBots`): a row per mentioned bot,
    /// written before its turn, and its supervisor posts the reply back into
    /// the conversation that named it.
    pub fn set_bot_mentions(&self, mentions: crate::bot_mentions::BotMentions) {
        let _ = self.inner.bot_mentions.set(mentions);
    }

    /// The mention store, when this assembly has one.
    pub fn bot_mentions(&self) -> Option<crate::bot_mentions::BotMentions> {
        self.inner.bot_mentions.get().cloned()
    }

    /// Wire the room decision service (issue #917, Unit 4). Kept weak: the
    /// decider owns this doc host, and a strong back-edge would leak every
    /// shut-down engine.
    pub fn set_room_decider(&self, decider: crate::room_decision::RoomDecider) {
        let _ = self.inner.room_decider.set(decider.downgrade());
    }

    /// The room decision service, when this assembly has one and it is alive.
    pub fn room_decider(&self) -> Option<crate::room_decision::RoomDecider> {
        self.inner
            .room_decider
            .get()
            .and_then(crate::room_decision::RoomDecider::from_weak)
    }

    /// Wire the automations ledger (engine assembly): the automation calls
    /// write to it, and its tick fires what is due.
    pub fn set_automations(&self, automations: crate::automations::AutomationStore) {
        let _ = self.inner.automations.set(automations);
    }

    /// The automations ledger, when this assembly has one.
    pub fn automations(&self) -> Option<crate::automations::AutomationStore> {
        self.inner.automations.get().cloned()
    }

    /// Wire the commitments ledger (engine assembly): the commitment calls
    /// write to it, and its watchdog raises what nothing is closing.
    pub fn set_commitments(&self, commitments: crate::commitments::CommitmentStore) {
        let _ = self.inner.commitments.set(commitments);
    }

    /// The commitments ledger, when this assembly has one.
    pub fn commitments(&self) -> Option<crate::commitments::CommitmentStore> {
        self.inner.commitments.get().cloned()
    }

    /// Wire the reply-expectation ledger (engine assembly): `MessageBot`
    /// writes to it, the reply and decline calls close rows, and its watchdog
    /// raises the waits nothing is closing.
    pub fn set_reply_expectations(
        &self,
        expectations: crate::reply_expectations::ReplyExpectationStore,
    ) {
        let _ = self.inner.reply_expectations.set(expectations);
    }

    /// The reply-expectation ledger, when this assembly has one.
    pub fn reply_expectations(&self) -> Option<crate::reply_expectations::ReplyExpectationStore> {
        self.inner.reply_expectations.get().cloned()
    }

    /// Wire the workflow ledger (engine assembly): the `workflow_state`,
    /// `advance` and `workflow_criteria` calls read and write it.
    pub fn set_workflows(&self, workflows: crate::workflows::WorkflowStore) {
        let _ = self.inner.workflows.set(workflows);
    }

    /// The workflow ledger, when this assembly has one.
    pub fn workflows(&self) -> Option<crate::workflows::WorkflowStore> {
        self.inner.workflows.get().cloned()
    }

    /// Wire the durable input/approval ledger (engine assembly).
    pub fn set_input_ledger(&self, ledger: crate::input_ledger::InputLedger) {
        let _ = self.inner.input_ledger.set(ledger);
    }

    /// The input/approval ledger, when this assembly has one.
    pub fn input_ledger(&self) -> Option<crate::input_ledger::InputLedger> {
        self.inner.input_ledger.get().cloned()
    }

    /// Wire the RPC service that consumes resolved workflow approval cards
    /// (engine RPC assembly). Weak on purpose: a strong `Arc<EngineRpc>` here
    /// would form a host ↔ RPC cycle and keep a retired engine alive.
    pub fn set_workflow_rpc(&self, rpc: &Arc<crate::rpc::EngineRpc>) {
        *lock(&self.inner.workflow_rpc) = Some(Arc::downgrade(rpc));
    }

    /// Expire stale pending requests and make every surface agree: the
    /// transcript card is stamped resolved and a live run still waiting on it
    /// is released (issue #745).
    pub fn sync_expired_inputs(&self, now_ms: i64) {
        let Some(ledger) = self.input_ledger() else {
            return;
        };
        let Ok(expired) = ledger.expire(now_ms) else {
            return;
        };
        let sessions = self.sessions();
        for row in expired {
            let _ = self.resolve_input_part(&row.chat_id, &row.id, &[]);
            if let Some(sessions) = sessions.as_ref() {
                let _ = sessions.cancel_pending_input(&row.chat_id, &row.id);
            }
        }
    }

    /// Pending (or all) input requests visible from `chat_id` — its own plus
    /// every descendant thread when `descendants` is true (issue #745). With
    /// no `chat_id`, every pending request in the ledger.
    pub fn list_input_requests(
        &self,
        chat_id: Option<&str>,
        descendants: bool,
        include_resolved: bool,
    ) -> Result<Vec<zeron_proto::InputRequestRecord>, EngineError> {
        let Some(ledger) = self.input_ledger() else {
            // Bare doc-host tests without the ledger: derive the open parts
            // from the chat's transcript so older paths still see them.
            let Some(chat_id) = chat_id else {
                return Ok(Vec::new());
            };
            let handle = self.open(chat_id)?;
            let entries = handle.doc.read_entries_shared()?;
            let mut out = Vec::new();
            for entry in entries.iter() {
                for part in entry.parts.iter() {
                    if let MessagePart::Input {
                        request_id,
                        questions,
                        resolved,
                        answers,
                        ..
                    } = part
                    {
                        if include_resolved || !*resolved {
                            let now = now_ms();
                            out.push(crate::input_ledger::record_from_questions(
                                request_id.clone(),
                                chat_id.to_string(),
                                None,
                                None,
                                None,
                                questions.clone(),
                                entry.created_at,
                            ));
                            let _ = now;
                            if let Some(row) = out.last_mut() {
                                row.status = if *resolved {
                                    zeron_proto::InputRequestStatus::Answered
                                } else {
                                    zeron_proto::InputRequestStatus::Pending
                                };
                                row.answers = answers.clone();
                            }
                        }
                    }
                }
            }
            return Ok(out);
        };
        let now = now_ms();
        self.sync_expired_inputs(now);
        // A request whose source chat was archived or deleted must not wait
        // forever: cancel it before listing (the ledger keeps the cancelled
        // row for audit; the transcript, when it still exists, is stamped).
        if let Some(ws) = self.workspace()
            && let Ok(chats) = ws.read_chats()
        {
            let by_id: std::collections::HashMap<String, bool> = chats
                .into_iter()
                .map(|chat| (chat.id, chat.archived))
                .collect();
            if let Ok(pending) = ledger.list(None, true, now) {
                for row in pending {
                    let gone = by_id.get(&row.chat_id).is_none_or(|archived| *archived);
                    if gone
                        && ledger
                            .cancel(&row.id, zeron_proto::InputActor::system(), now)
                            .is_ok()
                    {
                        let _ = self.resolve_input_part(&row.chat_id, &row.id, &[]);
                    }
                }
            }
        }
        let scope = match chat_id {
            Some(chat_id) => {
                let mut ids = std::collections::HashSet::new();
                ids.insert(chat_id.to_string());
                if descendants && let Some(ws) = self.workspace() {
                    let rows: Vec<(String, Option<String>)> = ws
                        .read_chats()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|chat| (chat.id, chat.parent_chat_id))
                        .collect();
                    ids.extend(crate::input_ledger::subtree(chat_id, &rows));
                }
                Some(ids)
            }
            None => None,
        };
        ledger
            .list(scope.as_ref(), !include_resolved, now)
            .map_err(|err| EngineError::Other(err.to_string()))
    }

    /// Record an input/approval card directly in a chat's transcript (for a
    /// ledger-only request such as a workflow gate) and resolve it later in
    /// step with the ledger.
    pub fn emit_input_request(
        &self,
        chat_id: &str,
        record: &zeron_proto::InputRequestRecord,
    ) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        handle.doc.append_input_request(
            &record.id,
            record.questions.clone(),
            record.created_at,
            &self.inner.config.device_id,
        )?;
        self.kick_drains();
        Ok(())
    }

    /// Keep a transcript card in step with a ledger resolution made outside
    /// the live run bridge (or after the run died).
    pub fn resolve_input_part(
        &self,
        chat_id: &str,
        request_id: &str,
        answers: &[zeron_proto::UserInputAnswer],
    ) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        Ok(handle.doc.resolve_input(request_id, answers)?)
    }

    /// Resolve workflow cards for a run/stage when the sidebar's
    /// `RecordWorkflowVerdict` (or a merged pull request) settles the same
    /// question: the ledger row and its transcript part close together, so
    /// neither surface shows a stale card.
    pub fn close_workflow_input_requests(
        &self,
        run_id: &str,
        stage: &str,
        verdict: &str,
        actor: zeron_proto::InputActor,
    ) {
        let Some(ledger) = self.input_ledger() else {
            return;
        };
        let now = now_ms();
        let Ok(rows) = ledger.list(None, true, now) else {
            return;
        };
        let status = match verdict {
            "advance" => zeron_proto::InputRequestStatus::Approved,
            "loopBack" => zeron_proto::InputRequestStatus::Denied,
            "escalate" => zeron_proto::InputRequestStatus::Answered,
            _ => zeron_proto::InputRequestStatus::Answered,
        };
        let label = match verdict {
            "advance" => "Yes",
            "loopBack" => "No",
            other => other,
        };
        for row in rows {
            let same_consumer = row
                .metadata
                .consumer
                .as_ref()
                .and_then(|c| c.get("workflowRunId"))
                .and_then(|v| v.as_str())
                == Some(run_id)
                && row
                    .metadata
                    .consumer
                    .as_ref()
                    .and_then(|c| c.get("stage"))
                    .and_then(|v| v.as_str())
                    .is_none_or(|s| s == stage);
            if !same_consumer {
                continue;
            }
            let answers: Vec<zeron_proto::UserInputAnswer> = row
                .questions
                .iter()
                .map(|q| zeron_proto::UserInputAnswer {
                    question_id: q.id.clone(),
                    labels: vec![label.to_string()],
                })
                .collect();
            if ledger
                .close_external(&row.id, status, answers.clone(), actor.clone(), now)
                .is_ok()
            {
                let _ = self.resolve_input_part(&row.chat_id, &row.id, &answers);
            }
        }
    }

    /// Hand a resolved workflow approval card to the RPC service's person
    /// verdict path. The verdict word is `advance`/`loopBack`/`escalate`.
    async fn consume_input_request(
        &self,
        row: &zeron_proto::InputRequestRecord,
    ) -> Result<(), String> {
        let Some(consumer) = row.metadata.consumer.as_ref() else {
            return Ok(());
        };
        let Some(run_id) = consumer.get("workflowRunId").and_then(|v| v.as_str()) else {
            return Ok(());
        };
        let answers = row.answers.clone().unwrap_or_default();
        let labels: Vec<String> = answers
            .iter()
            .flat_map(|a| a.labels.iter())
            .map(|l| l.trim().to_ascii_lowercase())
            .collect();
        let verdict = match row.kind {
            zeron_proto::UserInputKind::WorkflowConfirm
            | zeron_proto::UserInputKind::WorkflowEscalate
            | zeron_proto::UserInputKind::WorkflowForceAdvance => {
                if let Some(explicit) = labels.iter().find_map(|l| match l.as_str() {
                    "advance" | "loopback" | "loop_back" | "escalate" => Some(match l.as_str() {
                        "advance" => "advance",
                        "escalate" => "escalate",
                        _ => "loopBack",
                    }),
                    _ => None,
                }) {
                    explicit.to_string()
                } else if matches!(
                    row.status,
                    zeron_proto::InputRequestStatus::Approved
                ) {
                    "advance".into()
                } else if matches!(
                    row.status,
                    zeron_proto::InputRequestStatus::Denied
                ) {
                    "loopBack".into()
                } else {
                    "escalate".into()
                }
            }
            _ => return Ok(()),
        };
        let picked = labels.join(", ");
        let reason = if picked.is_empty() {
            format!("the person answered the approval card with `{verdict}`")
        } else {
            format!("the person answered the approval card (`{picked}`)")
        };
        let rpc = lock(&self.inner.workflow_rpc)
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        let Some(rpc) = rpc else {
            // No RPC hook yet (bare host): still record the person's verdict
            // in the workflow ledger so the state is durable.
            if let Some(store) = self.workflows() {
                let verdict_word = match verdict.as_str() {
                    "advance" => zeron_proto::Verdict::Advance,
                    "loopBack" => zeron_proto::Verdict::LoopBack,
                    _ => zeron_proto::Verdict::Escalate,
                };
                let thread = None;
                if let Some(run) = store.get(run_id) {
                    let _ = store.record_verdict(
                        &run.id,
                        verdict_word,
                        None,
                        &reason,
                        &[],
                        &[],
                        "person",
                        thread,
                        None,
                        chrono::Utc::now(),
                    );
                }
            }
            return Ok(());
        };
        rpc.resolve_workflow_input(run_id, &verdict, &reason).await
    }

    /// Wire the task ledger (engine assembly): `StartTask` writes to it, and
    /// `ListTasks` reads it back.
    pub fn set_tasks(&self, tasks: crate::tasks::TaskStore) {
        let _ = self.inner.task_ledger.set(tasks);
    }

    /// The task ledger, when this assembly has one.
    pub fn tasks(&self) -> Option<crate::tasks::TaskStore> {
        self.inner.task_ledger.get().cloned()
    }

    /// The bot a collaboration chat's next run speaks as (issue #159, ADR
    /// 0036): the member the ledger says has the turn, while the thread is
    /// open. `None` for every other chat, whose identity is its own row's.
    ///
    /// Identity follows the bot, not the chat. A run in a collaboration takes
    /// its prompt, binding, home folder, attached skills and MCP servers from
    /// this bot; the shared chat's own `botId` stays the host, which is what
    /// the person's thread list shows.
    pub(crate) fn collaboration_speaker(&self, chat_id: &str) -> Option<zeron_proto::Bot> {
        let workspace = self.workspace()?;
        let store = self.inner.collaborations.get()?;
        if store.is_migrated_chat(chat_id) {
            return None;
        }
        let row = store
            .by_chat(chat_id)
            .filter(zeron_proto::Collaboration::is_open)?;
        let bot_id = row.speaker_bot_id?;
        workspace.bot(&bot_id).ok().flatten()
    }

    /// Record whose turn is currently running in a room (issue #917): the turn
    /// queue stamps it before delivery, so the run assembles that bot's
    /// identity and its assistant entries carry `speakerBotId`.
    pub(crate) fn set_room_speaker(&self, chat_id: &str, bot_id: &str) {
        lock(&self.inner.room_speakers).insert(chat_id.to_owned(), bot_id.to_owned());
    }

    /// Drop a room's active speaker when its turn ends, so a later run in the
    /// same room (a person's message, or another bot's turn) never inherits a
    /// stale speaker.
    pub(crate) fn clear_room_speaker(&self, chat_id: &str) {
        lock(&self.inner.room_speakers).remove(chat_id);
    }

    /// Drop a room's active speaker when that bot leaves or is kicked.
    pub(crate) fn clear_room_speaker_if(&self, chat_id: &str, bot_id: &str) {
        let mut speakers = lock(&self.inner.room_speakers);
        if speakers.get(chat_id).is_some_and(|id| id == bot_id) {
            speakers.remove(chat_id);
        }
    }

    /// The bot a room turn currently speaks as, while it is still an active
    /// participant of the room.
    pub(crate) fn room_speaker(&self, chat_id: &str) -> Option<zeron_proto::Bot> {
        let bot_id = lock(&self.inner.room_speakers).get(chat_id)?.clone();
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        if !chat.is_active_participant(&bot_id) {
            return None;
        }
        workspace.bot(&bot_id).ok().flatten()
    }

    /// The bot a run of `chat_id` speaks as when it is not a collaboration
    /// member: a room's active speaker, else the chat's legacy `bot_id`.
    pub(crate) fn run_speaker(&self, chat_id: &str) -> Option<zeron_proto::Bot> {
        if let Some(bot) = self.collaboration_speaker(chat_id) {
            return Some(bot);
        }
        // With several room actors live, the last-delivered speaker is not a
        // safe fallback for a caller that carries no actor identity: choose the
        // oldest live participant deterministically. A run token's actor (the
        // normal path) is resolved before this by `run_speaker_for` / RPC
        // callers reading `zeron_rpc::actor_bot`.
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        if chat.is_explicit_room()
            && let Some(sessions) = self.sessions()
        {
            for bot_id in sessions.active_actor_bots(chat_id) {
                if chat.is_active_participant(&bot_id)
                    && let Ok(Some(bot)) = workspace.bot(&bot_id)
                {
                    return Some(bot);
                }
            }
        }
        self.room_speaker(chat_id)
    }

    /// The bot an actor run of `chat_id` speaks as (issue #917): the explicit
    /// actor when the turn queue names one, else [`Self::run_speaker`]. An
    /// explicit actor must still be an active participant of an explicit room
    /// (or the chat's legacy owner), so a stale queued turn cannot speak for a
    /// bot that left.
    pub(crate) fn run_speaker_for(&self, chat_id: &str, actor: Option<&str>) -> Option<zeron_proto::Bot> {
        let Some(actor) = actor.map(str::trim).filter(|bot| !bot.is_empty()) else {
            return self.run_speaker(chat_id);
        };
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        if chat.is_explicit_room() && !chat.is_active_participant(actor) {
            return None;
        }
        if chat.is_explicit_room() {
            return workspace.bot(actor).ok().flatten();
        }
        self.run_speaker(chat_id).filter(|bot| bot.id == actor)
    }

    /// The speaker id an actor run writes as.
    pub(crate) fn speaker_bot_id_for(&self, chat_id: &str, actor: Option<&str>) -> Option<String> {
        match actor.map(str::trim).filter(|bot| !bot.is_empty()) {
            Some(actor) => {
                let workspace = self.workspace()?;
                let chat = workspace.chat(chat_id).ok().flatten()?;
                if chat.is_explicit_room() {
                    chat.is_active_participant(actor).then(|| actor.to_owned())
                } else if chat.bot_id.as_deref() == Some(actor) {
                    Some(actor.to_owned())
                } else {
                    self.speaker_bot_id(chat_id)
                }
            }
            None => self.speaker_bot_id(chat_id),
        }
    }

    /// The id stamped on a bot utterance written in `chat_id`: the turn's
    /// speaker in a collaboration or room, else the chat's owning `bot_id`.
    pub(crate) fn speaker_bot_id(&self, chat_id: &str) -> Option<String> {
        if let Some(store) = self.inner.collaborations.get()
            && !store.is_migrated_chat(chat_id)
            && let Some(row) = store
                .by_chat(chat_id)
                .filter(zeron_proto::Collaboration::is_open)
            && let Some(speaker) = row.speaker_bot_id
        {
            return Some(speaker);
        }
        if let Some(speaker) = lock(&self.inner.room_speakers).get(chat_id) {
            return Some(speaker.clone());
        }
        self.workspace()
            .and_then(|workspace| workspace.chat(chat_id).ok().flatten())
            .and_then(|chat| chat.bot_id)
    }

    /// The identity a run of `chat_id` actually uses (ADR 0046, issue #239): the
    /// bot itself when the chat names no subbot or names its `worker`, and the
    /// subbot otherwise, as [`crate::subbots::effective_bot`] spells it.
    ///
    /// This is the seam the run machinery reads: the prompt, the home cwd, the
    /// skills/MCP sets and the memory index all follow this identity, so a
    /// subbot's own `BOTS.md`, `MEMORY.md` and `memory/` are what its runs read
    /// and write, while the worker's stay the parent bot's — byte for byte what
    /// an unconfigured bot did before the entity existed.
    ///
    /// A chat that names a subbot it may no longer run (retired, misconfigured)
    /// falls back to the bot rather than failing the whole doc read: the refusal
    /// belongs to the spawn and to the run's start, which raise it by name
    /// ([`Self::subbot_refusal`]).
    pub(crate) fn run_bot(&self, chat_id: &str) -> Option<zeron_proto::Bot> {
        if let Some(identity) = lock(&self.inner.spawn_identities).get(chat_id).cloned() {
            // A mesh thread reads the identity it was born with: the parent's
            // row snapshot, never a replica that may not have caught up.
            return match identity.subbot.as_ref().filter(|subbot| !subbot.is_worker()) {
                Some(subbot) => crate::subbots::effective_bot(Some(subbot), &identity.bot).ok(),
                None => Some(identity.bot),
            };
        }
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        let bot = workspace.bot(chat.bot_id.as_deref()?).ok().flatten()?;
        if chat.subbot_id.is_none() {
            return Some(bot);
        }
        let rows = workspace.read_subbots().ok()?;
        let subbot = crate::subbots::of_chat(&rows, &bot, &chat).ok()?;
        crate::subbots::effective_bot(subbot.as_ref(), &bot).ok()
    }

    /// Remember the identity a spawned child chat runs as (ADR 0084 §3.5):
    /// written when the target accepts (or replays) the spawn, so the queue
    /// and the first turn read the snapshot the intent carried, and every run
    /// of the chat stands in the copy it names.
    pub(crate) fn remember_spawn_identity(
        &self,
        identity: crate::spawn_identity::SpawnIdentity,
    ) {
        lock(&self.inner.spawn_identities).insert(identity.chat_id.clone(), identity);
    }

    /// The identity a mesh thread was born with, when this chat is one.
    pub(crate) fn spawn_identity(
        &self,
        chat_id: &str,
    ) -> Option<crate::spawn_identity::SpawnIdentity> {
        lock(&self.inner.spawn_identities).get(chat_id).cloned()
    }

    /// The thread-scoped home a mesh thread's runs stand in: the bounded copy
    /// taken at spawn, never the bot's home on this device (ADR 0084 §5).
    pub(crate) fn spawn_home(&self, chat_id: &str) -> Option<std::path::PathBuf> {
        self.spawn_identity(chat_id)
            .map(|identity| std::path::PathBuf::from(identity.home))
    }

    /// Why a run of `chat_id` may not start as the subbot it names, when it may
    /// not: retired, no longer answering for its bot, or a model configuration
    /// that names nothing. `None` for every chat that names no subbot, and for
    /// the ones that resolve.
    pub(crate) fn subbot_refusal(&self, chat_id: &str) -> Option<String> {
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        let bot = workspace.bot(chat.bot_id.as_deref()?).ok().flatten()?;
        let rows = workspace.read_subbots().ok()?;
        match crate::subbots::of_chat(&rows, &bot, &chat) {
            // Retired, no longer answering for its bot, ambiguous, or a model
            // configuration with no model in it: each is refused by name.
            Ok(Some(subbot)) => crate::subbots::binding(&subbot, &bot)
                .err()
                .map(|error| error.to_string()),
            Ok(None) => None,
            Err(error) => Some(error.to_string()),
        }
    }

    /// Whose memory a run of `chat_id` reads and writes (ADR 0046, amendment
    /// 2026-12-03): the subbot's policy decides it, not the run's folder.
    ///
    /// `Folder` is the bot id whose home holds `MEMORY.md` — the parent bot's
    /// for a `worker` (or any subbot that inherits), the subbot's own for an
    /// `own` one. `Off` is a subbot that keeps no memory: a read of it is
    /// refused by name rather than answered with its parent's knowledge.
    pub(crate) fn run_memory(&self, chat_id: &str) -> Option<RunMemory> {
        if let Some(identity) = self.spawn_identity(chat_id) {
            // A mesh thread's memory is the copy it was born with: it travels
            // in the bundle, and nothing written there reaches the bot's home.
            if let Some(subbot) = identity.subbot.as_ref().filter(|subbot| !subbot.is_worker())
                && subbot.memory_owner_id(&identity.bot).is_none()
            {
                return Some(RunMemory::Off(subbot.name.trim().to_string()));
            }
            return Some(RunMemory::SpawnCopy(std::path::PathBuf::from(
                identity.home,
            )));
        }
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        let bot = workspace.bot(chat.bot_id.as_deref()?).ok().flatten()?;
        if chat.subbot_id.is_none() {
            return Some(RunMemory::Folder(bot.id.clone()));
        }
        let rows = workspace.read_subbots().ok()?;
        let Some(subbot) = crate::subbots::of_chat(&rows, &bot, &chat).ok().flatten() else {
            // No subbot (including the legacy `worker` alias): the bot itself.
            return Some(RunMemory::Folder(bot.id.clone()));
        };
        Some(match subbot.memory_owner_id(&bot) {
            Some(owner) => RunMemory::Folder(owner.to_string()),
            None => RunMemory::Off(subbot.name.trim().to_string()),
        })
    }

    /// The home a run of `chat_id` stands in, when it runs as a subbot more
    /// specific than its bot's `worker` (ADR 0046): the subbot's own folder,
    /// which is where its identity, memory and work live.
    ///
    /// `None` for every chat that runs as its bot (the worker's folder already
    /// is the bot's home), and for a thread standing in one of the bot's project
    /// checkouts — a checkout is the work's place, and the row says so.
    pub(crate) fn subbot_home_cwd(&self, chat_id: &str) -> Option<String> {
        if let Some(identity) = self.spawn_identity(chat_id) {
            // A mesh thread stands in its copy — the bot's, or the subbot's —
            // wherever the row's cwd (the parent's home) would otherwise say.
            // A thread working in a project keeps the checkout the row names:
            // a checkout is the work's place, and only the identity lives in
            // the copy.
            let in_project = self
                .workspace()
                .and_then(|workspace| workspace.chat(chat_id).ok().flatten())
                .is_some_and(|chat| chat.space_id.is_some());
            return (!in_project).then_some(identity.home);
        }
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        chat.subbot_id.as_ref()?;
        if chat.space_id.is_some() {
            return None;
        }
        let bot = workspace.bot(chat.bot_id.as_deref()?).ok().flatten()?;
        let rows = workspace.read_subbots().ok()?;
        let subbot = crate::subbots::of_chat(&rows, &bot, &chat).ok().flatten()?;
        if subbot.is_worker() {
            return None;
        }
        Some(crate::subbots::home_cwd(&subbot, &bot))
    }

    /// Write one room audit event (issue #917, Unit 3): a `system` row with a
    /// single text part for invitation/join/leave/kick, idempotent by `key`
    /// when one is given. Room membership changes are part of the shared
    /// transcript, so the person and every participant can read who did what.
    pub(crate) fn push_room_audit_event(
        &self,
        chat_id: &str,
        key: Option<&str>,
        text: &str,
    ) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        let id = key
            .map(str::to_owned)
            .unwrap_or_else(|| format!("room-event-{}", crate::new_id()));
        if handle
            .doc()
            .read_entries_shared()
            .is_ok_and(|entries| entries.iter().any(|entry| entry.id == id))
        {
            return Ok(());
        }
        let at = now_ms();
        handle
            .doc()
            .push_message(&SessionMessageEntry {
                answers: None,
                speaker_bot_id: None,
                reply_to: None,
                id: id.clone(),
                role: MessageRole::System,
                parts: vec![MessagePart::Text {
                    id: format!("{id}-text"),
                    text: text.to_string(),
                }],
                created_at: at,
                device_id: self.device_id().to_owned(),
                status: Some(MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
            })
            .map_err(|error| EngineError::Other(format!("room event could not be written: {error}")))?;
        handle.publish_messages();
        Ok(())
    }

    /// An invited room participant becomes a member when its turn settles with
    /// speech in the room (issue #917, Unit 3), unless it left or declined
    /// meanwhile. Reads the transcript for an assistant entry by `bot_id` at or
    /// after the invitation; a silent turn leaves the row `invited`.
    pub(crate) fn settle_room_join_from_speech(
        &self,
        chat_id: &str,
        bot_id: &str,
    ) -> Result<(), EngineError> {
        let Some(workspace) = self.workspace() else {
            return Ok(());
        };
        let Some(mut chat) = workspace.chat(chat_id)? else {
            return Ok(());
        };
        let Some(index) = chat
            .participants
            .iter()
            .position(|p| p.bot_id == bot_id && p.status == zeron_proto::ParticipantStatus::Invited)
        else {
            return Ok(());
        };
        let invited_at = chat.participants[index].invited_at.timestamp_millis();
        let spoke = self
            .open(chat_id)?
            .doc()
            .read_entries()?
            .iter()
            .any(|entry| {
                entry.role == MessageRole::Assistant
                    && entry.speaker_bot_id.as_deref() == Some(bot_id)
                    && entry.created_at >= invited_at
                    && entry.parts.iter().any(|part| {
                        matches!(part, MessagePart::Text { text, .. } if !text.trim().is_empty())
                    })
            });
        if !spoke {
            return Ok(());
        }
        // Flip only this participant in the current row, atomically, so two
        // bots settling together do not overwrite each other's join.
        let Some(name) = workspace.join_chat_participant(chat_id, bot_id, Utc::now())? else {
            return Ok(());
        };
        let text = format!("{name} joined the room");
        let _ = self.push_room_audit_event(chat_id, None, &text);
        Ok(())
    }

    /// The note a turn cut off without leaving a reply of its own leaves in
    /// `chat_id`'s transcript, attributed to the member whose turn it was when
    /// the chat is a collaboration thread (issue #159): an assistant row that
    /// names nobody reads as the shared chat's host, or as an unnamed bot
    /// ("A bot", issue #184), while the ledger still knows whose turn was lost.
    pub fn note_turn_failure(
        &self,
        chat_id: &str,
        key: &str,
        note: &str,
    ) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        let speaker = self.speaker_bot_id(chat_id);
        handle.push_turn_failure_note(key, note, speaker.as_deref())?;
        Ok(())
    }

    /// Whether `chat_id` has a turn running right now: a caller that would
    /// read the chat's last words waits until they are written.
    pub(crate) fn turn_in_flight(&self, chat_id: &str) -> bool {
        self.sessions()
            .is_some_and(|sessions| sessions.turn_in_flight(chat_id))
    }

    /// Hand a closed collaboration's outcome to its host, in the host's *own*
    /// conversation (issue #185). ADR 0036 gives the host four duties —
    /// create, invite, integrate, close — and only the last three had
    /// machinery: the synthesis was written inside the thread, which the
    /// person does not watch, and nothing woke the conversation they *are*
    /// reading. This writes one `[collaboration closed: …]` turn there,
    /// carrying who ended the thread, why, where its record is, and the
    /// thread's last words.
    ///
    /// What "hand it over" means is the host's own declaration (issue #303):
    /// a thread opened `input` is woken to integrate the outcome, and one
    /// opened `passthrough` has its outcome posted here in the host's own
    /// voice instead — the closer's words, attributed — so a pure delegation
    /// closes without a turn spent re-telling it. Either way the ending is
    /// never silent: trouble falls back to the wake.
    ///
    /// Idempotent per row (`hostTold`), so a close, the thread's turn end and
    /// a boot reconcile can all ask and the host is told once. It declines
    /// while the thread's own run is still in flight: the run that closes a
    /// thread says how it ended *after* the closing tool call, so the words to
    /// carry are the finished ones, and the turn's end is what asks again.
    pub(crate) fn tell_host_of_closed_collaboration(&self, collaboration_id: &str) -> bool {
        let Some(store) = self.collaborations() else {
            return false;
        };
        let Some(row) = store.get(collaboration_id) else {
            return false;
        };
        if row.is_open() || row.host_told {
            return false;
        }
        // A migrated collaboration is an ordinary room (issue #917, Unit 3):
        // the ledger row is read-only history and nothing is copied to a host
        // chat.
        if store.is_migrated_chat(&row.chat_id) {
            return false;
        }
        if self.turn_in_flight(&row.chat_id) {
            return false;
        }
        let Some(turns) = self.bot_turns() else {
            return false;
        };
        // A collaboration held in an explicit room already has one shared
        // transcript (issue #917, Unit 2): copying its outcome or closing
        // words into the host's separate chat would duplicate them. The
        // passthrough ending is already the room's last words; an `input`
        // room wakes its host once inside the room itself with a pointer, not
        // a copy.
        let in_room = self
            .workspace()
            .and_then(|workspace| workspace.chat(&row.chat_id).ok().flatten())
            .is_some_and(|chat| chat.is_explicit_room());
        if in_room {
            // The room already holds every member's words and the closer's
            // synthesis. Closing archives it, so no further wake can be
            // delivered there and nothing is copied to the host's separate
            // chat (issue #917, Unit 2). An unarchived room (an ending read
            // before the archive lands) still wakes its host in place once.
            let archived = self
                .workspace()
                .and_then(|workspace| workspace.chat(&row.chat_id).ok().flatten())
                .is_some_and(|chat| chat.archived);
            if !archived && row.outcome_mode == zeron_proto::collaboration::OutcomeMode::Input {
                let body = format!(
                    "The collaboration in this room closed. Its record is the room's \
                     transcript above, not a copy in another chat. Write in the room if the \
                     person needs a short report."
                );
                let _ = turns.enqueue(crate::bot_turns::NewTurn::plain(
                    row.host_bot_id.clone(),
                    row.chat_id.clone(),
                    zeron_proto::TurnLabel::CollaborationClosed {
                        thread: row.title.clone(),
                    },
                    body,
                ));
            }
            store.mark_host_told(&row.id);
            tracing::info!(collaboration = %row.id, chat = %row.chat_id,
                "a room collaboration closed in its own transcript; no outcome was copied");
            return true;
        }
        let reachable = self.workspace().is_some_and(|workspace| {
            workspace
                .chat(&row.host_chat_id)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.device_id == self.device_id() && !chat.archived)
        });
        if !reachable {
            // Nothing here can wake that conversation (it moved, or the person
            // put it away): one report is owed, and one is all this can say.
            tracing::warn!(collaboration = %row.id, chat = %row.host_chat_id,
                "a closed collaboration's host conversation is not here to be told");
            store.mark_host_told(&row.id);
            return false;
        }
        let closing = self.collaboration_closing_words(&row);
        // Issue #303: a `passthrough` thread's outcome *is* the person-facing
        // answer, so it is posted into the host's own conversation as the
        // host's closing words, quoting the thread it came from — and no run
        // follows it. The host would otherwise spend a turn re-telling what the
        // person can read in the thread already. An ending with no outcome (a
        // thread nobody closed, a stopped or failed last turn, no words at
        // all) keeps the wake below: silence is not an acceptable end.
        if let Some(outcome) = crate::collaborations::passthrough_surface(&row, &closing) {
            match self.open(&row.host_chat_id) {
                Ok(handle) => {
                    let message_id = format!("collab-outcome-{}", row.id);
                    match handle.push_engine_message(
                        &message_id,
                        &outcome,
                        Some(&row.host_bot_id),
                    ) {
                        Ok(_) => {
                            store.mark_host_told(&row.id);
                            tracing::info!(collaboration = %row.id, chat = %row.host_chat_id,
                                message = %message_id,
                                "a passthrough collaboration's outcome was posted to its host's conversation");
                            return true;
                        }
                        Err(error) => {
                            tracing::warn!(collaboration = %row.id, chat = %row.host_chat_id, %error,
                                "a passthrough outcome could not be posted; the host is woken instead");
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(collaboration = %row.id, chat = %row.host_chat_id, %error,
                        "a passthrough outcome could not be posted; the host is woken instead");
                }
            }
        }
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: row.host_bot_id.clone(),
            chat_id: row.host_chat_id.clone(),
            label: zeron_proto::TurnLabel::CollaborationClosed {
                thread: row.title.clone(),
            },
            body: crate::collaborations::closed_body(&row, &closing),
            reply_to: None,
            expectation_id: None,
        });
        store.mark_host_told(&row.id);
        tracing::info!(collaboration = %row.id, turn = %turn.id, chat = %row.host_chat_id,
            "a closed collaboration's outcome was handed to its host's conversation");
        true
    }

    /// Every closed thread this conversation hosts still owing it a report is
    /// told now, in one pass: the turn it was waiting for is over (finished,
    /// or stopped by the person).
    fn tell_hosts_of_this_chats_threads(&self, chat_id: &str) {
        let Some(store) = self.collaborations() else {
            return;
        };
        for row in store.closed_untold() {
            if row.host_chat_id == chat_id {
                self.tell_host_of_closed_collaboration(&row.id);
            }
        }
    }

    /// The thread's last words, speaker-named, oldest first: the host's own
    /// closing speech — its synthesis — with at most one turn of context
    /// before it (issue #185). Empty when the transcript cannot be read.
    fn collaboration_closing_words(
        &self,
        row: &zeron_proto::Collaboration,
    ) -> Vec<(String, String)> {
        let Ok(handle) = self.open(&row.chat_id) else {
            return Vec::new();
        };
        let Ok(entries) = handle.doc().read_entries() else {
            return Vec::new();
        };
        let name = |bot_id: &str| {
            row.member(bot_id)
                .map(|member| member.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| bot_id.to_string())
        };
        let speaking: Vec<(String, String)> = entries
            .iter()
            .filter(|entry| entry.role == zeron_doc::MessageRole::Assistant)
            .filter_map(|entry| {
                let text = entry
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        zeron_doc::MessagePart::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let text = text.trim();
                if text.is_empty() {
                    return None;
                }
                let speaker = entry
                    .speaker_bot_id
                    .clone()
                    .unwrap_or_else(|| row.host_bot_id.clone());
                Some((name(&speaker), crate::collaborations::closing_excerpt(text)))
            })
            .collect();
        // The closing run's answer is the synthesis; its own earlier words (the
        // tool call before it) give it the context it just lost.
        let host = name(&row.host_bot_id);
        let hosted: Vec<(String, String)> = speaking
            .iter()
            .filter(|(speaker, _)| *speaker == host)
            .cloned()
            .collect();
        let tail = if hosted.is_empty() { speaking } else { hosted };
        let keep = tail.len().saturating_sub(2);
        tail.into_iter().skip(keep).collect()
    }

    /// The prompt a bot's turn starts with, when this chat belongs to a bot:
    /// identity, its own instructions (its main conversation only), its memory
    /// and how to answer. `None` for every chat a person started, and for one
    /// whose bot is archived (an archived bot steps aside; its conversation
    /// keeps working, without it).
    ///
    /// Applied to the RUN, never to the transcript: the doc keeps what the
    /// person (or the bot) actually said, exactly as a provider's own prompt
    /// assembly stays out of it.
    #[allow(dead_code)]
    pub(crate) fn bot_prompt(&self, chat_id: &str) -> Option<String> {
        self.bot_prompt_for(chat_id, None)
    }

    /// [`Self::bot_prompt`] for one actor run (issue #917): a concurrent room
    /// actor's identity is the bot its turn names, independent of any other
    /// actor's speaker stamp.
    pub(crate) fn bot_prompt_for(&self, chat_id: &str, actor: Option<&str>) -> Option<String> {
        let bots = self.inner.bots.get()?;
        let workspace = self.workspace()?;
        let chat = workspace.chat(chat_id).ok().flatten()?;
        // A collaboration thread is a shared transcript, and its runs speak for
        // the member whose turn it is (issue #159, ADR 0036): identity follows
        // the bot, not the chat. Until a turn is addressed here there is no
        // bot run to prompt (a title run, for one).
        let collaboration = self.inner.collaborations.get().and_then(|store| {
            if store.is_migrated_chat(chat_id) {
                return None;
            }
            store
                .by_chat(chat_id)
                .filter(zeron_proto::Collaboration::is_open)
        });
        let explicit_actor = actor
            .map(str::trim)
            .filter(|bot| !bot.is_empty())
            .and_then(|bot| {
                (chat.is_explicit_room() && chat.is_active_participant(bot))
                    .then(|| workspace.bot(bot).ok().flatten())
                    .flatten()
            });
        let room_speaker = explicit_actor.or_else(|| self.room_speaker(chat_id));
        let in_room = chat.is_room_conversation(
            collaboration.is_some(),
            room_speaker.as_ref().map(|bot| bot.id.as_str()),
        );
        let (bot_id, collaboration) = match (collaboration, room_speaker) {
            (Some(row), _) => (row.speaker_bot_id.clone()?, Some(row)),
            (None, Some(bot)) => (bot.id, None),
            (None, None) => (chat.bot_id.clone()?, None),
        };
        // A thread that runs as a subbot speaks as that subbot (ADR 0046): its
        // own name, instructions and memory, under the capability its parent
        // bot allows. The worker is the bot itself, so a chat that names no
        // subbot reads exactly as it did before the entity existed.
        let bot = match collaboration.is_some() || in_room {
            true => workspace.bot(&bot_id).ok().flatten()?,
            false => self.run_bot(chat_id)?,
        };
        if bot.is_archived() {
            return None;
        }
        // Nobody's own conversation: the collaboration section below is what
        // tells it how to work here, so the main-conversation instructions
        // (create_thread, mail) stay out. Every user-facing chat of the bot is
        // one (issue #180): the person talks to it there, so those runs get
        // the same instructions.
        let main_conversation = collaboration.is_none()
            && !in_room
            && chat.is_bot_user_chat(bot.conversation_chat_id.as_deref());
        // The projects the bot may work in, resolved from their rows: the bot's
        // row holds ids, the prompt prints names and folders. A project whose
        // row is gone costs its line, not the prompt.
        let mut projects: Vec<crate::bots::LinkedProject> = bot
            .projects
            .iter()
            .filter_map(|link| match workspace.space(&link.space_id) {
                Ok(Some(space)) => Some(crate::bots::LinkedProject {
                    name: space.display_name().to_string(),
                    path: space.path.clone(),
                    space_id: space.id.clone(),
                    role: link.role.clone(),
                    // Filled in below for the project this conversation
                    // stands in: only that one has a checkout of its own.
                    checkout: None,
                }),
                Ok(None) => {
                    tracing::warn!(
                        bot = %bot.id,
                        project = %link.space_id,
                        "a linked project's row is gone; its line is missing from the prompt"
                    );
                    None
                }
                Err(_) => None,
            })
            .collect();
        projects.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.space_id.cmp(&b.space_id))
        });
        // Where this conversation stands: its own space, when it has one. The
        // bot's own conversation works in the home, so it passes none. The
        // project's **checkout** is the chat's own cwd when that is not the
        // project's folder — a thread's run works in an isolated worktree
        // (ADR 0060), and the prompt has to say the folder the commands will
        // really start in. A cwd that is not a linked worktree of the space
        // (another folder of the same project, or one the row lost) is left
        // to the project's own path, and the row's cwd is what the run uses.
        let standing_index = if main_conversation {
            None
        } else {
            chat.space_id
                .as_deref()
                .and_then(|id| projects.iter().position(|project| project.space_id == id))
        };
        if let Some(index) = standing_index {
            projects[index].checkout = checkout_of(&chat, &projects[index].path);
        }
        // A thread can stand in a project the bot does not *link* — a child of a
        // conversation that already worked there inherits its project, not a
        // grant (ADR 0012). Its prompt still has to say where it works: without
        // this the workspace paragraph goes missing and the home paragraph
        // claims the home is its working folder, which is exactly the bug a
        // thread standing in a checkout reports (issue #357).
        let unlinked_standing = match (standing_index, main_conversation) {
            (None, false) => chat
                .space_id
                .as_deref()
                .and_then(|id| workspace.space(id).ok().flatten())
                .map(|space| crate::bots::LinkedProject {
                    name: space.display_name().to_string(),
                    path: space.path.clone(),
                    space_id: space.id.clone(),
                    role: None,
                    checkout: checkout_of(&chat, &space.path),
                }),
            _ => None,
        };
        let standing = standing_index
            .and_then(|index| projects.get(index))
            .or(unlinked_standing.as_ref());
        // Whether this run is a subbot's rather than the bot's own: its
        // identity is the subbot, so its instructions are its own file and its
        // threads read them (ADR 0046).
        let as_subbot = bot.id != bot_id;
        // The specialists this bot may run (issue #452): the same listing
        // `ListSubbots {botId}` answers — its `worker` first, then its own and
        // the shared ones — so a bot's own conversation can say which one a
        // piece of work belongs to when it starts a thread. A listing that
        // cannot be read costs the section, never the prompt.
        let subbots: Option<Vec<zeron_proto::Subbot>> = match main_conversation {
            true => workspace
                .read_subbots()
                .ok()
                .map(|rows| crate::subbots::for_bot(&rows, &bot)),
            false => None,
        };
        let spawn_home = self.spawn_home(chat_id);
        let (prompt, problems) = if collaboration.is_some() {
            // A collaboration thread is a room the bot was invited into, not a
            // worker it started (issue #159, ADR 0036): the thread-started
            // boilerplate is replaced by the shared-transcript one.
            bots.prompt_in_collaboration(&bot, &projects)
        } else if in_room {
            // A room conversation turn gets the light profile (issue #917,
            // Unit 5, §4.4): short identity, short memory index, room tools,
            // never the full work-turn prompt.
            bots.prompt_in_room(&bot, &projects)
        } else if as_subbot {
            match (
                workspace.bot(&bot_id).ok().flatten(),
                workspace.subbot(&bot.id).ok().flatten(),
            ) {
                (Some(parent), Some(subbot)) => match spawn_home.as_deref() {
                    Some(home) => bots.prompt_as_subbot_in_home(
                        home, &bot, &subbot, &parent, &projects, standing,
                    ),
                    None => bots.prompt_as_subbot(&bot, &subbot, &parent, &projects, standing),
                },
                // A row that is gone (a peer deleted it mid-run): the bot's own
                // prompt is the honest fallback, never a panicked turn.
                _ => match spawn_home.as_deref() {
                    Some(home) => bots.prompt_with_links_and_subbots_in_home(
                        home,
                        &bot,
                        main_conversation,
                        &projects,
                        standing,
                        subbots.as_deref(),
                    ),
                    None => bots.prompt_with_links(&bot, main_conversation, &projects, standing),
                },
            }
        } else {
            match spawn_home.as_deref() {
                Some(home) => bots.prompt_with_links_and_subbots_in_home(
                    home,
                    &bot,
                    main_conversation,
                    &projects,
                    standing,
                    subbots.as_deref(),
                ),
                None => bots.prompt_with_links_and_subbots(
                    &bot,
                    main_conversation,
                    &projects,
                    standing,
                    subbots.as_deref(),
                ),
            }
        };
        for path in problems {
            // One unreadable home file costs its section, not the bot: the
            // identity and the rest still go out, and this is the only trace
            // of what the model did not see. A readable `MEMORY.md` in the
            // list instead means its prompt copy was shortened to the budget
            // and the prompt carries the rewrite notice.
            if path.is_file() {
                tracing::warn!(
                    bot = %bot.id,
                    path = %path.display(),
                    "bot memory index over budget; the prompt carries a shortened index and rewrite notice"
                );
            } else {
                tracing::warn!(
                    bot = %bot.id,
                    path = %path.display(),
                    "bot home file unreadable; the prompt is missing that section"
                );
            }
        }
        Some(match collaboration {
            Some(row) => format!(
                "{prompt}\n\n{}",
                zeron_proto::collaboration::prompt(&row, &bot_id)
            ),
            None if in_room => format!(
                "{prompt}\n\n{}",
                zeron_proto::room::prompt(&chat, &bot_id)
            ),
            None => prompt,
        })
    }

    pub fn set_project_action_runtime(
        &self,
        project_actions: ProjectActionsStore,
        terminals: Terminals,
    ) {
        let _ = self
            .inner
            .project_action_runtime
            .set((project_actions, terminals));
    }

    /// Wire the uploads store (engine assembly) — `pending://` ref resolution
    /// and the transfer-read jail.
    pub fn set_uploads(&self, uploads: crate::uploads::Uploads) {
        let _ = self.inner.uploads.set(uploads);
        // Sends still held for their attachment bytes pick up where they were.
        // Here because they read those bytes from this store.
        if tokio::runtime::Handle::try_current().is_ok() {
            self.resume_held_sends();
        }
    }

    /// Wire the peer-link cache (engine assembly, edge runtimes only) — the
    /// transport for queued attachment transfers to a remote host.
    pub fn set_links(&self, links: Arc<zeron_rpc::LinkCache>) {
        let _ = self.inner.links.set(links);
    }

    /// Wire the pinned peer dialer (engine assembly): the book that says where
    /// a chat's host answers, and the pin and bearer to dial it with.
    pub fn set_peer_links(&self, links: Arc<crate::peer_links::PeerLinks>) {
        let _ = self.inner.peer_links.set(links);
        lock(&self.inner.peer_edges).clear();
        // `DocHost::new` runs before the engine wires peer links, so an
        // edge-less runtime skipped the wake loop there. Starting it now is
        // what lets its queued wakes go out once the workspace is wired.
        if tokio::runtime::Handle::try_current().is_ok() {
            self.spawn_remote_wake_delivery();
            self.inner.remote_wake_kick.notify_one();
        }
    }

    /// A client to another device through the shared transport resolver
    /// (exact peer, configured cache for its own target, unlearnt peer row as
    /// a last resort).
    async fn remote_client(
        &self,
        target: &str,
    ) -> Result<crate::remote_transport::RemoteClient, crate::remote_transport::RemoteClientError>
    {
        crate::remote_transport::resolve_remote_client(
            target,
            self.inner.links.get().cloned(),
            self.inner.peer_links.get().cloned(),
        )
        .await
    }

    /// The edge a chat's sync dials (ADR 0084 §3, S3). A chat this device
    /// hosts uses its own edge; a chat hosted on a paired peer uses that
    /// peer's pinned direct configuration, because the peer *is* the edge for
    /// its own rooms. An unpaired remote host keeps the configured edge (the
    /// relay path); when neither exists there is nothing to dial.
    ///
    /// The peer entry is cached by device and keyed by its pairing string, so
    /// a book change (a re-pairing or a removal) is seen on the next call and
    /// never leaves a stale bearer in use.
    fn edge_for_chat(&self, chat: &zeron_proto::Chat) -> Option<EdgeConfig> {
        if chat.device_id == self.inner.config.device_id {
            return self.inner.config.edge.clone();
        }
        let Some(peers) = self.inner.peer_links.get() else {
            return self.inner.config.edge.clone();
        };
        let Some(pairing) = peers.book().peer_pairing(&chat.device_id) else {
            lock(&self.inner.peer_edges).remove(&chat.device_id);
            return self.inner.config.edge.clone();
        };
        {
            let cache = lock(&self.inner.peer_edges);
            if let Some((cached, edge)) = cache.get(&chat.device_id)
                && cached == &pairing
            {
                return Some(edge.clone());
            }
        }
        match EdgeConfig::paired_host(&pairing, self.inner.config.device_id.clone()) {
            Ok(edge) => {
                lock(&self.inner.peer_edges)
                    .insert(chat.device_id.clone(), (pairing, edge.clone()));
                Some(edge)
            }
            Err(error) => {
                tracing::warn!(device = %chat.device_id, %error,
                    "peer edge configuration failed; chat sync falls back to the configured edge");
                lock(&self.inner.peer_edges).remove(&chat.device_id);
                self.inner.config.edge.clone()
            }
        }
    }

    /// [`edge_for_chat`](Self::edge_for_chat) for a caller that has the id.
    /// An unknown chat keeps the configured edge: it is a local/legacy open,
    /// not a peer's row yet.
    fn edge_for_chat_id(&self, chat_id: &str) -> Option<EdgeConfig> {
        match self
            .workspace()
            .and_then(|workspace| workspace.chat(chat_id).ok().flatten())
        {
            Some(chat) => self.edge_for_chat(&chat),
            None => self.inner.config.edge.clone(),
        }
    }

    /// Boot recovery has been through every chat it cut off, and each it means
    /// to pick back up is marked: queues it restored can go now, or after those
    /// turns.
    pub fn boot_recovery_finished(&self) {
        self.inner
            .boot_recovery_finished
            .store(true, Ordering::Release);
        self.kick_drains();
    }

    /// A Cloud machine restarts on every wake, which nobody there asked for or
    /// sees, so a message queued before a sleep or a kill was meant to go, and
    /// frozen it would wait for a prompt that may never come. Not ahead of a turn
    /// the kill cut off, though: boot recovery brings that back first, and a row
    /// sent now would read to it as the chat having moved on.
    fn thaw_recovered_queue(&self, handle: &ChatDocHandle, sessions: &SessionsEngine) {
        if !handle.queue_frozen_by_recovery.load(Ordering::Acquire)
            || !zeron_proto::is_cloud_device(&self.inner.config.device_id, "")
            || !self.inner.boot_recovery_finished.load(Ordering::Acquire)
            || sessions.revival_pending(&handle.chat_id)
        {
            return;
        }
        if handle
            .queue_frozen_by_recovery
            .swap(false, Ordering::AcqRel)
        {
            handle.queue_paused.store(false, Ordering::Release);
        }
    }

    /// Re-evaluate every open chat's commands and queue NOW. Called after an
    /// upload commit lands bytes on this device: a Run or queued row deferred
    /// on those bytes (`pending://` refs not yet on disk) becomes executable
    /// the moment its transfer completes — event-driven, not timer luck.
    pub fn kick_drains(&self) {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
    }

    /// Wire the workspace host (engine assembly) — the source of chat-ownership rows.
    pub fn set_workspace(&self, workspace: WorkspaceHost) {
        let chats = workspace.watch_chats();
        if self.inner.workspace.set(workspace).is_ok() {
            self.inner.workspace_wired.notify_one();
            self.spawn_cutover_watcher(chats);
            self.spawn_migration_sweep();
            self.kick_sync();
            self.inner.remote_wake_kick.notify_one();
        }
    }

    /// Host migration sweep: proactively seed this device's own s2 chats
    /// onto chat2, one per tick. The lazy open()-triggered seed could never
    /// fire in real usage — idle chats are never opened, a headless host's
    /// only opens are nudges (which arrive exactly when a run starts), and
    /// viewing a chat used to pin it. Every safety gate stays (s2 room
    /// joined, 2s frontier quiet, no live writer, no pending commands,
    /// frontier seal at the flip) — only the trigger changes: the host owns
    /// migrating its chats. Aborted seeds retry after a gap; a migrated
    /// fleet makes the tick a cheap no-op scan.
    fn spawn_migration_sweep(&self) {
        const TICK: std::time::Duration = std::time::Duration::from_secs(30);
        const RETRY_GAP_MS: i64 = 10 * 60 * 1000;
        // Weak: an edge-less engine may be dropped without shutdown, and
        // peer links are wired after the workspace, so the sweep cannot
        // decide at spawn time that there will never be an edge to seed onto.
        let weak = self.downgrade();
        self.spawn_worker(async move {
            let mut attempted: HashMap<String, i64> = HashMap::new();
            loop {
                tokio::time::sleep(TICK).await;
                let Some(host) = weak.upgrade() else { return };
                if host.inner.config.edge.is_none() && host.inner.peer_links.get().is_none() {
                    continue;
                }
                let Some(ws) = host.workspace() else { continue };
                let chats: Vec<zeron_proto::Chat> = ws.watch_chats().borrow().clone();
                let device = host.inner.config.device_id.clone();
                let now = now_ms();
                let candidate = chats.into_iter().find(|c| {
                    c.device_id == device
                        && c.room_gen.unwrap_or(1) < 2
                        && host.edge_for_chat(c).is_some()
                        && !attempted
                            .get(&c.id)
                            .is_some_and(|t| now - *t <= RETRY_GAP_MS)
                });
                let Some(chat) = candidate else { continue };
                let Some(edge) = host.edge_for_chat(&chat) else { continue };
                attempted.insert(chat.id.clone(), now);
                // A cached (warm) handle never re-enters open()'s build path,
                // so arm the quiet-waiter directly; a cold chat opens, which
                // arms it on the way up.
                let cached = lock(&host.inner.handles).get(&chat.id).cloned();
                match cached {
                    Some(handle) => {
                        if handle.room_gen < 2 && !handle.retired.load(Ordering::Relaxed) {
                            tracing::debug!(chat = %chat.id, "migration sweep: arming seed on warm s2 chat");
                            host.spawn_chat2_seed_when_quiet(edge, &chat.id, &handle);
                        }
                    }
                    None => {
                        tracing::debug!(chat = %chat.id, "migration sweep: opening cold s2 chat to seed");
                        if let Err(err) = host.open(&chat.id) {
                            tracing::warn!(chat = %chat.id, error = %err, "migration sweep open failed");
                        }
                    }
                }
            }
        });
    }

    /// Live cutover convergence: when a registry chat row flips to roomGen 2
    /// while this device holds an s2-mode handle, retire it NOW — a viewer
    /// watching the chat at flip time otherwise stays frozen on the dead s2
    /// room until they happen to reopen (the host writes only to chat2 from
    /// the flip on). Dropping the handle ends the watch streams cleanly; the
    /// UI's transcript/standing watches resubscribe and the fresh open takes
    /// the chat2 adopt path. A handle with a LIVE local writer (a running
    /// turn's doc ref) is left alone — the host never flips mid-run, and a
    /// racing writer must never lose its doc out from under it.
    fn spawn_cutover_watcher(&self, mut chats: watch::Receiver<Vec<zeron_proto::Chat>>) {
        let host = self.clone();
        self.spawn_worker(async move {
            loop {
                if chats.changed().await.is_err() {
                    return; // workspace host gone (shutdown)
                }
                let flipped: Vec<String> = chats
                    .borrow_and_update()
                    .iter()
                    .filter(|c| c.room_gen.unwrap_or(1) >= 2)
                    .map(|c| c.id.clone())
                    .collect();
                if flipped.is_empty() {
                    continue;
                }
                let mut dropped: Vec<String> = Vec::new();
                let mut stuck_live: Vec<(String, Arc<ChatDocHandle>)> = Vec::new();
                {
                    let mut handles = lock(&host.inner.handles);
                    for chat_id in flipped {
                        let Some(handle) = handles.get(&chat_id) else {
                            continue;
                        };
                        if handle.room_gen >= 2 {
                            continue; // already chat2-mode
                        }
                        let live_writer = Arc::strong_count(&handle.doc) > 1;
                        if live_writer {
                            // A run is writing into this s2 doc while the
                            // registry already says chat2 — the born-gen2
                            // race (this open beat its own CreateChat mint,
                            // 2026-08-11: transcript never reached any other
                            // device). No thin lineage exists on disk yet,
                            // so retiring here would suppress the doc's only
                            // persistence and abort the quiet-seed. Leave it
                            // live; seed once the run quiesces — the seed
                            // posts the chat2 checkpoint, persists the thin
                            // lineage, and retires the handle itself.
                            stuck_live.push((chat_id, handle.clone()));
                            continue;
                        }
                        handle.retired.store(true, Ordering::Relaxed);
                        handles.remove(&chat_id);
                        tracing::info!(chat = %chat_id,
                            "s2 handle dropped on chat2 cutover; watchers resubscribe onto the new room");
                        dropped.push(chat_id);
                    }
                }
                for (chat_id, handle) in stuck_live {
                    if host.is_host(&chat_id)
                        && let Some(edge) = host.inner.config.edge.clone()
                    {
                        host.spawn_chat2_seed_when_quiet(edge, &chat_id, &handle);
                    }
                }
                // Watchers resubscribe on their own — but a NUDGE-opened
                // handle has none, and its s2 room never carried the queued
                // command anyway (the sender pushed to chat2). On a born-
                // chat2 chat the nudge beats the registry row by design
                // (direct HTTP vs room sync), so the first open lands here
                // and dying silently strands the first message until the
                // next nudge — every new remote session's first send sat
                // ~30s+ until the user re-sent (user report). If we host
                // the chat, reopen NOW: the fresh open dials the chat2
                // room and the change-driven drain executes the command.
                for chat_id in dropped {
                    if !host.is_host(&chat_id) {
                        continue;
                    }
                    match host.open(&chat_id) {
                        Ok(_) => tracing::info!(chat = %chat_id,
                            "reopened as chat2 after cutover drop (host, pending work possible)"),
                        Err(err) => tracing::warn!(chat = %chat_id, error = %err,
                            "chat2 reopen after cutover drop failed"),
                    }
                }
            }
        });
    }

    /// The workspace host, once wired (tests may assemble a DocHost without one).
    pub fn workspace(&self) -> Option<&WorkspaceHost> {
        self.inner.workspace.get()
    }

    /// Stamp a local chat row from its document's entries when the row lost or
    /// never got `lastMessageAt`. Returns true when the row was written.
    fn stamp_activity_from_entries(
        workspace: &WorkspaceHost,
        chat_id: &str,
        entries: &[SessionMessageEntry],
    ) -> bool {
        let Some(latest) = entries.iter().max_by_key(|entry| entry.created_at) else {
            return false;
        };
        let Some(at) = chrono::DateTime::from_timestamp_millis(latest.created_at) else {
            return false;
        };
        let preview = entries.iter().rev().find_map(|entry| {
            if entry.role == MessageRole::System {
                return None;
            }
            let text = entry
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            (!text.trim().is_empty()
                && zeron_proto::delegation::wake_notice(&text).is_none())
                .then_some(text)
        });
        match workspace.backfill_chat_message(chat_id, preview.as_deref(), at) {
            Ok(written) => written,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "chat activity backfill failed");
                false
            }
        }
    }

    /// Reconcile locally hosted chat rows whose document has entries while the
    /// registry row's `lastMessageAt` is missing (issue #879). Called at boot.
    pub fn reconcile_missing_chat_activity(&self, workspace: &WorkspaceHost) -> usize {
        let chats = match workspace.read_chats() {
            Ok(chats) => chats,
            Err(err) => {
                tracing::warn!(error = %err, "chat activity reconcile: chat rows could not be read");
                return 0;
            }
        };
        let mut backfilled = 0;
        for chat in chats {
            if chat.device_id != self.inner.config.device_id
                || chat.last_message_at.is_some()
            {
                continue;
            }
            let bytes = match self.inner.store.load_snapshot(&chat.id) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue,
                Err(err) => {
                    tracing::warn!(chat = %chat.id, error = %err,
                        "chat activity reconcile: snapshot load failed");
                    continue;
                }
            };
            let raw = loro::LoroDoc::new();
            if let Err(err) = raw.import(&bytes) {
                tracing::warn!(chat = %chat.id, error = %err,
                    "chat activity reconcile: snapshot import failed");
                continue;
            }
            let doc = SessionDoc::from_doc(raw);
            let entries = match doc.read_entries() {
                Ok(entries) => entries,
                Err(err) => {
                    tracing::warn!(chat = %chat.id, error = %err,
                        "chat activity reconcile: entries read failed");
                    continue;
                }
            };
            if Self::stamp_activity_from_entries(workspace, &chat.id, &entries) {
                backfilled += 1;
            }
        }
        backfilled
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    /// Open (or return) the chat's doc handle: load the local snapshot (or init fresh),
    /// start the change-driven task, and request budgeted sync when configured.
    pub fn open(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        let handle = self.open_local(chat_id)?;
        Self::note_reopen(&handle);
        self.activate_sync(&handle);
        Ok(handle)
    }

    /// Explicit viewport navigation; automatic watch retries and MCP reads use
    /// `open` instead. The sequence also orders focuses in the same millisecond.
    pub fn focus_chat(&self, chat_id: &str) -> Result<(), EngineError> {
        let handle = self.open_local(chat_id)?;
        let focus = self.inner.focus_clock.fetch_add(1, Ordering::AcqRel) + 1;
        handle.last_focus.fetch_max(focus, Ordering::AcqRel);
        Self::note_reopen(&handle);
        self.activate_sync(&handle);
        Ok(())
    }

    /// Someone opened this chat. If its client is already running, the
    /// dispatcher has it show it's current ([`ReopenRefresh`]); a client
    /// still to be admitted joins afresh anyway.
    fn note_reopen(handle: &ChatDocHandle) {
        lock(&handle.reopen).opened = now_ms();
    }

    /// Serve [`ReopenRefresh`] for the running client of a chat another device
    /// hosts: ask the room for its rows and queue again, and on a relayed chat
    /// ask the host for what this copy lacks;
    /// redial a client that hasn't caught up by the deadline. At most one ask
    /// per [`REOPEN_REFRESH_SPACING_MS`]. True while an ask is under way.
    fn serve_reopen(&self, handle: &ChatDocHandle) -> bool {
        let (opened, pending) = {
            let reopen = lock(&handle.reopen);
            (reopen.opened, reopen.pending.is_some())
        };
        if opened == 0 && !pending {
            return false;
        }
        // A chat this device hosts is written here: its doc is the copy
        // others catch up with, and its own opens (every drain and run)
        // must not each poke the room. Read before the client's lock: the
        // registry has locks of its own.
        if !pending && self.is_host(&handle.chat_id) {
            lock(&handle.reopen).opened = 0;
            return false;
        }
        let relay = lock(&handle.relay).clone();
        let client = lock(&handle.chat2);
        let mut reopen = lock(&handle.reopen);
        let opened = std::mem::take(&mut reopen.opened);
        let Some(client) = client.as_ref() else {
            // Still dialing: its join is the catch-up.
            reopen.pending = None;
            return false;
        };
        let now = now_ms();
        if opened != 0
            && reopen.pending.is_none()
            && now - reopen.asked_at >= REOPEN_REFRESH_SPACING_MS
        {
            reopen.asked_at = now;
            let catch_up = client.request_catch_up();
            // Rows don't carry a relayed chat: its host does, if it's there.
            let host = relay
                .as_ref()
                .filter(|_| client.relay_room())
                .map(|state| state.relay.ask_host());
            reopen.pending = Some(PendingRefresh {
                catch_up,
                host,
                since: now,
            });
            tracing::info!(chat = %handle.chat_id, asks_host = host.is_some(),
                "chat2 reopened while connected; asking the room for anything missed");
        }
        let Some(pending) = reopen.pending else {
            return false;
        };
        let caught_up = client.catch_up_completed(pending.catch_up);
        let answered = pending.host.is_none_or(|ticket| {
            relay
                .as_ref()
                .is_some_and(|state| state.relay.host_answered(ticket))
        });
        let elapsed_ms = now - pending.since;
        if caught_up && answered {
            reopen.pending = None;
            tracing::info!(chat = %handle.chat_id, elapsed_ms, host_asked = pending.host.is_some(),
                "chat2 reopen: caught up");
            return false;
        }
        if elapsed_ms < REOPEN_REFRESH_DEADLINE_MS {
            return true;
        }
        reopen.pending = None;
        if caught_up {
            // The room was asked to wake it; its join brings the rest.
            tracing::info!(chat = %handle.chat_id, elapsed_ms,
                "chat2 reopen: rows caught up; the host hasn't answered yet");
        } else {
            tracing::info!(chat = %handle.chat_id, elapsed_ms,
                "chat2 reopen: catch-up didn't finish; redialing");
            client.redial();
        }
        false
    }

    /// Materialize one authoritative local document without acquiring a network
    /// connection. Durable publication is installed before exposing any writer.
    pub fn open_local(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        // A chat with no id has no room to sync with: it dialed one forever.
        if chat_id.is_empty() {
            return Err(EngineError::Other("a chat needs an id".into()));
        }
        // The registry names the sync room generation (docs/chat2-sync.md
        // M2): absent row / absent field = legacy s2. Read it BEFORE the
        // cached-handle check — a cached s2-mode handle for a chat another
        // device has since cut over to chat2 would otherwise serve its frozen
        // fat lineage forever (the host writes only to the chat2 room now;
        // this device's s2 room has gone permanently silent).
        let chat_row = self
            .workspace()
            .and_then(|w| w.chat(chat_id).ok().flatten());
        // A row that EXISTS without `roomGen` is a pre-cutover legacy chat
        // (gen 1). A MISSING row is a chat being born right now: its
        // CreateChat mint (which stamps roomGen 2) is racing this open —
        // the composer attaches the transcript watch before its own mutate
        // lands, and a nudge beats registry sync by design. Defaulting the
        // absent row to 1 minted brand-new s2 rooms post-cutover: the host
        // ran the whole session against a room no other device reads (they
        // follow the row's gen 2 to an empty chat2 room), the run's live doc
        // ref blocked every heal, and the transcript never synced anywhere
        // (2026-08-11).
        let registry_gen = match chat_row.as_ref() {
            Some(row) => row.room_gen.unwrap_or(1),
            None => 2,
        };
        {
            let mut handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                let stale = registry_gen >= 2 && handle.room_gen < 2;
                if (stale || handle.retired.load(Ordering::Relaxed)) && !self.pinned(handle) {
                    // A seed flipped this chat under a cached fat handle
                    // (review B1): drop it so this open converges onto the
                    // thin lineage + chat2 room. Retire only at the drop:
                    // marking a PINNED stale handle retired while it kept
                    // serving suppressed the only persistence a stuck-live
                    // doc had and aborted its quiet-seed (born-gen2 race,
                    // 2026-08-11) — the cutover watcher and the seed itself
                    // own converging pinned handles.
                    handle.retired.store(true, Ordering::Relaxed);
                    handles.remove(chat_id);
                } else {
                    handle.touch();
                    return Ok(handle.clone());
                }
            }
        }
        let opening = lock(&self.inner.opening);
        if let Some(handle) = lock(&self.inner.handles).get(chat_id) {
            handle.touch();
            return Ok(handle.clone());
        }
        // B2/M5 guard: the LOCAL epoch is the second cutover signal. A crash
        // between the thin save and the registry flip (or a not-yet-synced
        // registry) must NOT route an epoch-2 doc back onto s2 — the s2
        // room's fat doc would merge into the unrelated thin lineage and
        // duplicate every message. Local epoch >= 2 forces the chat2 branch
        // and best-effort completes the flip.
        self.inner.document_loads.fetch_add(1, Ordering::Relaxed);
        let stored = self.inner.store.load_snapshot_with_cursor(chat_id)?;
        let stored_epoch = stored.as_ref().map(|(_, _, e)| *e).unwrap_or(0);
        let room_gen = if stored_epoch >= crate::chat2_host::CHAT2_DOC_EPOCH {
            if registry_gen < 2
                && let Some(ws) = self.workspace()
            {
                let _ = ws.set_chat_room_gen(chat_id, 2);
                tracing::info!(chat = %chat_id,
                    "completed interrupted chat2 flip (local epoch 2, registry said s2)");
            }
            2
        } else {
            registry_gen
        };
        let deferred_adoption = room_gen >= 2
            && stored_epoch < crate::chat2_host::CHAT2_DOC_EPOCH
            && self.edge_for_chat_id(chat_id).is_none()
            && stored.is_some();
        let mut snapshot_len = 0usize;
        let mut chat2_cursor = 0u64;
        let mut requeue_commands: Vec<SessionCommandEntry> = Vec::new();
        let doc = if room_gen >= 2 {
            match stored {
                Some((bytes, cursor, epoch)) if epoch >= crate::chat2_host::CHAT2_DOC_EPOCH => {
                    snapshot_len = bytes.len();
                    chat2_cursor = cursor;
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                Some((bytes, _cursor, epoch)) if self.edge_for_chat_id(chat_id).is_none() => {
                    // Offline/edge-less: adopting would blank a readable
                    // transcript with no way to catch up (review B4). Keep
                    // the old doc read-only-ish; the adopt runs on the next
                    // online open.
                    tracing::info!(chat = %chat_id, old_epoch = epoch,
                        "chat2 adopt deferred (no edge configured)");
                    snapshot_len = bytes.len();
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                Some((bytes, _cursor, epoch)) => {
                    // M3 discard-and-adopt: this device's doc predates the
                    // chat2 lineage. Keep the old snapshot under a suffixed
                    // id for rollback, carry over OUR OWN unresolved
                    // commands, and start fresh — the chat2 catch-up
                    // (checkpoint + rows) repopulates the transcript. This
                    // is the self-repair path: no user action, ever.
                    tracing::info!(chat = %chat_id, old_epoch = epoch,
                        "chat2 adopt: discarding pre-chat2 local doc (rollback copy kept)");
                    let rollback_id = format!("{chat_id}.pre-chat2");
                    // A re-adopt after a mid-catch-up crash reruns this path
                    // with a near-empty doc under `chat_id` — the FIRST
                    // rollback copy is the real transcript; never overwrite
                    // it (review B5).
                    if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None)) {
                        let _ = self.inner.store.save_snapshot(&rollback_id, &bytes);
                    }
                    if let Ok(raw) = {
                        let old = loro::LoroDoc::new();
                        old.import(&bytes).map(|_| old)
                    } {
                        let old_doc = SessionDoc::from_doc(raw);
                        if let Ok(commands) = old_doc.read_commands() {
                            requeue_commands = commands
                                .into_iter()
                                .filter(|c| {
                                    c.status == SessionCommandStatus::Pending
                                        && c.issued_by == self.inner.config.device_id
                                })
                                .collect();
                        }
                    }
                    SessionDoc::init(chat_id)?
                }
                None => {
                    // Born on chat2 (or a cold reader's first open): stamp
                    // the epoch-2 lineage NOW. Plain snapshot saves preserve
                    // an existing row's epoch but default a NEW row to 0 —
                    // without this stamp, the next open reads "pre-chat2
                    // doc" and the M3 adopt DISCARDS everything written
                    // since (caught by the restart_resume suite: first-turn
                    // transcripts vanished on reopen).
                    let doc = SessionDoc::init(chat_id)?;
                    if let Ok(snapshot) = doc.export_snapshot() {
                        let _ = self.inner.store.save_snapshot_with_cursor(
                            chat_id,
                            &snapshot,
                            0,
                            crate::chat2_host::CHAT2_DOC_EPOCH,
                        );
                    }
                    doc
                }
            }
        } else {
            match stored {
                Some((bytes, _, _)) => {
                    snapshot_len = bytes.len();
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                None => SessionDoc::init(chat_id)?,
            }
        };
        // Parked rows replayed in full: retire them after a save covers them.
        let mut parked_retirement: Option<(String, i64)> = None;
        // Recover committed outgoing operations even when the snapshot debounce
        // did not run before a crash. Imported updates do not echo as local writes.
        if room_gen >= 2 {
            for (_, bytes) in self.inner.store.pending_chat_updates(chat_id)? {
                doc.import(&bytes)
                    .map_err(|e| EngineError::Other(e.to_string()))?;
            }
            // The same for what a crash left unsaved of what came by relay. A row
            // this build can't read is skipped, as a stored row would be.
            let (received, _) = self.inner.store.pending_chat_inbox(chat_id)?;
            for bytes in received {
                if let Err(err) = doc.import(&bytes) {
                    tracing::warn!(chat = %chat_id, error = %err, "chat relay: couldn't replay a kept update");
                }
            }
            // Updates that came ahead of their history. Once all of them are in, none
            // is needed again; until then all stay.
            let parked_key = crate::chat2_host::parked_inbox(chat_id);
            let (parked, newest) = self.inner.store.pending_chat_inbox(&parked_key)?;
            if !parked.is_empty() {
                let mut waiting = false;
                for bytes in &parked {
                    match doc.import(bytes) {
                        Ok(status) => waiting |= status.pending.is_some(),
                        Err(err) => {
                            tracing::warn!(chat = %chat_id, error = %err, "chat relay: couldn't replay a parked update")
                        }
                    }
                }
                // Retired only once a save holds them (below): until then
                // these ops are in memory only, and the rows their one copy.
                if !waiting {
                    parked_retirement = Some((parked_key, newest));
                }
            }
        }
        let doc = Arc::new(doc);
        if let Some(workspace) = self.workspace()
            && let Ok(Some(row)) = workspace.chat(chat_id)
            && row.device_id == self.inner.config.device_id
            && row.last_message_at.is_none()
            && let Ok(entries) = doc.read_entries()
            && Self::stamp_activity_from_entries(workspace, chat_id, &entries)
        {
            if workspace.writes_are_local_only() {
                tracing::info!(
                    chat = %chat_id,
                    "backfilled missing lastMessageAt from chat document (local-only, authoritative)"
                );
            } else {
                tracing::info!(
                    chat = %chat_id,
                    "queued missing lastMessageAt backfill from chat document (not yet authoritative)"
                );
            }
        }
        let persistence = (room_gen >= 2 && !deferred_adoption).then(|| {
            crate::chat_persistence::ChatPersistence::new(
                &doc,
                self.inner.store.clone(),
                chat_id.to_string(),
                chat2_cursor,
            )
        });
        if let Some((parked_key, newest)) = parked_retirement {
            // Imports at open precede the change subscription, so nothing
            // marks the doc dirty: save now, and let the rows go only if that
            // save landed (else they replay again at the next open).
            match &persistence {
                Some(persistence) => {
                    persistence.dirty(true);
                    persistence.flush_sync();
                    if persistence.is_clean() {
                        self.inner.store.retire_chat_inbox(&parked_key, newest)?;
                    }
                }
                None => {
                    tracing::info!(chat = %chat_id, "parked updates replayed; kept until a chat2 save holds them")
                }
            }
        }
        let changed_persistence = persistence.clone();

        let (changed_tx, changed_rx) = watch::channel(0u64);
        let (messages_tx, _) = watch::channel(TranscriptSnapshot::default());
        let transcript_history = Arc::new(Mutex::new(
            crate::transcript_history::TranscriptHistory::default(),
        ));
        let history = transcript_history.clone();
        let watched = messages_tx.clone();
        let weak_doc = Arc::downgrade(&doc);
        let sub = doc.doc().subscribe_root(Arc::new(move |diff| {
            // This callback runs before the change worker can publish. The
            // import origin belongs to the event, so concurrent local commits
            // cannot inherit a remote replay's presentation classification.
            if watched.receiver_count() > 0 {
                if let Some(doc) = weak_doc.upgrade() {
                    lock(&history).observe(doc.doc(), &diff);
                }
            } else {
                *lock(&history) = Default::default();
            }
            if let Some(persistence) = &changed_persistence {
                persistence.dirty(false);
            }
            changed_tx.send_modify(|v| *v = v.wrapping_add(1));
        }));
        // The mirror starts dirty and empty; watch_messages materializes it
        // once on attach instead of maintaining an unwatched transcript.
        let initial_queue = doc.read_queue().unwrap_or_default();
        // A queue already present when a handle is materialized came from a
        // persisted snapshot (or a synced checkpoint), not from a prompt the
        // user submitted to this live engine. Keep that recovered work frozen
        // until an explicit prompt / Send now / Steer action thaws it. Rows
        // appended after the handle exists retain the normal automatic drain.
        // A Cloud machine thaws it itself (`thaw_recovered_queue`).
        let recovered_queue_pending = !initial_queue.is_empty();
        let (queue_tx, _) = watch::channel(initial_queue);

        // Reads keep the transcript's entries only while someone watches it
        // (`watch_messages`); until then each read reads it whole, as ever.
        doc.set_keep_read_cache(false);
        let handle = Arc::new(ChatDocHandle {
            chat_id: chat_id.to_string(),
            device_id: self.inner.config.device_id.clone(),
            workspace: self.workspace().cloned(),
            doc: doc.clone(),
            sync_kick: self.inner.sync_kick.clone(),
            unwatch_waiter: Arc::new(AtomicBool::new(false)),
            unwatch_cancel: CancellationToken::new(),
            runtime: tokio::runtime::Handle::try_current().ok(),
            messages_tx,
            transcript_import: Mutex::default(),
            transcript_history,
            queue_tx,
            changes: changed_rx.clone(),
            drain_lock: tokio::sync::Mutex::new(()),
            command_drain_lock: tokio::sync::Mutex::new(()),
            steered_rows: Mutex::new(Vec::new()),
            held_sends: Mutex::new(HashMap::new()),
            stopped_by: Mutex::new(None),
            queue_paused: AtomicBool::new(recovered_queue_pending),
            queue_frozen_by_recovery: AtomicBool::new(recovered_queue_pending),
            mirror_dirty: AtomicBool::new(true),
            last_access: AtomicI64::new(now_ms()),
            last_focus: AtomicU64::new(0),
            sync_focus_served: AtomicU64::new(0),
            snapshot_bytes: AtomicUsize::new(snapshot_len),
            room_gen,
            retired: AtomicBool::new(false),
            checkpointing: Arc::new(AtomicBool::new(false)),
            chat2: Mutex::new(None),
            sync_started: AtomicBool::new(false),
            sync_requested: AtomicBool::new(false),
            sync_background: AtomicBool::new(false),
            sync_last_started: AtomicI64::new(0),
            sync_wait_since: AtomicI64::new(0),
            sync_service_until: AtomicI64::new(0),
            sync_wake_version: AtomicI64::new(0),
            sync_wake_ticket: AtomicU64::new(0),
            wake_durable_mark: AtomicU64::new(0),
            sync_cancel: Mutex::new(CancellationToken::new()),
            writers: Arc::new(AtomicUsize::new(0)),
            persistence,
            chat2_pending_local: Mutex::new(Vec::new()),
            publication_failed: AtomicBool::new(false),
            chat2_local_sub: Mutex::new(None),
            relay: Mutex::new(None),
            reopen: Mutex::new(ReopenRefresh::default()),
            sync_caught_up_logged: AtomicBool::new(false),
            _sub: sub,
        });
        // Snapshot recovery may restore several independently edited rows.
        // Each row needs its own checked expiry wake; otherwise a non-head
        // edit could remain displayed as live indefinitely.
        self.arm_existing_queue_edit_expiries(&handle);

        // Edge room join — offline-tolerant AND supervised. `ChatClient` only
        // self-reconnects AFTER a first successful join; a one-shot attempt
        // here (the pre-LRU design) left the doc silently local-only until
        // app restart whenever the dial hit a transient gap — a post-wake
        // network, `Auth::token()` momentarily `None` around a refresh, an
        // edge deploy. The LRU made that dice-roll constant (every reopen),
        // and a watched doc is pinned against eviction, so nothing ever
        // retried: the exact "transcript frozen until restart" report.
        // Retry on the workspace host's capped, jittered backoff; a system
        // wake redials immediately; eviction/purge ends the loop via `weak`.
        if self.edge_for_chat_id(chat_id).is_some() {
            if room_gen >= 2 {
                // Subscription BEFORE the dial (review B3): every local
                // commit lands in the client when connected, else in the
                // pending buffer the join drains — nothing composed during
                // (or before) the dial is lost to the room.
                // A one-time full replay heals history stranded by older clients.
                // Its durable marker is independent of the download cursor.
                if !self.inner.store.chat_outbox_initialized(chat_id)? {
                    let updates = crate::chat2_host::publication_updates(doc.doc())
                        .map_err(EngineError::Other)?;
                    self.inner.store.initialize_chat_outbox(chat_id, &updates)?;
                }
                let weak_push = Arc::downgrade(&handle);
                let publication_store = self.inner.store.clone();
                let publication_chat = chat_id.to_string();
                let publication_kick = self.inner.sync_kick.clone();
                // Concurrent commits can run their hooks out of order; this
                // device's ops still go out in commit order (OwnOpsOrder).
                let own_order = Mutex::new(crate::chat2_host::OwnOpsOrder::new(doc.doc()));
                let sub = doc
                    .doc()
                    .subscribe_local_update(Box::new(move |bytes: &Vec<u8>| {
                        if let Some(handle) = weak_push.upgrade() {
                            // The buffer push happens WHILE HOLDING the client
                            // lock (verify pass: releasing it between the None
                            // check and the push let the join's store+drain
                            // slip between, orphaning the update forever).
                            let client_guard = lock(&handle.chat2);
                            let relay_state = lock(&handle.relay).clone();
                            for bytes in lock(&own_order).order(handle.doc.doc(), bytes) {
                                let batch_id = uuid::Uuid::new_v4().to_string();
                                if let Err(err) = publication_store.enqueue_chat_update(&publication_chat, &batch_id, &bytes) {
                                    handle.publication_failed.store(true, Ordering::Release);
                                    lock(&handle.chat2_pending_local).push((batch_id.clone(), bytes.clone()));
                                    // The dispatcher retries the durable write.
                                    publication_kick.notify_one();
                                    tracing::error!(chat = %publication_chat, %err, "chat2: durable outbox write failed");
                                }
                                if relay_state.as_ref().is_some_and(|state| state.publish_local(&batch_id, &bytes)) {
                                    continue;
                                }
                                if let Some(client) = &*client_guard {
                                    client.enqueue_batch(batch_id, bytes);
                                }
                            }
                        }
                        true
                    }));
                *lock(&handle.chat2_local_sub) = Some(sub);
                // Re-queue survives the adopt: our own pending commands
                // become fresh entries in the new lineage (the
                // processed_commands ledger still guards double execution).
                // Committed AFTER the local-update subscription above — a
                // commit before it never enters the pending buffer or the
                // client, so the requeued command would sit in the local doc
                // and never reach the room (the host would never see it).
                for command in &requeue_commands {
                    let _ = doc.queue_command(command);
                }
            }
        }
        // Publish only after the durable subscription and bootstrap are installed.
        lock(&self.inner.handles).insert(chat_id.to_string(), handle.clone());
        drop(opening);
        self.kick_sync();
        self.spawn_worker(chat_task(self.clone(), Arc::downgrade(&handle), changed_rx));
        self.evict_over_budget();
        Ok(handle)
    }

    /// Connection lifetime is independent of the document and its outbox.
    /// Concurrent callers activate at most one supervisor for this handle.
    /// Called on the device control link. Acceptance never cold-opens a chat.
    pub fn enqueue_wakeup(&self, chat_id: &str) -> Result<(), EngineError> {
        self.inner
            .store
            .schedule_sync_job(chat_id, if chat_id == "*" { "reconcile" } else { "wake" })?;
        Ok(())
    }

    pub fn activate_sync(&self, handle: &Arc<ChatDocHandle>) {
        handle.sync_background.store(false, Ordering::Release);
        if !handle.sync_started.load(Ordering::Acquire) {
            let _ = handle.sync_wait_since.compare_exchange(
                0,
                now_ms(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        if self.edge_for_chat_id(&handle.chat_id).is_some()
            && !self.inner.edge_disconnected.load(Ordering::Acquire)
        {
            handle.sync_requested.store(true, Ordering::Release);
            self.kick_sync();
        }
    }

    /// Run the sync dispatcher's next pass (at most one per
    /// [`SYNC_PASS_SPACING`]). Call after changing anything it reads that
    /// the store's own change signals don't cover.
    pub(crate) fn kick_sync(&self) {
        self.inner.sync_kick.notify_one();
    }

    /// Resolve an actual operation before reserving a client slot. Generation
    /// comes from the opened handle, including the local epoch override; an
    /// absent registry row is still the legitimate born-chat2 race.
    fn prepare_sync_admission(
        &self,
        handle: &ChatDocHandle,
        wake_version: Option<i64>,
    ) -> Result<Option<SyncAdmission>, EngineError> {
        if handle.room_gen >= 2 {
            return Ok(Some(SyncAdmission::Join));
        }
        let row = match self.workspace() {
            Some(workspace) => workspace.chat(&handle.chat_id)?,
            None => None,
        };
        match row {
            None => Ok(Some(SyncAdmission::Seed)),
            Some(row) if row.device_id == self.inner.config.device_id => {
                Ok(Some(SyncAdmission::Seed))
            }
            Some(row) if row.room_gen.unwrap_or(1) < 2 => {
                // Only retire the receipt examined before this decision. A
                // newer wake must survive, and outgoing updates are untouched.
                if let Some(version) = wake_version {
                    self.inner
                        .store
                        .complete_sync_job(&handle.chat_id, "wake", version)?;
                }
                handle.sync_requested.store(false, Ordering::Release);
                Ok(None)
            }
            // Registry cutover overtook a pinned legacy handle. Let the
            // cutover watcher replace it; do not lose its pending work.
            Some(_) => Ok(None),
        }
    }

    /// Cold candidates stay metadata-only until a connection can be admitted.
    /// Local epoch wins over an older registry row, exactly as in `open_local`.
    fn prepare_stored_sync_admission(
        &self,
        chat_id: &str,
        wake_version: Option<i64>,
    ) -> Result<Option<SyncAdmission>, EngineError> {
        if self.inner.store.snapshot_epoch(chat_id)? >= crate::chat2_host::CHAT2_DOC_EPOCH {
            return Ok(Some(SyncAdmission::Join));
        }
        let row = match self.workspace() {
            Some(ws) => ws.chat(chat_id)?,
            None => None,
        };
        match row {
            None => Ok(Some(SyncAdmission::Join)),
            Some(row) if row.room_gen.unwrap_or(1) >= 2 => Ok(Some(SyncAdmission::Join)),
            Some(row) if row.device_id == self.inner.config.device_id => {
                Ok(Some(SyncAdmission::Seed))
            }
            Some(_) => {
                if let Some(version) = wake_version {
                    self.inner
                        .store
                        .complete_sync_job(chat_id, "wake", version)?;
                }
                Ok(None)
            }
        }
    }

    /// One dispatcher per host; waiting chats are flags on existing handles,
    /// never a spawned task per connection request. Oldest service wins within
    /// each class, with one background admission every four selections.
    ///
    /// It runs a pass only when something it serves changed: a durable sync
    /// job or outbox row (the store's change signals), a sync request,
    /// failed publication or new handle ([`Self::kick_sync`]), a chat's last
    /// viewer or writer leaving, a socket waiter anywhere in the process, a
    /// teardown ending, the registry's chats or its first sync. A pass that
    /// leaves work in flight (a connection catching up, owing a wake
    /// receipt or counting down its idle grace, a client closing, a chat
    /// waiting for a slot, reconciliation or a disk page still to go, a
    /// failed write to retry, a pinned warm set over budget) arms one
    /// [`SYNC_PASS_SPACING`] timer, since those advance with time and
    /// client state rather than events. With none of that, nothing wakes it: an idle engine runs no
    /// pass at all. Passes stay at least [`SYNC_PASS_SPACING`] apart, which
    /// bounds admissions to [`SYNC_ADMISSION_BATCH`] per spacing however
    /// fast events arrive.
    fn spawn_sync_scheduler(&self) {
        let weak = Arc::downgrade(&self.inner);
        let kick = self.inner.sync_kick.clone();
        let mut jobs = self.inner.store.watch_sync_jobs();
        let mut outbox = self.inner.store.watch_outbox();
        let mut socket_contention = zeron_sync::budget::shared().watch_socket_contention();
        self.spawn_worker(async move {
            use futures::{StreamExt, stream::FuturesUnordered};
            // Followed once the workspace is wired: ownership and cutover
            // decide admission, and reconciliation waits for the first sync.
            let mut registry_chats: Option<watch::Receiver<Vec<zeron_proto::Chat>>> = None;
            let mut registry_synced: Option<watch::Receiver<bool>> = None;
            let mut busy = true;
            let mut last_pass: Option<tokio::time::Instant> = None;
            let mut turn = 0u64;
            let mut disk_cursor = String::new();
            // (winner, fairness turn). Reserve a released slot until teardown
            // ends; a disk-page change must not steal it from the winner.
            let mut handoff: Option<(String, bool)> = None;
            let mut contention_since = None;
            // Closing clients keep their admission slots until teardown ends,
            // but no individual close can suspend unrelated admissions/work.
            // Track teardown independently of this cancellable dispatcher:
            // host shutdown must join these actors before its final snapshot.
            let mut stopping = FuturesUnordered::<tokio::task::JoinHandle<String>>::new();
            let mut stopping_ids = HashSet::new();
            loop {
                if let Some(last) = last_pass {
                    tokio::select! {
                        _ = tokio::time::sleep_until(last + SYNC_PASS_SPACING), if busy => {}
                        _ = kick.notified() => {}
                        Ok(()) = jobs.changed() => {}
                        Ok(()) = outbox.changed() => {
                            // Rows a started chat's own client sends: nothing
                            // for a pass to admit. A streaming chat adds
                            // several a second, and each pass reads the store.
                            let Some(inner) = weak.upgrade() else { return };
                            let changed = inner.store.take_outbox_changes();
                            let handles = lock(&inner.handles);
                            let own = changed.iter().all(|id| {
                                !stopping_ids.contains(id)
                                    && handles.get(id).is_some_and(|h| {
                                        h.sync_started.load(Ordering::Acquire)
                                            && !h.publication_failed.load(Ordering::Acquire)
                                    })
                            });
                            drop(handles);
                            if own && !busy {
                                continue;
                            }
                        }
                        Ok(()) = socket_contention.changed() => {}
                        Some(Ok(())) = changed(&mut registry_chats) => {}
                        Some(Ok(())) = changed(&mut registry_synced) => {}
                        Some(result) = stopping.next(), if !stopping.is_empty() => {
                            match result {
                                Ok(id) => { stopping_ids.remove(&id); }
                                Err(error) => tracing::error!(%error, "chat sync teardown failed"),
                            }
                            // The pass after a teardown hands its slot over.
                            busy = true;
                            continue;
                        }
                    }
                    // However fast events come, passes keep their spacing.
                    tokio::time::sleep_until(last + SYNC_PASS_SPACING).await;
                }
                last_pass = Some(tokio::time::Instant::now());
                // Whatever changes from here on wakes the next pass.
                jobs.borrow_and_update();
                outbox.borrow_and_update();
                if let Some(inner) = weak.upgrade() {
                    inner.store.take_outbox_changes();
                }
                socket_contention.borrow_and_update();
                let Some(inner) = weak.upgrade() else { return };
                let host = Self { inner };
                #[cfg(test)]
                host.inner.scheduler_passes.fetch_add(1, Ordering::Relaxed);
                if let Some(ws) = host.workspace() {
                    if registry_chats.is_none() {
                        registry_chats = Some(ws.watch_chats());
                        registry_synced = Some(ws.watch_registry_synced());
                    }
                }
                for rx in [&mut registry_chats].into_iter().flatten() {
                    rx.borrow_and_update();
                }
                for rx in [&mut registry_synced].into_iter().flatten() {
                    rx.borrow_and_update();
                }
                busy = host.evict_over_budget();
                if host.inner.edge_disconnected.load(Ordering::Acquire) {
                    continue;
                }
                if host.inner.config.edge.is_none()
                    && host.inner.peer_links.get().is_none()
                {
                    continue;
                }
                // Overflow reconciliation is metadata-only and resumable. Wait
                // for registry truth before deciding the hosted set is complete.
                if let Some(ws) = host.workspace() {
                    if ws.sync_status().is_some_and(|s| s.synced) {
                        let progress = host.inner.store.reconciliation_progress();
                        // A page to accept, or a read to retry: the next pass
                        // goes on. `None` = nothing to reconcile.
                        busy |= !matches!(progress, Ok(None));
                        if let Ok(Some((version, cursor))) = progress
                        {
                            let mut ids: Vec<_> = ws
                                .watch_chats()
                                .borrow()
                                .iter()
                                .filter(|c| {
                                    c.device_id == host.inner.config.device_id && c.id > cursor
                                })
                                .map(|c| c.id.clone())
                                .collect();
                            ids.sort();
                            ids.truncate(32);
                            let _ = host.inner.store.reconcile_page(version, &ids);
                        }
                    }
                }
                let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                for handle in &handles {
                    if !handle.publication_failed.load(Ordering::Acquire) {
                        continue;
                    }
                    let _client = lock(&handle.chat2);
                    let mut failed = lock(&handle.chat2_pending_local);
                    failed.retain(|(id, bytes)| {
                        host.inner
                            .store
                            .enqueue_chat_update(&handle.chat_id, id, bytes)
                            .is_err()
                    });
                    if failed.is_empty() {
                        handle.publication_failed.store(false, Ordering::Release);
                    }
                }

                let durable = match host.inner.store.pending_sync_docs(&disk_cursor, 4) {
                    Ok(page) => page,
                    Err(error) => {
                        tracing::warn!(%error, "durable sync discovery deferred");
                        busy = true;
                        Vec::new()
                    }
                };
                // A full page may have more behind it: the scan goes on. A
                // short one ends it, and the next scan starts from the top.
                let durable_more = durable.len() == 4;
                busy |= durable_more;
                if durable.is_empty() {
                    disk_cursor.clear();
                }
                // Discover actual contenders before deciding whether to retire
                // a client. A connected chat's outbox is not slot contention.
                let disk_healthy = !handles.iter()
                    .any(|h| h.publication_failed.load(Ordering::Acquire));
                // A None handle is a cold, metadata-only candidate. Discovery
                // advances at capacity without loading and evicting its history.
                let mut candidates: Vec<_> = handles.iter()
                    .filter(|h| h.sync_requested.load(Ordering::Acquire)
                        && !h.sync_started.load(Ordering::Acquire)
                        && !stopping_ids.contains(&h.chat_id))
                    .map(|h| (h.chat_id.clone(), Some(h.clone()))).collect();
                if disk_healthy {
                    for id in durable {
                        disk_cursor = id.clone();
                        if candidates.iter().any(|(chat, _)| chat == &id)
                            || stopping_ids.contains(&id)
                            || handles.iter().any(|h| h.chat_id == id && h.sync_started.load(Ordering::Acquire))
                        {
                            continue;
                        }
                        candidates.push((id, None));
                    }
                }
                if !durable_more {
                    disk_cursor.clear();
                }
                if let Some((id, _)) = &handoff {
                    if !candidates.iter().any(|(chat, _)| chat == id) {
                        candidates.push((id.clone(), handles.iter().find(|h| &h.chat_id == id).cloned()));
                    }
                }
                let mut waiting = Vec::new();
                for (id, handle) in candidates {
                    let wake_version = match host.inner.store.sync_job_version(&id, "wake") {
                        Ok(version) => version,
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission deferred: wake read failed");
                            busy = true;
                            continue;
                        }
                    };
                    let admission = match &handle {
                        Some(h) => host.prepare_sync_admission(h, wake_version),
                        None => host.prepare_stored_sync_admission(&id, wake_version),
                    };
                    match admission {
                        Ok(Some(_)) => waiting.push((id, handle, wake_version)),
                        Ok(None) => {},
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission eligibility deferred");
                            busy = true;
                        }
                    }
                }
                // Ownership/cutover changes can invalidate a reserved winner.
                if handoff.as_ref().is_some_and(|(id, _)| !waiting.iter().any(|(chat, _, _)| chat == id)) {
                    handoff = None;
                }
                // A connection still moving on its own clock: catching up,
                // owing a wake receipt, or free to close once its idle grace
                // runs out. A caught-up connection a viewer or writer holds,
                // with no wake to receipt, needs nothing until one of those
                // changes, and each of those wakes this loop.
                let mut unsettled = false;
                for handle in &handles {
                    if !handle.sync_started.load(Ordering::Acquire)
                        || stopping_ids.contains(&handle.chat_id)
                    {
                        continue;
                    }
                    // A focus during teardown remains unserved and can
                    // reclaim a slot. Only resident, non-closing clients
                    // acknowledge focus here.
                    handle.sync_focus_served.fetch_max(handle.last_focus.load(Ordering::Acquire), Ordering::AcqRel);
                    // Acknowledging isn't proving: a reopened chat's client
                    // shows it's current.
                    unsettled |= host.serve_reopen(handle);
                    let mut captured = handle.sync_wake_version.load(Ordering::Acquire);
                    let pending_wake = host
                        .inner
                        .store
                        .sync_job_version(&handle.chat_id, "wake")
                        .ok()
                        .flatten();
                    if let Some(version) = pending_wake.filter(|v| *v != captured) {
                        // Keep the healthy transport. Retirement of this wake
                        // requires a read started after its version was seen.
                        if let Some(client) = lock(&handle.chat2).as_ref() {
                            let ticket = client.request_catch_up();
                            handle.sync_wake_ticket.store(ticket, Ordering::Release);
                            handle.sync_wake_version.store(version, Ordering::Release);
                            handle.wake_durable_mark.store(0, Ordering::Release);
                            captured = version;
                        }
                    }
                    // Only a wake still on disk at the captured version is
                    // owed a receipt. Once complete_sync_job deletes the row,
                    // `captured` keeps its old value; without this check every
                    // 100 ms tick re-read the whole command ledger and forced
                    // a full snapshot export for as long as the chat synced
                    // (84% of a live engine's CPU, Nov 10). A newer wake has a
                    // different version and is captured above.
                    let wake_read_complete = captured != 0
                        && pending_wake == Some(captured)
                        && lock(&handle.chat2).as_ref().is_some_and(|c|
                            c.catch_up_completed(handle.sync_wake_ticket.load(Ordering::Acquire)));
                    if wake_read_complete && host.wakeup_is_durable(handle)
                    {
                        let _ =
                            host.inner
                                .store
                                .complete_sync_job(&handle.chat_id, "wake", captured);
                    }
                    let caught_up = lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up());
                    if caught_up && !handle.sync_caught_up_logged.swap(true, Ordering::AcqRel) {
                        tracing::info!(chat = %handle.chat_id,
                            elapsed_ms = now_ms() - handle.sync_last_started.load(Ordering::Acquire),
                            "chat2 client caught up");
                    }
                    // A quiet document can still be receiving its checkpoint
                    // or commands. Incomplete catch-up only yields via rotate's
                    // explicit service deadline, never the short reuse grace.
                    let idle = caught_up
                        && !handle.sync_protected()
                        && !host.host_owes_bootstrap_checkpoint(handle)
                        && handle.relay_lets_socket_close()
                        && (now_ms() - handle.last_access.load(Ordering::Relaxed) >= SYNC_IDLE_MS
                            || (handle.sync_background.load(Ordering::Acquire) && caught_up))
                        && !host
                            .inner
                            .store
                            .has_pending_chat_updates(&handle.chat_id)
                            .unwrap_or(true);
                    if idle {
                        handle.sync_requested.store(false, Ordering::Release);
                        stopping_ids.insert(handle.chat_id.clone());
                        stopping.push(host.inner.tasks.spawn(host.stop_sync_owned(handle.clone())));
                    } else if !(caught_up && pending_wake.is_none() && handle.sync_protected()) {
                        unsettled = true;
                    }
                }
                // Closing clients still own capacity until teardown is joined.
                let running = handles.iter().filter(|h|
                    h.sync_started.load(Ordering::Acquire) || stopping_ids.contains(&h.chat_id)
                ).count();
                let available = ACTIVE_SYNC_CAP.saturating_sub(running);
                let now = now_ms();
                let contended = available == 0 && !waiting.is_empty();
                let budget = zeron_sync::budget::shared().stats();
                let global_contended = !budget.resource_paused && budget.sockets >= budget.socket_limit && budget.socket_waiting > 0;
                // (A socket waiter arriving later signals `socket_contention`.)
                // A descriptor-exhaustion pause ends on a clock, not an
                // event: contention behind it is looked at again then.
                busy |= global_contended
                    || (budget.resource_paused
                        && budget.sockets >= budget.socket_limit
                        && budget.socket_waiting > 0);
                // A teardown gap or the end of a paged disk scan is not the
                // end of contention. Resetting there starves cold jobs under
                // continuous navigation or a full set of active writers.
                if available > 0 && waiting.is_empty() {
                    contention_since = None;
                }
                let since = if !waiting.is_empty() { *contention_since.get_or_insert(now) } else { now };
                for (_, h, _) in &waiting {
                    if let Some(h) = h {
                        let _ = h.sync_wait_since.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
                    }
                }
                let newest_focus = waiting.iter().filter_map(|(id, h, _)| {
                    let h = h.as_ref()?;
                    let focus = h.last_focus.load(Ordering::Acquire);
                    (focus > h.sync_focus_served.load(Ordering::Acquire)).then(|| (focus, id.clone()))
                }).max();
                let oldest_waiter = waiting.iter().filter(|(_, h, _)| {
                    now - h.as_ref().map_or(since, |h| h.sync_wait_since.load(Ordering::Acquire)) >= SYNC_QUANTUM_MS
                }).min_by_key(|(id, h, _)| (
                    h.as_ref().map_or(0, |h| h.sync_last_started.load(Ordering::Acquire)), id.clone(),
                ));
                // Three focus turns, then one overdue service turn. A served
                // focus cannot immediately take its slot back after rotation.
                let fair = oldest_waiter.is_some() && (newest_focus.is_none() || (turn + 1) % 4 == 0);
                let winner = if fair {
                    oldest_waiter.map(|(id, _, _)| id.clone())
                } else {
                    newest_focus.as_ref().map(|(_, id)| id.clone())
                };
                let latest_focus = handles.iter().map(|h| h.last_focus.load(Ordering::Acquire)).max().unwrap_or(0);
                if disk_healthy && (contended || global_contended) && handoff.is_none() && stopping_ids.is_empty() {
                    let mut victims = Vec::new();
                    for h in &handles {
                        if !h.sync_started.load(Ordering::Acquire)
                            || h.sync_service_until.load(Ordering::Acquire) > now {
                            continue;
                        }
                        let protected = h.sync_protected();
                        let focus = h.last_focus.load(Ordering::Acquire);
                        let caught_up = lock(&h.chat2).as_ref().is_some_and(|c| c.caught_up());
                        if !contended && !caught_up { continue; }
                        let pending = host.inner.store.has_pending_chat_updates(&h.chat_id).unwrap_or(true);
                        let age = now - h.sync_last_started.load(Ordering::Acquire);
                        let service_complete = (caught_up && age >= SYNC_QUANTUM_MS) || age >= SYNC_CATCH_UP_QUANTUM_MS;
                        let eligible = if !protected {
                            (caught_up && !pending) || service_complete
                        } else if fair || !contended {
                            // Keep the most recently focused thread live while
                            // the other slots provide bounded service turns.
                            service_complete && (focus == 0 || focus != latest_focus || running == 1)
                        } else {
                            newest_focus.as_ref().is_some_and(|(newest, _)| *newest > focus)
                        };
                        if eligible {
                            victims.push((protected, h.writers.load(Ordering::Acquire) > 0, focus,
                                h.sync_last_started.load(Ordering::Acquire), h.clone(), caught_up, pending));
                        }
                    }
                    // Reclaim idle work first, then viewed-only docs, then
                    // writers in least-recent-user-focus order. One handoff
                    // retires one transport, never a whole batch of agents.
                    victims.sort_by_key(|(protected, writer, focus, started, h, _, _)|
                        (*protected, *writer, *focus, *started, h.chat_id.clone()));
                    if let Some((protected, _, _, _, handle, caught_up, pending)) = victims.into_iter().next() {
                        let unfinished = protected || !caught_up || pending
                            || host.inner.store.sync_job_version(&handle.chat_id, "wake").map_or(true, |v| v.is_some());
                        handle.sync_requested.store(unfinished, Ordering::Release);
                        handle.sync_wait_since.store(now, Ordering::Release);
                        handoff = winner.map(|id| (id, fair));
                        stopping_ids.insert(handle.chat_id.clone());
                        stopping.push(host.inner.tasks.spawn(host.stop_sync_owned(handle)));
                    }
                }
                let admission_limit = if disk_healthy {
                    available.min(SYNC_ADMISSION_BATCH)
                } else {
                    0
                };
                let mut admitted = 0;
                while admitted < admission_limit && !waiting.is_empty() {
                    turn += 1;
                    waiting.sort_by_key(|(id, h, _)| {
                        let protected = h.as_ref().is_some_and(|h| h.sync_protected());
                        let focus = h.as_ref().map_or(0, |h| {
                            let focus = h.last_focus.load(Ordering::Acquire);
                            if focus > h.sync_focus_served.load(Ordering::Acquire) { focus } else { 0 }
                        });
                        (
                            handoff.as_ref().map(|(chat, _)| chat) != Some(id),
                            if turn % 4 == 0 { protected } else { !protected },
                            std::cmp::Reverse(if turn % 4 == 0 { 0 } else { focus }),
                            h.as_ref().map_or(0, |h| h.sync_last_started.load(Ordering::Acquire)),
                            id.clone(),
                        )
                    });
                    let (id, cached, wake_version) = waiting.remove(0);
                    let handle = match cached {
                        Some(h) => h,
                        None => match host.open_local(&id) {
                            Ok(h) => {
                                h.sync_background.store(true, Ordering::Release);
                                h.sync_requested.store(true, Ordering::Release);
                                h
                            }
                            Err(error) => {
                                tracing::warn!(chat = %id, %error, "durable sync work deferred");
                                busy = true;
                                continue;
                            }
                        },
                    };
                    // Opening may observe a newer registry/lineage. Recheck
                    // ownership before admission, retaining the captured wake.
                    let action = match host.prepare_sync_admission(&handle, wake_version) {
                        Ok(Some(action)) => action,
                        Ok(None) => continue,
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission recheck failed");
                            busy = true;
                            continue;
                        }
                    };
                    if handle.sync_started.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    admitted += 1;
                    let fair_turn = handoff.as_ref().is_some_and(|(chat, fair)| chat == &id && *fair);
                    if handoff.as_ref().is_some_and(|(chat, _)| chat == &id) {
                        handoff = None;
                    }
                    handle.sync_wait_since.store(0, Ordering::Release);
                    handle.sync_service_until.store(if fair_turn { now_ms() + SYNC_QUANTUM_MS } else { 0 }, Ordering::Release);
                    handle.sync_focus_served.fetch_max(handle.last_focus.load(Ordering::Acquire), Ordering::AcqRel);
                    handle.sync_last_started.store(now_ms(), Ordering::Release);
                    handle.sync_wake_version.store(wake_version.unwrap_or(0), Ordering::Release);
                    handle.wake_durable_mark.store(0, Ordering::Release);
                    handle.sync_wake_ticket.store(0, Ordering::Release);
                    handle.sync_caught_up_logged.store(false, Ordering::Release);
                    // A fresh join is the catch-up an open asks for.
                    *lock(&handle.reopen) = ReopenRefresh { asked_at: now_ms(), ..Default::default() };
                    let Some(edge) = host.edge_for_chat_id(&handle.chat_id) else {
                        // Nothing to dial for this chat (a peer book that no
                        // longer has its host): release the slot it claimed.
                        handle.sync_requested.store(false, Ordering::Release);
                        handle.sync_started.store(false, Ordering::Release);
                        continue;
                    };
                    match action {
                        SyncAdmission::Join => {
                            let cursor = handle.persistence.as_ref().map_or(0, |p| p.cursor());
                            host.spawn_chat2_join(edge, &handle, cursor);
                        }
                        SyncAdmission::Seed => {
                            host.spawn_chat2_seed_when_quiet(edge, &handle.chat_id, &handle);
                        }
                    }
                }
                // Work in flight advances with time and client state (catch-up,
                // idle grace, service quanta, teardown), not with events.
                busy |= !waiting.is_empty()
                    // (A cold admission's handle isn't in `handles`.)
                    || admitted > 0
                    || handoff.is_some()
                    || !stopping.is_empty()
                    || unsettled
                    || handles.iter().any(|h| h.publication_failed.load(Ordering::Acquire));
                drop(waiting);
                busy |= host.evict_over_budget();
            }
        });
    }

    fn stop_sync_owned(
        &self,
        handle: Arc<ChatDocHandle>,
    ) -> impl std::future::Future<Output = String> + Send + 'static {
        let host = self.clone();
        async move {
            host.stop_sync(&handle).await;
            handle.chat_id.clone()
        }
    }

    async fn stop_sync(&self, handle: &ChatDocHandle) {
        lock(&handle.sync_cancel).cancel();
        let client = lock(&handle.chat2).take();
        if let Some(client) = client {
            client.shutdown().await;
        }
        handle.sync_started.store(false, Ordering::Release);
    }

    /// Catch-up alone is not a durable handoff: a crash before the snapshot
    /// debounce/command drain would otherwise lose the only discovery receipt.
    fn wakeup_is_durable(&self, handle: &ChatDocHandle) -> bool {
        #[cfg(test)]
        self.inner.wake_checks.fetch_add(1, Ordering::Relaxed);
        if handle.publication_failed.load(Ordering::Acquire) {
            return false;
        }
        if self.is_host(&handle.chat_id) {
            let Ok(commands) = handle.doc.read_commands() else {
                return false;
            };
            if commands.iter().any(|c| {
                c.status == SessionCommandStatus::Pending
                    && !self.inner.store.is_processed(&c.id).unwrap_or(false)
            }) {
                return false;
            }
        }
        let Some(persistence) = handle.persistence.as_ref() else {
            // Legacy (pre-chat2) handle: unchanged.
            self.save_snapshot(handle);
            return false;
        };
        // Durable once a save covers every change made up to the first check
        // after catch-up. The save itself happens on the persister's worker:
        // this runs on the 100 ms scheduler, where a forced export of a big
        // doc (30–170 ms, block_in_place) stalled every other chat's sync.
        let mut mark = handle.wake_durable_mark.load(Ordering::Acquire);
        if mark == 0 {
            mark = persistence.generation() + 1;
            handle.wake_durable_mark.store(mark, Ordering::Release);
            persistence.request_flush();
        }
        persistence.saved_generation() + 1 >= mark
    }

    fn spawn_sync_worker(
        &self,
        cancel: CancellationToken,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.spawn_worker(async move {
            tokio::select! { _ = cancel.cancelled() => {}, _ = fut => {} }
        });
    }

    /// A host's room has no checkpoint while this chat has content: the
    /// bootstrap heal still owes it one. Keep the client alive until that
    /// lands (a background wake would otherwise idle-stop immediately and
    /// cancel the heal).
    fn host_owes_bootstrap_checkpoint(&self, handle: &ChatDocHandle) -> bool {
        if !self.is_host(&handle.chat_id) {
            return false;
        }
        let known_empty = lock(&handle.chat2).as_ref().is_some_and(|client| {
            let stats = client.stats();
            stats.server_known && stats.checkpoint_size == 0
        });
        if !known_empty {
            return false;
        }
        let relayed = lock(&handle.relay).is_some()
            && self
                .workspace()
                .and_then(|ws| ws.chat(&handle.chat_id).ok().flatten())
                .is_some_and(|chat| {
                    chat.room_gen.unwrap_or(1) >= zeron_proto::relay_gen::RELAY_ROOM_GEN
                });
        !relayed
            && handle
                .doc
                .read_entries()
                .map(|entries| !entries.is_empty())
                .unwrap_or(false)
    }

    /// A non-host whose room lost state re-pushes its whole local oplog:
    /// batches acked by the old room are gone from the outbox, yet a viewer's
    /// bootstrap ops may still be absent from the host's checkpoint, and every
    /// later write causally depends on them. Readers dedupe by import;
    /// parked rows apply once their deps land.
    fn repush_local_oplog_after_reset(&self, handle: &ChatDocHandle, chat_id: &str) {
        match crate::chat2_host::publication_updates(handle.doc.doc()) {
            Ok(updates) => {
                for bytes in updates {
                    let batch_id = uuid::Uuid::new_v4().to_string();
                    if self
                        .inner
                        .store
                        .enqueue_chat_update(chat_id, &batch_id, &bytes)
                        .is_err()
                    {
                        continue;
                    }
                    if let Some(client) = &*lock(&handle.chat2) {
                        client.enqueue_batch(batch_id, bytes);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(chat = %chat_id, %err, "chat2: reset re-push export failed");
            }
        }
    }

    /// Install a supervised chat2 client. Construction is local-first; only
    /// caught_up() proves the checkpoint and row replay actually completed.
    fn spawn_chat2_join(&self, edge: EdgeConfig, handle: &Arc<ChatDocHandle>, cursor: u64) {
        let cancel = CancellationToken::new();
        *lock(&handle.sync_cancel) = cancel.clone();
        let priority = if handle.sync_background.load(Ordering::Acquire) {
            zeron_sync::budget::Priority::Background
        } else {
            zeron_sync::budget::Priority::Interactive
        };
        let chat = handle.chat_id.clone();
        let doc = handle.doc.clone();
        let store = self.inner.store.clone();
        let http = edge
            .http()
            .cloned()
            .unwrap_or_else(|| self.inner.http.clone());
        let device = self.inner.config.device_id.clone();
        let weak = Arc::downgrade(handle);
        let host = self.clone();
        let mut token_changes = edge.token_changes();
        self.spawn_sync_worker(cancel.clone(), async move {
            let sink = Arc::new(crate::chat2_host::EngineChatSink::for_handle(
                &doc,
                store,
                chat.clone(),
                weak.clone(),
            ));
            // The sink holds only a Weak doc ref (a strong one made every
            // chat2 handle read as perma-pinned — LRU eviction dead); this
            // task's own strong ref dies when the join resolves.
            drop(doc);
            let fetcher = Arc::new(crate::chat2_host::EdgeCheckpointFetcher::new(
                http,
                edge.clone(),
                chat.clone(),
            ).with_priority(priority));
            let remote_host = host.remote_host_for(&chat);
            let url = edge.room_url_with_host(format!("/chat2/{chat}/ws"), remote_host.clone());
            let relay_state = relay::relay_layer_enabled()
                .then(|| host.relay_state_for(&weak, &device, sink.clone()))
                .flatten();
            let relay = relay_state.as_ref().map(|state| state.relay.clone());
            let mut wake = zeron_sync::wake::subscribe();
            // Sibling-dial successes end a backoff wait immediately, exactly
            // like the joined clients' own reconnect loops (chat_client.rs).
            // Without this, a NEW chat whose first joins hit a network blip
            // waited out the full accumulated backoff (→30s) while every
            // established room redialed instantly on recovery — fresh sends
            // to new sessions stalled while other chats hummed (2026-08-19
            // user report, reproduced on two networks).
            let mut online = zeron_sync::wake::subscribe_online();
            let mut backoff = crate::workspace_host::JOIN_RETRY_BASE;
            loop {
                if weak.upgrade().is_none() {
                    return; // evicted or purged while dialing
                }
                // Dual transport: WS dial + a plain-HTTPS pull/push seam
                // (rows GET / POST on the same bearer auth as the checkpoint
                // fetch) — bootstraps in ~1 RTT and keeps syncing at backoff
                // cadence on networks that never pass the WS upgrade. With
                // the transport, connect resolves immediately (local-first).
                let transport = Arc::new(crate::chat2_host::EdgeChatTransport::new(
                    edge.http().cloned().unwrap_or_else(|| host.inner.http.clone()),
                    edge.clone(),
                    chat.clone(),
                    device.clone(),
                ).with_host_device(remote_host.clone()).with_priority(priority).with_relay(relay.is_some()));
                let dial = tokio::time::timeout(
                    std::time::Duration::from_secs(60),
                    zeron_sync::ChatClient::connect_via_relay(
                        url.clone(),
                        sink.clone(),
                        fetcher.clone(),
                        &device,
                        cursor,
                        transport,
                        relay.clone(),
                    ),
                )
                .await;
                match dial {
                    Ok(Ok(client)) => {
                        if matches!(edge.bearer().await, Err(zeron_rpc::TokenError::SignedOut)) {
                            return;
                        }
                        let Some(handle) = weak.upgrade() else {
                            return; // evicted mid-dial: drop leaves the room
                        };
                        let mut events = client.events();
                        let mut lifecycle_events = client.events();
                        let server_resets;
                        {
                            // Store + drain under ONE client-lock critical
                            // section: the subscription pushes to the buffer
                            // while holding this same lock, so every commit
                            // is either drained here or enqueued directly
                            // after — never dropped between (verify pass).
                            let mut client_slot = lock(&handle.chat2);
                            if host.inner.edge_disconnected.load(Ordering::Acquire) || cancel.is_cancelled() { return; }
                            // Include commits made after the sink's initial
                            // load but before installation. The same lock is
                            // held by the local-update subscription.
                            let pending = host.inner.store.pending_chat_updates(&chat).unwrap_or_default();
                            let pending = match &relay_state {
                                Some(state) => state.uploadable(pending),
                                None => pending,
                            };
                            for (id, bytes) in pending {
                                client.enqueue_batch(id, bytes);
                            }
                            let pending: Vec<(String, Vec<u8>)> =
                                lock(&handle.chat2_pending_local).clone();
                            for (batch_id, update) in pending {
                                client.enqueue_batch(batch_id, update);
                            }
                            server_resets = client.stats().server_resets;
                            *client_slot = Some(client);
                        }
                        if !host.is_host(&chat)
                            && server_resets > 0
                            && !lock(&handle.chat2)
                                .as_ref()
                                .is_some_and(|client| client.relay_room())
                        {
                            host.repush_local_oplog_after_reset(&handle, &chat);
                        }
                        tracing::info!(chat = %chat, "chat2 client admitted (catch-up pending)");
                        match relay_state.clone() {
                            Some(state) => host.spawn_relay_maintenance(&handle, state, cancel.clone()),
                            None => host.spawn_rollback_heal(&handle, cancel.clone()),
                        }
                        // A missed event, failed POST or actor restart must not
                        // forget rejected operations. Any author can checkpoint
                        // its own durable history, including a non-host desktop.
                        let checkpoint_host = host.clone();
                        let checkpoint_weak = weak.clone();
                        host.spawn_sync_worker(cancel.clone(), async move {
                            loop {
                                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                                let Some(handle) = checkpoint_weak.upgrade() else { return };
                                if checkpoint_host.inner.edge_disconnected.load(Ordering::Acquire) { return; }
                                let known = lock(&handle.chat2).as_ref().is_some_and(|c|c.stats().server_known);
                                if known && checkpoint_host.inner.store.rejected_chat_updates(&handle.chat_id).is_ok_and(|v| !v.is_empty()) {
                                    checkpoint_host.spawn_chat2_checkpoint(&handle, "durable-rejection");
                                }
                            }
                        });

                        // Bootstrap heal: a room with NO checkpoint can't
                        // cover its rows' causal deps for cold readers — a
                        // pre-0.1.34 first contact whose init batch never
                        // went up (every reader parks every row on missing
                        // deps, transcript invisible forever), or a host
                        // whose WS pushes strand. The checkpoint is the
                        // universal patch: full doc over plain HTTP. Checked
                        // from just after join (an idle chat never hits the
                        // quiesce tick, so the tick can't be the only
                        // trigger). Retried until the room's checkpoint
                        // lands: a single spawn can lose to the checkpoint
                        // CAS, a paused sync budget, or a failed snapshot
                        // export, and nothing else re-triggers the heal —
                        // the viewer that woke this host already joined, so
                        // no further join notification fires. One lost
                        // attempt wedged the room empty until the chat was
                        // reopened on this host.
                        if host.is_host(&chat) {
                            let host = host.clone();
                            let weak = weak.clone();
                            host.clone().spawn_sync_worker(cancel.clone(), async move {
                                // With the pull-first transport the client
                                // constructs before any state answer — wait
                                // until the server's view is KNOWN (bounded)
                                // or the all-zero placeholder stats would
                                // misread as "no checkpoint" and upload a
                                // spurious full-doc heal on a thin link.
                                for attempt in 0..40u32 {
                                    if attempt > 0 {
                                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                                    }
                                    let Some(handle) = weak.upgrade() else { return };
                                    let (known, checkpoint_size) = lock(&handle.chat2)
                                        .as_ref()
                                        .map(|c| {
                                            let stats = c.stats();
                                            (stats.server_known, stats.checkpoint_size)
                                        })
                                        .unwrap_or((false, 0));
                                    if !known {
                                        continue;
                                    }
                                    if checkpoint_size > 0 {
                                        break;
                                    }
                                    let has_content = handle
                                        .doc
                                        .read_entries()
                                        .map(|e| !e.is_empty())
                                        .unwrap_or(false);
                                    let relayed = lock(&handle.relay).is_some()
                                        && host.workspace().and_then(|ws| ws.chat(&handle.chat_id).ok().flatten())
                                            .is_some_and(|chat| chat.room_gen.unwrap_or(1) >= zeron_proto::relay_gen::RELAY_ROOM_GEN);
                                    if !has_content || relayed {
                                        break;
                                    }
                                    tracing::info!(chat = %handle.chat_id,
                                        "chat2 room has rows but no checkpoint; posting bootstrap checkpoint");
                                    host.spawn_chat2_checkpoint(&handle, "bootstrap");
                                }
                            });
                        }
                        // Host recovery duties (C3): a wiped room needs a
                        // seed checkpoint or fresh readers see only
                        // post-reset rows; rejected pushes reach peers only
                        // through a checkpoint. Watcher dies with the handle.
                        if host.is_host(&chat) {
                            let host = host.clone();
                            let weak = weak.clone();
                            let chat = chat.clone();
                            host.clone().spawn_sync_worker(cancel.clone(), async move {
                                use zeron_sync::chat_client::ChatEvent;
                                loop {
                                    match events.recv().await {
                                        Ok(ChatEvent::ServerReset) => {
                                            let Some(handle) = weak.upgrade() else { return };
                                            tracing::warn!(chat = %chat, "chat2 room reset; posting seed checkpoint");
                                            host.spawn_chat2_checkpoint(&handle, "server-reset");
                                        }
                                        Ok(ChatEvent::PushRejected) => {
                                            let Some(handle) = weak.upgrade() else { return };
                                            tracing::warn!(chat = %chat, "chat2 push rejected; compensating via checkpoint");
                                            host.spawn_chat2_checkpoint(&handle, "push-rejected");
                                        }
                                        Ok(_) => {}
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                                    }
                                }
                            });
                        } else {
                            // A non-host has no checkpoint to post: when a
                            // stored-row room comes back empty, re-push its
                            // local oplog so every op the host is missing
                            // (including this device's bootstrap ops) is
                            // available as a row again. A room that offers the
                            // relay layer has its own recovery driven by peers.
                            let host = host.clone();
                            let weak = weak.clone();
                            let chat = chat.clone();
                            host.clone().spawn_sync_worker(cancel.clone(), async move {
                                use zeron_sync::chat_client::ChatEvent;
                                loop {
                                    match events.recv().await {
                                        Ok(ChatEvent::ServerReset) => {
                                            let Some(handle) = weak.upgrade() else { return };
                                            let relay_room = lock(&handle.chat2)
                                                .as_ref()
                                                .is_some_and(|client| client.relay_room());
                                            if relay_room {
                                                continue;
                                            }
                                            tracing::warn!(chat = %chat, "chat2 room reset; re-pushing local oplog");
                                            host.repush_local_oplog_after_reset(&handle, &chat);
                                        }
                                        Ok(_) => {}
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                                    }
                                }
                            });
                        }
                        drop(handle);
                        if token_changes.is_none() {
                            return;
                        }
                        loop {
                            tokio::select! {
                                event = lifecycle_events.recv() => match event {
                                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                                },
                                _ = crate::workspace_host::token_changed(&mut token_changes) => {
                                    if matches!(edge.bearer().await, Err(zeron_rpc::TokenError::SignedOut)) {
                                        if let Some(handle) = weak.upgrade() {
                                            lock(&handle.chat2).take();
                                            // Keep journaling local cleanup after credentials disappear.
                                        }
                                        tracing::info!(chat = %chat,
                                            "chat2 credentials removed; leaving room");
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(chat = %chat, error = %err,
                            backoff_ms = backoff.as_millis() as u64,
                            "chat2 join failed; retrying");
                    }
                    Err(_) => {
                        tracing::warn!(chat = %chat,
                            backoff_ms = backoff.as_millis() as u64,
                            "chat2 join timed out; retrying");
                    }
                }
                // Drain stale online events first: only successes DURING this
                // wait count, or our own last dial would cut every wait to
                // zero (same discipline as chat_client's wait_backoff).
                while online.try_recv().is_ok() {}
                tokio::select! {
                    _ = tokio::time::sleep(backoff + crate::workspace_host::join_retry_jitter()) => {
                        backoff = (backoff * 2).min(crate::workspace_host::JOIN_RETRY_CAP);
                    }
                    _ = wake.recv() => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                    _ = online.recv() => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                    _ = crate::workspace_host::token_changed(&mut token_changes) => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                }
            }
        });
    }

    /// Host-side chat2 seed (docs/chat2-sync.md M1/M2): rebuild thin, POST
    /// the seed checkpoint, persist the thin lineage locally, THEN flip the
    /// registry — each step idempotent, a crash before the flip leaves the
    /// chat on s2 and the next open retries (M5).
    /// Defer a chat2 seed until the chat is verifiably quiet: the s2 room has
    /// joined (the rebuild must include every row the room holds — seeding
    /// from the pre-backfill local doc forked other devices' rows into the
    /// retired lineage) and the doc frontier has stopped moving (a
    /// nudge-burst in flight — an incoming queued command — must land and
    /// execute first). Holds only a weak handle: eviction ends the wait.
    fn spawn_chat2_seed_when_quiet(
        &self,
        edge: EdgeConfig,
        chat_id: &str,
        handle: &Arc<ChatDocHandle>,
    ) {
        const TICK: std::time::Duration = std::time::Duration::from_millis(500);
        const QUIET_TICKS: u32 = 4; // 2s of frontier silence
        if !lock(&self.inner.seed_waiting).insert(chat_id.to_string()) {
            return; // a quiet-waiter is already armed for this chat
        }
        let host = self.clone();
        let chat = chat_id.to_string();
        let weak = Arc::downgrade(handle);
        self.spawn_worker(async move {
            async {
                // The old join-wait gate (seed only after the s2 room had
                // backfilled) is gone with the s2 client: no device writes
                // an s2 room anymore, so the host's local doc IS the
                // authority for a straggler gen-1 chat. Only the quiet gate
                // remains (no seed under a moving frontier).
                let mut quiet = 0u32;
                let mut last_vv: Option<Vec<u8>> = None;
                loop {
                    tokio::time::sleep(TICK).await;
                    let Some(handle) = weak.upgrade() else { return };
                    if handle.retired.load(Ordering::Relaxed) {
                        return;
                    }
                    let vv = handle.doc.doc().oplog_vv().encode();
                    if last_vv.as_ref() == Some(&vv) {
                        quiet += 1;
                        if quiet >= QUIET_TICKS {
                            let doc = handle.doc.clone();
                            drop(handle);
                            host.spawn_chat2_seed(edge, &chat, doc);
                            return;
                        }
                    } else {
                        quiet = 0;
                        last_vv = Some(vv);
                    }
                }
            }
            .await;
            // Cleared on EVERY exit path so an aborted wait (evicted handle,
            // room never joined, seed handed off) can re-arm later.
            lock(&host.inner.seed_waiting).remove(&chat);
        });
    }

    fn spawn_chat2_seed(&self, edge: EdgeConfig, chat_id: &str, doc: Arc<SessionDoc>) {
        {
            let mut seeding = lock(&self.inner.seeding);
            if !seeding.insert(chat_id.to_string()) {
                return; // seed already in flight
            }
        }
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker(async move {
            let outcome = host.seed_chat2(&edge, &chat, doc).await;
            lock(&host.inner.seeding).remove(&chat);
            match outcome {
                Ok(()) => {
                    tracing::info!(chat = %chat, "chat2 seeded; registry flipped to roomGen 2");
                }
                Err(err) => {
                    tracing::warn!(chat = %chat, error = %err,
                        "chat2 seed failed; chat stays on s2 (retries next open)");
                }
            }
        });
    }

    async fn seed_chat2(
        &self,
        edge: &EdgeConfig,
        chat_id: &str,
        doc: Arc<SessionDoc>,
    ) -> Result<(), String> {
        use base64::Engine as _;
        let vv_at_rebuild = doc.doc().oplog_vv().encode();
        let rebuilt = zeron_doc::rebuild::rebuild_thin_doc(&doc).map_err(|e| e.to_string())?;
        // The seed's own doc ref must be gone before the pinned re-check
        // below: `pinned` reads `Arc::strong_count(&handle.doc) > 1`, and
        // holding this clone made that true unconditionally — every seed
        // aborted "became active mid-seed" and the cutover never flipped a
        // single chat (v0.1.32 DOA).
        drop(doc);
        if !rebuilt.sidecar.is_empty() {
            // Sidecar PARKED (docs/chat2-sync.md A2): full outputs are not
            // uploaded; they survive in the rollback snapshot + run journal.
            tracing::info!(chat = %chat_id, payloads = rebuilt.sidecar.len(),
                "chat2 seed: sidecar parked; outputs stay local");
        }
        let snapshot = rebuilt.doc.export_snapshot().map_err(|e| e.to_string())?;
        let frontier = rebuilt.doc.doc().oplog_vv().encode();
        let bearer = edge.bearer().await.map_err(|e| e.to_string())?;
        let url = format!(
            "{}/chat2/{}/checkpoint?seqCovered=0",
            edge.url.trim_end_matches('/'),
            chat_id
        );
        let _permit = zeron_sync::budget::shared()
            .http(zeron_sync::budget::Priority::Background)
            .await
            .map_err(|e| e.to_string())?;
        let res = self
            .inner
            .http
            .post(&url)
            .bearer_auth(&bearer)
            .header(
                "x-chat2-frontier",
                base64::engine::general_purpose::STANDARD.encode(&frontier),
            )
            .body(snapshot.clone())
            .send()
            .await
            .map_err(|e| format!("seed checkpoint POST: {}", describe_http_error(e)))?;
        if !res.status().is_success() {
            return Err(format!("seed checkpoint HTTP {}", res.status()));
        }
        // PINNED RE-CHECK before anything irreversible (review B1): if a
        // run/watcher attached during the rebuild+POST, abort — everything
        // they write would fork away from the thin lineage. The orphan
        // checkpoint in the chat2 room is harmless (wholly replaced by the
        // next seed's seqCovered=0 POST); the chat stays on s2 and the next
        // quiet open retries.
        {
            let handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                if self.seed_blocked(handle) {
                    return Err("chat became active mid-seed; aborted before flip".into());
                }
                // Frontier seal (review B1's TOCTOU): ANY doc movement since
                // the rebuild — a synced remote row, a local write that has
                // already released its doc ref — means the thin lineage is
                // missing it. Borrowed read (no Arc clone: that would trip
                // the pinned check we just passed).
                if handle.doc.doc().oplog_vv().encode() != vv_at_rebuild {
                    return Err("doc advanced mid-seed; aborted before flip".into());
                }
            }
        }
        // Rollback copy of the fat lineage BEFORE the thin one replaces it —
        // never overwriting an existing copy (review B5).
        let rollback_id = format!("{chat_id}.pre-chat2");
        if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None))
            && let Ok(Some(old)) = self.inner.store.load_snapshot(chat_id)
        {
            let _ = self.inner.store.save_snapshot(&rollback_id, &old);
        }
        self.inner
            .store
            .save_snapshot_with_cursor(chat_id, &snapshot, 0, crate::chat2_host::CHAT2_DOC_EPOCH)
            .map_err(|e| e.to_string())?;
        // Registry flip LAST — the cutover signal every device dials by.
        let flipped = self
            .workspace()
            .ok_or("no workspace host")?
            .set_chat_room_gen(chat_id, 2)
            .map_err(|e| e.to_string())?;
        if !flipped {
            return Err("chat row vanished during seed".into());
        }
        // The live handle still holds the FAT doc on the s2 room. Retire it:
        // it must never persist again (it would clobber the thin lineage);
        // drop it entirely when unpinned so the next open converges onto
        // chat2. A pinned (watched/running) handle keeps working against s2
        // until it closes — the flip is registry-side, readers already moved.
        let dropped = {
            let mut handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                handle.retired.store(true, Ordering::Relaxed);
                // Drop unless a live WRITER holds the doc. Watchers do not
                // keep the fat handle alive: their streams end with it and
                // they resubscribe onto the chat2 adopt path (the same
                // contract the cutover watcher enforces for remote flips).
                if Arc::strong_count(&handle.doc) == 1 {
                    handles.remove(chat_id);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        tracing::info!(chat = %chat_id, handle_dropped = dropped, "chat2 seed complete");
        Ok(())
    }

    /// Boot-time transcript salvage (born-gen2 aftermath, 2026-08-11): a chat
    /// we host whose chat2 doc has NO message entries while its run journal
    /// has events lost its transcript to a stuck s2 handle (the retired flag
    /// suppressed every snapshot save; the post-restart reopen born a blank
    /// lineage). The full fat doc still exists in the legacy s2 room — the
    /// stuck engine pushed every op into it until it died — and sometimes in
    /// a `.pre-chat2` rollback on disk. Re-append its entries (thinned) into
    /// the LIVE chat2 lineage as ordinary incremental updates: no lineage
    /// replacement, no checkpoint surgery, every device converges through
    /// the normal room flow. Idempotent: a doc with any message entry is
    /// never touched, and the salvage only runs on the hosting device.
    pub fn spawn_transcript_salvage(&self, journals_dir: std::path::PathBuf) {
        let host = self.clone();
        self.spawn_worker(async move {
            // Let boot settle (registry load, room joins) before sweeping.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let Some(ws) = host.workspace() else { return };
            let chats: Vec<zeron_proto::Chat> = ws.watch_chats().borrow().clone();
            for chat in chats {
                if chat.device_id != host.inner.config.device_id {
                    continue; // only the host owns its chats' history
                }
                if chat.room_gen.unwrap_or(1) < 2 {
                    continue; // still s2-mode: transcript lives in its room
                }
                let journal = journals_dir.join(format!("{}.jsonl", chat.id));
                let journaled = std::fs::metadata(&journal)
                    .map(|m| m.len() > 0)
                    .unwrap_or(false);
                if !journaled {
                    continue; // never ran here — an empty doc is just new
                }
                if let Err(err) = host.salvage_chat_transcript(&chat.id).await {
                    let _ = host.inner.store.schedule_sync_job(&chat.id, "recovery");
                    tracing::warn!(chat = %chat.id, error = %err, "transcript salvage failed");
                }
            }
            let mut after = String::new();
            let mut jobs_changed = host.inner.store.watch_sync_jobs();
            loop {
                // With no recovery owed, nothing to retry: sleep until a
                // job is scheduled (a salvage failed) rather than looking
                // every half minute. One owed is tried a half minute apart.
                if after.is_empty() {
                    jobs_changed.borrow_and_update();
                    let owed = host
                        .inner
                        .store
                        .pending_sync_jobs("recovery", "", 1)
                        .map_or(true, |jobs| !jobs.is_empty());
                    if !owed {
                        if jobs_changed.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                let jobs = host
                    .inner
                    .store
                    .pending_sync_jobs("recovery", &after, 1)
                    .unwrap_or_default();
                let Some(chat) = jobs.into_iter().next() else {
                    after.clear();
                    continue;
                };
                after = chat.clone();
                let version = host
                    .inner
                    .store
                    .sync_job_version(&chat, "recovery")
                    .ok()
                    .flatten();
                if host.salvage_chat_transcript(&chat).await.is_ok() {
                    if let Some(version) = version {
                        let _ = host
                            .inner
                            .store
                            .complete_sync_job(&chat, "recovery", version);
                    }
                }
            }
        });
    }

    async fn salvage_chat_transcript(&self, chat_id: &str) -> Result<(), String> {
        // Inspection must not register a handle or start sync. A healthy
        // history used to open one room per journal during every boot.
        let synced = self.edge_for_chat_id(chat_id).is_some();
        let stored = self
            .inner
            .store
            .load_snapshot_with_cursor(chat_id)
            .map_err(|e| e.to_string())?;
        if let Some((bytes, _, epoch)) = &stored {
            // A pre-chat2 snapshot may be discarded by open() during adoption;
            // its entries are a recovery SOURCE, not proof the new doc is healthy.
            if *epoch >= crate::chat2_host::CHAT2_DOC_EPOCH || !synced {
                let raw = loro::LoroDoc::new();
                raw.import(bytes).map_err(|e| e.to_string())?;
                for (_, update) in self
                    .inner
                    .store
                    .pending_chat_updates(chat_id)
                    .map_err(|e| e.to_string())?
                {
                    raw.import(&update).map_err(|e| e.to_string())?;
                }
                if !SessionDoc::from_doc(raw)
                    .read_entries()
                    .map_err(|e| e.to_string())?
                    .is_empty()
                {
                    return Ok(());
                }
            }
        }
        let rollback_id = format!("{chat_id}.pre-chat2");
        let source = self
            .inner
            .store
            .load_snapshot(&rollback_id)
            .map_err(|e| e.to_string())?
            .or_else(|| {
                stored
                    .filter(|(_, _, epoch)| *epoch < crate::chat2_host::CHAT2_DOC_EPOCH)
                    .map(|(bytes, _, _)| bytes)
            });
        let Some(bytes) = source else { return Ok(()) };
        let raw = loro::LoroDoc::new();
        raw.import(&bytes).map_err(|e| e.to_string())?;
        let fat = SessionDoc::from_doc(raw);
        let rebuilt = zeron_doc::rebuild::rebuild_thin_doc(&fat).map_err(|e| e.to_string())?;
        let entries = rebuilt.doc.read_entries().map_err(|e| e.to_string())?;
        if entries.is_empty() {
            return Ok(());
        }
        let handle = self.open(chat_id).map_err(|e| e.to_string())?;
        if synced {
            tokio::time::timeout(std::time::Duration::from_secs(90), async {
                loop {
                    if lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up()) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await
            .map_err(|_| "recovery deferred: remote history has not converged".to_string())?;
        }
        if !handle
            .doc()
            .read_entries()
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Ok(()); // transcript present — nothing lost
        }
        // Fat source: the M3 adopt's rollback copy on disk. (The other
        // source — the legacy s2 room — went away with the s2 client; any
        // transcript that existed only there was salvaged by earlier
        // releases or is reachable in the room's storage server-side.)
        // Thin before appending (docs/chat2-sync.md A2): full outputs are
        // parked, exactly like a seed — they survive in the rollback copy
        // saved below and the run journal.
        if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None)) {
            let _ = self.inner.store.save_snapshot(&rollback_id, &bytes);
        }
        // Re-check emptiness at the last instant: a run that started during
        // the room fetch must not get history interleaved under it.
        let _drain = handle.drain_lock.lock().await;
        let _import = lock(&handle.transcript_import);
        if Arc::strong_count(&handle.doc) > 1
            || !handle
                .doc()
                .read_entries()
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            return Err("doc gained entries mid-salvage; aborted".into());
        }
        for entry in &entries {
            handle
                .doc()
                .push_message(entry)
                .map_err(|e| e.to_string())?;
        }
        tracing::info!(chat = %chat_id, entries = entries.len(),
            "transcript salvaged into chat2 lineage");
        Ok(())
    }

    /// chat2 host duties on the doc-quiesce tick (docs/chat2-sync.md C3):
    /// - threshold checkpoint: when the room's row log passes 512KB or 200
    ///   rows, post a full checkpoint so cold readers load one compact blob
    ///   instead of replaying the log (the alert-shaped growth bound);
    /// - tail sidecar: publish the last-64 transcript JSON for thin/instant
    ///   readers (the iOS fallback path).
    async fn chat2_maintenance(&self, handle: &Arc<ChatDocHandle>) {
        if handle.retired.load(Ordering::Relaxed) {
            return;
        }
        // Relaying: no stored rows to trim. A device-hosted chat isn't stored at
        // all, and a Cloud host's checkpoints follow their own policy.
        if lock(&handle.relay)
            .as_ref()
            .is_some_and(|state| state.relaying())
        {
            return;
        }
        let stats = match &*lock(&handle.chat2) {
            Some(client) => client.stats(),
            None => return,
        };
        let Some(edge) = self.edge_for_chat_id(&handle.chat_id) else {
            return;
        };
        let chat_id = handle.chat_id.clone();
        // A whale's last 64 joined messages can still contain its entire
        // history. Materialization/encoding must not occupy a network worker.
        let doc = handle.doc.clone();
        let body = tokio::task::spawn_blocking(move || {
            let tail =
                zeron_doc::materialize_tail(&doc, now_ms(), zeron_doc::TAIL_MESSAGE_COUNT).ok()?;
            serde_json::to_vec(&tail).ok()
        })
        .await
        .ok()
        .flatten();
        if let Some(body) = body {
            let http = edge
                .http()
                .cloned()
                .unwrap_or_else(|| self.inner.http.clone());
            let edge_tail = edge.clone();
            let chat = chat_id.clone();
            self.spawn_worker(async move {
                let Ok(bearer) = edge_tail.bearer().await else {
                    return;
                };
                let url = format!(
                    "{}/chat2/{}/tail",
                    edge_tail.url.trim_end_matches('/'),
                    chat
                );
                let Ok(_permit) = zeron_sync::budget::shared()
                    .http(zeron_sync::budget::Priority::Background)
                    .await
                else {
                    return;
                };
                let _ = http
                    .put(&url)
                    .bearer_auth(&bearer)
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await;
            });
        }
        // Threshold checkpoint, one in flight at a time (review H1).
        let snapshot = handle.snapshot_bytes.load(Ordering::Relaxed).max(
            handle
                .persistence
                .as_ref()
                .map_or(0, |p| p.snapshot_bytes()),
        );
        if !threshold_checkpoint_due(stats.row_bytes, stats.row_count, snapshot as u64) {
            return;
        }
        self.spawn_chat2_checkpoint(handle, "threshold");
    }

    /// POST a full checkpoint for a chat2 room (one in flight per handle).
    /// Callers: the quiesce-tick threshold above, and the client recovery
    /// events (`ServerReset` — a wiped room needs a seed checkpoint or every
    /// fresh reader sees only post-reset rows; `PushRejected` — the rejected
    /// ops reach peers only through a checkpoint).
    fn spawn_chat2_checkpoint(&self, handle: &Arc<ChatDocHandle>, reason: &'static str) {
        if self.inner.edge_disconnected.load(Ordering::Acquire) {
            return;
        }
        let Some(edge) = self.edge_for_chat_id(&handle.chat_id) else {
            return;
        };
        // On a relayed chat only its host stores a checkpoint: a viewer's is behind
        // the host's as often as not, and the room may hold nothing else.
        if let Some(workspace) = self.workspace()
            && let Ok(Some(chat)) = workspace.chat(&handle.chat_id)
            && !relay::posts_checkpoint(
                reason,
                chat.room_gen.unwrap_or(1),
                workspace.is_host(&handle.chat_id),
            )
        {
            return;
        }
        // A relaying host's socket closes when idle, and it still owes checkpoints.
        let relay_state = lock(&handle.relay).clone();
        // So does a build with the layer off, healing what one with it on left.
        let relay_era = reason.starts_with("relay-")
            || relay_state.as_ref().is_some_and(|state| state.relaying());
        let stats = match &*lock(&handle.chat2) {
            Some(client) => client.stats(),
            None if relay_era => Default::default(),
            None => return,
        };
        let chat_id = handle.chat_id.clone();
        // A checkpoint can be all the room holds. A doc that hasn't caught up may
        // have less than what it would replace.
        if relay_era
            && let Some(state) = &relay_state
            && (!state.checkpoint_may_run() || !state.caught_up() || state.refused_as_too_large())
        {
            return;
        }
        if handle
            .checkpointing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let in_flight = handle.checkpointing.clone();
        let publication_store = self.inner.store.clone();
        let snapshot_doc = handle.doc.clone();
        // A relay-era checkpoint prunes nothing: stored rows stay where they are.
        // Sampled before the export below, so a mode change after this makes the
        // result too old to count as the checkpoint that change owes.
        let at_floor = relay_era;
        let seq_covered = if at_floor {
            stats.seq_floor
        } else {
            stats.cursor
        };
        let mode_epoch = relay_state.as_ref().map_or(0, |state| state.mode_epoch());
        let http = edge
            .http()
            .cloned()
            .unwrap_or_else(|| self.inner.http.clone());
        let weak_note = Arc::downgrade(handle);
        let relay_host = self.clone();
        let reset = ResetFlag(in_flight);
        self.spawn_worker(async move {
            let _reset = reset;
            // A heal the room's stored checkpoint already covers needs no upload: a
            // host back from a legacy hold that relayed nothing since its last
            // checkpoint would otherwise send the whole chat again for each old reader.
            if reason == relay::HEAL_REASON
                && let Some(state) = &relay_state
                && let Some(version) = state.heal_claim()
                && let Ok(bearer) = edge.bearer().await
            {
                let answer = crate::chat2_checkpoint::post_heal_claim(&http, &edge.url, &chat_id, &bearer, &version.encode()).await;
                state.heal_claim_answered(answer, mode_epoch);
                if answer == crate::chat2_checkpoint::HealClaim::Healed {
                    tracing::info!(chat = %chat_id, "chat2 heal: the room's checkpoint already covers it; nothing sent");
                    return;
                }
            }
            let store = publication_store.clone();
            let chat = chat_id.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                let rejected = store.rejected_chat_updates(&chat).unwrap_or_default();
                let snapshot = snapshot_doc.export_snapshot().ok()?;
                let frontier = loro::LoroDoc::decode_import_blob_meta(&snapshot, true).ok()?.partial_end_vv.encode();
                let vv = loro::VersionVector::decode(&frontier).ok()?;
                let covered_rejections: Vec<String> = rejected.into_iter().filter_map(|(id, bytes)| {
                    loro::LoroDoc::decode_import_blob_meta(&bytes, true).ok()
                        .filter(|m| vv.includes_vv(&m.partial_end_vv)).map(|_| id)
                }).collect();
                Some((snapshot, frontier, covered_rejections))
            }).await;
            let Ok(Some((snapshot, frontier, covered_rejections))) = prepared else {
                return;
            };
            // The room refuses it, and only after receiving all of it: a chat past the
            // limit sent that much on every retry.
            if !checkpoint_fits(snapshot.len()) {
                tracing::warn!(chat = %chat_id, bytes = snapshot.len(), reason, "chat2 checkpoint too big for the room; not sent");
                if let Some(state) = &relay_state {
                    state.checkpoint_refused(413, "", None);
                }
                return;
            }

            let Ok(bearer) = edge.bearer().await else {
                return;
            };
            // The relay's flags go with the commit, whole or in parts.
            let commit_flags = format!(
                "{}{}",
                if at_floor { "&atFloor=1" } else { "" },
                if reason == relay::HEAL_REASON { "&heal=1" } else { "" }
            );
            let Ok(_permit) = zeron_sync::budget::shared().http(zeron_sync::budget::Priority::Background).await else {
                return;
            };
            let size = snapshot.len() as u64;
            let frontier_sent = frontier.clone();
            let parts = chat2_checkpoint_parts(snapshot.len());
            match post_chat2_checkpoint(&http, &edge.url, &chat_id, &bearer, seq_covered, &frontier, &commit_flags, snapshot).await {
                Ok(()) => {
                    tracing::info!(chat = %chat_id, seq_covered, reason, size, parts, "chat2 checkpoint posted");
                    if let Some(state) = &relay_state
                        && let Ok(version) = loro::VersionVector::decode(&frontier_sent)
                    {
                        state.checkpoint_landed(version, reason, mode_epoch);
                    }
                    if relay_state.is_none() && reason == relay::HEAL_REASON {
                        relay_host.finish_rollback_heal(&chat_id);
                    }
                    for batch_id in &covered_rejections {
                        if let Err(err) = publication_store.acknowledge_chat_update(&chat_id,batch_id) {
                            tracing::warn!(%err, "chat2: checkpoint obligation retirement failed; will retry");
                        }
                    }

                    if !at_floor
                        && let Some(handle) = weak_note.upgrade()
                        && let Some(client) = &*lock(&handle.chat2)
                    {
                        client.note_checkpoint(seq_covered, size);
                    }
                }
                Err(CheckpointPost::Rejected(status, body)) => {
                    tracing::warn!(chat = %chat_id, status, %body, size, parts, "chat2 checkpoint rejected");
                    if let Some(state) = &relay_state {
                        state.checkpoint_failed();
                        state.checkpoint_refused(status, &body, weak_note.upgrade().as_deref());
                    }
                }
                Err(CheckpointPost::Failed(err)) => {
                    tracing::warn!(chat = %chat_id, error = %err, size, parts, "chat2 checkpoint POST failed");
                    if let Some(state) = &relay_state {
                        state.checkpoint_failed();
                    }
                }
            }
        });
    }

    /// LRU eviction: while the warm set exceeds [`WARM_DOC_CAP`] or the
    /// resident estimate exceeds `DOC_LRU_BYTE_BUDGET`, close the
    /// least-recently-touched unpinned docs. Pinned (never evicted):
    /// - watched docs (`messages_tx` has receivers — a UI transcript);
    /// - docs with a live writer (`Arc<SessionDoc>` held outside the handle —
    ///   a run streaming into it);
    /// - host-side docs with pending commands (the executor owes them work).
    ///
    /// Eviction flushes a final snapshot, so reopen loses nothing; missed
    /// remote updates re-arrive through the room join's VV backfill.
    ///
    /// True when the warm set is still over budget: every doc that could
    /// close was pinned, so the dispatcher retries while that lasts.
    fn evict_over_budget(&self) -> bool {
        // Do not let a cold reopen race the retiring handle's final flush.
        let _opening = lock(&self.inner.opening);
        let mut by_age: Vec<(i64, String)> = {
            let handles = lock(&self.inner.handles);
            handles
                .values()
                .map(|h| (h.last_access.load(Ordering::Relaxed), h.chat_id.clone()))
                .collect()
        };
        by_age.sort_unstable();
        for (_, chat_id) in by_age {
            let (count, estimate) = {
                let handles = lock(&self.inner.handles);
                (
                    handles.len(),
                    handles
                        .values()
                        .map(|h| h.resident_estimate())
                        .sum::<usize>(),
                )
            };
            if count <= WARM_DOC_CAP && estimate <= zeron_doc::DOC_LRU_BYTE_BUDGET {
                return false;
            }
            let evicted = {
                let mut handles = lock(&self.inner.handles);
                match handles.get(&chat_id) {
                    Some(handle) if !self.pinned(handle) && Arc::strong_count(handle) == 1 => {
                        handles.remove(&chat_id)
                    }
                    _ => None,
                }
            };
            if let Some(handle) = evicted {
                // Final flush outside the map lock; ≤1s of changes could be
                // pending in the snapshot debounce.
                self.save_snapshot_compacted(&handle);
                tracing::debug!(chat = %handle.chat_id, "doc evicted (LRU)");
            }
        }
        let handles = lock(&self.inner.handles);
        handles.len() > WARM_DOC_CAP
            || handles
                .values()
                .map(|h| h.resident_estimate())
                .sum::<usize>()
                > zeron_doc::DOC_LRU_BYTE_BUDGET
    }

    /// Seed-specific activity gate: a live WRITER (a run's doc ref) or
    /// pending host commands block a seed — watchers do NOT. Pure readers
    /// cannot lose writes, and the flip drops the handle so their streams
    /// end and resubscribe onto the chat2 adopt path. `pinned()` below keeps
    /// counting watchers for EVICTION, where a watched doc must stay
    /// resident. (Watcher-pinned seeds made "open a chat to look at it"
    /// self-defeating: the act of viewing blocked its own migration.)
    fn seed_blocked(&self, handle: &Arc<ChatDocHandle>) -> bool {
        if Arc::strong_count(&handle.doc) > 1 {
            return true;
        }
        if self.is_host(&handle.chat_id) {
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            match handle.doc.read_commands() {
                Ok(commands) => commands
                    .iter()
                    .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id)),
                // Unreadable ledger: never flip blind.
                Err(_) => true,
            }
        } else {
            false
        }
    }

    fn pinned(&self, handle: &Arc<ChatDocHandle>) -> bool {
        if handle.sync_started.load(Ordering::Acquire) {
            return true;
        }
        // Durable batches may outlive this handle. Only failed disk writes
        // require retaining the in-memory copy until persistence recovers.
        if handle.publication_failed.load(Ordering::Acquire) {
            return true;
        }
        if handle.messages_tx.receiver_count() > 0 || handle.queue_tx.receiver_count() > 0 {
            return true;
        }
        if !handle.relay_lets_socket_close() {
            return true;
        }
        // The handle itself holds one doc ref; more means a live writer.
        if Arc::strong_count(&handle.doc) > 1 {
            return true;
        }
        if self.is_host(&handle.chat_id) {
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            match handle.doc.read_commands() {
                Ok(commands) => commands
                    .iter()
                    .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id)),
                // Unreadable ledger: keep the doc, never evict blind.
                Err(_) => true,
            }
        } else {
            false
        }
    }

    /// Probe every open chat's room (window-focus liveness sweep). Each
    /// room ignores the hint unless it has been broadcast-quiet ≥30s.
    pub fn probe_open_chats(&self) {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            // chat2 rooms verify liveness on user signals — a
            // deaf-but-ponging DO otherwise freezes a watched transcript
            // for the whole background probe quiet window.
            if let Some(chat2) = lock(&handle.chat2).as_ref() {
                chat2.probe();
            }
        }
    }

    /// Window-focus fast path: one cheap HTTP probe of the edge decides
    /// whether to un-park every reconnect backoff NOW (success → online
    /// event → immediate redials with fresh backoff) or to leave them
    /// backing off (failure — a dial can't succeed either, so don't burn
    /// the attempt). Recovery rides the "user looked at the app" event
    /// instead of timer luck.
    pub fn probe_edge_reachability(&self) {
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let url = format!("{}/health", edge.url.trim_end_matches('/'));
        let http = edge
            .http()
            .cloned()
            .unwrap_or_else(|| self.inner.http.clone());
        self.spawn_worker_on(&runtime, async move {
            let res = http
                .get(&url)
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await;
            if let Ok(res) = res
                && res.status().is_success()
            {
                zeron_sync::wake::notify_online();
            }
        });
    }

    /// The in-flight queued-attachment transfer set: current entries first,
    /// then a fresh snapshot per landed chunk (see `push_attachments`).
    pub fn watch_transfers(&self) -> watch::Receiver<Vec<zeron_proto::TransferProgress>> {
        self.inner.transfers.subscribe()
    }

    /// Publish one transfer's progress (upserted by uploadId).
    fn transfer_progress_set(&self, upload_id: &str, file_name: &str, done: u64, total: u64) {
        self.inner.transfers.send_modify(|list| {
            match list.iter_mut().find(|t| t.upload_id == upload_id) {
                Some(t) => {
                    t.done = done;
                    t.total = total;
                }
                None => list.push(zeron_proto::TransferProgress {
                    upload_id: upload_id.to_string(),
                    file_name: file_name.to_string(),
                    done,
                    total,
                }),
            }
        });
    }

    /// Retire a transfer's progress entry (commit landed, or the attempt
    /// failed and the retry will re-publish).
    fn transfer_progress_clear(&self, upload_id: &str) {
        self.inner.transfers.send_modify(|list| {
            list.retain(|t| t.upload_id != upload_id);
        });
    }

    /// The connectivity stream: current posture first, then every change.
    /// Lazily starts a monitor — a recompute over in-memory stats (atomics +
    /// small locks), published only when the value changes: every second
    /// while it's changing, degraded or timing a degradation's grace, and
    /// every [`CONNECTIVITY_STEADY`] once it has held healthy (or local) for
    /// a few seconds, so a settled engine isn't woken each second to find
    /// nothing changed. The retry countdown renders client-side from
    /// `retry_at_ms`, so quiet periods emit nothing at all.
    pub fn watch_connectivity(&self) -> watch::Receiver<zeron_proto::Connectivity> {
        let tx = self
            .inner
            .connectivity
            .get_or_init(|| watch::channel(self.compute_connectivity()).0);
        let rx = tx.subscribe();
        if !self.inner.connectivity_started.swap(true, Ordering::SeqCst)
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let host = self.clone();
            self.spawn_worker(async move {
                let mut held = 0u32;
                loop {
                    // A local profile's posture is the default for good
                    // (`compute_connectivity`): nothing to look at, once its
                    // workspace (no edge either) is wired.
                    if !host.edge_expected() {
                        if host.inner.workspace.get().is_some() {
                            std::future::pending::<()>().await;
                        }
                        host.inner.workspace_wired.notified().await;
                        continue;
                    }
                    if held >= CONNECTIVITY_SETTLE_TICKS {
                        // Settled: on the beat grid, with the sockets' pings
                        // (`zeron_sync::wake`), so it wakes the engine with
                        // them rather than between.
                        tokio::time::sleep_until(zeron_sync::wake::next_beat(CONNECTIVITY_STEADY))
                            .await;
                    } else {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                    let next = host.compute_connectivity();
                    let healthy = connectivity_healthy(&next);
                    let changed = host.inner.connectivity.get().is_some_and(|tx| {
                        tx.send_if_modified(|cur| {
                            if *cur == next {
                                false
                            } else {
                                *cur = next;
                                true
                            }
                        })
                    });
                    let timing = lock(&host.inner.connectivity_grace).timing();
                    held = if changed || timing || !healthy {
                        0
                    } else {
                        held.saturating_add(1)
                    };
                }
            });
        }
        rx
    }

    /// One snapshot of the edge posture: OS path status beats registry-room
    /// state beats per-chat rooms. `Disabled` (the default) = local profile.
    ///
    /// Degradation is HYSTERETIC (v0.2.12 feedback): a room mid-join, an
    /// idle link waking for a send, or a navigation-triggered dial all read
    /// "disconnected" for a few hundred ms on a healthy network — surfacing
    /// those flashed amber warnings and "Queued" badges at every chat
    /// switch. Raw degradation must persist [`DEGRADE_GRACE`] before it is
    /// reported; recovery reports instantly.
    /// Whether this engine syncs through an edge (signed in): otherwise its
    /// connectivity is the local profile's, always the default.
    fn edge_expected(&self) -> bool {
        self.inner.config.edge.is_some() || self.workspace().is_some_and(|w| w.edge_expected())
    }

    fn compute_connectivity(&self) -> zeron_proto::Connectivity {
        use zeron_proto::{ChatConnectivity, Connectivity, ConnectivityState};
        let workspace = self.workspace();
        if !self.edge_expected() {
            return Connectivity::default();
        }
        let now = std::time::Instant::now();
        let mut handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        handles.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
        let mut grace = lock(&self.inner.connectivity_grace);
        grace.retain_chats(|id| handles.iter().any(|handle| handle.chat_id == id));
        let chats = handles
            .into_iter()
            .map(|handle| {
                let snapshot = ChatConnectionSnapshot::read(&handle);
                let stats = snapshot.stats.unwrap_or_default();
                // An idle chat deliberately has no room. Clear any previous
                // timer so selecting it starts a fresh grace window.
                let connected = !grace.degraded(
                    GraceKey::Chat(&handle.chat_id),
                    snapshot.sync_expected() && !stats.connected,
                    now,
                );
                ChatConnectivity {
                    sync_state: self.chat_sync_state_for_handle(&handle, &snapshot),
                    chat_id: handle.chat_id.clone(),
                    connected,
                    delivery_live: snapshot.delivery_live,
                    pending_pushes: stats.pending_pushes,
                }
            })
            .collect();
        let reconnect = workspace.as_ref().and_then(|w| w.reconnect_state());
        let registry_connected = workspace
            .as_ref()
            .and_then(|w| w.sync_status())
            .is_some_and(|s| s.connected);
        let path_offline =
            grace.degraded(GraceKey::OsPath, zeron_sync::wake::path_is_offline(), now);
        let registry_down = grace.degraded(GraceKey::Registry, !registry_connected, now);
        let (state, retry_at_ms, last_failure) = if path_offline {
            (
                ConnectivityState::Offline,
                0,
                reconnect.and_then(|r| r.last_failure),
            )
        } else if !registry_down {
            (ConnectivityState::Connected, 0, None)
        } else {
            let reconnect = reconnect.unwrap_or_default();
            (
                ConnectivityState::Reconnecting,
                reconnect.retry_at_ms,
                reconnect.last_failure,
            )
        };
        Connectivity {
            state,
            retry_at_ms,
            last_failure,
            chats,
        }
    }

    pub fn chat_sync_state(&self, chat_id: &str) -> zeron_proto::ChatSyncState {
        use zeron_proto::ChatSyncState as S;
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        let Some(handle) = handle else {
            return S::Local;
        };
        let snapshot = ChatConnectionSnapshot::read(&handle);
        self.chat_sync_state_for_handle(&handle, &snapshot)
    }

    fn chat_sync_state_for_handle(
        &self,
        handle: &ChatDocHandle,
        snapshot: &ChatConnectionSnapshot,
    ) -> zeron_proto::ChatSyncState {
        use zeron_proto::ChatSyncState as S;
        if handle.publication_failed.load(Ordering::Acquire) {
            return S::StorageError;
        }
        if self.edge_for_chat_id(&handle.chat_id).is_none() {
            return S::Local;
        }
        if !snapshot.sync_started {
            return if snapshot.sync_requested {
                S::Waiting
            } else {
                S::Local
            };
        }
        match snapshot.stats {
            Some(stats) if snapshot.delivery_live && stats.pending_pushes == 0 => S::Synced,
            Some(_) if !snapshot.delivery_live && zeron_sync::wake::path_is_offline() => S::Offline,
            _ => S::Connecting,
        }
    }

    pub fn sync_resources(&self) -> serde_json::Value {
        let handles = lock(&self.inner.handles);
        let mut reasons =
            serde_json::json!({"views":0,"writers":0,"storageFailures":0,"connections":0});
        let mut waiting = 0usize;
        let mut oldest = 0i64;
        for h in handles.values() {
            if h.messages_tx.receiver_count() > 0 || h.queue_tx.receiver_count() > 0 {
                reasons["views"] = (reasons["views"].as_u64().unwrap() + 1).into();
            }
            if h.writers.load(Ordering::Acquire) > 0 {
                reasons["writers"] = (reasons["writers"].as_u64().unwrap() + 1).into();
            }
            if h.publication_failed.load(Ordering::Acquire) {
                reasons["storageFailures"] =
                    (reasons["storageFailures"].as_u64().unwrap() + 1).into();
            }
            if h.sync_started.load(Ordering::Acquire) {
                reasons["connections"] = (reasons["connections"].as_u64().unwrap() + 1).into();
            } else if h.sync_requested.load(Ordering::Acquire) {
                waiting += 1;
                oldest = oldest.max(now_ms() - h.last_access.load(Ordering::Relaxed));
            }
        }
        #[cfg(target_os = "linux")]
        let open_fds = std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|fds| fds.count());
        #[cfg(not(target_os = "linux"))]
        let open_fds: Option<usize> = None;
        #[cfg(unix)]
        let fd_limit = unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            (libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0).then_some(limit.rlim_cur as u64)
        };
        #[cfg(not(unix))]
        let fd_limit: Option<u64> = None;
        serde_json::json!({
            "budget": zeron_sync::budget::shared().stats(),
            "activeClientLimit": ACTIVE_SYNC_CAP,
            "openDocuments": handles.len(), "waitingDocuments": waiting,
            "documentLoads": self.inner.document_loads.load(Ordering::Relaxed),
            "oldestWaitingAccessAgeMs": oldest, "retainedBy": reasons,
            "openFileDescriptors": open_fds, "fileDescriptorLimit": fd_limit,
            "durable": self.inner.store.sync_work_counts().ok().map(|(batches, jobs)| serde_json::json!({"pendingBatches": batches, "pendingJobs": jobs})),
        })
    }

    /// Per-open-chat room introspection for SyncStatus / `zeron sync`.
    /// `None` room = still dialing (join retry loop) or edge-less.
    pub fn sync_statuses(&self) -> Vec<(String, Option<zeron_sync::ChatStatsSnapshot>)> {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        let mut rows: Vec<(String, Option<zeron_sync::ChatStatsSnapshot>)> = handles
            .iter()
            .map(|h| {
                (
                    h.chat_id.clone(),
                    lock(&h.chat2).as_ref().map(|client| client.stats()),
                )
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    /// Remove one of the person's messages from this chat's transcript. Only a
    /// `User` entry goes: the person's own words, a failed send's copy once it
    /// reached the doc. An assistant or machinery entry belongs to the run
    /// that wrote it, and is settled or deleted with the chat. The removal is
    /// a normal doc change (the transcript watch sends its `remove`, sync
    /// carries it as a Loro list delete, and the saved snapshot keeps it).
    pub fn delete_message(&self, chat_id: &str, message_id: &str) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        let entries = handle.doc.read_entries_shared()?;
        let Some(entry) = entries.iter().find(|entry| entry.id == message_id) else {
            return Ok(false);
        };
        if entry.role != MessageRole::User {
            return Err(EngineError::Other(
                "only the person's messages can be deleted".into(),
            ));
        }
        let removed = handle.doc.remove_message(message_id)?.is_some();
        if removed {
            handle.publish_messages();
        }
        Ok(removed)
    }

    /// Drop a chat's doc unconditionally and delete its local snapshot — the
    /// chat is gone (DeleteChat / DeleteSpace cascade). Watchers see the
    /// stream end; a racing writer keeps its orphaned doc until the run ends.
    pub fn purge_chat(&self, chat_id: &str) {
        let removed = lock(&self.inner.handles).remove(chat_id);
        drop(removed);
        if let Err(err) = self.inner.store.delete_snapshot(chat_id) {
            tracing::warn!(chat = %chat_id, error = %err, "snapshot delete failed");
        }
    }

    /// Composer path: append an immutable pending command entry (rule 1). Durable by
    /// construction — the change subscription kicks the drain, so a local host executes
    /// immediately and an offline doc simply holds the entry until it syncs.
    pub fn queue_command(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String, EngineError> {
        self.queue_command_with_transfers(chat_id, payload, Vec::new())
    }

    /// [`Self::queue_command`] plus queued-attachment transfers: the command's
    /// `pending://` refs name bytes already committed to THIS device's uploads
    /// dir; when another device hosts the chat, a background task pushes them
    /// over the peer link (retry until they land) while the command is
    /// already durably queued. The send is a local write — attachment bytes
    /// chase it, never gate it (2026-08-19 incident).
    /// The question (or approval) `chat_id` waits on, latest first: its
    /// request id, or `None` when nothing waits.
    pub(crate) fn pending_input(&self, chat_id: &str) -> Result<Option<String>, EngineError> {
        let handle = self.open(chat_id)?;
        let entries = handle.doc.read_entries_shared()?;
        Ok(entries
            .iter()
            .rev()
            .flat_map(|e| e.parts.iter().rev())
            .find_map(|part| match part {
                zeron_doc::MessagePart::Input {
                    request_id,
                    resolved: false,
                    ..
                } => Some(request_id.clone()),
            _ => None,
        }))
    }

    /// Record who sent message (or queued row) `id` of `chat_id`, beside
    /// its transcript (`SessionDoc::sent_by`; synced with the chat, shown
    /// nowhere).
    pub(crate) fn mark_sent_by(
        &self,
        chat_id: &str,
        id: &str,
        by: serde_json::Value,
    ) -> Result<(), EngineError> {
        self.open(chat_id)?.doc.mark_sent_by(id, by)?;
        Ok(())
    }

    pub fn queue_command_with_transfers(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        tracing::debug!(target: "first_word", chat = %chat_id, "queue command");
        let handle = self.open(chat_id)?;
        // A chat hosted on Cloud: the bytes go to the edge's store first, and
        // the message enters the chat only once they're there.
        if matches!(
            payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        ) && let Some(id) = self.hold_if_needed(chat_id, &payload, &transfers)?
        {
            self.unarchive_on_send(chat_id);
            return Ok(id);
        }
        let id = new_id();
        let now = now_ms();
        let based_on = handle
            .doc
            .read_entries_shared()?
            .last()
            .map(|m| CommandBasedOn {
            turn_id: Some(m.id.clone()),
            frontier: None,
        });
        let is_message = matches!(
            payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        );
        let entry = SessionCommandEntry {
            id: id.clone(),
            payload,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: now,
            based_on,
            expires_at: Some(now + self.command_ttl(chat_id)),
            status: SessionCommandStatus::Pending,
            resolution: None,
        };
        handle.doc.queue_command(&entry)?;
        // Sending a message revives an archived chat: the user is acting in it
        // again, so the LWW row flips back to active on every device. Best-
        // effort — the command itself is durable regardless.
        if is_message {
            self.unarchive_on_send(chat_id);
            // A follow-up that lands in a bot thread's chat is a new turn in
            // that thread (issue #409): a row that already settled reopens
            // here, under the message the send just wrote, so the supervisor
            // watches the turn and reports its answer rather than leaving the
            // thread Done and the bot unwoken. Only a `Run` reopens here — a
            // `Steer` is for a live turn, and one that has to become a new turn
            // is reopened where it executes. A message an earlier Stop will
            // cancel is not a turn, and does not reopen anything.
            if self.cancelled_by_stop(&handle, &entry).is_none()
                && let SessionCommandPayload::Run {
                    message_id,
                    request,
                } = &entry.payload
                && !Self::prompt_is_notice(&request.prompt)
            {
                self.reopen_thread(chat_id, message_id);
            }
        }
        // The cold host must discover the command even after its room rows
        // are ACKed. Persist that wake independently and recover it on restart.
        self.nudge_remote_host(chat_id);
        self.spawn_command_delivery(chat_id, entry, transfers);
        Ok(id)
    }

    /// A turn is starting in a chat that is a bot thread's child (issue #409):
    /// the thread's row reopens under the turn's own message id. A chat that is
    /// no thread at all, and one already open, is left alone
    /// ([`crate::bot_threads::BotThreads::reopen`]). Called where a `Run` or
    /// `Steer` executes (and where a held send is released), so a send whose
    /// host is another device is covered where the command lands as well as
    /// where it was written — reopening is idempotent.
    pub(crate) fn reopen_thread_for_turn(&self, chat_id: &str, payload: &SessionCommandPayload) {
        if Self::payload_is_notice(payload) {
            // A notice is not a follow-up: a settled thread stays settled, so
            // an acknowledgement cannot reopen work or come back as a result
            // (issue #593). #409's follow-up is an ordinary message.
            return;
        }
        let message_id = match payload {
            SessionCommandPayload::Run { message_id, .. } => message_id,
            SessionCommandPayload::Steer {
                message_id: Some(message_id),
                ..
            } => message_id,
            _ => return,
        };
        self.reopen_thread(chat_id, message_id);
    }

    /// Whether a command's prompt is a one-way notice, as its routing header
    /// says ([`zeron_proto::agent_messages::AgentMessageKind::Notice`]).
    fn payload_is_notice(payload: &SessionCommandPayload) -> bool {
        match payload {
            SessionCommandPayload::Run { request, .. } => Self::prompt_is_notice(&request.prompt),
            SessionCommandPayload::Steer { prompt, .. } => Self::prompt_is_notice(prompt),
            _ => false,
        }
    }

    fn prompt_is_notice(prompt: &str) -> bool {
        zeron_proto::agent_messages::agent_message_kind(prompt)
            == Some(zeron_proto::agent_messages::AgentMessageKind::Notice)
    }

    /// A new turn starts in `chat_id` under `message_id`: a settled bot
    /// thread's row reopens there. No thread, or one already open: nothing.
    pub(crate) fn reopen_thread(&self, chat_id: &str, message_id: &str) {
        if let Some(threads) = self.bot_threads() {
            threads.reopen(chat_id, message_id);
        }
    }

    /// A send revives an archived chat on every device (best-effort).
    fn unarchive_on_send(&self, chat_id: &str) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        match workspace.chat(chat_id) {
            Ok(Some(chat)) if chat.archived => {
                if let Err(err) = workspace.set_chat_archived(chat_id, false) {
                    tracing::warn!(chat = %chat_id, error = %err, "unarchive on send failed");
                }
            }
            _ => {}
        }
    }

    /// Hold a message for later: append it to the doc's queue. Any device may
    /// write here (unlike `messages`), and the change subscription kicks
    /// [`Self::drain_queue`], so a queue that lands while the agent is already
    /// idle goes straight out instead of waiting for a turn that never comes.
    pub fn queue_message(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_behavior(chat_id, text, attachments, false)
    }

    /// Append a message while preserving the submitter's active-turn policy
    /// on the synchronized row. This matters when another device hosts the
    /// chat: the host, not the submitting UI, decides when to drain it.
    pub fn queue_message_with_behavior(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String, EngineError> {
        self.queue_message_with_transfers(chat_id, text, attachments, hold_for_turn_end, Vec::new())
    }

    /// [`Self::queue_message_with_behavior`] plus the row's `pending://` bytes,
    /// already committed to THIS device's uploads dir: a Cloud-hosted chat's
    /// row waits until they're in the edge's store, like a command does.
    pub fn queue_message_with_transfers(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            None,
        )
    }

    /// [`Self::queue_message_with_transfers`] plus an optional `ChatConfig`
    /// selected when the message was queued (e.g., switching provider or model
    /// while the previous turn is still running).
    pub fn queue_message_with_config(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<zeron_proto::ChatConfig>,
    ) -> Result<String, EngineError> {
        let handle = self.open(chat_id)?;
        let id = new_id();
        let item = QueuedMessage {
            id: id.clone(),
            text: queued_row_text(text, !attachments.is_empty()).to_string(),
            attachments,
            hold_for_turn_end,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config,
        };
        if self.hold_row_if_needed(chat_id, &item, &transfers)? {
            self.unarchive_on_send(chat_id);
            return Ok(id);
        }
        handle.doc.push_queued(&item)?;
        handle.publish_queue();
        self.spawn_row_transfers(chat_id, transfers);
        // Same reasoning as a command: the user is acting in this chat again.
        self.unarchive_on_send(chat_id);
        self.nudge_remote_host(chat_id);
        Ok(id)
    }

    /// Retype a queued message. Empty text deletes the row — emptying the box
    /// is how you say "drop it". `false` when the row is already gone.
    pub fn update_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        let changed = handle.doc.set_queued_text(id, text, now_ms())?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    /// Reorder a queued message (drag, or the up/down buttons).
    pub fn move_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        to_index: usize,
    ) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        let changed = handle.doc.move_queued(id, to_index)?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    /// Cancel one queued message at the chat host. Removal shares the same
    /// lock as automatic and explicit delivery, so the acknowledgement is the
    /// linearization point: `true` guarantees this host did not take the row.
    pub async fn remove_queued_message(
        &self,
        chat_id: &str,
        id: &str,
    ) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let removed = handle.doc.remove_queued(id)?;
        if removed {
            handle.publish_queue();
        }
        Ok(removed)
    }

    /// Acquire the host-side right to edit one queued row. This operation and
    /// every queue take share `drain_lock`, making the ACK the linearization
    /// point: after Acquired the row cannot race into the agent.
    pub async fn begin_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        owner_device_id: &str,
        owner_instance_id: &str,
    ) -> Result<BeginQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(BeginQueueEditOutcome::Missing);
        };
        // The same editor asking again (its Acquired reply was lost to a
        // dropped app socket, or it reopened the chat) takes its own lease
        // over: refusing it locked a person out of their own message for a
        // whole lease, told it was "being edited on another device".
        if let Some(QueueDeliveryGate::Editing {
            owner_device_id: held_device,
            owner_instance_id: held_instance,
            expires_at_ms,
            ..
        }) = &item.delivery_gate
            && *expires_at_ms > now
            && !(held_device == owner_device_id && held_instance == owner_instance_id)
        {
            return Ok(BeginQueueEditOutcome::Locked {
                owner_device_id: held_device.clone(),
                expires_at_ms: *expires_at_ms,
            });
        }

        let lease_id = new_id();
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let gate = QueueDeliveryGate::Editing {
            lease_id: lease_id.clone(),
            owner_device_id: owner_device_id.to_string(),
            owner_instance_id: owner_instance_id.to_string(),
            acquired_at_ms: now,
            expires_at_ms,
            base_text_hash: queue_text_hash(&item.text),
        };
        let base_text_hash = queue_text_hash(&item.text);
        if !handle.doc.set_queued_delivery_gate(id, Some(&gate))? {
            return Ok(BeginQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        // A crash immediately after the client sees Acquired must not reopen
        // the row as sendable from a pre-lease snapshot.
        self.save_snapshot(&handle);
        self.arm_queue_edit_expiry(&handle, id, &lease_id, expires_at_ms);
        Ok(BeginQueueEditOutcome::Acquired {
            lease_id,
            text: item.text,
            attachments: item.attachments,
            base_text_hash,
            expires_at_ms,
        })
    }

    /// Extend an edit lease. An already-expired generation is never revived;
    /// it remains blocked and will be surfaced as ReviewRequired.
    pub async fn renew_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
    ) -> Result<RenewQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(RenewQueueEditOutcome::Missing);
        };
        let QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        } = item
            .delivery_gate
            .unwrap_or(QueueDeliveryGate::ReviewRequired {
                previous_lease_id: String::new(),
                owner_device_id: String::new(),
                since_ms: now,
                base_text_hash: String::new(),
            })
        else {
            return Ok(RenewQueueEditOutcome::Lost);
        };
        if current != lease_id || expires_at_ms <= now {
            if current == lease_id && expires_at_ms <= now {
                let review = QueueDeliveryGate::ReviewRequired {
                    previous_lease_id: current,
                    owner_device_id,
                    since_ms: now,
                    base_text_hash,
                };
                let _ = handle.doc.set_queued_delivery_gate(id, Some(&review));
                handle.publish_queue();
                self.save_snapshot(&handle);
            }
            return Ok(RenewQueueEditOutcome::Lost);
        }
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let renewed = QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        };
        if !handle.doc.set_queued_delivery_gate(id, Some(&renewed))? {
            return Ok(RenewQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        self.arm_queue_edit_expiry(&handle, id, lease_id, expires_at_ms);
        Ok(RenewQueueEditOutcome::Renewed { expires_at_ms })
    }

    /// Resolve an edit lease. A late finish may still resolve the matching
    /// ReviewRequired generation, but can never affect a newer lease.
    pub async fn finish_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        self.finish_queued_message_edit_with_attachments(
            chat_id,
            id,
            lease_id,
            action,
            text,
            expected_text_hash,
            None,
        )
        .await
    }

    pub async fn finish_queued_message_edit_with_attachments(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
        attachments: Option<&[String]>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        if action == FinishQueueEditAction::Commit
            && (text.is_none() || expected_text_hash.is_none())
        {
            return Err(EngineError::Other(
                "commit requires text and expectedTextHash".into(),
            ));
        }
        let handle = self.open(chat_id)?;
        let outcome = {
            let _drain = handle.drain_lock.lock().await;
            let Some(item) = handle
                .doc
                .read_queue()?
                .into_iter()
                .find(|item| item.id == id)
            else {
                return Ok(FinishQueueEditOutcome::Missing);
            };
            let (current_lease, base_text_hash) = match &item.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    base_text_hash,
                    ..
                }) => (lease_id, base_text_hash),
                Some(QueueDeliveryGate::ReviewRequired {
                    previous_lease_id,
                    base_text_hash,
                    ..
                }) => (previous_lease_id, base_text_hash),
                None => return Ok(FinishQueueEditOutcome::Lost),
            };
            if current_lease != lease_id {
                return Ok(FinishQueueEditOutcome::Lost);
            }
            if action == FinishQueueEditAction::Commit
                && (expected_text_hash != Some(base_text_hash.as_str())
                    || queue_text_hash(&item.text) != *base_text_hash)
            {
                return Ok(FinishQueueEditOutcome::Conflict {
                    current_text: item.text,
                });
            }

            let replacement = match action {
                FinishQueueEditAction::Commit => Some(queued_row_text(
                    text.unwrap_or_default(),
                    attachments.map_or(!item.attachments.is_empty(), |kept| !kept.is_empty()),
                )),
                FinishQueueEditAction::Cancel | FinishQueueEditAction::ReleaseUnchanged => None,
                FinishQueueEditAction::Discard => Some(""),
            };
            if !handle.doc.finish_queued_edit_with_attachments(
                id,
                replacement,
                if action == FinishQueueEditAction::Commit {
                    attachments
                } else {
                    None
                },
                now_ms(),
            )? {
                return Ok(FinishQueueEditOutcome::Missing);
            }
            handle.publish_queue();
            self.save_snapshot(&handle);
            match action {
                FinishQueueEditAction::Commit => FinishQueueEditOutcome::Committed,
                FinishQueueEditAction::Cancel => FinishQueueEditOutcome::Cancelled,
                FinishQueueEditAction::Discard => FinishQueueEditOutcome::Discarded,
                FinishQueueEditAction::ReleaseUnchanged => FinishQueueEditOutcome::Released,
            }
        };
        // Turn-end may already have happened while the edit was open.
        self.drain_queue(&handle).await;
        Ok(outcome)
    }

    fn arm_existing_queue_edit_expiries(&self, handle: &Arc<ChatDocHandle>) {
        let Ok(queue) = handle.doc.read_queue() else {
            return;
        };
        for item in queue {
            if let Some(QueueDeliveryGate::Editing {
                lease_id,
                expires_at_ms,
                ..
            }) = item.delivery_gate
            {
                self.arm_queue_edit_expiry(handle, &item.id, &lease_id, expires_at_ms);
            }
        }
    }

    fn arm_queue_edit_expiry(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        expires_at_ms: i64,
    ) {
        let delay_ms = expires_at_ms.saturating_sub(now_ms()).max(0) as u64;
        let host = self.clone();
        let handle = handle.clone();
        let id = id.to_string();
        let lease_id = lease_id.to_string();
        self.spawn_worker(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            host.expire_queued_message_edit(&handle, &id, &lease_id, expires_at_ms)
                .await;
        });
    }

    /// Expire exactly the lease generation that scheduled this wake. A stale
    /// timer from before a renewal observes a different deadline and no-ops;
    /// timers for other rows are completely independent.
    async fn expire_queued_message_edit(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        scheduled_expires_at_ms: i64,
    ) {
        let changed = {
            let _drain = handle.drain_lock.lock().await;
            let Ok(queue) = handle.doc.read_queue() else {
                return;
            };
            let Some(item) = queue.into_iter().find(|item| item.id == id) else {
                return;
            };
            let Some(QueueDeliveryGate::Editing {
                lease_id: current_lease_id,
                owner_device_id,
                expires_at_ms,
                base_text_hash,
                ..
            }) = item.delivery_gate
            else {
                return;
            };
            if current_lease_id != lease_id
                || expires_at_ms != scheduled_expires_at_ms
                || expires_at_ms > now_ms()
            {
                return;
            }
            let review = QueueDeliveryGate::ReviewRequired {
                previous_lease_id: current_lease_id,
                owner_device_id,
                since_ms: now_ms(),
                base_text_hash,
            };
            let Ok(changed) = handle.doc.set_queued_delivery_gate(id, Some(&review)) else {
                return;
            };
            if changed {
                handle.publish_queue();
                self.save_snapshot(handle);
            }
            changed
        };
        if changed {
            // If this was the head, the drain now observes ReviewRequired. If
            // it was not, publishing still updates every client's row state.
            self.drain_queue(handle).await;
        }
    }

    /// "Send this one now": take it out of the queue and put it in front of the
    /// agent, interrupting whatever is running. Deliberately blunt — it is the
    /// explicit override. The empty-composer Enter gesture reaches this path
    /// only when the selected provider cannot steer the row. `false` when
    /// another device already took it.
    pub async fn send_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        // Sending one now sends ONE: the lock keeps the flush out of the idle
        // window the interrupt opens, and out of the take itself.
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        let Some(item) = handle.doc.take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        if let Err(err) = self
            .dispatch_queued(&handle, &item, QueueSend::Interrupt, None)
            .await
        {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            // Put it back rather than swallowing what the user typed — at the
            // head, because the user just said this one was the urgent one.
            let _ = handle.doc.insert_queued(0, &item);
            handle.publish_queue();
            return Err(err);
        }
        Ok(true)
    }

    /// Promote one held row without ever interrupting a turn. A live,
    /// steerable turn receives it as steering; if that turn has already ended,
    /// it starts normally as the next turn. Turn-boundary providers retain it
    /// in their mailbox until ready. A row's files go with it as the steer's
    /// attachments (images as images); one whose files from another device
    /// haven't landed yet stays queued, and the call says why.
    pub async fn steer_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        // Its files ride the steer, as images where they are. Ones still on
        // their way from another device can't go yet (the drain waits for
        // them; a steer says so).
        if !self.missing_row_attachments(&candidate).is_empty() {
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        if self.sessions().is_some_and(|sessions| {
            sessions.defers_to_turn_end(chat_id, None)
                || candidate
                    .config
                    .as_ref()
                    .is_some_and(|cfg| !sessions.live_run_matches_config(chat_id, cfg))
        }) {
            // Send next: lead the ordinary rows; the drain delivers it the
            // moment the current turn ends (and applies its target config).
            let Some(item) = handle.doc.take_queued(id)? else {
                return Ok(false);
            };
            handle
                .doc
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
            handle.queue_paused.store(false, Ordering::Release);
            handle.publish_queue();
            return Ok(true);
        }
        let Some(item) = handle.doc.take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        // Always attempt the non-interrupting path first. If no turn exists,
        // `dispatch_queued` falls through to NextTurn; if a new turn appeared
        // after our capability check, the prompt steers that turn instead.
        if let Err(err) = self.dispatch_queued(&handle, &item, QueueSend::Steer, None).await {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            let _ = handle.doc.insert_queued(0, &item);
            handle.publish_queue();
            return Err(err);
        }
        Ok(true)
    }

    /// Host-only: hand queued messages to the agent when there is somewhere to
    /// put them.
    ///
    /// - Idle: send the head as the next turn (and loop — the agent is free).
    /// - Turn in flight: hold. The turn-end watcher comes back for it.
    ///
    /// One at a time by design: each send changes the status this reads.
    pub async fn drain_queue(&self, handle: &Arc<ChatDocHandle>) {
        let Some(_dispatch) = self.dispatch_guard() else {
            return; // quiesced for a Cloud sleep; lifting it re-drains
        };
        let Some(sessions) = self.sessions() else {
            return; // executor not wired yet; the set_sessions kick re-drains
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        // One drain at a time per chat. Waiters are cheap: whoever takes the
        // lock next re-reads the queue and the status, so a drain that became
        // unnecessary while it waited simply finds nothing to do.
        let _drain = handle.drain_lock.lock().await;
        self.thaw_recovered_queue(handle, &sessions);
        if handle.queue_paused.load(Ordering::Acquire) {
            return;
        }
        loop {
            let Ok(Some(head)) = handle.doc.read_queue().map(|q| q.into_iter().next()) else {
                return;
            };
            match &head.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    owner_device_id,
                    expires_at_ms,
                    base_text_hash,
                    ..
                }) if *expires_at_ms <= now_ms() => {
                    let review = QueueDeliveryGate::ReviewRequired {
                        previous_lease_id: lease_id.clone(),
                        owner_device_id: owner_device_id.clone(),
                        since_ms: now_ms(),
                        base_text_hash: base_text_hash.clone(),
                    };
                    let _ = handle.doc.set_queued_delivery_gate(&head.id, Some(&review));
                    handle.publish_queue();
                    self.save_snapshot(handle);
                    return;
                }
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    expires_at_ms,
                    ..
                }) => {
                    self.arm_queue_edit_expiry(handle, &head.id, lease_id, *expires_at_ms);
                    return;
                }
                Some(QueueDeliveryGate::ReviewRequired { .. }) => return,
                None => {}
            }
            // In flight, not just Working: an agent parked on a question owns
            // the turn too, and the composer queues on the same reading. Taking
            // `AwaitingInput` for idle would send the follow-up as a fresh turn
            // and abandon the question.
            // An explicit room's person message (issue #917, Unit 4) is a
            // room event, not a plain-slot turn: it must be appended and routed
            // even while some bot actor is busy in the room.
            let room_event = self
                .workspace()
                .and_then(|ws| ws.chat(&handle.chat_id).ok().flatten())
                .is_some_and(|chat| chat.is_explicit_room() && chat.bot_id.is_none());
            if !room_event && sessions.turn_in_flight(&handle.chat_id) {
                return; // All queued messages wait, including rows from older clients.
            }
            // A row from another device names its images by `pending://` ref
            // while the bytes chase it over the peer link. Hold it (in order)
            // until they land — UploadCommit re-drains — rather than handing
            // the agent refs it cannot open.
            let missing = self.missing_row_attachments(&head);
            if !missing.is_empty() {
                self.fetch_from_store(&handle.chat_id, &missing);
                // Nothing on the way: the row fails, with a retry, rather than
                // wait for bytes that aren't coming.
                if self.row_bytes_lost(&head, &missing) && self.fail_queued_row(handle, &head) {
                    self.forget_store_looks(&missing);
                    continue;
                }
                tracing::info!(chat = %handle.chat_id, row = %head.id,
                    "queued row held: attachment bytes in transit");
                self.arm_attachment_wait(handle);
                return;
            }
            let send = QueueSend::NextTurn;
            // Take it only once we know it is going out — a row that stays in
            // the queue on a failed send is recoverable; a vanished one is not.
            let Ok(Some(item)) = handle.doc.take_queued(&head.id) else {
                return;
            };
            lock(&handle.steered_rows).retain(|row| row != &item.id);
            handle.publish_queue();
            if let Err(err) = self.dispatch_queued(handle, &item, send, None).await {
                tracing::warn!(chat = %handle.chat_id, error = %err, "queued send failed");
                handle.queue_paused.store(true, Ordering::Release);
                let _ = handle.doc.insert_queued(0, &item);
                handle.publish_queue();
                return;
            }
        }
    }

    /// Start `chat_id`'s next turn with a wake Crosspond wrote
    /// ([`crate::delegation`]). `false` when a turn is in flight (or nothing
    /// may start now): it's sent once that's over. Never queued as a row: a
    /// row is the person's, and a Stop holds theirs back.
    pub(crate) async fn deliver_wake(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        self.deliver_wake_actor(chat_id, None, message_id, text).await
    }

    /// [`Self::deliver_wake`] for one actor `(chat, bot)` (issue #917): a room
    /// actor wakes on its own run key, not because another actor's turn is
    /// running.
    pub(crate) async fn deliver_wake_actor(
        &self,
        chat_id: &str,
        bot_id: Option<&str>,
        message_id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        let Some(_dispatch) = self.dispatch_guard() else {
            return Ok(false);
        };
        let Some(sessions) = self.sessions() else {
            return Ok(false);
        };
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "this device no longer hosts chat {chat_id}"
            )));
        }
        let handle = self.open(chat_id)?;
        // Only an explicit room keys runs by actor (issue #917): a legacy
        // one-bot chat keeps the chat as its single run key, so a wake still
        // waits behind the person's live turn there.
        let explicit_room = self
            .workspace()
            .and_then(|ws| ws.chat(chat_id).ok().flatten())
            .is_some_and(|chat| chat.is_explicit_room());
        let actor_bot = bot_id.filter(|_| explicit_room);
        let _drain = handle.drain_lock.lock().await;
        let busy = match actor_bot {
            Some(bot) => sessions.turn_in_flight_actor(chat_id, bot),
            None => sessions.turn_in_flight(chat_id),
        };
        if busy {
            return Ok(false);
        }
        let item = QueuedMessage::new(message_id, text, self.inner.config.device_id.clone());
        self.dispatch_queued(&handle, &item, QueueSend::NextTurn, actor_bot)
            .await?;
        Ok(true)
    }

    /// A Stop acts on everything sent before it, in the order the user sent
    /// it. Controls bypass the prompt drain (so a stalled provider stays
    /// stoppable), which let a Stop execute before a send queued ahead of it
    /// had dispatched: with no turn yet it did nothing and the turn then ran
    /// in full; mid-turn, the earlier steer landed after the Stop and read as
    /// the user's next message, re-running in the fresh runtime. Wait for
    /// earlier prompts to dispatch (milliseconds) — bounded short while a
    /// turn is in flight, so a provider wedged on backpressure still stops.
    async fn await_earlier_prompts(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        stop_id: &str,
    ) {
        let started = tokio::time::Instant::now();
        loop {
            let bound = if sessions.turn_in_flight(&handle.chat_id) {
                std::time::Duration::from_secs(2)
            } else {
                std::time::Duration::from_secs(15)
            };
            if started.elapsed() >= bound {
                return;
            }
            let Ok(commands) = handle.doc.read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == stop_id) else {
                return;
            };
            let earlier_prompt = commands[..at].iter().any(|c| {
                c.status == SessionCommandStatus::Pending
                    && matches!(
                        c.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    )
            });
            if !earlier_prompt {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// A prompt queued after a control that is still executing (a Stop
    /// tearing the runtime down) waits for it: running ahead of it put the
    /// user's next message into the runtime the Stop was killing.
    async fn await_earlier_controls(&self, handle: &Arc<ChatDocHandle>, prompt_id: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            let Ok(commands) = handle.doc.read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == prompt_id) else {
                return;
            };
            let earlier_control = {
                let executing = lock(&self.inner.executing);
                commands[..at].iter().any(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !matches!(
                            c.payload,
                            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                        )
                        && executing.contains(&c.id)
                })
            };
            if !earlier_control {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Stop the active turn without treating the resulting Idle transition as
    /// permission to release the next queued message. The same lock used by
    /// drains closes the race between clicking Cancel and the status watcher.
    /// A parked runtime still running background work is stopped too: the
    /// idle reaper spares it, so Stop is what ends that work.
    async fn interrupt_and_pause_queue(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
    ) -> Result<bool, EngineError> {
        let _drain = handle.drain_lock.lock().await;
        // What it delegated stops with it, here and on other devices, whether
        // its turn runs or ended into waiting on it.
        let delegated = sessions.stop_delegated(&handle.chat_id);
        for child in &delegated {
            crate::delegation::interrupt(self, child);
        }
        if !sessions.turn_in_flight(&handle.chat_id)
            && !sessions.holds_background_work(&handle.chat_id)
        {
            // A thread of this conversation waiting to be told how it ended is
            // owed the report the stopped turn would have carried.
            self.tell_hosts_of_this_chats_threads(&handle.chat_id);
            return Ok(!delegated.is_empty());
        }
        handle
            .queue_frozen_by_recovery
            .store(false, Ordering::Release);
        handle.queue_paused.store(true, Ordering::Release);
        self.cancel_held_sends(handle);
        let interrupted = match sessions.interrupt(&handle.chat_id).await {
            Ok(true) => Ok(true),
            Ok(false) => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok(false)
            }
            Err(err) => {
                handle.queue_paused.store(false, Ordering::Release);
                Err(err)
            }
        };
        // The host's turn was stopped, not finished: what its own threads
        // were waiting to report still reaches the conversation, queued for
        // its next turn instead of never (issue #269).
        self.tell_hosts_of_this_chats_threads(&handle.chat_id);
        interrupted
    }

    /// A Stop holds back the messages sent during the turn it stops: the
    /// sends and steers waiting for that turn's end stay in the queue, as
    /// the person's own rows do, paused with them — never to start the
    /// stopped work again by themselves, and never out of reach (sent, edited
    /// or removed there like any other row). They're no longer the turn's:
    /// a row goes on its own once the person sends again.
    fn cancel_held_sends(&self, handle: &Arc<ChatDocHandle>) {
        lock(&handle.held_sends).clear();
        lock(&handle.steered_rows).clear();
        handle.publish_queue();
    }

    /// Send one taken queue row.
    async fn dispatch_queued(
        &self,
        handle: &Arc<ChatDocHandle>,
        item: &QueuedMessage,
        send: QueueSend,
        actor_bot: Option<&str>,
    ) -> Result<(), EngineError> {
        let Some(sessions) = self.sessions() else {
            return Err(EngineError::Other("sessions engine not wired".into()));
        };
        let chat_id = &handle.chat_id;
        // Keep the queue row's identity when it becomes a real user message.
        // The submitting viewport learns this id from QueueMessage and can
        // therefore wait without disturbing the active turn's runway, then
        // anchor the prompt only once this exact row reaches the transcript.
        let message_id = item.id.clone();
        if !self.missing_row_attachments(item).is_empty() {
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        let mut attachments = item.attachments.clone();
        // A send held for the turn end goes out exactly as it was sent: its
        // text never carried the queue's image note.
        let held = lock(&handle.held_sends).remove(&item.id);
        // A send held for the turn end keeps the reply it was sent with: a
        // steer into the live turn must carry that target too (issue #110).
        let reply = held.as_ref().and_then(|request| request.reply_to.clone());
        let mut prompt = if held.is_some() {
            item.text.clone()
        } else {
            queued_message_prompt(&item.text, &attachments)
        };
        self.resolve_attachment_refs(&mut prompt, &mut attachments);
        // An explicit room (issue #917, Unit 4) does not run a person's
        // message as an anonymous plain-slot bot: the person's words are
        // appended once to the room transcript and routed to participants by
        // strong cue or the room decision. Actor wakes (actor_bot is Some)
        // still take the ordinary per-actor path below.
        if actor_bot.is_none()
            && let Some(decider) = self.room_decider()
            && let Some(chat) = self
                .workspace()
                .and_then(|ws| ws.chat(chat_id).ok().flatten())
                .filter(|chat| chat.is_explicit_room() && chat.bot_id.is_none())
        {
            let created_at = item.issued_at.min(now_ms());
            handle.write_user_message_with_reply(
                &message_id,
                &prompt,
                created_at,
                held.as_ref().and_then(|request| request.reply_to.clone()).as_ref(),
            )?;
            let reply_to_id = held
                .as_ref()
                .and_then(|request| request.reply_to.as_ref())
                .map(|reply| reply.id.clone());
            decider.on_human_message(&chat.id, &message_id, &prompt, reply_to_id.as_deref());
            return Ok(());
        }
        if send == QueueSend::Steer
            && item
                .config
                .as_ref()
                .is_none_or(|cfg| sessions.live_run_matches_config(chat_id, cfg))
        {
            match sessions
                .steer_now(
                    chat_id,
                    &prompt,
                    attachments.clone(),
                    Some(message_id.clone()),
                    now_ms(),
                    reply.as_ref(),
                )
                .await?
            {
                SteerOutcome::Accepted => return Ok(()),
                SteerOutcome::DeferredByUpdate => {
                    return Err(EngineError::Other(
                        "agent update pending; the message remains queued".into(),
                    ));
                }
                // The run died under us between the status read and the send;
                // fall through and start a fresh turn with it.
                SteerOutcome::NotSteerable => {}
            }
        }
        // Same reading of "busy" as the drain: a turn parked on a question is
        // still a turn, and it has to be stopped before this one starts.
        // The message replaces the turn, not the agent: its background work
        // keeps running (only the user's Stop tears that down).
        if send == QueueSend::Interrupt && sessions.turn_in_flight(chat_id) {
            sessions.stop_turn(chat_id).await?;
        }
        let mut previous = sessions.last_request_actor(chat_id, actor_bot);
        // That prior request is a config donor only. Its reply target belongs
        // to the message that already went out, and this queued prompt may
        // answer nothing at all — so it must never inherit one (issue #129).
        // Only the send's own held request carries a target here.
        if let Some(prior) = previous.as_mut() {
            prior.reply_to = None;
        }
        // ... and on its model, effort and options, not the chat's saved ones.
        let request = held.or_else(|| {
            self.request_from_chat_row(chat_id, &prompt)
                .map(|mut current| {
                    if let Some(previous) = &previous {
                        current.auto_approve = previous.auto_approve;
                        current.worktree = previous.worktree.clone();
                    }
                    current
                })
                .or(previous)
        });
        let Some(mut request) = request else {
            return Err(EngineError::Other(
                "no live run and no prior run config".into(),
            ));
        };
        if let Some(cfg) = &item.config {
            request.harness = Some(cfg.harness);
            request.model = cfg.model.clone();
            request.reasoning = cfg.reasoning;
            request.model_options = cfg.model_options.clone();
        }
        request.prompt = prompt;
        request.resume = None; // dispatch re-derives the harness session
        request.attachments = attachments;
        let harness = self.harness_for_turn_for(chat_id, actor_bot, &mut request);
        // A queued row that becomes a fresh turn is a new turn in a bot
        // thread's chat too — a person typing into a finished thread is as
        // much a continuation as the bot's own `send_message` (issue #409).
        if !Self::prompt_is_notice(&request.prompt) {
            self.reopen_thread(chat_id, &message_id);
        }
        self.dispatch_with_source_context_for(
            &sessions,
            chat_id,
            actor_bot,
            harness,
            request,
            Some(message_id),
        )
        .await?;
        if let Some(cfg) = &item.config
            && let Some(ws) = self.workspace()
        {
            let mut updated = ws.chat_config(chat_id).unwrap_or_else(|| cfg.clone());
            updated.harness = cfg.harness;
            updated.model = cfg.model.clone();
            updated.reasoning = cfg.reasoning;
            updated.model_options = cfg.model_options.clone();
            if let Err(err) = ws.set_chat_config(chat_id, &updated) {
                tracing::warn!(chat = %chat_id, error = %err, "queued row chat config update failed");
            }
        }
        Ok(())
    }

    /// Persist remote host discovery separately from the outgoing room rows.
    /// A row ACK does not prove a cold host has been told to open its room.
    /// Whether a durable remote wake for this chat has any transport road to
    /// try: an edge (cloud HTTP nudge or direct RPC), a direct cache that
    /// serves this host, or an exact/learnt peer row on chat2. An edge-less
    /// engine with an empty peer book must not keep persisting wake jobs that
    /// delivery can only drop and rediscover every scan pass.
    fn remote_wake_routable(&self, chat_id: &str, target: &str) -> bool {
        let peers = self.inner.peer_links.get();
        let links = self.inner.links.get();
        match self.inner.config.edge.as_ref() {
            Some(edge) if !edge.is_direct() => true,
            Some(_) => {
                links.is_some_and(|links| links.serves_device(target))
                    || peers.is_some_and(|links| {
                        links.has_peer(target) || links.has_unlearnt()
                    })
            }
            None => {
                let chat2 = self
                    .workspace()
                    .and_then(|ws| ws.chat(chat_id).ok().flatten())
                    .is_some_and(|chat| chat.on_chat2());
                chat2
                    && peers.is_some_and(|links| {
                        links.has_peer(target) || links.has_unlearnt()
                    })
            }
        }
    }

    fn nudge_remote_host(&self, chat_id: &str) {
        let Some(target) = self.remote_host_for(chat_id) else {
            return;
        };
        if !self.remote_wake_routable(chat_id, &target) {
            return;
        }
        if let Err(err) = self.inner.store.schedule_sync_job(chat_id, "remote-wake") {
            tracing::warn!(chat = %chat_id, %err, "remote host wake persistence failed");
        }
    }

    /// The chat's host device when it is NOT this engine (mirrors
    /// `nudge_remote_host`'s ownership read).
    fn remote_host_for(&self, chat_id: &str) -> Option<String> {
        let workspace = self.workspace()?;
        let host_device = match workspace.chat(chat_id) {
            Ok(Some(chat)) => chat.device_id,
            _ => return None,
        };
        (host_device != self.inner.config.device_id).then_some(host_device)
    }

    /// Durable-delivery escort for one queued command aimed at a REMOTE host:
    ///
    /// 1. push any queued attachment bytes over the peer link (retry until
    ///    they land — the relayed command must never outrun its bytes);
    /// 2. give the normal path (chat2 rows → edge → host's room) a short
    ///    grace to ack;
    /// 3. rows still not at the edge but the peer link alive → relay-forward
    ///    the entry itself ([`zeron_rpc::methods::RELAY_COMMAND`]). The
    ///    host's processed ledger claims the client-minted id, so the doc
    ///    row arriving later dedupes to a no-op — exactly-once by
    ///    construction (the 2026-08-18 03:45 incident shape: nudges flowed,
    ///    rows didn't; there was no second road for the command).
    ///
    /// Stops the moment any path lands. No-op for locally-hosted chats.
    fn spawn_command_delivery(
        &self,
        chat_id: &str,
        entry: SessionCommandEntry,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return; // bare sync callers (unit tests) skip rather than panic
        };
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker_on(&runtime, async move {
            let Some(target) = host.remote_host_for(&chat) else {
                return; // local host (or no row yet claimed remotely)
            };
            if !transfers.is_empty() && !host.deliver_attachments(&chat, &transfers).await {
                return; // gave up; the drain's wait cap surfaces the failure
            }
            // A paired peer whose chat row is on chat2 hosts that room
            // itself, so the socket A dialed is the command road (S3). The
            // edge escort still serves edge-hosted chats and a paired peer on
            // the legacy s2 room; relaying a chat2 command would make a
            // passing gate unable to say which road delivered it. Attachment
            // bytes above still go over the peer link.
            let peer_chat2 = host
                .workspace()
                .and_then(|ws| ws.chat(&chat).ok().flatten())
                .is_some_and(|chat| chat.on_chat2())
                && host
                    .inner
                    .peer_links
                    .get()
                    .is_some_and(|links| links.has_peer(&target));
            if peer_chat2 {
                return;
            }
            let mut wake = zeron_sync::wake::subscribe();
            let mut online = zeron_sync::wake::subscribe_online();
            let give_up = tokio::time::Instant::now() + RELAY_GIVE_UP;
            let grace_end = tokio::time::Instant::now() + ROWS_GRACE;
            while tokio::time::Instant::now() < grace_end {
                if host.rows_flushed(&chat) {
                    return; // rows on the edge — the normal path has it
                }
                tokio::time::sleep(ROWS_POLL).await;
            }
            let mut backoff = RELAY_BACKOFF_BASE;
            loop {
                if host.rows_flushed(&chat) {
                    return; // the normal path won while we were retrying
                }
                match host.relay_command(&target, &chat, &entry).await {
                    Ok(outcome) => {
                        tracing::info!(chat = %chat, device = %target, command = %entry.id,
                            outcome, "command delivered via peer relay");
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(chat = %chat, device = %target, error = %err,
                            backoff_ms = backoff.as_millis() as u64,
                            "peer-relay delivery retrying");
                    }
                }
                if tokio::time::Instant::now() >= give_up {
                    tracing::warn!(chat = %chat, command = %entry.id,
                        "peer-relay delivery gave up; command remains queued in the doc");
                    return;
                }
                while wake.try_recv().is_ok() {}
                while online.try_recv().is_ok() {}
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = wake.recv() => {}
                    _ = online.recv() => {}
                }
                backoff = (backoff * 2).min(RELAY_BACKOFF_CAP);
            }
        });
    }

    /// Step 1 of the escort: push staged bytes until they land (event-driven
    /// backoff), `true` on success. Re-resolves the host each attempt (a
    /// claim can move the chat).
    async fn deliver_attachments(
        &self,
        chat: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> bool {
        let mut wake = zeron_sync::wake::subscribe();
        let mut online = zeron_sync::wake::subscribe_online();
        let mut backoff = TRANSFER_BACKOFF_BASE;
        let deadline = tokio::time::Instant::now() + ATTACHMENT_WAIT_MAX;
        loop {
            let Some(target) = self.remote_host_for(chat) else {
                return true; // became locally hosted: bytes already here
            };
            match self.push_attachments(&target, transfers).await {
                Ok(()) => {
                    tracing::info!(chat = %chat, device = %target,
                        count = transfers.len(), "queued attachments delivered");
                    // The bytes beat the drain's next look — kick it via the
                    // durable nudge (the host's UploadCommit already kicked
                    // its local drains too).
                    self.nudge_remote_host(chat);
                    return true;
                }
                Err(TransferError::Permanent(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        "queued attachment transfer failed permanently");
                    return false;
                }
                Err(TransferError::Transient(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        backoff_ms = backoff.as_millis() as u64,
                        "queued attachment transfer retrying");
                }
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(chat = %chat, "queued attachment transfer gave up (wait cap)");
                return false;
            }
            while wake.try_recv().is_ok() {}
            while online.try_recv().is_ok() {}
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = wake.recv() => {}
                _ = online.recv() => {}
            }
            backoff = (backoff * 2).min(TRANSFER_BACKOFF_CAP);
        }
    }

    /// Every local chat2 batch acked while connected — our rows are ON the
    /// edge, and the host's own room connection will deliver them. (A room
    /// that hasn't joined keeps pre-join updates in a local buffer, so
    /// `connected` is load-bearing here, not just the empty queue.)
    fn rows_flushed(&self, chat_id: &str) -> bool {
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        handle
            .and_then(|h| lock(&h.chat2).as_ref().map(|c| c.stats()))
            .is_some_and(|s| s.connected && s.pending_pushes == 0)
    }

    /// One relay attempt: version-gate the host, then forward the entry over
    /// the peer link. Timeouts mark the link suspect (drop + redial next
    /// attempt); a host-side refusal is permanent for THIS attempt but the
    /// escort keeps retrying until the give-up cap (the refusal may be
    /// "attachments not landed yet").
    async fn relay_command(
        &self,
        target: &str,
        chat_id: &str,
        entry: &SessionCommandEntry,
    ) -> Result<&'static str, String> {
        let supported = self
            .workspace()
            .and_then(|ws| ws.read_devices().ok())
            .into_iter()
            .flatten()
            .find(|d| d.id == target)
            .and_then(|d| d.version.as_deref().and_then(zeron_proto::version_triple))
            .is_some_and(|v| v >= RELAY_MIN_VERSION);
        if !supported {
            return Err("host does not support relay delivery (version gate)".into());
        }
        let resolved = self
            .remote_client(target)
            .await
            .map_err(|e| format!("peer link: {e}"))?;
        let client = resolved.client;
        let links = resolved.transport;
        let params = serde_json::json!({ "chatId": chat_id, "entry": entry });
        let call = client.call(zeron_rpc::methods::RELAY_COMMAND, params);
        match tokio::time::timeout(RELAY_CALL_TIMEOUT, call).await {
            Err(_) => {
                links.invalidate(target);
                Err("relay call timed out; peer link suspect".into())
            }
            Ok(Err(zeron_rpc::RpcError::Failed(err))) => Err(format!("host refused: {err}")),
            Ok(Err(err)) => {
                links.invalidate(target);
                Err(format!("relay call failed: {err}"))
            }
            Ok(Ok(reply)) => Ok(match reply.get("outcome").and_then(|v| v.as_str()) {
                Some("executed") => "executed",
                Some("duplicate") => "duplicate",
                Some("expired") => "expired",
                Some("superseded") => "superseded",
                _ => "accepted",
            }),
        }
    }

    /// User-driven retry (the failed-send affordance): re-kick every
    /// delivery road for a chat whose queued sends haven't been adopted —
    /// fresh chat2 socket (a zombie room is the usual suspect), host nudge,
    /// a local drain pass, and a fresh delivery escort per still-pending
    /// command with its attachment transfers re-derived from the entries'
    /// `pending://` refs (idempotent: re-pushing landed bytes re-commits the
    /// same file; the processed ledger keeps execution exactly-once).
    pub fn retry_delivery(&self, chat_id: &str) -> Result<(), EngineError> {
        self.retry_delivery_within(chat_id, 0)
    }

    /// The person woke a chat's Cloud machine (a size picked, a fresh
    /// machine): what waited for it while it couldn't be woken goes now,
    /// however long that was. A message's clock only runs once its machine can
    /// take it, so one whose clock ran out while it waited — or would while
    /// the machine boots — goes again with a fresh one, as a retry would send
    /// it, and every other road is re-kicked as a retry does.
    /// (A chat this device has no row for has nothing of ours waiting: its
    /// doc isn't opened, which could mint it in the wrong room.)
    pub fn restart_waiting_clocks(&self, chat_id: &str) -> Result<(), EngineError> {
        let known = self
            .workspace()
            .and_then(|w| w.chat(chat_id).ok().flatten())
            .is_some();
        if !known {
            return Ok(());
        }
        self.retry_delivery_within(chat_id, WAKE_BOOT_MARGIN_MS)
    }

    /// [`Self::retry_delivery`], also re-issuing a pending attempt whose clock
    /// runs out within `ending_within` ms: it can't execute (or won't, by the
    /// time its host reads it), and re-sending it is what the caller asked.
    fn retry_delivery_within(&self, chat_id: &str, ending_within: i64) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        if let Some(chat2) = lock(&handle.chat2).as_ref() {
            chat2.redial();
        }
        // A message still in the outbox isn't there for the host to find, and a
        // woken machine bills: the send wakes it once its bytes are stored.
        let held_messages = self.held_message_ids(chat_id);
        if held_messages.is_empty() {
            self.nudge_remote_host(chat_id);
        }
        self.retry_held_sends(chat_id)?;
        let peer_transfers = self.peer_transfers_needed(chat_id);
        let commands = handle.doc.read_commands()?;
        let ends_by = now_ms() + ending_within;
        let ending = |c: &SessionCommandEntry| {
            c.status == SessionCommandStatus::Pending && c.effective_expiry() <= ends_by
        };
        let pending: Vec<SessionCommandEntry> = commands
            .iter()
            .filter(|c| {
                c.status == SessionCommandStatus::Pending
                    && !ending(c)
                    && !self.inner.store.is_processed(&c.id).unwrap_or(false)
            })
            .cloned()
            .collect();
        for entry in pending {
            let transfers = if peer_transfers {
                command_transfers(&entry)
            } else {
                Vec::new()
            };
            self.spawn_command_delivery(chat_id, entry, transfers);
        }
        // Dead attempts: a Run/Steer whose user message never landed and
        // whose command can never execute again — Rejected (execute failed,
        // or the dead-command sweep terminalized it), or consumed by the
        // ledger with no outcome and not currently executing (crash between
        // mark and resolve). Exactly-once is per command ID, so a
        // user-driven retry mints a FRESH attempt: new id, same payload and
        // message id (the executor's user-entry pre-write dedupes by message
        // id). One re-issue per message — the LATEST attempt speaks for it.
        let messages = handle.doc.read_entries_shared().unwrap_or_default();
        let message_landed = |mid: &str| messages.iter().any(|m| m.id == mid);
        let mut latest_dead: HashMap<String, &SessionCommandEntry> = HashMap::new();
        for c in &commands {
            let Some(mid) = (match &c.payload {
                SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                SessionCommandPayload::Steer { message_id, .. } => message_id.as_deref(),
                _ => None,
            }) else {
                continue;
            };
            if message_landed(mid) || held_messages.iter().any(|held| held == mid) {
                continue;
            }
            let dead = match c.status {
                // Rejected: execute failed or the sweep terminalized a crash
                // window. Expired: the entry outlived its TTL undelivered —
                // an explicit user retry is exactly the consent to re-send.
                SessionCommandStatus::Rejected | SessionCommandStatus::Expired => true,
                // Its clock ran out unexecuted (its host would mark it
                // Expired), or is about to: the same consent applies.
                SessionCommandStatus::Pending if ending(c) => {
                    !lock(&self.inner.executing).contains(&c.id)
                }
                SessionCommandStatus::Pending => {
                    self.inner.store.is_processed(&c.id).unwrap_or(false)
                        && !lock(&self.inner.executing).contains(&c.id)
                }
                _ => false,
            };
            if !dead {
                continue;
            }
            // A LIVE pending attempt for the same message (queued or being
            // escorted above) makes a re-issue a duplicate — skip.
            let live_attempt = commands.iter().any(|o| {
                o.id != c.id
                    && o.status == SessionCommandStatus::Pending
                    && !ending(o)
                    && !self.inner.store.is_processed(&o.id).unwrap_or(false)
                    && match (&o.payload, &c.payload) {
                        (
                            SessionCommandPayload::Run { message_id: a, .. },
                            SessionCommandPayload::Run { message_id: b, .. },
                        ) => a == b,
                        (
                            SessionCommandPayload::Steer { message_id: a, .. },
                            SessionCommandPayload::Steer { message_id: b, .. },
                        ) => a == b,
                        _ => false,
                    }
            });
            if live_attempt {
                continue;
            }
            match latest_dead.entry(mid.to_string()) {
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if c.issued_at > slot.get().issued_at {
                        slot.insert(c);
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(c);
                }
            }
        }
        for old in latest_dead.values() {
            if old.status == SessionCommandStatus::Pending {
                // Terminalize the consumed-but-dead original so the doc tells
                // the truth and the next retry pass doesn't see it again.
                let why = if ending(old) {
                    "its time ran out while it waited — superseded by retry"
                } else {
                    "interrupted before completion — superseded by retry"
                };
                self.resolve_command(&handle, &old.id, SessionCommandStatus::Rejected, Some(why));
            }
            let now = now_ms();
            let reissue = SessionCommandEntry {
                id: new_id(),
                payload: old.payload.clone(),
                issued_by: self.inner.config.device_id.clone(),
                issued_at: now,
                based_on: messages.last().map(|m| CommandBasedOn {
                    turn_id: Some(m.id.clone()),
                    frontier: None,
                }),
                expires_at: Some(now + self.command_ttl(chat_id)),
                status: SessionCommandStatus::Pending,
                resolution: None,
            };
            tracing::info!(chat = %chat_id, old = %old.id, new = %reissue.id,
                "retry re-issues a dead send attempt");
            let transfers = command_transfers(&reissue);
            if self.hold_reissue(chat_id, &reissue, &transfers)? {
                continue;
            }
            handle.doc.queue_command(&reissue)?;
            self.spawn_command_delivery(chat_id, reissue, transfers);
        }
        // Locally-hosted (or already-synced) commands: a drain pass is the
        // whole retry.
        if tokio::runtime::Handle::try_current().is_ok() {
            let host = self.clone();
            let handle = handle.clone();
            self.spawn_worker(async move { host.drain_commands(&handle).await });
        }
        Ok(())
    }

    /// Host side of [`zeron_rpc::methods::RELAY_COMMAND`]: evaluate the
    /// forwarded entry against OUR doc (dedupe/TTL/supersede rules apply
    /// unchanged), claim its client-minted id in the processed ledger, then
    /// execute. The claim is what makes the doc row arriving later — over
    /// chat2 sync — a no-op in the drain: exactly-once across both roads.
    pub async fn ingest_relayed_command(
        &self,
        chat_id: &str,
        entry: SessionCommandEntry,
    ) -> Result<&'static str, EngineError> {
        let handle = self.open(chat_id)?;
        // The sender sequences attachment transfers BEFORE the relay; refuse
        // (retryably) rather than run without the images.
        let missing = self.missing_attachments(&entry);
        if !missing.is_empty() {
            self.fetch_from_store(chat_id, &missing);
            return Err(EngineError::Other("attachments not landed yet".into()));
        }
        let sessions = self
            .sessions()
            .ok_or_else(|| EngineError::Other("executor unavailable".into()))?;
        let _prompt_guard = if matches!(
            entry.payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        ) {
            Some(handle.command_drain_lock.lock().await)
        } else {
            None
        };
        let commands = handle.doc.read_commands()?;
        let messages = handle.doc.read_entries_shared().unwrap_or_default();
        let current_turn_id = messages.last().map(|m| m.id.clone());
        let turn_is_past = |turn_id: &str| messages.iter().any(|m| m.id == turn_id);
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
        let disposition = evaluate_command(
            &entry,
            &EvaluationContext {
                is_processed: &is_processed,
                now_ms: now_ms(),
                entries: &commands,
                current_turn_id: current_turn_id.as_deref(),
                turn_is_past: &turn_is_past,
            },
        );
        if matches!(disposition, CommandDisposition::Skip) {
            return Ok("duplicate");
        }
        // In-flight claim first (the drain's dead-command sweep must see this
        // id as alive, not crashed, while the execute below runs).
        if !lock(&self.inner.executing).insert(entry.id.clone()) {
            return Ok("duplicate");
        }
        // Claim BEFORE executing (the drain's own mark-before-execute rule).
        let marked = self.inner.store.mark_processed(&entry.id);
        let result = match marked {
            Err(err) => Err(err.into()),
            Ok(false) => Ok("duplicate"),
            Ok(true) => match disposition {
                CommandDisposition::Skip => Ok("duplicate"),
                CommandDisposition::Expired => Ok("expired"),
                CommandDisposition::Superseded => Ok("superseded"),
                CommandDisposition::Execute => match {
                    if _prompt_guard.is_some() {
                        self.await_earlier_controls(&handle, &entry.id).await;
                    }
                    self.execute(&sessions, &handle, &entry).await
                } {
                    Ok(_) => Ok("executed"),
                    Err(err) => Err(err),
                },
            },
        };
        lock(&self.inner.executing).remove(&entry.id);
        result
    }

    /// One transfer attempt: chunked `UploadChunk` + `UploadCommit` straight
    /// over the peer link (same wire the UI's legacy path used, so old and
    /// new engines interoperate). Timeouts mark the link suspect —
    /// `invalidate` drops the cached socket so the retry dials fresh instead
    /// of feeding a zombie pipe forever (2026-08-19 incident).
    async fn push_attachments(
        &self,
        target: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> Result<(), TransferError> {
        use TransferError::{Permanent, Transient};
        let Some(uploads) = self.inner.uploads.get() else {
            return Err(Permanent("uploads not wired".into()));
        };
        let resolved = match self.remote_client(target).await {
            Ok(found) => found,
            Err(err @ crate::remote_transport::RemoteClientError::Unavailable { .. }) => {
                return Err(Permanent(err.to_string()));
            }
            Err(err) => return Err(Transient(format!("peer link: {err}"))),
        };
        let client = resolved.client;
        let links = resolved.transport;
        for transfer in transfers {
            // Bytes come from the uploads jail only — a transfer names an
            // upload identity, never an arbitrary path.
            let source = uploads.pending_target(&transfer.upload_id, &transfer.file_name);
            let bytes = tokio::fs::read(&source)
                .await
                .map_err(|e| Permanent(format!("staged attachment missing: {e}")))?;
            // Progress entry for the sender's thumbnail ring, updated per
            // landed chunk. The guard retires it on EVERY exit — commit,
            // timeout, refusal — so a dead attempt falls back to the
            // indeterminate spinner and the retry re-publishes from 0.
            let total = bytes.len() as u64;
            self.transfer_progress_set(&transfer.upload_id, &transfer.file_name, 0, total);
            let _progress = TransferProgressGuard {
                host: self,
                upload_id: &transfer.upload_id,
            };
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut start = 0usize;
            let mut seq = 0u64;
            loop {
                let end = (start + TRANSFER_CHUNK_B64).min(b64.len());
                let params = serde_json::json!({
                    "uploadId": transfer.upload_id, "seq": seq, "data": &b64[start..end],
                });
                let call = client.call(zeron_rpc::methods::UPLOAD_CHUNK, params);
                match tokio::time::timeout(TRANSFER_CHUNK_TIMEOUT, call).await {
                    Err(_) => {
                        links.invalidate(target);
                        return Err(Transient("chunk push timed out; peer link suspect".into()));
                    }
                    Ok(Err(zeron_rpc::RpcError::Failed(err))) => {
                        return Err(Permanent(format!("host refused chunk: {err}")));
                    }
                    Ok(Err(err)) => {
                        links.invalidate(target);
                        return Err(Transient(format!("chunk push failed: {err}")));
                    }
                    Ok(Ok(_)) => {}
                }
                start = end;
                seq += 1;
                // b64 → raw: 4 chars carry 3 bytes; min-clamp absorbs the
                // final chunk's padding overshoot.
                let done = ((start as u64) * 3 / 4).min(total);
                self.transfer_progress_set(&transfer.upload_id, &transfer.file_name, done, total);
                if start >= b64.len() {
                    break;
                }
            }
            let params = serde_json::json!({
                "uploadId": transfer.upload_id, "fileName": transfer.file_name,
            });
            let call = client.call(zeron_rpc::methods::UPLOAD_COMMIT, params);
            match tokio::time::timeout(TRANSFER_COMMIT_TIMEOUT, call).await {
                Err(_) => {
                    links.invalidate(target);
                    return Err(Transient("commit timed out; peer link suspect".into()));
                }
                Ok(Err(zeron_rpc::RpcError::Failed(err))) => {
                    return Err(Permanent(format!("host refused commit: {err}")));
                }
                Ok(Err(err)) => {
                    links.invalidate(target);
                    return Err(Transient(format!("commit failed: {err}")));
                }
                Ok(Ok(_)) => {}
            }
        }
        Ok(())
    }

    /// Upload a tool result's full output/diff to the R2 sidecar
    /// (`PUT {edge}/blob/{chatId}/{partId}[.diff]`, docs/chat2-sync.md A2).
    /// Fire-and-forget: the doc already carries the summary, so a lost upload
    /// degrades to "full output unavailable" — it must never block or fail
    /// the run. Offline/edge-less engines skip silently.
    pub fn upload_tool_sidecar(&self, chat_id: &str, payload: zeron_doc::SidecarPayload) {
        let Some(edge) = self.edge_for_chat_id(chat_id) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return; // bare sync callers (unit tests) skip rather than panic
        };
        let http = edge
            .http()
            .cloned()
            .unwrap_or_else(|| self.inner.http.clone());
        let base = format!(
            "{}/blob/{}/{}",
            edge.url.trim_end_matches('/'),
            chat_id,
            encode_part_segment(&payload.part_id)
        );
        self.spawn_worker_on(&runtime, async move {
            let Ok(bearer) = edge.bearer().await else {
                return; // token unavailable; serve the local summary
            };
            let mut puts: Vec<(String, &'static str, Vec<u8>)> = Vec::new();
            if let Some(output) = &payload.output {
                puts.push((
                    base.clone(),
                    "text/plain; charset=utf-8",
                    output.clone().into_bytes(),
                ));
            }
            if let Some(diff) = &payload.diff
                && let Ok(json) = serde_json::to_vec(diff)
            {
                puts.push((format!("{base}.diff"), "application/json", json));
            }
            for (url, content_type, body) in puts {
                let sent = http
                    .put(&url)
                    .bearer_auth(&bearer)
                    .header("content-type", content_type)
                    .body(body)
                    .send()
                    .await;
                match sent {
                    Ok(res) if res.status().is_success() => {}
                    Ok(res) => tracing::warn!(url, status = res.status().as_u16(),
                        "tool sidecar upload rejected"),
                    Err(err) => {
                        let err = describe_http_error(err);
                        tracing::warn!(url, error = %err, "tool sidecar upload failed (best-effort)")
                    }
                }
            }
        });
    }

    /// Fetch a sidecar blob by its doc-resident ref (`{chatId}/{partId}` or
    /// `…​.diff`) — the UI's lazy "Show full output" path, served over RPC
    /// because the UI crate has no HTTP client or edge bearer.
    pub async fn fetch_tool_blob(&self, blob_ref: &str) -> Result<String, EngineError> {
        // Same shape `apply_sidecar_refs` writes; anything else is a forged ref.
        let valid = blob_ref.split_once('/').is_some_and(|(chat, part)| {
            !chat.is_empty()
                && chat.len() <= 128
                && chat
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && !part.is_empty()
                && part.len() <= 200
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:#~-".contains(&b))
        });
        if !valid {
            return Err(EngineError::Other(format!("bad blob ref: {blob_ref}")));
        }
        // `valid` above guarantees the split; re-split to encode the part
        // segment for transport (PART_RE allows `#`, which a raw URL would
        // truncate as a fragment — the 2026-08-10 silent-collision bug).
        let (chat, part) = blob_ref.split_once('/').expect("validated above");
        let Some(edge) = self.edge_for_chat_id(chat) else {
            return Err(EngineError::Other("offline: no edge configured".into()));
        };
        let bearer = edge.bearer().await?;
        let url = format!(
            "{}/blob/{}/{}",
            edge.url.trim_end_matches('/'),
            chat,
            encode_part_segment(part)
        );
        let http = edge
            .http()
            .cloned()
            .unwrap_or_else(|| self.inner.http.clone());
        let res = http
            .get(&url)
            .bearer_auth(&bearer)
            .send()
            .await
            .map_err(|e| {
                EngineError::Other(format!("sidecar fetch failed: {}", describe_http_error(e)))
            })?;
        if !res.status().is_success() {
            return Err(EngineError::Other(format!(
                "sidecar fetch: HTTP {}",
                res.status().as_u16()
            )));
        }
        res.text().await.map_err(|e| {
            EngineError::Other(format!(
                "sidecar body read failed: {}",
                describe_http_error(e)
            ))
        })
    }

    /// §2.2 writer discipline: we host a chat iff its workspace row's `deviceId` is
    /// ours; a chat with no row is claimable (claim-on-first-command). Without a
    /// wired workspace host (bare-DocHost tests) every open chat is ours — M2's
    /// behavior, now the degenerate case.
    fn is_host(&self, chat_id: &str) -> bool {
        self.workspace().is_none_or(|ws| ws.is_host(chat_id))
    }

    /// Chat-config harness when the workspace row carries one, else the default.
    pub(crate) fn harness_for(&self, chat_id: &str) -> HarnessId {
        self.workspace()
            .and_then(|ws| ws.chat_config(chat_id))
            .map(|config| config.harness)
            .unwrap_or(self.inner.config.default_harness)
    }

    /// The harness a request dispatches on: the request's own pick when it
    /// carries one (rides the command plane, immune to registry-row races),
    /// else [`Self::harness_for`].
    pub(crate) fn harness_for_request(
        &self,
        chat_id: &str,
        request: &zeron_proto::RunRequest,
    ) -> HarnessId {
        request.harness.unwrap_or_else(|| self.harness_for(chat_id))
    }

    /// The harness a turn runs, after resolving the bot's own conversation to
    /// what it actually runs (issue #85). Every dispatch site goes through
    /// this rather than [`Self::harness_for_request`], so the resolved model
    /// and the harness it belongs to never disagree.
    pub(crate) fn harness_for_turn(
        &self,
        chat_id: &str,
        request: &mut zeron_proto::RunRequest,
    ) -> HarnessId {
        self.harness_for_turn_for(chat_id, None, request)
    }

    /// [`Self::harness_for_turn`] for one actor run (issue #917): the actor's
    /// binding decides even while another actor is in the same room.
    pub(crate) fn harness_for_turn_for(
        &self,
        chat_id: &str,
        actor: Option<&str>,
        request: &mut zeron_proto::RunRequest,
    ) -> HarnessId {
        self.apply_bot_model_default_for(chat_id, actor, request);
        self.apply_subbot_capability(chat_id, request);
        self.harness_for_request(chat_id, request)
    }

    /// A read-only subbot's run is narrowed, whatever the chat row or the call
    /// asked for (ADR 0046, issue #239): `readOnly` is a capability of the
    /// identity — a reviewer is least-capable by construction — so the sandbox
    /// of every run that resolves to such a subbot is `ReadOnly`. The level only
    /// ever moves toward less capability: nothing here can widen a run, and a
    /// chat whose row was later loosened is narrowed again on its next turn.
    ///
    /// This is where the clamp holds for every dispatch site (first turn, steer,
    /// a run rebuilt from the row after a restart), because they all resolve
    /// their harness through [`Self::harness_for_turn`].
    fn apply_subbot_capability(&self, chat_id: &str, request: &mut zeron_proto::RunRequest) {
        if request.sandbox == zeron_proto::SandboxLevel::ReadOnly {
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let Ok(Some(chat)) = workspace.chat(chat_id) else {
            return;
        };
        let Some(bot_id) = chat.bot_id.as_deref() else {
            return;
        };
        let Ok(Some(bot)) = workspace.bot(bot_id) else {
            return;
        };
        let Ok(rows) = workspace.read_subbots() else {
            return;
        };
        // The actor the row names, or the bot itself when it names none
        // (including the legacy `worker` alias). A subbot this build cannot
        // resolve raises its own refusal elsewhere; there is nothing to narrow.
        let Ok(subbot) = crate::subbots::resolve_chat(&rows, &bot, chat.subbot_id.as_deref())
        else {
            return;
        };
        if crate::subbots::actor_read_only(subbot.as_ref(), &bot) {
            request.sandbox = zeron_proto::SandboxLevel::ReadOnly;
        }
    }

    /// A bot's own conversation runs its binding; where the binding pins no
    /// model, the harness's own default decides (issues #85 and #641 — the
    /// device's shared default is copied onto a bot at creation and is not a
    /// live per-turn layer). Threads a bot started resolve through the acting
    /// subbot or the bot's threads setting.
    ///
    /// A collaboration thread's run is the member whose turn it is (issue
    /// #159, ADR 0036): its binding decides the harness, model, effort,
    /// options, sandbox and access, resolved exactly as that bot's own
    /// conversation resolves them — never the host's, which is what the shared
    /// chat row holds.
    #[allow(dead_code)]
    fn apply_bot_model_default(&self, chat_id: &str, request: &mut zeron_proto::RunRequest) {
        self.apply_bot_model_default_for(chat_id, None, request);
    }

    fn apply_bot_model_default_for(
        &self,
        chat_id: &str,
        actor: Option<&str>,
        request: &mut zeron_proto::RunRequest,
    ) {
        if let Some(bot) = self.run_speaker_for(chat_id, actor) {
            let binding = crate::bots::effective_binding(&bot.backend, None);
            let config = crate::bots::conversation_config(&binding);
            request.harness = Some(config.harness);
            request.model = config.model;
            request.reasoning = config.reasoning;
            request.model_options = config.model_options;
            request.sandbox = config.sandbox;
            request.access = config.access;
            request.plan = config.plan;
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let Ok(Some(chat)) = workspace.chat(chat_id) else {
            return;
        };
        let Some(bot_id) = chat.bot_id.as_deref() else {
            return;
        };
        let Ok(Some(bot)) = workspace.bot(bot_id) else {
            return;
        };
        // A chat the bot runs as itself in — one the person talks to it in —
        // follows the bot's binding
        // already stamped on its row (issue #180). A thread it spawned is not
        // that: it runs the model configuration of the subbot it was started
        // as (or the bot's threads setting), so a thread whose chat row pinned
        // no model runs what it runs rather than falling back to the harness's
        // own default. Whatever the thread's own pick pinned stays.
        if chat.is_bot_user_chat(bot.conversation_chat_id.as_deref()) {
            return;
        }
        let Ok(rows) = workspace.read_subbots() else {
            return;
        };
        let Ok(subbot) = crate::subbots::resolve_chat(&rows, &bot, chat.subbot_id.as_deref())
        else {
            return;
        };
        let Ok(binding) = crate::subbots::actor_binding(subbot.as_ref(), &bot, None) else {
            return;
        };
        if request.model.is_none() {
            request.model = binding.model;
        }
        if request.reasoning.is_none() {
            request.reasoning = binding.reasoning;
        }
    }

    /// Drain pending commands (host-only): evaluate → mark processed BEFORE execute →
    /// execute → write the outcome as the sole outcome writer.
    pub async fn drain_commands(&self, handle: &Arc<ChatDocHandle>) {
        self.drain_command_kind(handle, false).await;
    }

    async fn drain_command_kind(&self, handle: &Arc<ChatDocHandle>, controls_only: bool) {
        // A quiesced engine still serves controls (interrupt, answers): only
        // new work waits for the machine to wake.
        let _dispatch = if controls_only {
            None
        } else {
            match self.dispatch_guard() {
                Some(guard) => Some(guard),
                None => return, // quiesced for a Cloud sleep; lifting it re-drains
            }
        };
        let Some(sessions) = self.sessions() else {
            return; // executor not wired yet (or retired); the set_sessions kick re-drains
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        // Do not let another drain overtake a prompt waiting for mailbox
        // capacity (or preflight). Controls bypass this lock so a stalled
        // provider can still be interrupted or have its question answered.
        let mut prompt_guard = if controls_only {
            None
        } else {
            handle.command_drain_lock.try_lock().ok()
        };
        // Entries this pass decided to leave alone (processed dedupe hits).
        let mut skipped: HashSet<String> = HashSet::new();
        loop {
            let commands = match handle.doc.read_commands() {
                Ok(commands) => commands,
                Err(err) => {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "command read failed");
                    return;
                }
            };
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            // Dead-command sweep: Pending in the doc, consumed by the ledger,
            // and NOT mid-execution in this process — the crash window
            // between mark-processed and the outcome write. Left alone it is
            // a send no drain or retry can ever reach ("Sending…" forever,
            // 2026-08-19); terminalize it so the truth lands in the doc and
            // a user retry can mint a fresh attempt. `commands` may predate a
            // racing drain that has since resolved the command and released
            // its claim (resolve comes first), so once no claim is seen the
            // status is read again rather than overwriting that outcome.
            let still_pending = |id: &str| {
                handle.doc.read_commands().is_ok_and(|now| {
                    now.iter()
                        .any(|c| c.id == id && c.status == SessionCommandStatus::Pending)
                })
            };
            for c in &commands {
                if c.status == SessionCommandStatus::Pending
                    && !skipped.contains(&c.id)
                    && is_processed(&c.id)
                    && !lock(&self.inner.executing).contains(&c.id)
                    && still_pending(&c.id)
                {
                    tracing::warn!(chat = %handle.chat_id, command = %c.id,
                        "command consumed but never resolved (crash mid-execute?); rejecting");
                    self.resolve_command(
                        handle,
                        &c.id,
                        SessionCommandStatus::Rejected,
                        Some("interrupted before completion — retry to send again"),
                    );
                    skipped.insert(c.id.clone());
                }
            }
            let Some(entry) = commands
                .iter()
                .find(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !skipped.contains(&c.id)
                        && !is_processed(&c.id)
                        && (prompt_guard.is_some()
                            || !matches!(
                                c.payload,
                                SessionCommandPayload::Run { .. }
                                    | SessionCommandPayload::Steer { .. }
                            ))
                })
                .cloned()
            else {
                if prompt_guard.is_none() && !controls_only {
                    // Wait after handling controls, then re-read: simply
                    // returning here could miss a newly appended prompt.
                    prompt_guard = Some(handle.command_drain_lock.lock().await);
                    continue;
                }
                return;
            };
            let messages = handle.doc.read_entries_shared().unwrap_or_default();
            let current_turn_id = messages.last().map(|m| m.id.clone());
            let turn_is_past = |turn_id: &str| messages.iter().any(|m| m.id == turn_id);
            let disposition = evaluate_command(
                &entry,
                &EvaluationContext {
                    is_processed: &is_processed,
                    now_ms: now_ms(),
                    entries: &commands,
                    current_turn_id: current_turn_id.as_deref(),
                    turn_is_past: &turn_is_past,
                },
            );
            // Queued-attachment gate (BEFORE the processed mark — a deferred
            // command must stay eligible): a Run/Steer naming `pending://`
            // refs whose bytes haven't landed on this device yet waits for
            // the transfer instead of running without its images. The wait is
            // bounded unless they're safely stored; past it the command fails
            // loudly.
            if matches!(disposition, CommandDisposition::Execute) {
                let missing = self.missing_attachments(&entry);
                if !missing.is_empty() {
                    self.fetch_from_store(&handle.chat_id, &missing);
                    if now_ms().saturating_sub(entry.issued_at) < ATTACHMENT_WAIT_MAX_MS
                        || self.bytes_on_their_way(&missing)
                    {
                        tracing::info!(chat = %handle.chat_id, command = %entry.id,
                            missing = missing.len(), "command deferred: attachment bytes in transit");
                        self.arm_attachment_wait(handle);
                        return; // preserve order; UploadCommit / the wait timer re-kick
                    }
                    // In-flight claim, as for an execute: between the mark and
                    // the outcome, a racing drain's dead-command sweep would
                    // otherwise take this for a crash and write its own reason.
                    if !lock(&self.inner.executing).insert(entry.id.clone()) {
                        skipped.insert(entry.id.clone());
                        continue;
                    }
                    if let Err(err) = self.inner.store.mark_processed(&entry.id) {
                        tracing::error!(chat = %handle.chat_id, error = %err,
                            "processed-ledger write failed; halting drain");
                        lock(&self.inner.executing).remove(&entry.id);
                        return;
                    }
                    tracing::warn!(chat = %handle.chat_id, command = %entry.id,
                        "command rejected: attachments never arrived");
                    self.forget_store_looks(&missing);
                    self.resolve_command(
                        handle,
                        &entry.id,
                        SessionCommandStatus::Rejected,
                        Some("attachments never arrived"),
                    );
                    lock(&self.inner.executing).remove(&entry.id);
                    continue;
                }
            }
            // In-flight claim: guards the dead-command sweep (an id in
            // `executing` is alive, not crashed) and serializes racing
            // drains on the same entry.
            if !lock(&self.inner.executing).insert(entry.id.clone()) {
                skipped.insert(entry.id.clone());
                continue;
            }
            // Mark BEFORE executing: a crash mid-execution must never double-run a
            // command whose side effect may already have happened.
            if let Err(err) = self.inner.store.mark_processed(&entry.id) {
                tracing::error!(chat = %handle.chat_id, error = %err, "processed-ledger write failed; halting drain");
                lock(&self.inner.executing).remove(&entry.id);
                return;
            }
            match disposition {
                CommandDisposition::Skip => {
                    skipped.insert(entry.id.clone());
                }
                CommandDisposition::Expired => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Expired, None);
                }
                CommandDisposition::Superseded => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Superseded, None);
                }
                CommandDisposition::Execute => {
                    if matches!(
                        entry.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    ) {
                        crate::wake_trace::mark_command(entry.issued_at);
                        tracing::debug!(target: "first_word", chat = %handle.chat_id, "drain picked the run");
                        self.await_earlier_controls(handle, &entry.id).await;
                    }
                    let (status, resolution) = match self.execute(&sessions, handle, &entry).await {
                        Ok(outcome) => outcome,
                        Err(err) => (SessionCommandStatus::Rejected, Some(err.to_string())),
                    };
                    self.resolve_command(handle, &entry.id, status, resolution.as_deref());
                }
            }
            lock(&self.inner.executing).remove(&entry.id);
        }
    }

    /// The command's `pending://` attachment refs whose bytes are NOT on this
    /// device's disk yet. Empty when the command names none, when everything
    /// has landed, or when no uploads store is wired (tests) — absence of the
    /// subsystem must never wedge a queue.
    fn missing_attachments(&self, entry: &SessionCommandEntry) -> Vec<String> {
        let refs: Vec<String> = match &entry.payload {
            SessionCommandPayload::Run { request, .. } => request
                .attachments
                .iter()
                .filter(|p| crate::uploads::is_pending_ref(p))
                .cloned()
                .collect(),
            SessionCommandPayload::Steer { prompt, .. } => crate::uploads::pending_refs_in(prompt),
            _ => Vec::new(),
        };
        if refs.is_empty() {
            return refs;
        }
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    /// Arm (once per chat) the deferred-command re-check loop: while a
    /// pending unprocessed command still waits on attachment bytes, re-drain
    /// on a cadence so the bounded wait actually expires even if every
    /// event-driven kick was missed.
    fn arm_attachment_wait(&self, handle: &Arc<ChatDocHandle>) {
        let chat = handle.chat_id.clone();
        if !lock(&self.inner.drain_waiting).insert(chat.clone()) {
            return;
        }
        let weak = Arc::downgrade(handle);
        let host = self.clone();
        self.spawn_worker(async move {
            loop {
                tokio::time::sleep(ATTACHMENT_WAIT_RECHECK).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
            }
            lock(&host.inner.drain_waiting).remove(&chat);
        });
    }

    /// True while some pending, unprocessed command still waits on bytes.
    fn awaiting_attachments(&self, handle: &Arc<ChatDocHandle>) -> bool {
        let commands = handle.doc.read_commands().unwrap_or_default();
        let command_waiting = commands.iter().any(|c| {
            c.status == SessionCommandStatus::Pending
                && !self.inner.store.is_processed(&c.id).unwrap_or(false)
                && !self.missing_attachments(c).is_empty()
        });
        command_waiting
            || handle
                .doc
                .read_queue()
                .ok()
                .and_then(|q| q.into_iter().next())
                .is_some_and(|head| !self.missing_row_attachments(&head).is_empty())
    }

    /// Rewrite a request's landed `pending://` refs to this device's absolute
    /// paths — in the attachments list AND the prompt text — so the harness
    /// (and the persisted user entry) see ordinary local files, exactly like
    /// the legacy pre-upload flow produced.
    fn resolve_request_attachments(&self, request: &mut zeron_proto::RunRequest) {
        self.resolve_attachment_refs(&mut request.prompt, &mut request.attachments);
    }

    /// Rewrite landed `pending://` refs in `attachments` (and wherever the
    /// prompt names them) to this device's absolute paths.
    fn resolve_attachment_refs(&self, prompt: &mut String, attachments: &mut [String]) {
        let Some(uploads) = self.inner.uploads.get() else {
            return;
        };
        for path in attachments.iter_mut() {
            if let Some(abs) = uploads.localize(path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, path, &abs);
                *path = abs;
            }
        }
        // Paths only the prompt names (older clients sent no list).
        for path in crate::uploads::attachment_lines_in(&prompt.clone()) {
            if let Some(abs) = uploads.localize(&path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, &path, &abs);
            }
        }
    }

    /// A queue row's `pending://` refs whose bytes are not on this device
    /// yet ([`Self::missing_attachments`] for rows). Covers refs in the
    /// row's text too: older clients inlined the attachment trailer.
    fn missing_row_attachments(&self, item: &QueuedMessage) -> Vec<String> {
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        let mut refs: Vec<String> = item
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect();
        for r in crate::uploads::pending_refs_in(&item.text) {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    /// [`Self::resolve_request_attachments`] for a bare prompt (Steer).
    fn resolve_prompt_attachments(&self, prompt: &str) -> String {
        let Some(uploads) = self.inner.uploads.get() else {
            return prompt.to_string();
        };
        let mut out = prompt.to_string();
        let mut refs = crate::uploads::pending_refs_in(prompt);
        for path in crate::uploads::attachment_lines_in(prompt) {
            if !refs.contains(&path) {
                refs.push(path);
            }
        }
        for r in refs {
            if let Some(abs) = uploads.localize(&r) {
                out = crate::uploads::rewrite_pending_ref(&out, &r, &abs);
            }
        }
        out
    }

    /// Host-only outcome write (ledger rule 2).
    fn resolve_command(
        &self,
        handle: &ChatDocHandle,
        command_id: &str,
        status: SessionCommandStatus,
        resolution: Option<&str>,
    ) {
        if let Err(err) = handle
            .doc
            .set_command_status(command_id, status, resolution)
        {
            tracing::warn!(
                chat = %handle.chat_id,
                command = %command_id,
                error = %err,
                "command outcome write failed"
            );
        }
    }

    /// `entry` is a prompt sent before the Stop that has already acted on
    /// this chat: the Stop cancelled it. Returns its message id.
    fn cancelled_by_stop(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Option<String> {
        let message_id = match &entry.payload {
            SessionCommandPayload::Run { message_id, .. } => message_id.clone(),
            SessionCommandPayload::Steer { message_id, .. } => {
                message_id.clone().unwrap_or_else(|| entry.id.clone())
            }
            _ => return None,
        };
        let stop = lock(&handle.stopped_by).clone()?;
        let commands = handle.doc.read_commands().ok()?;
        let at = commands.iter().position(|c| c.id == entry.id)?;
        let stop_at = commands.iter().position(|c| c.id == stop)?;
        (at < stop_at).then_some(message_id)
    }

    async fn execute(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        if let Some(message_id) = self.cancelled_by_stop(handle, entry) {
            // Still the user's message: it waits at the head of the paused
            // queue, to send, edit or remove — never stranded unrun in the
            // transcript, where nothing would ever answer it.
            let (prompt, attachments) = match &entry.payload {
                SessionCommandPayload::Run { request, .. } => {
                    (request.prompt.clone(), request.attachments.clone())
                }
                SessionCommandPayload::Steer { prompt, .. } => (prompt.clone(), Vec::new()),
                _ => (String::new(), Vec::new()),
            };
            let row = QueuedMessage {
                id: message_id,
                text: prompt,
                attachments,
                hold_for_turn_end: false,
                issued_by: entry.issued_by.clone(),
                issued_at: entry.issued_at.min(now_ms()),
                edited_at: None,
                delivery_gate: None,
                config: None,
            };
            let queued = handle
                .doc
                .read_queue()
                .is_ok_and(|q| q.iter().any(|r| r.id == row.id));
            if !queued && let Err(err) = handle.doc.insert_queued(0, &row) {
                tracing::warn!(chat = %chat_id, error = %err, "message cancelled by a Stop not kept in the queue");
            }
            handle.queue_paused.store(true, Ordering::Release);
            handle.publish_queue();
            tracing::info!(chat = %chat_id, "prompt sent before a Stop that has acted: held in the queue");
            return Ok((
                SessionCommandStatus::Applied,
                Some("cancelled by the Stop sent after it".into()),
            ));
        }
        match &entry.payload {
            SessionCommandPayload::Run {
                request,
                message_id,
            } => {
                // A `Run` executed here is a turn in the chat, and a bot
                // thread's child takes it as a new turn in that thread: the
                // row reopens under this message before the turn starts, so
                // the supervisor watches it (issue #409).
                self.reopen_thread_for_turn(chat_id, &entry.payload);
                let mut request = request.clone();
                // Queued-attachment refs (`pending://`) resolve to this
                // host's absolute paths before anything persists or
                // dispatches — the drain already gated on the bytes being
                // present, so every ref resolves here.
                self.resolve_request_attachments(&mut request);
                // A person's message in an explicit room (issue #917, Unit 4)
                // is a room event, not a plain-slot bot run: append it once and
                // let the room's strong cue or decision choose who wakes.
                if let Some(decider) = self.room_decider()
                    && let Some(chat) = self
                        .workspace()
                        .and_then(|ws| ws.chat(chat_id).ok().flatten())
                        .filter(|chat| chat.is_explicit_room() && chat.bot_id.is_none())
                {
                    let text = request.prompt.clone();
                    let created_at = entry.issued_at.min(now_ms());
                    handle.write_user_message_with_reply(
                        message_id,
                        &text,
                        created_at,
                        request.reply_to.as_ref(),
                    )?;
                    let reply_to_id = request.reply_to.as_ref().map(|reply| reply.id.clone());
                    decider.on_human_message(
                        &chat.id,
                        message_id,
                        &text,
                        reply_to_id.as_deref(),
                    );
                    return Ok((SessionCommandStatus::Applied, None));
                }
                // Worktree directive (WorktreeSpec): materialize on THIS host at
                // drain time — the durable command plane replaces the sender's
                // old blocking CreateWorktree relay RPC, whose lost reply wedged
                // the composer on "Sending…" while the run proceeded anyway.
                // `take()` resolves the request before dispatch, so the journal
                // and steer→new-turn fallbacks reuse the created path instead of
                // minting another checkout.
                let worktree_spec = request.worktree.take();
                let fresh_worktree = match &worktree_spec {
                    Some(spec) => match self.materialize_worktree(chat_id, &spec).await {
                        Ok((cwd, fresh)) => {
                            request.cwd = cwd;
                            fresh
                        }
                        // Only a repository with no commit to branch from
                        // runs in its own folder (handled inside
                        // `materialize_worktree`). Any other failure must not
                        // quietly share the project's checkout between threads:
                        // reject the Run so the sender sees why instead of
                        // working on `main` in someone else's tree.
                        Err(err) => {
                            tracing::warn!(chat = %chat_id, repo = %spec.repo_path,
                                error = %err,
                                "a worktree could not be made; refusing to run in the project's folder");
                            return Err(err);
                        }
                    },
                    None => None,
                };
                // Claim-on-first-command: a run for a chat with no workspace row
                // creates the row under our device id (we are about to host it).
                if let Some(ws) = self.workspace() {
                    ws.claim_chat(chat_id, Some(&request.cwd))?;
                    // Older clients send `~` for a projectless run; a chat
                    // created with a scratch folder — or with a bot's home, for
                    // a bot's conversation — runs there instead.
                    if zeron_proto::projectless::is_home_cwd(&request.cwd)
                        && let Ok(Some(chat)) = ws.chat(chat_id)
                        && let Some(cwd) = chat.cwd.filter(|cwd| {
                            chat.space_id.is_none()
                                && (zeron_proto::projectless::is_scratch_cwd(cwd)
                                    || zeron_proto::projectless::is_in_bot_home(cwd))
                        })
                    {
                        request.cwd = cwd;
                    }
                    // A pre-existing row (the client's createChat raced ahead)
                    // still carries the repo folder — repoint it at the fresh
                    // worktree, and stamp the actual `zeron/<name>` branch so
                    // the footer and the title-rename flow see it.
                    if let Some(wt) = &fresh_worktree {
                        if let Err(err) = ws.set_chat_cwd(chat_id, &wt.path) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree cwd stamp failed");
                        }
                        if let Err(err) = ws.set_chat_branch(chat_id, &wt.branch) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree branch stamp failed");
                        }
                        // A task's run is written at `start_task` time, when the
                        // thread still stood in the project's primary folder;
                        // this drain just cut the worktree it works in. The run
                        // takes the new path too, so its reviewer, its fan-out
                        // children and a revived turn land where the work is
                        // (ADR 0060, issue #317).
                        if let Some(store) = self.workflows()
                            && let Some(run) = store.of_chat(chat_id)
                            && let Err(err) = store.set_cwd(&run.id, &wt.path, chrono::Utc::now())
                        {
                            tracing::warn!(chat = %chat_id, run = %run.id, error = %err, "workflow run cwd stamp failed");
                        }
                    }
                }
                if let Some(spec) = worktree_spec.as_ref()
                    && spec.space_id.is_some()
                {
                    self.complete_worktree_setup_handoff(
                        &entry.id,
                        chat_id,
                        spec,
                        fresh_worktree.as_ref(),
                    );
                }
                let harness = self.harness_for_turn(chat_id, &mut request);
                // A row with no config renders no harness glyph (and every
                // later dispatch falls back to the engine default), so stamp
                // what this run actually executes with. Claimed rows and
                // catalog-not-loaded createChats both land here; the racing
                // real createChat carries the same picked values.
                if let Some(ws) = self.workspace()
                    && ws.chat_config(chat_id).is_none()
                {
                    let config = zeron_proto::ChatConfig {
                        harness,
                        model: request.model.clone(),
                        reasoning: request.reasoning,
                        model_options: request.model_options.clone(),
                        sandbox: request.sandbox,
                        access: request.access,
                        plan: request.plan,
                    };
                    if let Err(err) = ws.set_chat_config(chat_id, &config) {
                        tracing::warn!(chat = %chat_id, error = %err, "run-config backfill failed");
                    }
                }
                // A run on another provider than the live turn's (a stale
                // client, another device's switch) waits for the turn: the
                // provider never changes by killing a turn mid-flight.
                let other_provider = sessions
                    .live_harness(chat_id)
                    .is_some_and(|live| live != harness);
                // Sent before the turn now running had started: the sender never
                // saw that turn, so it can't be a steer into it. Two messages sent
                // to a sleeping Cloud machine (or an offline host) start one turn
                // each; steering the second into the first cut the first off with
                // an empty reply.
                // Only when an earlier send started that turn: nothing else changes.
                let sent_before_turn = sessions
                    .turn_started_ms(chat_id)
                    .is_some_and(|started| entry.issued_at < started)
                    && self.live_turn_sent_earlier(handle, entry, message_id);
                if other_provider
                    || sent_before_turn
                    || sessions.defers_to_turn_end(chat_id, Some((harness, &request)))
                {
                    self.hold_until_turn_end(
                        handle,
                        message_id,
                        &request.prompt,
                        entry.issued_at,
                        false,
                        Some(&request),
                    )?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("held until the turn ends".into()),
                    ));
                }
                // Timestamp canonicalization: the user message lands in
                // history at the moment the user SENT it (the entry's
                // issued_at, clamped against clock skew) — not whenever this
                // host got around to draining a queued command. Idempotent by
                // id, so the dispatch path's own execution-time write dedupes
                // to a no-op. A provider switch's seam lands with it, above.
                sessions.note_provider_switch(chat_id, harness, handle, Some(message_id));
                if let Err(err) = handle.write_user_message_with_reply_unstamped(
                    message_id,
                    &request.prompt,
                    entry.issued_at.min(now_ms()),
                    request.reply_to.as_ref(),
                ) {
                    tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
                }
                self.dispatch_with_source_context(
                    sessions,
                    chat_id,
                    harness,
                    request,
                    Some(message_id.clone()),
                )
                .await?;
                // A fresh user-authored turn is the deliberate action that
                // thaws a queue frozen by Cancel. Clear only after dispatch
                // succeeds so a failed send cannot silently unfreeze it.
                handle.queue_paused.store(false, Ordering::Release);
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::Steer { prompt, message_id } => {
                // A steer into a settled thread is a turn of its own (the
                // dead-run fallback below dispatches one), and the row reopens
                // under its message id; into a working thread the row is open
                // and stays so (issue #409).
                self.reopen_thread_for_turn(chat_id, &entry.payload);
                self.deliver_prompt(
                    sessions,
                    handle,
                    prompt,
                    message_id.clone(),
                    entry.issued_at,
                )
                .await
            }
            SessionCommandPayload::Interrupt {} => {
                self.await_earlier_prompts(sessions, handle, &entry.id)
                    .await;
                *lock(&handle.stopped_by) = Some(entry.id.clone());
                // Sends before this Stop that are still on their way (a slow
                // dispatch the wait above gave up on) are cancelled with it.
                if let Ok(commands) = handle.doc.read_commands()
                    && let Some(at) = commands.iter().position(|c| c.id == entry.id)
                {
                    let earlier = commands[..at]
                        .iter()
                        .filter(|c| c.status == SessionCommandStatus::Pending)
                        .filter_map(|c| match &c.payload {
                            SessionCommandPayload::Run { message_id, .. } => {
                                Some(message_id.clone())
                            }
                            SessionCommandPayload::Steer { message_id, .. } => {
                                Some(message_id.clone().unwrap_or_else(|| c.id.clone()))
                            }
                            _ => None,
                        })
                        .collect();
                    sessions.cancel_sent_messages(&handle.chat_id, earlier);
                }
                self.interrupt_and_pause_queue(sessions, handle).await?;
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::RespondInput {
                request_id,
                answers,
                actor,
                grant,
            } => {
                let actor = actor.clone().unwrap_or_else(|| {
                    zeron_proto::InputActor::human(
                        Some(self.inner.config.device_id.clone()),
                        "command",
                    )
                });
                let outcome = sessions.respond_input_as(
                    chat_id,
                    request_id,
                    answers.clone(),
                    actor,
                    grant.clone(),
                )?;
                match outcome {
                    crate::sessions::RespondInputOutcome::Live(_) => {
                        return Ok((SessionCommandStatus::Applied, None));
                    }
                    crate::sessions::RespondInputOutcome::Rejected(why) => {
                        return Ok((SessionCommandStatus::Rejected, Some(why)));
                    }
                    crate::sessions::RespondInputOutcome::LedgerOnly(row) => {
                        // The ledger resolved it, but its run is gone (or it
                        // was a ledger-only card such as a workflow gate):
                        // stamp the transcript part and hand the result to
                        // the consumer / orphan-turn fallback.
                        let source_chat = row.chat_id.clone();
                        if let Err(err) =
                            self.resolve_input_part(&source_chat, request_id, &answers)
                        {
                            tracing::warn!(chat = %source_chat, request = %request_id, error = %err,
                                "resolved input transcript part could not be stamped");
                        }
                        if let Err(err) = self.consume_input_request(&row).await {
                            tracing::warn!(chat = %source_chat, request = %request_id, error = %err,
                                "input request consumer failed");
                        }
                        if row.kind == zeron_proto::UserInputKind::Question {
                            if answers.is_empty() {
                                return Ok((
                                    SessionCommandStatus::Applied,
                                    Some("closed unanswered".into()),
                                ));
                            }
                            let questions = row.questions.clone();
                            let request = sessions
                                .last_request(&source_chat)
                                .or_else(|| self.request_from_chat_row(&source_chat, ""));
                            let Some(mut request) = request else {
                                return Ok((
                                    SessionCommandStatus::Applied,
                                    Some("answered (no run to resume)".into()),
                                ));
                            };
                            request.prompt = respond_input_prompt(&questions, &answers);
                            request.resume = None; // dispatch re-derives the harness session
                            request.reply_to = None;
                            request.attachments = Vec::new();
                            let harness = self.harness_for_turn(&source_chat, &mut request);
                            self.dispatch_with_source_context(
                                sessions, &source_chat, harness, request, None,
                            )
                            .await?;
                            return Ok((
                                SessionCommandStatus::Applied,
                                Some("answered as new turn".into()),
                            ));
                        }
                        let resolution = match row.status {
                            zeron_proto::InputRequestStatus::Denied => "denied",
                            zeron_proto::InputRequestStatus::Approved => "approved",
                            zeron_proto::InputRequestStatus::Cancelled => "closed unanswered",
                            _ => row.status.as_str(),
                        };
                        return Ok((
                            SessionCommandStatus::Applied,
                            Some(resolution.to_string()),
                        ));
                    }
                    crate::sessions::RespondInputOutcome::Unknown => {}
                }
                // Legacy/no-ledger fallback: only a request id the doc shows
                // as an OPEN question on a SETTLED entry gets the orphan
                // fallback; a mismatched or already-resolved id is still
                // rejected, and a streaming entry's question belongs to the
                // live run.
                let questions = handle.doc.read_entries_shared().ok().and_then(|entries| {
                    entries
                        .iter()
                        .rev()
                        .filter(|e| e.status != Some(MessageStatus::Streaming))
                        .find_map(|e| {
                            e.parts.iter().find_map(|p| match p {
                                MessagePart::Input {
                                    request_id: rid,
                                    questions,
                                    resolved: false,
                                    ..
                                } if rid == request_id => Some(questions.clone()),
                                _ => None,
                            })
                        })
                });
                let Some(questions) = questions else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request".into()),
                    ));
                };
                // Closed without an answer: there is nothing to deliver, and
                // a resumed turn would only say so. Record it and stop.
                if answers.is_empty() {
                    handle.doc.resolve_input(request_id, answers)?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("closed unanswered".into()),
                    ));
                }
                // The run died under the question (engine restart, crash).
                // The question is still open in the doc and the command is
                // durable, so honor it anyway — stamp the part resolved and
                // deliver the answers as the next (resumed) turn.
                let request = sessions
                    .last_request(chat_id)
                    .or_else(|| self.request_from_chat_row(chat_id, ""));
                let Some(mut request) = request else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request and no prior run config".into()),
                    ));
                };
                request.prompt = respond_input_prompt(&questions, answers);
                request.resume = None; // dispatch re-derives the harness session
                request.reply_to = None;
                request.attachments = Vec::new();
                if let Err(err) = handle.doc.resolve_input(request_id, answers) {
                    tracing::warn!(chat = %chat_id, request = %request_id, error = %err,
                        "orphaned input resolve failed");
                }
                let harness = self.harness_for_turn(chat_id, &mut request);
                self.dispatch_with_source_context(sessions, chat_id, harness, request, None)
                    .await?;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("answered as new turn".into()),
                ))
            }
        }
    }

    /// Park a prompt for a turn-boundary agent in the visible queue instead
    /// of its mailbox, keeping the message id so the transcript entry written
    /// at delivery is the same message. Steers lead ordinary rows.
    /// The running turn is the latest message in the transcript, sent as a run no
    /// later than `entry` and not `entry`'s own: a second send that went out while
    /// the host was away, now arriving behind the first.
    fn live_turn_sent_earlier(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
        message_id: &str,
    ) -> bool {
        let Some(live) = handle.doc.read_entries_shared().ok().and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|e| e.role == MessageRole::User)
                .map(|e| e.id.clone())
        }) else {
            return false;
        };
        if live == message_id {
            return false;
        }
        handle.doc.read_commands().is_ok_and(|commands| {
            commands.iter().any(|c| {
                c.id != entry.id
                    && c.issued_at <= entry.issued_at
                    && matches!(&c.payload, SessionCommandPayload::Run { message_id, .. } if *message_id == live)
            })
        })
    }

    fn hold_until_turn_end(
        &self,
        handle: &Arc<ChatDocHandle>,
        message_id: &str,
        prompt: &str,
        issued_at: i64,
        steer: bool,
        request: Option<&zeron_proto::RunRequest>,
    ) -> Result<(), EngineError> {
        let item = QueuedMessage {
            id: message_id.to_string(),
            text: prompt.to_string(),
            attachments: request.map(|r| r.attachments.clone()).unwrap_or_default(),
            hold_for_turn_end: false,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: issued_at.min(now_ms()),
            edited_at: None,
            delivery_gate: None,
            config: None,
        };
        if handle.doc.read_queue()?.iter().any(|row| row.id == item.id) {
            return Ok(()); // a redelivered command: already held
        }
        if let Some(request) = request {
            lock(&handle.held_sends).insert(item.id.clone(), request.clone());
        }
        if steer {
            handle
                .doc
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
        } else {
            handle.doc.push_queued(&item)?;
        }
        // Sending is the deliberate action that thaws a queue frozen by Cancel.
        handle.queue_paused.store(false, Ordering::Release);
        handle.publish_queue();
        Ok(())
    }

    /// Put a typed prompt in front of a live agent: steer it in, or — with no
    /// live steerable run — deliver the durable command as the next turn.
    /// After an engine restart `last_request` is empty too, so rebuild the run
    /// config from the chat's workspace row (zeron derived dispatch config from
    /// the chat row the same way — sessions.ts:601-620); dispatch's engine-owned
    /// resume then reattaches the prior harness conversation.
    ///
    /// Turn-boundary drivers retain explicit steers until their next boundary.
    async fn deliver_prompt(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        prompt: &str,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        // Explicit steering uses the run mailbox when the agent reads it
        // mid-turn. A turn-boundary agent would read it only after the turn,
        // so it waits in the queue, ahead of ordinary rows, and reaches the
        // transcript when it is actually delivered. Never interrupt to hurry
        // steering.
        let prompt = self.resolve_prompt_attachments(prompt);
        // A live turn without a mailbox can't take it either: the fresh
        // dispatch below would interrupt it.
        let unsteerable_turn =
            sessions.turn_in_flight(chat_id) && !sessions.live_run_steerable(chat_id);
        if !prompt.trim().is_empty()
            && (unsteerable_turn || sessions.defers_to_turn_end(chat_id, None))
        {
            let id = message_id.unwrap_or_else(new_id);
            self.hold_until_turn_end(handle, &id, &prompt, issued_at, true, None)?;
            return Ok((
                SessionCommandStatus::Applied,
                Some("held until the turn ends".into()),
            ));
        }
        // The transcript shows the send while mailbox backpressure holds it.
        // A pending agent update instead holds it in the queue below, where a
        // transcript copy would duplicate it until the update finishes.
        if !sessions.live_run_update_pending(chat_id)
            && let Some(message_id) = message_id.as_deref()
            && let Err(err) = handle.write_user_message_with_reply_unstamped(
                message_id,
                &prompt,
                issued_at.min(now_ms()),
                None,
            )
        {
            tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
        }
        // A steer is read at once: while a command runs, its turn stops in
        // place first (the runtime and its background work stay).
        let steer = match sessions
            .steer_now(
                chat_id,
                &prompt,
                Vec::new(),
                message_id.clone(),
                issued_at,
                None,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Some(message_id) = message_id.as_deref() {
                    handle.stamp_existing_entry_early(message_id);
                }
                return Err(err);
            }
        };
        match steer {
            SteerOutcome::Accepted => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok((SessionCommandStatus::Applied, None))
            }
            SteerOutcome::NotSteerable => {
                if let Some(message_id) = message_id.as_deref() {
                    handle.write_user_message_with_reply_unstamped(
                        message_id,
                        &prompt,
                        issued_at.min(now_ms()),
                        None,
                    )?;
                }
                let request = sessions
                    .last_request(chat_id)
                    .or_else(|| self.request_from_chat_row(chat_id, &prompt));
                let Some(mut request) = request else {
                    if let Some(message_id) = message_id.as_deref() {
                        handle.stamp_existing_entry_early(message_id);
                    }
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no live run and no prior run config".into()),
                    ));
                };
                request.prompt = prompt;
                request.resume = None; // dispatch re-derives the harness session
                // A typed prompt answers nothing: never the earlier message's target.
                request.reply_to = None;
                // A reused config must not re-inline the PREVIOUS turn's
                // images; this prompt's own refs (if any) ride its text.
                request.attachments = Vec::new();
                let harness = self.harness_for_turn(chat_id, &mut request);
                self.dispatch_with_source_context(sessions, chat_id, harness, request, message_id)
                    .await?;
                handle.queue_paused.store(false, Ordering::Release);
                Ok((
                    SessionCommandStatus::Applied,
                    Some("queued as new turn".into()),
                ))
            }
            SteerOutcome::DeferredByUpdate => {
                if let Some(message_id) = message_id.as_deref() {
                    handle.stamp_existing_entry_early(message_id);
                }
                let id = message_id.unwrap_or_else(new_id);
                self.hold_until_turn_end(handle, &id, &prompt, issued_at, true, None)?;
                // The completed turn's status publication normally re-drains
                // this queue. Also cover completion racing the enqueue itself.
                self.drain_queue(handle).await;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("held until the agent update finishes".into()),
                ))
            }
        }
    }

    /// Stamp `chat_id`'s checkout source (branch, repo root, checkout id) from
    /// `cwd`, so PR watches and checkout surfaces follow this chat's own
    /// branch. Best-effort: a folder that is not a checkout keeps what it had.
    pub(crate) async fn stamp_source_context(&self, chat_id: &str, cwd: &str) {
        if let Some(workspace) = self.workspace()
            && let Some(context) = self.capture_source_context(cwd).await
            && let Err(err) = workspace.set_chat_source_context(chat_id, &context)
        {
            tracing::warn!(chat = %chat_id, error = %err, "conversation source stamp failed");
        }
    }

    pub(crate) async fn capture_source_context(&self, cwd: &str) -> Option<ConversationSourceContext> {
        let repos = self.inner.repos.get()?;
        let path = Path::new(cwd);
        // Three `git` processes: side by side, not one after another.
        let (identity, branch, head_sha) = tokio::join!(
            repos.checkout_identity(path),
            repos.current_branch(path),
            repos.head_sha(path),
        );
        let identity = identity.ok()?;
        let branch = branch.ok()?;
        let head_sha = head_sha.ok().flatten();
        Some(ConversationSourceContext {
            checkout_id: identity.id,
            repo_root: identity.root.to_string_lossy().into_owned(),
            cwd: cwd.to_string(),
            branch,
            head_sha,
            observed_at: chrono::Utc::now(),
        })
    }

    /// Every fresh harness dispatch crosses this boundary, including
    /// steer/input fallbacks and crash recovery. The conversation records
    /// the checkout the harness will actually observe, rather than whichever
    /// checkout state was current on an earlier turn: read as the dispatch
    /// starts, beside it rather than before it. Its `git` processes took
    /// ~25 ms (M5 Max; more on slower Macs) in front of every agent start,
    /// and the agent reads nothing of its checkout for far longer than that
    /// (its own startup is ~250 ms before its first request).
    pub(crate) async fn dispatch_with_source_context(
        &self,
        sessions: &SessionsEngine,
        chat_id: &str,
        harness: HarnessId,
        request: zeron_proto::RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        self.dispatch_with_source_context_for(
            sessions,
            chat_id,
            None,
            harness,
            request,
            message_id,
        )
        .await
    }

    /// [`Self::dispatch_with_source_context`] for one actor `(chat, bot)`.
    pub(crate) async fn dispatch_with_source_context_for(
        &self,
        sessions: &SessionsEngine,
        chat_id: &str,
        actor_bot: Option<&str>,
        harness: HarnessId,
        request: zeron_proto::RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        // Stamped on a task of its own: the drain resolves the command as
        // soon as the run is dispatched, never behind the `git` processes.
        if self.workspace().is_some() {
            let host = self.clone();
            let chat_id = chat_id.to_owned();
            let cwd = request.cwd.clone();
            self.spawn_worker(async move {
                host.stamp_source_context(&chat_id, &cwd).await;
                tracing::debug!(target: "first_word", chat = %chat_id, "source context: stamped");
            });
        }
        sessions
            .dispatch_actor(chat_id, actor_bot, harness, request, message_id)
            .await
    }

    async fn materialize_worktree(
        &self,
        chat_id: &str,
        spec: &zeron_proto::WorktreeSpec,
    ) -> Result<(String, Option<zeron_proto::Worktree>), EngineError> {
        if let Some(ws) = self.workspace()
            && let Ok(Some(chat)) = ws.chat(chat_id)
            && let Some(cwd) = chat.cwd
            && crate::workspace_host::linked_worktree_root(std::path::Path::new(&cwd)).is_some_and(
                |root| same_file::is_same_file(&root, &spec.repo_path).unwrap_or(false),
            )
        {
            tracing::info!(chat = %chat_id, cwd = %cwd, "worktree spec: reusing the chat's existing worktree");
            return Ok((cwd, None));
        }
        let repos = self
            .inner
            .repos
            .get()
            .ok_or_else(|| EngineError::Other("repos engine not wired".into()))?;
        // A repository with no commit yet (a fresh `git init`) has nothing a
        // worktree could branch from. The chat runs in the project's folder, as
        // zgx's Current checkout does and the #536 regression pins; the drain
        // still dispatches the send instead of throwing it away. Any other
        // failure below stays an error rather than sharing the checkout.
        let repo = std::path::Path::new(&spec.repo_path);
        if let (Ok(false), Ok(false)) = (
            repos.resolves_to_commit(repo, &spec.base).await,
            repos.resolves_to_commit(repo, "HEAD").await,
        ) {
            tracing::info!(chat = %chat_id, repo = %spec.repo_path,
                "worktree spec: the repository has no commit yet; running in its folder");
            return Ok((spec.repo_path.clone(), None));
        }
        let worktree = repos
            .create_worktree(repo, &spec.base)
            .await?;
        tracing::info!(
            chat = %chat_id,
            path = %worktree.path,
            branch = %worktree.branch,
            "worktree materialized for run"
        );
        Ok((worktree.path.clone(), Some(worktree)))
    }

    fn complete_worktree_setup_handoff(
        &self,
        command_id: &str,
        chat_id: &str,
        spec: &zeron_proto::WorktreeSpec,
        fresh_worktree: Option<&zeron_proto::Worktree>,
    ) {
        let Some((project_actions, terminals)) = self.inner.project_action_runtime.get() else {
            return;
        };
        let outcome = match (spec.space_id.as_deref(), fresh_worktree) {
            (Some(space_id), Some(worktree)) => self
                .resolve_and_launch_worktree_setup(
                    project_actions,
                    terminals,
                    space_id,
                    spec,
                    worktree,
                )
                .unwrap_or_else(|err| ProjectActionSetupHandoff {
                    setup_action: None,
                    setup_error: Some(err.to_string()),
                }),
            _ => ProjectActionSetupHandoff {
                setup_action: None,
                setup_error: None,
            },
        };
        if let Some(run) = &outcome.setup_action {
            let _ = terminals.associate_chat(&run.terminal.id, chat_id);
        }
        project_actions.complete_setup_handoff(command_id, chat_id, outcome);
    }

    fn resolve_and_launch_worktree_setup(
        &self,
        project_actions: &ProjectActionsStore,
        terminals: &Terminals,
        space_id: &str,
        spec: &zeron_proto::WorktreeSpec,
        worktree: &zeron_proto::Worktree,
    ) -> Result<ProjectActionSetupHandoff, EngineError> {
        let workspace = self
            .workspace()
            .ok_or_else(|| EngineError::Other("workspace host not wired".into()))?;
        let space = workspace
            .space(space_id)?
            .ok_or_else(|| EngineError::Other("Project not found".into()))?;
        if space.device_id != self.inner.config.device_id {
            return Err(EngineError::Other(
                "Project belongs to another device".into(),
            ));
        }
        let project_root = std::fs::canonicalize(&space.path)?;
        let requested_root = std::fs::canonicalize(&spec.repo_path)?;
        if project_root != requested_root {
            return Err(EngineError::Other(
                "Project path does not match worktree repository".into(),
            ));
        }
        // The store keys configuration by the original Space path, which may
        // be a symlink. Keep canonical paths for validation and execution only.
        let setup_action = project_actions
            .setup_action(space_id, std::path::Path::new(&space.path))?
            .map(|action| {
                launch_project_setup_action(
                    terminals,
                    &action,
                    &project_root,
                    std::path::Path::new(&worktree.path),
                    120,
                    32,
                )
            })
            .transpose()?;
        Ok(ProjectActionSetupHandoff {
            setup_action,
            setup_error: None,
        })
    }

    /// A steer-turned-run with no in-process `last_request` (engine restarted
    /// since the last turn): rebuild the run config from the chat's workspace
    /// row — cwd from the row, model/reasoning/options/sandbox from its config
    /// (composer defaults otherwise). `None` without a workspace host or row.
    // (Also the RespondInput dead-run fallback's config source.)
    pub(crate) fn request_from_chat_row(
        &self,
        chat_id: &str,
        prompt: &str,
    ) -> Option<zeron_proto::RunRequest> {
        let workspace = self.workspace()?;
        let chat = match workspace.chat(chat_id) {
            Ok(chat) => chat?,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "workspace chat read failed");
                return None;
            }
        };
        let config = chat.config;
        Some(zeron_proto::RunRequest {
            reply_to: None,
            mcp: None,
            prompt: prompt.to_string(),
            harness: config.as_ref().map(|c| c.harness),
            model: config.as_ref().and_then(|c| c.model.clone()),
            reasoning: config.as_ref().and_then(|c| c.reasoning),
            model_options: config
                .as_ref()
                .map(|c| c.model_options.clone())
                .unwrap_or_default(),
            cwd: chat.cwd.unwrap_or_default(),
            sandbox: config
                .as_ref()
                .map(|c| c.sandbox)
                .unwrap_or(zeron_proto::SandboxLevel::WorkspaceWrite),
            auto_approve: false,
            access: config.as_ref().map(|c| c.access).unwrap_or_default(),
            plan: config.as_ref().is_some_and(|c| c.plan),
            code_mode: false,
            zeron_mcp_only: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
        })
    }

    fn save_snapshot(&self, handle: &ChatDocHandle) {
        self.persist(handle, false);
    }

    /// Save with any snapshot deltas folded in: the handle is going away
    /// (eviction, shutdown), so the next open reads one blob.
    fn save_snapshot_compacted(&self, handle: &ChatDocHandle) {
        self.persist(handle, true);
    }

    fn persist(&self, handle: &ChatDocHandle, compact: bool) {
        if handle.retired.load(Ordering::Relaxed) {
            // A chat2 seed replaced this lineage on disk; persisting this
            // handle's fat doc would clobber the thin one. But retired with
            // NO thin lineage on disk (a stuck handle from the born-gen2
            // race) means this doc is its transcript's only copy — skipping
            // the save turned an app quit into total loss (2026-08-11);
            // persist it, and let the adopt path convert it on reopen.
            // The epoch column alone: no blob read or delta merge.
            let thin_on_disk = matches!(
                self.inner.store.snapshot_epoch(&handle.chat_id),
                Ok(epoch) if epoch >= crate::chat2_host::CHAT2_DOC_EPOCH
            );
            if thin_on_disk {
                return;
            }
        }
        if let Some(persistence) = &handle.persistence {
            if compact {
                persistence.compact_sync();
            } else {
                persistence.flush_sync();
            }
            return;
        }
        match handle.doc.export_snapshot() {
            Ok(bytes) => {
                handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
                if let Err(err) = self.inner.store.save_snapshot(&handle.chat_id, &bytes) {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot save failed");
                }
            }
            Err(err) => {
                tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot export failed");
            }
        }
    }

    /// A fork must be durable before publishing its discoverable registry row.
    pub(crate) fn persist_fork(&self, handle: &ChatDocHandle) -> Result<(), EngineError> {
        let bytes = handle.doc.export_snapshot()?;
        self.inner.store.save_snapshot(&handle.chat_id, &bytes)?;
        handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
        Ok(())
    }

    /// Persist every open doc now (shutdown path; bypasses the debounce).
    /// The store's WAL folded into its file ([`DocsStore::flush_for_sleep`]):
    /// before a Cloud sleep's snapshot, and at shutdown.
    pub fn checkpoint_store(&self) -> bool {
        self.inner.store.flush_for_sleep()
    }

    /// The store this host writes (its path, and what its open recovered).
    pub fn store(&self) -> &Arc<DocsStore> {
        &self.inner.store
    }

    /// Before a restart into another version: no more snapshot deltas, every
    /// open chat saved whole (deltas folded in), and the WAL in the file. An
    /// older version ignores the deltas table, so whatever this leaves there
    /// it would never see; after this there is nothing.
    pub fn prepare_for_version_change(&self) {
        self.inner.store.stop_snapshot_deltas();
        self.flush_all();
        self.checkpoint_store();
    }

    pub fn flush_all(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            self.save_snapshot_compacted(&handle);
        }
    }

    /// Close all account-scoped room memberships before graceful engine
    /// draining. Auth-aware join supervisors will not install a late client.
    pub fn disconnect_edge(&self) {
        self.inner.edge_disconnected.store(true, Ordering::Release);
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            lock(&handle.chat2).take();
            // Retain the durable subscription through agent shutdown cleanup.
        }
    }
}

/// When a chat2 room's row log has grown enough to replace it with a full
/// checkpoint (docs/chat2-sync.md C3). Small chats keep the original bound:
/// 512 KB or 200 rows. A big chat's checkpoint is its whole snapshot (47 MB
/// for the largest live one), and posting it every 200 rows uploaded about
/// 250× the rows it pruned. So the bound grows with the snapshot, to a
/// sixteenth of it in bytes and one row per 64 KB, capped at the room's
/// alert line (2 MB of rows) and 2,000 rows. A cold reader then replays at
/// most that many rows on top of the checkpoint it downloads anyway.
fn threshold_checkpoint_due(row_bytes: u64, row_count: u64, snapshot_bytes: u64) -> bool {
    const BASE_ROW_BYTES: u64 = 512 * 1024;
    const BASE_ROWS: u64 = 200;
    const MAX_ROW_BYTES: u64 = 2 * 1024 * 1024;
    const MAX_ROWS: u64 = 2_000;
    let byte_bound = (snapshot_bytes / 16).clamp(BASE_ROW_BYTES, MAX_ROW_BYTES);
    let row_bound = (snapshot_bytes / (64 * 1024)).clamp(BASE_ROWS, MAX_ROWS);
    row_bytes > byte_bound || row_count > row_bound
}

#[cfg(test)]
mod threshold_checkpoint_tests {
    use super::threshold_checkpoint_due as due;
    const MB: u64 = 1024 * 1024;

    #[test]
    fn small_chats_keep_the_original_bound() {
        for snapshot in [0, 100 * 1024, 4 * MB, 8 * MB] {
            assert!(!due(512 * 1024, 200, snapshot));
            assert!(due(512 * 1024 + 1, 0, snapshot));
            assert!(due(0, 201, snapshot));
        }
    }

    #[test]
    fn a_big_chat_waits_for_rows_worth_its_upload() {
        let whale = 47 * MB;
        // The live 47 MB chat checkpointed at 201 rows (~100 KB of rows).
        assert!(!due(100 * 1024, 201, whale));
        assert!(!due(2 * MB, 752, whale));
        assert!(due(0, 753, whale));
        assert!(due(2 * MB + 1, 0, whale));
    }

    #[test]
    fn bounds_never_pass_the_rooms_alert_line() {
        assert!(due(2 * MB + 1, 0, 4096 * MB));
        assert!(due(0, 2_001, 4096 * MB));
        assert!(!due(2 * MB, 2_000, 4096 * MB));
    }
}

/// The resumed-turn prompt for answers to a question whose run died: each
/// answer paired with its question text so the reattached conversation reads
/// naturally. Pure.
pub fn respond_input_prompt(
    questions: &[UserInputQuestion],
    answers: &[UserInputAnswer],
) -> String {
    let mut lines = vec!["Answering your earlier question:".to_string()];
    for answer in answers {
        let picked = answer.labels.join(", ");
        let question = questions
            .iter()
            .find(|q| q.id == answer.question_id)
            .map(|q| q.question.trim())
            .filter(|q| !q.is_empty());
        match question {
            Some(question) => lines.push(format!("{question} — {picked}")),
            None => lines.push(picked),
        }
    }
    lines.join("\n")
}

/// Percent-encode one URL path segment of a sidecar part id. PART_RE's
/// alphabet includes `#` and `:` — legal in R2 keys and doc refs, but a raw
/// `#` in a URL is a fragment delimiter (the request would silently hit the
/// truncated key, colliding parts). The Worker decodes before validating.
fn encode_part_segment(part_id: &str) -> String {
    let mut out = String::with_capacity(part_id.len());
    for byte in part_id.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod transfer_progress_tests {
    use super::{DocHost, DocHostConfig, TransferProgressGuard};
    use std::sync::Arc;

    fn host() -> (tempfile::TempDir, DocHost) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(zeron_sync::DocsStore::open(dir.path()).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: zeron_proto::HarnessId::Mock,
                edge: None,
            },
        );
        (dir, host)
    }

    /// A commit in a long, watched chat (a reply streaming in a whale)
    /// publishes for the entry it changed, not by reading every entry
    /// again: V3 Release (7,900 entries, 49 MB) paid ~200 ms a commit, more
    /// than the 120 ms tick, and sends waited behind it.
    #[tokio::test]
    async fn a_commit_in_a_watched_whale_costs_what_it_changed() {
        let (_dir, host) = host();
        let source = zeron_doc::SessionDoc::init("watched-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&zeron_doc::SessionMessageEntry {
                    answers: None,
                    speaker_bot_id: None,
                    reply_to: None,
                    id: format!("row-{i}"),
                    role: zeron_doc::MessageRole::User,
                    parts: vec![zeron_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("watched-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("watched-whale").unwrap();
        let start = std::time::Instant::now();
        let rx = handle.watch_messages();
        let attach = start.elapsed();
        assert_eq!(rx.borrow().entries.len(), 3000);

        let mut writer =
            zeron_doc::SegmentWriter::begin(handle.doc(), "reply", "dev-test", 1).unwrap();
        let mut commits = std::time::Duration::ZERO;
        for n in 1..=5 {
            let words = "streamed ".repeat(n);
            writer
                .sync(&[zeron_doc::MessagePart::Text {
                    id: "t".into(),
                    text: words.clone(),
                }])
                .unwrap();
            let start = std::time::Instant::now();
            handle.publish_messages_if_watched();
            commits += start.elapsed();
            let published = rx.borrow().entries.clone();
            assert_eq!(published.len(), 3001);
            assert_eq!(
                published.last().unwrap().parts,
                vec![zeron_doc::MessagePart::Text {
                    id: "t".into(),
                    text: words
                }],
            );
        }
        let commit = commits / 5;
        eprintln!("watched whale: attach {attach:?}, a commit {commit:?}");
        assert!(
            commit * 5 < attach,
            "a commit ({commit:?}) should cost far less than reading the whole chat ({attach:?})"
        );
        let published: Vec<_> = rx.borrow().entries.iter().map(|e| (**e).clone()).collect();
        assert_eq!(handle.doc().read_entries_whole().unwrap(), published);
    }

    /// The open chat's waiting-messages watch runs on every change to it:
    /// with nothing waiting it reads no transcript (beta.5 read and copied
    /// every entry per commit, on a runtime worker).
    #[tokio::test]
    async fn waiting_messages_in_a_whale_cost_what_waits() {
        let (_dir, host) = host();
        let source = zeron_doc::SessionDoc::init("waiting-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&zeron_doc::SessionMessageEntry {
                    answers: None,
                    speaker_bot_id: None,
                    reply_to: None,
                    id: format!("row-{i}"),
                    role: zeron_doc::MessageRole::User,
                    parts: vec![zeron_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("waiting-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("waiting-whale").unwrap();
        let start = std::time::Instant::now();
        let whole = handle.doc().read_entries_whole().unwrap();
        let read = start.elapsed();
        assert_eq!(whole.len(), 3000);
        assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        let start = std::time::Instant::now();
        for _ in 0..5 {
            assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        }
        let each = start.elapsed() / 5;
        eprintln!("waiting whale: whole read {read:?}, waiting_messages {each:?}");
        assert!(
            each * 5 < read,
            "waiting_messages ({each:?}) should cost far less than a whole read ({read:?})"
        );
    }

    #[tokio::test]
    async fn whale_snapshot_opens_and_reopens_without_network() {
        let (_dir, host) = host();
        let source = zeron_doc::SessionDoc::init("persisted-whale").unwrap();
        for i in 0..2000 {
            source
                .push_message(&zeron_doc::SessionMessageEntry {
                    answers: None,
                    speaker_bot_id: None,
                    reply_to: None,
                    id: format!("row-{i}"),
                    role: zeron_doc::MessageRole::User,
                    parts: vec![zeron_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("persisted-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let start = std::time::Instant::now();
        let handle = host.open("persisted-whale").unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 2000);
        eprintln!("offline whale cold open: {:?}", start.elapsed());
        drop(rx);
        // An unwatched commit clears the mirror; attach still serves local data.
        handle.publish_messages_if_watched();
        let start = std::time::Instant::now();
        assert_eq!(handle.watch_messages().borrow().entries.len(), 2000);
        eprintln!("offline whale rebuilt mirror: {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn transcript_attach_and_unwatched_clear_share_a_critical_section() {
        let (_dir, host) = host();
        let handle = host.open("cached").unwrap();
        handle
            .write_user_message("row", "locally persisted transcript", 0)
            .unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 1);
        drop(rx);

        // Freeze attach's critical section. An unwatched publisher must not
        // pass its receiver check and clear the mirror while attach owns it.
        let guard = super::lock(&handle.transcript_import);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_handle = handle.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            worker_handle.publish_messages_if_watched();
            done_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        let result = done_rx.recv_timeout(std::time::Duration::from_millis(100));
        // Simulate the subscription attaching before the worker can inspect it.
        let rx = handle.messages_tx.subscribe();
        drop(guard);
        worker.join().unwrap();
        assert!(
            matches!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
            "unwatched clear escaped attach's critical section"
        );
        assert_eq!(rx.borrow().entries.len(), 1, "no empty reset after attach");
        drop(rx);
        handle.publish_messages_if_watched();
        assert!(handle.messages_tx.borrow().entries.is_empty());
        assert_eq!(
            handle.watch_messages().borrow().entries.len(),
            1,
            "offline reopen rebuilds from local content"
        );
    }

    #[test]
    fn set_upserts_by_upload_id_and_clear_retires_only_its_entry() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        assert!(rx.borrow().is_empty());

        host.transfer_progress_set("u1", "a.png", 0, 1_000);
        host.transfer_progress_set("u2", "b.png", 0, 400);
        host.transfer_progress_set("u1", "a.png", 300, 1_000);
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 2, "upsert must not duplicate u1");
        let u1 = snapshot.iter().find(|t| t.upload_id == "u1").unwrap();
        assert_eq!((u1.done, u1.total), (300, 1_000));

        host.transfer_progress_clear("u1");
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 1, "u2 must survive u1's retirement");
        assert_eq!(snapshot[0].upload_id, "u2");
    }

    #[test]
    fn guard_retires_the_entry_on_every_exit_path() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        host.transfer_progress_set("u1", "a.png", 0, 9);
        {
            let _guard = TransferProgressGuard {
                host: &host,
                upload_id: "u1",
            };
            assert_eq!(rx.borrow().len(), 1);
            // An early return / error propagation drops the guard here.
        }
        assert!(
            rx.borrow().is_empty(),
            "a failed attempt must not leave a phantom ring behind"
        );
    }

    #[test]
    fn late_subscriber_sees_current_set_first() {
        let (_dir, host) = host();
        host.transfer_progress_set("u1", "a.png", 750, 1_000);
        // watch_stream's contract: current value first, then changes — a UI
        // attaching mid-transfer must render the ring immediately.
        let rx = host.watch_transfers();
        assert_eq!(rx.borrow().len(), 1);
        assert_eq!(rx.borrow()[0].done, 750);
    }
}

#[cfg(test)]
mod source_context_tests {
    use super::{DocHost, DocHostConfig};
    use std::process::Command;
    use std::sync::Arc;

    fn git(repo: &std::path::Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    #[tokio::test]
    async fn capture_source_context_reads_the_dispatch_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "feature/captured"]);
        git(&repo, &["config", "user.name", "Crosspond Test"]);
        git(&repo, &["config", "user.email", "zeron@example.com"]);
        std::fs::write(repo.join("README.md"), "capture\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "capture"]);

        let store =
            Arc::new(zeron_sync::DocsStore::open(dir.path().join("docs")).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "device-a".into(),
                default_harness: zeron_proto::HarnessId::Mock,
                edge: None,
            },
        );
        host.set_repos(crate::repos::Repos::new(
            &dir.path().join("data"),
            "device-a",
        ));

        let context = host
            .capture_source_context(repo.to_str().unwrap())
            .await
            .expect("source context");
        assert_eq!(context.branch, "feature/captured");
        assert_eq!(context.cwd, repo.to_string_lossy());
        assert_eq!(
            context.repo_root,
            repo.canonicalize().unwrap().to_string_lossy()
        );
        assert!(context.head_sha.is_some());
        assert!(!context.checkout_id.is_empty());
    }
}

#[cfg(test)]
mod degrade_grace_tests {
    use super::{DEGRADE_GRACE, DegradeGrace, GraceKey};
    use std::time::{Duration, Instant};

    #[test]
    fn blips_shorter_than_the_grace_never_report() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        // A 300ms room join: degraded at t0, healthy again shortly after.
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0));
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0 + Duration::from_millis(300)));
        assert!(!g.degraded(GraceKey::Chat("c1"), false, t0 + Duration::from_millis(600)));
        // The recovery cleared the timer — a fresh blip starts from zero.
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0 + Duration::from_secs(10)));
    }

    #[test]
    fn persistent_degradation_reports_after_the_grace_and_clears_instantly() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        assert!(!g.degraded(GraceKey::Registry, true, t0));
        assert!(!g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE / 2));
        assert!(g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE));
        assert!(g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE * 3));
        // Hide-fast: one healthy sample reports Connected immediately.
        assert!(!g.degraded(GraceKey::Registry, false, t0 + DEGRADE_GRACE * 4));
    }

    #[test]
    fn sources_are_independent_and_closed_chats_are_dropped() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        assert!(!g.degraded(GraceKey::Chat("gone"), true, t0));
        assert!(!g.degraded(GraceKey::OsPath, true, t0));
        // The chat's doc closes; its timer must not leak.
        g.retain_chats(|id| id != "gone");
        assert!(g.chats.is_empty());
        // OsPath kept its own timer through the retain.
        assert!(g.degraded(GraceKey::OsPath, true, t0 + DEGRADE_GRACE));
    }

    #[tokio::test]
    async fn dormant_chat_clears_old_degradation_before_reconnection() {
        use super::{DocHost, DocHostConfig, EdgeConfig, lock};
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        use zeron_proto::{ChatSyncState, HarnessId};

        let dir = tempfile::tempdir().unwrap();
        let host = DocHost::new(
            Arc::new(zeron_sync::DocsStore::open(dir.path()).unwrap()),
            DocHostConfig {
                device_id: "local".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("dormant").unwrap();
        lock(&host.inner.connectivity_grace)
            .chats
            .insert("dormant".into(), Instant::now() - DEGRADE_GRACE * 2);

        let dormant = host.compute_connectivity();
        assert_eq!(dormant.chats[0].sync_state, ChatSyncState::Local);
        assert!(dormant.chats[0].connected);
        assert!(!dormant.chats[0].delivery_live);
        assert!(
            !lock(&host.inner.connectivity_grace)
                .chats
                .contains_key("dormant")
        );

        // Focus requests a connection. Its first down sample gets a new grace
        // period even though the doc was dormant longer than DEGRADE_GRACE.
        handle.sync_requested.store(true, Ordering::Release);
        let waking = host.compute_connectivity();
        assert_eq!(waking.chats[0].sync_state, ChatSyncState::Waiting);
        assert!(waking.chats[0].connected);
        assert!(!waking.chats[0].delivery_live);

        lock(&host.inner.connectivity_grace)
            .chats
            .insert("dormant".into(), Instant::now() - DEGRADE_GRACE);
        assert!(!host.compute_connectivity().chats[0].connected);

        // An active chat with the same sustained outage also reports down.
        handle.sync_started.store(true, Ordering::Release);
        handle.sync_requested.store(false, Ordering::Release);
        let active = host.compute_connectivity();
        assert_eq!(active.chats[0].sync_state, ChatSyncState::Connecting);
        assert!(!active.chats[0].connected);
        assert!(!active.chats[0].delivery_live);
        host.shutdown_workers().await;
    }
}

#[cfg(test)]
mod part_segment_tests {
    use super::encode_part_segment;

    #[test]
    fn hash_and_colon_are_escaped_unreserved_pass_through() {
        assert_eq!(encode_part_segment("m1#c1"), "m1%23c1");
        assert_eq!(encode_part_segment("tool:call_9"), "tool%3Acall_9");
        assert_eq!(encode_part_segment("plain-id_0.diff~"), "plain-id_0.diff~");
    }
}

#[cfg(test)]
mod queued_message_prompt_tests {
    use super::{ATTACHMENT_ONLY_PROMPT, ATTACHMENT_PROMPT_HEADER, queued_message_prompt};

    #[test]
    fn dispatch_adds_the_attachment_transport_to_visible_queue_text() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("inspect this", &paths),
            format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }

    #[test]
    fn legacy_expanded_rows_are_not_expanded_twice() {
        let paths = vec!["/tmp/image.png".to_string()];
        let legacy = format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png");
        assert_eq!(queued_message_prompt(&legacy, &paths), legacy);
    }

    #[test]
    fn attachment_only_rows_get_a_non_empty_prompt_body() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("", &paths),
            format!("{ATTACHMENT_ONLY_PROMPT}\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }
}

/// Per-chat background task: reacts to doc changes (local commits and remote imports)
/// by re-publishing the transcript watch, draining commands, and debouncing snapshots.
/// Why a Cloud chat's reply stopped when its machine lost its place.
const ROLLED_BACK_NOTE: &str =
    "The Cloud machine stopped during this turn and lost its place. Send a message to continue.";

/// Holds only a weak handle so a dropped host tears the task down.
async fn chat_task(host: DocHost, weak: Weak<ChatDocHandle>, mut changed_rx: watch::Receiver<u64>) {
    // Prompt delivery may wait for mailbox capacity. Keep a separate watcher
    // for interrupt/question controls so that wait cannot block recovery.
    let control_host = host.clone();
    let control_weak = weak.clone();
    let mut control_changes = changed_rx.clone();
    host.spawn_worker(async move {
        loop {
            let Some(handle) = control_weak.upgrade() else {
                break;
            };
            control_host.drain_command_kind(&handle, true).await;
            drop(handle);
            if control_changes.changed().await.is_err() {
                break;
            }
        }
    });
    if crate::runner::session().is_some() {
        let settling = host.clone();
        let settling_weak = weak.clone();
        host.spawn_worker(async move { settling.settle_rolled_back_turn(settling_weak).await });
    }
    // Initial pass: the snapshot may already carry pending commands. The
    // mirror stays lazy — it materializes on the first watch attach.
    {
        let Some(handle) = weak.upgrade() else { return };
        host.drain_commands(&handle).await;
        host.drain_queue(&handle).await;
    }
    let mut save_deadline: Option<tokio::time::Instant> = None;
    loop {
        let sleep_until = save_deadline.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            changed = changed_rx.changed() => {
                if changed.is_err() {
                    break; // doc handle (and its change sender) is gone
                }
                let Some(handle) = weak.upgrade() else { break };
                let publishing = handle.clone();
                // The watch's publish runs beside the drains, not before them:
                // a send's command (or a queued row) is taken at once, never
                // behind a long chat's publish. The next pass waits for it.
                let published = tokio::task::spawn_blocking(move || {
                    publishing.publish_messages_if_watched();
                    publishing.publish_queue();
                });
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
                let _ = published.await;
                if save_deadline.is_none() {
                    save_deadline = Some(
                        tokio::time::Instant::now()
                            + std::time::Duration::from_millis(SNAPSHOT_DEBOUNCE_MS),
                    );
                }
            }
            _ = tokio::time::sleep_until(sleep_until), if save_deadline.is_some() => {
                save_deadline = None;
                let Some(handle) = weak.upgrade() else { break };
                // chat2 has its own coalescing blocking-pool persister. The
                // legacy worker must not duplicate every scheduled export.
                if handle.persistence.is_none() { host.save_snapshot(&handle); }
                // chat2 host duties ride the same quiesce tick (C3):
                // threshold checkpoints + the tail sidecar publish.
                host.chat2_maintenance(&handle).await;
                // Post-quiesce eviction pass: sizes just refreshed.
                host.evict_over_budget();
            }
        }
    }
}

#[cfg(test)]
mod publication_eviction_tests {
    use super::*;

    /// A clean stop (flush_all: shutdown, Cloud sleep) and the step before a
    /// restart into another version leave no snapshot deltas: an older
    /// version ignores that table, so anything left there it would lose.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_clean_stop_leaves_zero_snapshot_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let ids = ["one", "two", "three"];
        let handles: Vec<_> = ids.iter().map(|id| host.open_local(id).unwrap()).collect();
        let edit = |round: usize| {
            for handle in &handles {
                let text = handle.doc.doc().get_text("body");
                text.insert(text.len_unicode(), &format!("round {round} "))
                    .unwrap();
                handle.doc.doc().commit();
                handle.persistence.as_ref().unwrap().flush_sync();
            }
        };
        let deltas = || {
            ids.iter()
                .map(|id| store.snapshot_delta_stats(id).unwrap().0)
                .sum::<u64>()
        };
        for round in 0..3 {
            edit(round);
        }
        assert!(deltas() > 0, "the fixture made no deltas");
        host.flush_all();
        assert_eq!(deltas(), 0, "a clean stop left deltas behind");
        for handle in &handles {
            let (bytes, _, _) = store
                .load_snapshot_with_cursor(&handle.chat_id)
                .unwrap()
                .unwrap();
            let loaded = loro::LoroDoc::new();
            loaded.import(&bytes).unwrap();
            assert_eq!(loaded.get_deep_value(), handle.doc.doc().get_deep_value());
        }
        edit(3);
        assert!(
            deltas() > 0,
            "deltas resume after a clean stop that didn't end the process"
        );
        host.prepare_for_version_change();
        assert_eq!(
            deltas(),
            0,
            "a restart into another version left deltas behind"
        );
        // Its last moments save whole: nothing new lands in the table.
        edit(4);
        edit(5);
        assert_eq!(deltas(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn wakeup_handoff_waits_for_snapshot_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open_local("receipt").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER no_snapshot BEFORE INSERT ON snapshots BEGIN SELECT RAISE(FAIL,'disk unavailable'); END;").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "received before crash")
            .unwrap();
        handle.doc.doc().commit();
        assert!(
            !host.wakeup_is_durable(&handle),
            "cannot retire receipt while snapshot is only in memory"
        );
        // Still not durable while every write fails, however often it asks.
        tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
        assert!(!host.wakeup_is_durable(&handle));
        db.execute_batch("DROP TRIGGER no_snapshot;").unwrap();
        // The persister retries on its own worker; the receipt follows it.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !host.wakeup_is_durable(&handle) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("receipt retires once the snapshot is on disk");
        host.shutdown_workers().await;
    }

    /// The 100 ms sync scheduler never exports a snapshot itself while a
    /// wake waits to be durable (30–170 ms on a big chat, during which no
    /// other chat's sync is served): the persister saves on its own worker.
    /// One thread here, so a save the check made itself shows up at once.
    #[tokio::test(flavor = "current_thread")]
    async fn a_wake_check_never_saves_on_the_schedulers_thread() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open_local("streaming").unwrap();
        let persistence = handle.persistence.clone().expect("chat2 persister");
        let text = handle.doc.doc().get_text("body");
        text.insert(0, "streamed after catch-up").unwrap();
        handle.doc.doc().commit();
        let before = persistence.saves();
        for _ in 0..3 {
            let _ = host.wakeup_is_durable(&handle);
            assert_eq!(
                persistence.saves(),
                before,
                "the check saved on the caller's thread"
            );
        }
        // Streaming goes on; the receipt still follows the persister's save.
        text.insert(text.len_unicode(), " more").unwrap();
        handle.doc.doc().commit();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !host.wakeup_is_durable(&handle) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a streaming chat's wake still retires");
        assert!(persistence.saves() - before <= 2);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_disk_writes_pin_edits_and_resume_admission_after_recovery() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("failed").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER injected_disk_failure BEFORE INSERT ON chat_outbox WHEN NEW.doc_id='failed' BEGIN SELECT RAISE(FAIL,'injected disk failure'); END;").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "must survive a failed write")
            .unwrap();
        handle.doc.doc().commit();
        let other = host.open("waiting-for-storage").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        assert_eq!(
            host.chat_sync_state("failed"),
            zeron_proto::ChatSyncState::StorageError
        );
        assert!(!other.sync_started.load(Ordering::Acquire));
        assert!(host.pinned(&handle));
        db.execute_batch("DROP TRIGGER injected_disk_failure;")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire)
                || !other.sync_started.load(Ordering::Acquire)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(lock(&handle.chat2_pending_local).is_empty());
        host.shutdown_workers().await;
        let reopened = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        assert_eq!(
            reopened
                .open_local("failed")
                .unwrap()
                .doc
                .doc()
                .get_text("body")
                .to_string(),
            "must survive a failed write"
        );
        reopened.shutdown_workers().await;
    }

    #[tokio::test]
    async fn caller_and_watch_protect_the_open_to_attach_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let host = DocHost::new(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let held = host.open_local("held").unwrap();
        for i in 0..30 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        let watch = held.watch_messages();
        drop(held);
        for i in 30..60 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        drop(watch);
        host.open_local("overflow").unwrap();
        assert!(!lock(&host.inner.handles).contains_key("held"));
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn opening_many_chats_bounds_active_clients() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        for i in 0..300 {
            host.open(&format!("chat-{i}")).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let running = lock(&host.inner.handles)
            .values()
            .filter(|h| h.sync_started.load(Ordering::Acquire))
            .count();
        assert!(
            running > 0 && running <= ACTIVE_SYNC_CAP,
            "active clients: {running}"
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn local_open_journals_without_starting_sync_and_reuses_the_document() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("local").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "offline update")
            .unwrap();
        handle.doc.doc().commit();
        assert!(!handle.sync_started.load(Ordering::Acquire));
        assert!(lock(&handle.chat2).is_none());
        assert!(!store.pending_chat_updates("local").unwrap().is_empty());
        assert!(lock(&handle.chat2_pending_local).is_empty());
        let same = host.open("local").unwrap();
        assert!(Arc::ptr_eq(&handle, &same));
        assert!(handle.sync_requested.load(Ordering::Acquire));
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn a_chat_without_an_id_is_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        assert!(host.open("").is_err());
        assert!(host.open_local("").is_err());
        let steer = SessionCommandPayload::Steer {
            prompt: "hi".into(),
            message_id: None,
        };
        assert!(
            host.queue_command_with_transfers("", steer, Vec::new())
                .is_err()
        );
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn salvage_inspection_does_not_open_healthy_or_unrecoverable_chats() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        for n in 0..300 {
            let id = format!("healthy-{n}");
            let doc = SessionDoc::init(&id).unwrap();
            let entry: SessionMessageEntry = serde_json::from_value(serde_json::json!({
                "id": "message", "role": "user", "parts": [], "createdAt": 1, "deviceId": "host"
            }))
            .unwrap();
            doc.push_message(&entry).unwrap();
            store
                .save_snapshot_with_cursor(&id, &doc.export_snapshot().unwrap(), 0, 2)
                .unwrap();
            host.salvage_chat_transcript(&id).await.unwrap();
        }
        host.salvage_chat_transcript("no-recovery-source")
            .await
            .unwrap();
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    /// Twelve chats open and read (as their drains read them), one watched:
    /// only the watched one keeps its transcript's entries, and the memory
    /// budget counts them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_watched_chat_keeps_its_read_cache() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "here".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handles: Vec<_> = (0..12)
            .map(|i| host.open(&format!("chat-{i}")).unwrap())
            .collect();
        for handle in &handles {
            for m in 0..100 {
                handle
                    .write_user_message(&format!("m{m}"), &"words ".repeat(40), m)
                    .unwrap();
            }
        }
        let watch = handles[0].watch_messages();
        for handle in &handles {
            assert_eq!(handle.doc().read_entries().unwrap().len(), 100);
            handle.write_user_message("later", "a change", 500).unwrap();
            handle.publish_messages_if_watched();
            assert_eq!(handle.doc().read_entries().unwrap().len(), 101);
        }
        assert_eq!(
            handles[0].doc().entries_cached(),
            101,
            "the watched chat keeps its entries"
        );
        let watched = handles[0].doc().cached_bytes();
        assert!(
            watched > 100 * 240,
            "its entries' bytes are counted: {watched}"
        );
        for handle in &handles[1..] {
            assert_eq!(
                handle.doc().entries_cached(),
                0,
                "an unwatched chat keeps no entries"
            );
        }
        let floor = handles[1].resident_estimate();
        assert!(
            handles[0].resident_estimate() >= floor + watched,
            "the budget counts the watched chat's cache"
        );
        // Let go of: on its next change it keeps nothing either.
        drop(watch);
        handles[0]
            .write_user_message("after", "a change", 600)
            .unwrap();
        handles[0].publish_messages_if_watched();
        assert_eq!(handles[0].doc().entries_cached(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    /// A chat leaving the engine's cache takes its doc with it, read cache
    /// and all: what `read_entries` keeps lives in the doc, not beside it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_evicted_chat_frees_its_doc_and_read_cache() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "here".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("big").unwrap();
        for i in 0..200 {
            handle
                .write_user_message(&format!("m{i}"), "words", i)
                .unwrap();
        }
        // Watched and read, as a chat looked at, then let go.
        let watch = handle.watch_messages();
        assert_eq!(handle.doc().read_entries().unwrap().len(), 200);
        assert_eq!(handle.doc().entries_cached(), 200);
        drop(watch);
        // A change while nobody watches lets the read cache go.
        handle
            .write_user_message("unwatched", "words", 999)
            .unwrap();
        handle.publish_messages_if_watched();
        assert_eq!(
            handle.doc().entries_cached(),
            0,
            "an unwatched chat keeps no second copy"
        );
        let doc = Arc::downgrade(&handle.doc_arc());
        drop(handle);
        for i in 0..WARM_DOC_CAP {
            host.open(&format!("other-{i}")).unwrap();
        }
        host.open("overflow").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                host.evict_over_budget();
                if !lock(&host.inner.handles).contains_key("big") && doc.upgrade().is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the evicted chat's doc (and its read cache) is freed");
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn lru_eviction_replays_unacknowledged_updates_after_reopen() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Codex,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open("evicted").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "unacknowledged cleanup")
            .unwrap();
        handle.doc.doc().commit();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while lock(&handle.chat2).is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(lock(&handle.chat2).as_ref().unwrap().stats().pending_pushes > 0);
        for i in 0..WARM_DOC_CAP {
            host.open(&format!("other-{i}")).unwrap();
        }

        host.stop_sync(&handle).await;
        assert!(
            !host.pinned(&handle),
            "durably queued ops need not retain the whole doc in memory"
        );
        drop(handle);
        host.open("overflow").unwrap();
        host.evict_over_budget();
        assert!(!lock(&host.inner.handles).contains_key("evicted"));
        let before = store.pending_chat_updates("evicted").unwrap();
        let reopened = host.open("evicted").unwrap();
        assert_eq!(
            reopened.doc.doc().get_text("body").to_string(),
            "unacknowledged cleanup"
        );
        assert_eq!(store.pending_chat_updates("evicted").unwrap(), before);
        drop(reopened);
        host.shutdown_workers().await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_synced_chat_uses_its_paired_host_edge_without_a_config_edge() {
        use crate::workspace_host::WorkspaceHostConfig;
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let book_path = dir.path().join("direct-hosts.json");
        let pairing = format!(
            "crosspond-sync://127.0.0.1:1?token=t&pin={}",
            "a".repeat(64)
        );
        let mut book = crate::direct_hosts_book::HostBook::open(book_path.clone());
        book.upsert(crate::direct_hosts_book::PairedHostRecord {
            id: "127.0.0.1:1".into(),
            name: "peer".into(),
            address: "127.0.0.1:1".into(),
            pairing,
            platform: None,
            device_id: Some("peer-b".into()),
            host_device_id: Some("peer-b".into()),
            added_at: 0,
            seen_at: None,
        })
        .unwrap();
        let workspace = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "here".into(),
                device_name: "Here".into(),
                platform: "macos".into(),
                org_id: "local".into(),
                user_id: "u".into(),
                edge: None,
                local_only: false,
                local_workspace: false,
            },
        )
        .unwrap();
        workspace
            .create_chat("remote-chat", None, Some("peer-b"), None, None)
            .unwrap();
        let links = crate::peer_links::PeerLinks::new(book_path, "here");
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "here".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        host.set_peer_links(links);
        host.set_workspace(workspace);
        let edge = host
            .edge_for_chat_id("remote-chat")
            .expect("a peer-hosted chat resolves the peer's edge");
        assert_eq!(edge.url, "https://127.0.0.1:1");
        assert_eq!(edge.bearer().await.unwrap(), "t");
        // A local chat stays edge-less: caught-up is immediate.
        assert!(host.chat_caught_up("local-chat"));
        host.shutdown_workers().await;
    }
}

#[cfg(test)]
#[path = "doc_host_sync_tests.rs"]
mod sync_lifecycle_tests;

#[path = "doc_host_delivery.rs"]
mod remote_delivery;

#[path = "doc_host_attachments.rs"]
mod attachment_store;
