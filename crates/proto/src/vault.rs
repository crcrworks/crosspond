//! Shared Vault contract (docs/design/vault.md).
//!
//! Local Vault and Cloud Vault expose the same logical records — a
//! [`SecretRecord`] (sealed material plus non-secret metadata), a
//! [`Connection`] (what a service may reach and which secret it uses), a
//! short-lived [`Grant`] (only the upstream token/headers needed for one
//! action), and a metadata-only [`View`] for Settings/UI. Secret values are
//! wrapped in [`SecretMaterial`], whose `Debug` is always `<redacted>` and
//! which deliberately does not implement `Serialize`. Grant values are
//! likewise redacted by `Debug` and serialization.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The kind of a secret record. The wire spelling is `snake_case`; an unknown
/// future kind is preserved verbatim in [`SecretKind::Other`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SecretKind {
    ApiKey,
    OauthBundle,
    Password,
    Totp,
    AppPassword,
    Headers,
    Other(String),
}

impl SecretKind {
    pub const ALL_KNOWN: [SecretKind; 6] = [
        SecretKind::ApiKey,
        SecretKind::OauthBundle,
        SecretKind::Password,
        SecretKind::Totp,
        SecretKind::AppPassword,
        SecretKind::Headers,
    ];

    pub fn as_str(&self) -> &str {
        match self {
            SecretKind::ApiKey => "api_key",
            SecretKind::OauthBundle => "oauth_bundle",
            SecretKind::Password => "password",
            SecretKind::Totp => "totp",
            SecretKind::AppPassword => "app_password",
            SecretKind::Headers => "headers",
            SecretKind::Other(value) => value,
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "api_key" => SecretKind::ApiKey,
            "oauth_bundle" => SecretKind::OauthBundle,
            "password" => SecretKind::Password,
            "totp" => SecretKind::Totp,
            "app_password" => SecretKind::AppPassword,
            "headers" => SecretKind::Headers,
            other => SecretKind::Other(other.to_owned()),
        }
    }
}

impl Default for SecretKind {
    fn default() -> Self {
        SecretKind::ApiKey
    }
}

impl fmt::Display for SecretKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for SecretKind {
    fn from(value: &str) -> Self {
        Self::from_str_lossy(value)
    }
}

impl From<String> for SecretKind {
    fn from(value: String) -> Self {
        Self::from_str_lossy(&value)
    }
}

impl std::str::FromStr for SecretKind {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::from_str_lossy(s))
    }
}

impl Serialize for SecretKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SecretKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_str_lossy(&value))
    }
}

/// A secret record's lifecycle/status. `Active` is the normal usable state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretStatus {
    #[default]
    Active,
    Disabled,
    NeedsReconnect,
    Revoked,
}

impl SecretStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SecretStatus::Active => "active",
            SecretStatus::Disabled => "disabled",
            SecretStatus::NeedsReconnect => "needs_reconnect",
            SecretStatus::Revoked => "revoked",
        }
    }
}

/// Secret values decrypted from a record. `Debug` prints only `<redacted>`,
/// never the value or its shape, and this type intentionally does not
/// implement `Serialize`. Callers that genuinely need the bytes for an
/// approved grant must go through an explicit `expose_for_grant` call.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretMaterial(serde_json::Value);

impl SecretMaterial {
    pub fn new(value: impl Into<serde_json::Value>) -> Self {
        Self(value.into())
    }

    pub fn from_secret(value: impl Into<String>) -> Self {
        Self(serde_json::Value::String(value.into()))
    }

    /// Explicit escape hatch for the grant/encryption boundary. Never put the
    /// returned value into logs, errors, wire metadata, docs, or chat text.
    pub fn expose_for_grant(&self) -> &serde_json::Value {
        &self.0
    }

    /// Explicit escape hatch for sealing a value into the vault's encrypted
    /// envelope.
    pub fn expose_for_storage(&self) -> &serde_json::Value {
        &self.0
    }

    pub fn into_inner_for_grant(self) -> serde_json::Value {
        self.0
    }

    pub fn as_str(&self) -> Option<&str> {
        self.0.as_str()
    }

