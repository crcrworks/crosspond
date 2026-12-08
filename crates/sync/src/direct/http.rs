//! Just enough HTTP/1.1 for the direct listener: parse one request head, read
//! a content-length body, write a response. The listener shares one port
//! between WebSocket upgrades and plain HTTPS calls (checkpoint download,
//! rows pull/push, registry rows/push), so the head is read here and — for an
//! upgrade — replayed into tungstenite by [`PrefixedStream`].
//!
//! Keep-alive is not offered: every response carries `connection: close`.
//! Peers here are our own clients (reqwest, tungstenite) on a LAN/tailnet,
//! where a fresh connection costs nothing and a half-parsed body would cost a
//! lot.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

/// A larger head is a bug or an attack; every real request here is < 1 KiB.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;
/// The largest single checkpoint the edge accepts; a body past this is refused.
pub const MAX_BODY_BYTES: usize = 40 * 1024 * 1024;

pub struct Head {
    pub method: String,
    pub target: String,
    /// The exact bytes consumed, replayed into tungstenite on an upgrade.
    pub raw: Vec<u8>,
    headers: Vec<(String, String)>,
}

impl Head {
    /// Path only (query stripped), percent-decoding nothing: chat ids and org
    /// ids are opaque tokens, never spaces or slashes.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }

    /// `?token=` — one of the two places a bearer may arrive (the other is
    /// the `authorization` header, used by the HTTPS endpoints).
    pub fn query(&self, name: &str) -> Option<String> {
        let query = self.target.split_once('?')?.1;
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=')?;
            if key == name {
                return Some(percent_decode(value));
            }
        }
        None
    }

    pub fn is_websocket_upgrade(&self) -> bool {
        self.header("upgrade")
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
    }

    pub fn content_length(&self) -> usize {
        self.header("content-length")
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    }

    /// `range: bytes=<start>-` — checkpoint resume.
    pub fn range_start(&self) -> Option<usize> {
        let value = self.header("range")?;
        let rest = value.trim().strip_prefix("bytes=")?;
        let start = rest.split('-').next()?;
        start.trim().parse().ok()
    }
}

/// Read one request head. `buf` is the caller's read buffer: bytes after the
/// head (a body that arrived in the same segment) stay in it.
pub async fn read_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> io::Result<Option<Head>> {
    loop {
        if let Some(end) = find_head_end(buf) {
            let head_bytes: Vec<u8> = buf.drain(..end).collect();
            return Ok(Some(parse_head(&head_bytes)?));
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request head too large",
            ));
        }
        let mut chunk = [0u8; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

/// Read exactly `len` body bytes (`buf` holds whatever came with the head).
pub async fn read_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    len: usize,
) -> io::Result<Vec<u8>> {
    if len > MAX_BODY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    while buf.len() < len {
        let mut chunk = [0u8; 64 * 1024];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request body truncated",
            ));
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Ok(buf.drain(..len).collect())
}

/// One HTTPS answer, before it is written.
pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl HttpReply {
    pub fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body,
        }
    }

    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json".into())],
            body: body.into().into_bytes(),
        }
    }

    /// A JSON body with the matching content type — what `/healthz` and the
    /// pairing routes answer.
    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json".into())],
            body: value.to_string().into_bytes(),
        }
    }

    pub fn not_found() -> Self {
        Self::text(404, r#"{"error":"not found"}"#)
    }
}

/// Write one response and flush.
pub async fn respond<S: AsyncWrite + Unpin>(stream: &mut S, reply: HttpReply) -> io::Result<()> {
    let HttpReply {
        status,
        headers,
        body,
    } = reply;
    let body = body.as_slice();
    let headers = headers.as_slice();
    let reason = reason_phrase(status);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    Ok(())
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        _ => "Internal Server Error",
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|at| at + 4)
}

fn parse_head(bytes: &[u8]) -> io::Result<Head> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split("\r\n");
    let request = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty request"))?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    if method.is_empty() || target.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed request line",
        ));
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    Ok(Head {
        method,
        target,
        raw: bytes.to_vec(),
        headers,
    })
}

/// `%XX` and `+` decoding for query values. Tokens are hex, so this is
/// defensive rather than load-bearing.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Replays already-consumed bytes before reading the inner stream — how the
/// handshake head that [`read_head`] ate reaches tungstenite's own parser.
pub struct PrefixedStream<S> {
    prefix: std::io::Cursor<Vec<u8>>,
    inner: S,
}

impl<S> PrefixedStream<S> {
    pub fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix: std::io::Cursor::new(prefix),
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let position = self.prefix.position();
        let total = self.prefix.get_ref().len() as u64;
        if position < total {
            let start = position as usize;
            let end = (start + buf.remaining()).min(total as usize);
            let bytes = self.prefix.get_ref()[start..end].to_vec();
            buf.put_slice(&bytes);
            self.prefix.set_position(end as u64);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
