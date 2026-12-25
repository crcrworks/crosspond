//! Local credential broker: injects Local Vault-held API keys into agent
//! child environments and owner-only managed config files.
//!
//! The Cloud runner has its own [`crate::credentials::CredentialBroker`];
//! this is the laptop-side equivalent for device-local Vault secrets. It is
//! registered as a [`RunEnvironment`] so [`crate::registry::HarnessRegistry`]
//! calls it right before a harness spawns. Every injected value is
//! registered in [`KnownSecretRegistry`] so streamed output, tool results,
//! command output, docs and logs redact it.
//!
//! Delivery follows `docs/design/vault.md` §4.4: values are either set in the
//! child process's environment or written to a `0600` file inside a managed
//! directory under `{data_dir}` — never into the project working directory
//! and never on a command line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use sha2::{Digest, Sha256};
use zeron_proto::providers::{CloudDelivery, cloud_credentials};
use zeron_proto::{HarnessId, RunRequest};

use crate::agent_accounts::harness_slug;
use crate::local_vault::LocalVault;
use crate::registry::RunEnvironment;
use crate::runner::write_private_atomic;
use crate::secret_redaction::KnownSecretRegistry;

/// Spawn-time environment that hands Vault-held API keys to harnesses.
pub struct LocalCredentialBroker {
    data_dir: PathBuf,
    vault: Mutex<Option<Arc<LocalVault>>>,
}

impl std::fmt::Debug for LocalCredentialBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalCredentialBroker")
            .field("data_dir", &self.data_dir)
            .finish()
    }
}

impl LocalCredentialBroker {
    /// A broker that lazily opens `{data_dir}/vault/` on first use.
    pub fn open(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            vault: Mutex::new(None),
        }
    }

    /// A broker bound to an already-open vault handle (tests, engine wiring).
    pub fn new(vault: Arc<LocalVault>) -> Self {
        let data_dir = vault
            .dir()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| vault.dir().to_path_buf());
        Self {
            data_dir,
            vault: Mutex::new(Some(vault)),
        }
    }

    pub fn with_data_dir(vault: Arc<LocalVault>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            vault: Mutex::new(Some(vault)),
        }
    }

    fn vault(&self) -> Result<Arc<LocalVault>, String> {
        let mut guard = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(vault) = guard.clone() {
            return Ok(vault);
        }
        let vault = Arc::new(
            LocalVault::open(&self.data_dir)
                .map_err(|err| format!("Local Vault unavailable: {err}"))?,
        );
        *guard = Some(vault.clone());
        Ok(vault)
    }

    /// Selected provider keys for `harness`: at most one per provider (the
    /// newest updated connection). Returns `(provider, connection_id, secret_id, key)`.
    fn active_keys(
        &self,
        harness: HarnessId,
    ) -> Result<Vec<(String, String, String, String)>, String> {
        let vault = self.vault()?;
        let views = vault
            .list_views()
            .map_err(|err| format!("Local Vault is unavailable: {err}"))?;
        let connections = vault
            .list_connections()
            .map_err(|err| format!("Local Vault is unavailable: {err}"))?;
        let mut selected: BTreeMap<String, (i64, String, String, String)> = BTreeMap::new();
        for view in views {
            if view.kind != "api_key"
                || view
                    .identifiers
                    .get("harness")
                    .map(String::as_str)
                    != Some(harness_slug(harness))
            {
                continue;
            }
            let Some(conn) = connections.iter().find(|c| c.auth_ref.as_deref() == Some(&view.id))
            else {
                continue;
            };
            if conn.status != zeron_proto::vault::ConnectionStatus::Connected {
                continue;
            }
            if !conn
                .allowed_consumers
                .iter()
                .any(|c| c == "credential-broker")
            {
                continue;
            }
            let provider = view
                .identifiers
                .get("provider")
                .cloned()
                .or_else(|| view.provider.clone())
                .unwrap_or_default();
            let candidate = (
                conn.updated_at,
                conn.id.clone(),
                view.id.clone(),
                provider.clone(),
            );
            match selected.get(&provider) {
                Some((at, ..)) if *at > candidate.0 => {}
                _ => {
                    selected.insert(provider, candidate);
                }
            }
        }
        let mut out = Vec::new();
        for (provider, (_, conn_id, secret_id, _)) in selected {
            let material = vault
                .material_for_use(&secret_id, "run_inject", Some(&conn_id))
                .map_err(|err| format!("Local Vault couldn't inject the {provider} key: {err}"))?;
            let value = material.expose_for_grant();
            let key = value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.get("key").and_then(|v| v.as_str()).map(str::to_owned))
                .filter(|key| !key.is_empty())
                .ok_or_else(|| format!("Local Vault record for {provider} has no key"))?;
            KnownSecretRegistry::global().register(&key);
            out.push((provider, conn_id, secret_id, key));
        }
        Ok(out)
    }

    fn write_managed_file(
        &self,
        harness: HarnessId,
        keys: &[(String, String, String, String)],
    ) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        let dir = self
            .data_dir
            .join("managed-credentials")
            .join(harness_slug(harness));
        create_private_dir(&dir).map_err(|err| format!("managed credential dir: {err}"))?;
        let mut entries = serde_json::Map::new();
        for (provider, _, _, key) in keys {
            let kind = match harness {
                HarnessId::Opencode => "api",
                _ => "api_key",
            };
            entries.insert(
                provider.clone(),
                json!({ "type": kind, "key": key }),
            );
        }
        let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(entries))
            .map_err(|err| format!("managed credential encode: {err}"))?;
        write_private_atomic(&dir.join("auth.json"), &bytes)
            .map_err(|err| format!("managed credential write: {err}"))?;
        Ok(())
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Environment variables a provider's key is delivered in for `harness`.
/// Uses the shared Cloud delivery table first, then the provider's obvious
/// vendor variable so newly added providers still reach the child.
pub fn api_key_env_vars(harness: HarnessId, provider: &str) -> Vec<&'static str> {
    for credential in cloud_credentials(harness) {
        if credential.group == provider {
            if let CloudDelivery::Env(vars) = credential.delivery {
                return vars.to_vec();
            }
        }
    }
    const STATIC_VARS: &[(&str, &[&str])] = &[
        ("anthropic", &["ANTHROPIC_API_KEY"]),
        ("openai", &["OPENAI_API_KEY"]),
        ("openai-api", &["OPENAI_API_KEY"]),
        ("openrouter", &["OPENROUTER_API_KEY"]),
        ("google", &["GEMINI_API_KEY"]),
        ("gemini", &["GEMINI_API_KEY"]),
        ("xai", &["XAI_API_KEY"]),
        ("deepseek", &["DEEPSEEK_API_KEY"]),
        ("jev", &["JEV_API_KEY"]),
        ("typesafe", &["TYPESAFE_API_KEY"]),
    ];
    for (id, vars) in STATIC_VARS {
        if *id == provider {
            return vars.to_vec();
        }
    }
    // No static fallback for unknown ids; the child still receives the key
    // in the managed file.
    Vec::new()
}