    pub fn is_empty(&self) -> bool {
        match &self.0 {
            serde_json::Value::Null => true,
            serde_json::Value::String(s) => s.is_empty(),
            serde_json::Value::Array(items) => items.is_empty(),
            serde_json::Value::Object(map) => map.is_empty(),
            _ => false,
        }
    }
}

impl Default for SecretMaterial {
    fn default() -> Self {
        Self(serde_json::Value::Null)
    }
}

impl From<&str> for SecretMaterial {
    fn from(value: &str) -> Self {
        Self::from_secret(value)
    }
}

impl From<String> for SecretMaterial {
    fn from(value: String) -> Self {
        Self::from_secret(value)
    }
}

impl From<serde_json::Value> for SecretMaterial {
    fn from(value: serde_json::Value) -> Self {
        Self(value)
    }
}

impl From<BTreeMap<String, String>> for SecretMaterial {
    fn from(value: BTreeMap<String, String>) -> Self {
        let map = value
            .into_iter()
            .map(|(k, v)| (k, serde_json::Value::String(v)))
            .collect();
        Self(serde_json::Value::Object(map))
    }
}

impl fmt::Debug for SecretMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Display for SecretMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// The `oauth_bundle` secret shape (access/refresh/client credentials plus
/// non-secret endpoint and scope metadata). Its `Debug` redacts every secret
/// field, and it does not implement `Serialize`.
#[derive(Clone, PartialEq)]
pub struct OAuthBundle {
    pub access_token: SecretMaterial,
    pub refresh_token: Option<SecretMaterial>,
    pub client_id: String,
    pub client_secret: Option<SecretMaterial>,
    pub token_endpoint: String,
    pub expires_at: Option<i64>,
    pub scopes: Vec<String>,
    pub resource: Option<String>,
}

impl fmt::Debug for OAuthBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthBundle")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("token_endpoint", &self.token_endpoint)
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .field("resource", &self.resource)
            .finish()
    }
}

impl From<OAuthBundle> for SecretMaterial {
    fn from(bundle: OAuthBundle) -> Self {
        let mut map = serde_json::Map::new();
        map.insert("kind".into(), "oauth".into());
        map.insert(
            "accessToken".into(),
            bundle.access_token.expose_for_storage().clone(),
        );
        if let Some(token) = bundle.refresh_token {
            map.insert("refreshToken".into(), token.expose_for_storage().clone());
        }
        map.insert("clientId".into(), bundle.client_id.into());
        if let Some(secret) = bundle.client_secret {
            map.insert("clientSecret".into(), secret.expose_for_storage().clone());
        }
        map.insert("tokenEndpoint".into(), bundle.token_endpoint.into());
        if let Some(expires_at) = bundle.expires_at {
            map.insert("expiresAt".into(), expires_at.into());
        }
        map.insert(
            "scopes".into(),
            serde_json::Value::Array(
                bundle
                    .scopes
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
        if let Some(resource) = bundle.resource {
            map.insert("resource".into(), resource.into());
        }
        Self(serde_json::Value::Object(map))
    }
}

/// One sealed secret record. `material` holds the vault envelope
/// (`v2.{kid}.{iv}.{ct}`), never plaintext; `Debug` redacts it anyway so no
/// caller can accidentally log secret material through this contract.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRecord {
    pub id: String,
    #[serde(default)]
    pub kind: SecretKind,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub label: String,
    /// Non-secret identifiers (account email, login, key suffix, …). Never
    /// secret values.
    #[serde(default)]
    pub identifiers: BTreeMap<String, String>,
    /// The sealed material envelope (`v2.{kid}.{iv}.{ct}`).
    #[serde(default)]
    pub material: String,
    /// Monotonic per-record generation. Deleting and recreating an id must not
    /// reuse a generation, because the AAD binds it.
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub status: SecretStatus,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl fmt::Debug for SecretRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("provider", &self.provider)
            .field("label", &self.label)
            .field("identifiers", &self.identifiers)
            .field("material", &"<redacted>")
            .field("generation", &self.generation)
            .field("status", &self.status)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl SecretRecord {
    pub fn encrypted_material(&self) -> &str {
        &self.material
    }

    pub fn set_encrypted_material(&mut self, envelope: impl Into<String>) {
        self.material = envelope.into();
    }
}

/// What a [`Connection`] connects to: a provider credential slot, a remote
/// MCP server, or a plugin/integration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    #[default]
    Provider,
    Mcp,
    Integration,
    /// A plugin-owned connection (config classification only): its grant is
    /// never returned to a plugin VM or script (docs/design/vault.md §5.1).
    Plugin,
    #[serde(other)]
    Unknown,
}

impl ConnectionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConnectionKind::Provider => "provider",
            ConnectionKind::Mcp => "mcp",
            ConnectionKind::Integration => "integration",
            ConnectionKind::Plugin => "plugin",
            ConnectionKind::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    #[default]
    Connected,
    Disabled,
    NeedsAuth,
    NeedsReconnect,
    Error,
}

