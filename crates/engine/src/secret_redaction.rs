//! Known-secret-value registry and streaming holdback.
//!
//! `zeron_proto::redact` masks *secret-shaped* text (tokens, URLs, env
//! assignments), but it cannot know an arbitrary credential value the way the
//! vault does. This module keeps the set of secret values currently known to
//! the engine and removes them from every model-bound output boundary — MCP
//! gateway responses, tool results, command output, doc tails, and logs —
//! *before* `zeron_proto::redact` runs.
//!
//! For streaming output, [`StreamingRedactor`] holds back the longest
//! registered value minus one byte at the end of each chunk, so a secret split
//! across two deltas is never emitted in pieces. Nothing is held back when no
//! values are registered, so existing output passes through unchanged.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

/// Replacement text for a known secret value. Chosen to match
/// `zeron_proto::redact`'s marker so downstream redaction and UI stay
/// consistent.
pub const REDACTED: &str = "[redacted]";

#[derive(Default)]
struct Inner {
    /// value -> registration id (last writer wins; values are idempotent).
    values: HashMap<String, u64>,
    next_id: u64,
    /// Values sorted longest first for overlap/earliest-match redaction.
    compiled: Vec<String>,
    longest: usize,
}

impl Inner {
    fn rebuild(&mut self) {
        self.compiled = self.values.keys().cloned().collect();
        self.compiled
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        self.longest = self.compiled.first().map_or(0, String::len);
    }
}

/// Shared registry of secret values known to this process. Cloning shares the
/// same registry. Empty by default, so the redaction pass is a no-op until a
/// secret is registered.
#[derive(Clone, Default)]
pub struct KnownSecretRegistry {
    inner: Arc<RwLock<Inner>>,
}

impl KnownSecretRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide registry used by engine output boundaries.
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<KnownSecretRegistry> = OnceLock::new();
        GLOBAL.get_or_init(KnownSecretRegistry::new)
    }

    /// Register a secret value. Empty values are ignored (they would match
    /// everywhere). Duplicate values keep the same entry. Returns a numeric
    /// registration id suitable for [`unregister_id`](Self::unregister_id).
    pub fn register(&self, value: impl AsRef<str>) -> u64 {
        let value = value.as_ref();
        if value.is_empty() {
            return 0;
        }
        let mut inner = self.inner.write().expect("secret registry lock poisoned");
        if let Some(id) = inner.values.get(value) {
            return *id;
        }
        inner.next_id = inner.next_id.saturating_add(1);
        let id = inner.next_id;
        inner.values.insert(value.to_owned(), id);
        inner.rebuild();
        id
    }

    /// Register every string leaf in a JSON value (e.g. decrypted secret
    /// material or header maps). Object keys are not secret values, and
    /// non-secret metadata fields (`scopes`, `tokenEndpoint`, `clientId`,
    /// `kind`, …) are skipped so common words like `read` are not redacted
    /// everywhere.
    pub fn register_json_strings(&self, value: &serde_json::Value) {
        self.register_json_strings_inner(value, None);
    }

    fn register_json_strings_inner(
        &self,
        value: &serde_json::Value,
        field: Option<&str>,
    ) {
        match value {
            serde_json::Value::String(s) => {
                if field.is_some_and(is_non_secret_material_field) {
                    return;
                }
                self.register(s);
            }
            serde_json::Value::Array(items) => {
                if field.is_some_and(is_non_secret_material_field) {
                    return;
                }
                for item in items {
                    self.register_json_strings_inner(item, field);
                }
            }
            serde_json::Value::Object(map) => {
                for (key, item) in map {
                    self.register_json_strings_inner(item, Some(key));
                }
            }
            _ => {}
        }
    }

    /// Remove an exact secret value.
    pub fn unregister(&self, value: &str) {
        let mut inner = self.inner.write().expect("secret registry lock poisoned");
        if inner.values.remove(value).is_some() {
            inner.rebuild();
        }
    }

    /// Remove by registration id.
    pub fn unregister_id(&self, id: u64) {
        if id == 0 {
            return;
        }
        let mut inner = self.inner.write().expect("secret registry lock poisoned");
        if let Some(value) = inner
            .values
            .iter()
            .find_map(|(value, entry_id)| (*entry_id == id).then(|| value.clone()))
        {
            inner.values.remove(&value);
            inner.rebuild();
        }
    }

    /// Drop all registered values (session/run teardown, tests).
    pub fn clear(&self) {
        let mut inner = self.inner.write().expect("secret registry lock poisoned");
        if !inner.values.is_empty() {
            inner.values.clear();
            inner.rebuild();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .read()
            .expect("secret registry lock poisoned")
            .values
            .is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner
            .read()
            .expect("secret registry lock poisoned")
            .values
            .len()
    }

    /// Byte length of the longest registered value (0 when empty).
    pub fn longest(&self) -> usize {
        self.inner
            .read()
            .expect("secret registry lock poisoned")
            .longest
    }

    /// Bytes that must be held back at the end of a chunk so a value split
    /// across the boundary cannot slip through.
    pub fn holdback_bytes(&self) -> usize {
        self.longest().saturating_sub(1)
    }

    /// Remove all known secret values from `text`, replacing each with
    /// [`REDACTED`]. Does not apply `zeron_proto::redact`; that runs after this
    /// at output boundaries.
    pub fn redact(&self, text: &str) -> String {
        let inner = self.inner.read().expect("secret registry lock poisoned");
        redact_with_values(text, &inner.compiled)
    }

    /// Byte-preserving variant for HTTP/MCP bodies that may be binary. Only
    /// the registered secret byte sequences are replaced; other bytes are
    /// forwarded unchanged.
    pub fn redact_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        let inner = self.inner.read().expect("secret registry lock poisoned");
        redact_bytes_with_values(bytes, &inner.compiled)
    }

    /// Registry redaction followed by the existing generic redactor.
    pub fn redact_output(&self, text: &str) -> String {
        let known = self.redact(text);
        zeron_proto::redact::redact_output(&known)
    }

    /// Registry redaction followed by the hardened command-output redactor.
    pub fn redact_command_output(&self, text: &str) -> String {
        let known = self.redact(text);
        zeron_proto::redact::redact_command_output(&known)
    }

    /// Start a streaming redaction that keeps state across chunks and shares
    /// this registry.
    pub fn streaming(&self) -> StreamingRedactor {
        StreamingRedactor::new(self.clone())
    }

    /// Byte-oriented streaming redaction for MCP gateway bodies.
    pub fn streaming_bytes(&self) -> StreamingByteRedactor {
        StreamingByteRedactor::new(self.clone())
    }
}

