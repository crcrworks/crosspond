//! Typed Vault host boundary for plugins and the Mail / Google / Apple host
//! adapters (docs/design/vault.md §5.1, §5.2, §5.4).
//!
//! Two rules hold everywhere in this module:
//!
//! - A plugin never receives a Vault value, a grant, an OAuth token or a
//!   header. It asks for a typed operation (`mail.list`, `google.search`,
//!   `mail.send`, …); the engine checks the per-connection grant and runs the
//!   operation against an endpoint derived from the connection, never from a
//!   plugin argument. `ConnectionKind::Plugin` grants are never handed to a
//!   plugin.
//! - Reads and drafts are governed by the plugin's per-connection grant.
//!   External effects (send, delete, share, …) additionally require a
//!   one-time confirmation bound to the SHA-256 of the exact action content.
//!   There is no "always allow" and this module never touches `input_ledger`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use base64::Engine as _;
use zeron_proto::vault::{
    Connection, ConnectionKind, ConnectionStatus, ExternalActionToken, Grant, GrantMaterial,
    SecretKind, SecretMaterial, SecretStatus, View,
};

use crate::local_vault::LocalVault;
use crate::plugins::manifest::{VAULT_ACTIONS, VAULT_SERVICES};

/// How long a host-proxy grant lives inside the engine.
pub const GRANT_TTL_MS: i64 = 30_000;
/// How long a person's one-time confirmation stays valid.
pub const CONFIRM_TTL_MS: i64 = 120_000;
/// Persisted per-plugin connection grants.
pub const GRANTS_FILE: &str = "vault-plugin-grants.json";
/// The host-only consumer name the credential broker uses; never a plugin.
const INTERNAL_BROKER: &str = "credential-broker";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

// ── SSRF / URL validation (ported from edge/vault/src/ssrf.ts) ──────────────

const MAX_URL_LENGTH: usize = 2048;
const BLOCKED_EXACT_HOSTS: &[&str] = &[
    "localhost",
    "metadata.google.internal",
    "169.254.169.254",
    "100.100.100.200",
];
const BLOCKED_SUFFIXES: &[&str] = &[".localhost", ".local", ".internal", ".arpa"];

fn ipv4_like_part(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    if let Some(hexpart) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        return !hexpart.is_empty() && hexpart.chars().all(|c| c.is_ascii_hexdigit());
    }
    if part.len() > 1 && part.starts_with('0') {
        return part.chars().all(|c| ('0'..='7').contains(&c));
    }
    part.chars().all(|c| c.is_ascii_digit())
}

fn is_ipv4_like(host: &str) -> bool {
    let clean = host.trim_end_matches('.');
    if clean.is_empty() {
        return false;
    }
    let parts: Vec<&str> = clean.split('.').collect();
    (1..=4).contains(&parts.len()) && parts.iter().all(|p| ipv4_like_part(p))
}

fn raw_host(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.starts_with('[') {
        return Some(authority.to_owned());
    }
    Some(authority.split(':').next().unwrap_or(authority).to_owned())
}

fn valid_dns_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 63 {
        return false;
    }
    let bytes = label.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    if !bytes[bytes.len() - 1].is_ascii_lowercase() && !bytes[bytes.len() - 1].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Validate a remote HTTPS URL the same way `assertSafeHttpsUrl` does in the
/// Cloud Vault edge worker: no IP literals, no private/internal names, no
/// embedded credential, HTTPS only, default 443 unless allowed.
pub fn assert_safe_https_url(
    raw: &str,
    label: &str,
    allow_custom_port: bool,
) -> Result<reqwest::Url, String> {
    if raw.is_empty() || raw.len() > MAX_URL_LENGTH {
        return Err(format!("{label} must be a non-empty URL string"));
    }
    if raw.trim() != raw || raw.chars().any(|c| c.is_control()) {
        return Err(format!(
            "{label} must not contain whitespace padding or control characters"
        ));
    }
    let parsed = reqwest::Url::parse(raw).map_err(|_| format!("{label} is not a valid URL"))?;
    if parsed.scheme() != "https" {
        return Err(format!("{label} must use https"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{label} must not contain a username or password"));
    }
    if !allow_custom_port && parsed.port().is_some_and(|p| p != 443) {
        return Err(format!("{label} must use the default HTTPS port (443)"));
    }
    let host = parsed
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(format!("{label} must include a hostname"));
    }
    if host.starts_with('[') || host.contains(':') {
        return Err(format!("{label} must not use an IPv6 literal"));
    }
    if let Some(raw) = raw_host(raw) {
        if raw.starts_with('[') || raw.contains(':') {
            return Err(format!("{label} must not use an IPv6 literal"));
        }
        if is_ipv4_like(&raw) {
            return Err(format!("{label} must not use an IPv4 literal"));
        }
    }
    if host.starts_with('.') || host.contains("..") {
        return Err(format!("{label} has an invalid hostname"));
    }
    let host = host.strip_suffix('.').unwrap_or(&host);
    if host.is_empty() || host.len() > 253 {
        return Err(format!("{label} has an invalid hostname"));
    }
    if BLOCKED_EXACT_HOSTS.contains(&host) {
        return Err(format!("{label} host \"{host}\" is not allowed"));
    }
    if BLOCKED_SUFFIXES.iter().any(|s| host.ends_with(s)) {
        return Err(format!("{label} host \"{host}\" is not allowed"));
    }
    if is_ipv4_like(host) {
        return Err(format!("{label} must not use an IPv4 literal"));
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err(format!(
            "{label} must use a fully qualified public hostname"
        ));
    }
    if !labels.iter().all(|l| valid_dns_label(l)) {
        return Err(format!("{label} has an invalid hostname"));
    }
    if labels
        .last()
        .is_some_and(|tld| !tld.is_empty() && tld.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!("{label} has an invalid TLD"));
    }
    Ok(parsed)
}

// ── Per-connection plugin grants ────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginConnectionGrant {
    pub plugin_id: String,
    pub connection_id: String,
    pub actions: Vec<String>,
    generation: u64,
    /// The service this connection was allowed for.
    service: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrantsFile {
    version: u32,
    grants: Vec<PluginConnectionGrant>,
}

/// What a plugin may see about a connection: id, service, account label and
/// status only. Never a token, header, refresh token, client secret or grant.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginConnectionView {
    pub id: String,
    pub service: String,
    pub account_label: Option<String>,
    pub status: String,
}

struct Confirmation {
    id: String,
    plugin: String,
    action: String,
    connection_id: String,
    action_hash: String,
    summary: Value,
    expires_at: i64,
    token: Option<ExternalActionToken>,
    used: bool,
}

struct PendingOAuth {
    service: String,
    account_label: Option<String>,
    scopes: Vec<String>,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    redirect_uri: String,
    verifier: String,
    allowed_endpoints: Vec<String>,
    expires_at: i64,
}

/// Result of starting the person's PKCE OAuth flow in Settings. The secret
/// verifier and client secret stay in the engine.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStart {
    pub authorization_url: String,
    pub state: String,
    pub expires_at: i64,
}

/// The typed host request after validation: fixed endpoint derived from the
/// connection, authorization material from the Vault grant, no plugin URL.
pub struct PreparedCall {
    pub plugin: String,
    pub action: String,
    pub service: String,
    pub connection_id: String,
    pub action_hash: String,
    pub external: bool,
    method: &'static str,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Value>,
}

impl fmt::Debug for PreparedCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedCall")
            .field("plugin", &self.plugin)
            .field("action", &self.action)
            .field("service", &self.service)
            .field("connection_id", &self.connection_id)
            .field("action_hash", &self.action_hash)
            .field("external", &self.external)
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &"<redacted>")
            .finish()
    }
}

/// A host adapter's fixed HTTP request. Header values are secret and never
/// logged or displayed.
pub struct HostHttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
}

impl fmt::Debug for HostHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostHttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct HostHttpResponse {
    pub status: u16,
    pub body: Value,
}

/// The host adapter transport boundary (tests substitute a fake; production
/// uses reqwest with redirects disabled). No plugin-provided URL reaches it:
/// only [`PreparedCall`]'s fixed endpoint does.
pub trait HostIo: Send + Sync {
    fn call(&self, request: HostHttpRequest) -> Result<HostHttpResponse, String>;
}

