//! Local-only MCP server store (0600 atomic JSON persistence) with secret
//! redaction and single-flight local OAuth token refresh.
//!
//! Storage path isolation:
//! - [`WorkspaceScope::Local`] (signed out): `{profile.store_root}/mcp-servers.json`
//!   so the local profile stays completely isolated from synced accounts.
//! - [`WorkspaceScope::Synced`] / [`WorkspaceScope::Development`]:
//!   `{profile.store_root}/mcp-local-servers.json` (stores `Stdio` servers and
//!   any remote servers explicitly marked `local_only: true`): the account's
//!   own, so signing in as someone else never runs agents with its tokens.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use zeron_proto::vault::{
    Connection, ConnectionKind, ConnectionStatus, SecretKind, SecretMaterial, SecretStatus,
};
use zeron_proto::{
    McpAuthKind, McpServerStatus, McpServerView, McpStorage, McpTransport, WorkspaceScope,
};

use crate::local_vault::LocalVault;
use crate::now_ms;
use crate::profile::EngineProfile;
use crate::runner::write_private_atomic;

const STORE_VERSION: u32 = 1;
/// Refresh a local OAuth access token when it has less than 60s remaining.
const OAUTH_REFRESH_LEAD_MS: i64 = 60_000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolve the local store file path for a profile + device data dir.
pub fn store_path_for(profile: &EngineProfile, data_dir: &Path) -> PathBuf {
    match profile.scope() {
        WorkspaceScope::Local => profile.store_root().join("mcp-servers.json"),
        WorkspaceScope::Synced | WorkspaceScope::Development => {
            let path = profile.store_root().join("mcp-local-servers.json");
            // (Builds before 0.3.19 kept one file for every account: the
            // first to sign in here since has it, and no other.)
            let shared = data_dir.join("mcp-local-servers.json");
            if !path.exists() && shared.exists() {
                let _ = std::fs::create_dir_all(profile.store_root());
                if let Err(error) = std::fs::rename(&shared, &path) {
                    tracing::warn!(%error, "mcp: the device's servers weren't moved to this account");
                }
            }
            path
        }
    }
}

/// Persisted OAuth token bundle for a locally-stored remote MCP server.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalOAuthState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    /// Unix ms timestamp when `access_token` expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
}

impl std::fmt::Debug for LocalOAuthState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalOAuthState")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("token_type", &self.token_type)
            .field("expires_at", &self.expires_at)
            .field("token_endpoint", &self.token_endpoint)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("scopes", &self.scopes)
            .field("resource", &self.resource)
            .finish()
    }
}

/// Full local MCP server record persisted on disk (0600).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalMcpServer {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub auth_kind: McpAuthKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<LocalOAuthState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_secret: Option<String>,
    #[serde(default)]
    pub oauth_scopes: Vec<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub reauth_required: bool,
    /// Non-secret pointer to this server's sealed credentials in Local Vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_secret_ref: Option<String>,
    pub updated_at: i64,
}

impl Default for LocalMcpServer {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            preset: None,
            transport: McpTransport::Http,
            url: None,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            auth_kind: McpAuthKind::OAuth,
            bearer_token: None,
            headers: BTreeMap::new(),
            oauth: None,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_scopes: Vec::new(),
            enabled: true,
            account_label: None,
            last_error: None,
            reauth_required: false,
            vault_secret_ref: None,
            updated_at: 0,
        }
    }
}

