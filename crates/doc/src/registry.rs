//! Workspace registry — the client side of the row-table sidebar sync that
//! replaces the Loro workspace doc (docs/registry-sync.md).
//!
//! [`RegistryDoc`] is a local replica of the per-user registry room:
//! - `authoritative` rows — the server's truth, replaced wholesale by `state`/
//!   `rows` frames (the server merges; clients never re-merge server rows);
//! - `pending` op batches — local writes not yet acked, replayed over the
//!   authoritative rows for every read (optimistic overlay), re-pushed on
//!   reconnect (idempotent by strict-`>` clock compare). Repeated writes to
//!   one row in the unsent tail coalesce ([`coalesce_ops`]) wherever the
//!   room's outcome — rows AND push notifications — stays identical, so an
//!   offline queue grows with rows touched and status transitions, not with
//!   writes made (see `RegistryDoc::coalesce_unsent`);
//! - an HLC clock stamping every local write.
//!
//! A local-only replica ([`RegistryDoc::set_local_only`]) has no server to
//! ack anything: its writes fold straight into `authoritative` and `pending`
//! stays empty.
//!
//! The merge function [`apply_op`] mirrors `edge/src/registry-core.ts` 1:1 —
//! the shared test vectors live in both files; change them together. The
//! typed API mirrors the old `WorkspaceDoc` surface so `WorkspaceHost` is a
//! drop-in swap.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use zeron_proto::authority::fields_authority;
use zeron_proto::{
    Bot, BotBinding, BotProject, Chat, ChatConfig, Device, MAX_SIDEBAR_PINS, Session,
    SidebarPreferences, Space,
};

use crate::schema::DocError;
use crate::workspace::{DeletedSpace, WorkspaceState};

/// Row kinds — synced sidebar entities plus user preferences.
pub const KIND_DEVICES: &str = "devices";
pub const KIND_SPACES: &str = "spaces";
pub const KIND_CHATS: &str = "chats";
pub const KIND_SESSIONS: &str = "sessions";
pub const KIND_PREFERENCES: &str = "preferences";
/// Persistent bots ([`zeron_proto::Bot`]): identity rows whose content (the
/// home directory's markdown) stays plain files on the owning device.
pub const KIND_BOTS: &str = "bots";
/// Subbots ([`zeron_proto::Subbot`], ADR 0046): identities that act in threads
/// and never talk to the person. Same shape as a bot — the row syncs, the home
/// directory's markdown stays plain files on the owning device — and the
/// implicit `worker` subbot is never a row of its own unless it is configured.
pub const KIND_SUBBOTS: &str = "subbots";
/// Presets ([`zeron_proto::Preset`], issue #640): synced recipes for how a bot
/// is configured. Account-level rows with no single-device authority, like
/// role bindings.
pub const KIND_PRESETS: &str = "presets";
/// Remote spawn receipts (ADR 0084 §3): the target engine authors one per
/// spawn id, and the parent adopts the thread from the replicated row.
pub const KIND_SPAWN_RECEIPTS: &str = "spawnReceipts";
/// One-shot migration completion markers (issue #641): synced rows recording
/// that a workspace-wide snapshot migration has run, so clearing rows later or
/// reopening a workspace never re-applies it over deliberate edits.
pub const KIND_MIGRATIONS: &str = "migrations";

/// Readiness only; membership and order live on individual pins.
pub const SIDEBAR_PINS_STATE_ID: &str = "sidebarPins";
/// The bots' shared manual sidebar order (issue #798), one preference row.
pub const SIDEBAR_BOT_ORDER_ID: &str = "sidebarBotOrder";
pub const KIND_SIDEBAR_PINS: &str = "sidebarPins";
/// A repository's name and icon, shared by its copies; see `repository_looks`.
pub const KIND_REPOSITORY_LOOKS: &str = "repositoryLooks";
mod cloud_agents;
pub use cloud_agents::{CloudAgentChoice, CloudAgentChoices, KIND_CLOUD_AGENTS};
pub use role_bindings::{
    KIND_ROLE_BINDINGS, ROLE_BINDINGS_TO_BOTS_MIGRATION, ROLE_MODEL_OVERRIDES_CLEARED_MIGRATION,
    role_binding_id,
};
mod repository_looks;
mod role_bindings;
mod row_cache;
mod sidebar_pins;
mod sidebar_sections;

/// Snapshot row id in the local `DocsStore` for the persisted registry state.
pub const REGISTRY_DOC_ID: &str = "registry1";

// ── HLC ─────────────────────────────────────────────────────────────────────

/// Encode an HLC string: `{ms:013}-{counter:06}-{device}`. Fixed-width zero
/// padding makes lexicographic order = (ms, counter, device) order, and the
/// device suffix makes the order total (two writers can never tie).
pub fn encode_hlc(ms: i64, counter: u32, device: &str) -> String {
    format!("{ms:013}-{counter:06}-{device}")
}

/// `a` strictly newer than `b` (`None` = never written, loses to any).
fn hlc_newer(a: &str, b: Option<&str>) -> bool {
    match b {
        None => true,
        Some(b) => a > b,
    }
}

/// Monotonic HLC source: never emits the same or an earlier clock twice, even
/// across a wall-clock regression or restart (state persists with the doc).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HlcClock {
    last_ms: i64,
    counter: u32,
}

impl HlcClock {
    fn next(&mut self, now_ms: i64, device: &str) -> String {
        if now_ms > self.last_ms {
            self.last_ms = now_ms;
            self.counter = 0;
        } else {
            self.counter += 1;
            if self.counter > 999_999 {
                self.last_ms += 1;
                self.counter = 0;
            }
        }
        encode_hlc(self.last_ms, self.counter, device)
    }
}

// ── rows and ops (wire-compatible with edge/src/registry-core.ts) ───────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryRow {
    pub kind: String,
    pub id: String,
    /// Server seq of the batch that last touched this row (0 locally).
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub deleted: bool,
    /// Tombstone clock — an upsert newer than this revives the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub del_hlc: Option<String>,
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
    /// Per-field last-write clocks.
    #[serde(default)]
    pub clocks: BTreeMap<String, String>,
}

impl RegistryRow {
    fn tombstone(kind: &str, id: &str, hlc: String) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
            seq: 0,
            deleted: true,
            del_hlc: Some(hlc),
            fields: BTreeMap::new(),
            clocks: BTreeMap::new(),
        }
    }

    /// The newest clock anywhere on the row (delete-vs-live comparison base).
    fn max_clock(&self) -> Option<&str> {
        let mut max = self.del_hlc.as_deref();
        for clock in self.clocks.values() {
            if max.is_none_or(|m| clock.as_str() > m) {
                max = Some(clock);
            }
        }
        max
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpKind {
    /// Creates, and revives tombstones when newer.
    Upsert,
    /// Never creates or revives ("never invent rows").
    Update,
    /// Tombstones when causally newer than the row.
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowOp {
    pub kind: String,
    pub id: String,
    pub op: OpKind,
    /// Field writes; `Value::Null` deletes the field (still a clocked write).
    /// Absent for deletes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<BTreeMap<String, Value>>,
    /// Clock for every write in `set` without an entry in `clocks`.
    pub hlc: String,
    /// Per-field clock overrides — re-seed pushes carry a row's ORIGINAL
    /// clocks so recovery never coarsens causality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clocks: Option<BTreeMap<String, String>>,
}

impl RowOp {
    fn clock_for<'a>(&'a self, field: &str) -> &'a str {
        self.clocks
            .as_ref()
            .and_then(|c| c.get(field))
            .map_or(self.hlc.as_str(), String::as_str)
    }
}

/// A write addressed to a row this replica does not own: kept for the host
/// to forward to its authority, never applied here (ADR 0084 §2).
#[derive(Debug, Clone, PartialEq)]
pub struct RefusedRowWrite {
    /// The device that owns the row (empty only for a write to a replica with
    /// no attributable row, which is refused rather than forwarded).
    pub authority: String,
    pub op: RowOp,
}

/// Apply one op to a row — the 1:1 mirror of `applyOp` in
/// `edge/src/registry-core.ts`. Returns the new row (`None` only for an
/// `update` on a missing row) and whether anything changed.
pub fn apply_op(row: Option<&RegistryRow>, op: &RowOp) -> (Option<RegistryRow>, bool) {
    if op.op == OpKind::Delete {
        return match row {
            // Tombstone-on-missing guards against a late create racing the delete.
            None => (
                Some(RegistryRow::tombstone(&op.kind, &op.id, op.hlc.clone())),
                true,
            ),
            Some(row) => {
                let beats = if row.deleted {
                    hlc_newer(&op.hlc, row.del_hlc.as_deref())
                } else {
                    hlc_newer(&op.hlc, row.max_clock())
                };
                if beats {
                    let mut gone = row.clone();
                    gone.deleted = true;
                    gone.del_hlc = Some(op.hlc.clone());
                    gone.fields.clear();
                    gone.clocks.clear();
                    (Some(gone), true)
                } else {
                    (Some(row.clone()), false)
                }
            }
        };
    }

    let mut base = match row {
        None => {
            if op.op == OpKind::Update {
                return (None, false);
            }
            RegistryRow {
                kind: op.kind.clone(),
                id: op.id.clone(),
                seq: 0,
                deleted: false,
                del_hlc: None,
                fields: BTreeMap::new(),
                clocks: BTreeMap::new(),
            }
        }
        Some(row) if row.deleted => {
            if op.op == OpKind::Update || !hlc_newer(&op.hlc, row.del_hlc.as_deref()) {
                return (Some(row.clone()), false);
            }
            // Revival: the tombstone loses wholesale; the upsert's fields are
            // the row.
            RegistryRow {
                kind: row.kind.clone(),
                id: row.id.clone(),
                seq: row.seq,
                deleted: false,
                del_hlc: row.del_hlc.clone(),
                fields: BTreeMap::new(),
                clocks: BTreeMap::new(),
            }
        }
        Some(row) => row.clone(),
    };

    let mut changed = row.is_none() || (row.is_some_and(|r| r.deleted) && !base.deleted);
    if let Some(set) = &op.set {
        for (key, value) in set {
            let clock = op.clock_for(key);
            if !hlc_newer(clock, base.clocks.get(key).map(String::as_str)) {
                continue;
            }
            if value.is_null() {
                base.fields.remove(key);
            } else {
                base.fields.insert(key.clone(), value.clone());
            }
            base.clocks.insert(key.clone(), clock.to_string());
            changed = true;
        }
    }
    if changed {
        base.deleted = false;
        (Some(base), true)
    } else {
        (Some(base), false)
    }
}

/// A row as a re-seed op (server-behind-client recovery): one upsert carrying
/// the row's ORIGINAL per-field clocks, or a delete for tombstones.
pub fn row_to_seed_op(row: &RegistryRow) -> RowOp {
    if row.deleted {
        return RowOp {
            kind: row.kind.clone(),
            id: row.id.clone(),
            op: OpKind::Delete,
            set: None,
            hlc: row
                .del_hlc
                .clone()
                .unwrap_or_else(|| encode_hlc(0, 0, "seed")),
            clocks: None,
        };
    }
    RowOp {
        kind: row.kind.clone(),
        id: row.id.clone(),
        op: OpKind::Upsert,
        set: Some(
            row.fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        hlc: row
            .max_clock()
            .map(str::to_string)
            .unwrap_or_else(|| encode_hlc(0, 0, "seed")),
        clocks: Some(row.clocks.clone()),
    }
}

/// One op with EXACTLY the effect of applying `a` then `b` (same row) to any
/// row state — live, tombstoned, or missing — or `None` when no single op
/// can express the pair. Per-field writes always merge (newest clock wins, a
/// tie keeps `a`, as in [`apply_op`]); what can break exactness is
/// existence: an update never creates/revives, and an upsert revives a
/// tombstone on its own `hlc` with ALL its fields. So:
/// - `b` update: `a` alone decides existence → `a`'s kind and revival clock;
/// - `b` upsert: exact when `a` (an upsert) can never revive where `b` would
///   not (`b.hlc <= a.hlc`), or when `b` overwrites every field `a` wrote
///   with a newer clock — whatever `a` revived or created, `b` replaces;
/// - deletes compare against the row's clocks at apply time and never fold.
///
/// The steady-state writers (full-row session/chat/device upserts, field
/// updates) all hit the exact cases. A merge whose result the room would
/// reject as oversized ([`MAX_OP_BYTES`]) is refused too: the inputs stay
/// separate and each still fits.
pub fn coalesce_ops(a: &RowOp, b: &RowOp) -> Option<RowOp> {
    if a.kind != b.kind || a.id != b.id {
        return None;
    }
    let (op, hlc) = match (a.op, b.op) {
        (OpKind::Delete, _) | (_, OpKind::Delete) => return None,
        (_, OpKind::Update) => (a.op, a.hlc.clone()),
        (OpKind::Upsert, OpKind::Upsert) if b.hlc <= a.hlc || shadows(b, a) => {
            (OpKind::Upsert, a.hlc.clone().max(b.hlc.clone()))
        }
        (OpKind::Update, OpKind::Upsert) if shadows(b, a) => (OpKind::Upsert, b.hlc.clone()),
        _ => return None,
    };
    let mut writes: BTreeMap<String, (Value, String)> = BTreeMap::new();
    for (key, value) in a.set.iter().flatten() {
        writes.insert(key.clone(), (value.clone(), a.clock_for(key).to_string()));
    }
    for (key, value) in b.set.iter().flatten() {
        let clock = b.clock_for(key);
        if writes
            .get(key)
            .is_none_or(|(_, prev)| hlc_newer(clock, Some(prev)))
        {
            writes.insert(key.clone(), (value.clone(), clock.to_string()));
        }
    }
    // Every write keeps its ORIGINAL clock; only those differing from the
    // op's `hlc` need an explicit override.
    let mut set = BTreeMap::new();
    let mut clocks = BTreeMap::new();
    for (key, (value, clock)) in writes {
        if clock != hlc {
            clocks.insert(key.clone(), clock);
        }
        set.insert(key, value);
    }
    let merged = RowOp {
        kind: a.kind.clone(),
        id: a.id.clone(),
        op,
        set: Some(set),
        hlc,
        clocks: (!clocks.is_empty()).then_some(clocks),
    };
    fits_op_budget(&merged).then_some(merged)
}

/// Per-op serialized budget — the 1:1 mirror of `MAX_OP_BYTES` in
/// `edge/src/registry-core.ts`; `validateOp` rejects (and with it the whole
/// batch) any op whose `JSON.stringify` is longer.
pub const MAX_OP_BYTES: usize = 16 * 1024;

/// Whether `op` passes the room's size check. serde_json's UTF-8 byte count
/// is never below `JSON.stringify`'s UTF-16 length for the same value, so
/// this errs toward "too large".
fn fits_op_budget(op: &RowOp) -> bool {
    serde_json::to_vec(op).is_ok_and(|bytes| bytes.len() <= MAX_OP_BYTES)
}

/// The `sessions` fields the room's push notifications switch on
/// (`notificationFor` in `edge/src/push-notify.ts`): the status indicator
/// and the completed-turn marker. `updatedAt` only gates staleness, so the
/// 10 s keepalive touch differs from its predecessor only there.
fn session_signal(op: &RowOp) -> (Option<&Value>, Option<&Value>) {
    let field = |name: &str| op.set.as_ref().and_then(|s| s.get(name));
    (field("status"), field("lastCompletedTurn"))
}

/// A `chats` op that can change what a session notification sees
/// (`chatForNotification`: existence/deletion, side-chat origin, archived,
/// title). Freshness writes (`lastMessage*`, `lastSeenAt`, …) cannot.
fn chat_gates_notifications(op: &RowOp) -> bool {
    op.op != OpKind::Update
        || op.set.as_ref().is_some_and(|s| {
            ["title", "archived", "parentChatId"]
                .iter()
                .any(|k| s.contains_key(*k))
        })
}

/// `b` writes every field `a` writes, each with a strictly newer clock.
fn shadows(b: &RowOp, a: &RowOp) -> bool {
    let b_set = b.set.as_ref();
    a.set.iter().flatten().all(|(key, _)| {
        b_set.is_some_and(|s| s.contains_key(key))
            && hlc_newer(b.clock_for(key), Some(a.clock_for(key)))
    })
}

// ── pending batches ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBatch {
    pub batch: String,
    pub ops: Vec<RowOp>,
    /// True while the batch is in flight on the CURRENT connection (cleared
    /// on disconnect so reconnects re-push). Not persisted meaningfully — a
    /// restart implies a fresh connection.
    #[serde(default, skip_serializing)]
    pub in_flight: bool,
}

