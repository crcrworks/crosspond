//! The two rooms a direct host serves, in-memory.
//!
//! Both speak the *same* protocols as the edge: the registry room is the JSON
//! text protocol `edge/src/registry-room.ts` defines (and
//! `registry/mock_server.rs` mirrors), the chat rooms are the binary chat2
//! frames from [`crate::chat_frames`]. Nothing here is DO-specific: the rooms
//! hold the same state the Durable Objects hold (rows, seq, presence, one
//! checkpoint), because a direct host takes the edge's place, not its
//! protocol.
//!
//! State is memory-only on purpose (ADR 0038): the durable copy is the host's
//! own `DocsStore`, and a restart re-seeds from the checkpoints the host
//! posts. The caps below only stop runaway memory in a long session.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::http::HttpReply;
use crate::chat_frames::{self, frame_type};
use zeron_doc::{RegistryRow, RowOp, apply_op};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Called when a viewer joins a chat room whose state cannot serve it: the
/// room has no checkpoint yet, or the viewer's cursor is ahead of the room
/// (state lost on a host restart). The engine installs this to enqueue a host
/// wake, so the host opens the chat and publishes its checkpoint.
pub type ChatJoinHandler = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Tool-output sidecars are one tool result, never a dump; the edge caps them
/// at 1 MiB and the direct host keeps the same limit.
pub const MAX_TOOL_BLOB_BYTES: usize = 1024 * 1024;

/// One tool-output/diff sidecar stored by a direct host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolBlob {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Rows kept per chat before the oldest **checkpoint-covered** rows are
/// pruned (the checkpoint that covers them is the host's to post; this only
/// bounds memory). Rows above the last checkpoint are never dropped: a device
/// that pairs later imports the checkpoint and asks for the rows above it.
pub(crate) const MAX_STORED_ROWS: usize = 4096;
/// Bytes of stored rows per chat before pruning (same coverage rule).
pub(crate) const MAX_STORED_BYTES: usize = 32 * 1024 * 1024;

// ── registry room ───────────────────────────────────────────────────────────

#[derive(Default)]
struct RegistryState {
    rows: HashMap<(String, String), RegistryRow>,
    seq: u64,
    gc_floor: u64,
    /// This room's boot identity: a restarted host starts a new sequence, and
    /// a reader that keeps a cursor must know not to trust it (ADR 0084 §2).
    instance: String,
    presence: HashMap<String, i64>,
    /// Pushes accepted per device (introspection surface).
    pushes: HashMap<String, u64>,
    next_conn: u64,
}

impl RegistryState {
    fn new() -> Self {
        Self {
            instance: uuid::Uuid::new_v4().simple().to_string(),
            ..Self::default()
        }
    }
}

/// The workspace registry, one per direct host. The org segment of a path is
/// ignored: v1 is one host and one workspace (ADR 0038), and every device
/// that paired with this host is in it.
pub struct RegistryRoom {
    state: Mutex<RegistryState>,
    /// (skip connection, text frame) — the DO never echoes presence to its
    /// sender, so a skip id rides along.
    tx: broadcast::Sender<(Option<u64>, String)>,
}

impl Default for RegistryRoom {
    fn default() -> Self {
        Self::new()
    }
}