impl std::fmt::Debug for LocalMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalMcpServer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("preset", &self.preset)
            .field("transport", &self.transport)
            .field("url", &self.url)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("auth_kind", &self.auth_kind)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .field("header_keys", &self.headers.keys().collect::<Vec<_>>())
            .field("oauth", &self.oauth)
            .field("oauth_client_id", &self.oauth_client_id)
            .field(
                "oauth_client_secret",
                &self.oauth_client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("oauth_scopes", &self.oauth_scopes)
            .field("enabled", &self.enabled)
            .field("account_label", &self.account_label)
            .field("last_error", &self.last_error)
            .field("reauth_required", &self.reauth_required)
            .field("vault_secret_ref", &self.vault_secret_ref)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl LocalMcpServer {
    /// Convert to a redacted [`McpServerView`]. Never exposes `env` values,
    /// `headers` values, bearer tokens, or OAuth credentials.
    pub fn to_view(&self) -> McpServerView {
        let mut env_keys: Vec<String> = self.env.keys().cloned().collect();
        env_keys.sort();

        let mut header_keys: Vec<String> = self.headers.keys().cloned().collect();
        if self.auth_kind == McpAuthKind::Bearer
            && self
                .bearer_token
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
            && !header_keys
                .iter()
                .any(|k| k.eq_ignore_ascii_case("authorization"))
        {
            header_keys.push("Authorization".into());
        }
        header_keys.sort();

        let scopes = match &self.oauth {
            Some(oauth) if !oauth.scopes.is_empty() => oauth.scopes.clone(),
            _ => self.oauth_scopes.clone(),
        };

        let status = if !self.enabled {
            McpServerStatus::Disabled
        } else if self.transport == McpTransport::Stdio {
            McpServerStatus::Connected
        } else {
            match self.auth_kind {
                McpAuthKind::None => McpServerStatus::Connected,
                McpAuthKind::Bearer => {
                    if self
                        .bearer_token
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
                    {
                        McpServerStatus::Connected
                    } else {
                        McpServerStatus::NeedsAuth
                    }
                }
                McpAuthKind::Headers => {
                    if !self.headers.is_empty() {
                        McpServerStatus::Connected
                    } else {
                        McpServerStatus::NeedsAuth
                    }
                }
                McpAuthKind::OAuth => {
                    if self.reauth_required {
                        McpServerStatus::ReauthRequired
                    } else if self
                        .oauth
                        .as_ref()
                        .is_some_and(|o| !o.access_token.is_empty())
                    {
                        McpServerStatus::Connected
                    } else if self.last_error.is_some() {
                        McpServerStatus::Error
                    } else {
                        McpServerStatus::NeedsAuth
                    }
                }
            }
        };

        McpServerView {
            id: self.id.clone(),
            name: self.name.clone(),
            preset: self.preset.clone(),
            transport: self.transport,
            url: self.url.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env_keys,
            auth_kind: self.auth_kind,
            header_keys,
            enabled: self.enabled,
            storage: McpStorage::Local,
            status,
            account_label: self.account_label.clone(),
            agent_name: String::new(),
            last_error: self.last_error.clone(),
            scopes,
            updated_at: self.updated_at,
        }
    }
}

/// Resolved upstream URL and auth headers ready for the loopback gateway.
#[derive(Clone)]
pub struct ResolvedLocalUpstream {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub is_oauth: bool,
}

impl std::fmt::Debug for ResolvedLocalUpstream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedLocalUpstream")
            .field("url", &self.url)
            .field("header_keys", &self.headers.keys().collect::<Vec<_>>())
            .field("is_oauth", &self.is_oauth)
            .finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalStoreFile {
    version: u32,
    #[serde(default)]
    servers: Vec<LocalMcpServer>,
}

fn vault_connection_id(server_id: &str) -> String {
    format!("mcp:{server_id}")
}

fn vault_secret_id(server_id: &str) -> String {
    format!("mcp:{server_id}:credentials")
}

fn has_plaintext_secrets(server: &LocalMcpServer) -> bool {
    server.bearer_token.as_deref().is_some_and(|v| !v.is_empty())
        || server.headers.values().any(|v| !v.is_empty())
        || server.env.values().any(|v| !v.is_empty())
        || server.oauth_client_secret.as_deref().is_some_and(|v| !v.is_empty())
        || server.oauth.as_ref().is_some_and(|oauth| {
            !oauth.access_token.is_empty()
                || oauth.refresh_token.as_deref().is_some_and(|v| !v.is_empty())
                || oauth.client_secret.as_deref().is_some_and(|v| !v.is_empty())
        })
}

fn bundle_value(server: &LocalMcpServer) -> serde_json::Value {
    let oauth = server.oauth.as_ref().map(|oauth| {
        serde_json::json!({
            "accessToken": oauth.access_token,
            "refreshToken": oauth.refresh_token,
            "tokenType": oauth.token_type,
            "expiresAt": oauth.expires_at,
            "tokenEndpoint": oauth.token_endpoint,
            "clientId": oauth.client_id,
            "clientSecret": oauth.client_secret,
            "scopes": oauth.scopes,
            "resource": oauth.resource,
        })
    });
    serde_json::json!({
        "kind": "mcp-credentials",
        "bearerToken": server.bearer_token,
        "headers": server.headers,
        "env": server.env,
        "oauth": oauth,
        "oauthClientSecret": server.oauth_client_secret,
    })
}

fn scrub_secrets(server: &mut LocalMcpServer) {
    server.bearer_token = None;
    for value in server.headers.values_mut() {
        value.clear();
    }
    for value in server.env.values_mut() {
        value.clear();
    }
    server.oauth_client_secret = None;
    if let Some(oauth) = &mut server.oauth {
        oauth.access_token.clear();
        oauth.refresh_token = None;
        oauth.client_secret = None;
    }
}

fn apply_bundle(server: &mut LocalMcpServer, value: &serde_json::Value) {
    let Some(map) = value.as_object() else { return };
    if let Some(token) = map.get("bearerToken").and_then(|v| v.as_str()) {
        if !token.is_empty() {
            server.bearer_token = Some(token.to_owned());
        }
    }
    if let Some(headers) = map.get("headers").and_then(|v| v.as_object()) {
        for (key, value) in headers {
            if let Some(value) = value.as_str() {
                server.headers.insert(key.clone(), value.to_owned());
            }
        }
    }
    if let Some(env) = map.get("env").and_then(|v| v.as_object()) {
        for (key, value) in env {
            if let Some(value) = value.as_str() {
                server.env.insert(key.clone(), value.to_owned());
            }
        }
    }
    if let Some(secret) = map.get("oauthClientSecret").and_then(|v| v.as_str()) {
        if !secret.is_empty() {
            server.oauth_client_secret = Some(secret.to_owned());
        }
    }
    if let Some(oauth_map) = map.get("oauth").and_then(|v| v.as_object()) {
        let base = server.oauth.clone();
        let str_of = |key: &str| oauth_map.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        let scopes: Vec<String> = oauth_map
            .get("scopes")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let access_token = str_of("accessToken").unwrap_or_default();
        let refresh_token = str_of("refreshToken").filter(|v| !v.is_empty()).or_else(|| {
            base.as_ref().and_then(|b| b.refresh_token.clone())
        });
        let client_secret = str_of("clientSecret").filter(|v| !v.is_empty());
        server.oauth = Some(LocalOAuthState {
            access_token,
            refresh_token,
            token_type: str_of("tokenType").or_else(|| base.as_ref().and_then(|b| b.token_type.clone())),
            expires_at: oauth_map
                .get("expiresAt")
                .and_then(|v| v.as_i64())
                .or_else(|| base.as_ref().and_then(|b| b.expires_at)),
            token_endpoint: str_of("tokenEndpoint")
                .or_else(|| base.as_ref().map(|b| b.token_endpoint.clone()))
                .unwrap_or_default(),
            client_id: str_of("clientId")
                .or_else(|| base.as_ref().map(|b| b.client_id.clone()))
                .unwrap_or_default(),
            client_secret,
            scopes: if scopes.is_empty() {
                base.as_ref().map(|b| b.scopes.clone()).unwrap_or_default()
            } else {
                scopes
            },
            resource: str_of("resource").or_else(|| base.as_ref().and_then(|b| b.resource.clone())),
        });
    }
}

/// Apply material from an existing Vault secret referenced by `vault_secret_ref`.
/// Supports the MCP credential bundle shape as well as common provider shapes
/// (a bare key string, `{ "key": ... }`, `{ "accessToken": ... }`, or a
/// `{ "headers": { ... } }` map). Never logs or returns the value.
fn apply_external_material(server: &mut LocalMcpServer, value: &serde_json::Value) {
    match value {
        serde_json::Value::String(token) if !token.is_empty() => {
            if server.auth_kind == McpAuthKind::Headers {
                server
                    .headers
                    .insert("Authorization".into(), format!("Bearer {token}"));
            } else {
                server.bearer_token = Some(token.clone());
            }
        }
        serde_json::Value::Object(map) => {
            let is_bundle = map.contains_key("kind")
                || map.contains_key("bearerToken")
                || map.contains_key("headers")
                || map.contains_key("env")
                || map.contains_key("oauth");
            if is_bundle {
                apply_bundle(server, value);
            } else {
                let token = [
                    "apiKey",
                    "api_key",
                    "key",
                    "token",
                    "accessToken",
                    "access_token",
                    "value",
                ]
                .iter()
                .find_map(|k| map.get(*k).and_then(|v| v.as_str()))
                .filter(|s| !s.is_empty());
                if let Some(token) = token {
                    if server.auth_kind == McpAuthKind::Headers {
                        server
                            .headers
                            .insert("Authorization".into(), format!("Bearer {token}"));
                    } else {
                        server.bearer_token = Some(token.to_owned());
                    }
                }
            }
            if server.auth_kind == McpAuthKind::Bearer
                && server
                    .bearer_token
                    .as_deref()
                    .is_none_or(|t| t.trim().is_empty())
            {
                if let Some((_, value)) = server
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                {
                    if let Some((scheme, token)) = value.split_once(' ')
                        && scheme.eq_ignore_ascii_case("bearer")
                        && !token.trim().is_empty()
                    {
                        server.bearer_token = Some(token.trim().to_owned());
                    }
                }
            }
        }
        _ => {}
    }
}

fn seal_server_secrets(vault: &LocalVault, server: &mut LocalMcpServer) -> Result<(), String> {
    let secret_id = vault_secret_id(&server.id);
    let value = bundle_value(server);
    let mut identifiers = BTreeMap::new();
    identifiers.insert("server".into(), server.id.clone());
    if !server.headers.is_empty() {
        identifiers.insert(
            "headerKeys".into(),
            server.headers.keys().cloned().collect::<Vec<_>>().join(","),
        );
    }
    if let Some(oauth) = &server.oauth {
        if !oauth.client_id.is_empty() {
            identifiers.insert("clientId".into(), oauth.client_id.clone());
        }
    }
    vault
        .put_secret_with_id(
            &secret_id,
            SecretKind::Other("mcp".into()),
            "mcp",
            &server.name,
            identifiers,
            &SecretMaterial::new(value),
            SecretStatus::Active,
        )
        .map_err(|err| err.to_string())?;
    let endpoints = server.url.clone().into_iter().collect::<Vec<_>>();
    let mut allowed_consumers = Vec::new();
    for key in server.headers.keys() {
        allowed_consumers.push(format!("header:{key}"));
    }
    if server.transport == McpTransport::Stdio {
        allowed_consumers.push("stdio".into());
    } else {
        allowed_consumers.push("gateway".into());
    }
    let _ = vault.put_connection(Connection {
        id: vault_connection_id(&server.id),
        kind: ConnectionKind::Mcp,
        service: server.name.clone(),
        allowed_endpoints: endpoints,
        auth_ref: Some(secret_id.clone()),
        scopes: server.oauth_scopes.clone(),
        account_label: server.account_label.clone(),
        allowed_devices: Vec::new(),
        allowed_consumers,
        status: ConnectionStatus::Connected,
        generation: 0,
        created_at: 0,
        updated_at: 0,
    });
    server.vault_secret_ref = Some(secret_id);
    scrub_secrets(server);
    Ok(())
}

/// Check that `raw` names an active Local Vault secret without decrypting
/// or echoing the reference/value in errors. Returns the trimmed reference.
pub(super) fn validate_vault_secret_ref(vault: &LocalVault, raw: &str) -> Result<String, String> {
    let reference = raw.trim();
    if reference.is_empty()
        || reference.len() > 256
        || reference
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(
            "give an existing Vault secret reference (its id, never the secret value)".into(),
        );
    }
    let status = vault
        .status()
        .map_err(|_| "the Local Vault could not be read".to_owned())?;
    if status.kill_switch {
        return Err("Vault is disabled by the kill switch".into());
    }
    let record = vault
        .record(reference)
        .map_err(|_| "the Vault secret reference could not be read".to_owned())?
        .ok_or_else(|| "no Vault secret matches that reference".to_owned())?;
    if record.status != SecretStatus::Active || record.encrypted_material().trim().is_empty() {
        return Err("that Vault secret is not active".into());
    }
    let connections = vault
        .list_connections()
        .map_err(|_| "the Local Vault could not be read".to_owned())?;
    if connections
        .iter()
        .any(|c| c.auth_ref.as_deref() == Some(reference) && c.status != ConnectionStatus::Connected)
    {
        return Err("that Vault secret's connection is not connected".into());
    }
    Ok(reference.to_owned())
}