impl ConnectionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConnectionStatus::Connected => "connected",
            ConnectionStatus::Disabled => "disabled",
            ConnectionStatus::NeedsAuth => "needs_auth",
            ConnectionStatus::NeedsReconnect => "needs_reconnect",
            ConnectionStatus::Error => "error",
        }
    }
}

/// A connection is metadata plus a reference to its secret; it never carries
/// the secret values themselves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    #[serde(default)]
    pub kind: ConnectionKind,
    #[serde(default)]
    pub service: String,
    /// Exact origins/endpoints this connection may be used against.
    #[serde(default)]
    pub allowed_endpoints: Vec<String>,
    /// Id of the [`SecretRecord`] this connection authenticates with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_ref: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default)]
    pub allowed_devices: Vec<String>,
    #[serde(default)]
    pub allowed_consumers: Vec<String>,
    #[serde(default)]
    pub status: ConnectionStatus,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

/// A grant's material: only upstream authorization headers or an upstream
/// access token. Refresh tokens and client secrets are structurally absent.
#[derive(Clone, PartialEq)]
pub enum GrantMaterial {
    Headers(BTreeMap<String, SecretMaterial>),
    OAuth {
        access_token: SecretMaterial,
        token_type: String,
    },
}

impl GrantMaterial {
    pub fn headers(&self) -> Option<&BTreeMap<String, SecretMaterial>> {
        match self {
            GrantMaterial::Headers(headers) => Some(headers),
            GrantMaterial::OAuth { .. } => None,
        }
    }

    pub fn header_names(&self) -> Vec<&str> {
        match self {
            GrantMaterial::Headers(headers) => headers.keys().map(String::as_str).collect(),
            GrantMaterial::OAuth { .. } => vec!["Authorization"],
        }
    }
}

impl fmt::Debug for GrantMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GrantMaterial::Headers(headers) => f
                .debug_struct("Headers")
                .field("names", &headers.keys().collect::<Vec<_>>())
                .field("values", &"<redacted>")
                .finish(),
            GrantMaterial::OAuth {
                access_token,
                token_type,
            } => f
                .debug_struct("OAuth")
                .field("access_token", access_token)
                .field("token_type", token_type)
                .finish(),
        }
    }
}

impl Serialize for GrantMaterial {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            GrantMaterial::Headers(headers) => {
                let mut map = serializer.serialize_map(Some(headers.len()))?;
                for name in headers.keys() {
                    map.serialize_entry(name, "<redacted>")?;
                }
                map.end()
            }
            GrantMaterial::OAuth { token_type, .. } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("accessToken", "<redacted>")?;
                map.serialize_entry("tokenType", token_type)?;
                map.end()
            }
        }
    }
}

/// A short-lived grant issued to a specific consumer for one connection/action.
/// Grant values are redacted in both `Debug` and `Serialize`; actual use goes
/// through the host-proxy boundary, not logs or metadata dumps.
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub connection_id: String,
    #[serde(default)]
    pub service: String,
    pub action: String,
    pub expires_at: i64,
    #[serde(default)]
    pub generation: u64,
    pub material: GrantMaterial,
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("connection_id", &self.connection_id)
            .field("service", &self.service)
            .field("action", &self.action)
            .field("expires_at", &self.expires_at)
            .field("generation", &self.generation)
            .field("material", &self.material)
            .finish()
    }
}

