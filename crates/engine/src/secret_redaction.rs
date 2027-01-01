//! Known-secret-value registry and byte-stream redaction.
//!
//! `zeron_proto::redact` masks *secret-shaped* text (tokens, URLs, env
//! assignments), but it cannot know an arbitrary credential value the way the
//! vault does. This module keeps the set of secret values currently known to
//! the engine and removes them from the output boundaries that apply it — MCP
//! gateway responses, tool results, command output, doc tails, plugin output,
//! and logs — *before* `zeron_proto::redact` runs.
//!
//! [`StreamingByteRedactor`] is the only stateful holdback left: the MCP
//! gateway uses it on raw response bytes so a secret split across chunks is
//! never forwarded. Chat transcript deltas are not redacted in flight.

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
    fn process_wide_helpers_redact_known() {
        // Use a unique value and clean up even on failure so parallel engine
        // tests aren't affected.
        let value = "engine-global-known-secret-7f3a";
        register_known_secret(value);
        let registry = KnownSecretRegistry::global();
        assert!(registry.len() >= 1);
        assert_eq!(redact_known("x engine-global-known-secret-7f3a y"), "x [redacted] y");
        unregister_known_secret(value);
        assert!(redact_known("x engine-global-known-secret-7f3a y").contains(value));
    }
}