/// Point an MCP server at an existing Vault secret instead of duplicating it
/// into the server's own derived record. The secret value is never read here;
/// only the host-side resolution boundary decrypts it.
fn attach_server_secret(
    vault: &LocalVault,
    server: &mut LocalMcpServer,
    raw_ref: &str,
) -> Result<(), String> {
    let reference = validate_vault_secret_ref(vault, raw_ref)?;
    let record = vault
        .record(&reference)
        .map_err(|_| "the Vault secret reference could not be read".to_owned())?
        .ok_or_else(|| "no Vault secret matches that reference".to_owned())?;
    let mut allowed_consumers = vec!["gateway".to_owned()];
    if let Some(keys) = record.identifiers.get("headerKeys") {
        for key in keys.split(',').map(str::trim).filter(|k| !k.is_empty()) {
            allowed_consumers.push(format!("header:{key}"));
        }
    }
    let endpoints = server.url.clone().into_iter().collect::<Vec<_>>();
    vault
        .put_connection(Connection {
            id: vault_connection_id(&server.id),
            kind: ConnectionKind::Mcp,
            service: server.name.clone(),
            allowed_endpoints: endpoints,
            auth_ref: Some(reference.clone()),
            scopes: Vec::new(),
            account_label: server.account_label.clone(),
            allowed_devices: Vec::new(),
            allowed_consumers,
            status: ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        })
        .map_err(|_| "could not attach the Vault secret to the MCP server".to_owned())?;
    server.vault_secret_ref = Some(reference);
    scrub_secrets(server);
    Ok(())
}