impl std::fmt::Debug for KnownSecretRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.read().expect("secret registry lock poisoned");
        f.debug_struct("KnownSecretRegistry")
            .field("count", &inner.values.len())
            .field("longest", &inner.longest)
            .field("values", &"<redacted>")
            .finish()
    }
}

/// Alias for callers that call it simply the secret registry.
pub type SecretRegistry = KnownSecretRegistry;

/// Process-wide registry convenience.
pub fn global_registry() -> &'static KnownSecretRegistry {
    KnownSecretRegistry::global()
}

/// Register a secret in the process-wide registry.
pub fn register_known_secret(value: impl AsRef<str>) -> u64 {
    KnownSecretRegistry::global().register(value)
}

/// Remove a secret from the process-wide registry.
pub fn unregister_known_secret(value: &str) {
    KnownSecretRegistry::global().unregister(value);
}

/// Clear the process-wide registry.
pub fn clear_known_secrets() {
    KnownSecretRegistry::global().clear();
}

/// Remove known secret values from text using the process-wide registry. This
/// is the pass to insert immediately before `zeron_proto::redact`.
pub fn redact_known(text: &str) -> String {
    KnownSecretRegistry::global().redact(text)
}

/// Known-secret pass + existing generic redaction (model-visible text/logs).
pub fn redact_output(text: &str) -> String {
    KnownSecretRegistry::global().redact_output(text)
}

/// Known-secret pass + existing hardened command-output redaction.
pub fn redact_command_output(text: &str) -> String {
    KnownSecretRegistry::global().redact_command_output(text)
}


/// Non-secret fields that may appear beside credentials in material JSON.
fn is_non_secret_material_field(field: &str) -> bool {
    matches!(
        field,
        "kind"
            | "type"
            | "provider"
            | "label"
            | "id"
            | "status"
            | "scopes"
            | "scope"
            | "tokenEndpoint"
            | "token_endpoint"
            | "clientId"
            | "client_id"
            | "resource"
            | "expiresAt"
            | "expires_at"
            | "account"
            | "email"
            | "login"
            | "url"
            | "endpoint"
    )
}