/// Production transport: HTTPS with redirects disabled and a timeout.
pub struct HttpIo;

impl HostIo for HttpIo {
    fn call(&self, request: HostHttpRequest) -> Result<HostHttpResponse, String> {
        // Run a small runtime on a scoped thread so this works whether or not
        // the caller is inside a tokio runtime.
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|_| "host transport unavailable".to_string())?;
                    runtime.block_on(async move {
                        let client = reqwest::Client::builder()
                            .redirect(reqwest::redirect::Policy::none())
                            .timeout(std::time::Duration::from_secs(30))
                            .build()
                            .map_err(|_| "host transport unavailable".to_string())?;
                        let method = reqwest::Method::from_bytes(request.method.as_bytes())
                            .map_err(|_| "host transport method refused".to_string())?;
                        let form = request.headers.iter().any(|(name, value)| {
                            name.eq_ignore_ascii_case("content-type")
                                && value.to_ascii_lowercase().contains("application/x-www-form-urlencoded")
                        });
                        let mut builder = client.request(method, &request.url);
                        for (name, value) in &request.headers {
                            if name.eq_ignore_ascii_case("content-type") && form {
                                continue;
                            }
                            builder = builder.header(name, value);
                        }
                        if let Some(body) = &request.body {
                            if form {
                                let mut pairs: Vec<(String, String)> = Vec::new();
                                if let Some(map) = body.as_object() {
                                    for (key, value) in map {
                                        if let Some(text) = value.as_str() {
                                            pairs.push((urlencode(key), urlencode(text)));
                                        } else if !value.is_null() {
                                            pairs.push((urlencode(key), urlencode(&value.to_string())));
                                        }
                                    }
                                }
                                builder = builder
                                    .header("content-type", "application/x-www-form-urlencoded")
                                    .body(pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"));
                            } else {
                                builder = builder.json(body);
                            }
                        }
                        let response = builder
                            .send()
                            .await
                            .map_err(|_| "the host could not reach the connection's endpoint".to_string())?;
                        let status = response.status().as_u16();
                        let bytes = response
                            .bytes()
                            .await
                            .map_err(|_| "the host could not read the endpoint's answer".to_string())?;
                        if bytes.len() > 8 * 1024 * 1024 {
                            return Err("the endpoint's answer was too large".into());
                        }
                        let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                            json!({ "text": String::from_utf8_lossy(&bytes) })
                        });
                        Ok(HostHttpResponse { status, body })
                    })
                })
                .join()
                .unwrap_or_else(|_| Err("host transport failed".into()))
        })
    }
}

/// What a host adapter returns to the engine (and, normalized, to a plugin):
/// only data, never credentials.
pub type HostResult = Value;

/// The engine's Vault host: per-connection plugin grants, typed host adapters
/// for Mail / Google / Apple, and one-time external-action confirmations.
/// Cheap to share as `Arc<VaultHost>`.
pub struct VaultHost {
    data_dir: PathBuf,
    vault: Mutex<Option<Arc<LocalVault>>>,
    grants: Mutex<Vec<PluginConnectionGrant>>,
    confirmations: Mutex<HashMap<String, Confirmation>>,
    refresh_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pending_oauth: Mutex<HashMap<String, PendingOAuth>>,
    io: Mutex<Arc<dyn HostIo>>,
}