fn is_derived_secret_ref(server: &LocalMcpServer) -> bool {
    server
        .vault_secret_ref
        .as_deref()
        .is_none_or(|r| r == vault_secret_id(&server.id))
}

fn seal_or_attach_server_secrets(vault: &LocalVault, server: &mut LocalMcpServer) -> Result<(), String> {
    let external = server
        .vault_secret_ref
        .clone()
        .filter(|r| *r != vault_secret_id(&server.id));
    match external {
        Some(reference) => attach_server_secret(vault, server, &reference),
        None => seal_server_secrets(vault, server),
    }
}

fn remove_server_vault(vault: &LocalVault, server_id: &str) {
    let _ = vault.delete_connection(&vault_connection_id(server_id));
    let _ = vault.delete_secret(&vault_secret_id(server_id));
}

/// Thread-safe local MCP server store backed by a 0600 JSON file.
pub struct LocalStore {
    path: PathBuf,
    servers: Mutex<Vec<LocalMcpServer>>,
    /// Local Vault used to seal MCP credentials at rest (stage 1). `None` is
    /// only used by standalone unit tests that exercise the file format.
    vault: Option<Arc<LocalVault>>,
}

impl LocalStore {
    /// Open or initialize the store at `path` without a vault (legacy/test
    /// mode). Production engine paths use [`open_with_vault`](Self::open_with_vault).
    pub fn open(path: PathBuf) -> Self {
        let servers = Self::read_servers_file(&path);
        Self {
            path,
            servers: Mutex::new(servers),
            vault: None,
        }
    }