/// Replace known values using a precompiled longest-first list. Scans for the
/// earliest match; at the same position the longest value wins, so overlapping
/// values cannot leave a longer secret partly intact.
fn redact_with_values(text: &str, values: &[String]) -> String {
    if values.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < text.len() {
        let mut best: Option<(usize, usize)> = None;
        for value in values {
            if let Some(rel) = text[cursor..].find(value.as_str()) {
                let pos = cursor + rel;
                let len = value.len();
                let better = match best {
                    None => true,
                    Some((best_pos, best_len)) => {
                        pos < best_pos || (pos == best_pos && len > best_len)
                    }
                };
                if better {
                    best = Some((pos, len));
                }
            }
        }
        match best {
            Some((pos, len)) => {
                out.push_str(&text[cursor..pos]);
                out.push_str(REDACTED);
                cursor = pos + len;
            }
            None => {
                out.push_str(&text[cursor..]);
                break;
            }
        }
    }
    out
}

fn redact_bytes_with_values(bytes: &[u8], values: &[String]) -> Vec<u8> {
    if values.is_empty() || bytes.is_empty() {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    'scan: while cursor < bytes.len() {
        let mut best: Option<(usize, usize)> = None;
        'value: for value in values {
            let needle = value.as_bytes();
            if needle.is_empty() || needle.len() > bytes.len() - cursor {
                continue;
            }
            for offset in cursor..=bytes.len() - needle.len() {
                if &bytes[offset..offset + needle.len()] == needle {
                    let better = match best {
                        None => true,
                        Some((best_pos, best_len)) => {
                            offset < best_pos || (offset == best_pos && needle.len() > best_len)
                        }
                    };
                    if better {
                        best = Some((offset, needle.len()));
                    }
                    continue 'value;
                }
            }
        }
        match best {
            Some((pos, len)) => {
                out.extend_from_slice(&bytes[cursor..pos]);
                out.extend_from_slice(REDACTED.as_bytes());
                cursor = pos + len;
            }
            None => {
                out.extend_from_slice(&bytes[cursor..]);
                break 'scan;
            }
        }
    }
    out
}

/// Stateful streaming redactor. Feed chunks through [`push`](Self::push) and
/// call [`finish`](Self::finish) at end of stream.
///
/// It holds back up to `longest_registered_value - 1` bytes after each push
/// (adjusted down to a UTF-8 boundary when necessary). Any secret split across
/// a chunk boundary therefore stays entirely inside the held tail until its
/// final byte arrives. With no registered secrets, pushes return the chunk
/// unchanged and nothing is held.
pub struct StreamingRedactor {
    registry: KnownSecretRegistry,
    pending: String,
}

impl StreamingRedactor {
    pub fn new(registry: KnownSecretRegistry) -> Self {
        Self {
            registry,
            pending: String::new(),
        }
    }

    /// Streaming redactor over the process-wide registry.
    pub fn global() -> Self {
        Self::new(KnownSecretRegistry::global().clone())
    }

    pub fn registry(&self) -> &KnownSecretRegistry {
        &self.registry
    }

    /// Feed a chunk, returning text safe to emit now. The returned pieces
    /// concatenate (with [`finish`](Self::finish)) to the fully redacted text.
    pub fn push(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        if self.registry.is_empty() {
            // Fast path: nothing registered means nothing to hold back.
            self.pending.push_str(chunk);
            return std::mem::take(&mut self.pending);
        }
        self.pending.push_str(chunk);
        let redacted = self.registry.redact(&self.pending);
        let hold = self.registry.holdback_bytes();
        if hold == 0 || redacted.len() <= hold {
            self.pending = redacted;
            return String::new();
        }
        let mut cut = redacted.len() - hold;
        while cut > 0 && !redacted.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut out = redacted[..cut].to_owned();
        self.pending = redacted[cut..].to_owned();
        out.shrink_to_fit();
        out
    }

    /// Alias for [`push`](Self::push).
    pub fn push_str(&mut self, chunk: &str) -> String {
        self.push(chunk)
    }