// ── the doc ─────────────────────────────────────────────────────────────────

/// What [`RegistryDoc::apply_state`] decided about a `state` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateOutcome {
    /// Delta applied over existing authoritative rows.
    Delta,
    /// Full state replaced local authoritative rows.
    Replaced,
    /// The server is BEHIND this client (wiped/reset storage): local rows were
    /// kept and a re-seed batch was enqueued. The caller must push pending.
    Reseeded,
}

/// Bump to force every client ONE full resync on its next boot (persisted
/// snapshots below this epoch zero their cursor on load). 1 = the
/// cursor-jump healing (ack/gap fixes below).
const CURRENT_RESYNC_EPOCH: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    v: u32,
    /// Cursor-integrity epoch: bumping [`CURRENT_RESYNC_EPOCH`] forces every
    /// client one full resync on its first load after upgrading (heals
    /// snapshots whose cursor jumped past unapplied rows). Additive —
    /// pre-epoch snapshots default to 0.
    #[serde(default)]
    resync_epoch: u32,
    device_id: String,
    server_seq: u64,
    /// The server instance this cursor belongs to. Additive — snapshots and
    /// servers from before the field read as `None`, and a change means the
    /// server restarted and its sequence can no longer be compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_instance: Option<String>,
    gc_floor: u64,
    clock: HlcClock,
    /// See [`RegistryDoc::local_writes`]. Additive — older snapshots default
    /// to `false`.
    #[serde(default)]
    local_writes: bool,
    rows: Vec<RegistryRow>,
    pending: Vec<PendingBatch>,
}

/// What a save of the changes since the previous one holds (see
/// [`RegistryDoc::delta_bytes`]): the header, the authoritative rows that
/// changed, and the whole pending queue (small: unsent writes, coalesced).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDelta {
    v: u32,
    resync_epoch: u32,
    server_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_instance: Option<String>,
    gc_floor: u64,
    clock: HlcClock,
    local_writes: bool,
    rows: Vec<RegistryRow>,
    pending: Vec<PendingBatch>,
}

/// The local registry replica. Pure data — no I/O, no async; the transport
/// (`zeron_sync::RegistryClient`) and the engine host drive it under a lock.
pub struct RegistryDoc {
    device_id: String,
    /// Which device's built-in Settings row `bot("settings")` / `read_bots`
    /// resolve. `None` is this device (an engine keeps its own Settings); a
    /// thin viewer (a paired phone) sets it to the paired host's device id so
    /// it shows that host's Settings row instead of none (issue #603).
    settings_device_id: Option<String>,
    /// kind → id → row (server truth).
    authoritative: HashMap<String, HashMap<String, RegistryRow>>,
    server_seq: u64,
    /// The server instance the cursor was read from (ADR 0084: a direct
    /// room's sequence lives only as long as its engine). A different
    /// instance is a restart, and the cursor cannot order rows across it.
    server_instance: Option<String>,
    gc_floor: u64,
    clock: HlcClock,
    pending: Vec<PendingBatch>,
    /// No server will ever ack (local profile): writes fold straight into
    /// `authoritative` — queueing them grew `pending` without bound (a field
    /// snapshot held 178k never-acked batches for 289 rows). Runtime mode,
    /// set by the host; not persisted.
    local_only: bool,
    /// Writes were folded into `authoritative` that no server has seen. If
    /// an edge ever attaches to this replica, every row re-seeds once (see
    /// [`Self::set_local_only`]). Persisted.
    local_writes: bool,
    /// Bumped on every mutation (local or applied) — the engine host converts
    /// this into watch-channel publishes and snapshot debounces.
    generation: u64,
    /// Pull-only peer registry: every local write is refused and every server
    /// frame replaces rows without ever seeding one back (ADR 0084 §2).
    replica: bool,
    /// Devices whose rows this replica may read but never write: the paired
    /// peers in the host book. A write to one of their rows is captured for
    /// the host to forward (`RefusedRowWrite`) instead of applied here.
    peer_authorities: HashSet<String>,
    /// Rows this doc reads from a paired peer's replica: their authority,
    /// keyed by (kind, id). They are not rows of this doc — the read fan-out
    /// serves them from the replica — but a setter must still know the row
    /// exists and who owns it, so its patch is forwarded rather than dropped.
    foreign_authorities: HashMap<(String, String), String>,
    /// Writes refused by the authority guard since the last host mutation.
    refused_writes: Vec<RefusedRowWrite>,
    /// Parsed typed lists, kept up to date row by row (see `row_cache`).
    cache: std::sync::Mutex<row_cache::RowCache>,
    /// Authoritative rows changed since the last save; `None` after a change
    /// to every row (a full replace), which only a whole save records.
    unsaved: Option<HashSet<(String, String)>>,
    /// Rows parsed by typed reads so far (diagnostics and tests).
    rows_parsed: std::sync::atomic::AtomicU64,
}

