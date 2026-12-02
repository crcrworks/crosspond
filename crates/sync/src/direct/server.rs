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
//! http /healthz                      unauthenticated liveness
//! ```
//!
//! TLS is mandatory and self-signed; the bearer rides in `?token=` on dials
//! and `authorization: bearer` on HTTPS. There is no plaintext mode.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::http::{self, Head, HttpReply, PrefixedStream};
use super::pairing::{DirectIdentity, Pairing};
use super::rooms::{self, ChatRoom, DirectRooms, RegistryRoom};

/// How long a peer has to send its request head, and later a chat hello.
const HANDSHAKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// A running direct listener.
pub struct DirectServer {
    addr: SocketAddr,
    identity: DirectIdentity,
    rooms: Arc<DirectRooms>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
    /// Live peer connections: cut on shutdown, and by a test that needs to
    /// see a device redial and resync.
    connections: Arc<Connections>,
}

/// Every accepted peer's task, keyed so the whole set can be cut at once.
#[derive(Default)]
struct Connections {
    handles: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Connections {
    fn spawn(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let handle = tokio::spawn(fut);
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(handle);
    }

    /// Cut every live socket (finished task handles abort as a no-op).
    fn abort_all(&self) {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for handle in handles.drain(..) {
            handle.abort();
        }
    }
}

impl DirectServer {
    /// Bind and start accepting. `bind` may be `127.0.0.1:0` for an ephemeral
    /// port (tests); the real engine binds `0.0.0.0:<configured port>` so a
    /// tailnet/LAN peer can reach it.
    pub async fn start(bind: SocketAddr, identity: DirectIdentity) -> io::Result<Self> {
        let listener = TcpListener::bind(bind).await?;
        let addr = listener.local_addr()?;
        let tls = TlsAcceptor::from(
            identity
                .server_config()
                .map_err(|e| io::Error::other(format!("direct TLS config: {e}")))?,
        );
        let rooms = Arc::new(DirectRooms::new());
        let stop = Arc::new(Notify::new());
        let token = Arc::new(identity.token.clone());
        let connections = Arc::new(Connections::default());
        let task = {
            let connections = connections.clone();
            let rooms = rooms.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                loop {
                    let accepted = tokio::select! {
                        _ = stop.notified() => return,
                        accepted = listener.accept() => accepted,
                    };
                    let Ok((socket, peer)) = accepted else {
                        continue;
                    };
                    let tls = tls.clone();
                    let rooms = rooms.clone();
                    let token = token.clone();
                    connections.spawn(async move {
                        let Ok(stream) = tokio::time::timeout(HANDSHAKE_DEADLINE, tls.accept(socket))
                            .await
                            .unwrap_or_else(|_| {
                                Err(io::Error::new(io::ErrorKind::TimedOut, "TLS handshake"))
                            })
                        else {
                            return;
                        };
                        if let Err(err) = serve_connection(stream, rooms, &token).await {
                            tracing::debug!(%peer, error = %err, "direct connection ended");
                        }
                    });
                }
            })
        };
        Ok(Self {
            addr,
            identity,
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

    pub fn pairing(&self, host: &str) -> Pairing {
        self.identity.pairing(host, self.addr.port())
    }

    pub fn token(&self) -> &str {
        &self.identity.token
    }

    pub fn fingerprint(&self) -> &str {
        &self.identity.fingerprint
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

async fn serve_connection(
    mut stream: TlsStream<tokio::net::TcpStream>,
    rooms: Arc<DirectRooms>,
    token: &str,
) -> io::Result<()> {
    let mut buf = Vec::new();
    let Some(head) = http::read_head(&mut stream, &mut buf).await? else {
        return Ok(());
    };
    // `/health` is what the client's edge health probe asks for: the same
    // answer, so a paired device needs no special case.
    if matches!(head.path(), "/healthz" | "/health") {
        return http::respond(&mut stream, HttpReply::text(200, "ok")).await;
    }
    if !authorized(&head, token) {
        return http::respond(&mut stream, HttpReply::text(401, "unauthorized")).await;
    }
    if head.is_websocket_upgrade() {
        return upgrade(stream, head, rooms).await;
    }
    let body = if head.method == "POST" {
        let len = head.content_length();
        http::read_body(&mut stream, &mut buf, len).await?
    } else {
        Vec::new()
    };
    let reply = route_http(&head, &body, &rooms);
    http::respond(&mut stream, reply).await
}

async fn upgrade(
    stream: TlsStream<tokio::net::TcpStream>,
    head: Head,
    rooms: Arc<DirectRooms>,
) -> io::Result<()> {
    let path = head.path().to_owned();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let target = match segments.as_slice() {
        ["registry", _org, "ws"] => Target::Registry(rooms.registry()),
        ["chat2", chat, "ws"] => Target::Chat(rooms.chat(chat)),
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
    }
    Ok(())
}

enum Target {
    Registry(Arc<RegistryRoom>),
    Chat(Arc<ChatRoom>),
}

/// Query-param or bearer-header auth. The token is long and random; a fold
/// keeps the comparison from leaking its prefix through timing.
fn authorized(head: &Head, token: &str) -> bool {
    if let Some(found) = head.query("token") {
        return constant_time_eq(found.as_bytes(), token.as_bytes());
    }
    let Some(value) = head.header("authorization") else {
        return false;
    };
    let Some(found) = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")) else {
        return false;
    };
    constant_time_eq(found.trim().as_bytes(), token.as_bytes())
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

fn route_http(head: &Head, body: &[u8], rooms: &DirectRooms) -> HttpReply {
    let path = head.path();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match (head.method.as_str(), segments.as_slice()) {
        ("GET", ["registry", _org, "rows"]) => {
            let since = head.query("since").and_then(|v| v.parse().ok()).unwrap_or(0);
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
            let seq = head.query("seqCovered").and_then(|v| v.parse().ok()).unwrap_or(0);
            let staged = head.query("staged").and_then(|v| v.parse().ok());
            let frontier = head
                .header("x-chat2-frontier")
                .map(decode_base64)
                .unwrap_or_default();
            room.checkpoint_post(seq, frontier, staged, body.to_vec())
        }
        ("POST", ["chat2", chat, "checkpoint-part"]) => {
            let room = rooms.chat(chat);
            let offset = head.query("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
            room.checkpoint_part(offset, body.to_vec())
        }
        ("GET", ["chat2", chat, "rows"]) => {
            let room = rooms.chat(chat);
            let after = head.query("after").and_then(|v| v.parse().ok()).unwrap_or(0);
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
        ("GET", ["healthz"] | ["health"]) => HttpReply::text(200, "ok"),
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
    use crate::chat_frames::{self, decode, frame_type};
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
        let mut a = dial(&server, "/registry/org/ws", server.token()).await;
        let mut b = dial(&server, "/registry/org/ws", server.token()).await;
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
        let mut ws = dial(&server, "/chat2/chat-1/ws", server.token()).await;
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
    async fn the_checkpoint_is_range_resumable_and_http_rows_match_the_socket() {
        let (server, _dir) = start().await;
        let base = server.local_url();
        let http = pinned_http(server.fingerprint());
        let token = server.token();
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
}