    /// Flush everything held back and redact it with the registry's current
    /// state. Emits the final tail; subsequent pushes start a fresh stream.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let tail = std::mem::take(&mut self.pending);
        self.registry.redact(&tail)
    }

    /// Alias for [`finish`](Self::finish).
    pub fn flush(&mut self) -> String {
        self.finish()
    }

    /// Bytes currently held back (never exposed through logs; tests/ops).
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Apply the generic `zeron_proto::redact` pass to an already-redacted
    /// stream output (convenience for callers that need both layers).
    pub fn finish_output(&mut self) -> String {
        zeron_proto::redact::redact_output(&self.finish())
    }
}

impl std::fmt::Debug for StreamingRedactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingRedactor")
            .field("pending_len", &self.pending.len())
            .field("pending", &"<redacted>")
            .finish()
    }
}

/// Byte-preserving streaming redactor used by the MCP gateway. Holds back
/// `longest - 1` raw bytes so a secret split across arbitrary byte chunks
/// cannot be forwarded, without decoding non-UTF-8 response bodies.
pub struct StreamingByteRedactor {
    registry: KnownSecretRegistry,
    pending: Vec<u8>,
}

impl StreamingByteRedactor {
    pub fn new(registry: KnownSecretRegistry) -> Self {
        Self {
            registry,
            pending: Vec::new(),
        }
    }

    /// Streaming byte redactor over the process-wide registry.
    pub fn global() -> Self {
        Self::new(KnownSecretRegistry::global().clone())
    }

    pub fn registry(&self) -> &KnownSecretRegistry {
        &self.registry
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if chunk.is_empty() {
            return Vec::new();
        }
        if self.registry.is_empty() {
            if self.pending.is_empty() {
                return chunk.to_vec();
            }
            self.pending.extend_from_slice(chunk);
            return std::mem::take(&mut self.pending);
        }
        self.pending.extend_from_slice(chunk);
        let redacted = self.registry.redact_bytes(&self.pending);
        let hold = self.registry.holdback_bytes();
        if hold == 0 || redacted.len() <= hold {
            self.pending = redacted;
            return Vec::new();
        }
        let cut = redacted.len() - hold;
        let out = redacted[..cut].to_vec();
        self.pending = redacted[cut..].to_vec();
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let tail = std::mem::take(&mut self.pending);
        self.registry.redact_bytes(&tail)
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

impl std::fmt::Debug for StreamingByteRedactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingByteRedactor")
            .field("pending_len", &self.pending.len())
            .field("pending", &"<redacted>")
            .finish()
    }
}

/// Convenience: redact one piece of a stream over the process-wide registry.
/// Prefer keeping a [`StreamingRedactor`] across chunks; a fresh one per chunk
/// cannot catch secrets split between calls.
pub fn redact_chunk(chunk: &str) -> String {
    let mut redactor = StreamingRedactor::global();
    let mut out = redactor.push(chunk);
    out.push_str(&redactor.finish());
    out
}

/// In-place known-secret pass for a single `AgentEvent`, with streaming state
/// for text/reasoning deltas. Used at the engine run pipeline before the doc
/// fold, tool-result handling, and publishing.
///
/// `Subagent` wrappers are left for the caller to route to the subagent's own
/// streaming redactor, so parent and subagent text never share a holdback.
pub fn redact_event_in_place(
    event: &mut zeron_proto::AgentEvent,
    stream: &mut StreamingRedactor,
) {
    use zeron_proto::AgentEvent;
    match event {
        AgentEvent::TextDelta { text } => {
            *text = stream.push(text);
        }
        AgentEvent::ReasoningDelta { text } => {
            *text = stream.push(text);
        }
        AgentEvent::ToolResult { output, .. } => {
            if let Some(output) = output {
                *output = stream.registry().redact(output);
            }
        }
        AgentEvent::Error { message } => {
            *message = stream.registry().redact(message);
        }
        AgentEvent::Done { error, .. } => {
            // A held-back partial tail reaches the transcript before Done via
            // `flush_stream_event` at the engine boundary. Error text still
            // gets the non-streaming known-secret pass here.
            if let Some(error) = error {
                *error = stream.registry().redact(error);
            }
        }
        _ => {}
    }
}

/// Owned-event convenience wrapper around [`redact_event_in_place`].
pub fn redact_event(
    mut event: zeron_proto::AgentEvent,
    stream: &mut StreamingRedactor,
) -> zeron_proto::AgentEvent {
    redact_event_in_place(&mut event, stream);
    event
}