impl RegistryRoom {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self {
            state: Mutex::new(RegistryState::new()),
            tx,
        }
    }

    fn next_conn(&self) -> u64 {
        let mut state = lock(&self.state);
        state.next_conn += 1;
        state.next_conn
    }

    /// The `state` frame for a hello (and for a `GET /rows` pull).
    fn state_json(&self, cursor: Option<u64>, device: Option<&str>, beat: bool) -> String {
        let mut state = lock(&self.state);
        if let (Some(device), true) = (device, beat)
            && !device.is_empty()
        {
            state.presence.insert(device.to_owned(), now_ms());
        }
        let full = match cursor {
            None => true,
            Some(cursor) => cursor < state.gc_floor || cursor > state.seq,
        };
        let rows: Vec<&RegistryRow> = state
            .rows
            .values()
            .filter(|row| full || row.seq > cursor.unwrap_or(0))
            .collect();
        json!({
            "t": "state",
            "seq": state.seq,
            "full": full,
            "gcFloor": state.gc_floor,
            "instance": state.instance,
            "rows": rows,
            "presence": state.presence,
        })
        .to_string()
    }

    pub fn rows_answer(&self, since: u64, device: Option<&str>, beat: bool) -> String {
        self.state_json(Some(since), device, beat)
    }

    /// Apply one op batch exactly as the DO's `handlePush` does. Returns the
    /// ack frame and, when anything changed, the `rows` broadcast.
    fn apply_push(&self, device: &str, batch: &str, ops: &[RowOp]) -> (String, Option<String>) {
        let (ack, rows) = {
            let mut state = lock(&self.state);
            let next_seq = state.seq + 1;
            let mut touched: Vec<RegistryRow> = Vec::new();
            let mut applied = 0u64;
            for op in ops {
                let key = (op.kind.clone(), op.id.clone());
                let before = touched
                    .iter()
                    .find(|row| row.kind == op.kind && row.id == op.id)
                    .or_else(|| state.rows.get(&key));
                let (next, changed) = apply_op(before, op);
                let Some(mut next) = next else { continue };
                if !changed {
                    continue;
                }
                applied += 1;
                next.seq = next_seq;
                touched.retain(|row| !(row.kind == next.kind && row.id == next.id));
                touched.push(next);
            }
            if applied > 0 {
                for row in &touched {
                    state
                        .rows
                        .insert((row.kind.clone(), row.id.clone()), row.clone());
                }
                state.seq = next_seq;
            }
            *state.pushes.entry(device.to_owned()).or_default() += 1;
            let seq = state.seq;
            let ack = json!({"t":"ack","batch":batch,"seq":seq,"applied":applied}).to_string();
            let rows = (applied > 0).then(|| {
                json!({"t":"rows","seq":seq,"rows":touched}).to_string()
            });
            (ack, rows)
        };
        if let Some(rows) = &rows {
            let _ = self.tx.send((None, rows.clone()));
        }
        (ack, rows)
    }

    /// `POST /registry/{org}/push`: same merge, answer over HTTPS.
    pub fn push_body(&self, device: &str, body: &str) -> Result<String, (u16, String)> {
        let frame: Value = serde_json::from_str(body).map_err(|_| {
            (
                400,
                json!({"t":"error","code":"invalid_op","message":"bad body"}).to_string(),
            )
        })?;
        let batch = frame.get("batch").and_then(Value::as_str).unwrap_or("");
        let Ok(ops) = serde_json::from_value::<Vec<RowOp>>(
            frame.get("ops").cloned().unwrap_or(Value::Null),
        ) else {
            return Err((
                400,
                json!({"t":"error","code":"invalid_op","message":"bad ops"}).to_string(),
            ));
        };
        Ok(self.apply_push(device, batch, &ops).0)
    }

    // Introspection for tests and diagnostics.
    pub fn seq(&self) -> u64 {
        lock(&self.state).seq
    }

    pub fn row(&self, kind: &str, id: &str) -> Option<RegistryRow> {
        lock(&self.state)
            .rows
            .get(&(kind.to_owned(), id.to_owned()))
            .cloned()
    }

    pub fn row_count(&self) -> usize {
        lock(&self.state).rows.len()
    }

    pub fn presence_of(&self, device: &str) -> Option<i64> {
        lock(&self.state).presence.get(device).copied()
    }

    pub fn pushes(&self, device: &str) -> u64 {
        lock(&self.state).pushes.get(device).copied().unwrap_or(0)
    }
}