    fn read_servers_file(path: &Path) -> Vec<LocalMcpServer> {
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<LocalStoreFile>(&bytes) {
                Ok(file) => file.servers,
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "mcp_servers: failed to parse local store; starting empty"
                    );
                    Vec::new()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "mcp_servers: failed to read local store; starting empty"
                );
                Vec::new()
            }
        }
    }

    /// Open the store and migrate every plaintext MCP secret (headers, bearer
    /// token, OAuth tokens/client secret, stdio env values) into Local Vault.
    /// If sealing or the atomic rewrite fails, the original file is left
    /// untouched and an error is returned (caller may fall back to `open`).
    pub fn open_with_vault(path: PathBuf, vault: Arc<LocalVault>) -> Result<Self, String> {
        let original = Self::read_servers_file(&path);
        let mut servers = original.clone();
        let mut changed = false;
        for server in &mut servers {
            if has_plaintext_secrets(server) {
                seal_server_secrets(&vault, server)
                    .map_err(|err| format!("seal MCP credentials into Local Vault: {err}"))?;
                changed = true;
            }
        }
        let store = Self {
            path: path.clone(),
            servers: Mutex::new(servers),
            vault: Some(vault),
        };
        if changed {
            // Write the scrubbed metadata only after every record is sealed;
            // write_private_atomic is temp→rename, so a failure keeps the old
            // plaintext file intact.
            let servers_guard = lock(&store.servers);
            if let Err(err) = store.persist_locked(&servers_guard) {
                // Restore in-memory state by failing open; original file was
                // never replaced.
                return Err(err);
            }
        }
        Ok(store)
    }

    pub fn has_vault(&self) -> bool {
        self.vault.is_some()
    }

    pub fn vault(&self) -> Option<&Arc<LocalVault>> {
        self.vault.as_ref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contains(&self, id: &str) -> bool {
        lock(&self.servers).iter().any(|s| s.id == id)
    }

    pub fn get(&self, id: &str) -> Option<LocalMcpServer> {
        let mut server = lock(&self.servers).iter().find(|s| s.id == id).cloned()?;
        self.hydrate(&mut server);
        Some(server)
    }

    pub fn list_raw(&self) -> Vec<LocalMcpServer> {
        let mut servers = lock(&self.servers).clone();
        for server in &mut servers {
            self.hydrate(server);
        }
        servers
    }

    pub fn list_views(&self) -> Vec<McpServerView> {
        let mut servers = lock(&self.servers).clone();
        for server in &mut servers {
            self.hydrate(server);
        }
        servers.iter().map(LocalMcpServer::to_view).collect()
    }

    /// Pull sealed credentials out of Local Vault into a working copy. A
    /// missing/killed vault leaves the metadata-only copy, so callers fail
    /// closed at the auth check instead of using stale plaintext.
    fn hydrate(&self, server: &mut LocalMcpServer) {
        let (Some(vault), Some(secret_ref)) = (&self.vault, server.vault_secret_ref.clone()) else {
            return;
        };
        let connection_id = vault_connection_id(&server.id);
        match vault.material_for_use(&secret_ref, "mcp_use", Some(&connection_id)) {
            Ok(material) if is_derived_secret_ref(server) => {
                apply_bundle(server, material.expose_for_grant())
            }
            Ok(material) => apply_external_material(server, material.expose_for_grant()),
            Err(err) => {
                tracing::warn!(
                    server = %server.id,
                    error = %err,
                    "mcp_servers: Local Vault credentials unavailable"
                );
            }
        }
    }

    /// Insert or replace a server entry and persist atomically at `0600`.
    /// With a vault, secrets are sealed first; if that or the file write
    /// fails, neither the old file nor the old sealed record is changed.
    pub fn upsert(&self, mut server: LocalMcpServer) -> Result<McpServerView, String> {
        server.updated_at = now_ms();
        if let Some(vault) = &self.vault {
            seal_or_attach_server_secrets(vault, &mut server)?;
        }
        let mut preview = server.clone();
        self.hydrate(&mut preview);
        let view = preview.to_view();
        let mut servers = lock(&self.servers);
        let old_hydrated = self.snapshot_hydrated(&servers);
        if let Some(existing) = servers.iter_mut().find(|s| s.id == server.id) {
            *existing = server.clone();
        } else {
            servers.push(server.clone());
        }
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old_hydrated.clone();
            if let Some(vault) = &self.vault {
                if let Some(old) = old_hydrated.iter().find(|s| s.id == server.id) {
                    let mut old = old.clone();
                    let _ = seal_or_attach_server_secrets(vault, &mut old);
                } else {
                    remove_server_vault(vault, &server.id);
                }
            }
            return Err(err);
        }
        Ok(view)
    }

    fn snapshot_hydrated(&self, servers: &[LocalMcpServer]) -> Vec<LocalMcpServer> {
        let mut copy = servers.to_vec();
        for server in &mut copy {
            self.hydrate(server);
        }
        copy
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Option<McpServerView>, String> {
        let mut servers = lock(&self.servers);
        let old = servers.clone();
        let Some(server) = servers.iter_mut().find(|s| s.id == id) else {
            return Ok(None);
        };
        server.enabled = enabled;
        server.updated_at = now_ms();
        let view = server.to_view();
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old;
            return Err(err);
        }
        Ok(Some(view))
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let mut servers = lock(&self.servers);
        let old = servers.clone();
        let before = servers.len();
        servers.retain(|s| s.id != id);
        if servers.len() == before {
            return Ok(false);
        }
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old;
            return Err(err);
        }
        if let Some(vault) = &self.vault {
            remove_server_vault(vault, id);
        }
        Ok(true)
    }

    pub fn set_oauth_tokens(
        &self,
        id: &str,
        oauth: LocalOAuthState,
        account_label: Option<String>,
    ) -> Result<Option<McpServerView>, String> {
        let mut servers = lock(&self.servers);
        let old_hydrated = self.snapshot_hydrated(&servers);
        let Some(index) = servers.iter().position(|s| s.id == id) else {
            return Ok(None);
        };
        let mut server = old_hydrated
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .unwrap_or_else(|| servers[index].clone());
        server.oauth_client_id = Some(oauth.client_id.clone());
        if let Some(secret) = &oauth.client_secret {
            server.oauth_client_secret = Some(secret.clone());
        }
        if !oauth.scopes.is_empty() {
            server.oauth_scopes = oauth.scopes.clone();
        }
        server.oauth = Some(oauth);
        if let Some(label) = account_label {
            server.account_label = Some(label);
        }
        server.reauth_required = false;
        server.last_error = None;
        server.updated_at = now_ms();
        let view = server.to_view();
        if let Some(vault) = &self.vault {
            seal_or_attach_server_secrets(vault, &mut server)?;
        }
        servers[index] = server.clone();
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old_hydrated.clone();
            if let Some(vault) = &self.vault {
                if let Some(old) = old_hydrated.iter().find(|s| s.id == id) {
                    let mut old = old.clone();
                    let _ = seal_or_attach_server_secrets(vault, &mut old);
                }
            }
            return Err(err);
        }
        Ok(Some(view))
    }

    /// Keep what a refresh of `previous` answered, unless that's no longer
    /// what the server signs in with.
    fn replace_oauth_tokens(&self, id: &str, previous: &str, refreshed: LocalOAuthState) -> Result<bool, String> {
        let mut servers = lock(&self.servers);
        let old_hydrated = self.snapshot_hydrated(&servers);
        let Some(index) = servers.iter().position(|s| s.id == id) else {
            return Ok(false);
        };
        let mut server = old_hydrated[index].clone();
        let current_oauth = match server.oauth.clone() {
            Some(oauth) => oauth,
            None => return Ok(false),
        };
        if current_oauth.access_token != previous {
            return Ok(false);
        }
        if !refreshed.scopes.is_empty() {
            server.oauth_scopes = refreshed.scopes.clone();
        }
        server.oauth = Some(refreshed);
        server.reauth_required = false;
        server.last_error = None;
        server.updated_at = now_ms();
        if let Some(vault) = &self.vault {
            seal_or_attach_server_secrets(vault, &mut server)?;
        }
        servers[index] = server;
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old_hydrated.clone();
            if let Some(vault) = &self.vault {
                if let Some(old) = old_hydrated.get(index) {
                    let mut old = old.clone();
                    let _ = seal_or_attach_server_secrets(vault, &mut old);
                }
            }
            return Err(err);
        }
        Ok(true)
    }

    pub fn disconnect_auth(&self, id: &str) -> Result<Option<McpServerView>, String> {
        let mut servers = lock(&self.servers);
        let old = servers.clone();
        let Some(index) = servers.iter().position(|s| s.id == id) else {
            return Ok(None);
        };
        let server = &mut servers[index];
        server.oauth = None;
        server.bearer_token = None;
        server.headers.clear();
        server.env.clear();
        server.oauth_client_secret = None;
        server.reauth_required = false;
        server.last_error = None;
        server.vault_secret_ref = None;
        server.updated_at = now_ms();
        let view = server.to_view();
        if let Err(err) = self.persist_locked(&servers) {
            *servers = old;
            return Err(err);
        }
        if let Some(vault) = &self.vault {
            remove_server_vault(vault, id);
        }
        Ok(Some(view))
    }

    fn mark_oauth_error(&self, id: &str, reauth_required: bool, error: String) {
        let mut servers = lock(&self.servers);
        if let Some(server) = servers.iter_mut().find(|s| s.id == id) {
            server.reauth_required = reauth_required;
            server.last_error = Some(error);
            server.updated_at = now_ms();
            let _ = self.persist_locked(&servers);
        }
    }

    fn persist_locked(&self, servers: &[LocalMcpServer]) -> Result<(), String> {
        let mut on_disk = servers.to_vec();
        if self.vault.is_some() {
            for server in &mut on_disk {
                if server.vault_secret_ref.is_some() {
                    scrub_secrets(server);
                }
            }
        }
        let payload = LocalStoreFile {
            version: STORE_VERSION,
            servers: on_disk,
        };
        let mut bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| format!("serialize local MCP store: {e}"))?;
        bytes.push(b'\n');
        write_private_atomic(&self.path, &bytes)
            .map_err(|e| format!("persist local MCP store: {e}"))
    }

    fn refresh_lock_for(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        // Single-flight spans every LocalStore handle in this process that
        // points at the same store file (engine, RPC, tests), matching the
        // vault's own record identity.
        static LOCKS: std::sync::OnceLock<
            Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
        > = std::sync::OnceLock::new();
        let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let key = format!("{}::{id}", self.path.display());
        let mut map = lock(map);
        map.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Resolve the upstream URL and auth headers for a local remote server,
    /// performing a single-flight OAuth `refresh_token` grant if expiring or
    /// `force_refresh` is requested.
    pub async fn resolve_upstream(
        &self,
        id: &str,
        force_refresh: bool,
        http: &reqwest::Client,
    ) -> Result<ResolvedLocalUpstream, String> {
        let server = self
            .get(id)
            .ok_or_else(|| format!("MCP server '{id}' not found"))?;
        if !server.enabled {
            return Err(format!("MCP server '{id}' is disabled"));
        }
        if server.transport == McpTransport::Stdio {
            return Err(format!("MCP server '{id}' uses stdio, not HTTP"));
        }
        let url = server
            .url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| format!("MCP server '{id}' has no URL"))?;

        match server.auth_kind {
            McpAuthKind::None => Ok(ResolvedLocalUpstream {
                url,
                headers: BTreeMap::new(),
                is_oauth: false,
            }),
            McpAuthKind::Bearer => {
                let token = server
                    .bearer_token
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| format!("MCP server '{id}' needs authentication"))?;
                let mut headers = server.headers.clone();
                headers.insert("Authorization".into(), format!("Bearer {token}"));
                Ok(ResolvedLocalUpstream {
                    url,
                    headers,
                    is_oauth: false,
                })
            }
            McpAuthKind::Headers => {
                if server.headers.is_empty() {
                    return Err(format!("MCP server '{id}' has no configured headers"));
                }
                Ok(ResolvedLocalUpstream {
                    url,
                    headers: server.headers.clone(),
                    is_oauth: false,
                })
            }
            McpAuthKind::OAuth => {
                let oauth = server
                    .oauth
                    .clone()
                    .ok_or_else(|| format!("MCP server '{id}' needs OAuth authentication"))?;
                let now = now_ms();
                let expiring = oauth
                    .expires_at
                    .is_some_and(|exp| exp - now <= OAUTH_REFRESH_LEAD_MS);

                if !force_refresh && !expiring {
                    let mut headers = server.headers.clone();
                    headers.insert("Authorization".into(), format_oauth_header(&oauth));
                    return Ok(ResolvedLocalUpstream {
                        url,
                        headers,
                        is_oauth: true,
                    });
                }

                // Single-flight local refresh per server id.
                let previous_token = oauth.access_token.clone();
                let gate = self.refresh_lock_for(id);
                let _guard = gate.lock().await;

                // Re-read after acquiring the gate: a concurrent waiter may
                // have already refreshed the token.
                let current = self
                    .get(id)
                    .ok_or_else(|| format!("MCP server '{id}' not found"))?;
                let current_oauth = current
                    .oauth
                    .clone()
                    .ok_or_else(|| format!("MCP server '{id}' needs OAuth authentication"))?;
                let now = now_ms();
                let current_expiring = current_oauth
                    .expires_at
                    .is_some_and(|exp| exp - now <= OAUTH_REFRESH_LEAD_MS);
                if (!force_refresh && !current_expiring)
                    || (force_refresh && current_oauth.access_token != previous_token)
                {
                    let mut headers = current.headers.clone();
                    headers.insert("Authorization".into(), format_oauth_header(&current_oauth));
                    return Ok(ResolvedLocalUpstream {
                        url,
                        headers,
                        is_oauth: true,
                    });
                }

                let Some(refresh_token) = current_oauth.refresh_token.clone() else {
                    if current_oauth.expires_at.is_some_and(|exp| exp <= now) || force_refresh {
                        self.mark_oauth_error(
                            id,
                            true,
                            "access token expired and no refresh token is stored".into(),
                        );
                        return Err(format!("MCP server '{id}' requires re-authentication"));
                    }
                    let mut headers = current.headers.clone();
                    headers.insert("Authorization".into(), format_oauth_header(&current_oauth));
                    return Ok(ResolvedLocalUpstream {
                        url,
                        headers,
                        is_oauth: true,
                    });
                };

                let refreshed = refresh_local_oauth_token(http, &current_oauth, &refresh_token)
                    .await
                    .map_err(|err| {
                        self.mark_oauth_error(id, err.reauth_required, err.message.clone());
                        err.message
                    })?;

                // Signed out, signed in again or moved while it was asked for:
                // what's there now stands.
                if !self.replace_oauth_tokens(id, &current_oauth.access_token, refreshed.clone())? {
                    return Err(format!("MCP server '{id}' changed while its sign-in was renewed"));
                }
                let mut headers = current.headers.clone();
                headers.insert("Authorization".into(), format_oauth_header(&refreshed));
                Ok(ResolvedLocalUpstream {
                    url,
                    headers,
                    is_oauth: true,
                })
            }
        }
    }
}