impl RegistryDoc {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            settings_device_id: None,
            authoritative: HashMap::new(),
            server_seq: 0,
            server_instance: None,
            gc_floor: 0,
            clock: HlcClock::default(),
            pending: Vec::new(),
            local_only: false,
            local_writes: false,
            replica: false,
            peer_authorities: HashSet::new(),
            foreign_authorities: HashMap::new(),
            refused_writes: Vec::new(),
            generation: 0,
            cache: std::sync::Mutex::new(row_cache::RowCache::default()),
            unsaved: Some(HashSet::new()),
            rows_parsed: std::sync::atomic::AtomicU64::new(0),
        }
    }

    // ── change tracking ─────────────────────────────────────────────────────

    fn cache_mut(&mut self) -> &mut row_cache::RowCache {
        self.cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// An authoritative row changed: its overlay, and what a save owes.
    fn touch_row(&mut self, kind: &str, id: &str) {
        self.cache_mut().touch(kind, id);
        if let Some(unsaved) = &mut self.unsaved {
            unsaved.insert((kind.to_owned(), id.to_owned()));
        }
    }

    /// Pending ops on a row changed: its overlay (pending is saved whole).
    fn touch_overlay(&mut self, kind: &str, id: &str) {
        self.cache_mut().touch(kind, id);
    }

    fn touch_ops<'a>(&mut self, ops: impl IntoIterator<Item = &'a RowOp>) {
        let keys: Vec<(String, String)> = ops
            .into_iter()
            .map(|op| (op.kind.clone(), op.id.clone()))
            .collect();
        for (kind, id) in keys {
            self.touch_overlay(&kind, &id);
        }
    }

    /// Every row may have changed.
    fn touch_everything(&mut self) {
        self.cache_mut().touch_all();
        self.unsaved = None;
    }

    /// Changes whenever a row of `kind` may have changed: a publisher skips
    /// rebuilding lists whose kind is unchanged.
    pub fn kind_version(&self, kind: &str) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .version(kind)
    }

    /// Rows parsed by typed reads so far (each read re-parses only rows that
    /// changed since the previous one).
    pub fn rows_parsed(&self) -> u64 {
        self.rows_parsed.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// The device whose built-in Settings row this replica reads: this device
    /// unless a thin viewer pointed it at its paired host (issue #603).
    pub fn settings_device_id(&self) -> &str {
        self.settings_device_id.as_deref().unwrap_or(&self.device_id)
    }

    /// Point the Settings row lookup at another device (a phone showing its
    /// paired host's Settings). Changes what `bot("settings")` and `read_bots`
    /// see, so the derived workspace is re-materialized on the next read.
    pub fn set_settings_device_id(&mut self, device_id: impl Into<String>) {
        let device_id = device_id.into();
        if self.settings_device_id.as_deref() == Some(device_id.as_str()) {
            return;
        }
        self.settings_device_id = Some(device_id);
        self.generation += 1;
        self.touch_everything();
    }

    /// Sync cursor: the last server seq this replica has fully applied.
    pub fn cursor(&self) -> u64 {
        self.server_seq
    }

    /// The server instance the cursor belongs to, when the server names one.
    pub fn server_instance(&self) -> Option<&str> {
        self.server_instance.as_deref()
    }

    /// The server answered from a new instance (it restarted): keep the fact
    /// and force the next hello to ask for full state, because the old cursor
    /// says nothing about a sequence that started over. For the main doc this
    /// also makes `apply_state` take the reseed path (`seq < server_seq`), so
    /// rows the empty direct room no longer holds are re-seeded back to it.
    pub fn note_server_instance(&mut self, instance: Option<&str>) {
        if instance.is_none() {
            return;
        }
        self.server_instance = instance.map(str::to_owned);
        self.server_seq = u64::MAX;
    }

    /// Monotonic local change counter (any mutation bumps it).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Total ops across pending batches (introspection/tests).
    pub fn pending_ops_len(&self) -> usize {
        self.pending.iter().map(|b| b.ops.len()).sum()
    }

    /// Switch local-only mode (see the `local_only` field). Entering it folds
    /// any queued batches into `authoritative` — nothing can be in flight
    /// without a transport. Leaving it after local-only writes re-seeds every
    /// row with its ORIGINAL clocks (the server may hold some of them with
    /// older values; a full `state` replace would otherwise drop the newer
    /// local ones), exactly like the server-behind recovery in
    /// [`Self::apply_state`]. Call before a transport attaches.
    pub fn set_local_only(&mut self, local_only: bool) {
        self.local_only = local_only;
        if local_only {
            let pending = std::mem::take(&mut self.pending);
            if pending.is_empty() {
                return;
            }
            self.touch_ops(pending.iter().flat_map(|b| &b.ops));
            let ops: usize = pending.iter().map(|b| b.ops.len()).sum();
            tracing::info!(
                batches = pending.len(),
                ops,
                "registry: folded queued writes into the local-only replica"
            );
            self.generation += 1;
            self.local_writes = true;
            for batch in pending {
                for op in &batch.ops {
                    self.fold_op(op);
                }
            }
        } else if self.local_writes {
            self.local_writes = false;
            let seed: Vec<RowOp> = self
                .authoritative
                .values()
                .flat_map(|m| m.values())
                .map(row_to_seed_op)
                .collect();
            self.enqueue_ops(seed);
        }
    }

    /// A new pull-only peer registry for `device_id`'s replica (ADR 0084 §2).
    pub fn replica(device_id: impl Into<String>) -> Self {
        let mut doc = Self::new(device_id);
        doc.set_replica(true);
        doc
    }

    /// Make this doc a pull-only peer registry (ADR 0084 §2): it never seeds
    /// a server, its pending queue is always empty, and every local write is
    /// refused. Call before a transport attaches.
    pub fn set_replica(&mut self, replica: bool) {
        self.replica = replica;
        if replica {
            if !self.pending.is_empty() {
                let pending = std::mem::take(&mut self.pending);
                self.touch_ops(pending.iter().flat_map(|b| &b.ops));
                self.generation += 1;
            }
            self.local_only = false;
        }
    }

    pub fn is_replica(&self) -> bool {
        self.replica
    }

    /// Whether local writes fold straight into `authoritative` (no room will
    /// ack them). Used to report whether a write is already durable locally
    /// or merely queued for the room.
    pub fn is_local_only(&self) -> bool {
        self.local_only
    }

    /// Whether the pending queue holds a batch not yet handed to the
    /// transport (used after an ack repairs a dropped update).
    pub fn has_pushable(&self) -> bool {
        self.pending.iter().any(|batch| !batch.in_flight)
    }

    /// The paired peers whose rows this local replica may read but not write.
    /// Replacing the set does not touch rows already applied.
    pub fn set_peer_authorities(&mut self, devices: impl IntoIterator<Item = String>) {
        self.peer_authorities = devices.into_iter().collect();
    }

    pub fn peer_authorities(&self) -> &HashSet<String> {
        &self.peer_authorities
    }

    /// Replace the index of rows served by paired peers' replicas. It only
    /// answers existence and authority; the rows themselves stay in the
    /// replica and are never copied into this doc.
    pub fn set_foreign_authorities(
        &mut self,
        rows: impl IntoIterator<Item = (String, String, String)>,
    ) {
        self.foreign_authorities = rows
            .into_iter()
            .map(|(kind, id, authority)| ((kind, id), authority))
            .collect();
    }

    /// Drop rows owned by another device from this workspace (issue #832).
    ///
    /// A viewer syncing with a paired host caches that host's rows in the same
    /// registry snapshot. Switching back to local mode must show this machine's
    /// own rows, not the remote host's: remove every row whose authority names
    /// another device, keeping this device's rows and presentation rows (which
    /// have no authority). Returns how many rows were removed.
    ///
    /// The saved sync cursor belonged to the remote host's sequence, so it is
    /// forgotten too: the next time this engine dials a host it must receive
    /// that room's rows again rather than a delta from a cursor that skipped
    /// the rows dropped here.
    ///
    /// Pending ops for a dropped row are removed with it: reads replay the
    /// pending queue over the authoritative rows, so a queued upsert (a
    /// re-seed batch built while the foreign rows were still here) would
    /// resurrect a dropped row on the next read or push. A doc with no device
    /// id cannot tell its own rows from a foreigner's and drops nothing.
    pub fn drop_foreign_rows(&mut self) -> usize {
        if self.device_id.is_empty() {
            return 0;
        }
        let device = self.device_id.clone();
        let mut removed_keys: HashSet<(String, String)> = HashSet::new();
        let mut removed = 0;
        for (kind, rows) in &mut self.authoritative {
            let foreign: Vec<String> = rows
                .iter()
                .filter(|(_, row)| {
                    fields_authority(kind, &row.fields)
                        .is_some_and(|authority| authority != device)
                })
                .map(|(id, _)| id.clone())
                .collect();
            removed += foreign.len();
            for id in foreign {
                removed_keys.insert((kind.clone(), id.clone()));
                rows.remove(&id);
            }
        }
        let mut pending_removed = false;
        for batch in &mut self.pending {
            let before = batch.ops.len();
            batch.ops.retain(|op| {
                !removed_keys.contains(&(op.kind.clone(), op.id.clone()))
                    && !op.set.as_ref().is_some_and(|set| {
                        fields_authority(&op.kind, set)
                            .is_some_and(|authority| authority != device)
                    })
            });
            pending_removed |= batch.ops.len() != before;
        }
        self.pending.retain(|batch| !batch.ops.is_empty());
        if removed > 0 || pending_removed {
            self.generation += 1;
            self.server_seq = 0;
            self.server_instance = None;
            self.touch_everything();
        }
        removed
    }

    /// The authority of a row that lives in a paired peer's replica, when
    /// this doc's local table does not hold it.
    pub fn foreign_authority(&self, kind: &str, id: &str) -> Option<&str> {
        self.foreign_authorities
            .get(&(kind.to_owned(), id.to_owned()))
            .map(String::as_str)
    }

    /// Every row this doc holds, with the device that owns it (for a peer's
    /// replica index). Rows with no authority are left out.
    pub fn authority_index(&self) -> Vec<(String, String, String)> {
        self.authoritative
            .values()
            .flat_map(|rows| rows.values())
            .filter_map(|row| {
                fields_authority(&row.kind, &row.fields)
                    .map(|authority| (row.kind.clone(), row.id.clone(), authority.to_owned()))
            })
            .collect()
    }

    /// One row's fields as this doc currently shows it (tombstones included:
    /// a deleted row has none).
    pub fn row_fields(&self, kind: &str, id: &str) -> Option<BTreeMap<String, Value>> {
        self.overlay_row_or_tombstone(kind, id)
            .filter(|row| !row.deleted)
            .map(|row| row.fields)
    }

    /// Apply a row write a peer forwarded to its owner (ADR 0084 §2). The
    /// owner stamps it with its own clock; the caller has already checked
    /// that this device is the row's authority.
    pub fn apply_peer_write(
        &mut self,
        kind: &str,
        id: &str,
        set: BTreeMap<String, Value>,
        delete: bool,
    ) -> Result<(), DocError> {
        if delete {
            self.delete_row_ops(&[(kind, id)]);
        } else {
            self.write(kind, id, OpKind::Upsert, set);
        }
        Ok(())
    }

    /// Writes the authority guard refused since the last call: the host
    /// forwards them to the device each row belongs to.
    pub fn take_refused_writes(&mut self) -> Vec<RefusedRowWrite> {
        std::mem::take(&mut self.refused_writes)
    }

    /// Whether a local write to this row would be refused (a replica, or a
    /// row owned by a paired peer). A caller that needs the answer *before*
    /// writing can ask; [`Self::enqueue_ops`] is the enforcement.
    pub fn write_refused(&self, kind: &str, id: &str) -> Option<String> {
        if self.replica {
            return Some(String::new());
        }
        let authority = self
            .authoritative
            .get(kind)
            .and_then(|rows| rows.get(id))
            .and_then(|row| fields_authority(kind, &row.fields))
            .or_else(|| {
                self.foreign_authorities
                    .get(&(kind.to_owned(), id.to_owned()))
                    .map(String::as_str)
            });
        authority
            .filter(|authority| {
                *authority != self.device_id && self.peer_authorities.contains(*authority)
            })
            .map(str::to_owned)
    }

    fn authority_for_op(&self, op: &RowOp) -> Option<String> {
        let existing = self
            .authoritative
            .get(&op.kind)
            .and_then(|rows| rows.get(&op.id))
            .and_then(|row| fields_authority(&op.kind, &row.fields));
        existing
            .map(str::to_owned)
            .or_else(|| {
                self.foreign_authorities
                    .get(&(op.kind.clone(), op.id.clone()))
                    .cloned()
            })
            .or_else(|| {
                op.set
                    .as_ref()
                    .and_then(|set| fields_authority(&op.kind, set))
                    .map(str::to_owned)
            })
    }

    /// Apply one op straight to the authoritative row — the same step the
    /// overlay replays, made permanent.
    fn fold_op(&mut self, op: &RowOp) {
        let row = self.authoritative.get(&op.kind).and_then(|m| m.get(&op.id));
        if let (Some(next), true) = apply_op(row, op) {
            self.put_authoritative(next);
        }
    }

    // ── persistence ─────────────────────────────────────────────────────────

    // (see PersistedState::resync_epoch)

    pub fn to_bytes(&self) -> Result<Vec<u8>, DocError> {
        let rows = self
            .authoritative
            .values()
            .flat_map(|m| m.values().cloned())
            .collect();
        let state = PersistedState {
            v: 1,
            resync_epoch: CURRENT_RESYNC_EPOCH,
            device_id: self.device_id.clone(),
            server_seq: self.server_seq,
            server_instance: self.server_instance.clone(),
            gc_floor: self.gc_floor,
            clock: self.clock.clone(),
            local_writes: self.local_writes,
            rows,
            pending: self.pending.clone(),
        };
        Ok(serde_json::to_vec(&state)?)
    }

    // ── incremental saves ───────────────────────────────────────────────────

    /// The changes since the last save ([`Self::mark_saved`]), to store after
    /// the last whole snapshot; `None` when only a whole snapshot can record
    /// them (a full replace changed every row). A local session-status write
    /// becomes one row here instead of the whole registry.
    pub fn delta_bytes(&self) -> Result<Option<Vec<u8>>, DocError> {
        let Some(unsaved) = &self.unsaved else {
            return Ok(None);
        };
        let rows = unsaved
            .iter()
            .filter_map(|(kind, id)| self.authoritative.get(kind)?.get(id).cloned())
            .collect();
        let delta = PersistedDelta {
            v: 1,
            resync_epoch: CURRENT_RESYNC_EPOCH,
            server_seq: self.server_seq,
            server_instance: self.server_instance.clone(),
            gc_floor: self.gc_floor,
            clock: self.clock.clone(),
            local_writes: self.local_writes,
            rows,
            pending: self.pending.clone(),
        };
        Ok(Some(serde_json::to_vec(&delta)?))
    }

    /// A save (whole or delta) recorded everything up to now.
    pub fn mark_saved(&mut self) {
        self.unsaved = Some(HashSet::new());
    }

    /// The replica a whole snapshot plus its saved deltas hold. `chain` is
    /// the contiguous run of deltas (applied in order; the first that doesn't
    /// decode ends it), `tail` any rows after a break. Only the tail's
    /// pending writes are kept (they are local writes nothing else holds;
    /// replaying one is an idempotent LWW push); its rows and cursor are
    /// not, so the room resends what the cursor doesn't cover. Returns the
    /// replica and whether the whole chain applied (else the next save
    /// should be whole, to start a clean chain).
    pub fn from_saved(
        base: &[u8],
        chain: &[Vec<u8>],
        tail: &[Vec<u8>],
        device_id: &str,
    ) -> Result<(Self, bool), DocError> {
        let state: PersistedState = serde_json::from_slice(base)?;
        let mut doc = Self::from_state(state, device_id)?;
        // Rows after a break: past an undecodable delta, plus the store's tail.
        let mut after_break: Vec<&Vec<u8>> = Vec::new();
        for (i, bytes) in chain.iter().enumerate() {
            match serde_json::from_slice::<PersistedDelta>(bytes) {
                Ok(delta) if delta.v == 1 => doc.apply_delta(delta),
                _ => {
                    tracing::warn!(
                        at = i,
                        deltas = chain.len(),
                        "registry delta did not decode; loading up to the one before it"
                    );
                    after_break.extend(&chain[i + 1..]);
                    after_break.push(bytes); // counted as a break, not kept
                    break;
                }
            }
        }
        after_break.extend(tail);
        let clean = after_break.is_empty();
        if !clean {
            let mut known: HashSet<String> = doc.pending.iter().map(|b| b.batch.clone()).collect();
            for bytes in after_break {
                if let Ok(delta) = serde_json::from_slice::<PersistedDelta>(bytes) {
                    for batch in delta.pending {
                        if known.insert(batch.batch.clone()) {
                            doc.pending.push(batch);
                        }
                    }
                }
            }
        }
        doc.coalesce_loaded();
        doc.unsaved = Some(HashSet::new());
        Ok((doc, clean))
    }

    fn apply_delta(&mut self, delta: PersistedDelta) {
        self.server_seq = if delta.resync_epoch < CURRENT_RESYNC_EPOCH {
            0
        } else {
            delta.server_seq
        };
        self.server_instance = delta.server_instance;
        self.gc_floor = delta.gc_floor;
        self.clock = delta.clock;
        self.local_writes = delta.local_writes;
        self.pending = delta.pending;
        for row in delta.rows {
            self.put_authoritative(row);
        }
        self.cache_mut().touch_all();
    }

    pub fn from_bytes(bytes: &[u8], device_id: &str) -> Result<Self, DocError> {
        let state: PersistedState = serde_json::from_slice(bytes)?;
        let mut doc = Self::from_state(state, device_id)?;
        doc.coalesce_loaded();
        Ok(doc)
    }

    fn from_state(state: PersistedState, device_id: &str) -> Result<Self, DocError> {
        if state.v != 1 {
            return Err(DocError::Schema(format!(
                "unknown registry snapshot version {}",
                state.v
            )));
        }
        let mut doc = Self::new(device_id);
        // One-shot healing resync: snapshots from before a cursor-integrity
        // fix may have a cursor that JUMPED past rows this replica never
        // applied (the ack/gap bugs above) — those rows are invisible and no
        // amount of ordinary syncing refetches them. Zeroing the cursor once
        // forces the next hello/pull to return full state; local rows are
        // kept (and local-only ones re-seed through apply_state's full path).
        if state.resync_epoch < CURRENT_RESYNC_EPOCH {
            doc.server_seq = 0;
        } else {
            doc.server_seq = state.server_seq;
        }
        doc.server_instance = state.server_instance;
        doc.gc_floor = state.gc_floor;
        doc.clock = state.clock;
        doc.local_writes = state.local_writes;
        doc.pending = state.pending;
        for row in state.rows {
            doc.authoritative
                .entry(row.kind.clone())
                .or_default()
                .insert(row.id.clone(), row);
        }
        Ok(doc)
    }

    /// Nothing is in flight after a load, so the whole queue coalesces —
    /// this shrinks snapshots bloated before coalescing existed (178k
    /// batches → one op per touched row). The host persists the result.
    fn coalesce_loaded(&mut self) {
        let before = self.pending_ops_len();
        if self.coalesce_unsent() > 0 {
            tracing::info!(
                before,
                after = self.pending_ops_len(),
                batches = self.pending.len(),
                "registry: compacted queued writes on load"
            );
        }
    }

    // ── server frames ───────────────────────────────────────────────────────

    /// Apply a hello `state` frame. See [`StateOutcome`] for the three shapes.
    pub fn apply_state(
        &mut self,
        seq: u64,
        full: bool,
        gc_floor: u64,
        rows: Vec<RegistryRow>,
    ) -> StateOutcome {
        self.generation += 1;
        if self.replica {
            // A replica only ever mirrors its server. A full state replaces
            // the rows; it never re-seeds rows the server does not have, and
            // a server whose cursor moved backwards is simply re-read.
            if !full {
                for row in rows {
                    self.put_authoritative(row);
                }
                self.server_seq = seq;
                self.gc_floor = gc_floor;
                return StateOutcome::Delta;
            }
            let mut incoming: HashMap<String, HashMap<String, RegistryRow>> = HashMap::new();
            for row in rows {
                incoming
                    .entry(row.kind.clone())
                    .or_default()
                    .insert(row.id.clone(), row);
            }
            self.authoritative = incoming;
            self.touch_everything();
            self.server_seq = seq;
            self.gc_floor = gc_floor;
            return StateOutcome::Replaced;
        }
        if !full {
            for row in rows {
                self.put_authoritative(row);
            }
            self.server_seq = seq;
            self.gc_floor = gc_floor;
            return StateOutcome::Delta;
        }
        if seq < self.server_seq {
            // The server lost state (reset/wipe). Local rows are the only
            // copy: keep them and re-seed the server with ORIGINAL clocks.
            // Build the seed from the overlay (authoritative + pending) so a
            // queued Update on a row the room lacks is carried by its seed
            // rather than arriving before the row exists and being dropped.
            let seed = self.seed_overlay_ops(None);
            for row in rows {
                self.put_authoritative(row);
            }
            self.server_seq = seq;
            self.gc_floor = gc_floor;
            if !seed.is_empty() {
                self.enqueue_ops(seed);
            }
            return StateOutcome::Reseeded;
        }
        // Full replace — but local-only rows the server never saw (e.g. it
        // GC-jumped our cursor while we held unseeded rows) re-seed too.
        let mut incoming: HashMap<String, HashMap<String, RegistryRow>> = HashMap::new();
        for row in rows {
            incoming
                .entry(row.kind.clone())
                .or_default()
                .insert(row.id.clone(), row);
        }
        // Re-seed rows the server did not return, carrying their pending
        // updates too: authoritative is about to be replaced by `incoming`.
        let seed = self.seed_overlay_ops(Some(&incoming));
        self.authoritative = incoming;
        self.touch_everything();
        self.server_seq = seq;
        self.gc_floor = gc_floor;
        if seed.is_empty() {
            StateOutcome::Replaced
        } else {
            self.enqueue_ops(seed);
            StateOutcome::Reseeded
        }
    }

    /// Seed ops for local rows the server may not hold, from each row's
    /// overlay (authoritative + pending updates) with original clocks. When
    /// `skip` is given, rows already present in that incoming table are
    /// omitted (they were replaced by server truth; pending ops still push).
    fn seed_overlay_ops(
        &self,
        skip: Option<&HashMap<String, HashMap<String, RegistryRow>>>,
    ) -> Vec<RowOp> {
        let mut seed = Vec::new();
        for (kind, by_id) in &self.authoritative {
            for id in by_id.keys() {
                if skip.is_some_and(|incoming| {
                    incoming
                        .get(kind)
                        .is_some_and(|rows| rows.contains_key(id))
                }) {
                    continue;
                }
                if let Some(row) = self.overlay_row_or_tombstone(kind, id) {
                    seed.push(row_to_seed_op(&row));
                }
            }
        }
        seed
    }

    /// Apply a `rows` broadcast (merged truth for the touched rows).
    /// Apply one broadcast batch. Returns `false` on a SEQ GAP — frames
    /// between the cursor and this batch were missed (a hibernating DO, a
    /// half-dead socket): the rows still apply (fresh data), but the cursor
    /// holds so the caller can resync (reconnect → hello/pull from the true
    /// cursor backfills the window). Advancing across a gap made the missed
    /// rows permanently invisible.
    #[must_use]
    pub fn apply_rows(&mut self, seq: u64, rows: Vec<RegistryRow>) -> bool {
        self.generation += 1;
        for row in rows {
            self.put_authoritative(row);
        }
        if seq > self.server_seq + 1 {
            return false;
        }
        if seq > self.server_seq {
            self.server_seq = seq;
        }
        true
    }

    /// Retire an acked batch; returns whether it existed.
    ///
    /// Deliberately does NOT advance the sync cursor: the ack's `seq` is OUR
    /// batch's position, and other devices' batches may sit between the
    /// cursor and it. Jumping the cursor skipped those forever — on the
    /// HTTPS transport the very next pull used the jumped cursor, so a
    /// device that pushed anything (a seen-marker was enough) while behind
    /// permanently missed every row its peers wrote since its last sync
    /// (field incident: new sessions never appeared in a laptop's sidebar
    /// while updates to already-known rows kept flowing). The cursor only
    /// advances with actual row payloads (state/pull/contiguous broadcasts);
    /// re-pulling our own batch is an idempotent LWW no-op.
    ///
    /// `applied` is the number of ops the room actually changed. An `update`
    /// op for a row the room does not hold is intentionally dropped by the
    /// merge (`apply_op(None, Update) == (None, false)`), and an ephemeral
    /// direct room starts empty after a restart. When a batch with Update ops
    /// is under-applied, rebuild each affected row from the local overlay
    /// (which still includes this batch) and enqueue it as a full Upsert seed
    /// with its original field clocks. Retiring the batch without that would
    /// silently erase the write (and an optimistic read) in both places.
    pub fn ack_batch(&mut self, batch: &str, _seq: u64, applied: u64) -> bool {
        let Some(index) = self.pending.iter().position(|b| b.batch == batch) else {
            return false;
        };
        let acked = self.pending[index].ops.clone();
        let mut repairs = Vec::new();
        if applied < acked.len() as u64 {
            let mut seen = HashSet::new();
            for op in &acked {
                if op.op != OpKind::Update {
                    continue;
                }
                if !seen.insert((op.kind.clone(), op.id.clone())) {
                    continue;
                }
                if let Some(row) = self.overlay_row(&op.kind, &op.id) {
                    repairs.push(row_to_seed_op(&row));
                }
            }
        }
        self.pending.remove(index);
        self.touch_ops(&acked);
        self.generation += 1;
        if !repairs.is_empty() {
            tracing::warn!(
                batch,
                rows = repairs.len(),
                "registry: room did not apply update(s); re-seeding rows from the overlay"
            );
            self.enqueue_ops(repairs);
        }
        true
    }

    /// Batches to push: everything not already in flight on this connection.
    pub fn take_pushable(&mut self) -> Vec<PendingBatch> {
        let mut out = Vec::new();
        for batch in &mut self.pending {
            if !batch.in_flight {
                batch.in_flight = true;
                out.push(batch.clone());
            }
        }
        out
    }

    /// Connection dropped: everything unacked becomes pushable again.
    pub fn mark_disconnected(&mut self) {
        for batch in &mut self.pending {
            batch.in_flight = false;
        }
    }

    fn put_authoritative(&mut self, row: RegistryRow) {
        self.touch_row(&row.kind, &row.id);
        self.authoritative
            .entry(row.kind.clone())
            .or_default()
            .insert(row.id.clone(), row);
    }

    // ── local writes ────────────────────────────────────────────────────────

    fn now_ms() -> i64 {
        Utc::now().timestamp_millis()
    }

    fn next_hlc(&mut self) -> String {
        let device = self.device_id.clone();
        self.clock.next(Self::now_ms(), &device)
    }

    fn enqueue_ops(&mut self, mut ops: Vec<RowOp>) {
        if ops.is_empty() {
            return;
        }
        // One writer per row (ADR 0084 §2). A replica never originates a
        // row; a local replica captures a write to a paired peer's row so the
        // host can forward it, rather than applying it under the wrong owner.
        let mut refused = Vec::new();
        ops.retain(|op| {
            let authority = self.authority_for_op(op);
            let foreign = self.replica
                || authority.as_deref().is_some_and(|authority| {
                    authority != self.device_id && self.peer_authorities.contains(authority)
                });
            if foreign {
                refused.push(RefusedRowWrite {
                    authority: authority.unwrap_or_default(),
                    op: op.clone(),
                });
                false
            } else {
                true
            }
        });
        if !refused.is_empty() {
            self.refused_writes.extend(refused);
        }
        if ops.is_empty() {
            return;
        }
        self.touch_ops(&ops);
        if self.local_only {
            self.generation += 1;
            self.local_writes = true;
            for op in &ops {
                self.fold_op(op);
            }
            return;
        }
        // The registry room rejects any batch over its op cap (500), and a
        // rejected batch is a PERMANENT wedge: error frames carry no batch
        // id, so the client can never retire it — it replays and fails on
        // every reconnect, and every write queued behind it (session-status
        // rows included) never propagates again. `delete_space` on a
        // ≥250-chat space minted exactly such a batch. Chunk here so no
        // writer can ever produce one; chunks apply in order, each
        // atomically (only cross-chunk atomicity is given up).
        const MAX_OPS_PER_BATCH: usize = 400;
        self.generation += 1;
        while !ops.is_empty() {
            let tail = if ops.len() > MAX_OPS_PER_BATCH {
                ops.split_off(MAX_OPS_PER_BATCH)
            } else {
                Vec::new()
            };
            // Batch ids only need device-lifetime uniqueness; the HLC of a
            // fresh tick provides exactly that without a rng dependency.
            let batch = format!("b-{}", self.next_hlc());
            self.pending.push(PendingBatch {
                batch,
                ops,
                in_flight: false,
            });
            ops = tail;
        }
        self.coalesce_unsent();
    }

    /// Collapse repeated writes to one row across the UNSENT tail of
    /// `pending` (everything after the last in-flight batch) into single ops
    /// via [`coalesce_ops`]; returns how many ops were folded away.
    ///
    /// The room treats a batch as a unit (`applyPushBatch` in
    /// `edge/src/registry-room.ts`): validated and committed atomically,
    /// one seq and one rows broadcast, and push notifications derived from
    /// each `sessions` row before vs after the WHOLE batch, labelled from the
    /// chat row after it. So:
    /// - only single-op batches (one local write each) take part. Multi-op
    ///   batches — cascade deletes, re-seeds, migration seeds — are written
    ///   as units and keep every op, in place;
    /// - a merged op lands at the LATER op's position and the earlier one is
    ///   removed. Moving an op later only reorders it against other rows,
    ///   which merge independently — except a session notification reads
    ///   its chat row, so a session op never moves past a chat op that
    ///   gates notifications, nor such a chat op past a session op;
    /// - session ops merge only when status and completed turn match, and
    ///   the first op of each such run (a potential notification) never
    ///   absorbs later ones: working→needs-input→working stays three ops,
    ///   while a run of keepalive touches folds into the run head plus one.
    ///   Then every batch the room applies yields the same notifications as
    ///   the unmerged queue (the merged follower can only re-cross the
    ///   staleness window once, exactly as the touches it replaces would).
    ///
    /// Ack safety: in-flight batches are never touched, so an ack always
    /// retires exactly what was pushed. A tail batch may still have been
    /// pushed on a dead connection (its late HTTPS ack can race a
    /// disconnect), so a batch that gained content takes a fresh id: a stale
    /// ack then retires nothing, and a removed batch's ack finds nothing.
    /// Re-pushing merged ops is an idempotent LWW replay.
    fn coalesce_unsent(&mut self) -> usize {
        let start = self
            .pending
            .iter()
            .rposition(|b| b.in_flight)
            .map_or(0, |i| i + 1);
        if self.pending.len().saturating_sub(start) < 2 {
            return 0;
        }
        let tail_ops: Vec<RowOp> = self.pending[start..]
            .iter()
            .flat_map(|b| b.ops.iter().cloned())
            .collect();
        let mut tail: Vec<(String, Vec<Option<RowOp>>, bool)> = self
            .pending
            .split_off(start)
            .into_iter()
            .map(|b| (b.batch, b.ops.into_iter().map(Some).collect(), false))
            .collect();
        // (kind, id) → (position of that row's latest live op in the tail,
        // whether that op heads a session-signal run).
        let mut last: HashMap<(String, String), ((usize, usize), bool)> = HashMap::new();
        // chat id → position of its latest notification-gating chat op.
        let mut gating_chat: HashMap<String, (usize, usize)> = HashMap::new();
        let mut folded = 0;
        for bi in 0..tail.len() {
            for oi in 0..tail[bi].1.len() {
                let Some(op) = tail[bi].1[oi].as_ref() else {
                    continue;
                };
                let here = (bi, oi);
                let key = (op.kind.clone(), op.id.clone());
                let prev = last
                    .get(&key)
                    .and_then(|&(at, head)| Some((at, head, tail[at.0].1[at.1].as_ref()?)));
                let session = op.kind == KIND_SESSIONS;
                let head = session
                    && prev.is_none_or(|(_, _, p)| {
                        p.op == OpKind::Delete || session_signal(p) != session_signal(op)
                    });
                let merged = prev.and_then(|(at, prev_head, prev_op)| {
                    let single = tail[bi].1.len() == 1 && tail[at.0].1.len() == 1;
                    let may_move = if session {
                        !head && !prev_head && !gating_chat.get(&op.id).is_some_and(|&c| c > at)
                    } else if op.kind == KIND_CHATS && chat_gates_notifications(prev_op) {
                        !last
                            .get(&(KIND_SESSIONS.to_string(), op.id.clone()))
                            .is_some_and(|&(s, _)| s > at)
                    } else {
                        true
                    };
                    (single && may_move)
                        .then(|| coalesce_ops(prev_op, op))
                        .flatten()
                        .map(|merged| (at, merged))
                });
                if let Some((at, merged)) = merged {
                    tail[at.0].1[at.1] = None;
                    tail[bi].1[oi] = Some(merged);
                    tail[bi].2 = true;
                    folded += 1;
                }
                let op = tail[bi].1[oi].as_ref().expect("op stays live");
                if op.kind == KIND_CHATS && chat_gates_notifications(op) {
                    gating_chat.insert(op.id.clone(), here);
                }
                last.insert(key, (here, head));
            }
        }
        if folded == 0 {
            self.pending
                .extend(tail.into_iter().map(|(batch, ops, _)| PendingBatch {
                    batch,
                    ops: ops.into_iter().flatten().collect(),
                    in_flight: false,
                }));
            return 0;
        }
        for (batch, ops, gained) in tail {
            let ops: Vec<RowOp> = ops.into_iter().flatten().collect();
            if ops.is_empty() {
                continue;
            }
            let batch = if gained {
                format!("b-{}", self.next_hlc())
            } else {
                batch
            };
            self.pending.push(PendingBatch {
                batch,
                ops,
                in_flight: false,
            });
        }
        // Merged ops replay to the same rows, but say so for every row the
        // tail held rather than rely on that.
        self.touch_ops(&tail_ops);
        self.generation += 1;
        folded
    }

    fn write(&mut self, kind: &str, id: &str, op: OpKind, set: BTreeMap<String, Value>) {
        let hlc = self.next_hlc();
        self.enqueue_ops(vec![RowOp {
            kind: kind.to_string(),
            id: id.to_string(),
            op,
            set: Some(set),
            hlc,
            clocks: None,
        }]);
    }

    /// An `update` carrying only the fields whose value differs from what
    /// the row already shows (overlay included), and nothing when none do.
    /// Every write the room applies costs it a stored row and a broadcast to
    /// every device, and host stamps (harness session, branch, source
    /// context) repeat on every turn while rarely changing. A missing field
    /// equals `null`. `same` decides equality per field.
    fn update_changed(
        &mut self,
        kind: &str,
        id: &str,
        set: BTreeMap<String, Value>,
        same: impl Fn(&str, &Value, &Value) -> bool,
    ) {
        let current = self.overlay_row(kind, id);
        let set: BTreeMap<String, Value> = set
            .into_iter()
            .filter(|(key, value)| {
                let now = current
                    .as_ref()
                    .and_then(|row| row.fields.get(key))
                    .unwrap_or(&Value::Null);
                !same(key, now, value)
            })
            .collect();
        if !set.is_empty() {
            self.write(kind, id, OpKind::Update, set);
        }
    }

    fn delete_row_ops(&mut self, keys: &[(&str, &str)]) {
        let hlc = self.next_hlc();
        let ops = keys
            .iter()
            .map(|(kind, id)| RowOp {
                kind: (*kind).to_string(),
                id: (*id).to_string(),
                op: OpKind::Delete,
                set: None,
                hlc: hlc.clone(),
                clocks: None,
            })
            .collect();
        self.enqueue_ops(ops);
    }

    // ── overlay reads ───────────────────────────────────────────────────────

    fn pending_ops(&self) -> impl Iterator<Item = &RowOp> {
        self.pending.iter().flat_map(|b| &b.ops)
    }

    /// The row with pending ops applied, tombstones included.
    fn overlay_row_or_tombstone(&self, kind: &str, id: &str) -> Option<RegistryRow> {
        replay_row(
            self.authoritative.get(kind).and_then(|m| m.get(id)),
            self.pending_ops()
                .filter(|op| op.kind == kind && op.id == id),
        )
    }

    /// The row as this device should display it: authoritative + pending ops.
    fn overlay_row(&self, kind: &str, id: &str) -> Option<RegistryRow> {
        overlay(
            self.authoritative.get(kind).and_then(|m| m.get(id)),
            self.pending_ops()
                .filter(|op| op.kind == kind && op.id == id),
        )
    }

    /// Whether `kind` has any row at all under the overlay — **tombstones
    /// included**. A delete leaves a tombstone, so a reader asking "has this
    /// account ever written one of these" must not count live rows alone: a
    /// person who clears every row would otherwise read as a fresh workspace
    /// and get the one-time migrations run again (issue #365's lift-once
    /// guarantee).
    ///
    /// An authoritative row map that is present at all answers yes (its rows
    /// may all be tombstoned, and that still means the kind was written here);
    /// otherwise any pending op of the kind does. A kind nothing was ever
    /// written to has neither.
    fn kind_has_any_row(&self, kind: &str) -> bool {
        if self
            .authoritative
            .get(kind)
            .is_some_and(|rows| !rows.is_empty())
        {
            return true;
        }
        self.pending_ops().any(|op| op.kind == kind)
    }

    /// All live rows of `kind`, overlay applied. Pending ops are grouped by
    /// row in one pass — rescanning the queue per row made every read
    /// O(rows × pending).
    fn overlay_rows(&self, kind: &str) -> Vec<RegistryRow> {
        let authoritative = self.authoritative.get(kind);
        let mut ids: Vec<&str> = authoritative
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let mut ops: HashMap<&str, Vec<&RowOp>> = HashMap::new();
        for op in self.pending_ops().filter(|op| op.kind == kind) {
            let row_ops = ops.entry(op.id.as_str()).or_default();
            if row_ops.is_empty() && !authoritative.is_some_and(|m| m.contains_key(&op.id)) {
                ids.push(&op.id);
            }
            row_ops.push(op);
        }
        ids.into_iter()
            .filter_map(|id| {
                overlay(
                    authoritative.and_then(|m| m.get(id)),
                    ops.get(id).into_iter().flatten().copied(),
                )
            })
            .collect()
    }

    /// One row's typed value (`None` when it doesn't parse: skipped, as a
    /// malformed row always was).
    fn parse_row<R: serde::de::DeserializeOwned, T>(
        &self,
        kind: &str,
        row: &RegistryRow,
        convert: fn(R) -> T,
    ) -> Option<T> {
        self.rows_parsed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let value = Value::Object(row.fields.clone().into_iter().collect());
        match serde_json::from_value::<R>(value) {
            Ok(parsed) => Some(convert(parsed)),
            Err(err) => {
                tracing::warn!(kind, row = %row.id, error = %err, "skipping malformed registry row");
                None
            }
        }
    }

    /// Every live row of `kind` as `T`, in no particular order. Only rows
    /// whose overlay changed since the previous read of this list are parsed
    /// again (`row_cache`); the first read, and one after a full replace,
    /// parse them all.
    fn read_cached<R, T>(&self, kind: &str, convert: fn(R) -> T) -> Vec<T>
    where
        R: serde::de::DeserializeOwned + 'static,
        T: Clone + Send + std::fmt::Debug + 'static,
    {
        let values = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read(
                kind,
                std::any::TypeId::of::<(R, T)>(),
                || {
                    self.overlay_rows(kind)
                        .iter()
                        .filter_map(|row| {
                            self.parse_row(kind, row, convert)
                                .map(|v| (row.id.clone(), v))
                        })
                        .collect()
                },
                |id| {
                    self.overlay_row(kind, id)
                        .and_then(|row| self.parse_row(kind, &row, convert))
                },
            );
        // Tests check the cache against a full read, so a mutation that
        // forgot to say which rows it touched fails loudly.
        #[cfg(test)]
        {
            let mut fresh: Vec<String> = self
                .overlay_rows(kind)
                .iter()
                .filter_map(|row| {
                    let value = Value::Object(row.fields.clone().into_iter().collect());
                    serde_json::from_value::<R>(value)
                        .ok()
                        .map(|parsed| format!("{:?}", convert(parsed)))
                })
                .collect();
            let mut cached: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            fresh.sort();
            cached.sort();
            assert!(
                fresh == cached,
                "registry read cache for {kind} is stale: a mutation didn't record its rows"
            );
        }
        values
    }

    fn row_exists(&self, kind: &str, id: &str) -> bool {
        self.overlay_row(kind, id).is_some()
            || self
                .foreign_authorities
                .contains_key(&(kind.to_owned(), id.to_owned()))
    }

    // ── typed API (the WorkspaceDoc surface) ────────────────────────────────

    /// Upsert a full device row (writer discipline: callers pass their OWN device).
    pub fn upsert_device(&mut self, device: &Device) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(device.id)),
            ("name", json!(device.name)),
            ("platform", json!(device.platform)),
            ("lastSeenAt", opt_ms(device.last_seen_at)),
            ("createdAt", opt_ms(device.created_at)),
            ("version", opt_str(device.version.as_deref())),
            (
                "cursorSdkVersion",
                opt_str(device.cursor_sdk_version.as_deref()),
            ),
            ("cursorSdkEngineVersion", opt_str(device.version.as_deref())),
            ("capabilities", json!(device.capabilities)),
        ]);
        self.write(KIND_DEVICES, &device.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// LWW rename (settings UI; any device may write). `false` when no such row.
    pub fn rename_device(&mut self, device_id: &str, name: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.write(
            KIND_DEVICES,
            device_id,
            OpKind::Update,
            fields([("name", json!(name))]),
        );
        Ok(true)
    }

    /// A device removed from the account (Settings → Devices, from any other
    /// device): its row tombstoned, as the edge retires a deleted Cloud
    /// session's machine. Nothing lists or dials it after (`device_deleted`);
    /// its chats and spaces keep their rows. The device's own engine revives
    /// the row at its next boot (`upsert_device` is a newer write), so a
    /// computer still signed in comes back the next time Crosspond opens on it.
    /// `false` when no such row (already gone, or never heard of).
    pub fn delete_device(&mut self, device_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.delete_row_ops(&[(KIND_DEVICES, device_id)]);
        Ok(true)
    }

    /// Stamp `lastSeenAt` on an existing device row (boot/shutdown only —
    /// periodic liveness rides presence frames, never rows).
    pub fn set_device_last_seen(
        &mut self,
        device_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.write(
            KIND_DEVICES,
            device_id,
            OpKind::Update,
            fields([("lastSeenAt", json!(at.timestamp_millis()))]),
        );
        Ok(true)
    }

    /// Whether `id`'s device row was deleted — a tombstone, not merely an
    /// unknown id (a Cloud session's machine leaves with its sandbox). A
    /// device that comes back revives its row with a newer write.
    pub fn device_deleted(&self, id: &str) -> bool {
        self.overlay_row_or_tombstone(KIND_DEVICES, id)
            .is_some_and(|r| r.deleted)
    }

    /// Whether `chat_id`'s row was deleted — a tombstone, not merely a chat
    /// whose row hasn't arrived yet. Nothing brings a deleted chat back.
    pub fn chat_deleted(&self, chat_id: &str) -> bool {
        self.overlay_row_or_tombstone(KIND_CHATS, chat_id)
            .is_some_and(|r| r.deleted)
    }

    pub fn read_devices(&self) -> Result<Vec<Device>, DocError> {
        let mut devices: Vec<Device> =
            self.read_cached::<crate::workspace::RawDevice, Device>(KIND_DEVICES, Device::from);
        devices.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(devices)
    }

    // ── bots ────────────────────────────────────────────────────────────────

    /// Create or replace a bot's row. A bot's *content* is not here: the row
    /// points at the home directory, whose `BOTS.md` / `MEMORY.md` are plain
    /// files on the owning device.
    pub fn upsert_bot(&mut self, bot: &Bot) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(bot.id)),
            ("name", json!(bot.name)),
            ("description", opt_str(bot.description.as_deref())),
            ("deviceId", json!(bot.device_id)),
            ("home", opt_str(bot.home.as_deref())),
            ("backend", serde_json::to_value(&bot.backend)?),
            (
                "conversationChatId",
                opt_str(bot.conversation_chat_id.as_deref()),
            ),
            // Whole, empty lists included: an upsert re-asserts the row, so a
            // bot with no links must not keep an old peer's links alive.
            ("projects", serde_json::to_value(&bot.projects)?),
            // The attachment sets are whole lists too (ADR 0023): an upsert
            // re-asserts them, so a bot with nothing attached keeps nothing.
            ("skills", serde_json::to_value(&bot.skills)?),
            ("mcpServers", serde_json::to_value(&bot.mcp_servers)?),
            // The thread limits are a whole setting too (issue #406): an upsert
            // re-asserts them, so a bot with nothing overridden keeps nothing.
            ("threadLimits", serde_json::to_value(bot.thread_limits)?),
            // The model and capability of the threads that run as the bot
            // itself (issue #639).
            ("threads", serde_json::to_value(&bot.threads)?),
            // And so is what a mid-turn send does (issue #428): whole, so a
            // bot with no choice of its own keeps following the device.
            ("sendMode", serde_json::to_value(bot.send_mode)?),
            // The optional zeron tool categories this bot may be offered (issue
            // #659): whole, so a default profile writes nothing and existing
            // rows keep reading as default.
            (
                "toolProfile",
                if bot.tool_profile.is_default() {
                    Value::Null
                } else {
                    serde_json::to_value(&bot.tool_profile)?
                },
            ),
            ("createdAt", json!(bot.created_at.timestamp_millis())),
            ("updatedAt", opt_ms(bot.updated_at)),
            ("archivedAt", opt_ms(bot.archived_at)),
        ]);
        self.write(KIND_BOTS, &Self::bot_write_key(bot), OpKind::Upsert, set);
        Ok(())
    }

    /// The row key a bot is stored under. A normal bot is keyed by its id; the
    /// built-in Settings bot is **per profile**, so every device seeds one
    /// under the same id and they must not overwrite each other (ADR 0015 is
    /// about this device's first launch). Keying it by its owning device keeps
    /// each device's `settings` row its own while the id — which the MCP tools,
    /// the settings surface and deletion refuse are gated on — stays `settings`.
    fn bot_write_key(bot: &Bot) -> String {
        if bot.id == zeron_proto::SETTINGS_BOT_ID {
            Self::settings_row_key(&bot.device_id)
        } else {
            bot.id.clone()
        }
    }

    fn settings_row_key(device_id: &str) -> String {
        format!("{}@{}", zeron_proto::SETTINGS_BOT_ID, device_id)
    }

    /// The key this device's row for `id` lives under: the device-scoped key
    /// for the Settings bot, or the legacy plain `settings` row when it is this
    /// device's own (written before the row was scoped). `None` when this
    /// device has no such row.
    fn local_bot_row_key(&self, id: &str) -> Option<String> {
        if id != zeron_proto::SETTINGS_BOT_ID {
            return self.row_exists(KIND_BOTS, id).then(|| id.to_owned());
        }
        let scoped = Self::settings_row_key(self.settings_device_id());
        if self.row_exists(KIND_BOTS, &scoped) {
            return Some(scoped);
        }
        self.settings_row_is_local().then(|| id.to_owned())
    }

    /// Whether the unscoped plain `settings` row is this device's (the shape a
    /// registry written before the row was scoped has), so a boot can migrate
    /// it rather than hide it.
    fn settings_row_is_local(&self) -> bool {
        self.overlay_row(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID)
            .is_some_and(|row| {
                row.fields.get("deviceId").and_then(Value::as_str)
                    == Some(self.settings_device_id())
            })
    }

    /// Whether the document holds a built-in Settings row that is **not** this
    /// device's: another device's seed is in the shared registry, so a profile
    /// boot that has no row of its own is looking at a replaced row and must
    /// seed its own (rather than trusting a profile that merely has bots).
    pub fn has_foreign_settings_row(&self) -> bool {
        self.read_cached::<crate::workspace::RawBot, Bot>(KIND_BOTS, Bot::from)
            .into_iter()
            .any(|bot| {
                bot.id == zeron_proto::SETTINGS_BOT_ID
                    && bot.device_id != self.settings_device_id()
            })
    }

    fn bot_at(&self, key: &str) -> Result<Option<Bot>, DocError> {
        Ok(self
            .overlay_row(KIND_BOTS, key)
            .and_then(|row| row_to::<crate::workspace::RawBot>(&row))
            .map(Bot::from))
    }

    /// Move this device's unscoped `settings` row to its device-scoped key.
    /// Another device's plain row is left for its owner; a scoped row already
    /// here wins. Returns whether anything moved.
    pub fn migrate_local_settings_row(&mut self) -> Result<bool, DocError> {
        let scoped = Self::settings_row_key(self.settings_device_id());
        let scoped_exists = self.row_exists(KIND_BOTS, &scoped);
        if !self.settings_row_is_local() {
            return Ok(false);
        }
        if scoped_exists {
            // A previous boot already wrote ours: the plain row is a leftover.
            self.delete_row_ops(&[(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID)]);
            return Ok(true);
        }
        let Some(bot) = self.bot_at(zeron_proto::SETTINGS_BOT_ID)? else {
            return Ok(false);
        };
        self.upsert_bot(&bot)?;
        self.delete_row_ops(&[(KIND_BOTS, zeron_proto::SETTINGS_BOT_ID)]);
        Ok(true)
    }

    pub fn bot(&self, id: &str) -> Result<Option<Bot>, DocError> {
        let key = self.bot_row_key(id);
        if let Some(bot) = self.bot_at(&key)? {
            return Ok(Some(bot));
        }
        if id == zeron_proto::SETTINGS_BOT_ID && self.settings_row_is_local() {
            return self.bot_at(id);
        }
        Ok(None)
    }

    /// The row key a read of `id` starts at: the scoped Settings key, else the
    /// id itself.
    fn bot_row_key(&self, id: &str) -> String {
        if id == zeron_proto::SETTINGS_BOT_ID {
            Self::settings_row_key(self.settings_device_id())
        } else {
            id.to_owned()
        }
    }

    pub fn read_bots(&self) -> Result<Vec<Bot>, DocError> {
        let mut bots: Vec<Bot> =
            self.read_cached::<crate::workspace::RawBot, Bot>(KIND_BOTS, Bot::from);
        // Another device's Settings row is in the shared document (each device
        // seeds one under the same id): this device sees only its own.
        bots.retain(|bot| bot.id != zeron_proto::SETTINGS_BOT_ID);
        if let Some(settings) = self.bot(zeron_proto::SETTINGS_BOT_ID)? {
            bots.push(settings);
        }
        bots.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(bots)
    }

    /// The bot that names `chat_id` as its conversation, if one does — how a
    /// chat created *after* its bot row finds out it is a bot's own (nothing
    /// else re-applies that marker).
    pub fn bot_for_conversation(&self, chat_id: &str) -> Result<Option<Bot>, DocError> {
        Ok(self
            .read_bots()?
            .into_iter()
            .find(|bot| bot.conversation_chat_id.as_deref() == Some(chat_id)))
    }

    /// LWW display name. `false` when no such row.
    pub fn rename_bot(&mut self, id: &str, name: &str) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([("name", json!(name)), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    /// LWW profile description (issue #917). `None` clears it. `false` when
    /// no such row.
    pub fn set_bot_description(
        &mut self,
        id: &str,
        description: Option<&str>,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("description", opt_str(description)),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// LWW backend binding (harness + the model/effort the person pinned).
    /// `false` when no such row.
    pub fn set_bot_backend(&mut self, id: &str, binding: &BotBinding) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("backend", serde_json::to_value(binding)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The bot's one conversation. `false` when no such row.
    pub fn set_bot_conversation(&mut self, id: &str, chat_id: &str) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("conversationChatId", json!(chat_id)),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The projects a bot may work in, written whole (one list, LWW): linking
    /// and unlinking are the same write, so two devices editing at once end on
    /// one of their lists rather than on a merge neither chose. `false` when
    /// no such row.
    pub fn set_bot_projects(
        &mut self,
        id: &str,
        projects: &[BotProject],
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("projects", serde_json::to_value(projects)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The shared skills a bot may use, written whole (one list, LWW), like the
    /// projects: attaching and detaching are the same write, so two devices
    /// editing at once end on one of their lists. `false` when no such row.
    pub fn set_bot_skills(&mut self, id: &str, skills: &[String]) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("skills", serde_json::to_value(skills)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// This bot's own thread limits, written whole (issue #406): one write sets
    /// all three, so two devices editing at once end on one of their choices
    /// rather than on a merge neither made. `false` when no such row.
    pub fn set_bot_thread_limits(
        &mut self,
        id: &str,
        limits: &zeron_proto::BotThreadLimits,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("threadLimits", serde_json::to_value(limits)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The model binding and read-only capability of this bot's threads when
    /// they run as the bot itself (issue #639), written whole. `false` when no
    /// such row.
    pub fn set_bot_threads(
        &mut self,
        id: &str,
        threads: &zeron_proto::BotThreads,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("threads", serde_json::to_value(threads)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The dedicated model for this bot's judged workflow stages, written
    /// whole; `None` clears it so the reviewer/role resolution applies.
    /// `false` when no such row.
    pub fn set_bot_decision_model(
        &mut self,
        id: &str,
        model: Option<&BotBinding>,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                (
                    "decisionModel",
                    model.map(serde_json::to_value).transpose()?.unwrap_or(serde_json::Value::Null),
                ),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The model this bot's automatic chat titles use, written whole; `None`
    /// clears it so the device's title settings (then Auto) apply.
    pub fn set_bot_title_model(
        &mut self,
        id: &str,
        model: Option<&BotBinding>,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                (
                    "titleModel",
                    model.map(serde_json::to_value).transpose()?.unwrap_or(serde_json::Value::Null),
                ),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// What a message sent while this bot's turn runs does (issue #428),
    /// written whole: one field, and `None` hands the choice back to this
    /// device's setting. `false` when no such row.
    pub fn set_bot_send_mode(
        &mut self,
        id: &str,
        mode: Option<zeron_proto::SendMode>,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("sendMode", serde_json::to_value(mode)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The optional zeron tool categories this bot is offered (issue #659),
    /// written whole. `false` when no such row.
    pub fn set_bot_tool_profile(
        &mut self,
        id: &str,
        profile: &zeron_proto::BotToolProfile,
    ) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                (
                    "toolProfile",
                    if profile.is_default() {
                        Value::Null
                    } else {
                        serde_json::to_value(profile)?
                    },
                ),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The MCP servers a bot may use, written whole (one list, LWW). `false`
    /// when no such row.
    pub fn set_bot_mcp_servers(&mut self, id: &str, servers: &[String]) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([
                ("mcpServers", serde_json::to_value(servers)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// Where the bot's home directory is. `false` when no such row.
    pub fn set_bot_home(&mut self, id: &str, home: &str) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([("home", json!(home)), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    /// Archive (or unarchive) a bot: an archived bot steps aside from its turns
    /// (identity, `BOTS.md` and `MEMORY.md` are not put in front of the model),
    /// while its row, home directory and conversation stay. `false` when no
    /// such row.
    pub fn set_bot_archived(&mut self, id: &str, archived: bool) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        let at = match archived {
            true => json!(Self::now_ms()),
            false => Value::Null,
        };
        self.write(
            KIND_BOTS,
            &key,
            OpKind::Update,
            fields([("archivedAt", at), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    /// Tombstone the bot row. Its home directory and conversation are left
    /// alone (the engine owns their cleanup; a chat is never deleted by
    /// deleting a bot). `false` when it was already gone.
    pub fn delete_bot(&mut self, id: &str) -> Result<bool, DocError> {
        let Some(key) = self.local_bot_row_key(id) else {
            return Ok(false);
        };
        self.delete_row_ops(&[(KIND_BOTS, &key)]);
        Ok(true)
    }

    /// Move every stored legacy `worker` subbot row's model and read-only
    /// capability onto its bot's `threads` setting, then tombstone the row
    /// (issue #639). Idempotent: after the row is gone it does nothing, and a
    /// bot whose row already carries a `threads` field keeps it (a newer peer
    /// may have written it).
    ///
    /// A worker row's `model` was `{inheritParent, binding?}`. Inheriting the
    /// parent becomes `threads.model = None` (which follows `bot.backend`);
    /// an explicit binding becomes `Some(binding)`. A malformed row that
    /// refused its parent and named no binding cannot be represented by a
    /// binding option; it migrates to `None` with a warning rather than
    /// leaving the row as a phantom identity.
    /// Reclassify retired background inbox chats (`bot-inbox-<botId>`, or any
    /// row stored with `botChatKind = "background"`) as ordinary user-facing
    /// chats, preserving the row, transcript and child relationships (issue
    /// #699). Idempotent: once a row says `chat`, it is not touched again.
    pub fn migrate_retired_bot_background_chats(&mut self) -> usize {
        let mut legacy: Vec<String> = self
            .overlay_rows(KIND_CHATS)
            .into_iter()
            .filter(|row| !row.deleted)
            .filter(|row| {
                let kind = row.fields.get("botChatKind").and_then(Value::as_str);
                let legacy_id = row.id.starts_with("bot-inbox-");
                let has_bot = row
                    .fields
                    .get("botId")
                    .and_then(Value::as_str)
                    .is_some();
                has_bot
                    && (kind == Some("background")
                        || (legacy_id && matches!(kind, None | Some("background"))))
            })
            .map(|row| row.id)
            .collect();
        legacy.sort();
        let mut moved = 0;
        for id in legacy {
            self.write(
                KIND_CHATS,
                &id,
                OpKind::Update,
                fields([("botChatKind", json!("chat"))]),
            );
            moved += 1;
        }
        moved
    }

    pub fn migrate_worker_subbots(&mut self) -> usize {
        let mut worker_rows: Vec<(String, zeron_proto::Subbot)> = Vec::new();
        for row in self.overlay_rows(KIND_SUBBOTS) {
            if row.deleted {
                continue;
            }
            let Some(subbot) = row_to::<crate::workspace::RawSubbot>(&row)
                .map(zeron_proto::Subbot::from)
            else {
                continue;
            };
            if !subbot.is_worker() {
                continue;
            }
            worker_rows.push((row.id.clone(), subbot));
        }
        worker_rows.sort_by(|a, b| a.0.cmp(&b.0));
        let mut moved = 0usize;
        for (row_id, row) in worker_rows {
            let bot_id = row
                .owner_bot_id
                .clone()
                .or_else(|| {
                    row_id
                        .strip_suffix(zeron_proto::WORKER_ID_SEPARATOR)
                        .map(str::to_string)
                });
            let mut converted: Option<(String, zeron_proto::BotThreads)> = None;
            if let Some(bot_id) = bot_id.as_deref()
                && let Ok(Some(bot)) = self.bot(bot_id)
            {
                let has_threads = self
                    .local_bot_row_key(&bot.id)
                    .and_then(|key| self.overlay_row(KIND_BOTS, &key))
                    .is_some_and(|raw| raw.fields.contains_key("threads"));
                if !has_threads {
                    let model = if row.model.inherit_parent {
                        None
                    } else {
                        if row.model.binding.is_none() {
                            tracing::warn!(
                                bot = %bot.id,
                                "a legacy worker row refused its parent model and named none; migrating as inherit"
                            );
                        }
                        row.model.binding.clone()
                    };
                    converted = Some((
                        bot.id.clone(),
                        zeron_proto::BotThreads {
                            model,
                            read_only: row.read_only,
                        },
                    ));
                }
            }
            if let Some((bot_id, threads)) = converted {
                let _ = self.set_bot_threads(&bot_id, &threads);
            }
            // The row is no longer an identity: tombstone it so peers
            // converge on the bot row holding the setting.
            self.delete_row_ops(&[(KIND_SUBBOTS, row_id.as_str())]);
            moved += 1;
        }
        moved
    }

    // ── presets ─────────────────────────────────────────────────────────────

    /// One preset row by id, or `None`.
    pub fn preset(&self, id: &str) -> Result<Option<zeron_proto::Preset>, DocError> {
        Ok(self
            .overlay_row(KIND_PRESETS, id)
            .and_then(|row| row_to::<crate::workspace::RawPreset>(&row))
            .map(zeron_proto::Preset::from))
    }

    /// Every live preset, bundled ones first, then by name and id.
    pub fn read_presets(&self) -> Result<Vec<zeron_proto::Preset>, DocError> {
        let mut presets: Vec<zeron_proto::Preset> =
            self.read_cached::<crate::workspace::RawPreset, zeron_proto::Preset>(
                KIND_PRESETS,
                zeron_proto::Preset::from,
            );
        presets.sort_by(|a, b| {
            b.bundled
                .cmp(&a.bundled)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(presets)
    }

    /// Create or replace a preset row. Whole-row semantics: a field cleared on
    /// the value is cleared on the row too.
    pub fn upsert_preset(&mut self, preset: &zeron_proto::Preset) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(preset.id)),
            ("name", json!(preset.name)),
            ("description", opt_str(preset.description.as_deref())),
            ("backend", serde_json::to_value(&preset.backend)?),
            ("threads", serde_json::to_value(&preset.threads)?),
            (
                "toolProfile",
                preset
                    .tool_profile
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?
                    .unwrap_or(Value::Null),
            ),
            ("roles", serde_json::to_value(&preset.roles)?),
            ("bundled", json!(preset.bundled)),
            ("createdAt", json!(preset.created_at.timestamp_millis())),
            ("updatedAt", opt_ms(preset.updated_at)),
        ]);
        self.write(KIND_PRESETS, &preset.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// Tombstone a preset row. `false` when it was already gone.
    pub fn delete_preset(&mut self, id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_PRESETS, id) {
            return Ok(false);
        }
        self.delete_row_ops(&[(KIND_PRESETS, id)]);
        Ok(true)
    }

    /// Seed the engine-bundled presets into a workspace that has never had
    /// them. Idempotent: an existing row (or its tombstone) is left alone.
    pub fn seed_bundled_presets(&mut self) -> Result<usize, DocError> {
        let mut seeded = 0;
        for preset in zeron_proto::bundled_presets(Utc::now()) {
            if self
                .overlay_row_or_tombstone(KIND_PRESETS, &preset.id)
                .is_some()
            {
                continue;
            }
            self.upsert_preset(&preset)?;
            seeded += 1;
        }
        Ok(seeded)
    }

    // ── subbots ─────────────────────────────────────────────────────────────

    /// Create or replace a subbot's row (ADR 0046). Its *content* is not here:
    /// the row points at the home directory, whose `BOTS.md` / `MEMORY.md` are
    /// plain files on the owning device.
    pub fn upsert_subbot(&mut self, subbot: &zeron_proto::Subbot) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(subbot.id)),
            ("name", json!(subbot.name)),
            ("description", opt_str(subbot.description.as_deref())),
            ("scope", json!(subbot.scope.as_str())),
            ("ownerBotId", opt_str(subbot.owner_bot_id.as_deref())),
            ("deviceId", json!(subbot.device_id)),
            ("home", opt_str(subbot.home.as_deref())),
            ("model", serde_json::to_value(&subbot.model)?),
            ("memory", json!(subbot.memory.as_str())),
            // Whole, empty lists included: an upsert re-asserts the row, so a
            // subbot with nothing attached does not keep an old peer's list.
            ("skills", serde_json::to_value(&subbot.skills)?),
            ("mcpServers", serde_json::to_value(&subbot.mcp_servers)?),
            ("readOnly", json!(subbot.read_only)),
            ("createdAt", json!(subbot.created_at.timestamp_millis())),
            ("updatedAt", opt_ms(subbot.updated_at)),
            ("doneAt", opt_ms(subbot.done_at)),
        ]);
        self.write(KIND_SUBBOTS, &subbot.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    pub fn subbot(&self, id: &str) -> Result<Option<zeron_proto::Subbot>, DocError> {
        Ok(self
            .overlay_row(KIND_SUBBOTS, id)
            .and_then(|row| row_to::<crate::workspace::RawSubbot>(&row))
            .map(zeron_proto::Subbot::from))
    }

    pub fn read_subbots(&self) -> Result<Vec<zeron_proto::Subbot>, DocError> {
        let mut subbots: Vec<zeron_proto::Subbot> = self
            .read_cached::<crate::workspace::RawSubbot, zeron_proto::Subbot>(
                KIND_SUBBOTS,
                zeron_proto::Subbot::from,
            );
        subbots.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(subbots)
    }

    /// LWW display name. `false` when no such row.
    pub fn rename_subbot(&mut self, id: &str, name: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([("name", json!(name)), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    /// What the subbot is for, in the person's words — the line a parent bot
    /// reads beside its name (issue #452). `None` takes the description away.
    /// `false` when no such row.
    pub fn set_subbot_description(
        &mut self,
        id: &str,
        description: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([
                ("description", opt_str(description)),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The subbot's model configuration, written whole (inherit-parent plus the
    /// binding it runs when it does not). `false` when no such row.
    pub fn set_subbot_model(
        &mut self,
        id: &str,
        model: &zeron_proto::SubbotModel,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([
                ("model", serde_json::to_value(model)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The shared skills a subbot may use, written whole (one list, LWW).
    /// `false` when no such row.
    /// What it remembers between tasks (ADR 0046, amendment 2026-12-03):
    /// `inherit` (the parent bot's), `own` (its own, craft plus per-bot site
    /// knowledge) or `off` (nothing — each task judged from its evidence).
    pub fn set_subbot_memory(
        &mut self,
        id: &str,
        memory: zeron_proto::SubbotMemory,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([("memory", json!(memory.as_str()))]),
        );
        Ok(true)
    }

    pub fn set_subbot_skills(&mut self, id: &str, skills: &[String]) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([
                ("skills", serde_json::to_value(skills)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The MCP servers a subbot may use, written whole (one list, LWW). `false`
    /// when no such row.
    pub fn set_subbot_mcp_servers(
        &mut self,
        id: &str,
        servers: &[String],
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([
                ("mcpServers", serde_json::to_value(servers)?),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// The subbot's capability flag (read-only runs), written alone. `false`
    /// when no such row.
    pub fn set_subbot_read_only(&mut self, id: &str, read_only: bool) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([
                ("readOnly", json!(read_only)),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(true)
    }

    /// Where the subbot's home directory is. `false` when no such row.
    pub fn set_subbot_home(&mut self, id: &str, home: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([("home", json!(home)), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    /// Retire (or bring back) a subbot: a done subbot keeps its row, its home
    /// and its memory as reference, and a run that names it is refused by name.
    /// `false` when no such row.
    pub fn set_subbot_done(&mut self, id: &str, done: bool) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SUBBOTS, id) {
            return Ok(false);
        }
        let at = match done {
            true => json!(Self::now_ms()),
            false => Value::Null,
        };
        self.write(
            KIND_SUBBOTS,
            id,
            OpKind::Update,
            fields([("doneAt", at), ("updatedAt", json!(Self::now_ms()))]),
        );
        Ok(true)
    }

    // ── spaces ──────────────────────────────────────────────────────────────

    pub fn upsert_space(&mut self, space: &Space) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(space.id)),
            ("deviceId", json!(space.device_id)),
            ("path", json!(space.path)),
            ("name", opt_str(space.name.as_deref())),
            ("gitDetected", json!(space.git_detected)),
            ("gitCheckedAt", opt_ms(space.git_checked_at)),
            ("checkoutId", opt_str(space.checkout_id.as_deref())),
            ("repositoryId", opt_str(space.repository_id.as_deref())),
            ("githubRepo", opt_str(space.github_repo.as_deref())),
            (
                "createdByChatId",
                opt_str(space.created_by_chat_id.as_deref()),
            ),
            ("createdAt", json!(space.created_at.timestamp_millis())),
        ]);
        // (Its icon only when it has one: an upsert never clears a picture
        // set meanwhile from another device.)
        let mut set = set;
        if let Some(icon) = &space.icon {
            set.insert("icon".into(), json!(icon));
        }
        self.write(KIND_SPACES, &space.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// A Space as it reads: its repository's name and icon over its own
    /// (`repository_looks`). Sets of those two go through `rename_space` and
    /// `set_space_icon`; never write a value read here back with `upsert_space`.
    pub fn space(&self, space_id: &str) -> Result<Option<Space>, DocError> {
        Ok(self.space_with_look(space_id))
    }

    pub fn read_spaces(&self) -> Result<Vec<Space>, DocError> {
        Ok(self.spaces_with_looks())
    }

    /// LWW display-name set from any device, for every copy of its repository;
    /// `None` clears back to the derived name (basename of path). `false` when
    /// no such row.
    pub fn rename_space(&mut self, space_id: &str, name: Option<&str>) -> Result<bool, DocError> {
        Ok(self.write_look_field(space_id, "name", opt_str(name)))
    }

    /// LWW picture set from any device, for every copy of its repository, whole
    /// (emoji, image and hue in one field); `None` clears back to the default
    /// tile. `false` when no row.
    pub fn set_space_icon(
        &mut self,
        space_id: &str,
        icon: Option<&zeron_proto::SpaceIcon>,
    ) -> Result<bool, DocError> {
        let value = icon.map_or(Value::Null, |icon| json!(icon));
        Ok(self.write_look_field(space_id, "icon", value))
    }

    /// Owner-stamped git presence for the space folder (ownership is asserted
    /// by the engine layer, this is mechanism only).
    pub fn set_space_git(
        &mut self,
        space_id: &str,
        detected: bool,
        checkout_id: Option<&str>,
        repository_id: Option<&str>,
        github_repo: Option<&str>,
        checked_at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SPACES, space_id) {
            return Ok(false);
        }
        self.write(
            KIND_SPACES,
            space_id,
            OpKind::Update,
            fields([
                ("gitDetected", json!(detected)),
                ("checkoutId", opt_str(checkout_id)),
                ("repositoryId", opt_str(repository_id)),
                ("githubRepo", opt_str(github_repo)),
                ("gitCheckedAt", json!(checked_at.timestamp_millis())),
            ]),
        );
        Ok(true)
    }

    /// Hard-delete a space and cascade to its chats: one batch tombstones the
    /// space row and every chat/session row whose `spaceId` matches — the
    /// server applies the batch atomically. Returns the removed chat ids so
    /// the engine can drop local state.
    pub fn delete_space(&mut self, space_id: &str) -> Result<DeletedSpace, DocError> {
        let existed = self.row_exists(KIND_SPACES, space_id);
        let chat_ids: Vec<String> = self
            .read_chats()?
            .into_iter()
            .filter(|c| c.space_id.as_deref() == Some(space_id))
            .map(|c| c.id)
            .collect();
        let mut keys: Vec<(&str, &str)> = Vec::with_capacity(chat_ids.len() * 2 + 1);
        for chat_id in &chat_ids {
            keys.push((KIND_CHATS, chat_id));
            keys.push((KIND_SESSIONS, chat_id));
        }
        keys.push((KIND_SPACES, space_id));
        self.delete_row_ops(&keys);
        Ok(DeletedSpace { existed, chat_ids })
    }

    // ── chats ───────────────────────────────────────────────────────────────

    pub fn upsert_chat(&mut self, chat: &Chat) -> Result<(), DocError> {
        let config = match &chat.config {
            Some(config) => serde_json::to_value(config)?,
            None => Value::Null,
        };
        let set = fields([
            ("id", json!(chat.id)),
            ("deviceId", json!(chat.device_id)),
            ("title", opt_str(chat.title.as_deref())),
            ("summary", opt_str(chat.summary.as_deref())),
            ("archived", json!(chat.archived)),
            ("cwd", opt_str(chat.cwd.as_deref())),
            ("branch", opt_str(chat.branch.as_deref())),
            ("checkoutId", opt_str(chat.checkout_id.as_deref())),
            (
                "sourceContext",
                chat.source_context
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?
                    .unwrap_or(Value::Null),
            ),
            ("config", config),
            (
                "lastMessagePreview",
                opt_str(chat.last_message_preview.as_deref()),
            ),
            ("lastMessageAt", opt_ms(chat.last_message_at)),
            ("createdAt", json!(chat.created_at.timestamp_millis())),
            (
                "harnessSessionId",
                opt_str(chat.harness_session_id.as_deref()),
            ),
            (
                "harnessSessionCwd",
                opt_str(chat.harness_session_cwd.as_deref()),
            ),
            (
                "harnessSessionHarness",
                opt_str(chat.harness_session_harness.as_deref()),
            ),
            ("spaceId", opt_str(chat.space_id.as_deref())),
            ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
            ("lastSeenAt", opt_ms(chat.last_seen_at)),
            ("unreadCount", json!(chat.unread_count)),
            ("unreadFrom", opt_str(chat.unread_from.as_deref())),
            (
                "roomGen",
                chat.room_gen.map(|g| json!(g)).unwrap_or(Value::Null),
            ),
            ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
            (
                "childKind",
                opt_str(chat.child_kind.map(zeron_proto::ChildKind::as_str)),
            ),
            ("botId", opt_str(chat.bot_id.as_deref())),
            (
                "botChatKind",
                opt_str(chat.bot_chat_kind.map(zeron_proto::BotChatKind::as_str)),
            ),
            ("subbotId", opt_str(chat.subbot_id.as_deref())),
            // (Its own field, so a rename and a placeholder write are each
            // their own last write — issue #225.)
            ("titleAuto", json!(chat.title_auto)),
            (
                "createdByChatId",
                opt_str(chat.created_by_chat_id.as_deref()),
            ),
            ("participants", json!(chat.participants)),
        ]);
        self.write(KIND_CHATS, &chat.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// Replace a chat's room participants (issue #917, Unit 1): written as
    /// its own field so it never clobbers another device's title or config.
    pub fn set_chat_participants(
        &mut self,
        chat_id: &str,
        participants: &[zeron_proto::RoomParticipant],
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("participants", json!(participants))]),
        );
        Ok(true)
    }

    /// Join an invited participant on its first speech, atomically against the
    /// current row (issue #917): two actors finishing together must not write
    /// stale whole-participant arrays over each other. Returns the joined
    /// participant's display name when the row flipped from `invited`.
    pub fn join_chat_participant(
        &mut self,
        chat_id: &str,
        bot_id: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<String>, DocError> {
        let Some(mut chat) = self.chat(chat_id)? else {
            return Ok(None);
        };
        let Some(participant) = chat
            .participants
            .iter_mut()
            .find(|participant| participant.bot_id == bot_id)
        else {
            return Ok(None);
        };
        if !participant.join(at) {
            return Ok(None);
        }
        let name = zeron_proto::room::participant_name(participant).to_string();
        let participants = chat.participants;
        self.set_chat_participants(chat_id, &participants)?;
        Ok(Some(name))
    }

    /// Promote a legacy collaboration chat to a top-level room (issue #917,
    /// Unit 3): its `parentChatId` and `childKind` are cleared, and the host
    /// conversation it came from is kept as `createdByChatId` provenance when
    /// no provenance is recorded yet.
    pub fn promote_chat_to_room(
        &mut self,
        chat_id: &str,
        provenance_chat_id: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        let mut set = fields([
            ("parentChatId", Value::Null),
            ("childKind", Value::Null),
        ]);
        if let Some(provenance) = provenance_chat_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            set.insert("createdByChatId".into(), json!(provenance));
        }
        self.write(KIND_CHATS, chat_id, OpKind::Update, set);
        Ok(true)
    }

    /// Migrate legacy chats, bot chats, collaboration child chats and thread
    /// parent links into the room model (issue #917, Unit 6).
    ///
    /// One-way and idempotent: a row already carrying participants, a plain
    /// chat with no bot, and a thread that already hangs off a top-level room
    /// are left alone, so a second boot writes nothing. Existing ids, titles,
    /// transcripts, archive state, folders and task links are not touched; a
    /// bot-owned user-facing chat gains its owner as an explicit member (the
    /// legacy `botId` stays readable as provenance), a collaboration child
    /// without a ledger row is promoted to a top-level room, and a thread whose
    /// parent is itself a child is re-pointed to the top-level room above it.
    /// Returns how many chat rows were changed by this pass.
    pub fn migrate_chats_to_rooms(&mut self) -> usize {
        let chats = self.read_chats().unwrap_or_default();
        if chats.is_empty() {
            return 0;
        }
        let bots: HashMap<String, String> = self
            .read_bots()
            .unwrap_or_default()
            .into_iter()
            .map(|bot| {
                let name = bot.name.trim().to_string();
                let name = if name.is_empty() { bot.id.clone() } else { name };
                (bot.id, name)
            })
            .collect();
        let bot_name = |id: &str| -> String {
            bots.get(id).cloned().unwrap_or_else(|| id.to_string())
        };

        // The top-level room a chat belongs under: itself when it is already
        // top-level, else the nearest non-child ancestor. A missing or cyclic
        // chain stops at the last existing chat.
        let room_of = |chat_id: &str| -> Option<String> {
            let by_id: HashMap<&str, &Chat> =
                chats.iter().map(|chat| (chat.id.as_str(), chat)).collect();
            let mut current = by_id.get(chat_id).copied()?;
            let mut hops = 0;
            while let Some(parent) = current.parent_chat_id.as_deref() {
                hops += 1;
                if hops > 64 {
                    break;
                }
                match by_id.get(parent).copied() {
                    Some(next) => {
                        current = next;
                        // A collaboration child is promoted to a top-level
                        // room by this same pass, so a thread under it belongs
                        // to that room, not to the old host above it.
                        if current.child_kind == Some(zeron_proto::ChildKind::Collaboration) {
                            break;
                        }
                    }
                    None => break,
                }
            }
            Some(current.id.clone())
        };

        let mut changes: Vec<(String, BTreeMap<String, Value>)> = Vec::new();
        for chat in &chats {
            if chat.child_kind == Some(zeron_proto::ChildKind::Collaboration) {
                let mut participants = chat.participants.clone();
                if participants.is_empty()
                    && let Some(bot_id) = chat.bot_id.as_deref()
                {
                    participants.push(zeron_proto::RoomParticipant {
                        bot_id: bot_id.to_string(),
                        name: bot_name(bot_id),
                        status: zeron_proto::ParticipantStatus::Member,
                        invited_by: None,
                        invited_at: chat.created_at,
                        joined_at: Some(chat.created_at),
                        left_at: None,
                        left_reason: None,
                    });
                }
                let mut set = fields([
                    ("parentChatId", Value::Null),
                    ("childKind", Value::Null),
                ]);
                if !participants.is_empty() && chat.participants.is_empty() {
                    match serde_json::to_value(&participants) {
                        Ok(value) => {
                            set.insert("participants".into(), value);
                        }
                        Err(_) => continue,
                    }
                }
                if chat.created_by_chat_id.is_none()
                    && let Some(parent) = chat.parent_chat_id.as_deref()
                {
                    set.insert("createdByChatId".into(), json!(parent));
                }
                changes.push((chat.id.clone(), set));
                continue;
            }

            if chat.parent_chat_id.is_some() {
                // A thread (subagent, side or bot worker) stays a thread, but
                // its parent is the top-level room above it.
                if let Some(room) = room_of(&chat.id)
                    && Some(room.as_str()) != chat.parent_chat_id.as_deref()
                {
                    changes.push((
                        chat.id.clone(),
                        fields([("parentChatId", json!(room))]),
                    ));
                }
                continue;
            }

            let Some(bot_id) = chat.bot_id.as_deref() else {
                continue; // a plain chat is already a room with no bots
            };
            let is_thread = chat.bot_chat_kind == Some(zeron_proto::BotChatKind::Thread)
                || matches!(
                    chat.child_kind,
                    Some(zeron_proto::ChildKind::Subagent | zeron_proto::ChildKind::Side)
                )
                || zeron_proto::voice::is_orchestrator_chat(&chat.id);
            if is_thread || !chat.participants.is_empty() {
                continue;
            }
            let participant = zeron_proto::RoomParticipant {
                bot_id: bot_id.to_string(),
                name: bot_name(bot_id),
                status: zeron_proto::ParticipantStatus::Member,
                invited_by: None,
                invited_at: chat.created_at,
                joined_at: Some(chat.created_at),
                left_at: None,
                left_reason: None,
            };
            let mut set = match serde_json::to_value(vec![participant]) {
                Ok(value) => fields([("participants", value)]),
                Err(_) => continue,
            };
            if chat.bot_chat_kind.is_none() {
                set.insert("botChatKind".into(), json!("chat"));
            }
            changes.push((chat.id.clone(), set));
        }

        for (chat_id, set) in &changes {
            self.write(KIND_CHATS, chat_id, OpKind::Update, set.clone());
        }
        changes.len()
    }

    /// Claim-on-first-command row: ONLY the fields the claim actually knows
    /// (identity, cwd, space). Absent fields carry no clocked write, so the
    /// real `createChat` upsert — racing behind on the registry channel with
    /// older clocks — still lands its `config`/`title` under per-field LWW
    /// instead of losing them to `Null` deletes.
    ///
    /// `bot_id` is the bot whose main conversation this chat is, when one
    /// names it: the claim is the chat's first row, and the identity (the
    /// bot's, its home, its MCP surface) is read off the row, so it has to be
    /// there from the first write — the `createChat` that may still land
    /// afterwards only confirms it.
    pub fn claim_chat(
        &mut self,
        chat_id: &str,
        cwd: Option<&str>,
        space_id: Option<&str>,
        bot_id: Option<&str>,
        created_at: DateTime<Utc>,
    ) {
        let mut set = fields([
            ("id", json!(chat_id)),
            ("deviceId", json!(self.device_id())),
            ("createdAt", json!(created_at.timestamp_millis())),
        ]);
        if let Some(cwd) = cwd {
            set.insert("cwd".into(), json!(cwd));
        }
        if let Some(space_id) = space_id {
            set.insert("spaceId".into(), json!(space_id));
        }
        if let Some(bot_id) = bot_id {
            // (A bot's main conversation is a user-facing chat of it — the
            // one rule `Chat::is_bot_user_chat` reads, from its first row.)
            set.insert("botId".into(), json!(bot_id));
            set.insert(
                "botChatKind".into(),
                json!(zeron_proto::BotChatKind::Chat.as_str()),
            );
        }
        self.write(KIND_CHATS, chat_id, OpKind::Upsert, set);
    }

    /// Synced seen marker (LWW) with a monotonic guard: no write when the
    /// stored stamp is already >= `at` and there is no manual unread marker
    /// to clear.
    pub fn set_chat_seen(&mut self, chat_id: &str, at: DateTime<Utc>) -> Result<bool, DocError> {
        let Some(row) = self.overlay_row(KIND_CHATS, chat_id) else {
            return Ok(false);
        };
        let current = row.fields.get("lastSeenAt").and_then(Value::as_i64);
        let unread_count = row.fields.get("unreadCount").and_then(Value::as_u64).unwrap_or(0);
        let unread_from = row
            .fields
            .get("unreadFrom")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if current.is_some_and(|ms| ms >= at.timestamp_millis()) && unread_count == 0 && !unread_from {
            return Ok(true);
        }
        let next_seen = current.map_or(at.timestamp_millis(), |ms| ms.max(at.timestamp_millis()));
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            // (Reading it clears its unread count and any manual unread
            // boundary everywhere: the count is the host engine's, and the
            // mark that resets it rides the same write, so no device keeps a
            // stale numeral or separator.)
            fields([
                ("lastSeenAt", json!(next_seen)),
                ("unreadCount", json!(0)),
                ("unreadFrom", Value::Null),
            ]),
        );
        Ok(true)
    }

    /// The host engine's unread count for a chat: how many of its messages the
    /// person has not read ([`Chat::unread_count`]). Only the engine holding
    /// the transcript writes it. `false` when no such row, or the stored count
    /// is already this one.
    pub fn set_chat_unread(&mut self, chat_id: &str, count: u32) -> Result<bool, DocError> {
        let Some(row) = self.overlay_row(KIND_CHATS, chat_id) else {
            return Ok(false);
        };
        let current = row.fields.get("unreadCount").and_then(Value::as_u64);
        if current == Some(u64::from(count)) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("unreadCount", json!(count))]),
        );
        Ok(true)
    }

    /// Mark a chat unread from one transcript entry: its host engine counted
    /// the assistant replies from `message_id` onward. `message_id` is `None`
    /// to clear a manual marker without marking the chat seen.
    pub fn set_chat_unread_from(
        &mut self,
        chat_id: &str,
        message_id: Option<&str>,
        count: u32,
    ) -> Result<bool, DocError> {
        let Some(row) = self.overlay_row(KIND_CHATS, chat_id) else {
            return Ok(false);
        };
        let current_count = row.fields.get("unreadCount").and_then(Value::as_u64);
        let current_from = row.fields.get("unreadFrom").and_then(Value::as_str);
        if current_count == Some(u64::from(count)) && current_from == message_id {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([
                ("unreadCount", json!(count)),
                ("unreadFrom", opt_str(message_id)),
            ]),
        );
        Ok(true)
    }

    /// A chat put to sleep until `until` (`None`: woken, its sleep cleared).
    /// Each field is its own last write, so a sleep set on one device and an
    /// early wake on another both land. `false` when no such row.
    pub fn set_chat_sleep(
        &mut self,
        chat_id: &str,
        until: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([
                ("sleepUntil", json!(until.map(|t| t.timestamp_millis()))),
                ("sleptAt", json!(until.map(|_| at.timestamp_millis()))),
                ("sleepWokeAt", Value::Null),
            ]),
        );
        Ok(true)
    }

    /// A sleeping chat woken early by its host (it asked for the person, or
    /// failed): stamped once, so the first wake is the one shown. `false`
    /// when it isn't asleep (no row, no sleep, its time passed, or woken
    /// already).
    pub fn wake_chat(&mut self, chat_id: &str, at: DateTime<Utc>) -> Result<bool, DocError> {
        let Some(sleep) = self.chat(chat_id)?.and_then(|c| c.sleep) else {
            return Ok(false);
        };
        if sleep.woke_at.is_some() || sleep.until <= at {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("sleepWokeAt", json!(at.timestamp_millis()))]),
        );
        Ok(true)
    }

    /// Mark a chat as a bot's conversation (`botId`). `false` when no such row.
    pub fn set_chat_bot(&mut self, chat_id: &str, bot_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("botId", json!(bot_id))]),
        );
        Ok(true)
    }

    /// Record what a bot's chat is to its bot (`botChatKind`): a user-facing
    /// conversation, or an execution thread it started. `false` when no such
    /// row.
    pub fn set_chat_bot_kind(
        &mut self,
        chat_id: &str,
        kind: zeron_proto::BotChatKind,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("botChatKind", json!(kind.as_str()))]),
        );
        Ok(true)
    }

    /// Record which chat's bot opened a chat for itself (issue #455):
    /// engine-stamped provenance, so the person can read who made a new
    /// top-level conversation. `false` when no such row.
    pub fn set_chat_created_by(
        &mut self,
        chat_id: &str,
        created_by: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("createdByChatId", opt_str(created_by))]),
        );
        Ok(true)
    }

    /// Record the subbot a chat runs as (ADR 0046). `None` clears it back to the
    /// bot's default `worker` — what an unconfigured bot's threads already are.
    /// `false` when no such row.
    pub fn set_chat_subbot(
        &mut self,
        chat_id: &str,
        subbot_id: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("subbotId", opt_str(subbot_id))]),
        );
        Ok(true)
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<Chat>, DocError> {
        Ok(self
            .overlay_row(KIND_CHATS, chat_id)
            .and_then(|row| row_to::<crate::workspace::RawChat>(&row))
            .map(Chat::from))
    }

    /// Whether `chat_id`'s row has recorded its parent: `createChat` writes
    /// `parentChatId` either way (a null for none), a claimed row
    /// ([`Self::claim_chat`]) doesn't.
    pub fn chat_parent_recorded(&self, chat_id: &str) -> bool {
        self.overlay_row(KIND_CHATS, chat_id)
            .is_some_and(|row| row.clocks.contains_key("parentChatId"))
    }

    pub fn read_chats(&self) -> Result<Vec<Chat>, DocError> {
        let mut chats: Vec<Chat> =
            self.read_cached::<crate::workspace::RawChat, Chat>(KIND_CHATS, Chat::from);
        chats.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(chats)
    }

    pub fn rename_chat(&mut self, chat_id: &str, title: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            // (A person's or explicit name settles what the chat is called:
            // the auto-titler leaves it alone, issues #225 and #741.)
            fields([("title", json!(title)), ("titleAuto", json!(false))]),
        );
        Ok(true)
    }

    /// Put a chat back to having no name at all — no title and no engine mark
    /// (issue #267: a rename to empty is no name, not a name of nothing). The
    /// row then reads as an untitled chat again, and the auto-titler may name
    /// it from its content. `false` when no such row.
    pub fn clear_chat_title(&mut self, chat_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("title", Value::Null), ("titleAuto", Value::Null)]),
        );
        Ok(true)
    }

    /// Name a chat with the engine's own title — its placeholder ("Ada 2"),
    /// an AI summary, or a fallback excerpt — marked so the auto-titler may
    /// upgrade or update it later (issues #225 and #741). A person's rename
    /// ([`Self::rename_chat`]) clears the mark.
    pub fn rename_chat_auto(&mut self, chat_id: &str, title: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("title", json!(title)), ("titleAuto", json!(true))]),
        );
        Ok(true)
    }

    /// Record the auto-titler's short chat summary (issue #796). Its own
    /// field and its own last write, so a person's rename never erases it and
    /// a later summary never touches the title. `None` clears it.
    pub fn set_chat_summary(
        &mut self,
        chat_id: &str,
        summary: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("summary", opt_str(summary))]),
        );
        Ok(true)
    }

    /// Record the number a bot's chat was made with ("Ada 2", issue #225), so a
    /// rename to empty puts that same number back rather than the bot's current
    /// count (issue #267). Its own field, its own last write: a person's name
    /// or the auto-titler's leaves it where it is.
    pub fn set_chat_bot_number(&mut self, chat_id: &str, number: u32) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("botChatNumber", json!(number))]),
        );
        Ok(true)
    }

    pub fn set_chat_archived(&mut self, chat_id: &str, archived: bool) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("archived", json!(archived))]),
        );
        Ok(true)
    }

    /// The chat's activity times, and nothing else on its row.
    pub fn set_chat_activity(
        &mut self,
        chat_id: &str,
        last_message_at: Option<i64>,
        created_at: Option<i64>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        let mut set = BTreeMap::new();
        if let Some(ms) = last_message_at {
            set.insert("lastMessageAt".to_string(), json!(ms));
        }
        if let Some(ms) = created_at {
            set.insert("createdAt".to_string(), json!(ms));
        }
        if !set.is_empty() {
            self.write(KIND_CHATS, chat_id, OpKind::Update, set);
        }
        Ok(true)
    }

    /// Re-home a chat, and nothing else on its row.
    pub fn set_chat_host(&mut self, chat_id: &str, device_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("deviceId", json!(device_id))]),
        );
        Ok(true)
    }

    /// Flip the chat's sync room generation (docs/chat2-sync.md M2). The
    /// host calls this in the same breath as seeding the chat2 checkpoint;
    /// LWW per-field like every registry write, so the flip is per-chat and
    /// instantly revertible by writing 1 back.
    pub fn set_chat_room_gen(&mut self, chat_id: &str, room_gen: u32) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("roomGen", json!(room_gen))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_branch(&mut self, chat_id: &str, branch: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("branch", json!(branch))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_source_context(
        &mut self,
        chat_id: &str,
        context: &zeron_proto::ConversationSourceContext,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        // Captured before every fresh dispatch: unchanged unless the
        // checkout moved. `observedAt` alone moving is not a change (nothing
        // reads it back).
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([
                ("sourceContext", serde_json::to_value(context)?),
                ("branch", json!(context.branch)),
                ("checkoutId", json!(context.checkout_id)),
            ]),
            |key, now, next| {
                if key != "sourceContext" {
                    return now == next;
                }
                let observed = |value: &Value| {
                    let mut value = value.clone();
                    if let Some(map) = value.as_object_mut() {
                        map.remove("observedAt");
                    }
                    value
                };
                observed(now) == observed(next)
            },
        );
        Ok(true)
    }

    /// Retarget the chat onto another folder — the mid-session "switch to an
    /// existing worktree" move. Harness resume is cwd-scoped, so the next run
    /// in the new folder starts a fresh harness conversation by design.
    pub fn set_chat_cwd(&mut self, chat_id: &str, cwd: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("cwd", json!(cwd))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_checkout(
        &mut self,
        chat_id: &str,
        checkout_id: &str,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("checkoutId", json!(checkout_id))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_config(
        &mut self,
        chat_id: &str,
        config: &ChatConfig,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        let value = serde_json::to_value(config)?;
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("config", value)]),
        );
        Ok(true)
    }

    /// Host-side resume continuity. An empty `session_id` is the explicit
    /// "do not resume" tombstone written after a harness rejects a resume.
    pub fn set_chat_harness_session(
        &mut self,
        chat_id: &str,
        session_id: &str,
        cwd: &str,
        harness: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        // Stamped at every SessionStarted and Done, while one session
        // usually spans many turns.
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([
                ("harnessSessionId", json!(session_id)),
                ("harnessSessionCwd", json!(cwd)),
                ("harnessSessionHarness", opt_str(harness)),
            ]),
            same_value,
        );
        Ok(true)
    }

    /// Host-side sidebar freshness: preview + timestamp of the latest message.
    pub fn set_chat_last_message(
        &mut self,
        chat_id: &str,
        preview: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([
                ("lastMessagePreview", json!(preview)),
                ("lastMessageAt", json!(at.timestamp_millis())),
            ]),
        );
        Ok(true)
    }

    /// Move a chat row (and its session-status row, and the child rows that
    /// name it as parent) to a new id, preserving its content and fields. The
    /// per-chat session doc is moved by the caller's docs store. `false` when
    /// the source is missing or the destination already exists.
    pub fn rekey_chat(&mut self, old_id: &str, new_id: &str) -> Result<bool, DocError> {
        if old_id == new_id || self.row_exists(KIND_CHATS, new_id) {
            return Ok(false);
        }
        let Some(mut chat) = self.chat(old_id)? else {
            return Ok(false);
        };
        let sessions = self.read_sessions()?;
        let session = sessions.into_iter().find(|row| row.chat_id == old_id);
        let children: Vec<Chat> = self
            .read_chats()?
            .into_iter()
            .filter(|row| row.parent_chat_id.as_deref() == Some(old_id))
            .collect();
        chat.id = new_id.to_owned();
        self.upsert_chat(&chat)?;
        self.delete_chat(old_id)?;
        if let Some(mut session) = session {
            session.chat_id = new_id.to_owned();
            self.upsert_session(&session)?;
        }
        for mut child in children {
            child.parent_chat_id = Some(new_id.to_owned());
            self.upsert_chat(&child)?;
        }
        Ok(true)
    }

    /// Tombstone: delete the chat row (and its session-status row). The
    /// per-chat session doc remains — this removes the index entry only.
    pub fn delete_chat(&mut self, chat_id: &str) -> Result<bool, DocError> {
        let existed = self.row_exists(KIND_CHATS, chat_id);
        self.delete_row_ops(&[(KIND_CHATS, chat_id), (KIND_SESSIONS, chat_id)]);
        Ok(existed)
    }

    // ── sessions ────────────────────────────────────────────────────────────

    /// Upsert a session-status row (writer discipline: each device writes only
    /// its own runs' rows). Staleness is checked client-side via `updatedAt`.
    pub fn upsert_session(&mut self, session: &Session) -> Result<(), DocError> {
        self.upsert_session_at(&session.row_key(), session)
    }

    /// [`Self::upsert_session`] under an explicit row key for a room actor's
    /// own session row (issue #917).
    pub fn upsert_session_at(&mut self, key: &str, session: &Session) -> Result<(), DocError> {
        let set = fields([
            ("chatId", json!(session.chat_id)),
            ("deviceId", json!(session.device_id)),
            ("actorBotId", json!(session.actor_bot_id)),
            ("status", serde_json::to_value(session.status)?),
            ("lastCompletedTurn", json!(session.last_completed_turn)),
            ("lastTurnOutcome", json!(session.last_turn_outcome)),
            (
                "terminalActivity",
                serde_json::to_value(&session.terminal_activity)?,
            ),
            ("startedAt", opt_ms(session.started_at)),
            ("updatedAt", json!(session.updated_at.timestamp_millis())),
            ("runningSubagents", json!(session.running_subagents)),
            (
                "backgroundTasks",
                serde_json::to_value(&session.background_tasks)?,
            ),
            ("waiting", serde_json::to_value(&session.waiting)?),
            ("blockedOnWait", json!(session.blocked_on_wait)),
        ]);
        self.write(KIND_SESSIONS, &key.to_owned(), OpKind::Upsert, set);
        Ok(())
    }

    pub fn read_sessions(&self) -> Result<Vec<Session>, DocError> {
        let mut sessions: Vec<Session> =
            self.read_cached::<crate::workspace::RawSession, Session>(KIND_SESSIONS, Session::from);
        sessions.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
        Ok(sessions)
    }

    // ── whole-doc read ──────────────────────────────────────────────────────

    pub fn sidebar_preferences(&self) -> Option<SidebarPreferences> {
        self.sidebar_pins_initialized().then(|| SidebarPreferences {
            sections: self.sidebar_sections(),
            pinned_session_ids: self
                .ordered_sidebar_pins()
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
            bot_order: self.sidebar_bot_order(),
        })
    }

    /// Initialize readiness and clean deleted pins from one authoritative snapshot.
    pub fn reconcile_sidebar_pins(&mut self, authoritative: bool) -> Result<bool, DocError> {
        if !authoritative {
            return Ok(false);
        }
        let chats = self.read_chats()?;
        self.reconcile_sidebar_pins_with(authoritative, chats.iter().map(|c| c.id.as_str()))
    }

    /// [`Self::reconcile_sidebar_pins`] with the chats already read from
    /// this doc (`read_chats`, under the same lock): a publish reads them
    /// for its lists anyway, and each read decodes every chat row.
    pub fn reconcile_sidebar_pins_with<'a>(
        &mut self,
        authoritative: bool,
        chat_ids: impl Iterator<Item = &'a str>,
    ) -> Result<bool, DocError> {
        if !authoritative {
            return Ok(false);
        }
        let initialized = self.sidebar_pins_initialized();
        self.initialize_sidebar_pins();
        let known: std::collections::HashSet<String> = chat_ids.map(str::to_owned).collect();
        let removed: Vec<_> = self
            .ordered_sidebar_pins()
            .into_iter()
            .filter(|(id, _)| !known.contains(id))
            .collect();
        for (id, _) in &removed {
            self.change_sidebar_pin(&zeron_proto::SidebarPinChange::Unpin {
                session_id: id.clone(),
            })?;
        }
        Ok(!initialized || !removed.is_empty())
    }

    pub fn read_all(&self) -> Result<WorkspaceState, DocError> {
        Ok(WorkspaceState {
            devices: self.read_devices()?,
            spaces: self.read_spaces()?,
            chats: self.read_chats()?,
            sessions: self.read_sessions()?,
            bots: self.read_bots()?,
        })
    }

    // ── migration ───────────────────────────────────────────────────────────

    /// Seed from the legacy Loro workspace doc's materialized state (first
    /// boot after the update). Every row becomes a pending upsert whose HLC
    /// derives from the row's own newest timestamp — historical, so any
    /// genuinely newer live write beats the migrated value; identical across
    /// devices, so N devices seeding the same converged doc is idempotent
    /// (equal values, deterministic device tie-break).
    pub fn seed_from_workspace(&mut self, state: &WorkspaceState) -> Result<usize, DocError> {
        let mut ops: Vec<RowOp> = Vec::new();
        let mut seed = |kind: &str, id: &str, ms: i64, set: BTreeMap<String, Value>| {
            ops.push(RowOp {
                kind: kind.to_string(),
                id: id.to_string(),
                op: OpKind::Upsert,
                set: Some(set),
                hlc: encode_hlc(ms.max(1), 0, "migration"),
                clocks: None,
            });
        };
        for device in &state.devices {
            let ms = newest(&[device.last_seen_at, device.created_at]);
            seed(
                KIND_DEVICES,
                &device.id,
                ms,
                fields([
                    ("id", json!(device.id)),
                    ("name", json!(device.name)),
                    ("platform", json!(device.platform)),
                    ("lastSeenAt", opt_ms(device.last_seen_at)),
                    ("createdAt", opt_ms(device.created_at)),
                    ("version", opt_str(device.version.as_deref())),
                    (
                        "cursorSdkVersion",
                        opt_str(device.cursor_sdk_version.as_deref()),
                    ),
                    ("cursorSdkEngineVersion", opt_str(device.version.as_deref())),
                    ("capabilities", json!(device.capabilities)),
                ]),
            );
        }
        for space in &state.spaces {
            let ms = newest(&[space.git_checked_at, Some(space.created_at)]);
            seed(
                KIND_SPACES,
                &space.id,
                ms,
                fields([
                    ("id", json!(space.id)),
                    ("deviceId", json!(space.device_id)),
                    ("path", json!(space.path)),
                    ("name", opt_str(space.name.as_deref())),
                    ("gitDetected", json!(space.git_detected)),
                    ("gitCheckedAt", opt_ms(space.git_checked_at)),
                    ("checkoutId", opt_str(space.checkout_id.as_deref())),
                    ("repositoryId", opt_str(space.repository_id.as_deref())),
                    ("githubRepo", opt_str(space.github_repo.as_deref())),
                    ("createdAt", json!(space.created_at.timestamp_millis())),
                ]),
            );
        }
        for chat in &state.chats {
            let ms = newest(&[
                chat.last_message_at,
                chat.last_seen_at,
                Some(chat.created_at),
            ]);
            let config = match &chat.config {
                Some(config) => serde_json::to_value(config)?,
                None => Value::Null,
            };
            seed(
                KIND_CHATS,
                &chat.id,
                ms,
                fields([
                    ("id", json!(chat.id)),
                    ("deviceId", json!(chat.device_id)),
                    ("title", opt_str(chat.title.as_deref())),
                    ("summary", opt_str(chat.summary.as_deref())),
                    ("archived", json!(chat.archived)),
                    ("cwd", opt_str(chat.cwd.as_deref())),
                    ("branch", opt_str(chat.branch.as_deref())),
                    ("checkoutId", opt_str(chat.checkout_id.as_deref())),
                    ("config", config),
                    (
                        "lastMessagePreview",
                        opt_str(chat.last_message_preview.as_deref()),
                    ),
                    ("lastMessageAt", opt_ms(chat.last_message_at)),
                    ("createdAt", json!(chat.created_at.timestamp_millis())),
                    (
                        "harnessSessionId",
                        opt_str(chat.harness_session_id.as_deref()),
                    ),
                    (
                        "harnessSessionCwd",
                        opt_str(chat.harness_session_cwd.as_deref()),
                    ),
                    (
                        "harnessSessionHarness",
                        opt_str(chat.harness_session_harness.as_deref()),
                    ),
                    ("spaceId", opt_str(chat.space_id.as_deref())),
                    ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
                    ("lastSeenAt", opt_ms(chat.last_seen_at)),
                    ("unreadCount", json!(chat.unread_count)),
                    ("unreadFrom", opt_str(chat.unread_from.as_deref())),
                    ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
                    (
                        "childKind",
                        opt_str(chat.child_kind.map(zeron_proto::ChildKind::as_str)),
                    ),
                    ("botId", opt_str(chat.bot_id.as_deref())),
                    (
                        "botChatKind",
                        opt_str(chat.bot_chat_kind.map(zeron_proto::BotChatKind::as_str)),
                    ),
                    ("titleAuto", json!(chat.title_auto)),
                    (
                        "createdByChatId",
                        opt_str(chat.created_by_chat_id.as_deref()),
                    ),
                ]),
            );
        }
        for session in &state.sessions {
            let ms = newest(&[Some(session.updated_at), session.started_at]);
            seed(
                KIND_SESSIONS,
                &session.chat_id,
                ms,
                fields([
                    ("chatId", json!(session.chat_id)),
                    ("deviceId", json!(session.device_id)),
                    ("status", serde_json::to_value(session.status)?),
                    ("lastCompletedTurn", json!(session.last_completed_turn)),
                    ("lastTurnOutcome", json!(session.last_turn_outcome)),
                    (
                        "terminalActivity",
                        serde_json::to_value(&session.terminal_activity)?,
                    ),
                    ("startedAt", opt_ms(session.started_at)),
                    ("updatedAt", json!(session.updated_at.timestamp_millis())),
                    ("runningSubagents", json!(session.running_subagents)),
                ]),
            );
        }
        let count = ops.len();
        // Chunk so a huge legacy workspace never exceeds the server's batch cap.
        for chunk in ops.chunks(400) {
            self.enqueue_ops(chunk.to_vec());
        }
        Ok(count)
    }
}