impl Grant {
    pub fn headers(
        connection_id: impl Into<String>,
        service: impl Into<String>,
        action: impl Into<String>,
        expires_at: i64,
        headers: BTreeMap<String, String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            service: service.into(),
            action: action.into(),
            expires_at,
            generation: 0,
            material: GrantMaterial::Headers(
                headers
                    .into_iter()
                    .map(|(k, v)| (k, SecretMaterial::from_secret(v)))
                    .collect(),
            ),
        }
    }

    pub fn oauth(
        connection_id: impl Into<String>,
        service: impl Into<String>,
        action: impl Into<String>,
        expires_at: i64,
        access_token: impl Into<String>,
        token_type: impl Into<String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            service: service.into(),
            action: action.into(),
            expires_at,
            generation: 0,
            material: GrantMaterial::OAuth {
                access_token: SecretMaterial::from_secret(access_token),
                token_type: token_type.into(),
            },
        }
    }

    pub fn header_names(&self) -> Vec<&str> {
        self.material.header_names()
    }
}

/// A one-time browser autofill grant. It is separate from a host-proxy grant
/// and is bound to one origin/tab/field request.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserAutofillGrant {
    pub origin: String,
    pub tab_id: String,
    pub field: String,
    pub request_id: String,
    pub nonce: SecretMaterial,
    pub expires_at: i64,
}

impl fmt::Debug for BrowserAutofillGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserAutofillGrant")
            .field("origin", &self.origin)
            .field("tab_id", &self.tab_id)
            .field("field", &self.field)
            .field("request_id", &self.request_id)
            .field("nonce", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// BrowserAutofillGrant contains SecretMaterial, which intentionally has no
// Deserialize/Serialize. Provide explicit serialization that never emits the
// nonce, matching the rest of the grant contract.
impl Serialize for BrowserAutofillGrant {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("BrowserAutofillGrant", 5)?;
        state.serialize_field("origin", &self.origin)?;
        state.serialize_field("tabId", &self.tab_id)?;
        state.serialize_field("field", &self.field)?;
        state.serialize_field("requestId", &self.request_id)?;
        state.serialize_field("expiresAt", &self.expires_at)?;
        state.end()
    }
}

/// A one-time external-action confirmation token, bound to the action's hash.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalActionToken {
    pub action_hash: String,
    pub nonce: SecretMaterial,
    pub expires_at: i64,
}

impl fmt::Debug for ExternalActionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalActionToken")
            .field("action_hash", &self.action_hash)
            .field("nonce", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Serialize for ExternalActionToken {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("ExternalActionToken", 2)?;
        state.serialize_field("actionHash", &self.action_hash)?;
        state.serialize_field("expiresAt", &self.expires_at)?;
        state.end()
    }
}

/// Metadata-only view for Settings/UI. It never carries secret values; header
/// names are the only header information exposed, and `Debug` lists those
/// names (never values).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default)]
    pub identifiers: BTreeMap<String, String>,
    #[serde(default)]
    pub header_keys: Vec<String>,
    #[serde(default)]
    pub allowed_endpoints: Vec<String>,
    #[serde(default)]
    pub allowed_devices: Vec<String>,
    #[serde(default)]
    pub allowed_consumers: Vec<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("View")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("service", &self.service)
            .field("provider", &self.provider)
            .field("label", &self.label)
            .field("account_label", &self.account_label)
            .field("identifiers", &self.identifiers)
            .field("header_keys", &self.header_keys)
            .field("allowed_endpoints", &self.allowed_endpoints)
            .field("allowed_devices", &self.allowed_devices)
            .field("allowed_consumers", &self.allowed_consumers)
            .field("status", &self.status)
            .field("expires_at", &self.expires_at)
            .field("generation", &self.generation)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Convenience aliases used by different surfaces.