/// One registry socket: hello/state, push/ack+rows, presence, probe.
async fn serve_registry<S>(room: Arc<RegistryRoom>, ws: WebSocketStream<S>, conn: u64)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (mut sink, mut stream) = ws.split();
    let mut rx = room.tx.subscribe();
    let mut device = String::new();
    let mut ready = false;
    loop {
        tokio::select! {
            frame = stream.next() => {
                let text = match frame {
                    Some(Ok(WsMessage::Text(text))) => text.to_string(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => return,
                    Some(Ok(_)) => continue,
                };
                if text == "ping" {
                    if sink.send(WsMessage::Text("pong".into())).await.is_err() {
                        return;
                    }
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                    return;
                };
                match frame.get("t").and_then(Value::as_str) {
                    Some("hello") => {
                        let cursor = frame.get("cursor").and_then(Value::as_u64);
                        device = frame
                            .get("device")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        ready = true;
                        let reply = room.state_json(cursor, Some(&device), false);
                        if sink.send(WsMessage::Text(reply.into())).await.is_err() {
                            return;
                        }
                    }
                    Some("push") if ready => {
                        let batch = frame.get("batch").and_then(Value::as_str).unwrap_or("");
                        let Ok(ops) = serde_json::from_value::<Vec<RowOp>>(
                            frame.get("ops").cloned().unwrap_or(Value::Null),
                        ) else {
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"t":"error","code":"invalid_op","message":"bad ops"})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                            continue;
                        };
                        let (ack, rows) = room.apply_push(&device, batch, &ops);
                        // Rows first (this socket included), then the ack.
                        if rows.is_some() {
                            while let Ok((skip, text)) = rx.try_recv() {
                                if skip == Some(conn) {
                                    continue;
                                }
                                if sink.send(WsMessage::Text(text.into())).await.is_err() {
                                    return;
                                }
                            }
                        }
                        if sink.send(WsMessage::Text(ack.into())).await.is_err() {
                            return;
                        }
                    }
                    Some("presence") if ready => {
                        let at = frame.get("at").and_then(Value::as_i64).unwrap_or(0);
                        lock(&room.state).presence.insert(device.clone(), at);
                        let _ = room.tx.send((
                            Some(conn),
                            json!({"t":"presence","device":device,"at":at}).to_string(),
                        ));
                    }
                    Some("probe") => {
                        let seq = room.seq();
                        if sink
                            .send(WsMessage::Text(
                                json!({"t":"probe-ok","seq":seq}).to_string().into(),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    _ => {
                        let _ = sink
                            .send(WsMessage::Text(
                                json!({"t":"error","code":"bad_frame","message":"unknown"})
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                }
            }
            text = rx.recv() => {
                match text {
                    Ok((skip, text)) => {
                        if skip == Some(conn) {
                            continue;
                        }
                        if ready && sink.send(WsMessage::Text(text.into())).await.is_err() {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}

// ── chat rooms ──────────────────────────────────────────────────────────────

#[derive(Clone)]
struct StoredRow {
    seq: u64,
    device: String,
    batch_id: String,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct Checkpoint {
    seq: u64,
    frontier: Vec<u8>,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct ChatState {
    rows: BTreeMap<u64, StoredRow>,
    /// Highest row seq ever accepted (rows below `floor` may be pruned).
    head: u64,
    /// Everything at or below `floor` is in the checkpoint (or was pruned).
    floor: u64,
    /// batchId → seq: a replay is answered with its original seq.
    batches: HashMap<String, u64>,
    checkpoint: Option<Checkpoint>,
    /// Bytes of a checkpoint arriving in parts (`/checkpoint-part`).
    staged: Vec<u8>,
    presence: HashMap<String, i64>,
    pushes: u64,
    next_conn: u64,
}

/// One chat's room. Created on first use of its id; the id itself is opaque.
pub struct ChatRoom {
    chat_id: String,
    state: Mutex<ChatState>,
    tx: broadcast::Sender<(Option<u64>, Vec<u8>)>,
    /// Bumped when the room gains its **first** checkpoint. Joined sockets
    /// announce the updated state in-band so readers import it without
    /// dropping and rejoining.
    first_checkpoint: watch::Sender<u64>,
    /// Installed by [`DirectRooms`], shared with every room it creates.
    on_join: Arc<Mutex<Option<ChatJoinHandler>>>,
}

impl Default for ChatRoom {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatRoom {
    pub fn new() -> Self {
        Self::with_join(String::new(), Arc::new(Mutex::new(None)))
    }

    fn with_join(chat_id: String, on_join: Arc<Mutex<Option<ChatJoinHandler>>>) -> Self {
        let (tx, _) = broadcast::channel(1024);
        let (first_checkpoint, _) = watch::channel(0);
        Self {
            chat_id,
            state: Mutex::new(ChatState::default()),
            tx,
            first_checkpoint,
            on_join,
        }
    }

    /// A viewer joined this room with `cursor`: ask the host to seed/open the
    /// chat when the room has nothing to serve (no checkpoint after a restart,
    /// or the viewer is ahead of the room's own head).
    fn notify_if_needs_host(&self, cursor: u64, device: &str) {
        if self.chat_id.is_empty() {
            return;
        }
        let needs_host = {
            let state = lock(&self.state);
            state.checkpoint.is_none() || cursor > state.head
        };
        if !needs_host {
            return;
        }
        let handler = lock(&self.on_join).clone();
        if let Some(handler) = handler {
            handler(&self.chat_id, device);
        }
    }

    /// Fires once, when a room that had no checkpoint gets its first one.
    fn first_checkpoint_watch(&self) -> watch::Receiver<u64> {
        self.first_checkpoint.subscribe()
    }

    fn next_conn(&self) -> u64 {
        let mut state = lock(&self.state);
        state.next_conn += 1;
        state.next_conn
    }

    /// The hello answer: `state` header + the checkpoint's frontier as payload.
    pub(crate) fn state_frame(&self, _cursor: u64) -> (Vec<u8>, u64, u64) {
        let state = lock(&self.state);
        let (checkpoint_seq, checkpoint_size, frontier) = match &state.checkpoint {
            Some(checkpoint) => (
                checkpoint.seq,
                checkpoint.bytes.len() as u64,
                checkpoint.frontier.clone(),
            ),
            None => (0, 0, Vec::new()),
        };
        let row_count = state.rows.len() as u64;
        let row_bytes: u64 = state.rows.values().map(|row| row.bytes.len() as u64).sum();
        // Everything at or below the floor is in the checkpoint: a reader
        // below it resyncs from the checkpoint instead of hanging.
        let seq_floor = state.floor;
        let header = json!({
            "headSeq": state.head,
            "seqFloor": seq_floor,
            "checkpointSeq": checkpoint_seq,
            "checkpointSize": checkpoint_size,
            "rowCount": row_count,
            "rowBytes": row_bytes,
        });
        (chat_frames::encode(frame_type::STATE, &header, &frontier), checkpoint_seq, checkpoint_size)
    }

    /// Push one update. Idempotent by `batch_id`, exactly like the DO.
    fn push(&self, device: &str, batch_id: &str, bytes: Vec<u8>) -> Vec<u8> {
        let (ack, row) = {
            let mut state = lock(&self.state);
            state.pushes += 1;
            if let Some(seq) = state.batches.get(batch_id).copied() {
                let ack = chat_frames::encode(
                    frame_type::ACK,
                    &json!({"batchId": batch_id, "seq": seq, "dup": true}),
                    &[],
                );
                (ack, None)
            } else {
                let seq = state.head + 1;
                state.head = seq;
                state.batches.insert(batch_id.to_owned(), seq);
                state.rows.insert(
                    seq,
                    StoredRow {
                        seq,
                        device: device.to_owned(),
                        batch_id: batch_id.to_owned(),
                        bytes: bytes.clone(),
                    },
                );
                let ack = chat_frames::encode(
                    frame_type::ACK,
                    &json!({"batchId": batch_id, "seq": seq}),
                    &[],
                );
                let row = chat_frames::encode(
                    frame_type::ROW,
                    &json!({"seq": seq, "device": device, "batchId": batch_id}),
                    &bytes,
                );
                prune(&mut state);
                (ack, Some(row))
            }
        };
        if let Some(row) = row {
            // Every socket, the pusher included (the DO's broadcast): its own
            // row imports as a no-op and keeps its cursor contiguous.
            let _ = self.tx.send((None, row));
        }
        ack
    }

    fn rows_after(&self, after: u64, exclude_own: Option<&str>) -> Vec<Vec<u8>> {
        let state = lock(&self.state);
        let mut out = Vec::new();
        for (_seq, row) in state.rows.range((after + 1)..) {
            if exclude_own == Some(row.device.as_str()) {
                continue;
            }
            out.push(chat_frames::encode(
                frame_type::ROW,
                &json!({"seq": row.seq, "device": row.device, "batchId": row.batch_id}),
                &row.bytes,
            ));
        }
        out.push(chat_frames::encode(
            frame_type::ROWS_DONE,
            &json!({"headSeq": state.head}),
            &[],
        ));
        out
    }

    /// `GET /chat2/{id}/checkpoint` with Range resume. 206 carries exactly the
    /// requested tail; the checkpoint's seq rides in `x-chat2-checkpoint-seq`
    /// so a download spanning two checkpoints restarts instead of splicing.
    pub fn checkpoint_get(&self, range_start: Option<usize>) -> HttpReply {
        let checkpoint = {
            let state = lock(&self.state);
            state.checkpoint.clone()
        };
        let Some(checkpoint) = checkpoint else {
            return HttpReply::not_found();
        };
        let total = checkpoint.bytes.len();
        let seq = checkpoint.seq.to_string();
        let start = range_start.unwrap_or(0);
        if start > total {
            return HttpReply {
                status: 416,
                headers: vec![
                    ("x-chat2-checkpoint-seq", seq),
                    ("content-range", format!("bytes */{total}")),
                ],
                body: Vec::new(),
            };
        }
        if start == 0 {
            return HttpReply {
                status: 200,
                headers: vec![("x-chat2-checkpoint-seq", seq)],
                body: checkpoint.bytes,
            };
        }
        HttpReply {
            status: 206,
            headers: vec![
                ("x-chat2-checkpoint-seq", seq),
                (
                    "content-range",
                    format!("bytes {start}-{}/{total}", total.saturating_sub(1)),
                ),
            ],
            body: checkpoint.bytes[start..].to_vec(),
        }
    }

    /// `POST /chat2/{id}/checkpoint?seqCovered=…` — the whole snapshot, or
    /// the staged parts committed by size (`?staged=len`).
    pub fn checkpoint_post(
        &self,
        seq_covered: u64,
        frontier: Vec<u8>,
        staged_len: Option<usize>,
        body: Vec<u8>,
    ) -> HttpReply {
        let bytes = match staged_len {
            Some(len) => {
                let mut state = lock(&self.state);
                if state.staged.is_empty() {
                    return HttpReply::text(409, r#"{"error":"no staged parts"}"#);
                }
                let staged = std::mem::take(&mut state.staged);
                if staged.len() != len {
                    return HttpReply::text(409, r#"{"error":"staged size mismatch"}"#);
                }
                staged
            }
            None => body,
        };
        let mut state = lock(&self.state);
        let first = state.checkpoint.is_none();
        state.checkpoint = Some(Checkpoint {
            seq: seq_covered,
            frontier,
            bytes,
        });
        // Covered rows are the checkpoint's now: a cold reader imports it and
        // asks for rows above it. Pruning them is what keeps the room bounded.
        state.floor = state.floor.max(seq_covered);
        let covered: Vec<u64> = state.rows.range(..=seq_covered).map(|(seq, _)| *seq).collect();
        for seq in covered {
            state.rows.remove(&seq);
        }
        drop(state);
        if first {
            self.first_checkpoint.send_modify(|bumped| *bumped += 1);
        }
        HttpReply::ok(Vec::new())
    }

    /// `POST /chat2/{id}/checkpoint-part?offset=` — one slice of a large
    /// checkpoint. Written in place; the commit consumes the buffer.
    pub fn checkpoint_part(&self, offset: usize, body: Vec<u8>) -> HttpReply {
        let mut state = lock(&self.state);
        if offset > state.staged.len() {
            return HttpReply::text(409, r#"{"error":"gap in staged parts"}"#);
        }
        if state.staged.len() < offset + body.len() {
            state.staged.resize(offset + body.len(), 0);
        }
        state.staged[offset..offset + body.len()].copy_from_slice(&body);
        HttpReply::ok(Vec::new())
    }

    /// `POST /chat2/{id}/heal` — the relay layer's heal claim. Direct rooms
    /// don't offer that layer, so the host falls back to posting the
    /// checkpoint (the engine reads 404/405 as "unsupported").
    pub fn heal(&self) -> HttpReply {
        HttpReply::text(404, r#"{"error":"relay layer not offered"}"#)
    }

    /// `GET /chat2/{id}/rows?after=…` — u32-LE length-prefixed frames: the
    /// hello state, rows, rowsDone.
    pub fn rows_pull(&self, after: u64, device: Option<&str>) -> Vec<u8> {
        let (state_frame, _, _) = self.state_frame(after);
        let mut out = Vec::new();
        for frame in std::iter::once(state_frame).chain(self.rows_after(after, None)) {
            out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
            out.extend_from_slice(&frame);
        }
        let _ = device;
        out
    }

    /// `POST /chat2/{id}/rows?batchId=` — one batch over HTTPS, answered with
    /// the same ack JSON a socket push gets.
    pub fn rows_push(&self, device: &str, batch_id: &str, bytes: Vec<u8>) -> String {
        let ack = self.push(device, batch_id, bytes);
        match chat_frames::decode(&ack) {
            Some(frame) => frame.header.to_string(),
            None => json!({"batchId": batch_id}).to_string(),
        }
    }

    pub fn presence(&self, device: &str, at: i64) -> Vec<u8> {
        let mut state = lock(&self.state);
        state.presence.insert(device.to_owned(), at);
        drop(state);
        chat_frames::encode(
            frame_type::PRESENCE,
            &json!({"device": device, "at": at}),
            &[],
        )
    }

    // Introspection for tests and diagnostics.
    pub fn head_seq(&self) -> u64 {
        lock(&self.state).head
    }

    pub fn row_count(&self) -> usize {
        lock(&self.state).rows.len()
    }

    pub fn pushes(&self) -> u64 {
        lock(&self.state).pushes
    }

    pub fn checkpoint(&self) -> Option<(u64, usize)> {
        lock(&self.state)
            .checkpoint
            .as_ref()
            .map(|checkpoint| (checkpoint.seq, checkpoint.bytes.len()))
    }
}

fn prune(state: &mut ChatState) {
    let mut bytes: usize = state.rows.values().map(|row| row.bytes.len()).sum();
    // Only rows a stored checkpoint already covers may be dropped: a device
    // that pairs tomorrow imports the checkpoint and then asks for the rows
    // above it, so dropping an uncovered row leaves a hole nothing can fill
    // (the pre-checkpoint `seqFloor` jump made a late reader skip history).
    let covered = state.checkpoint.as_ref().map_or(0, |checkpoint| checkpoint.seq);
    while state.rows.len() > MAX_STORED_ROWS || bytes > MAX_STORED_BYTES {
        let Some((seq, _)) = state.rows.first_key_value() else {
            break;
        };
        let seq = *seq;
        if seq > covered {
            // Over the cap with rows no checkpoint covers: keeping them is
            // what keeps a late reader whole. The host posts a checkpoint at
            // its regular thresholds, and the next prune retires them.
            tracing::warn!(
                seq,
                rows = state.rows.len(),
                bytes,
                "direct chat room is over its cap with rows no checkpoint covers; keeping them"
            );
            break;
        }
        let Some(row) = state.rows.remove(&seq) else {
            break;
        };
        bytes = bytes.saturating_sub(row.bytes.len());
        state.floor = state.floor.max(seq);
    }
}

/// One chat socket: hello/state, rowsReq/backfill, push/ack, presence, probe.
async fn serve_chat<S>(room: Arc<ChatRoom>, ws: WebSocketStream<S>, conn: u64)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (mut sink, mut stream) = ws.split();
    let mut rx = room.tx.subscribe();
    // Subscribed before the state frame: a checkpoint posted between the two
    // must still notify this socket, and `borrow_and_update` below drops only
    // the ones the state frame already carried.
    let mut first_checkpoint = room.first_checkpoint_watch();
    // Hello first: the client waits for a state frame before anything else.
    let hello = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            match stream.next().await {
                Some(Ok(WsMessage::Binary(bytes))) => {
                    let Some(frame) = chat_frames::decode(&bytes) else {
                        return None;
                    };
                    if frame.kind == frame_type::HELLO {
                        return Some(frame);
                    }
                }
                Some(Ok(WsMessage::Text(text))) if text == "ping" => {
                    if sink.send(WsMessage::Text("pong".into())).await.is_err() {
                        return None;
                    }
                }
                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => return None,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    let Ok(Some(hello)) = hello else {
        return;
    };
    let device = hello
        .header
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let cursor = hello
        .header
        .get("cursor")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // Mark the watch before reading the state: a checkpoint committed between
    // the read and the send is then both carried by `state` (if before the
    // read) or still fires `changed()` (if after the mark) — never marked seen
    // without having been in the frame.
    first_checkpoint.borrow_and_update();
    let (state, _, _) = room.state_frame(cursor);
    if sink.send(WsMessage::Binary(state.into())).await.is_err() {
        return;
    }
    // Let the host know a viewer needs this chat seeded when the room has no
    // checkpoint yet or lost state the viewer had already caught up with.
    room.notify_if_needs_host(cursor, &device);
    loop {
        tokio::select! {
            changed = first_checkpoint.changed() => {
                if changed.is_err() {
                    return;
                }
                // Announce the new checkpoint in-band on the existing socket:
                // the state frame carries the checkpoint header and frontier,
                // and the client imports it without dropping and rejoining.
                let (state, _, _) = room.state_frame(cursor);
                tracing::debug!(
                    chat = %room.chat_id,
                    device = %device,
                    conn,
                    "direct chat checkpoint posted; notifying viewer"
                );
                if sink.send(WsMessage::Binary(state.into())).await.is_err() {
                    tracing::warn!(
                        chat = %room.chat_id,
                        device = %device,
                        conn,
                        "direct chat viewer send failed"
                    );
                    return;
                }
            }
            frame = stream.next() => {
                let bytes = match frame {
                    Some(Ok(WsMessage::Binary(bytes))) => bytes.to_vec(),
                    // The client's keepalive (the edge answers the same pair
                    // automatically). Without it an idle chat socket is silent,
                    // and the client's 45 s lease tears every quiet room down.
                    Some(Ok(WsMessage::Text(text))) if text == "ping" => {
                        if sink.send(WsMessage::Text("pong".into())).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    Some(Ok(WsMessage::Close(frame))) => {
                        tracing::info!(
                            chat = %room.chat_id,
                            device = %device,
                            conn,
                            ?frame,
                            "direct chat viewer closed"
                        );
                        return;
                    }
                    None => {
                        tracing::info!(
                            chat = %room.chat_id,
                            device = %device,
                            conn,
                            "direct chat viewer disconnected"
                        );
                        return;
                    }
                    Some(Err(err)) => {
                        tracing::warn!(
                            chat = %room.chat_id,
                            device = %device,
                            conn,
                            %err,
                            "direct chat viewer socket failed"
                        );
                        return;
                    }
                    Some(Ok(_)) => continue,
                };
                let Some(frame) = chat_frames::decode(&bytes) else {
                    return;
                };
                match frame.kind {
                    frame_type::ROWS_REQ => {
                        let after = frame.header.get("after").and_then(Value::as_u64).unwrap_or(0);
                        let exclude_own = frame
                            .header
                            .get("excludeOwn")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let frames = room.rows_after(after, exclude_own.then_some(device.as_str()));
                        for out in frames {
                            if sink.send(WsMessage::Binary(out.into())).await.is_err() {
                                return;
                            }
                        }
                    }
                    frame_type::PUSH => {
                        let batch = frame
                            .header
                            .get("batchId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let ack = room.push(&device, &batch, frame.payload);
                        // Broadcast first (the pusher's own row included, via
                        // the room), then the ack, same order as the DO.
                        while let Ok((skip, row)) = rx.try_recv() {
                            if skip == Some(conn) {
                                continue;
                            }
                            if sink.send(WsMessage::Binary(row.into())).await.is_err() {
                                return;
                            }
                        }
                        if sink.send(WsMessage::Binary(ack.into())).await.is_err() {
                            return;
                        }
                    }
                    frame_type::PRESENCE => {
                        let at = frame.header.get("at").and_then(Value::as_i64).unwrap_or(0);
                        let out = room.presence(&device, at);
                        let _ = room.tx.send((Some(conn), out));
                    }
                    frame_type::PROBE => {
                        let head = room.head_seq();
                        let ok = chat_frames::encode(
                            frame_type::PROBE_OK,
                            &json!({"headSeq": head}),
                            &[],
                        );
                        if sink.send(WsMessage::Binary(ok.into())).await.is_err() {
                            return;
                        }
                    }
                    // The relay layer is not offered; a client that sends its
                    // frames anyway is answered with an explicit error.
                    kind if chat_frames::is_relay_frame(kind) => {
                        let err = chat_frames::encode(
                            frame_type::ERROR,
                            &json!({"code": "relay_unsupported", "message": "direct room has no relay layer"}),
                            &[],
                        );
                        if sink.send(WsMessage::Binary(err.into())).await.is_err() {
                            return;
                        }
                    }
                    _ => {}
                }
            }
            row = rx.recv() => {
                match row {
                    Ok((skip, bytes)) => {
                        if skip == Some(conn) {
                            continue;
                        }
                        if sink.send(WsMessage::Binary(bytes.into())).await.is_err() {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}

// ── preview signaling ───────────────────────────────────────────────────────

enum PreviewOut {
    Text(String),
    Close,
}

#[derive(Default)]
struct PreviewState {
    next_conn: u64,
    catalogs: HashMap<String, Value>,
    sockets: HashMap<String, (u64, mpsc::UnboundedSender<PreviewOut>)>,
}

/// One user's preview coordinator, in memory on the direct host. Speaks the
/// same JSON catalog/signal protocol as the edge's `PreviewRoom`; the direct
/// host is its own edge, so paired devices meet here instead of at the cloud.
pub struct PreviewRoom {
    state: Mutex<PreviewState>,
}

impl Default for PreviewRoom {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewRoom {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PreviewState::default()),
        }
    }

    fn join(&self, device: &str) -> (u64, mpsc::UnboundedReceiver<PreviewOut>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut state = lock(&self.state);
        state.next_conn += 1;
        let conn = state.next_conn;
        state.catalogs.remove(device);
        if let Some((_, old)) = state
            .sockets
            .insert(device.to_owned(), (conn, tx.clone()))
        {
            let _ = old.send(PreviewOut::Close);
        }
        // Everyone else sees this device advertise an empty catalog on join;
        // the newcomer learns every existing device's catalog.
        let empty = json!({"type":"catalog", "device":device, "services":[]}).to_string();
        for (peer, (_, peer_tx)) in state.sockets.iter() {
            if peer != device {
                let _ = peer_tx.send(PreviewOut::Text(empty.clone()));
            }
        }
        for (peer, services) in state.catalogs.iter() {
            if peer != device {
                let _ = tx.send(PreviewOut::Text(
                    json!({"type":"catalog", "device":peer, "services":services}).to_string(),
                ));
            }
        }
        (conn, rx)
    }

    fn leave(&self, device: &str, conn: u64) {
        let mut state = lock(&self.state);
        let current = state
            .sockets
            .get(device)
            .is_some_and(|(id, _)| *id == conn);
        if !current {
            return;
        }
        state.sockets.remove(device);
        state.catalogs.remove(device);
        let gone = json!({"type":"gone", "device":device}).to_string();
        for (_, (_, peer_tx)) in state.sockets.iter() {
            let _ = peer_tx.send(PreviewOut::Text(gone.clone()));
        }
    }

    fn publish_catalog(&self, device: &str, services: Value) {
        let mut state = lock(&self.state);
        if !state.sockets.contains_key(device) {
            return;
        }
        state.catalogs.insert(device.to_owned(), services.clone());
        let message = json!({"type":"catalog", "device":device, "services":services}).to_string();
        for (peer, (_, peer_tx)) in state.sockets.iter() {
            if peer != device {
                let _ = peer_tx.send(PreviewOut::Text(message.clone()));
            }
        }
    }

    fn signal(&self, from: &str, to: &str, signal: Value) {
        let state = lock(&self.state);
        if let Some((_, target_tx)) = state.sockets.get(to) {
            let _ = target_tx.send(PreviewOut::Text(
                json!({"type":"signal", "from":from, "signal":signal}).to_string(),
            ));
        } else if let Some((_, sender_tx)) = state.sockets.get(from) {
            let _ = sender_tx.send(PreviewOut::Text(
                json!({"type":"gone", "device":to}).to_string(),
            ));
        }
    }
}

fn preview_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The edge's `HOST` pattern: two DNS labels ending in `.localhost`.
fn preview_hostname(value: &str) -> bool {
    let labels: Vec<&str> = value.split('.').collect();
    if labels.len() != 3 || labels[2] != "localhost" {
        return false;
    }
    labels[..2].iter().all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && (bytes[bytes.len() - 1].is_ascii_lowercase()
                || bytes[bytes.len() - 1].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

/// Validate and clean one advertised service list (`previewCatalog` on the edge).
fn preview_catalog(value: &Value, device: &str) -> Option<Value> {
    let items = value.as_array()?;
    if items.len() > 256 {
        return None;
    }
    let strings = [
        "id",
        "projectId",
        "projectName",
        "projectCwd",
        "deviceId",
        "deviceName",
        "hostname",
        "name",
        "cwd",
    ];
    let mut ids = std::collections::HashSet::new();
    let mut cleaned = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object()?;
        let mut clean = serde_json::Map::new();
        for key in strings {
            let text = object.get(key)?.as_str()?;
            let max = if key == "cwd" || key == "projectCwd" {
                4096
            } else {
                128
            };
            if text.len() > max {
                return None;
            }
            if key == "deviceId" && text != device {
                return None;
            }
            if key == "id" && (!preview_id(text) || !ids.insert(text.to_owned())) {
                return None;
            }
            if key == "hostname" && !preview_hostname(text) {
                return None;
            }
            clean.insert(key.to_owned(), Value::String(text.to_owned()));
        }
        let port = object.get("port")?.as_i64()?;
        if !(1..=65535).contains(&port) {
            return None;
        }
        let pid = object.get("pid")?.as_i64()?;
        if pid < 1 {
            return None;
        }
        let started_at = object.get("startedAt")?.as_i64()?;
        if started_at < 0 {
            return None;
        }
        let zeron_owned = object.get("zeronOwned")?.as_bool()?;
        clean.insert("port".into(), json!(port));
        clean.insert("pid".into(), json!(pid));
        clean.insert("startedAt".into(), json!(started_at));
        clean.insert("zeronOwned".into(), json!(zeron_owned));
        if let Some(chat_id) = object.get("chatId") {
            let chat_id = chat_id.as_str()?;
            if chat_id.len() > 128 {
                return None;
            }
            clean.insert("chatId".into(), Value::String(chat_id.to_owned()));
        }
        cleaned.push(Value::Object(clean));
    }
    Some(Value::Array(cleaned))
}

/// Validate and clean one SDP/connect signal (`previewSignal` on the edge).
fn preview_signal(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let session = object.get("session")?.as_str()?;
    if !preview_id(session) {
        return None;
    }
    let kind = object.get("kind")?.as_str()?;
    match kind {
        "connect" => {
            if object.get("sdp").is_some() {
                return None;
            }
            Some(json!({"kind":"connect", "session":session}))
        }
        "offer" | "answer" => {
            let sdp = object.get("sdp")?.as_object()?;
            let desc_type = sdp.get("type")?.as_str()?;
            if desc_type != kind {
                return None;
            }
            let desc = sdp.get("sdp")?.as_str()?;
            if desc.len() > 65536
                || !desc.starts_with("v=0\r\n")
                || !desc.contains("a=fingerprint:sha-256 ")
            {
                return None;
            }
            Some(json!({
                "kind": kind,
                "session": session,
                "sdp": {"type": desc_type, "sdp": desc},
            }))
        }
        _ => None,
    }
}

fn preview_close(reason: &'static str) -> WsMessage {
    WsMessage::Close(Some(CloseFrame {
        code: CloseCode::Policy,
        reason: reason.into(),
    }))
}

/// Entry point for `wss /preview/{org}/ws?device={device}`.
pub async fn serve_preview_ws<S>(
    room: Arc<PreviewRoom>,
    ws: WebSocketStream<S>,
    device: String,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (conn, mut outgoing) = room.join(&device);
    let (mut sink, mut stream) = ws.split();
    let mut budget_at = std::time::Instant::now();
    let mut messages = 0u32;
    loop {
        tokio::select! {
            event = outgoing.recv() => {
                match event {
                    Some(PreviewOut::Text(text)) => {
                        if sink.send(WsMessage::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(PreviewOut::Close) => {
                        let _ = sink.send(WsMessage::Close(Some(CloseFrame {
                            code: CloseCode::Normal,
                            reason: "Device reconnected".into(),
                        }))).await;
                        break;
                    }
                    None => break,
                }
            }
            frame = stream.next() => {
                let text = match frame {
                    Some(Ok(WsMessage::Text(text))) => text.to_string(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Ping(bytes))) => {
                        if sink.send(WsMessage::Pong(bytes)).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    Some(Ok(_)) => {
                        let _ = sink.send(preview_close("Signaling messages only")).await;
                        break;
                    }
                };
                if text == "ping" {
                    if sink.send(WsMessage::Text("pong".into())).await.is_err() {
                        break;
                    }
                    continue;
                }
                if text.len() > 1024 * 1024 {
                    let _ = sink.send(preview_close("Signaling messages only")).await;
                    break;
                }
                let now = std::time::Instant::now();
                if now.duration_since(budget_at) > std::time::Duration::from_secs(10) {
                    budget_at = now;
                    messages = 0;
                }
                messages += 1;
                if messages > 120 {
                    let _ = sink.send(preview_close("Signaling rate exceeded")).await;
                    break;
                }
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    let _ = sink.send(preview_close("Invalid signaling JSON")).await;
                    break;
                };
                let Some(object) = value.as_object() else {
                    let _ = sink.send(preview_close("Invalid signaling message")).await;
                    break;
                };
                match object.get("type").and_then(Value::as_str) {
                    Some("catalog") => {
                        let Some(services) = object
                            .get("services")
                            .and_then(|services| preview_catalog(services, &device))
                        else {
                            let _ = sink.send(preview_close("Invalid preview catalog")).await;
                            break;
                        };
                        room.publish_catalog(&device, services);
                    }
                    Some("signal") => {
                        let to = object.get("to").and_then(Value::as_str);
                        let valid_to = to.is_some_and(|to| preview_id(to) && to != device);
                        let signal = object.get("signal").and_then(preview_signal);
                        let (Some(to), Some(signal)) = (to.filter(|_| valid_to), signal) else {
                            let _ = sink.send(preview_close("Invalid preview signaling")).await;
                            break;
                        };
                        room.signal(&device, to, signal);
                    }
                    _ => {
                        let _ = sink.send(preview_close("Unsupported preview message")).await;
                        break;
                    }
                }
            }
        }
    }
    room.leave(&device, conn);
}

// ── the set of rooms one host serves ────────────────────────────────────────

/// Every room a direct host serves: one workspace registry, one room per chat.
pub struct DirectRooms {
    registry: Arc<RegistryRoom>,
    chats: Mutex<HashMap<String, Arc<ChatRoom>>>,
    blobs: Mutex<HashMap<(String, String), ToolBlob>>,
    preview: Arc<PreviewRoom>,
    /// Installed by the engine at assembly; shared with every chat room.
    on_join: Arc<Mutex<Option<ChatJoinHandler>>>,
}

impl Default for DirectRooms {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectRooms {
    pub fn new() -> Self {
        Self {
            registry: Arc::new(RegistryRoom::new()),
            chats: Mutex::new(HashMap::new()),
            blobs: Mutex::new(HashMap::new()),
            preview: Arc::new(PreviewRoom::new()),
            on_join: Arc::new(Mutex::new(None)),
        }
    }

    pub fn registry(&self) -> Arc<RegistryRoom> {
        self.registry.clone()
    }

    pub fn preview(&self) -> Arc<PreviewRoom> {
        self.preview.clone()
    }

    /// Store a tool-output/diff sidecar. Callers validate chat/part ids and
    /// the size cap before calling.
    pub fn put_blob(&self, chat: &str, part: &str, content_type: &str, body: Vec<u8>) -> usize {
        let bytes = body.len();
        lock(&self.blobs).insert(
            (chat.to_owned(), part.to_owned()),
            ToolBlob {
                content_type: content_type.to_owned(),
                body,
            },
        );
        bytes
    }

    pub fn get_blob(&self, chat: &str, part: &str) -> Option<ToolBlob> {
        lock(&self.blobs)
            .get(&(chat.to_owned(), part.to_owned()))
            .cloned()
    }

    /// Install the viewer-join handler once (engine assembly). Rooms created
    /// before it was installed share the same slot, so they see it too.
    pub fn set_chat_join_handler(&self, handler: ChatJoinHandler) {
        *lock(&self.on_join) = Some(handler);
    }

    pub fn chat(&self, id: &str) -> Arc<ChatRoom> {
        let mut chats = lock(&self.chats);
        chats
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(ChatRoom::with_join(id.to_owned(), self.on_join.clone())))
            .clone()
    }

    pub fn chat_ids(&self) -> Vec<String> {
        lock(&self.chats).keys().cloned().collect()
    }

    /// The number of distinct chats that have been opened on this host.
    pub fn chat_count(&self) -> usize {
        lock(&self.chats).len()
    }
}

/// Entry point the listener uses: serve one upgraded registry socket.
pub async fn serve_registry_ws<S>(room: Arc<RegistryRoom>, ws: WebSocketStream<S>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let conn = room.next_conn();
    serve_registry(room, ws, conn).await;
}

/// Entry point the listener uses: serve one upgraded chat socket.
pub async fn serve_chat_ws<S>(room: Arc<ChatRoom>, ws: WebSocketStream<S>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let conn = room.next_conn();
    serve_chat(room, ws, conn).await;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
