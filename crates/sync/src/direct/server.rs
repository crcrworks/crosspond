//! The direct listener: one TLS port speaking both WebSocket rooms and the
//! HTTPS calls that go with them (ADR 0038).
//!
//! ```text
//! wss  /registry/{org}/ws            workspace registry room
//! http /registry/{org}/rows|push     registry pull/push
//! wss  /chat2/{chat}/ws              one chat's room
//! http /chat2/{chat}/checkpoint      checkpoint download (Range) / upload
//! http /chat2/{chat}/checkpoint-part one slice of a large checkpoint
//! http /chat2/{chat}/rows            rows pull / push
//! http /chat2/{chat}/heal            relay-layer heal (not offered: 404)
//! http /blob/{chat}/{part}[.diff]    tool-output sidecar PUT / GET / HEAD
//! http /device/{id}/status           relay-presence probe (host socket live)
//! wss  /preview/{org}/ws             preview signaling coordinator
//! http /healthz                      unauthenticated identity (see below)
//! http /direct/pair-requests  POST   unauthenticated: ask to be paired
//! http /direct/pair-requests  GET    this host's own bearer: who is asking
//! http /direct/pairings/{token}      that bearer's own device, nothing more
//! ```
//!
//! TLS is mandatory and self-signed; the bearer rides in `?token=` on dials
//! and `authorization: bearer` on HTTPS. There is no plaintext mode.
//!
//! `/healthz` used to answer `ok` to anyone who asked, which proves only that
//! *something* listens. It now answers a product identity
//! ([`HostIdentity`]: `product: "crosspond"`, the machine name, the port)
//! unauthenticated — a discovery sweep needs that much to tell a Crosspond
//! host from any other listener — and nothing more.
//!
//! # Per-device bearers (issue #436 §4)
//!
//! One shared bearer could not be revoked: taking one device away meant
//! re-pairing every other one. Each device now gets its own token
//! ([`DeviceTokens`]). The first contact is a request, not a token: the
//! device posts `/direct/pair-requests` with its name, a person approves it
//! (from this machine's own UI), and only then is a bearer minted and handed
//! back to *that* connection, once.
//!
//! Every ask is its own: it carries a secret only the asking device was given,
//! so a peer that copies a device's name from the list cannot join its ask or
//! collect its token. The list of asks is served to this host's own bearer
//! alone — who is asking is the person's at this machine, not a peer's. The
//! pre-#436 shared token is imported as one revocable `legacy` row, so the
//! single shared bearer can be retired rather than living on.
//!
//! Asking does not block. `POST /direct/pair-requests` answers `202` with the
//! ask's own `requestSecret`, and the device comes back with it until a person
//! answers or its budget runs out. That is what lets a click be safe: a
//! blocking request cannot tell a live device from one that gave up (its HTTP
//! timeout leaves the host's future parked with the socket open), whereas a
//! device that keeps polling is provably there. An ask is approvable only while
//! it is fresh ([`PAIR_ASK_FRESH`]).

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::http::{self, Head, HttpReply, PrefixedStream};
use super::pairing::{DeviceTokens, DirectIdentity, PairedDevice, Pairing};
use super::rooms::{self, ChatRoom, DirectRooms, RegistryRoom};
use crate::tailscale::HostIdentity;

/// How long a peer has to send its request head, and later a chat hello.
const HANDSHAKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// How long an unapproved device should keep polling for a person's answer:
/// long enough to find Settings, short enough that a device does not wait
/// forever on a host nobody is watching.
///
/// The device's budget, not the host's — the ask answers `202` at once and the
/// host keeps the row while it is polled ([`PAIR_ASK_FRESH`], [`PAIR_ASK_TTL`]).
/// It is exported so the platform clients (which do the polling) share one
/// number instead of inventing their own.
pub const PAIR_APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// How recently a device must have asked (or polled) for its ask to be
/// approvable.
///
/// A person's click mints a bearer, so it must only do so for a device that
/// is *there* to take it. A blocking request cannot prove that: a client that
/// gave up (its own HTTP timeout, a phone's radio) leaves the host's request
/// future parked with its socket still open, so neither a deadline nor a
/// socket close sees it. A device that keeps polling is alive; one that
/// stopped is not, and clicking its row mints nothing. (ADR 0077)
pub const PAIR_ASK_FRESH: std::time::Duration = std::time::Duration::from_secs(20);

/// How long a pending ask is kept after its asker was last heard from. A
/// device that gave up is not coming back for the answer, and `POST
/// /direct/pair-requests` is unauthenticated, so an unbounded list is one
/// anonymous caller's to fill. Ten minutes is longer than the approval wait
/// by far and far shorter than a person's attention.
pub const PAIR_ASK_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// The most asks one host keeps at once: the list is a person's to read, not
/// a queue an anonymous caller fills.
pub const MAX_PENDING_ASKS: usize = 32;

/// The most fresh asks one source (an address) may hold at once.
///
/// The global cap alone made a denial of service possible: a client with no
/// credential at all could hold every slot, and a legitimate device's first
/// ask was then refused (ADR 0077). A device pairs from one address, so
/// capping per source leaves room for the others: taking every slot from one
/// address is impossible, and the person's list still stays short.
pub const MAX_PENDING_ASKS_PER_SOURCE: usize = 4;

/// The socket an engine peer reaches over `wss /device/ws`.
pub type PeerSocket =
    tokio_tungstenite::WebSocketStream<http::PrefixedStream<TlsStream<tokio::net::TcpStream>>>;
/// Which guard a `/device/ws` caller gets, decided by the pairing intent
/// recorded on the bearer's device row (issue #817).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceWsRole {
    /// A paired viewer (a phone, the host's own pairing-string bearer, the
    /// legacy pre-#436 bearer, or a desktop used as a UI client): the same
    /// `RelayGuard` surface the edge relay gives a paired device.
    #[default]
    Viewer,
    /// An engine peer paired for the mesh (ADR 0084 §1): the narrower
    /// `peer_allowed` mesh seam list.
    Peer,
}

impl DeviceWsRole {
    /// Parse the pairing ask's intent (`viewer` / `peer`, with
    /// `engine-peer` accepted as an alias).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "viewer" => Some(Self::Viewer),
            "peer" | "engine-peer" | "engine_peer" => Some(Self::Peer),
            _ => None,
        }
    }

    /// Which guard this paired device gets on `/device/ws`.
    ///
    /// The host's own and legacy shared bearers are always viewers. Every
    /// other device gets the role chosen when it paired; `platform` never
    /// decides it, so an approved desktop used as a viewer is served as one.
    /// Rows from before the role was recorded default to `Viewer`.
    pub fn of(device: &PairedDevice) -> Self {
        if device.id == super::pairing::DEFAULT_DEVICE_ID
            || device.id == super::pairing::LEGACY_DEVICE_ID
        {
            return Self::Viewer;
        }
        device.role
    }
}

/// What serves one `/device/ws` socket: the device its bearer named, the role
/// that decides its method guard, and the upgraded socket. The engine installs
/// the RPC frame server here so this crate never depends on `zeron-rpc`.
pub type DeviceWsHandler = Arc<
    dyn Fn(PeerSocket, String, DeviceWsRole) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// A running direct listener.
pub struct DirectServer {
    addr: SocketAddr,
    fingerprint: String,
    /// This machine's name: `/healthz`'s identity and every device row.
    device_name: String,
    /// This engine's own device id: `/direct/self`'s answer (ADR 0084 §1).
    device_id: String,
    /// The RPC frame server for `wss /device/ws`, installed by the engine
    /// after its service exists ([`Self::set_device_ws_handler`]).
    device_ws: Arc<std::sync::Mutex<Option<DeviceWsHandler>>>,
    /// The bearers this listener accepts, and the pairing requests waiting
    /// for a person ([`PairingDesk`] wraps both).
    pairing: Arc<PairingDesk>,
    rooms: Arc<DirectRooms>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
    /// Live peer connections: cut on shutdown, and by a test that needs to
    /// see a device redial and resync.
    connections: Arc<Connections>,
}

/// What a device asks for while it has no bearer yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairRequest {
    /// The id a person approves or refuses — never the device's token.
    pub id: String,
    /// What the device calls itself (`Wing's iPhone`).
    pub name: String,
    /// `ios` / `macos` / `linux` / … when it said.
    pub platform: Option<String>,
    /// Unix seconds the ask arrived.
    pub requested_at: u64,
    /// Whether the device has polled recently enough to be approved. A row
    /// that is not live is shown (a person can see who asked and left) but
    /// clicking it mints nothing.
    pub live: bool,
}

/// Outcome of one ask: another ask from the same named device joins it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairOutcome {
    /// A person approved it; the token is handed over once and never stored
    /// in the request list.
    Approved {
        device: PairedDevice,
    },
    /// Nobody approved it in time (or the host is not taking askers). The
    /// secret is returned to this connection alone, and is how it comes back
    /// for the answer.
    Pending {
        request: PairRequest,
        secret: String,
    },
    Refused,
}

/// Bearers plus the approvals in flight. The listener is the only writer;
/// reads are cheap (a handful of devices).
struct PairingDesk {
    tokens: std::sync::Mutex<DeviceTokens>,
    pending: std::sync::Mutex<Vec<PendingRequest>>,
    /// Set when this host takes pairing requests; a host on a public bind
    /// with nobody watching leaves it off.
    accepting: std::sync::atomic::AtomicBool,
    /// What to cut when a device is revoked: the listener registers itself
    /// here, so a WebSocket authenticated before the click ends with it. A
    /// bearer checked only at the handshake would leave a revoked device
    /// streaming until it reconnected.
    on_revoke: std::sync::Mutex<Vec<Box<dyn Fn(&str) + Send + Sync>>>,
}

struct PendingRequest {
    request: PairRequest,
    /// The asking engine's own device id, when it named one: the approved
    /// bearer is attributed to that device, not to a minted random id.
    device_id: Option<String>,
    /// A secret only the asking connection knows. The ask's answer carries
    /// it, so whoever posts the same device *name* afterwards cannot join
    /// this ask or collect its token (issue #436 review finding 1).
    secret: String,
    /// `Some` once a person approved it (the minted device). It is handed to
    /// the one connection that created the ask, and then dropped here: a
    /// bearer exists in exactly one response.
    granted: Option<PairedDevice>,
    refused: bool,
    /// When this ask was last heard from (made or resumed). An ask nobody
    /// comes back for is dropped ([`PAIR_ASK_TTL`]): the list a person
    /// chooses from must not grow without bound, and `POST
    /// /direct/pair-requests` is unauthenticated (ADR 0077).
    last_seen: std::time::Instant,
    /// The address the ask came from. The per-source cap is what stops one
    /// anonymous caller from holding every slot (ADR 0077).
    source: std::net::IpAddr,
    /// What the asking device is intended for (issue #817): a viewer or an
    /// engine peer. Carried from the ask to the minted device row.
    role: DeviceWsRole,
}

impl PendingRequest {
    /// Whether the device is still there to take a bearer: it asked or polled
    /// within [`PAIR_ASK_FRESH`]. Only such an ask may be approved.
    fn is_live(&self) -> bool {
        self.granted.is_none() && self.last_seen.elapsed() <= PAIR_ASK_FRESH
    }
}