/// Replay `ops` (one row's, in queue order) over its authoritative state;
/// `None` when the result is missing or a tombstone.
fn overlay<'a>(
    base: Option<&RegistryRow>,
    ops: impl IntoIterator<Item = &'a RowOp>,
) -> Option<RegistryRow> {
    replay_row(base, ops).filter(|r| !r.deleted)
}

/// [`overlay`] keeping a tombstone (`None` only when the row is missing).
fn replay_row<'a>(
    base: Option<&RegistryRow>,
    ops: impl IntoIterator<Item = &'a RowOp>,
) -> Option<RegistryRow> {
    let mut row = base.cloned();
    for op in ops {
        let (next, _) = apply_op(row.as_ref(), op);
        if let Some(next) = next {
            row = Some(next);
        }
    }
    row
}

// ── field helpers ───────────────────────────────────────────────────────────

fn fields<const N: usize>(entries: [(&str, Value); N]) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

/// Plain JSON equality, for [`RegistryDoc::update_changed`].
fn same_value(_key: &str, now: &Value, next: &Value) -> bool {
    now == next
}

fn opt_str(value: Option<&str>) -> Value {
    match value {
        Some(v) => json!(v),
        None => Value::Null,
    }
}

fn opt_ms(value: Option<DateTime<Utc>>) -> Value {
    match value {
        Some(at) => json!(at.timestamp_millis()),
        None => Value::Null,
    }
}