#[async_trait]
impl RunEnvironment for LocalCredentialBroker {
    async fn prepare(
        &self,
        harness: HarnessId,
        _chat_id: Option<&str>,
        request: &mut RunRequest,
    ) -> Result<(), String> {
        let keys = self.active_keys(harness)?;
        if keys.is_empty() {
            return Ok(());
        }
        self.write_managed_file(harness, &keys)?;
        for (provider, _, _, key) in &keys {
            for var in api_key_env_vars(harness, provider) {
                request.env.insert(var.to_owned(), key.clone());
            }
        }
        Ok(())
    }

    async fn credential(&self, harness: HarnessId, _chat_id: Option<&str>) -> Option<String> {
        let keys = self.active_keys(harness).ok()?;
        if keys.is_empty() {
            return None;
        }
        let mut hasher = Sha256::new();
        for (provider, _, _, key) in &keys {
            hasher.update(provider.as_bytes());
            hasher.update([0]);
            hasher.update(key.as_bytes());
            hasher.update([0]);
        }
        let digest = crate::repos::hex(&hasher.finalize());
        Some(format!("vault-api:{}", &digest[..12]))
    }
}

/// Runs several [`RunEnvironment`]s in order. `prepare` stops at the first
/// error; `credential` combines each part's fingerprint so a change in any
/// of them replaces a parked session.
pub struct CompositeRunEnvironment {
    pub parts: Vec<Arc<dyn RunEnvironment>>,
}

#[async_trait]
impl RunEnvironment for CompositeRunEnvironment {
    async fn prepare(
        &self,
        harness: HarnessId,
        chat_id: Option<&str>,
        request: &mut RunRequest,
    ) -> Result<(), String> {
        for part in &self.parts {
            part.prepare(harness, chat_id, request).await?;
        }
        Ok(())
    }

    async fn credential(&self, harness: HarnessId, chat_id: Option<&str>) -> Option<String> {
        let mut pieces = Vec::new();
        for part in &self.parts {
            if let Some(credential) = part.credential(harness, chat_id).await {
                pieces.push(credential);
            }
        }
        // `PinRunEnvironment` answers `LIVE` for every non-Muse harness when
        // no pin applies; when another part has a concrete fingerprint, the
        // placeholder must not mask it.
        if pieces.iter().any(|piece| piece != "LIVE") {
            pieces.retain(|piece| piece != "LIVE");
        }
        (!pieces.is_empty()).then(|| pieces.join("|"))
    }