pub type ConnectionView = View;
pub type SecretView = View;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_material_debug_and_display_never_leak() {
        let secret = SecretMaterial::from_secret("sk-super-secret-value");
        assert_eq!(format!("{secret:?}"), "<redacted>");
        assert_eq!(format!("{secret}"), "<redacted>");
        assert!(!format!("{secret:?}").contains("sk-super-secret"));
    }

    #[test]
    fn secret_record_debug_redacts_material() {
        let record = SecretRecord {
            id: "s1".into(),
            kind: SecretKind::ApiKey,
            provider: "anthropic".into(),
            label: "Work key".into(),
            identifiers: BTreeMap::from([("suffix".into(), "1234".into())]),
            material: "plaintext-should-never-appear".into(),
            generation: 3,
            status: SecretStatus::Active,
            created_at: 1,
            updated_at: 2,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("plaintext-should-never-appear"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("1234"), "{debug}");
    }

    #[test]
    fn oauth_bundle_debug_redacts_every_secret_field() {
        let bundle = OAuthBundle {
            access_token: SecretMaterial::from_secret("access-secret"),
            refresh_token: Some(SecretMaterial::from_secret("refresh-secret")),
            client_id: "client-id".into(),
            client_secret: Some(SecretMaterial::from_secret("client-secret")),
            token_endpoint: "https://example.test/token".into(),
            expires_at: Some(42),
            scopes: vec!["read".into()],
            resource: None,
        };
        let debug = format!("{bundle:?}");
        for secret in ["access-secret", "refresh-secret", "client-secret"] {
            assert!(!debug.contains(secret), "{secret} leaked: {debug}");
        }
        assert!(debug.contains("client-id"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn grant_debug_and_serialization_redact_secret_values() {
        let grant = Grant::headers(
            "c1",
            "github",
            "list_issues",
            99,
            BTreeMap::from([("Authorization".into(), "Bearer top-secret-token".into())]),
        );
        let debug = format!("{grant:?}");
        assert!(!debug.contains("top-secret-token"), "{debug}");
        assert!(debug.contains("Authorization"), "{debug}");
        let json = serde_json::to_string(&grant).unwrap();
        assert!(!json.contains("top-secret-token"), "{json}");
        assert!(json.contains("<redacted>"), "{json}");

        let oauth = Grant::oauth("c2", "github", "read", 99, "oauth-secret", "Bearer");
        let debug = format!("{oauth:?}");
        assert!(!debug.contains("oauth-secret"), "{debug}");
        let json = serde_json::to_string(&oauth).unwrap();
        assert!(!json.contains("oauth-secret"), "{json}");
    }

    #[test]
    fn view_is_metadata_only_and_round_trips() {
        let view = View {
            id: "c1".into(),
            kind: "mcp".into(),
            service: "linear".into(),
            header_keys: vec!["Authorization".into(), "X-Api-Key".into()],
            status: "connected".into(),
            generation: 2,
            ..View::default()
        };
        let debug = format!("{view:?}");
        assert!(debug.contains("Authorization"));
        let json = serde_json::to_string(&view).unwrap();
        let back: View = serde_json::from_str(&json).unwrap();
        assert_eq!(view, back);
    }

    #[test]
    fn secret_kind_preserves_unknown_future_kinds() {
        let kind = SecretKind::from("future_kind");
        assert_eq!(kind.as_str(), "future_kind");
        assert_eq!(kind, SecretKind::Other("future_kind".into()));
        assert_eq!(
            serde_json::to_string(&SecretKind::OauthBundle).unwrap(),
            "\"oauth_bundle\""
        );
        let back: SecretKind = serde_json::from_str("\"future_kind\"").unwrap();
        assert_eq!(back, SecretKind::Other("future_kind".into()));
    }

    #[test]
    fn secret_record_metadata_round_trips_with_envelope() {
        let record = SecretRecord {
            id: "s1".into(),
            kind: SecretKind::Headers,
            provider: "linear".into(),
            label: "Linear".into(),
            identifiers: BTreeMap::from([("account".into(), "ada@example.test".into())]),
            material: "v2.0123456789abcdef.iv.ct".into(),
            generation: 7,
            status: SecretStatus::Active,
            created_at: 11,
            updated_at: 12,
        };
        let json = serde_json::to_string(&record).unwrap();
        let back: SecretRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(record, back);
    }
}