impl VaultHost {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        let data_dir = data_dir.as_ref().to_path_buf();
        let grants = load_grants(&data_dir);
        Self {
            data_dir,
            vault: Mutex::new(None),
            grants: Mutex::new(grants),
            confirmations: Mutex::new(HashMap::new()),
            refresh_locks: Mutex::new(HashMap::new()),
            pending_oauth: Mutex::new(HashMap::new()),
            io: Mutex::new(Arc::new(HttpIo)),
        }
    }

    /// Replace the transport (tests use a fake that asserts the fixed endpoint
    /// and the host-held authorization header).
    pub fn set_io(&self, io: Arc<dyn HostIo>) {
        *lock(&self.io) = io;
    }

    /// The Local Vault, opened lazily in `{data_dir}/vault/`.
    pub fn vault(&self) -> Result<Arc<LocalVault>, String> {
        if let Some(vault) = lock(&self.vault).clone() {
            return Ok(vault);
        }
        let opened = LocalVault::open(&self.data_dir)
            .map(Arc::new)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        let mut slot = lock(&self.vault);
        if let Some(vault) = slot.clone() {
            return Ok(vault);
        }
        *slot = Some(opened.clone());
        Ok(opened)
    }

    // ── grants (always the person's action) ────────────────────────────────

    /// Allow `plugin_id` to use `connection_id` for `actions`. This is a
    /// person-level decision: no agent or plugin message can call it (the RPC
    /// gate refuses agent callers). Installing a plugin never shares an
    /// account.
    pub fn allow_connection(
        &self,
        plugin_id: &str,
        connection_id: &str,
        actions: &[String],
    ) -> Result<PluginConnectionGrant, String> {
        if plugin_id.trim().is_empty() || connection_id.trim().is_empty() {
            return Err("A grant needs a plugin and a connection".into());
        }
        let vault = self.vault()?;
        let connection = vault
            .get_connection(connection_id)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?
            .ok_or_else(|| "connection not found".to_string())?;
        if connection.kind == ConnectionKind::Plugin {
            return Err(
                "A plugin-owned connection's grant is never handed to a plugin".into(),
            );
        }
        if connection.status != ConnectionStatus::Connected {
            return Err("connection is not connected".into());
        }
        if connection.service.trim().is_empty() {
            return Err("connection has no service".into());
        }
        // A connection marked with explicit consumers only shares with those
        // consumers; the person's per-plugin grant is still required on top.
        if !connection.allowed_consumers.is_empty()
            && !connection.allowed_consumers.iter().any(|c| {
                c == plugin_id
                    || c == &format!("plugin:{plugin_id}")
                    || c == "plugins"
                    || c == "*"
            })
        {
            return Err("this connection isn't shared with plugins".into());
        }
        let mut actions: Vec<String> = actions
            .iter()
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty())
            .collect();
        actions.sort();
        actions.dedup();
        if actions.is_empty() {
            return Err("A grant needs at least one action".into());
        }
        for action in &actions {
            let (service, _) = action
                .split_once('.')
                .ok_or_else(|| format!("\"{action}\" isn't a typed host operation"))?;
            if !VAULT_SERVICES.contains(&service)
                || !VAULT_ACTIONS.contains(&action.as_str())
            {
                return Err(format!("\"{action}\" isn't a typed host operation"));
            }
            if service != connection.service {
                return Err(format!(
                    "connection service \"{}\" doesn't match action \"{action}\"",
                    connection.service
                ));
            }
        }
        let grant = PluginConnectionGrant {
            plugin_id: plugin_id.to_owned(),
            connection_id: connection_id.to_owned(),
            actions,
            generation: connection.generation,
            service: connection.service,
        };
        let mut grants = lock(&self.grants);
        grants.retain(|g| {
            !(g.plugin_id == plugin_id && g.connection_id == connection_id)
        });
        grants.push(grant.clone());
        self.save_grants(&grants)?;
        Ok(grant)
    }

    /// Revoke one plugin's grant for one connection.
    pub fn revoke_connection(&self, plugin_id: &str, connection_id: &str) -> Result<(), String> {
        let mut grants = lock(&self.grants);
        grants.retain(|g| !(g.plugin_id == plugin_id && g.connection_id == connection_id));
        self.save_grants(&grants)
    }

    /// A plugin was removed: every grant it had becomes invalid.
    pub fn revoke_plugin(&self, plugin_id: &str) {
        let mut grants = lock(&self.grants);
        let before = grants.len();
        grants.retain(|g| g.plugin_id != plugin_id);
        if grants.len() != before {
            let _ = self.save_grants(&grants);
        }
    }

    fn save_grants(&self, grants: &[PluginConnectionGrant]) -> Result<(), String> {
        let path = self.data_dir.join(GRANTS_FILE);
        let file = GrantsFile {
            version: 1,
            grants: grants.to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|_| "couldn't write plugin grants".to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &bytes).map_err(|_| "couldn't write plugin grants".to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let f = fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .map_err(|_| "couldn't write plugin grants".to_string())?;
        let _ = f.sync_all();
        fs::rename(&tmp, &path).map_err(|_| "couldn't write plugin grants".to_string())?;
        Ok(())
    }

    /// The metadata a plugin may see: only connections the person allowed it,
    /// and only id, service, account label and status.
    pub fn connections_for_plugin(&self, plugin_id: &str) -> Vec<PluginConnectionView> {
        let vault = match self.vault() {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        let grants = lock(&self.grants).clone();
        grants
            .into_iter()
            .filter(|g| g.plugin_id == plugin_id)
            .filter_map(|g| {
                let conn = vault.get_connection(&g.connection_id).ok().flatten()?;
                // Never show a plugin a plugin-owned connection either.
                if conn.kind == ConnectionKind::Plugin
                    || conn.status != ConnectionStatus::Connected
                    || conn.generation != g.generation
                    || conn.service != g.service
                {
                    return None;
                }
                Some(PluginConnectionView {
                    id: conn.id,
                    service: conn.service,
                    account_label: conn.account_label,
                    status: conn.status.as_str().to_owned(),
                })
            })
            .collect()
    }

    /// Internal host-grant lookup. Only this module (and therefore the typed
    /// host adapters) calls it; the returned [`Grant`] is never serialized to a
    /// plugin or agent and carries only upstream authorization material.
    fn plugin_grant(
        &self,
        plugin_id: &str,
        connection_id: &str,
        action: &str,
    ) -> Result<(Connection, Grant), String> {
        let vault = self.vault()?;
        let connection = vault
            .get_connection(connection_id)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?
            .ok_or_else(|| "connection not found".to_string())?;
        if connection.kind == ConnectionKind::Plugin {
            return Err(
                "A plugin-owned connection's grant is never handed to a plugin".into(),
            );
        }
        if connection.status != ConnectionStatus::Connected {
            return Err("connection is disabled".into());
        }
        let grant_record = {
            let grants = lock(&self.grants);
            grants
                .iter()
                .find(|g| g.plugin_id == plugin_id && g.connection_id == connection_id)
                .cloned()
        }
        .ok_or_else(|| "you haven't allowed this connection for the plugin".to_string())?;
        if grant_record.generation != connection.generation {
            return Err("the connection changed since you allowed it".into());
        }
        if !grant_record.actions.iter().any(|a| a == action) {
            return Err(format!(
                "the plugin wasn't allowed \"{action}\" on this connection"
            ));
        }
        if !connection.allowed_consumers.is_empty()
            && !connection.allowed_consumers.iter().any(|c| {
                c == plugin_id
                    || c == &format!("plugin:{plugin_id}")
                    || c == "plugins"
                    || c == "*"
            })
        {
            return Err("this connection isn't shared with plugins".into());
        }
        // Refresh inside the Vault (single-flight) before the grant reads
        // the access token; an app-password connection is a no-op.
        self.ensure_fresh_access_token(connection_id)?;
        let grant = vault
            .grant(connection_id, action, GRANT_TTL_MS)
            .map_err(|err| format!("Vault refused the grant: {err}"))?;
        Ok((connection, grant))
    }

    /// Allow the internal credential broker (never a plugin) to use a
    /// connection. Present so host-side consumers share one grant check.
    pub fn broker_grant(&self, connection_id: &str, action: &str) -> Result<Grant, String> {
        let vault = self.vault()?;
        let connection = vault
            .get_connection(connection_id)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?
            .ok_or_else(|| "connection not found".to_string())?;
        if connection.kind == ConnectionKind::Plugin {
            return Err("plugin-owned connections are not brokerable".into());
        }
        if !connection.allowed_consumers.is_empty()
            && !connection
                .allowed_consumers
                .iter()
                .any(|c| c == INTERNAL_BROKER)
        {
            return Err("this connection isn't allowed for the credential broker".into());
        }
        vault
            .grant(connection_id, action, GRANT_TTL_MS)
            .map_err(|err| format!("Vault refused the grant: {err}"))
    }

    // ── connection entry and single-flight OAuth refresh (§5.2) ────────────

    fn validate_endpoint_list(&self, endpoints: &[String], label: &str) -> Result<Vec<String>, String> {
        if endpoints.is_empty() {
            return Err(format!("{label} names at least one allowed endpoint"));
        }
        let mut out = Vec::new();
        for raw in endpoints {
            let parsed = assert_safe_https_url(raw, label, false)?;
            let normalized = parsed.as_str().trim_end_matches('/').to_owned();
            if normalized.len() > MAX_URL_LENGTH {
                return Err(format!("{label} is too long"));
            }
            if !out.contains(&normalized) {
                out.push(normalized);
            }
        }
        Ok(out)
    }

    /// Save an app-specific-password connection on the person's action in
    /// Settings. The value is sealed in the Local Vault; this method returns
    /// only metadata (a [`PluginConnectionView`] shape) and never the secret.
    pub fn save_password_connection(
        &self,
        service: &str,
        account_label: Option<&str>,
        username: Option<&str>,
        email: Option<&str>,
        secret: &str,
        totp_secret: Option<&str>,
        allowed_endpoints: &[String],
    ) -> Result<PluginConnectionView, String> {
        let service = service.trim();
        if !VAULT_SERVICES.contains(&service) {
            return Err("the connection service must be mail, google or apple".into());
        }
        if secret.is_empty() || secret.len() > 4096 {
            return Err("the connection needs a password".into());
        }
        let endpoints = self.validate_endpoint_list(allowed_endpoints, "connection endpoint")?;
        if let Some(totp) = totp_secret {
            if totp.len() > 512 {
                return Err("the one-time-code secret is too long".into());
            }
        }
        let vault = self.vault()?;
        let mut identifiers = BTreeMap::new();
        if let Some(v) = username.filter(|v| !v.trim().is_empty()) {
            identifiers.insert("username".into(), v.trim().to_owned());
        }
        if let Some(v) = email.filter(|v| !v.trim().is_empty()) {
            identifiers.insert("email".into(), v.trim().to_owned());
        }
        let label = account_label
            .filter(|v| !v.trim().is_empty())
            .or_else(|| username.filter(|v| !v.trim().is_empty()))
            .or_else(|| email.filter(|v| !v.trim().is_empty()))
            .unwrap_or(service);
        let material = match totp_secret.filter(|v| !v.is_empty()) {
            Some(totp) => SecretMaterial::new(json!({ "password": secret, "totp": totp })),
            None => SecretMaterial::from_secret(secret),
        };
        let record_id = format!("conn-{}-{}", service, uuid::Uuid::new_v4().simple());
        let kind = if service == "google" {
            SecretKind::AppPassword
        } else {
            SecretKind::AppPassword
        };
        vault
            .put_secret_with_id(
                &record_id,
                kind,
                service,
                label,
                identifiers,
                &material,
                SecretStatus::Active,
            )
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        let connection = Connection {
            id: format!("conn-{}", uuid::Uuid::new_v4().simple()),
            kind: ConnectionKind::Provider,
            service: service.to_owned(),
            allowed_endpoints: endpoints.clone(),
            auth_ref: Some(record_id),
            scopes: Vec::new(),
            account_label: Some(label.to_owned()),
            allowed_devices: Vec::new(),
            allowed_consumers: Vec::new(),
            status: ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        };
        let saved = vault
            .put_connection(connection)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        Ok(PluginConnectionView {
            id: saved.id,
            service: saved.service,
            account_label: saved.account_label,
            status: saved.status.as_str().to_owned(),
        })
    }

    /// Start the person's PKCE OAuth connect flow for one feature's scope
    /// set. Only Settings/trusted consent calls this; a plugin cannot start
    /// or widen a scope.
    #[allow(clippy::too_many_arguments)]
    pub fn start_oauth(
        &self,
        service: &str,
        account_label: Option<&str>,
        scopes: &[String],
        client_id: &str,
        client_secret: Option<&str>,
        authorization_endpoint: &str,
        token_endpoint: &str,
        redirect_uri: &str,
        allowed_endpoints: &[String],
    ) -> Result<OAuthStart, String> {
        let service = service.trim();
        if !VAULT_SERVICES.contains(&service) {
            return Err("the connection service must be mail, google or apple".into());
        }
        if client_id.trim().is_empty() || client_id.len() > 512 {
            return Err("OAuth needs a client id".into());
        }
        let scopes: Vec<String> = scopes
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if scopes.is_empty() {
            return Err("OAuth needs the scopes for this feature".into());
        }
        if scopes.iter().any(|s| s.len() > 256 || s.bytes().any(|b| b <= 0x20 || b == b'&')) {
            return Err("an OAuth scope isn't usable".into());
        }
        let auth = assert_safe_https_url(authorization_endpoint, "authorization endpoint", false)?;
        let token = assert_safe_https_url(token_endpoint, "token endpoint", false)?;
        let redirect = redirect_uri.trim();
        let loopback = redirect.starts_with("http://127.0.0.1")
            || redirect.starts_with("http://localhost");
        if !(loopback || redirect.starts_with("https://")) || redirect.len() > 2048 {
            return Err("the OAuth redirect must be a loopback or HTTPS URL".into());
        }
        let mut endpoints = self.validate_endpoint_list(allowed_endpoints, "OAuth endpoint")?;
        for extra in [auth.as_str().trim_end_matches('/'), token.as_str().trim_end_matches('/')] {
            if !endpoints.iter().any(|e| e == extra) {
                endpoints.push(extra.to_owned());
            }
        }
        let verifier = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let challenge = {
            use base64::engine::general_purpose::URL_SAFE_NO_PAD;
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        };
        let state = uuid::Uuid::new_v4().to_string();
        let mut text = auth.to_string();
        {
            let pairs = [
                ("response_type", "code".to_owned()),
                ("client_id", client_id.trim().to_owned()),
                ("redirect_uri", redirect.to_owned()),
                ("scope", scopes.join(" ")),
                ("state", state.clone()),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256".to_owned()),
            ];
            let query = pairs
                .iter()
                .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
                .collect::<Vec<_>>()
                .join("&");
            let sep = if text.contains('?') { '&' } else { '?' };
            text.push(sep);
            text.push_str(&query);
        }
        let url = reqwest::Url::parse(&text)
            .map_err(|_| "couldn't build the authorization URL".to_string())?;
        let expires_at = now_ms() + 10 * 60_000;
        let mut pending = lock(&self.pending_oauth);
        pending.retain(|_, p| p.expires_at > now_ms());
        pending.insert(
            state.clone(),
            PendingOAuth {
                service: service.to_owned(),
                account_label: account_label
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned),
                scopes,
                client_id: client_id.trim().to_owned(),
                client_secret: client_secret
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned),
                token_endpoint: token.as_str().trim_end_matches('/').to_owned(),
                redirect_uri: redirect.to_owned(),
                verifier,
                allowed_endpoints: endpoints,
                expires_at,
            },
        );
        Ok(OAuthStart {
            authorization_url: url.to_string(),
            state,
            expires_at,
        })
    }

    /// Complete the person's PKCE flow: exchange the code at the fixed
    /// allowlisted HTTPS token endpoint (no redirects), then store the OAuth
    /// bundle in the Local Vault and return only connection metadata.
    pub fn complete_oauth(&self, state: &str, code: &str) -> Result<PluginConnectionView, String> {
        let pending = lock(&self.pending_oauth)
            .remove(state.trim())
            .ok_or_else(|| "that OAuth connect request is no longer pending".to_string())?;
        if pending.expires_at <= now_ms() {
            return Err("that OAuth connect request has expired".into());
        }
        if code.trim().is_empty() || code.len() > 4096 {
            return Err("the OAuth answer needs a code".into());
        }
        let mut body = serde_json::Map::new();
        body.insert("grant_type".into(), json!("authorization_code"));
        body.insert("code".into(), json!(code.trim()));
        body.insert("redirect_uri".into(), json!(pending.redirect_uri));
        body.insert("client_id".into(), json!(pending.client_id));
        body.insert("code_verifier".into(), json!(pending.verifier));
        if let Some(secret) = &pending.client_secret {
            body.insert("client_secret".into(), json!(secret));
        }
        let exchange = self.token_request(&pending.token_endpoint, Value::Object(body))?;
        let access = exchange
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "the token endpoint didn't return an access token".to_string())?
            .to_owned();
        let refresh = exchange
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        let token_type = exchange
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer")
            .to_owned();
        let expires_in = exchange.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
        let expires_at = now_ms() + expires_in.max(0) * 1000;
        let vault = self.vault()?;
        let mut identifiers = BTreeMap::new();
        let label = pending
            .account_label
            .clone()
            .unwrap_or_else(|| pending.service.clone());
        if let Some(v) = &pending.account_label {
            if v.contains('@') {
                identifiers.insert("email".into(), v.clone());
            }
        }
        let mut secret = serde_json::Map::new();
        secret.insert("accessToken".into(), json!(access));
        if let Some(refresh) = refresh {
            secret.insert("refreshToken".into(), json!(refresh));
        }
        secret.insert("tokenType".into(), json!(token_type));
        secret.insert("clientId".into(), json!(pending.client_id));
        if let Some(client_secret) = pending.client_secret {
            secret.insert("clientSecret".into(), json!(client_secret));
        }
        secret.insert("tokenEndpoint".into(), json!(pending.token_endpoint));
        secret.insert("expiresAt".into(), json!(expires_at));
        secret.insert("scopes".into(), json!(pending.scopes));
        let record_id = format!("oauth-{}-{}", pending.service, uuid::Uuid::new_v4().simple());
        vault
            .put_secret_with_id(
                &record_id,
                SecretKind::OauthBundle,
                &pending.service,
                &label,
                identifiers,
                &SecretMaterial::new(Value::Object(secret)),
                SecretStatus::Active,
            )
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        let connection = Connection {
            id: format!("conn-{}", uuid::Uuid::new_v4().simple()),
            kind: ConnectionKind::Provider,
            service: pending.service.clone(),
            allowed_endpoints: pending.allowed_endpoints,
            auth_ref: Some(record_id),
            scopes: pending.scopes,
            account_label: Some(label),
            allowed_devices: Vec::new(),
            allowed_consumers: Vec::new(),
            status: ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        };
        let saved = vault
            .put_connection(connection)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        Ok(PluginConnectionView {
            id: saved.id,
            service: saved.service,
            account_label: saved.account_label,
            status: saved.status.as_str().to_owned(),
        })
    }

    fn token_request(&self, endpoint: &str, body: Value) -> Result<Value, String> {
        let endpoint_url = assert_safe_https_url(endpoint, "token endpoint", false)?;
        let io = lock(&self.io).clone();
        let response = io.call(HostHttpRequest {
            method: "POST",
            url: endpoint_url.as_str().trim_end_matches('/').to_owned(),
            headers: vec![(
                "content-type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body: Some(body),
        })?;
        if !(200..300).contains(&response.status) {
            return Err("the token endpoint refused the OAuth request".into());
        }
        Ok(response.body)
    }

    /// Refresh an OAuth connection's access token single-flight inside the
    /// Vault. Two concurrent callers share one refresh; the second sees the
    /// fresh token. Token and client secret never appear in the error.
    fn ensure_fresh_access_token(&self, connection_id: &str) -> Result<(), String> {
        let slot = {
            let mut locks = lock(&self.refresh_locks);
            locks
                .entry(connection_id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _single = lock(&slot);
        let vault = self.vault()?;
        let connection = vault
            .get_connection(connection_id)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?
            .ok_or_else(|| "connection not found".to_string())?;
        let auth_ref = connection
            .auth_ref
            .clone()
            .ok_or_else(|| "connection has no secret".to_string())?;
        let material = vault
            .material_for_use(&auth_ref, "oauth.refresh_check", Some(connection_id))
            .map_err(|err| format!("Vault refused the grant: {err}"))?;
        let Some(object) = material.expose_for_grant().as_object() else {
            return Ok(());
        };
        let Some(refresh_token) = object
            .get("refreshToken")
            .or_else(|| object.get("refresh_token"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            return Ok(());
        };
        let expires_at = object.get("expiresAt").and_then(Value::as_i64).unwrap_or(0);
        if expires_at == 0 || expires_at > now_ms() + 60_000 {
            return Ok(());
        }
        let token_endpoint = object
            .get("tokenEndpoint")
            .or_else(|| object.get("token_endpoint"))
            .and_then(Value::as_str)
            .ok_or_else(|| "the connection has no token endpoint".to_string())?
            .trim_end_matches('/')
            .to_owned();
        if !connection.allowed_endpoints.iter().any(|e| {
            e.as_str().trim_end_matches('/') == token_endpoint
        }) {
            return Err("the token endpoint isn't allowed for this connection".into());
        }
        let client_id = object
            .get("clientId")
            .or_else(|| object.get("client_id"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "the connection has no OAuth client id".to_string())?
            .to_owned();
        let client_secret = object
            .get("clientSecret")
            .or_else(|| object.get("client_secret"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut body = serde_json::Map::new();
        body.insert("grant_type".into(), json!("refresh_token"));
        body.insert("refresh_token".into(), json!(refresh_token));
        body.insert("client_id".into(), json!(client_id));
        if let Some(secret) = client_secret {
            body.insert("client_secret".into(), json!(secret));
        }
        let exchanged = match self.token_request(&token_endpoint, Value::Object(body)) {
            Ok(value) => value,
            Err(_) => {
                let mut failed = connection.clone();
                failed.status = ConnectionStatus::NeedsAuth;
                let _ = vault.put_connection(failed);
                return Err("the connection needs to be reconnected in Settings".into());
            }
        };
        let access = match exchanged
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            Some(access) => access.to_owned(),
            None => {
                let mut failed = connection.clone();
                failed.status = ConnectionStatus::NeedsAuth;
                let _ = vault.put_connection(failed);
                return Err("the connection needs to be reconnected in Settings".into());
            }
        };
        let expires_in = exchanged
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600);
        let token_type = exchanged
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer")
            .to_owned();
        let rotated_refresh = exchanged
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        let mut updated = object.clone();
        updated.insert("accessToken".into(), json!(access));
        updated.insert("tokenType".into(), json!(token_type));
        updated.insert("expiresAt".into(), json!(now_ms() + expires_in.max(0) * 1000));
        if let Some(refresh) = rotated_refresh {
            updated.insert("refreshToken".into(), json!(refresh));
        }
        let record = vault
            .record(&auth_ref)
            .map_err(|err| format!("Local Vault unavailable: {err}"))?
            .ok_or_else(|| "connection has no secret".to_string())?;
        vault
            .put_secret_with_id(
                &auth_ref,
                record.kind,
                &record.provider,
                &record.label,
                record.identifiers,
                &SecretMaterial::new(Value::Object(updated)),
                SecretStatus::Active,
            )
            .map_err(|err| format!("Local Vault unavailable: {err}"))?;
        Ok(())
    }

    // ── typed host adapters (Mail / Google / Apple) ────────────────────────

    /// Validate a typed host operation and build its fixed request. Never
    /// accepts a plugin-supplied URL, host, endpoint, header or token.
    fn prepare(&self, plugin_id: &str, action: &str, args: &Value) -> Result<PreparedCall, String> {
        let (service, verb) = action
            .split_once('.')
            .ok_or_else(|| "that isn't a typed host operation".to_string())?;
        if !VAULT_SERVICES.contains(&service) || !VAULT_ACTIONS.contains(&action) {
            return Err("that isn't a typed host operation".into());
        }
        let obj = args
            .as_object()
            .ok_or_else(|| "a host operation needs an object of arguments".to_string())?;
        for forbidden in [
            "url", "endpoint", "baseUrl", "base_url", "host", "hostname", "headers",
            "authorization", "token", "accessToken", "refreshToken", "secret", "password",
            "alwaysAllow", "always_allow", "remember", "persist",
        ] {
            if obj.contains_key(forbidden) {
                return Err(format!(
                    "A plugin doesn't name \"{forbidden}\": the host adapter fixes the endpoint and holds the credential"
                ));
            }
        }
        let connection_id = obj
            .get("connectionId")
            .or_else(|| obj.get("connection_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "A host operation names a connectionId".to_string())?;
        let (connection, grant) = self.plugin_grant(plugin_id, connection_id, action)?;
        if connection.service != service {
            return Err(format!(
                "connection service \"{}\" doesn't match action \"{action}\"",
                connection.service
            ));
        }

        let payload = normalized_payload(verb, args)?;
        let action_hash = action_hash(plugin_id, action, connection_id, &payload);
        let external = is_external_effect(verb);
        let endpoint_base = connection
            .allowed_endpoints
            .iter()
            .find_map(|raw| assert_safe_https_url(raw, "connection endpoint", false).ok())
            .ok_or_else(|| {
                "the connection has no safe allowed endpoint for this operation".to_string()
            })?;
        let base = endpoint_base.as_str().trim_end_matches('/').to_owned();
        let id = payload
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let encode_id = || -> Result<String, String> {
            if id.is_empty()
                || id.len() > 512
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.@:<+".contains(c))
            {
                return Err("the operation needs a valid message id".into());
            }
            Ok(id.to_owned())
        };
        let (method, url, body): (&'static str, String, Option<Value>) = match (service, verb) {
            ("google", "list") => ("GET", format!("{base}/gmail/v1/users/me/messages"), None),
            ("google", "search") => {
                let q = payload
                    .get("query")
                    .and_then(|v| v.as_str())
                    .filter(|q| !q.is_empty())
                    .ok_or_else(|| "search needs a query".to_string())?;
                (
                    "GET",
                    format!(
                        "{base}/gmail/v1/users/me/messages?q={}",
                        urlencode(q)
                    ),
                    None,
                )
            }
            ("google", "read") => (
                "GET",
                format!("{base}/gmail/v1/users/me/messages/{}", encode_id()?),
                None,
            ),
            ("google", "draft") => (
                "POST",
                format!("{base}/gmail/v1/users/me/drafts"),
                Some(payload.clone()),
            ),
            ("google", "send") => (
                "POST",
                format!("{base}/gmail/v1/users/me/messages/send"),
                Some(payload.clone()),
            ),
            ("google", "delete") => (
                "DELETE",
                format!("{base}/gmail/v1/users/me/messages/{}", encode_id()?),
                None,
            ),
            (_, "list") => ("GET", format!("{base}/messages"), None),
            (_, "search") => {
                let q = payload
                    .get("query")
                    .and_then(|v| v.as_str())
                    .filter(|q| !q.is_empty())
                    .ok_or_else(|| "search needs a query".to_string())?;
                (
                    "GET",
                    format!("{base}/messages?q={}", urlencode(q)),
                    None,
                )
            }
            (_, "read") => (
                "GET",
                format!("{base}/messages/{}", encode_id()?),
                None,
            ),
            (_, "draft") => (
                "POST",
                format!("{base}/drafts"),
                Some(payload.clone()),
            ),
            (_, "send") => (
                "POST",
                format!("{base}/send"),
                Some(payload.clone()),
            ),
            (_, "delete") => (
                "DELETE",
                format!("{base}/messages/{}", encode_id()?),
                None,
            ),
            _ => return Err("that isn't a typed host operation".into()),
        };

        // Authorization material stays inside the engine boundary: it is
        // derived from the short-lived Vault grant and attached here only.
        let headers = authorization_headers(&grant);
        Ok(PreparedCall {
            plugin: plugin_id.to_owned(),
            action: action.to_owned(),
            service: service.to_owned(),
            connection_id: connection_id.to_owned(),
            action_hash,
            external,
            method,
            url,
            headers,
            body,
        })
    }

    /// Run a typed host operation. Reads/drafts run under the connection
    /// grant. External effects (send/delete/share) run only with a one-time
    /// person confirmation bound to the content hash; otherwise this creates
    /// a pending confirmation and returns its id for the person's trusted
    /// screen (no effect happens).
    pub fn host_op(&self, plugin_id: &str, action: &str, args: &Value) -> Result<Value, String> {
        let prepared = self.prepare(plugin_id, action, args)?;
        if !prepared.external {
            return self.execute_prepared(prepared);
        }
        let confirmation_id = args
            .get("confirmationId")
            .or_else(|| args.get("confirmation_id"))
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        if let Some(id) = confirmation_id {
            let token = {
                let mut confirmations = lock(&self.confirmations);
                let confirm = confirmations
                    .get_mut(&id)
                    .ok_or_else(|| "The confirmation isn't pending".to_string())?;
                if confirm.plugin != plugin_id
                    || confirm.action != action
                    || confirm.connection_id != prepared.connection_id
                {
                    return Err("The confirmation is for a different action".into());
                }
                if confirm.expires_at <= now_ms() {
                    confirmations.remove(&id);
                    return Err("The confirmation has expired".into());
                }
                if confirm.action_hash != prepared.action_hash {
                    return Err("The confirmation doesn't match this content".into());
                }
                if confirm.used {
                    return Err("The confirmation was already used".into());
                }
                let token = confirm
                    .token
                    .clone()
                    .ok_or_else(|| "The person hasn't confirmed this action yet".to_string())?;
                if token.expires_at <= now_ms() {
                    confirmations.remove(&id);
                    return Err("The confirmation has expired".into());
                }
                token
            };
            return self.execute_prepared_with_token(prepared, Some(&token));
        }
        // No confirmation: record a pending one and return metadata only.
        let id = uuid::Uuid::new_v4().to_string();
        let summary = json!({
            "action": action,
            "service": prepared.service,
            "connectionId": prepared.connection_id,
            "contentHash": prepared.action_hash,
        });
        let confirmation = Confirmation {
            id: id.clone(),
            plugin: plugin_id.to_owned(),
            action: action.to_owned(),
            connection_id: prepared.connection_id.clone(),
            action_hash: prepared.action_hash.clone(),
            summary: summary.clone(),
            expires_at: now_ms() + CONFIRM_TTL_MS,
            token: None,
            used: false,
        };
        lock(&self.confirmations).insert(id.clone(), confirmation);
        Ok(json!({
            "ok": false,
            "confirmationRequired": true,
            "confirmationId": id,
            "actionHash": prepared.action_hash,
            "summary": summary,
        }))
    }

    /// Ask for the person's one-time confirmation screen info (metadata only).
    pub fn confirmation(&self, id: &str) -> Option<Value> {
        let confirmations = lock(&self.confirmations);
        let confirm = confirmations.get(id)?;
        if confirm.used || confirm.expires_at <= now_ms() {
            return None;
        }
        Some(json!({
            "confirmationId": confirm.id,
            "action": confirm.action,
            "connectionId": confirm.connection_id,
            "actionHash": confirm.action_hash,
            "summary": confirm.summary,
            "expiresAt": confirm.expires_at,
            "confirmed": confirm.token.is_some(),
        }))
    }

    /// The person confirms or cancels a pending external action. Only a
    /// person-facing host RPC calls this; it mints the one-time token bound
    /// to the exact content hash. Cancelling discards it.
    pub fn decide_confirmation(
        &self,
        id: &str,
        allow: bool,
    ) -> Result<ExternalActionToken, String> {
        let mut confirmations = lock(&self.confirmations);
        let confirm = confirmations
            .get_mut(id)
            .ok_or_else(|| "The confirmation isn't pending".to_string())?;
        if confirm.expires_at <= now_ms() {
            confirmations.remove(id);
            return Err("The confirmation has expired".into());
        }
        if !allow {
            confirmations.remove(id);
            return Err("The person cancelled the action".into());
        }
        if confirm.token.is_some() {
            return Err("The confirmation was already given".into());
        }
        let nonce = uuid::Uuid::new_v4().to_string();
        let token = ExternalActionToken {
            action_hash: confirm.action_hash.clone(),
            nonce: SecretMaterial::from_secret(nonce),
            expires_at: now_ms() + CONFIRM_TTL_MS,
        };
        confirm.token = Some(token.clone());
        Ok(token)
    }

    /// Execute an already-prepared external call with an internal token
    /// (engine tests/adapters): checks the content hash, expiry and one-time
    /// use. Never callable from a plugin.
    pub fn execute_prepared_with_token(
        &self,
        prepared: PreparedCall,
        token: Option<&ExternalActionToken>,
    ) -> Result<HostResult, String> {
        if prepared.external {
            let token = token
                .ok_or_else(|| "This action needs the person's one-time confirmation".to_string())?;
            if token.expires_at <= now_ms() {
                return Err("The confirmation has expired".into());
            }
            if token.action_hash != prepared.action_hash {
                return Err("The confirmation doesn't match this content".into());
            }
            // Consume the token against the issued confirmation: one use only.
            let mut confirmations = lock(&self.confirmations);
            let issued = confirmations.values_mut().find(|c| {
                !c.used
                    && c.plugin == prepared.plugin
                    && c.connection_id == prepared.connection_id
                    && c.action == prepared.action
                    && c.action_hash == prepared.action_hash
                    && c.token.as_ref().is_some_and(|t| {
                        t.nonce.as_str() == token.nonce.as_str()
                            && t.action_hash == token.action_hash
                    })
            });
            let confirm = issued.ok_or_else(|| {
                "The confirmation wasn't issued for this action or was already used".to_string()
            })?;
            confirm.used = true;
            confirm.token = None;
        }
        self.execute_prepared(prepared)
    }

    fn execute_prepared(&self, prepared: PreparedCall) -> Result<HostResult, String> {
        let io = lock(&self.io).clone();
        let request = HostHttpRequest {
            method: prepared.method,
            url: prepared.url.clone(),
            headers: prepared.headers.clone(),
            body: prepared.body.clone(),
        };
        let response = io.call(request)?;
        if !(200..300).contains(&response.status) {
            return Err(format!(
                "the upstream endpoint refused the operation (HTTP {})",
                response.status
            ));
        }
        Ok(normalize_response(&prepared.service, &prepared.action, response.body))
    }

    /// Convenience for engine callers: prepare and execute a typed operation
    /// for a plugin, optionally with a person's confirmation token.
    pub fn execute(
        &self,
        plugin_id: &str,
        action: &str,
        args: &Value,
        token: Option<&ExternalActionToken>,
    ) -> Result<HostResult, String> {
        let prepared = self.prepare(plugin_id, action, args)?;
        if prepared.external {
            if let Some(token) = token {
                return self.execute_prepared_with_token(prepared, Some(token));
            }
        }
        self.execute_prepared_with_token(prepared, token)
    }
}

fn load_grants(data_dir: &Path) -> Vec<PluginConnectionGrant> {
    let path = data_dir.join(GRANTS_FILE);
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<GrantsFile>(&bytes)
        .map(|f| f.grants)
        .unwrap_or_default()
}

fn is_external_effect(verb: &str) -> bool {
    matches!(verb, "send" | "delete" | "share" | "move" | "archive")
}

/// Fields a typed operation may carry. Anything else (including every URL,
/// header, token or "always allow" flag) never reaches the host adapter.
fn normalized_payload(verb: &str, args: &Value) -> Result<Value, String> {
    let obj = args
        .as_object()
        .ok_or_else(|| "a host operation needs an object of arguments".to_string())?;
    let allowed: &[&str] = match verb {
        "list" => &["connectionId", "connection_id", "folder", "limit", "label"],
        "search" => &["connectionId", "connection_id", "query", "limit"],
        "read" => &["connectionId", "connection_id", "id", "messageId"],
        "draft" | "send" => &[
            "connectionId",
            "connection_id",
            "to",
            "cc",
            "bcc",
            "subject",
            "body",
            "draftId",
            "confirmationId",
            "confirmation_id",
        ],
        "delete" => &[
            "connectionId",
            "connection_id",
            "id",
            "messageId",
            "confirmationId",
            "confirmation_id",
        ],
        _ => &["connectionId", "connection_id"],
    };
    let mut out = serde_json::Map::new();
    for (key, value) in obj {
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "\"{key}\" isn't an argument of this typed host operation"
            ));
        }
        match key.as_str() {
            "connectionId" | "connection_id" | "confirmationId" | "confirmation_id" => {
                // Routing/confirmation metadata, not part of the content hash.
            }
            "id" | "messageId" => {
                let normalized = match value.as_str() {
                    Some(s) if !s.is_empty() && s.len() <= 512 => s,
                    _ => return Err("the operation needs a valid message id".into()),
                };
                out.insert("id".into(), json!(normalized));
            }
            "to" | "cc" | "bcc" => {
                let list: Vec<String> = match value {
                    Value::String(s) => vec![s.clone()],
                    Value::Array(items) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                    _ => Vec::new(),
                };
                if list.is_empty() && key == "to" && matches!(verb, "draft" | "send") {
                    return Err("a message needs a recipient".into());
                }
                if let Some(bad) = list.iter().find(|a| {
                    !a.contains('@') && matches!(verb, "draft" | "send")
                }) {
                    return Err(format!("recipient \"{bad}\" isn't an email address"));
                }
                out.insert(key.clone(), json!(list));
            }
            "subject" | "body" | "query" => {
                let text = value
                    .as_str()
                    .ok_or_else(|| format!("\"{key}\" must be text"))?;
                if text.len() > 512 * 1024 {
                    return Err(format!("\"{key}\" is too large"));
                }
                out.insert(key.clone(), json!(text));
            }
            "folder" | "label" | "draftId" => {
                let text = value
                    .as_str()
                    .ok_or_else(|| format!("\"{key}\" must be text"))?;
                if text.len() > 256 {
                    return Err(format!("\"{key}\" is too long"));
                }
                out.insert(key.clone(), json!(text));
            }
            "limit" => {
                let n = value.as_u64().unwrap_or(20).clamp(1, 100);
                out.insert("limit".into(), json!(n));
            }
            _ => {}
        }
    }
    Ok(Value::Object(out))
}

fn authorization_headers(grant: &Grant) -> Vec<(String, String)> {
    match &grant.material {
        GrantMaterial::OAuth {
            access_token,
            token_type,
        } => {
            let token = access_token.as_str().unwrap_or("").to_owned();
            vec![(
                "authorization".to_owned(),
                format!("{} {}", token_type.trim(), token.trim()).trim().to_owned(),
            )]
        }
        GrantMaterial::Headers(headers) => headers
            .iter()
            .filter_map(|(name, value)| {
                value
                    .as_str()
                    .map(|v| (name.to_ascii_lowercase(), v.to_owned()))
            })
            .collect(),
    }
}

fn action_hash(plugin_id: &str, action: &str, connection_id: &str, payload: &Value) -> String {
    // Canonical JSON: object keys sorted by serde_json's BTreeMap map.
    let canonical = json!({
        "plugin": plugin_id,
        "action": action,
        "connection": connection_id,
        "content": payload,
    });
    sha256_hex(&canonical.to_string())
}

fn urlencode(text: &str) -> String {
    let mut out = String::new();
    for b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Normalized data only: never echo credentials or raw upstream auth data.
fn normalize_response(service: &str, action: &str, body: Value) -> Value {
    let verb = action.split_once('.').map(|(_, v)| v).unwrap_or(action);
    match verb {
        "list" | "search" => {
            let items = body
                .get("messages")
                .or_else(|| body.get("items"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let normalized: Vec<Value> = items
                .into_iter()
                .map(|item| {
                    json!({
                        "id": item.get("id").cloned().unwrap_or(Value::Null),
                        "headers": item.get("headers").cloned().unwrap_or_else(|| json!({})),
                        "snippet": item.get("snippet").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            json!({ "service": service, "messages": normalized })
        }
        "read" => json!({
            "service": service,
            "id": body.get("id").cloned().unwrap_or(Value::Null),
            "headers": body.get("headers").cloned().unwrap_or_else(|| json!({})),
            "body": body.get("body").cloned().unwrap_or(Value::Null),
            "snippet": body.get("snippet").cloned().unwrap_or(Value::Null),
        }),
        "draft" => json!({
            "service": service,
            "draftId": body
                .pointer("/draft/id")
                .or_else(|| body.get("draftId"))
                .or_else(|| body.get("id"))
                .cloned()
                .unwrap_or(Value::Null),
            "status": "draft",
        }),
        "send" => json!({
            "service": service,
            "sent": true,
            "messageId": body
                .get("id")
                .or_else(|| body.get("messageId"))
                .cloned()
                .unwrap_or(Value::Null),
            "status": body.get("status").cloned().unwrap_or_else(|| json!("sent")),
        }),
        "delete" => json!({
            "service": service,
            "deleted": true,
            "id": body.get("id").cloned().unwrap_or(Value::Null),
        }),
        _ => json!({ "service": service }),
    }
}

/// A connection view filtered for plugins: only id, service, account label
/// and status, and never a `plugin` kind connection.
pub fn plugin_view(view: &View) -> Option<PluginConnectionView> {
    if view.kind == "plugin" || view.status != "connected" {
        return None;
    }
    Some(PluginConnectionView {
        id: view.id.clone(),
        service: view.service.clone(),
        account_label: view.account_label.clone(),
        status: view.status.clone(),
    })
}

// Keep BTreeMap imported for future canonical maps without warnings.
#[allow(dead_code)]
fn _canonical_headers(map: &BTreeMap<String, SecretMaterial>) -> usize {
    map.len()
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_vault::{MemoryKeyProvider, KEY_LEN};

    struct FakeIo {
        requests: Mutex<Vec<HostHttpRequest>>,
        response: Mutex<Value>,
    }

    impl FakeIo {
        fn new(response: Value) -> Arc<Self> {
            Arc::new(Self {
                requests: Mutex::new(Vec::new()),
                response: Mutex::new(response),
            })
        }
        fn last(&self) -> HostHttpRequest {
            // (Clone fields for assertions; headers are secret and only checked
            // here, never printed.)
            let held = lock(&self.requests);
            let last = held.last().expect("a request");
            HostHttpRequest {
                method: last.method,
                url: last.url.clone(),
                headers: last.headers.clone(),
                body: last.body.clone(),
            }
        }
        fn count(&self) -> usize {
            lock(&self.requests).len()
        }
        fn at(&self, index: usize) -> HostHttpRequest {
            let held = lock(&self.requests);
            let req = &held[index];
            HostHttpRequest {
                method: req.method,
                url: req.url.clone(),
                headers: req.headers.clone(),
                body: req.body.clone(),
            }
        }
    }

    impl HostIo for FakeIo {
        fn call(&self, request: HostHttpRequest) -> Result<HostHttpResponse, String> {
            lock(&self.requests).push(HostHttpRequest {
                method: request.method,
                url: request.url.clone(),
                headers: request.headers.clone(),
                body: request.body.clone(),
            });
            Ok(HostHttpResponse {
                status: 200,
                body: lock(&self.response).clone(),
            })
        }
    }

    fn host() -> (VaultHost, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let vault = LocalVault::with_provider(
            dir.path(),
            Arc::new(MemoryKeyProvider::new([7u8; KEY_LEN])),
        )
        .unwrap();
        let host = VaultHost::new(dir.path());
        *lock(&host.vault) = Some(Arc::new(vault));
        (host, dir)
    }

    #[test]
    fn a_plugin_connection_is_never_granted_or_listed() {
        let (host, _dir) = host();
        let vault = host.vault().unwrap();
        vault
            .put_secret_with_id(
                "plugin-secret",
                SecretKind::Other("plugin".into()),
                "mail",
                "Plugin mail",
                BTreeMap::new(),
                &SecretMaterial::from_secret("plugin-token-1234"),
                SecretStatus::Active,
            )
            .unwrap();
        vault
            .put_connection(Connection {
                id: "conn-plugin".into(),
                kind: ConnectionKind::Plugin,
                service: "mail".into(),
                allowed_endpoints: vec!["https://mail.example".into()],
                auth_ref: Some("plugin-secret".into()),
                scopes: Vec::new(),
                account_label: Some("Plugin mail".into()),
                allowed_devices: Vec::new(),
                allowed_consumers: Vec::new(),
                status: ConnectionStatus::Connected,
                generation: 0,
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        let err = host
            .allow_connection("focus", "conn-plugin", &["mail.list".into()])
            .unwrap_err();
        assert!(err.contains("plugin-owned connection"), "{err}");
        assert!(host.connections_for_plugin("focus").is_empty());
        assert!(host
            .host_op(
                "focus",
                "mail.list",
                &json!({ "connectionId": "conn-plugin" }),
            )
            .is_err());
    }

    #[test]
    fn a_person_grants_one_connection_to_one_plugin_and_can_revoke_it() {
        let (host, dir) = host();
        let io = FakeIo::new(json!({ "ok": true, "messages": [] }));
        host.set_io(io.clone());
        let saved = host
            .save_password_connection(
                "mail",
                Some("Work"),
                Some("me@example.com"),
                Some("me@example.com"),
                "app-password-value-1234",
                None,
                &["https://mail.example".into()],
            )
            .unwrap();
        let id = saved.id.clone();
        assert!(saved.account_label.as_deref() == Some("Work"));
        assert!(!serde_json::to_string(&saved).unwrap().contains("app-password-value-1234"));

        // Another plugin gets nothing until the person shares it too.
        assert!(host
            .host_op("other", "mail.list", &json!({ "connectionId": id }))
            .is_err());

        let grant = host
            .allow_connection("focus", &id, &["mail.list".into()])
            .unwrap();
        assert_eq!(grant.plugin_id, "focus");
        assert_eq!(grant.connection_id, id);
        assert_eq!(grant.actions, vec!["mail.list".to_string()]);
        let views = host.connections_for_plugin("focus");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, id);
        assert_eq!(views[0].service, "mail");
        assert_eq!(views[0].status, "connected");
        let shown = serde_json::to_string(&views).unwrap();
        assert!(!shown.contains("app-password-value-1234"), "{shown}");
        assert!(!shown.contains("me@example.com"), "{shown}");

        // The grant is per action: a typed operation not allowed is refused.
        assert!(host
            .host_op("focus", "mail.send", &json!({ "connectionId": id, "to": "a@b", "subject": "s", "body": "b" }))
            .unwrap_err()
            .contains("wasn't allowed"));
        // Granted actions work.
        host.host_op("focus", "mail.list", &json!({ "connectionId": id }))
            .unwrap();
        assert_eq!(io.count(), 1);

        // Revoking removes it, and a fresh host loads every grant from disk.
        host.revoke_connection("focus", &id).unwrap();
        assert!(host
            .host_op("focus", "mail.list", &json!({ "connectionId": id }))
            .unwrap_err()
            .contains("haven't allowed"));
        host.allow_connection("focus", &id, &["mail.list".into()])
            .unwrap();
        let reopened = VaultHost::new(dir.path());
        *lock(&reopened.vault) = Some(host.vault().unwrap());
        reopened.set_io(io.clone());
        assert_eq!(reopened.connections_for_plugin("focus").len(), 1);
        reopened.revoke_plugin("focus");
        assert!(reopened.connections_for_plugin("focus").is_empty());
        assert!(reopened
            .host_op("focus", "mail.list", &json!({ "connectionId": id }))
            .unwrap_err()
            .contains("haven't allowed"));
    }

    #[test]
    fn typed_host_ops_reject_plugin_urls_and_external_effects_need_a_matching_confirmation() {
        let (host, _dir) = host();
        let io = FakeIo::new(json!({ "ok": true, "messages": [] }));
        host.set_io(io.clone());
        let saved = host
            .save_password_connection(
                "mail",
                Some("Work"),
                Some("me@example.com"),
                Some("me@example.com"),
                "app-password-value-1234",
                None,
                &["https://mail.example".into()],
            )
            .unwrap();
        let id = saved.id.clone();
        host.allow_connection(
            "focus",
            &id,
            &[
                "mail.list".into(),
                "mail.send".into(),
                "mail.delete".into(),
            ],
        )
        .unwrap();

        // A plugin-supplied URL or token is refused before any grant.
        let err = host
            .host_op(
                "focus",
                "mail.list",
                &json!({ "connectionId": id, "url": "https://evil.example" }),
            )
            .unwrap_err();
        assert!(err.contains("doesn't name"), "{err}");
        let err = host
            .host_op(
                "focus",
                "mail.list",
                &json!({ "connectionId": id, "token": "stolen" }),
            )
            .unwrap_err();
        assert!(err.contains("doesn't name"), "{err}");
        assert_eq!(io.count(), 0);

        // A read uses the fixed endpoint with the Vault-held authorization.
        host.host_op("focus", "mail.list", &json!({ "connectionId": id }))
            .unwrap();
        let request = io.last();
        assert_eq!(request.method, "GET");
        assert_eq!(request.url, "https://mail.example/messages");
        assert!(request
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer app-password-value-1234"));

        // Send does not execute without a one-time confirmation bound to the
        // exact content hash.
        let args = json!({
            "connectionId": id,
            "to": "friend@example.com",
            "subject": "Hi",
            "body": "hello",
        });
        let pending = host.host_op("focus", "mail.send", &args).unwrap();
        assert_eq!(pending["confirmationRequired"], true);
        assert_eq!(io.count(), 1, "no send yet");
        let cid = pending["confirmationId"].as_str().unwrap().to_owned();
        let info = host.confirmation(&cid).unwrap();
        assert_eq!(info["confirmed"], false);
        host.decide_confirmation(&cid, true).unwrap();
        // Different content than what was confirmed: refused.
        let changed = json!({
            "connectionId": id,
            "to": "other@example.com",
            "subject": "Hi",
            "body": "hello",
            "confirmationId": cid,
        });
        assert!(host.host_op("focus", "mail.send", &changed).is_err());
        // Same content: one send, then the confirmation is used up.
        let mut confirmed = args.clone();
        confirmed["confirmationId"] = json!(cid);
        host.host_op("focus", "mail.send", &confirmed).unwrap();
        assert_eq!(io.count(), 2);
        assert!(host.host_op("focus", "mail.send", &confirmed).is_err());
        assert_eq!(io.count(), 2);
    }

    #[test]
    fn ssrf_endpoint_rules_hold_locally() {
        assert!(assert_safe_https_url("https://mail.example/", "endpoint", false).is_ok());
        for bad in [
            "http://mail.example",
            "https://127.0.0.1/",
            "https://localhost/",
            "https://[::1]/",
            "https://user:pass@mail.example/",
            "http://169.254.169.254/latest/meta-data",
            "file:///etc/passwd",
            "https://mail.example:8443/",
        ] {
            assert!(
                assert_safe_https_url(bad, "endpoint", false).is_err(),
                "{bad} must be refused"
            );
        }
    }

    #[test]
    fn oauth_refresh_is_single_flight_and_the_token_never_leaks() {
        let (host, _dir) = host();
        let io = FakeIo::new(json!({
            "access_token": "fresh-access-token-1234",
            "token_type": "Bearer",
            "expires_in": 3600,
        }));
        host.set_io(io.clone());
        let vault = host.vault().unwrap();
        vault
            .put_secret_with_id(
                "oauth-secret",
                SecretKind::OauthBundle,
                "google",
                "Work",
                BTreeMap::new(),
                &SecretMaterial::new(json!({
                    "accessToken": "old-access-token",
                    "refreshToken": "refresh-token-1234",
                    "clientId": "client-id",
                    "tokenEndpoint": "https://oauth.example/token",
                    "expiresAt": 1,
                })),
                SecretStatus::Active,
            )
            .unwrap();
        vault
            .put_connection(Connection {
                id: "conn-google".into(),
                kind: ConnectionKind::Provider,
                service: "google".into(),
                allowed_endpoints: vec!["https://oauth.example/token".into()],
                auth_ref: Some("oauth-secret".into()),
                scopes: vec!["gmail.readonly".into()],
                account_label: Some("Work".into()),
                allowed_devices: Vec::new(),
                allowed_consumers: Vec::new(),
                status: ConnectionStatus::Connected,
                generation: 0,
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        host.allow_connection("focus", "conn-google", &["google.list".into()])
            .unwrap();
        let view = host.connections_for_plugin("focus");
        assert_eq!(view.len(), 1);
        let wire = serde_json::to_string(&view).unwrap();
        assert!(!wire.contains("token"), "{wire}");
        host.host_op("focus", "google.list", &json!({ "connectionId": "conn-google" }))
            .unwrap();
        assert!(io.at(0).url.starts_with("https://oauth.example/token"));
        let refresh = io.at(0);
        let form = refresh.body.as_ref().unwrap();
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "refresh-token-1234");
        assert!(io.at(1).url.contains("/gmail/v1/users/me/messages"));
        assert!(io
            .at(1)
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer fresh-access-token-1234"));
        let grant = host.plugin_grant("focus", "conn-google", "google.list").unwrap().1;
        let grant_debug = format!("{:?}", grant);
        assert!(!grant_debug.contains("fresh-access-token"));
        // The refreshed token was sealed back into the Vault.
        let after = vault.material_for_use("oauth-secret", "test", None).unwrap();
        assert_eq!(
            after.expose_for_grant()["accessToken"].as_str(),
            Some("fresh-access-token-1234")
        );
        // A second grant in the same window reads the fresh token without a
        // second refresh.
        let before = io.count();
        host.plugin_grant("focus", "conn-google", "google.list").unwrap();
        assert_eq!(io.count(), before);
    }
}