impl PairingDesk {
    fn new(tokens: DeviceTokens) -> Self {
        Self {
            tokens: std::sync::Mutex::new(tokens),
            pending: std::sync::Mutex::new(Vec::new()),
            accepting: std::sync::atomic::AtomicBool::new(true),
            on_revoke: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DeviceTokens> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pending_lock(&self) -> std::sync::MutexGuard<'_, Vec<PendingRequest>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The device a presented bearer names, if it is still paired.
    fn accept_device(&self, token: &str) -> Option<PairedDevice> {
        self.lock().device_for(token).cloned()
    }

    /// Whether a presented bearer is the host's own ([`DEFAULT_DEVICE_ID`]):
    /// the only credential this host treats as "a person at this machine".
    fn accept_host(&self, token: &str) -> bool {
        self.lock()
            .device_for(token)
            .is_some_and(|device| device.id == super::pairing::DEFAULT_DEVICE_ID)
    }

    /// Drop what no one is waiting for any more, and cap what is left so an
    /// anonymous caller cannot fill the list a person reads.
    ///
    /// The cap **never** evicts an ask a device is still blocked on: dropping
    /// one would take a real pairing away from a person who was about to
    /// approve it, and the device's own resume would then match nothing.
    /// Only `left` asks (their asker is gone) and `granted` rows waiting to
    /// be collected are candidates, oldest first; when even those are not
    /// enough, the cap simply holds — see [`Self::is_full`].
    fn prune(&self, pending: &mut Vec<PendingRequest>) {
        let now = std::time::Instant::now();
        pending.retain(|entry| {
            entry.granted.is_some()
                || (!entry.refused && now.duration_since(entry.last_seen) <= PAIR_ASK_TTL)
        });
        if pending.len() <= MAX_PENDING_ASKS {
            return;
        }
        let excess = pending.len() - MAX_PENDING_ASKS;
        let mut evictable: Vec<usize> = pending
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.is_live())
            .map(|(at, _)| at)
            .collect();
        evictable.sort_by_key(|at| pending[*at].last_seen);
        let evicted: std::collections::HashSet<usize> =
            evictable.into_iter().take(excess).collect();
        let mut at = 0;
        pending.retain(|_| {
            let keep = !evicted.contains(&at);
            at += 1;
            keep
        });
    }

    /// Whether a *new* ask from `source` may be recorded.
    ///
    /// Two limits, both aimed at the same thing: one anonymous caller must not
    /// be able to deny the approval flow to everybody else (ADR 0077).
    ///
    /// - **Per source**: `MAX_PENDING_ASKS_PER_SOURCE` fresh asks. A device
    ///   pairs from one address, so taking every slot from one address is
    ///   impossible regardless of how many it sends.
    /// - **In total**: `MAX_PENDING_ASKS` rows. When the list is full, a slot
    ///   is reused by dropping a row whose device has gone (it can only grow
    ///   back by polling, so a flooder's own stale rows are its own cost); the
    ///   answer is never "refuse a legitimate device" while a stale row sits
    ///   there.
    fn has_room(&self, pending: &[PendingRequest], source: std::net::IpAddr) -> bool {
        let from_source = pending
            .iter()
            .filter(|entry| entry.source == source && entry.is_live())
            .count();
        if from_source >= MAX_PENDING_ASKS_PER_SOURCE {
            return false;
        }
        pending.len() < MAX_PENDING_ASKS || pending.iter().any(|entry| !entry.is_live())
    }

    fn list_pending(&self) -> Vec<PairRequest> {
        let mut pending = self.pending_lock();
        self.prune(&mut pending);
        pending
            .iter()
            .filter(|pending| pending.granted.is_none() && !pending.refused)
            .map(|pending| PairRequest {
                live: pending.is_live(),
                ..pending.request.clone()
            })
            .collect()
    }

    /// A person at this host said yes. The minted bearer is handed to the one
    /// connection that created the ask (see [`Self::wait_for`]).
    fn approve(&self, id: &str) -> Option<PairedDevice> {
        let (name, platform) = {
            let mut pending = self.pending_lock();
            let entry = pending.iter_mut().find(|entry| entry.request.id == id)?;
            // A second click on an ask already answered mints nothing new:
            // the bearer exists once, on its way to the asker.
            if let Some(device) = entry.granted.clone() {
                return Some(device);
            }
            // Only an ask whose device is still polling can be approved.
            // It is not enough that some request is parked: a client that
            // gave up leaves the host's future waiting with the socket open,
            // so a deadline and a socket close both miss it (ADR 0077).
            if entry.last_seen.elapsed() > PAIR_ASK_FRESH {
                return None;
            }
            entry.refused = false;
            (entry.request.name.clone(), entry.request.platform.clone())
        };
        let (device_id, role) = {
            let pending = self.pending_lock();
            pending
                .iter()
                .find(|entry| entry.request.id == id)
                .map(|entry| (entry.device_id.clone(), entry.role))
                .unwrap_or((None, DeviceWsRole::Viewer))
        };
        // Minted, not adopted: the bearer reaches the host's device list only
        // when the asking connection takes it ([`Self::wait_for`]).
        let device = self.lock().mint_with_id(
            &name,
            platform.as_deref(),
            device_id.as_deref(),
            role,
        );
        {
            let mut pending = self.pending_lock();
            match pending.iter_mut().find(|entry| entry.request.id == id) {
                Some(entry) => entry.granted = Some(device.clone()),
                None => {
                    // The asker left between the click and the mint: the
                    // bearer never reaches anyone, and was never adopted, so
                    // nothing needs undoing.
                    return None;
                }
            }
        }
        Some(device)
    }

    /// A person said no: the asking device is answered with a refusal it can
    /// show, and nothing is minted.
    fn refuse(&self, id: &str) -> bool {
        let mut pending = self.pending_lock();
        let Some(entry) = pending.iter_mut().find(|entry| entry.request.id == id) else {
            return false;
        };
        entry.refused = true;
        entry.granted = None;
        true
    }

    /// Let the listener cut a revoked device's live sockets.
    fn register_revoke(&self, cut: impl Fn(&str) + Send + Sync + 'static) {
        self.on_revoke
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Box::new(cut));
    }

    /// Revoke one device's bearer: its next request is a 401.
    fn revoke(&self, id: &str) -> bool {
        let removed = self.lock().revoke(id).unwrap_or_else(|error| {
            tracing::warn!(%error, "direct sync: revocation could not be saved");
            false
        });
        if removed {
            self.pending_lock().retain(|entry| {
                entry.granted.as_ref().map(|device| device.id.as_str()) != Some(id)
            });
            let cuts = self
                .on_revoke
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for cut in cuts.iter() {
                cut(id);
            }
        }
        removed
    }

    fn devices(&self) -> Vec<PairedDevice> {
        self.lock().devices().to_vec()
    }

    /// Answer one ask: approved the moment a person said yes, otherwise the
    /// pending form the device polls with (its `requestSecret`).
    ///
    /// The approval is *consumed* here: the entry's `granted` is taken, so no
    /// later caller — with the same name or the same id — can be handed the
    /// same bearer.
    async fn wait_for(&self, id: &str, secret: &str) -> (PairOutcome, bool) {
        {
            {
                let mut pending = self.pending_lock();
                let Some(entry) = pending.iter_mut().find(|entry| entry.request.id == id) else {
                    return (PairOutcome::Refused, false);
                };
                if !constant_time_eq(entry.secret.as_bytes(), secret.as_bytes()) {
                    // Someone else's ask: answering it would be answering for
                    // the device that created it.
                    return (PairOutcome::Refused, false);
                }
                if entry.refused {
                    return (PairOutcome::Refused, false);
                }
                // Polling is what keeps an ask alive: a device that keeps
                // coming back is there to take the bearer a click mints.
                entry.last_seen = std::time::Instant::now();
                if let Some(device) = entry.granted.take() {
                    pending.retain(|entry| entry.request.id != id);
                    // Handing it over is what makes it exist for the host.
                    if let Err(error) = self.lock().adopt(device.clone()) {
                        tracing::warn!(%error, "direct sync: an approved device could not be saved");
                        return (PairOutcome::Refused, false);
                    }
                    return (PairOutcome::Approved { device }, false);
                }
                // Claimed exactly once, so two pollers cannot both take it.
                let request = entry.request.clone();
                drop(pending);
                return (
                    PairOutcome::Pending {
                        request,
                        secret: secret.to_owned(),
                    },
                    true,
                );
            }
        }
    }

    /// Record an ask and wait for a person.
    ///
    /// Every ask is its own: a second caller gets its own id and its own
    /// secret, never the first one's answer. The only way back into an ask is
    /// its secret, which is returned once to the connection that made it — so
    /// a peer that copies a device's name from the list cannot join its ask
    /// (issue #436 review finding 1).
    async fn ask(
        &self,
        name: &str,
        platform: Option<&str>,
        resume: Option<(&str, &str)>,
        source: std::net::IpAddr,
    ) -> (PairOutcome, bool) {
        self.ask_with_device(
            name,
            platform,
            None,
            DeviceWsRole::Viewer,
            resume,
            source,
        )
        .await
    }

    /// [`Self::ask`], carrying the asking engine's own device id (ADR 0084
    /// §1) and its pairing intent (issue #817). A phone omits the id; an
    /// engine supplies it so a peer call is attributed to the device it
    /// actually is, and names explicitly whether it is a viewer or a mesh
    /// peer. `role` is fixed by the initial ask; a later poll reuses it.
    async fn ask_with_device(
        &self,
        name: &str,
        platform: Option<&str>,
        device_id: Option<&str>,
        role: DeviceWsRole,
        resume: Option<(&str, &str)>,
        source: std::net::IpAddr,
    ) -> (PairOutcome, bool) {
        let (id, secret) = match resume {
            Some((id, secret)) => {
                // The device is back for its answer: hearing from it is what
                // keeps the ask alive.
                let mut pending = self.pending_lock();
                match pending.iter_mut().find(|entry| {
                    entry.request.id == id
                        && constant_time_eq(entry.secret.as_bytes(), secret.as_bytes())
                }) {
                    Some(entry) => entry.last_seen = std::time::Instant::now(),
                    None => return (PairOutcome::Refused, false),
                }
                drop(pending);
                (id.to_owned(), secret.to_owned())
            }
            None => {
                if !self.accepting.load(std::sync::atomic::Ordering::Relaxed) {
                    return (PairOutcome::Refused, false);
                }
                let secret = new_secret();
                let request = PairRequest {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    name: name.trim().to_owned(),
                    platform: platform.map(str::to_owned),
                    requested_at: unix_now(),
                    live: true,
                };
                let id = request.id.clone();
                let mut pending = self.pending_lock();
                self.prune(&mut pending);
                if !self.has_room(&pending, source) {
                    // Every row is a device still waiting for a person. A new
                    // anonymous ask must not displace one of them.
                    return (PairOutcome::Refused, false);
                }
                pending.push(PendingRequest {
                    request,
                    device_id: valid_asker_device_id(device_id),
                    secret: secret.clone(),
                    granted: None,
                    refused: false,
                    last_seen: std::time::Instant::now(),
                    source,
                    role,
                });
                drop(pending);
                (id, secret)
            }
        };
        self.wait_for(&id, &secret).await
    }
}

/// An asking engine's own id, when it is one a host row can carry. `host`
/// and `legacy` are this host's own rows, never a peer's.
fn valid_asker_device_id(device_id: Option<&str>) -> Option<String> {
    let id = device_id?.trim();
    if id.is_empty()
        || id.len() > 128
        || id == crate::direct::pairing::DEFAULT_DEVICE_ID
        || id == crate::direct::pairing::LEGACY_DEVICE_ID
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(id.to_owned())
}