fn format_oauth_header(oauth: &LocalOAuthState) -> String {
    let token_type = oauth
        .token_type
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Bearer");
    format!("{token_type} {}", oauth.access_token)
}

struct LocalRefreshError {
    reauth_required: bool,
    message: String,
}

#[derive(Deserialize)]
struct OAuthRefreshResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
struct OAuthErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

async fn refresh_local_oauth_token(
    http: &reqwest::Client,
    current: &LocalOAuthState,
    refresh_token: &str,
) -> Result<LocalOAuthState, LocalRefreshError> {
    let mut form: Vec<(&str, String)> = vec![
        ("grant_type", "refresh_token".into()),
        ("refresh_token", refresh_token.to_owned()),
        ("client_id", current.client_id.clone()),
    ];
    if let Some(secret) = current
        .client_secret
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        form.push(("client_secret", secret.to_owned()));
    }
    if let Some(resource) = current.resource.as_deref().filter(|r| !r.is_empty()) {
        form.push(("resource", resource.to_owned()));
    }

    let response = http
        .post(&current.token_endpoint)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| LocalRefreshError {
            reauth_required: false,
            message: format!("OAuth token refresh request failed: {e}"),
        })?;

    let status = response.status();
    let body = response.bytes().await.map_err(|e| LocalRefreshError {
        reauth_required: false,
        message: format!("read OAuth refresh response: {e}"),
    })?;

    if !status.is_success() {
        let parsed = serde_json::from_slice::<OAuthErrorBody>(&body).ok();
        let code = parsed.as_ref().map(|p| p.error.as_str()).unwrap_or("");
        let reauth = matches!(
            code,
            "invalid_grant" | "invalid_client" | "unauthorized_client" | "access_denied"
        ) || status.as_u16() == 400
            || status.as_u16() == 401;
        let detail = parsed
            .map(|p| {
                if !p.error_description.is_empty() {
                    format!("{}: {}", p.error, p.error_description)
                } else if !p.error.is_empty() {
                    p.error
                } else {
                    format!("HTTP {status}")
                }
            })
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(LocalRefreshError {
            reauth_required: reauth,
            message: format!("OAuth refresh failed ({detail})"),
        });
    }

    let parsed: OAuthRefreshResponse =
        serde_json::from_slice(&body).map_err(|e| LocalRefreshError {
            reauth_required: false,
            message: format!("parse OAuth refresh response: {e}"),
        })?;
    if parsed.access_token.is_empty() {
        return Err(LocalRefreshError {
            reauth_required: false,
            message: "OAuth refresh returned an empty access_token".into(),
        });
    }

    let expires_at = parsed
        .expires_in
        .filter(|secs| *secs > 0)
        .map(|secs| now_ms() + secs.saturating_mul(1000));
    let scopes = parsed
        .scope
        .map(|s| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| current.scopes.clone());

    Ok(LocalOAuthState {
        access_token: parsed.access_token,
        refresh_token: parsed
            .refresh_token
            .filter(|t| !t.is_empty())
            .or_else(|| current.refresh_token.clone()),
        token_type: parsed
            .token_type
            .filter(|t| !t.is_empty())
            .or_else(|| current.token_type.clone()),
        expires_at,
        token_endpoint: current.token_endpoint.clone(),
        client_id: current.client_id.clone(),
        client_secret: current.client_secret.clone(),
        scopes,
        resource: current.resource.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_isolation_between_local_and_synced_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let local_profile = EngineProfile::local(dir.path()).unwrap();
        let synced_profile = EngineProfile::synced(dir.path(), "org-1", "user-1");
        let dev_profile = EngineProfile::development(dir.path(), "dev-org", "dev-user");

        assert_eq!(
            store_path_for(&local_profile, dir.path()),
            local_profile.store_root().join("mcp-servers.json")
        );
        assert_eq!(
            store_path_for(&synced_profile, dir.path()),
            synced_profile.store_root().join("mcp-local-servers.json")
        );
        assert_eq!(
            store_path_for(&dev_profile, dir.path()),
            dev_profile.store_root().join("mcp-local-servers.json")
        );
        assert_ne!(
            store_path_for(&local_profile, dir.path()),
            store_path_for(&synced_profile, dir.path())
        );
    }

    /// A refresh answered after its server signed out changes nothing.
    #[test]
    fn a_refresh_never_undoes_a_sign_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path().join("servers.json"));
        let tokens = |access: &str| LocalOAuthState {
            access_token: access.into(),
            refresh_token: Some("refresh".into()),
            token_type: None,
            expires_at: None,
            token_endpoint: "https://auth.example/token".into(),
            client_id: "client".into(),
            client_secret: None,
            scopes: Vec::new(),
            resource: None,
        };
        store
            .upsert(LocalMcpServer {
                id: "s".into(),
                name: "S".into(),
                auth_kind: McpAuthKind::OAuth,
                oauth: Some(tokens("old")),
                ..Default::default()
            })
            .unwrap();
        assert!(store.replace_oauth_tokens("s", "old", tokens("new")).unwrap());
        assert!(!store.replace_oauth_tokens("s", "old", tokens("stale")).unwrap());
        store.disconnect_auth("s").unwrap();
        assert!(!store.replace_oauth_tokens("s", "new", tokens("late")).unwrap());
        assert!(store.get("s").unwrap().oauth.is_none());
    }

    /// One file once served every account: the first to sign in has it, and
    /// nobody after.
    #[test]
    fn a_shared_store_becomes_the_first_accounts_own() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mcp-local-servers.json"), "first").unwrap();
        let first = EngineProfile::synced(dir.path(), "org-1", "user-1");
        let second = EngineProfile::synced(dir.path(), "org-1", "user-2");
        let path = store_path_for(&first, dir.path());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        assert!(!dir.path().join("mcp-local-servers.json").exists());
        assert!(!store_path_for(&second, dir.path()).exists());
        assert_eq!(store_path_for(&first, dir.path()), path);
    }

    #[test]
    fn crud_atomic_0600_and_secret_redaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp-servers.json");
        let store = LocalStore::open(path.clone());

        let server = LocalMcpServer {
            id: "my-tool".into(),
            name: "My Tool".into(),
            transport: McpTransport::Stdio,
            command: Some("/usr/bin/tool".into()),
            args: vec!["--flag".into()],
            env: [("API_SECRET".into(), "super-secret-env-val".into())].into(),
            auth_kind: McpAuthKind::Headers,
            headers: [("X-Api-Key".into(), "super-secret-header-val".into())].into(),
            bearer_token: Some("super-secret-bearer".into()),
            enabled: true,
            ..Default::default()
        };

        let view = store.upsert(server).unwrap();
        assert_eq!(view.id, "my-tool");
        assert_eq!(view.env_keys, vec!["API_SECRET"]);
        assert_eq!(view.header_keys, vec!["X-Api-Key"]);
        assert_eq!(view.storage, McpStorage::Local);
        assert_eq!(view.status, McpServerStatus::Connected);

        // View JSON must never leak secret values.
        let view_json = serde_json::to_string(&view).unwrap();
        assert!(!view_json.contains("super-secret-env-val"));
        assert!(!view_json.contains("super-secret-header-val"));
        assert!(!view_json.contains("super-secret-bearer"));

        // Permissions on Unix must be 0600.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Disable & reload from disk.
        let disabled = store.set_enabled("my-tool", false).unwrap().unwrap();
        assert_eq!(disabled.status, McpServerStatus::Disabled);

        let reloaded = LocalStore::open(path);
        assert_eq!(reloaded.list_views().len(), 1);
        assert!(!reloaded.list_views()[0].enabled);

        assert!(reloaded.delete("my-tool").unwrap());
        assert!(reloaded.list_views().is_empty());
    }
    #[test]
    fn vault_migration_leaves_no_plaintext_secrets_and_rehydrates() {
        use std::sync::Arc;
        use crate::local_vault::{KEY_LEN, LocalVault, MemoryKeyProvider};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp-servers.json");
        let legacy = LocalStoreFile {
            version: STORE_VERSION,
            servers: vec![LocalMcpServer {
                id: "remote".into(),
                name: "Remote".into(),
                url: Some("https://mcp.example/sse".into()),
                auth_kind: McpAuthKind::Headers,
                headers: BTreeMap::from([
                    ("Authorization".into(), "Bearer legacy-bearer-secret".into()),
                    ("X-Api-Key".into(), "legacy-header-secret".into()),
                ]),
                bearer_token: Some("legacy-bearer-token".into()),
                oauth: Some(LocalOAuthState {
                    access_token: "legacy-access-token".into(),
                    refresh_token: Some("legacy-refresh-token".into()),
                    client_id: "legacy-client".into(),
                    client_secret: Some("legacy-client-secret".into()),
                    token_endpoint: "https://auth.example/token".into(),
                    token_type: None,
                    expires_at: None,
                    scopes: Vec::new(),
                    resource: None,
                }),
                oauth_client_secret: Some("legacy-oauth-client-secret".into()),
                env: BTreeMap::from([("STDIO_TOKEN".into(), "legacy-env-secret".into())]),
                enabled: true,
                ..Default::default()
            }],
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
        let vault = Arc::new(
            LocalVault::with_provider(
                dir.path(),
                Arc::new(MemoryKeyProvider::new([7u8; KEY_LEN])),
            )
            .unwrap(),
        );
        let store = LocalStore::open_with_vault(path.clone(), vault.clone()).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        for secret in [
            "legacy-bearer-secret",
            "legacy-header-secret",
            "legacy-bearer-token",
            "legacy-access-token",
            "legacy-refresh-token",
            "legacy-client-secret",
            "legacy-oauth-client-secret",
            "legacy-env-secret",
        ] {
            assert!(!raw.contains(secret), "{secret} remained in {raw}");
        }
        let vault_raw = std::fs::read_to_string(vault.store_path()).unwrap();
        assert!(!vault_raw.contains("legacy-bearer-secret"));
        assert!(vault_raw.contains("v2."));
        // Hydration serves the values from the vault, not the metadata file.
        let server = store.get("remote").unwrap();
        assert_eq!(server.headers.get("X-Api-Key").unwrap(), "legacy-header-secret");
        assert_eq!(server.oauth.unwrap().refresh_token.as_deref(), Some("legacy-refresh-token"));
        assert_eq!(server.env.get("STDIO_TOKEN").unwrap(), "legacy-env-secret");
        // A fresh handle over the same vault sees the same secrets.
        let reopened =
            LocalStore::open_with_vault(path, vault).unwrap();
        assert_eq!(
            reopened.get("remote").unwrap().headers.get("X-Api-Key").unwrap(),
            "legacy-header-secret"
        );
    }

    #[test]
    fn vault_migration_failure_leaves_original_file_intact() {
        use std::sync::Arc;
        use crate::local_vault::{KEY_LEN, LocalVault, MemoryKeyProvider};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp-servers.json");
        let original = serde_json::to_vec_pretty(&LocalStoreFile {
            version: STORE_VERSION,
            servers: vec![LocalMcpServer {
                id: "s".into(),
                name: "S".into(),
                bearer_token: Some("keep-me-secret".into()),
                auth_kind: McpAuthKind::Bearer,
                enabled: true,
                ..Default::default()
            }],
        })
        .unwrap();
        std::fs::write(&path, &original).unwrap();
        let vault = LocalVault::with_provider(
            dir.path(),
            Arc::new(MemoryKeyProvider::new([9u8; KEY_LEN])),
        )
        .unwrap();
        // Corrupt the vault store so sealing the first server fails.
        std::fs::write(vault.store_path(), b"{not json").unwrap();
        let err = match LocalStore::open_with_vault(path.clone(), Arc::new(vault)) {
            Ok(_) => panic!("corrupt vault must fail"),
            Err(err) => err,
        };
        assert!(!err.contains("keep-me-secret"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

}