fn newest(candidates: &[Option<DateTime<Utc>>]) -> i64 {
    candidates
        .iter()
        .flatten()
        .map(|at| at.timestamp_millis())
        .max()
        .unwrap_or(1)
}

fn row_to<T: serde::de::DeserializeOwned>(row: &RegistryRow) -> Option<T> {
    let value = Value::Object(row.fields.clone().into_iter().collect());
    match serde_json::from_value::<T>(value) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            tracing::warn!(kind = %row.kind, row = %row.id, error = %err, "skipping malformed registry row");
            None
        }
    }
}

// SessionStatus needs to serialize to the same strings the loro doc used
// ("idle"/"working"/…) — zeron_proto's serde derives already use camelCase;
// the compile-time check lives in the tests below.

#[cfg(test)]
mod tests;

impl RegistryDoc {
    /// The receipt the target authored for `spawn_id`, or `None`.
    pub fn spawn_receipt(
        &self,
        spawn_id: &str,
    ) -> Result<Option<zeron_proto::spawn::SpawnReceipt>, DocError> {
        let Some(row) = self.overlay_row(KIND_SPAWN_RECEIPTS, spawn_id) else {
            return Ok(None);
        };
        let value = Value::Object(row.fields.into_iter().collect());
        serde_json::from_value(value)
            .map(Some)
            .map_err(|error| DocError::Schema(error.to_string()))
    }

    /// Every receipt this replica knows, newest id last.
    pub fn read_spawn_receipts(&self) -> Vec<zeron_proto::spawn::SpawnReceipt> {
        self.overlay_rows(KIND_SPAWN_RECEIPTS)
            .into_iter()
            .filter_map(|row| {
                let value = Value::Object(row.fields.into_iter().collect());
                serde_json::from_value(value).ok()
            })
            .collect()
    }

    /// Write a receipt row. The target is its authority; a duplicate delivery
    /// of the same spawn changes nothing because the row id is the key.
    pub fn upsert_spawn_receipt(&mut self, receipt: &zeron_proto::spawn::SpawnReceipt) {
        let Ok(Value::Object(fields)) = serde_json::to_value(receipt) else {
            return;
        };
        self.write(
            KIND_SPAWN_RECEIPTS,
            &receipt.spawn_id,
            OpKind::Upsert,
            fields.into_iter().collect(),
        );
    }
}