fn new_secret() -> String {
    // 32 random bytes via two UUIDv4s, as the tokens are made.
    let a = uuid::Uuid::new_v4().simple().to_string();
    let b = uuid::Uuid::new_v4().simple().to_string();
    format!("{a}{b}")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Every accepted peer's task, so the whole set can be cut at once — and one
/// device's sockets cut on revocation (a socket authenticated at upgrade would
/// otherwise keep streaming after a person revoked its bearer).
#[derive(Default)]
struct Connections {
    handles: std::sync::Mutex<Vec<LiveConnection>>,
}

struct LiveConnection {
    /// The device the socket's bearer named, filled in when it authenticated.
    /// A pairing ask holds no bearer yet, so it stays `None` and no
    /// revocation can reach it.
    device: Arc<std::sync::Mutex<Option<String>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Connections {
    /// Spawn one peer's task; `device` is the slot its device id is recorded
    /// in once it authenticates (the caller also hands that slot to
    /// `serve_connection`).
    fn spawn(
        &self,
        device: Arc<std::sync::Mutex<Option<String>>>,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let handle = tokio::spawn(fut);
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(LiveConnection { device, handle });
    }

    /// Cut every live socket (finished task handles abort as a no-op).
    fn abort_all(&self) {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for live in handles.drain(..) {
            live.handle.abort();
        }
    }

    /// Cut every socket one device holds. The revoked bearer is already
    /// refused at the next handshake; this is what makes the revocation take
    /// effect *now*, on a socket it authenticated before the person clicked.
    fn abort_device(&self, device_id: &str) {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for live in handles.iter() {
            let named = live
                .device
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_deref()
                == Some(device_id);
            if named {
                live.handle.abort();
            }
        }
        handles.retain(|live| {
            live.device
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_deref()
                != Some(device_id)
        });
    }
}

impl DirectServer {
    /// Bind and start accepting on one address. `bind` may be
    /// `127.0.0.1:0` for an ephemeral port (tests).
    pub async fn start(bind: SocketAddr, identity: DirectIdentity) -> io::Result<Self> {
        Self::start_many(&[bind], identity).await
    }

    /// Bind every address in `binds` (the same port on each: the tailnet
    /// address *and* loopback, so a local client and a tailnet peer reach
    /// one listener — issue #436 §3). Binding an address that is not up yet
    /// is skipped, not fatal, as long as at least one binds; `*:0` picks the
    /// port that every later address then reuses.
    pub async fn start_many(binds: &[SocketAddr], identity: DirectIdentity) -> io::Result<Self> {
        let mut identity = identity;
        let mut listeners = Vec::new();
        let mut port = binds.iter().map(|bind| bind.port()).find(|port| *port != 0);
        for bind in binds {
            let bind = SocketAddr::new(bind.ip(), port.unwrap_or(bind.port()));
            match TcpListener::bind(bind).await {
                Ok(listener) => {
                    let local = listener.local_addr()?;
                    port.get_or_insert(local.port());
                    listeners.push(listener);
                }
                Err(error) if listeners.is_empty() => return Err(error),
                Err(error) => {
                    tracing::warn!(%bind, %error, "direct sync: an address did not bind");
                }
            }
        }
        let addr = listeners[0].local_addr()?;
        let tls = TlsAcceptor::from(
            identity
                .server_config()
                .map_err(|e| io::Error::other(format!("direct TLS config: {e}")))?,
        );
        let rooms = Arc::new(DirectRooms::new());
        let stop = Arc::new(Notify::new());
        let device_id_owned = identity.device_id.clone();
        let pairing = Arc::new(PairingDesk::new(identity.take_tokens()));
        let device_name = identity.device_name.clone();
        let fingerprint = identity.fingerprint.clone();
        let device_ws: Arc<std::sync::Mutex<Option<DeviceWsHandler>>> =
            Arc::new(std::sync::Mutex::new(None));
        let device_ws_for_task = device_ws.clone();
        let pin_for_identity = fingerprint.clone();
        let connections = Arc::new(Connections::default());
        {
            // One revoked device's live sockets end with the click, not at
            // their next handshake: a WebSocket is one long request.
            let connections = connections.clone();
            pairing.register_revoke(move |id| connections.abort_device(id));
        }
        let task = {
            let connections = connections.clone();
            let rooms = rooms.clone();
            let stop = stop.clone();
            let pairing_loop = pairing.clone();
            let name_loop = device_name.clone();
            let pin_loop = pin_for_identity.clone();
            let device_id_loop = device_id_owned.clone();
            let device_ws_loop = device_ws_for_task.clone();
            tokio::spawn(async move {
                // One accept loop per bound address (the tailnet address and
                // loopback share the port), each feeding the same queue: an
                // address that is not ready never starves the other.
                let (accepted_tx, mut accepted_rx) = tokio::sync::mpsc::channel(64);
                for listener in listeners.drain(..) {
                    let stop = stop.clone();
                    let accepted_tx = accepted_tx.clone();
                    tokio::spawn(async move {
                        loop {
                            let accepted = tokio::select! {
                                _ = stop.notified() => return,
                                accepted = listener.accept() => accepted,
                            };
                            let Ok(pair) = accepted else {
                                continue;
                            };
                            if accepted_tx.send(pair).await.is_err() {
                                return;
                            }
                        }
                    });
                }
                drop(accepted_tx);
                loop {
                    let Some((socket, peer)) = (tokio::select! {
                        _ = stop.notified() => return,
                        pair = accepted_rx.recv() => pair,
                    }) else {
                        return;
                    };
                    let tls = tls.clone();
                    let rooms = rooms.clone();
                    let pairing = pairing_loop.clone();
                    let device_ws = device_ws_loop.clone();
                    let identity = IdentityInfo {
                        name: name_loop.clone(),
                        port: addr.port(),
                        fingerprint: pin_loop.clone(),
                        source: peer.ip(),
                        device_id: device_id_loop.clone(),
                    };
                    let device_slot = Arc::new(std::sync::Mutex::new(None::<String>));
                    connections.spawn(device_slot.clone(), async move {
                        let Ok(stream) =
                            tokio::time::timeout(HANDSHAKE_DEADLINE, tls.accept(socket))
                                .await
                                .unwrap_or_else(|_| {
                                    Err(io::Error::new(io::ErrorKind::TimedOut, "TLS handshake"))
                                })
                        else {
                            return;
                        };
                        if let Err(err) = serve_connection(
                            stream,
                            rooms,
                            pairing,
                            identity,
                            device_slot,
                            device_ws,
                        )
                        .await
                        {
                            tracing::debug!(%peer, error = %err, "direct connection ended");
                        }
                    });
                }
            })
        };
        Ok(Self {
            addr,
            fingerprint,
            device_name,
            device_id: device_id_owned,
            device_ws,
            pairing,
            rooms,
            stop,
            task,
            connections,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `https://host:port` for a caller that already knows which host name a
    /// peer should use; [`Self::local_url`] is the loopback default.
    pub fn url_for(&self, host: &str) -> String {
        format!("https://{host}:{}", self.addr.port())
    }

    pub fn local_url(&self) -> String {
        self.url_for("127.0.0.1")
    }

    /// The pairing string for this host's *own* bearer — what `pairing.txt`
    /// holds and what a person pastes on a device.
    pub fn pairing(&self, host: &str) -> Pairing {
        let device = self.pairing.lock().default_device().clone();
        Pairing {
            host: host.to_owned(),
            port: self.addr.port(),
            token: device.token,
            fingerprint: self.fingerprint.clone(),
            name: Some(self.device_name.clone()),
        }
    }

    /// This machine's name, as `/healthz` and every device row show it.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// This engine's own device id: what `/direct/self` answers and what a
    /// peer's book keys this machine by (ADR 0084 §1).
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Install the RPC frame server for `wss /device/ws`. The engine calls
    /// this once its RPC service exists; before that the route answers 503.
    pub fn set_device_ws_handler(&self, handler: DeviceWsHandler) {
        *self
            .device_ws
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handler);
    }

    /// Install the viewer-join handler for chat rooms. The engine calls this
    /// at assembly next to [`Self::set_device_ws_handler`], so a viewer that
    /// joins an empty (restarted) or behind room wakes its host to publish a
    /// checkpoint.
    pub fn set_chat_join_handler(&self, handler: rooms::ChatJoinHandler) {
        self.rooms.set_chat_join_handler(handler);
    }

    /// The host's own bearer (the `DEFAULT_DEVICE_ID` device): a self-client
    /// dials with it, and it is what `pairing()` carries.
    pub fn token(&self) -> String {
        self.pairing.lock().default_device().token.clone()
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Every device this host lets in, own entry first.
    pub fn devices(&self) -> Vec<PairedDevice> {
        self.pairing.devices()
    }

    /// Asks waiting for a person at this machine.
    pub fn pending_pair_requests(&self) -> Vec<PairRequest> {
        self.pairing.list_pending()
    }

    /// File one pairing ask as if it came from `source`; `false` when the
    /// host turned it away (per-source or total cap).
    ///
    /// The listener's own loopback client cannot vary its address, so this is
    /// how a test shows the per-source rule: it goes through the same
    /// `PairingDesk::ask` the HTTP route calls.
    pub async fn try_ask_from(&self, name: &str, source: std::net::IpAddr) -> bool {
        matches!(
            self.pairing.ask(name, None, None, source).await.0,
            PairOutcome::Pending { .. }
        )
    }

    /// The test rig's one-call pairing (S0, ADR 0084 §1): ask as an engine
    /// peer with its own device id, have the person approve it, and poll once
    /// so the minted bearer is adopted. The real app separates these steps; a
    /// loopback test cannot wait on a person's click.
    pub async fn file_pairing_ask(&self, name: &str, device_id: &str) -> Option<PairedDevice> {
        let source = "127.0.0.1".parse().ok()?;
        let (outcome, _) = self
            .pairing
            .ask_with_device(
                name,
                Some(std::env::consts::OS),
                Some(device_id),
                DeviceWsRole::Peer,
                None,
                source,
            )
            .await;
        let PairOutcome::Pending { request, secret } = outcome else {
            return None;
        };
        self.pairing.approve(&request.id)?;
        match self.pairing.wait_for(&request.id, &secret).await.0 {
            PairOutcome::Approved { device } => Some(device),
            _ => None,
        }
    }

    /// Approve one ask by its id (`Settings → Devices`). `None` = unknown id.
    pub fn approve_pairing(&self, id: &str) -> Option<PairedDevice> {
        self.pairing.approve(id)
    }

    /// Refuse one ask by its id. `false` = unknown id.
    pub fn refuse_pairing(&self, id: &str) -> bool {
        self.pairing.refuse(id)
    }

    /// Revoke one device: its bearer stops working at once, and the request
    /// list forgets it.
    pub fn revoke_device(&self, id: &str) -> bool {
        self.pairing.revoke(id)
    }

    /// Whether this host takes pairing requests at all.
    pub fn set_accepting_pairings(&self, accepting: bool) {
        self.pairing
            .accepting
            .store(accepting, std::sync::atomic::Ordering::Relaxed);
    }

    /// The identity `/healthz` answers.
    pub fn identity(&self) -> HostIdentity {
        HostIdentity {
            product: HostIdentity::PRODUCT.to_owned(),
            name: self.device_name.clone(),
            port: self.addr.port(),
            pairing: true,
            fingerprint: self.fingerprint.clone(),
        }
    }

    pub fn rooms(&self) -> Arc<DirectRooms> {
        self.rooms.clone()
    }

    /// Cut every live peer socket, as a lost network would. Devices redial
    /// and resync; nothing on this side forgets the rows it holds.
    pub fn drop_connections(&self) {
        self.connections.abort_all();
    }

    /// Stop accepting. Open sockets end when their peers close them (or when
    /// the runtime drops); the port is free as soon as this returns.
    pub async fn shutdown(&self) {
        self.drop_connections();
        self.stop.notify_waiters();
        // The accept loop parks on `notified()`; a plain abort also covers a
        // listener still inside `accept` when the notify raced it.
        self.task.abort();
    }
}

impl Drop for DirectServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What every connection needs to know about the host it reached, and who
/// reached it.
#[derive(Clone)]
struct IdentityInfo {
    name: String,
    port: u16,
    /// The host engine's device id (`/direct/self`).
    device_id: String,
    /// The pin `/healthz` publishes: public by construction (every pairing
    /// string prints it), and what lets a device that only found this host
    /// ask it to pair over a pinned connection (issue #436 phase 3).
    fingerprint: String,
    /// The peer's address: the per-source cap on pairing asks is keyed by it.
    source: std::net::IpAddr,
}

async fn serve_connection(
    mut stream: TlsStream<tokio::net::TcpStream>,
    rooms: Arc<DirectRooms>,
    pairing: Arc<PairingDesk>,
    identity: IdentityInfo,
    device: Arc<std::sync::Mutex<Option<String>>>,
    device_ws: Arc<std::sync::Mutex<Option<DeviceWsHandler>>>,
) -> io::Result<()> {
    let mut buf = Vec::new();
    let Some(head) = http::read_head(&mut stream, &mut buf).await? else {
        return Ok(());
    };
    let path = head.path().to_owned();
    // `/health` is what the client's edge health probe asks for: the same
    // answer, so a paired device needs no special case. The answer names the
    // product and the machine — a discovery sweep's "are you a host?" — and
    // never a secret.
    if matches!(path.as_str(), "/healthz" | "/health") {
        let identity = HostIdentity {
            product: HostIdentity::PRODUCT.to_owned(),
            name: identity.name,
            port: identity.port,
            pairing: true,
            fingerprint: identity.fingerprint,
        };
        return http::respond(
            &mut stream,
            HttpReply {
                status: 200,
                headers: vec![("content-type", "application/json".into())],
                body: identity.to_json(),
            },
        )
        .await;
    }
    // Pairing: a device with no bearer yet asks to be let in, then collects
    // the token a person approved.
    if path.starts_with("/direct/pair") {
        let body = read_request_body(&mut stream, &mut buf, &head).await?;
        let host_token = bearer_of(&head);
        let reply = route_pairing(
            &head,
            &body,
            &pairing,
            host_token.as_deref(),
            identity.source,
        )
        .await;
        return http::respond(&mut stream, reply).await;
    }
    // Bearer-authenticated from here on: everything below is a room or a row.
    let Some(caller) = authorized_device(&head, &pairing) else {
        return http::respond(&mut stream, HttpReply::text(401, "unauthorized")).await;
    };
    let device_id = caller.id.clone();
    let ws_role = DeviceWsRole::of(&caller);
    // Named for revocation: a socket this host authenticated before a person
    // revoked the device must end with the revocation, not at its next
    // request.
    *device
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(device_id.clone());
    // The host's own identity, authenticated: what a dialer learns once over
    // the pinned link so its book can key this peer by device (ADR 0084 §1).
    if head.method == "GET" && head.path() == "/direct/self" {
        // The host's own bearer is the pairing string a viewer pastes. Its
        // answer is the `host` row, not an engine id: that entry is a viewer
        // pairing, never a peer (ADR 0084 §1). A bearer minted for an
        // approved engine peer is that engine's id, and the answer is this
        // host's own engine id.
        let self_id = if device_id == crate::direct::pairing::DEFAULT_DEVICE_ID {
            crate::direct::pairing::DEFAULT_DEVICE_ID
        } else {
            identity.device_id.as_str()
        };
        return http::respond(
            &mut stream,
            HttpReply::json(
                200,
                &serde_json::json!({
                    "deviceId": self_id,
                    // The host engine's own device id even for the host's own
                    // viewer bearer, so a paired phone can find the host's
                    // Settings row (issue #603) without becoming a peer.
                    "hostDeviceId": identity.device_id,
                    "name": identity.name,
                    "platform": std::env::consts::OS,
                }),
            ),
        )
        .await;
    }
    if head.is_websocket_upgrade() {
        return upgrade(stream, head, rooms, device_id, ws_role, device_ws).await;
    }
    let body = read_request_body(&mut stream, &mut buf, &head).await?;
    let reply = route_http(&head, &body, &rooms, &identity.device_id);
    http::respond(&mut stream, reply).await
}

async fn read_request_body<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    head: &Head,
) -> io::Result<Vec<u8>> {
    if head.method != "POST" && head.method != "PUT" && head.method != "DELETE" {
        return Ok(Vec::new());
    }
    let len = head.content_length();
    http::read_body(stream, buf, len).await
}

/// The pairing routes.
///
/// | route | who may call it |
/// | --- | --- |
/// | `POST /direct/pair-requests` | anyone who can reach the port: a device with no bearer asking to be let in. Its answer is that ask's own secret, and a bearer only after a person approves. |
/// | `GET /direct/pair-requests` | this host's own bearer only — the list of who is asking is the person's at this machine, not a peer's (issue #436 review finding 2). |
/// | `GET /direct/pairings/{token}` | anyone holding that bearer: it names the caller's own device and nothing else. |
async fn route_pairing(
    head: &Head,
    body: &[u8],
    pairing: &PairingDesk,
    host_token: Option<&str>,
    source: std::net::IpAddr,
) -> HttpReply {
    let segments: Vec<&str> = head.path().split('/').filter(|s| !s.is_empty()).collect();
    match (head.method.as_str(), segments.as_slice()) {
        // A device asks to be paired (or polls with the secret it was
        // given); the answer is `202` at once, approved/refused once a
        // person has answered.
        ("POST", ["direct", "pair-requests"]) => {
            let parsed: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let name = parsed
                .get("name")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Unnamed device");
            let platform = parsed.get("platform").and_then(|value| value.as_str());
            let asking_device = parsed.get("deviceId").and_then(|value| value.as_str());
            let role = parsed
                .get("role")
                .and_then(|value| value.as_str())
                .and_then(DeviceWsRole::parse)
                .unwrap_or(DeviceWsRole::Viewer);
            let resume = parsed
                .get("requestId")
                .and_then(|value| value.as_str())
                .zip(parsed.get("requestSecret").and_then(|value| value.as_str()));
            let (outcome, _answered) = pairing
                .ask_with_device(name, platform, asking_device, role, resume, source)
                .await;
            match outcome {
                PairOutcome::Approved { device } => HttpReply::json(
                    200,
                    &serde_json::json!({
                        "outcome": "approved",
                        "deviceId": device.id,
                        "token": device.token,
                    }),
                ),
                PairOutcome::Pending { request, secret } => HttpReply::json(
                    202,
                    &serde_json::json!({
                        "outcome": "pending",
                        "requestId": request.id,
                        // Given to this connection only: it is how the same
                        // device comes back for its answer, and why a peer
                        // that copies a name from the list cannot.
                        "requestSecret": secret,
                    }),
                ),
                PairOutcome::Refused => {
                    HttpReply::json(403, &serde_json::json!({ "outcome": "refused" }))
                }
            }
        }
        // What this host lets a bearer see about itself. Only the bearer's
        // own device, and nothing that could be replayed as another.
        ("GET", ["direct", "pairings", token]) => match pairing.lock().device_for(token) {
            Some(device) => HttpReply::json(
                200,
                &serde_json::json!({ "deviceId": device.id, "name": device.name }),
            ),
            None => HttpReply::json(401, &serde_json::json!({ "error": "unauthorized" })),
        },
        // The host's own view: requests waiting for a person. Served to this
        // host's bearer alone — a peer that could list askers could copy a
        // name from the list (finding 1's first step).
        ("GET", ["direct", "pair-requests"]) => match host_token {
            Some(token) if pairing.accept_host(token) => {
                let waiting: Vec<serde_json::Value> = pairing
                    .list_pending()
                    .into_iter()
                    .map(|request| {
                        serde_json::json!({
                            "id": request.id,
                            "name": request.name,
                            "platform": request.platform,
                            "requestedAt": request.requested_at,
                        })
                    })
                    .collect();
                HttpReply::json(200, &serde_json::json!({ "requests": waiting }))
            }
            _ => HttpReply::json(401, &serde_json::json!({ "error": "unauthorized" })),
        },
        _ => HttpReply::not_found(),
    }
}

async fn upgrade(
    stream: TlsStream<tokio::net::TcpStream>,
    head: Head,
    rooms: Arc<DirectRooms>,
    device_id: String,
    role: DeviceWsRole,
    device_ws: Arc<std::sync::Mutex<Option<DeviceWsHandler>>>,
) -> io::Result<()> {
    let path = head.path().to_owned();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let target = match segments.as_slice() {
        ["registry", _org, "ws"] => Target::Registry(rooms.registry()),
        ["chat2", chat, "ws"] => Target::Chat(rooms.chat(chat)),
        ["preview", _org, "ws"] => {
            let device = match head.query("device") {
                Some(device) if valid_chat_or_device_id(&device) => device,
                Some(_) => {
                    let mut stream = stream;
                    return http::respond(
                        &mut stream,
                        HttpReply::text(400, "Invalid device"),
                    )
                    .await;
                }
                None => device_id.clone(),
            };
            Target::Preview(rooms.preview(), device)
        }
        ["device", "ws"] => {
            let handler = device_ws
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            match handler {
                Some(handler) => Target::Device(handler),
                None => {
                    let mut stream = stream;
                    return http::respond(
                        &mut stream,
                        HttpReply::text(503, "this engine is not serving peer calls"),
                    )
                    .await;
                }
            }
        }
        _ => {
            let mut stream = stream;
            return http::respond(&mut stream, HttpReply::text(404, "no such room")).await;
        }
    };
    // Replay the head this function consumed: tungstenite parses the request
    // itself and would otherwise wait for a second one.
    let prefixed = PrefixedStream::new(head.raw.clone(), stream);
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
        max_message_size: Some(512 << 20),
        max_frame_size: Some(512 << 20),
        ..Default::default()
    };
    let ws = tokio_tungstenite::accept_async_with_config(prefixed, Some(config))
        .await
        .map_err(io::Error::other)?;
    match target {
        Target::Registry(room) => rooms::serve_registry_ws(room, ws).await,
        Target::Chat(room) => rooms::serve_chat_ws(room, ws).await,
        Target::Preview(room, device) => rooms::serve_preview_ws(room, ws, device).await,
        Target::Device(handler) => handler(ws, device_id, role).await,
    }
    Ok(())
}

enum Target {
    Registry(Arc<RegistryRoom>),
    Chat(Arc<ChatRoom>),
    Preview(Arc<rooms::PreviewRoom>, String),
    Device(DeviceWsHandler),
}

/// The bearer a request carries, if any (`?token=`, else `authorization:
/// bearer`), before it is checked against the store.
fn bearer_of(head: &Head) -> Option<String> {
    if let Some(found) = head.query("token") {
        return Some(found);
    }
    let value = head.header("authorization")?;
    value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .map(|found| found.trim().to_owned())
}

/// Query-param or bearer-header auth, against every paired device. The
/// tokens are long and random; the store's comparison folds over all of
/// them, so a miss does not say which device was tried or how far it got.
fn authorized_device(head: &Head, pairing: &PairingDesk) -> Option<PairedDevice> {
    if let Some(found) = head.query("token") {
        return pairing.accept_device(&found);
    }
    let value = head.header("authorization")?;
    let found = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    pairing.accept_device(found.trim())
}

/// IDs in direct paths use the edge's ID_RE shape: opaque ASCII tokens, no
/// slashes or spaces, so a path segment cannot traverse a key.
fn valid_chat_or_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Percent-decode one path segment; `None` for a malformed escape or non-UTF-8.
fn decode_path_segment(segment: &str) -> Option<String> {
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = nibble(bytes[i + 1])?;
            let lo = nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Tool part ids (`tool-1`, `call_x`, `m1#c1`, `.diff` suffix) — wider than
/// ID_RE, but still no slashes, so a part cannot traverse keys.
fn valid_part_id(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 200
        && part.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'#' | b'~' | b'-')
        })
}

fn route_http(head: &Head, body: &[u8], rooms: &DirectRooms, host_device_id: &str) -> HttpReply {
    let path = head.path();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match (head.method.as_str(), segments.as_slice()) {
        ("GET", ["registry", _org, "rows"]) => {
            let since = head
                .query("since")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let device = head.query("device");
            let beat = head.query("beat").as_deref() == Some("1");
            HttpReply::text(
                200,
                rooms.registry().rows_answer(since, device.as_deref(), beat),
            )
        }
        ("POST", ["registry", _org, "push"]) => {
            let device = head.query("device").unwrap_or_default();
            match std::str::from_utf8(body) {
                Ok(text) => match rooms.registry().push_body(&device, text) {
                    Ok(ack) => HttpReply::text(200, ack),
                    Err((status, message)) => HttpReply::text(status, message),
                },
                Err(_) => HttpReply::text(400, r#"{"t":"error","code":"invalid_op"}"#),
            }
        }
        ("GET", ["chat2", chat, "checkpoint"]) => {
            rooms.chat(chat).checkpoint_get(head.range_start())
        }
        ("POST", ["chat2", chat, "checkpoint"]) => {
            let room = rooms.chat(chat);
            let seq = head
                .query("seqCovered")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let staged = head.query("staged").and_then(|v| v.parse().ok());
            let frontier = head
                .header("x-chat2-frontier")
                .map(decode_base64)
                .unwrap_or_default();
            room.checkpoint_post(seq, frontier, staged, body.to_vec())
        }
        ("POST", ["chat2", chat, "checkpoint-part"]) => {
            let room = rooms.chat(chat);
            let offset = head
                .query("offset")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            room.checkpoint_part(offset, body.to_vec())
        }
        ("GET", ["chat2", chat, "rows"]) => {
            let room = rooms.chat(chat);
            let after = head
                .query("after")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let device = head.query("device");
            HttpReply::ok(room.rows_pull(after, device.as_deref()))
        }
        ("POST", ["chat2", chat, "rows"]) => {
            let room = rooms.chat(chat);
            let batch = head.query("batchId").unwrap_or_default();
            let device = head.query("device").unwrap_or_default();
            HttpReply::text(200, room.rows_push(&device, &batch, body.to_vec()))
        }
        ("POST", ["chat2", chat, "heal"]) => rooms.chat(chat).heal(),
        ("GET", ["device", device, "status"]) if valid_chat_or_device_id(device) => {
            // The direct host is one machine: its own host socket is live
            // while it answers, proving the device its peer row names is up.
            HttpReply::json(
                200,
                &serde_json::json!({ "hostConnected": *device == host_device_id }),
            )
        }
        (method @ ("PUT" | "GET" | "HEAD"), ["blob", chat, raw_part])
            if valid_chat_or_device_id(chat) =>
        {
            let Some(part) = decode_path_segment(raw_part) else {
                return HttpReply::json(400, &serde_json::json!({ "error": "bad part id" }));
            };
            if !valid_part_id(&part) {
                return HttpReply::json(400, &serde_json::json!({ "error": "bad part id" }));
            }
            if method == "PUT" {
                if body.len() > rooms::MAX_TOOL_BLOB_BYTES {
                    return HttpReply::json(413, &serde_json::json!({ "error": "too_large" }));
                }
                let content_type = head
                    .header("content-type")
                    .unwrap_or("text/plain; charset=utf-8")
                    .to_owned();
                let bytes = rooms.put_blob(chat, &part, &content_type, body.to_vec());
                return HttpReply::json(
                    200,
                    &serde_json::json!({ "ok": true, "bytes": bytes }),
                );
            }
            let Some(blob) = rooms.get_blob(chat, &part) else {
                return HttpReply::json(404, &serde_json::json!({ "error": "not_found" }));
            };
            return HttpReply {
                status: 200,
                headers: vec![
                    ("content-type", blob.content_type),
                    ("cache-control", "private, max-age=300".into()),
                ],
                body: if method == "GET" { blob.body } else { Vec::new() },
            };
        }
        (_, ["blob", ..]) => HttpReply::json(405, &serde_json::json!({ "error": "method not allowed" })),
        ("GET", ["healthz"] | ["health"]) => HttpReply::json(
            200,
            &serde_json::json!({ "product": crate::tailscale::HostIdentity::PRODUCT }),
        ),
        (_, ["registry", ..] | ["chat2", ..]) => {
            HttpReply::text(405, r#"{"error":"method not allowed"}"#)
        }
        _ => HttpReply::not_found(),
    }
}

fn decode_base64(value: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_client::{ChatClient, ChatDocSink, CheckpointFetcher, RowImportOutcome};
    use crate::chat_frames::{self, decode, frame_type};
    use crate::types::{SyncError, UrlProvider};
    use futures::future::BoxFuture;
    use futures::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    async fn start() -> (DirectServer, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let identity = DirectIdentity::load_or_create(dir.path()).unwrap();
        let server = DirectServer::start("127.0.0.1:0".parse().unwrap(), identity)
            .await
            .unwrap();
        (server, dir)
    }

    #[test]
    fn device_ws_role_follows_pairing_intent_not_platform() {
        let device = |id: &str, platform: Option<&str>, role: DeviceWsRole| PairedDevice {
            id: id.to_owned(),
            name: id.to_owned(),
            token: "t".into(),
            platform: platform.map(str::to_owned),
            role,
            paired_at: 0,
            legacy: false,
        };
        for viewer in [
            device(super::super::pairing::DEFAULT_DEVICE_ID, None, DeviceWsRole::Viewer),
            device(super::super::pairing::LEGACY_DEVICE_ID, None, DeviceWsRole::Viewer),
            device("phone", Some("ios"), DeviceWsRole::Viewer),
            device("phone", Some("android"), DeviceWsRole::Viewer),
            device("phone", Some("ipados"), DeviceWsRole::Viewer),
            // An approved desktop used as a UI viewer is still a viewer.
            device("viewer-desktop", Some("macos"), DeviceWsRole::Viewer),
            device("viewer-desktop", Some("linux"), DeviceWsRole::Viewer),
            // A row from before roles were recorded defaults to viewer.
            PairedDevice {
                id: "legacy-desktop".into(),
                name: "legacy".into(),
                token: "t".into(),
                platform: Some("macos".into()),
                role: DeviceWsRole::Viewer,
                paired_at: 0,
                legacy: false,
            },
        ] {
            assert_eq!(
                DeviceWsRole::of(&viewer),
                DeviceWsRole::Viewer,
                "{viewer:?}"
            );
        }
        for peer in [
            device("engine-a", Some("macos"), DeviceWsRole::Peer),
            device("engine-b", Some("linux"), DeviceWsRole::Peer),
            device("engine-c", Some("windows"), DeviceWsRole::Peer),
        ] {
            assert_eq!(DeviceWsRole::of(&peer), DeviceWsRole::Peer, "{peer:?}");
        }
        // Even an explicit peer role never turns the host or legacy row into a
        // mesh peer: those bearers are this machine's own viewer credentials.
        assert_eq!(
            DeviceWsRole::of(&device(
                super::super::pairing::DEFAULT_DEVICE_ID,
                Some("macos"),
                DeviceWsRole::Peer
            )),
            DeviceWsRole::Viewer
        );
    }

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn dial(server: &DirectServer, path: &str, token: &str) -> Socket {
        let url = format!(
            "wss://127.0.0.1:{}{}?token={}",
            server.port(),
            path,
            token
        );
        let request = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url.as_str()).unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let tls = crate::direct::pinned_client_config(server.fingerprint()).unwrap();
        let (ws, _) = tokio_tungstenite::client_async_tls_with_config(
            request,
            tcp,
            None,
            Some(tokio_tungstenite::Connector::Rustls(tls)),
        )
        .await
        .expect("dial");
        ws
    }

    async fn next_text(ws: &mut Socket) -> Value {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
                .await
                .expect("frame within deadline")
            {
                Some(Ok(WsMessage::Text(text))) => return serde_json::from_str(&text).unwrap(),
                Some(Ok(_)) => continue,
                other => panic!("socket ended: {other:?}"),
            }
        }
    }

    async fn dial_query(
        server: &DirectServer,
        path: &str,
        token: &str,
        query: &str,
    ) -> Socket {
        let url = format!(
            "wss://127.0.0.1:{}{}?token={}&{}",
            server.port(),
            path,
            token,
            query
        );
        let request = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url.as_str()).unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let tls = crate::direct::pinned_client_config(server.fingerprint()).unwrap();
        let (ws, _) = tokio_tungstenite::client_async_tls_with_config(
            request,
            tcp,
            None,
            Some(tokio_tungstenite::Connector::Rustls(tls)),
        )
        .await
        .expect("dial");
        ws
    }

    async fn next_matching(ws: &mut Socket, mut pick: impl FnMut(&Value) -> bool) -> Value {
        loop {
            let value = next_text(ws).await;
            if pick(&value) {
                return value;
            }
        }
    }

    async fn next_binary(ws: &mut Socket) -> crate::chat_frames::WireFrame {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
                .await
                .expect("frame within deadline")
            {
                Some(Ok(WsMessage::Binary(bytes))) => return decode(&bytes).expect("frame"),
                Some(Ok(_)) => continue,
                other => panic!("socket ended: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn the_registry_room_merges_pushes_and_fans_them_out() {
        let (server, _dir) = start().await;
        let mut a = dial(&server, "/registry/org/ws", &server.token()).await;
        let mut b = dial(&server, "/registry/org/ws", &server.token()).await;
        for ws in [&mut a, &mut b] {
            ws.send(WsMessage::Text(
                json!({"t":"hello","cursor":null,"device":"dev"}).to_string().into(),
            ))
            .await
            .unwrap();
            let state = next_text(ws).await;
            assert_eq!(state["t"], "state");
            assert_eq!(state["seq"], 0);
        }
        a.send(WsMessage::Text(
            json!({
                "t":"push",
                "batch":"b1",
                "ops":[{"kind":"chat","id":"c1","op":"upsert","set":{"title":"hi"},"hlc":"0000000000001-0000-dev"}],
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        // The other socket sees the row; the pusher then gets its ack.
        let rows = next_text(&mut b).await;
        assert_eq!(rows["t"], "rows");
        assert_eq!(rows["seq"], 1);
        assert_eq!(rows["rows"][0]["id"], "c1");
        // The pusher's own broadcast copy comes first (the DO's order), then
        // its ack.
        let echoed = next_text(&mut a).await;
        assert_eq!(echoed["t"], "rows");
        let ack = next_text(&mut a).await;
        assert_eq!(ack["t"], "ack");
        assert_eq!(ack["batch"], "b1");
        assert_eq!(ack["applied"], 1);
        assert_eq!(server.rooms().registry().seq(), 1);

        // Presence never echoes to its sender.
        a.send(WsMessage::Text(
            json!({"t":"presence","at":1234}).to_string().into(),
        ))
        .await
        .unwrap();
        let presence = next_text(&mut b).await;
        assert_eq!(presence["t"], "presence");
        assert_eq!(presence["at"], 1234);
        assert_eq!(
            server.rooms().registry().presence_of("dev"),
            Some(1234)
        );
    }

    #[tokio::test]
    async fn a_chat_room_answers_hello_rows_and_push_with_the_edge_frames() {
        let (server, _dir) = start().await;
        let mut ws = dial(&server, "/chat2/chat-1/ws", &server.token()).await;
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::HELLO,
                &json!({"cursor":0,"device":"dev-a"}),
                &[],
            )
            .into(),
        ))
        .await
        .unwrap();
        let state = next_binary(&mut ws).await;
        assert_eq!(state.kind, frame_type::STATE);
        assert_eq!(state.header["headSeq"], 0);
        assert_eq!(state.header["checkpointSeq"], 0);

        // Rows request for an empty room: just the terminator.
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::ROWS_REQ,
                &json!({"after":0,"excludeOwn":false}),
                &[],
            )
            .into(),
        ))
        .await
        .unwrap();
        let done = next_binary(&mut ws).await;
        assert_eq!(done.kind, frame_type::ROWS_DONE);
        assert_eq!(done.header["headSeq"], 0);

        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::PUSH,
                &json!({"batchId":"batch-1"}),
                b"loro-update",
            )
            .into(),
        ))
        .await
        .unwrap();
        let row = next_binary(&mut ws).await;
        assert_eq!(row.kind, frame_type::ROW);
        assert_eq!(row.header["seq"], 1);
        assert_eq!(row.header["device"], "dev-a");
        assert_eq!(row.payload, b"loro-update");
        let ack = next_binary(&mut ws).await;
        assert_eq!(ack.kind, frame_type::ACK);
        assert_eq!(ack.header["batchId"], "batch-1");
        assert_eq!(ack.header["seq"], 1);

        // A replayed batch is deduped, not appended.
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::PUSH,
                &json!({"batchId":"batch-1"}),
                b"loro-update",
            )
            .into(),
        ))
        .await
        .unwrap();
        let dup = next_binary(&mut ws).await;
        assert_eq!(dup.kind, frame_type::ACK);
        assert_eq!(dup.header["dup"], true);
        assert_eq!(server.rooms().chat("chat-1").head_seq(), 1);
    }

    #[tokio::test]
    async fn a_chat_join_notifies_the_host_only_when_the_room_needs_reseeding() {
        let (server, _dir) = start().await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let seen_by_handler = seen.clone();
        server.set_chat_join_handler(Arc::new(move |chat: &str, device: &str| {
            seen_by_handler
                .lock()
                .unwrap()
                .push((chat.to_owned(), device.to_owned()));
        }));
        let wait_seen = |count: usize, seen: Arc<std::sync::Mutex<Vec<(String, String)>>>| async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while seen.lock().unwrap().len() < count {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "join handler was not called"
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        let hello = |cursor: u64, device: &'static str| {
            chat_frames::encode(
                frame_type::HELLO,
                &json!({"cursor": cursor, "device": device}),
                &[],
            )
        };

        // An empty room (no checkpoint) wakes its host for a viewer join.
        let mut first = dial(&server, "/chat2/cold/ws", &server.token()).await;
        first
            .send(WsMessage::Binary(hello(0, "viewer-a").into()))
            .await
            .unwrap();
        assert_eq!(next_binary(&mut first).await.kind, frame_type::STATE);
        wait_seen(1, seen.clone()).await;
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[("cold".to_owned(), "viewer-a".to_owned())]
        );

        // Once the host has posted its checkpoint, a caught-up viewer needs no
        // host wake; a viewer ahead of the room (lost state) still does.
        assert_eq!(
            server
                .rooms()
                .chat("cold")
                .checkpoint_post(0, Vec::new(), None, vec![1])
                .status,
            200
        );
        let mut caught_up = dial(&server, "/chat2/cold/ws", &server.token()).await;
        caught_up
            .send(WsMessage::Binary(hello(0, "viewer-b").into()))
            .await
            .unwrap();
        assert_eq!(next_binary(&mut caught_up).await.kind, frame_type::STATE);
        let mut ahead = dial(&server, "/chat2/cold/ws", &server.token()).await;
        ahead
            .send(WsMessage::Binary(hello(2, "viewer-c").into()))
            .await
            .unwrap();
        assert_eq!(next_binary(&mut ahead).await.kind, frame_type::STATE);
        wait_seen(2, seen.clone()).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[
                ("cold".to_owned(), "viewer-a".to_owned()),
                ("cold".to_owned(), "viewer-c".to_owned()),
            ],
            "only the empty room and the ahead viewer notified the host"
        );
    }

    #[tokio::test]
    async fn a_chat_socket_answers_the_keepalive_pair() {
        let (server, _dir) = start().await;
        let mut ws = dial(&server, "/chat2/c/ws", &server.token()).await;
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::HELLO,
                &json!({"device":"dev-a","cursor":0}),
                &[],
            )
            .into(),
        ))
        .await
        .unwrap();
        let state = next_binary(&mut ws).await;
        assert_eq!(state.kind, frame_type::STATE);
        // The client's pump sends this every 15 s; the edge answers the pair
        // automatically. An unanswered chat socket goes silent past the 45 s
        // lease, and every idle room is torn down and redialed.
        ws.send(WsMessage::Text("ping".into())).await.unwrap();
        let answer = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
                .await
                .expect("a keepalive answer within the deadline")
            {
                Some(Ok(WsMessage::Text(text))) => break text.to_string(),
                Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                other => panic!("socket ended without a pong: {other:?}"),
            }
        };
        assert_eq!(answer, "pong");
    }

    #[tokio::test]
    async fn a_first_checkpoint_keeps_the_joined_viewer_socket_connected() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let token = server.token();
        let token = token.as_str();
        let mut ws = dial(&server, "/chat2/c/ws", token).await;
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::HELLO,
                &json!({"device":"phone","cursor":0}),
                &[],
            )
            .into(),
        ))
        .await
        .unwrap();
        let state = next_binary(&mut ws).await;
        assert_eq!(state.kind, frame_type::STATE);
        assert_eq!(state.header["checkpointSize"], 0);

        // The host posts its first checkpoint while the viewer is joined to
        // the empty room. The viewer must stay connected and receive the
        // checkpoint in-band instead of having its TCP socket torn down.
        let http = pinned_http(server.fingerprint());
        let res = http
            .post(format!("{base}/chat2/c/checkpoint?seqCovered=1"))
            .bearer_auth(token)
            .header("x-chat2-frontier", "ZnJvbnRpZXI=")
            .body(b"snapshot-bytes".to_vec())
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success(), "{}", res.status());

        // The socket is still usable after the checkpoint commit.
        ws.send(WsMessage::Binary(
            chat_frames::encode(frame_type::PROBE, &json!({}), &[]).into(),
        ))
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                    let frame = decode(&bytes).expect("frame");
                    if frame.kind == frame_type::PROBE_OK {
                        break;
                    }
                }
                Ok(Some(Ok(WsMessage::Text(text)))) if text == "pong" => continue,
                Ok(Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_)))) => continue,
                other => panic!(
                    "viewer socket closed after the first checkpoint: {other:?}"
                ),
            }
        }
    }

    #[tokio::test]
    async fn a_first_checkpoint_sends_the_updated_state_to_a_joined_reader() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let token = server.token();
        let token = token.as_str();
        let mut ws = dial(&server, "/chat2/c/ws", token).await;
        ws.send(WsMessage::Binary(
            chat_frames::encode(
                frame_type::HELLO,
                &json!({"device":"dev-b","cursor":0}),
                &[],
            )
            .into(),
        ))
        .await
        .unwrap();
        let state = next_binary(&mut ws).await;
        assert_eq!(state.kind, frame_type::STATE);
        assert_eq!(state.header["checkpointSize"], 0);

        // The host posts its checkpoint after the reader joined the empty
        // room: the room announces it in-band instead of dropping the socket.
        let http = pinned_http(server.fingerprint());
        let res = http
            .post(format!("{base}/chat2/c/checkpoint?seqCovered=1"))
            .bearer_auth(token)
            .header("x-chat2-frontier", "ZnJvbnRpZXI=")
            .body(b"snapshot-bytes".to_vec())
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success(), "{}", res.status());

        let updated = next_binary(&mut ws).await;
        assert_eq!(updated.kind, frame_type::STATE);
        assert_eq!(updated.header["checkpointSeq"], 1);
        assert_eq!(updated.header["checkpointSize"], 14);
        assert_eq!(updated.payload, b"frontier");
    }

    #[derive(Default)]
    struct ImportingSink {
        checkpoints: std::sync::Mutex<Vec<(Vec<u8>, u64)>>,
        rows: std::sync::Mutex<Vec<(Vec<u8>, u64)>>,
        imported: std::sync::atomic::AtomicBool,
    }

    impl ChatDocSink for ImportingSink {
        fn apply_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome {
            self.rows.lock().unwrap().push((bytes.to_vec(), cursor));
            RowImportOutcome::Applied
        }

        fn apply_checkpoint(&self, bytes: &[u8], cursor: u64) -> Result<(), String> {
            self.checkpoints
                .lock()
                .unwrap()
                .push((bytes.to_vec(), cursor));
            self.imported
                .store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        }

        fn contains_frontier(&self, _frontier: &[u8]) -> bool {
            self.imported.load(std::sync::atomic::Ordering::Acquire)
        }

        fn advance_cursor(&self, _cursor: u64) {}
    }

    struct PinnedChatUrl {
        url: String,
        tls: Arc<rustls::ClientConfig>,
    }

    impl UrlProvider for PinnedChatUrl {
        fn url(&self) -> BoxFuture<'static, Result<String, SyncError>> {
            let url = self.url.clone();
            Box::pin(async move { Ok(url) })
        }

        fn tls(&self) -> Option<Arc<rustls::ClientConfig>> {
            Some(self.tls.clone())
        }
    }

    struct HttpCheckpointFetcher {
        url: String,
        token: String,
        http: reqwest::Client,
    }

    impl CheckpointFetcher for HttpCheckpointFetcher {
        fn fetch(&self) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
            let url = self.url.clone();
            let token = self.token.clone();
            let http = self.http.clone();
            Box::pin(async move {
                let response = http
                    .get(&url)
                    .bearer_auth(token)
                    .send()
                    .await
                    .map_err(|err| SyncError::WebSocket(err.to_string()))?;
                if !response.status().is_success() {
                    return Err(SyncError::Protocol(format!(
                        "checkpoint HTTP {}",
                        response.status()
                    )));
                }
                response
                    .bytes()
                    .await
                    .map(|bytes| bytes.to_vec())
                    .map_err(|err| SyncError::WebSocket(err.to_string()))
            })
        }
    }

    #[tokio::test]
    async fn a_first_checkpoint_is_imported_in_band_without_reconnecting() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let token = server.token();
        let room = server.rooms().chat("c");
        room.rows_push("host", "b1", b"update-1".to_vec());

        let sink = Arc::new(ImportingSink::default());
        let tls = crate::direct::pinned_client_config(server.fingerprint()).unwrap();
        let client = ChatClient::connect_via(
            Arc::new(PinnedChatUrl {
                url: format!(
                    "wss://127.0.0.1:{}/chat2/c/ws?token={token}",
                    server.port()
                ),
                tls,
            }),
            sink.clone(),
            Arc::new(HttpCheckpointFetcher {
                url: format!("{base}/chat2/c/checkpoint"),
                token: token.clone(),
                http: pinned_http(server.fingerprint()),
            }),
            "phone",
            0,
        )
        .await
        .expect("viewer joins the empty room");
        assert_eq!(
            *sink.rows.lock().unwrap(),
            vec![(b"update-1".to_vec(), 1)],
            "initial row backfill landed"
        );

        // The host posts its first checkpoint while the viewer is joined.
        let http = pinned_http(server.fingerprint());
        let res = http
            .post(format!("{base}/chat2/c/checkpoint?seqCovered=1"))
            .bearer_auth(&token)
            .header("x-chat2-frontier", "ZnJvbnRpZXI=")
            .body(b"snapshot-bytes".to_vec())
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success(), "{}", res.status());

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while sink.checkpoints.lock().unwrap().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "viewer did not import the checkpoint in-band"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            *sink.checkpoints.lock().unwrap(),
            vec![(b"snapshot-bytes".to_vec(), 1)]
        );
        let stats = client.stats();
        assert!(stats.connected, "same socket is still connected: {stats:?}");
        assert_eq!(stats.disconnects, 0, "no reconnect for the checkpoint: {stats:?}");
        assert_eq!(stats.rejoins, 0, "no rejoin for the checkpoint: {stats:?}");

        // And the same socket still carries live rows afterwards.
        room.rows_push("host", "b2", b"update-2".to_vec());
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !sink
            .rows
            .lock()
            .unwrap()
            .contains(&(b"update-2".to_vec(), 2))
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "live row after the checkpoint did not arrive"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(client.stats().disconnects, 0);
        client.shutdown().await;
    }

    #[tokio::test]
    async fn the_checkpoint_is_range_resumable_and_http_rows_match_the_socket() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let http = pinned_http(server.fingerprint());
        let token = server.token();
        let token = token.as_str();
        // No checkpoint yet.
        let res = http
            .get(format!("{base}/chat2/c/checkpoint"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 404);

        // Rows pushed over HTTPS come back over HTTPS and over the socket.
        let ack: Value = http
            .post(format!("{base}/chat2/c/rows?batchId=b1&device=dev-a"))
            .bearer_auth(token)
            .body(b"payload".to_vec())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ack["batchId"], "b1");
        assert_eq!(ack["seq"], 1);
        let pull = http
            .get(format!("{base}/chat2/c/rows?after=0&device=dev-b"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let frames = split_pull(&pull);
        assert_eq!(frames.len(), 3, "state + row + rowsDone");
        assert_eq!(frames[0].kind, frame_type::STATE);
        assert_eq!(frames[1].kind, frame_type::ROW);
        assert_eq!(frames[1].payload, b"payload");
        assert_eq!(frames[2].kind, frame_type::ROWS_DONE);

        // A checkpoint covering seq 1 prunes the row and serves Range.
        let res = http
            .post(format!("{base}/chat2/c/checkpoint?seqCovered=1"))
            .bearer_auth(token)
            .header("x-chat2-frontier", "ZnJvbnRpZXI=")
            .body(b"snapshot-bytes".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(server.rooms().chat("c").row_count(), 0);
        let res = http
            .get(format!("{base}/chat2/c/checkpoint"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers()["x-chat2-checkpoint-seq"], "1");
        assert_eq!(res.bytes().await.unwrap().as_ref(), b"snapshot-bytes");
        let res = http
            .get(format!("{base}/chat2/c/checkpoint"))
            .bearer_auth(token)
            .header("range", "bytes=9-")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 206);
        assert_eq!(res.bytes().await.unwrap().as_ref(), b"bytes");
    }

    #[test]
    fn rows_no_checkpoint_covers_are_kept_past_the_cap() {
        // A room at its row cap with no checkpoint must keep its rows: the
        // device that pairs tomorrow imports the checkpoint and asks for the
        // rows above it, so a row dropped here is history nobody can serve.
        let rooms = DirectRooms::new();
        let room = rooms.chat("c");
        let pushed = crate::direct::rooms::MAX_STORED_ROWS + 32;
        for n in 1..=pushed {
            room.rows_push("host", &format!("b{n}"), vec![7; 8]);
        }
        assert_eq!(room.head_seq(), pushed as u64);
        assert_eq!(
            room.row_count(),
            pushed,
            "an uncovered row was dropped, and the room cannot hand it back"
        );
        assert_eq!(room.checkpoint(), None);
        // A late reader starts at zero, not past history it cannot get.
        let (state, _, _) = room.state_frame(0);
        let frame = decode(&state).unwrap();
        assert_eq!(frame.header["seqFloor"], 0);
        assert_eq!(frame.header["headSeq"], pushed as u64);
        assert_eq!(frame.header["rowCount"], pushed as u64);

        // The host's checkpoint retires exactly what it covers.
        let res = room.checkpoint_post(pushed as u64, b"frontier".to_vec(), None, b"snap".to_vec());
        assert_eq!(res.status, 200);
        assert_eq!(room.row_count(), 0);
        assert_eq!(room.checkpoint(), Some((pushed as u64, 4)));
        let (state, _, _) = room.state_frame(0);
        let frame = decode(&state).unwrap();
        assert_eq!(frame.header["seqFloor"], pushed as u64);
        assert_eq!(frame.header["checkpointSeq"], pushed as u64);

        // New rows above that floor are kept whole, cap or no cap.
        for n in 1..=8 {
            room.rows_push("host", &format!("n{n}"), vec![7; 8]);
        }
        assert_eq!(room.row_count(), 8);
        let (state, _, _) = room.state_frame(pushed as u64 + 8);
        assert_eq!(decode(&state).unwrap().header["seqFloor"], pushed as u64);
    }

    #[tokio::test]
    async fn tool_sidecar_blobs_round_trip_and_enforce_auth_and_limits() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let http = pinned_http(server.fingerprint());
        let token = server.token();

        // No bearer, no blob.
        let unauth = http
            .put(format!("{base}/blob/chat-1/part-01"))
            .body("x")
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status().as_u16(), 401);

        let text = "full tool output — line one\nline two, much longer than the summary";
        let put = http
            .put(format!("{base}/blob/chat-1/part-01"))
            .bearer_auth(&token)
            .header("content-type", "text/plain; charset=utf-8")
            .body(text)
            .send()
            .await
            .unwrap();
        assert_eq!(put.status().as_u16(), 200, "{:?}", put.text().await);
        let get = http
            .get(format!("{base}/blob/chat-1/part-01"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(get.status().as_u16(), 200);
        assert!(
            get.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("text/plain")),
            "content type round-trips"
        );
        assert_eq!(get.text().await.unwrap(), text);
        let head = http
            .head(format!("{base}/blob/chat-1/part-01"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(head.status().as_u16(), 200);
        assert!(head.bytes().await.unwrap().is_empty());

        // `.diff` is its own key next to the output key.
        let diff = http
            .put(format!("{base}/blob/chat-1/part-01.diff"))
            .bearer_auth(&token)
            .body("diff body")
            .send()
            .await
            .unwrap();
        assert_eq!(diff.status().as_u16(), 200);
        let diff_get = http
            .get(format!("{base}/blob/chat-1/part-01.diff"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(diff_get.text().await.unwrap(), "diff body");

        // '#'-bearing part ids travel percent-encoded and stay distinct.
        for (part, body) in [("m1%23c1", "payload of m1#c1"), ("m1%23c2", "payload of m1#c2")] {
            let res = http
                .put(format!("{base}/blob/chat-1/{part}"))
                .bearer_auth(&token)
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status().as_u16(), 200);
        }
        for (part, body) in [("m1%23c1", "payload of m1#c1"), ("m1%23c2", "payload of m1#c2")] {
            let res = http
                .get(format!("{base}/blob/chat-1/{part}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(res.text().await.unwrap(), body);
        }
        let truncated = http
            .get(format!("{base}/blob/chat-1/m1"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(truncated.status().as_u16(), 404);

        // Traversal and malformed escapes are refused before storage.
        for bad in ["%2E%2E%2Fescape", "a%2Fb", "bad%zzescape"] {
            let res = http
                .put(format!("{base}/blob/chat-1/{bad}"))
                .bearer_auth(&token)
                .body("x")
                .send()
                .await
                .unwrap();
            assert!(
                matches!(res.status().as_u16(), 400 | 404),
                "{bad} -> {}",
                res.status()
            );
        }
        let huge = vec![b'x'; rooms::MAX_TOOL_BLOB_BYTES + 1];
        let too_big = http
            .put(format!("{base}/blob/chat-1/part-big"))
            .bearer_auth(&token)
            .body(huge)
            .send()
            .await
            .unwrap();
        assert_eq!(too_big.status().as_u16(), 413);

        // The relay-presence probe route names the host device as live.
        let host_id = server.device_id().to_owned();
        let live: Value = http
            .get(format!("{base}/device/{host_id}/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(live["hostConnected"], json!(true));
        let other: Value = http
            .get(format!("{base}/device/other/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(other["hostConnected"], json!(false));
    }

    #[tokio::test]
    async fn preview_signaling_exchanges_catalogs_and_signals_without_traffic() {
        let (server, _dir) = start().await;
        let token = server.token();
        let mut a = dial_query(&server, "/preview/local/ws", &token, "device=dev-a").await;
        let mut b = dial_query(&server, "/preview/local/ws", &token, "device=dev-b").await;

        let service = json!({
            "id": "svc-1",
            "projectId": "proj-1",
            "projectName": "Project",
            "projectCwd": "/work/project",
            "deviceId": "dev-a",
            "deviceName": "Dev A",
            "hostname": "mac.project.localhost",
            "name": "vite",
            "cwd": "/work/project",
            "port": 5173,
            "pid": 42,
            "startedAt": 1,
            "zeronOwned": true,
        });
        a.send(WsMessage::Text(
            json!({"type":"catalog", "services":[service]}).to_string().into(),
        ))
        .await
        .unwrap();
        let seen = next_matching(&mut b, |v| {
            v["type"] == json!("catalog")
                && v["device"] == json!("dev-a")
                && v["services"].as_array().is_some_and(|s| !s.is_empty())
        })
        .await;
        assert_eq!(seen["services"][0]["id"], json!("svc-1"));
        assert_eq!(seen["services"][0]["hostname"], json!("mac.project.localhost"));

        b.send(WsMessage::Text(
            json!({"type":"signal", "to":"dev-a", "signal":{"kind":"connect", "session":"s1"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let signal = next_matching(&mut a, |v| v["type"] == json!("signal")).await;
        assert_eq!(signal["from"], json!("dev-b"));
        assert_eq!(signal["signal"]["kind"], json!("connect"));
        assert_eq!(signal["signal"]["session"], json!("s1"));

        // Signaling a device that is not here answers the sender with gone.
        b.send(WsMessage::Text(
            json!({"type":"signal", "to":"dev-missing", "signal":{"kind":"connect", "session":"s2"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let gone = next_matching(&mut b, |v| v["type"] == json!("gone")).await;
        assert_eq!(gone["device"], json!("dev-missing"));

        // Keepalive pair expected by the preview signaling client.
        a.send(WsMessage::Text("ping".into())).await.unwrap();
        let pong = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), a.next())
                .await
                .unwrap()
            {
                Some(Ok(WsMessage::Text(text))) if text == "pong" => break true,
                Some(Ok(_)) => continue,
                other => panic!("no pong: {other:?}"),
            }
        };
        assert!(pong);
    }

    #[tokio::test]
    async fn a_bad_token_or_a_foreign_certificate_never_reaches_a_room() {
        let (server, _dir) = start().await;
        // Wrong token: the upgrade is refused with 401 before tungstenite.
        let url = format!("wss://127.0.0.1:{}/chat2/c/ws?token=wrong", server.port());
        let request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
                url.as_str(),
            )
            .unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let tls = crate::direct::pinned_client_config(server.fingerprint()).unwrap();
        let result = tokio_tungstenite::client_async_tls_with_config(
            request,
            tcp,
            None,
            Some(tokio_tungstenite::Connector::Rustls(tls)),
        )
        .await;
        assert!(result.is_err(), "a bad token must not upgrade");

        // A pin from another host fails the handshake.
        let other = tempfile::tempdir().unwrap();
        let other_identity = DirectIdentity::load_or_create(other.path()).unwrap();
        let url = format!(
            "wss://127.0.0.1:{}/chat2/c/ws?token={}",
            server.port(),
            server.token()
        );
        let request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
                url.as_str(),
            )
            .unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let tls = crate::direct::pinned_client_config(&other_identity.fingerprint).unwrap();
        let result = tokio_tungstenite::client_async_tls_with_config(
            request,
            tcp,
            None,
            Some(tokio_tungstenite::Connector::Rustls(tls)),
        )
        .await;
        assert!(result.is_err(), "a foreign pin must fail the handshake");
    }

    /// What the client's HTTPS pull parser does: u32-LE length-prefixed frames.
    fn split_pull(body: &[u8]) -> Vec<crate::chat_frames::WireFrame> {
        let mut out = Vec::new();
        let mut off = 0usize;
        while off + 4 <= body.len() {
            let len = u32::from_le_bytes(body[off..off + 4].try_into().unwrap()) as usize;
            off += 4;
            if off + len > body.len() {
                break;
            }
            if let Some(frame) = decode(&body[off..off + len]) {
                out.push(frame);
            }
            off += len;
        }
        out
    }

    fn pinned_http(fingerprint: &str) -> reqwest::Client {
        crate::direct::pinned_http_client(fingerprint).unwrap()
    }

    async fn pair_until_answered(
        server: &DirectServer,
        name: &str,
        platform: Option<&str>,
    ) -> (u16, Value) {
        pair_until_answered_at(&server.local_url(), server.fingerprint(), name, platform).await
    }

    /// Ask and then poll like a real device: the answer is `202` at first, and
    /// the device comes back with its secret until a person approves it.
    async fn pair_until_answered_at(
        base: &str,
        fingerprint: &str,
        name: &str,
        platform: Option<&str>,
    ) -> (u16, Value) {
        let (status, body) = ask_to_pair_at(
            base,
            fingerprint,
            &json!({ "name": name, "platform": platform }),
        )
        .await;
        assert_eq!(status, 202, "{body}");
        let id = body["requestId"].as_str().unwrap().to_owned();
        let secret = body["requestSecret"].as_str().unwrap().to_owned();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let (status, body) = ask_to_pair_at(
                base,
                fingerprint,
                &json!({ "name": name, "requestId": id, "requestSecret": secret }),
            )
            .await;
            if status != 202 {
                return (status, body);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the ask was never approved"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// One ask for a pairing, from a device holding no bearer.
    async fn ask_to_pair(
        server: &DirectServer,
        body: &serde_json::Value,
    ) -> (u16, Value) {
        ask_to_pair_at(&server.local_url(), server.fingerprint(), body).await
    }

    /// The same ask, addressed by value so it can run in its own task.
    async fn ask_to_pair_at(
        base: &str,
        fingerprint: &str,
        body: &serde_json::Value,
    ) -> (u16, Value) {
        let http = pinned_http(fingerprint);
        let reply = http
            .post(format!("{base}/direct/pair-requests"))
            .json(body)
            .send()
            .await
            .expect("the ask reaches the host");
        let status = reply.status().as_u16();
        (status, reply.json().await.unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn healthz_names_the_product_and_the_machine_without_a_bearer() {
        let (server, _dir) = start().await;
        let http = pinned_http(server.fingerprint());
        // No token: a discovery sweep has none yet.
        let reply = http
            .get(format!("{}/healthz", server.local_url()))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status().as_u16(), 200);
        assert_eq!(
            reply.headers()["content-type"],
            "application/json",
            "a bare 200 could be any listener"
        );
        let body: crate::tailscale::HostIdentity =
            serde_json::from_str(&reply.text().await.unwrap()).unwrap();
        assert!(body.is_crosspond());
        assert_eq!(body.name, server.device_name());
        assert_eq!(body.port, server.port());
        assert!(body.pairing, "per-device pairing is offered");
        // `/health` is the same answer, so the client's probe needs no case.
        let alias: crate::tailscale::HostIdentity = http
            .get(format!("{}/health", server.local_url()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(alias, body);
    }

    #[tokio::test]
    async fn an_unpaired_device_asks_a_person_and_gets_its_own_bearer() {
        let (server, _dir) = start().await;
        let host_token = server.token();
        assert!(
            server.devices().iter().any(|device| device.token == host_token),
            "the host's own bearer is a device entry"
        );

        // A device with no bearer polls; the host sees the ask and approves.
        let ask = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                pair_until_answered_at(&base, &fingerprint, "Wing's iPhone", Some("ios")).await
            })
        };
        // Wait for the ask to land (a person would see it in Settings).
        let request = wait_for_request(&server, "Wing's iPhone").await;
        assert_eq!(request.platform.as_deref(), Some("ios"));
        let approved = server.approve_pairing(&request.id).expect("approved");
        assert_ne!(approved.token, host_token, "one bearer per device");

        let (status, body) = ask.await.unwrap();
        assert_eq!(status, 200, "an approval answers the waiting ask: {body}");
        assert_eq!(body["outcome"], "approved");
        assert_eq!(body["token"], approved.token);
        assert_eq!(body["deviceId"], approved.id);

        // The device's own bearer opens the rooms; the host's still does too.
        let http = pinned_http(server.fingerprint());
        for token in [approved.token.as_str(), host_token.as_str()] {
            let reply = http
                .get(format!(
                    "{}/registry/local/rows?since=0&device=dev",
                    server.local_url()
                ))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status().as_u16(), 200, "token {token}");
        }
        // The host's own bearer is not the device's, and vice versa: a
        // device can only be identified by its own.
        let me: Value = http
            .get(format!(
                "{}/direct/pairings/{}",
                server.local_url(),
                approved.token
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(me["name"], "Wing's iPhone");
        assert_eq!(me["deviceId"], approved.id);
        assert_eq!(server.devices().len(), 2, "host + one device");
    }

    #[tokio::test]
    async fn a_revoked_device_is_refused_and_the_others_keep_working() {
        let (server, _dir) = start().await;
        let host_token = server.token();
        let ask = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                pair_until_answered_at(&base, &fingerprint, "old laptop", None).await
            })
        };
        let request = wait_for_request(&server, "old laptop").await;
        let device = server.approve_pairing(&request.id).expect("approved");
        let (status, _) = ask.await.unwrap();
        assert_eq!(status, 200);

        let http = pinned_http(server.fingerprint());
        assert_eq!(
            http.get(format!("{}/registry/local/rows?since=0", server.local_url()))
                .bearer_auth(&device.token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );

        assert!(server.revoke_device(&device.id), "the device was listed");
        assert_eq!(
            http.get(format!("{}/registry/local/rows?since=0", server.local_url()))
                .bearer_auth(&device.token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401,
            "a revoked bearer stops working at once"
        );
        // Everyone else is untouched — that is the point of per-device
        // tokens (a single shared bearer could not do this).
        assert_eq!(
            http.get(format!("{}/registry/local/rows?since=0", server.local_url()))
                .bearer_auth(&host_token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
        // The host's own entry is not revocable (its self-client would lose
        // the rooms with no way back).
        assert!(
            !server.revoke_device(crate::direct::pairing::DEFAULT_DEVICE_ID),
            "the default device is not a pairing"
        );
        assert_eq!(
            http.get(format!("{}/registry/local/rows?since=0", server.local_url()))
                .bearer_auth(&host_token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
    }

    /// A socket this host authenticated before the click must end with the
    /// revocation: a WebSocket is one long request, so checking the bearer
    /// only at the handshake would let a revoked device keep streaming.
    #[tokio::test]
    async fn revocation_cuts_the_devices_live_socket_not_just_its_next_request() {
        let (server, _dir) = start().await;
        let ask = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                pair_until_answered_at(&base, &fingerprint, "doomed phone", None).await
            })
        };
        let request = wait_for_request(&server, "doomed phone").await;
        let device = server.approve_pairing(&request.id).expect("approved");
        let (status, body) = ask.await.unwrap();
        assert_eq!(status, 200, "{body}");

        // The device opens a room and is streaming on it.
        let mut ws = dial(&server, "/registry/org/ws", &device.token).await;
        ws.send(WsMessage::Text(
            json!({"t":"hello","cursor":null,"device":"phone"}).to_string().into(),
        ))
        .await
        .unwrap();
        let state = next_text(&mut ws).await;
        assert_eq!(state["t"], "state");

        // A person revokes it while that socket is open.
        assert!(server.revoke_device(&device.id));

        // The socket ends. Nothing new is accepted on the revoked bearer.
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match ws.next().await {
                    None => return true,
                    Some(Err(_)) => return true,
                    Some(Ok(_)) => continue,
                }
            }
        })
        .await;
        assert!(matches!(ended, Ok(true)), "the live socket survived the revocation");

        let url = format!("wss://127.0.0.1:{}/chat2/c/ws?token={}", server.port(), device.token);
        let request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
                url.as_str(),
            )
            .unwrap();
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let tls = crate::direct::pinned_client_config(server.fingerprint()).unwrap();
        assert!(
            tokio_tungstenite::client_async_tls_with_config(
                request,
                tcp,
                None,
                Some(tokio_tungstenite::Connector::Rustls(tls)),
            )
            .await
            .is_err(),
            "a revoked bearer must not open a new room"
        );
    }

    /// ADR 0077: a person's click mints only for a device that is still
    /// there to take the bearer. An ask whose device stopped polling before
    /// the click leaves no working device behind, and its row stays only for
    /// the TTL so a person can see who asked and left.
    #[tokio::test]
    async fn a_click_after_the_device_stopped_polling_mints_nothing() {
        let (server, _dir) = start().await;
        let (status, body) = ask_to_pair(&server, &json!({ "name": "gone phone" })).await;
        assert_eq!(status, 202, "{body}");
        let id = body["requestId"].as_str().unwrap().to_owned();

        // The device stops polling for longer than PAIR_ASK_FRESH: its row
        // is still on the list (a person may look), but nobody is there.
        tokio::time::sleep(PAIR_ASK_FRESH + std::time::Duration::from_millis(100)).await;
        assert_eq!(server.pending_pair_requests().len(), 1, "still listed");

        assert!(
            server.approve_pairing(&id).is_none(),
            "nobody is there to take the answer"
        );
        assert_eq!(
            server.devices().len(),
            1,
            "only the host: the person's click created no device"
        );
        // A second click is a no-op too, not a silent success.
        assert!(server.approve_pairing(&id).is_none());
    }

    /// The reviewer's repro, restated for the polling protocol: a real HTTP
    /// client gets its `202` at once, then stops polling. Its row must stay
    /// un-approvable — a click cannot mint a device nobody will collect.
    #[tokio::test]
    async fn a_client_that_stops_polling_leaves_no_device() {
        let (server, _dir) = start().await;
        let http = pinned_http(server.fingerprint());
        let base = server.local_url();
        let (status, body): (u16, Value) = {
            let reply = http
                .post(format!("{base}/direct/pair-requests"))
                .json(&json!({ "name": "ghost phone" }))
                .timeout(std::time::Duration::from_secs(5))
                .send()
                .await
                .expect("the ask answers at once");
            (reply.status().as_u16(), reply.json().await.unwrap())
        };
        assert_eq!(status, 202, "{body}");
        let id = body["requestId"].as_str().unwrap().to_owned();

        // The client stops polling (its own timeout, a dead radio).
        tokio::time::sleep(PAIR_ASK_FRESH + std::time::Duration::from_millis(100)).await;
        assert_eq!(server.pending_pair_requests().len(), 1, "still listed");
        assert!(
            server.approve_pairing(&id).is_none(),
            "the person's click created no device for a client that had gone"
        );
        assert_eq!(server.devices().len(), 1);
        let rows = http
            .get(format!("{base}/registry/local/rows?since=0"))
            .bearer_auth(server.token())
            .send()
            .await
            .unwrap();
        assert_eq!(rows.status().as_u16(), 200, "the host still works");
    }

    /// The cap must not become one anonymous peer's way to take a real
    /// pairing away: a device still blocked on its answer survives any flood,
    /// and can still be approved.
    #[tokio::test]
    async fn a_flood_of_anonymous_asks_cannot_evict_a_waiting_device() {
        let (server, _dir) = start().await;
        let real = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                pair_until_answered_at(&base, &fingerprint, "real laptop", None).await
            })
        };
        let real_id = wait_for_request(&server, "real laptop").await.id;

        // A flood, each asker gone at once (a bare ask, never polled).
        for n in 0..(MAX_PENDING_ASKS * 3) {
            let _ = ask_to_pair(&server, &json!({ "name": format!("flood {n}") })).await;
        }

        let listed = server.pending_pair_requests();
        assert!(
            listed.iter().any(|request| request.id == real_id),
            "the waiting device was evicted from the list"
        );
        // And it can still be paired: approving it answers the waiting ask.
        let approved = server
            .approve_pairing(&real_id)
            .expect("a waiting device is approvable");
        let (status, body) = real.await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["token"], approved.token);
        assert!(listed.len() <= MAX_PENDING_ASKS, "{}", listed.len());
    }

    /// The review's finding: a client with **no credential at all** must not
    /// be able to hold every slot and lock a legitimate device out.
    #[tokio::test]
    async fn one_source_cannot_take_every_slot_and_lock_a_device_out() {
        let (server, _dir) = start().await;
        let flooder = std::net::IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 7));
        let elsewhere = std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 9));
        let mut accepted = 0;
        for n in 0..(MAX_PENDING_ASKS * 2) {
            if server.try_ask_from(&format!("flood {n}"), flooder).await {
                accepted += 1;
            }
        }
        assert_eq!(
            accepted, MAX_PENDING_ASKS_PER_SOURCE,
            "one address holds at most its own share"
        );

        // A device from another address pairs normally.
        assert!(
            server.try_ask_from("real laptop", elsewhere).await,
            "a legitimate device was locked out"
        );
        assert_eq!(server.pending_pair_requests().len(), accepted + 1);
    }

    /// The ask list is a person's to read, and `POST /direct/pair-requests`
    /// is unauthenticated: it must not grow without bound even from many
    /// addresses at once.
    #[tokio::test]
    async fn the_ask_list_is_capped_however_many_anonymous_asks_arrive() {
        let (server, _dir) = start().await;
        let mut accepted = 0;
        // 40 addresses, each asking to its own per-source limit.
        for at in 0..40u8 {
            let source = std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                198, 51, 100, at,
            ));
            for n in 0..MAX_PENDING_ASKS_PER_SOURCE {
                if server.try_ask_from(&format!("flood {at} {n}"), source).await {
                    accepted += 1;
                }
            }
        }
        let waiting = server.pending_pair_requests();
        assert!(
            waiting.len() <= MAX_PENDING_ASKS,
            "the list kept {} asks",
            waiting.len()
        );
        assert_eq!(accepted, MAX_PENDING_ASKS, "it filled to the cap");
    }

    #[tokio::test]
    async fn a_host_that_takes_no_askers_answers_a_refusal() {
        let (server, _dir) = start().await;
        server.set_accepting_pairings(false);
        let (status, body) = ask_to_pair(&server, &json!({ "name": "stranger" })).await;
        assert_eq!(status, 403);
        assert_eq!(body["outcome"], "refused");
        assert!(
            server.pending_pair_requests().is_empty(),
            "a refusal to listen leaves no ask behind"
        );
    }

    #[tokio::test]
    async fn an_ask_nobody_answers_is_delivered_as_pending_then_refused() {
        let (server, _dir) = start().await;
        let (status, body) =
            ask_to_pair(&server, &json!({ "name": "patient phone" })).await;
        assert_eq!(status, 202, "the device is told to wait: {body}");
        assert_eq!(body["outcome"], "pending");
        let id = body["requestId"].as_str().unwrap().to_owned();
        let secret = body["requestSecret"].as_str().unwrap().to_owned();
        assert_eq!(id, server.pending_pair_requests()[0].id);
        assert!(secret.len() >= 32, "the ask's own secret: {secret}");
        assert!(server.refuse_pairing(&id));
        assert!(server.pending_pair_requests().is_empty());
    }

    /// Review finding 1: a peer that copies a device's name from the list must
    /// not receive that device's approved bearer.
    #[tokio::test]
    async fn a_peer_copying_a_device_name_cannot_be_handed_its_bearer() {
        let (server, _dir) = start().await;
        // Long enough that the real device is still waiting when the person
        // approves; short enough that a test does not sit for two minutes.
        // The real device asks first; its ask is the one a person will see.
        let first = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                pair_until_answered_at(&base, &fingerprint, "Wing's iPhone", Some("ios")).await
            })
        };
        let request = wait_for_request(&server, "Wing's iPhone").await;

        // The impostor posts the same name. It gets its own ask and its own
        // id — never the first one's token.
        let impostor = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                ask_to_pair_at(&base, &fingerprint, &json!({ "name": "Wing's iPhone" })).await
            })
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while server.pending_pair_requests().len() < 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the impostor's ask never appeared"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let ids: Vec<String> = server
            .pending_pair_requests()
            .into_iter()
            .map(|request| request.id)
            .collect();
        assert_eq!(ids.len(), 2, "two asks, two ids: {ids:?}");
        assert!(ids.contains(&request.id));

        // A person approves the one ask they see (the real device's).
        let approved = server.approve_pairing(&request.id).expect("approved");
        let (status, body) = first.await.unwrap();
        assert_eq!(status, 200, "the asking device is answered: {body}");
        assert_eq!(body["token"], approved.token);

        // The impostor gets no bearer: its ask is its own, and nobody approved
        // it — so it is answered as pending with its own secret.
        let (impostor_status, impostor_body) = impostor.await.unwrap();
        assert_eq!(impostor_status, 202, "{impostor_body}");
        assert_eq!(impostor_body["outcome"], "pending");
        assert_ne!(impostor_body["requestId"], request.id);
        assert!(impostor_body.get("token").is_none());
        assert_eq!(server.devices().len(), 2, "the host and one device only");
    }

    /// Review finding 2: the list of askers is this host's, not a peer's.
    #[tokio::test]
    async fn the_pair_request_list_is_served_to_this_host_alone() {
        let (server, _dir) = start().await;
        let ask = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            tokio::spawn(async move {
                ask_to_pair_at(&base, &fingerprint, &json!({ "name": "waiting phone" })).await
            })
        };
        let _request = wait_for_request(&server, "waiting phone").await;

        let http = pinned_http(server.fingerprint());
        let list = format!("{}/direct/pair-requests", server.local_url());
        // Anonymous: the pin is public (it is in every pairing string), so a
        // sweep can reach the port — it must learn nothing.
        assert_eq!(
            http.get(&list).send().await.unwrap().status().as_u16(),
            401,
            "no bearer, no list"
        );
        // A paired device's bearer is not the host's either.
        let other = server.pairing("127.0.0.1");
        assert_eq!(
            http.get(&list)
                .bearer_auth("not-a-token")
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        // The host's own bearer sees who is asking.
        let body: Value = http
            .get(&list)
            .bearer_auth(server.token())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(body["requests"][0]["name"], "waiting phone");
        assert!(body["requests"][0]["id"].is_string());
        let _ = (other, ask);
    }

    /// The pending answer's secret is how a device comes back for its
    /// approval; nothing else can resume the ask (finding 1's other half).
    #[tokio::test]
    async fn a_pending_ask_is_resumed_only_with_its_own_secret() {
        let (server, _dir) = start().await;
        let (status, body) = ask_to_pair(&server, &json!({ "name": "patient phone" })).await;
        assert_eq!(status, 202);
        let id = body["requestId"].as_str().unwrap().to_owned();
        let secret = body["requestSecret"].as_str().unwrap().to_owned();

        // Another connection with the id but not the secret is refused.
        let (status, body) = ask_to_pair(
            &server,
            &json!({ "name": "patient phone", "requestId": id, "requestSecret": "wrong" }),
        )
        .await;
        assert_eq!(status, 403, "{body}");

        // The device itself, with both, resumes and is approved.
        let resume = {
            let base = server.local_url();
            let fingerprint = server.fingerprint().to_owned();
            let id = id.clone();
            let secret = secret.clone();
            tokio::spawn(async move {
                ask_to_pair_at(
                    &base,
                    &fingerprint,
                    &json!({ "name": "patient phone", "requestId": id, "requestSecret": secret }),
                )
                .await
            })
        };
        let approved = wait_for_approval(&server).await;
        let (status, body) = resume.await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["token"], approved.token);
    }

    /// Approve the one ask waiting, as the host's UI would — retrying because
    /// the resumed connection has to reach the host before its row is
    /// approvable again.
    async fn wait_for_approval(server: &DirectServer) -> PairedDevice {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(request) = server.pending_pair_requests().into_iter().next()
                && let Some(device) = server.approve_pairing(&request.id)
            {
                return device;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no ask to approve"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Review finding 3: the pre-#436 shared token is a revocable row, not an
    /// unrevocable alias of the host's own bearer.
    #[tokio::test]
    async fn the_shared_bearer_from_before_436_can_be_retired() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(crate::direct::pairing::material_dir(dir.path())).unwrap();
        std::fs::write(
            crate::direct::pairing::material_dir(dir.path())
                .join(crate::direct::pairing::LEGACY_TOKEN_FILE),
            b"shared-token-before-436",
        )
        .unwrap();
        let identity = DirectIdentity::load_or_create_named(dir.path(), "host machine").unwrap();
        let server = DirectServer::start("127.0.0.1:0".parse().unwrap(), identity)
            .await
            .unwrap();
        let http = pinned_http(server.fingerprint());
        let rows = format!("{}/registry/local/rows?since=0", server.local_url());

        // A device still holding the old shared token works...
        assert_eq!(
            http.get(&rows)
                .bearer_auth("shared-token-before-436")
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
        // ...and the host's own bearer is a different one.
        assert_ne!(server.token(), "shared-token-before-436");
        // ...and the shared bearer can be retired, over the wire and for good.
        assert!(server.revoke_device(crate::direct::pairing::LEGACY_DEVICE_ID));
        assert_eq!(
            http.get(&rows)
                .bearer_auth("shared-token-before-436")
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        assert_eq!(
            http.get(&rows)
                .bearer_auth(server.token())
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200,
            "the host keeps working"
        );
    }

    /// Poll for a pending ask by name, as the host's UI would.
    async fn wait_for_request(server: &DirectServer, name: &str) -> PairRequest {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(request) = server
                .pending_pair_requests()
                .into_iter()
                .find(|request| request.name == name)
            {
                return request;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no ask from {name} arrived"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}