    async fn record_usage(
        &self,
        harness: HarnessId,
        credential: &str,
        windows: Vec<zeron_proto::AgentUsageWindow>,
        plan_label: Option<String>,
    ) {
        for part in &self.parts {
            part.record_usage(harness, credential, windows.clone(), plan_label.clone())
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_vault::{KEY_LEN, MemoryKeyProvider};
    use zeron_proto::vault::{
        Connection, ConnectionKind, ConnectionStatus, SecretKind, SecretMaterial, SecretStatus,
    };

    fn request() -> RunRequest {
        serde_json::from_str(
            r#"{"prompt":"p","model":null,"reasoning":null,"cwd":".","sandbox":"workspace-write","resume":null}"#,
        )
        .unwrap()
    }

    async fn vault_with_openrouter_key(dir: &Path, key: &str) -> Arc<LocalVault> {
        let vault = Arc::new(
            LocalVault::with_provider(dir, Arc::new(MemoryKeyProvider::new([13u8; KEY_LEN])))
                .unwrap(),
        );
        let id = "api-key:pi:openrouter:0123456789abcdef";
        vault
            .put_secret_with_id(
                id,
                SecretKind::ApiKey,
                "openrouter",
                "OpenRouter",
                BTreeMap::from([
                    ("harness".into(), "pi".into()),
                    ("provider".into(), "openrouter".into()),
                ]),
                &SecretMaterial::from_secret(key),
                SecretStatus::Active,
            )
            .unwrap();
        vault
            .put_connection(Connection {
                id: "provider:pi:openrouter:0123456789abcdef".into(),
                kind: ConnectionKind::Provider,
                service: "pi".into(),
                allowed_endpoints: Vec::new(),
                auth_ref: Some(id.into()),
                scopes: Vec::new(),
                account_label: Some("OpenRouter".into()),
                allowed_devices: vec!["local".into()],
                allowed_consumers: vec!["credential-broker".into()],
                status: ConnectionStatus::Connected,
                generation: 0,
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        vault
    }

    #[tokio::test]
    async fn broker_injects_vault_key_into_env_and_owner_only_managed_file_and_redacts_it() {
        let tmp = tempfile::tempdir().unwrap();
        let key = "sk-or-v1-brokerTEST0123456789abcdefWXYZ";
        let vault = vault_with_openrouter_key(tmp.path(), key).await;
        let broker = LocalCredentialBroker::new(vault.clone());
        let mut req = request();
        broker.prepare(HarnessId::Pi, None, &mut req).await.unwrap();
        assert_eq!(
            req.env.get("OPENROUTER_API_KEY").map(String::as_str),
            Some(key)
        );
        // The managed file is owner-only and lives under the engine's data
        // dir, never in a project working directory.
        let file = tmp.path().join("managed-credentials/pi/auth.json");
        let raw = std::fs::read_to_string(&file).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            parsed["openrouter"],
            json!({ "type": "api_key", "key": key })
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Every injected value is registered for redaction across output.
        let registry = KnownSecretRegistry::global();
        for sample in [
            format!("tool result: {key}!"),
            format!("document body: {key}"),
            format!("log line: {key}"),
            format!("command output: {key}"),
        ] {
            let redacted = registry.redact_output(&sample);
            assert!(!redacted.contains(key), "{redacted}");
            assert!(redacted.contains("[redacted]"), "{redacted}");
        }
        let command_redacted = registry.redact_command_output(&format!("$ echo {key}"));
        assert!(!command_redacted.contains(key), "{command_redacted}");
        let mut stream = registry.streaming();
        let mut streamed = stream.push(&format!("delta: {} tail", &key[..8]));
        streamed.push_str(&stream.push(&format!("{key} more")));
        streamed.push_str(&stream.finish());
        assert!(!streamed.contains(key), "{streamed}");
        let credential = broker.credential(HarnessId::Pi, None).await.unwrap();
        assert!(credential.starts_with("vault-api:"), "{credential}");
        assert!(!credential.contains(key));

        // A disabled connection is not injected (fail closed).
        let mut connections = vault.list_connections().unwrap();
        let mut conn = connections.pop().unwrap();
        conn.status = ConnectionStatus::Disabled;
        vault.put_connection(conn).unwrap();
        let mut req = request();
        broker.prepare(HarnessId::Pi, None, &mut req).await.unwrap();
        assert!(!req.env.contains_key("OPENROUTER_API_KEY"));
        assert!(broker.credential(HarnessId::Pi, None).await.is_none());
    }
}