/// Flush a streaming redactor when a run ends. Returns an optional
/// `TextDelta` carrying the held-back remainder, to be folded before `Done`.
pub fn flush_stream_event(stream: &mut StreamingRedactor) -> Option<zeron_proto::AgentEvent> {
    let tail = stream.finish();
    if tail.is_empty() {
        None
    } else {
        Some(zeron_proto::AgentEvent::TextDelta { text: tail })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_value_is_redacted_everywhere() {
        let registry = KnownSecretRegistry::new();
        registry.register("sk-known-secret");
        assert_eq!(
            registry.redact("token=sk-known-secret and again sk-known-secret!"),
            "token=[redacted] and again [redacted]!"
        );
    }

    #[test]
    fn empty_values_are_ignored_and_duplicates_are_idempotent() {
        let registry = KnownSecretRegistry::new();
        let zero = registry.register("");
        assert_eq!(zero, 0);
        assert!(registry.is_empty());
        let id = registry.register("secret");
        let id2 = registry.register("secret");
        assert_eq!(id, id2);
        assert_eq!(registry.len(), 1);
        registry.unregister_id(id);
        assert!(registry.is_empty());
    }

    #[test]
    fn unregister_and_clear_work() {
        let registry = KnownSecretRegistry::new();
        registry.register("alpha");
        registry.register("beta");
        assert_eq!(registry.redact("alpha beta"), "[redacted] [redacted]");
        registry.unregister("alpha");
        assert_eq!(registry.redact("alpha beta"), "alpha [redacted]");
        registry.clear();
        assert_eq!(registry.redact("alpha beta"), "alpha beta");
    }

    #[test]
    fn overlapping_values_redact_longest_at_same_start() {
        let registry = KnownSecretRegistry::new();
        registry.register("abcd");
        registry.register("abcdef");
        assert_eq!(registry.redact("xxabcdefyy"), "xx[redacted]yy");
        // A shorter value found inside a longer one is consumed by it.
        registry.clear();
        registry.register("abc");
        registry.register("bcd");
        assert_eq!(registry.redact("abcd"), "[redacted]d");
    }

    #[test]
    fn registry_debug_never_leaks_values() {
        let registry = KnownSecretRegistry::new();
        registry.register("super-secret-value");
        let debug = format!("{registry:?}");
        assert!(!debug.contains("super-secret-value"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        let stream = registry.streaming();
        let debug = format!("{stream:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn streaming_finds_secret_split_across_chunk_boundaries() {
        let registry = KnownSecretRegistry::new();
        let secret = "sk-ant-api03-abcdefghijklmnop";
        registry.register(secret);
        // Split at every possible boundary inside the secret, one scenario per
        // boundary; the concatenated output must never contain the secret.
        for split in 1..secret.len() {
            let mut redactor = registry.streaming();
            let text = format!("before {} after", secret);
            let cut = "before ".len() + split;
            let mut emitted = redactor.push(&text[..cut]);
            assert!(!emitted.contains(secret), "split {split}: {emitted}");
            emitted.push_str(&redactor.push(&text[cut..]));
            emitted.push_str(&redactor.finish());
            assert!(!emitted.contains(secret), "split {split}: {emitted}");
            assert_eq!(emitted, "before [redacted] after", "split {split}");
        }
    }

    #[test]
    fn streaming_holds_prefix_until_final_chunk_or_flush() {
        let registry = KnownSecretRegistry::new();
        registry.register("abcdefgh");
        let mut redactor = registry.streaming();
        // Partial value at the end is held back, not emitted.
        let first = redactor.push("hello abc");
        assert!(!first.contains("abc"), "partial secret prefix held: {first}");
        assert!(first.starts_with("he"));
        assert!(redactor.is_pending());
        let second = redactor.push("defgh world");
        assert!(!second.contains("abcdefgh"));
        let all = first + &second + &redactor.finish();
        assert_eq!(all, "hello [redacted] world");
        // Flush emits anything still pending.
        let mut redactor = registry.streaming();
        assert_eq!(redactor.push("tail ab"), "");
        let tail = redactor.finish();
        assert_eq!(tail, "tail ab");
        assert!(!redactor.is_pending());
    }

    #[test]
    fn streaming_handles_utf8_chunk_boundaries_and_content() {
        let registry = KnownSecretRegistry::new();
        registry.register("秘密のトークン");
        let text = "前秘密のトークン後";
        let mut redactor = registry.streaming();
        let mut emitted = String::new();
        for ch in text.chars() {
            emitted.push_str(&redactor.push(&ch.to_string()));
        }
        emitted.push_str(&redactor.finish());
        assert_eq!(emitted, "前[redacted]後");
        assert!(!emitted.contains("秘密のトークン"));
    }

    #[test]
    fn streaming_is_a_noop_when_registry_empty() {
        let registry = KnownSecretRegistry::new();
        let mut redactor = registry.streaming();
        assert_eq!(redactor.push("one "), "one ");
        assert_eq!(redactor.push("two"), "two");
        assert_eq!(redactor.finish(), "");
        assert_eq!(redactor.pending_len(), 0);
    }

    #[test]
    fn streaming_redacts_multiple_values_and_exact_whole_secret() {
        let registry = KnownSecretRegistry::new();
        registry.register("token-a");
        registry.register("token-b");
        let mut redactor = registry.streaming();
        let mut emitted = String::new();
        for chunk in ["x token-", "a middle token-", "b y", " token-a"] {
            emitted.push_str(&redactor.push(chunk));
        }
        emitted.push_str(&redactor.finish());
        assert_eq!(emitted, "x [redacted] middle [redacted] y [redacted]");
    }

    #[test]
    fn redaction_happens_before_generic_redact_output() {
        let registry = KnownSecretRegistry::new();
        registry.register("opaque-value-without-shape");
        let output = registry.redact_output("value opaque-value-without-shape Bearer abcdefghijklmnop");
        assert!(!output.contains("opaque-value-without-shape"));
        assert!(!output.contains("abcdefghijklmnop"));
        assert!(output.contains("[redacted]"));
    }

    #[test]
    fn register_json_strings_collects_nested_secret_values() {
        let registry = KnownSecretRegistry::new();
        registry.register_json_strings(&serde_json::json!({
            "headers": {"Authorization": "Bearer tok-123", "X-Key": "key-456"},
            "scopes": ["read"],
            "nested": [{"refreshToken": "refresh-789"}]
        }));
        let redacted = registry.redact(
            "Bearer tok-123 key-456 read refresh-789",
        );
        assert_eq!(redacted, "[redacted] [redacted] read [redacted]");
    }

    #[test]
    fn byte_streaming_redacts_split_secrets_and_preserves_binary() {
        let registry = KnownSecretRegistry::new();
        registry.register("secret-bytes");
        let mut redactor = registry.streaming_bytes();
        let input = b"\xff\x00 before sec";
        let mut out = redactor.push(input);
        out.extend(redactor.push(b"ret-bytes after \xfe"));
        out.extend(redactor.finish());
        assert_eq!(out, b"\xff\x00 before [redacted] after \xfe");
        assert!(!out.windows(12).any(|w| w == b"secret-bytes"));
    }

    #[test]
    fn process_wide_helpers_and_streaming_redact_event() {
        // Use a unique value and clean up even on failure so parallel engine
        // tests aren't affected.
        let value = "engine-global-known-secret-7f3a";
        register_known_secret(value);
        let registry = KnownSecretRegistry::global();
        assert!(registry.len() >= 1);
        assert_eq!(redact_known("x engine-global-known-secret-7f3a y"), "x [redacted] y");
        let mut stream = StreamingRedactor::global();
        let first = redact_event(
            zeron_proto::AgentEvent::TextDelta {
                text: "x engine-global-".into(),
            },
            &mut stream,
        );
        let zeron_proto::AgentEvent::TextDelta { text } = first else {
            panic!("expected TextDelta");
        };
        let second = redact_event(
            zeron_proto::AgentEvent::TextDelta {
                text: "known-secret-7f3a y".into(),
            },
            &mut stream,
        );
        let zeron_proto::AgentEvent::TextDelta { text: second } = second else {
            panic!("expected TextDelta");
        };
        let tail = flush_stream_event(&mut stream)
            .map(|event| match event {
                zeron_proto::AgentEvent::TextDelta { text } => text,
                _ => String::new(),
            })
            .unwrap_or_default();
        let all = format!("{text}{second}{tail}");
        assert_eq!(all, "x [redacted] y");
        unregister_known_secret(value);
        assert!(redact_known("x engine-global-known-secret-7f3a y").contains(value));
    }
}
