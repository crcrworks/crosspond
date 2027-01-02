//! Local Vault backing for agent API keys.
//!
//! API keys added through `AddAgentApiKey` (and the Decision Model's key
//! slots) are sealed in the device's Local Vault under
//! `{data_dir}/vault/`. The account slot keeps only metadata and a reference
//! derived from the key's digest: its plaintext `key` field is hydrated from
//! the vault only when an operation actually needs the value (activation,
//! a Decision request, or the credential broker's injection). The vault
//! record id and connection id are deterministic:
//!
//! - secret id: `api-key:{harness}:{provider}:{digest}`
//! - connection id: `provider:{harness}:{provider}:{digest}`
//!
//! The connection is a [`ConnectionKind::Provider`] allowed only for the
//! local credential broker. Decrypted values are registered in the
//! process-wide known-secret registry by the vault itself.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use sha2::{Digest, Sha256};
use zeron_proto::vault::{
    Connection, ConnectionKind, ConnectionStatus, SecretKind, SecretMaterial, SecretStatus,
};

use super::{AgentAccounts, Slot, api_keys::key_entry_secret, harness_slug};
use crate::local_vault::LocalVault;
use crate::EngineError;

pub(super) const API_KEY_PREFIX: &str = "api-key";
pub(super) const CONNECTION_PREFIX: &str = "provider";

pub(super) fn key_digest(key: &str) -> String {
    crate::repos::hex(&Sha256::digest(key.as_bytes()))[..16].to_string()
}

pub(super) fn secret_id(harness: zeron_proto::HarnessId, provider: &str, digest: &str) -> String {
    format!("{API_KEY_PREFIX}:{}:{provider}:{digest}", harness_slug(harness))
}

pub(super) fn connection_id(harness: zeron_proto::HarnessId, provider: &str, digest: &str) -> String {
    format!("{CONNECTION_PREFIX}:{}:{provider}:{digest}", harness_slug(harness))
}

/// The digest encoded in a slot's account key (`{provider}:key:{digest}`).
pub(super) fn slot_digest(slot: &Slot) -> Option<String> {
    let digest = slot.account_key.rsplit(":key:").next()?;
    (digest.len() == 16 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then(|| digest.to_owned())
}

impl AgentAccounts {
    /// Share the engine's Local Vault handle with account storage. Without
    /// this, API-key storage and hydration open `{data_dir}/vault/` lazily.
    pub fn attach_local_vault(&self, vault: Arc<LocalVault>) {
        *super::lock(&self.inner.local_vault) = Some(vault);
    }

    pub(super) fn local_vault(&self) -> Result<Arc<LocalVault>, EngineError> {
        if let Some(vault) = super::lock(&self.inner.local_vault).clone() {
            return Ok(vault);
        }
        let vault = Arc::new(
            LocalVault::open(&self.inner.config.data_dir)
                .map_err(|err| EngineError::Other(format!("Local Vault unavailable: {err}")))?,
        );
        *super::lock(&self.inner.local_vault) = Some(vault.clone());
        Ok(vault)
    }

    /// Seal an API key in the Local Vault and expose it to the local
    /// credential broker through a provider connection.
    pub(super) fn store_api_key_in_vault(
        &self,
        harness: zeron_proto::HarnessId,
        provider: &str,
        label: &str,
        key: &str,
        name: Option<&str>,
    ) -> Result<String, EngineError> {
        let vault = self.local_vault()?;
        let digest = key_digest(key);
        let id = secret_id(harness, provider, &digest);
        let mut identifiers = BTreeMap::new();
        identifiers.insert("harness".into(), harness_slug(harness).into());
        identifiers.insert("provider".into(), provider.into());
        identifiers.insert("keyDigest".into(), digest.clone());
        identifiers.insert("keySuffix".into(), key_suffix(key));
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            identifiers.insert("name".into(), name.to_owned());
        }
        let material = SecretMaterial::new(json!(key));
        vault
            .put_secret_with_id(
                &id,
                SecretKind::ApiKey,
                provider,
                label,
                identifiers,
                &material,
                SecretStatus::Active,
            )
            .map_err(|err| EngineError::Other(format!("Local Vault could not store the key: {err}")))?;
        let connection = Connection {
            id: connection_id(harness, provider, &digest),
            kind: ConnectionKind::Provider,
            service: harness_slug(harness).to_owned(),
            allowed_endpoints: Vec::new(),
            auth_ref: Some(id.clone()),
            scopes: Vec::new(),
            account_label: Some(label.to_owned()),
            allowed_devices: vec!["local".into()],
            allowed_consumers: vec!["credential-broker".into()],
            status: ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        };
        vault
            .put_connection(connection)
            .map_err(|err| EngineError::Other(format!("Local Vault could not store the connection: {err}")))?;
        Ok(id)
    }

    /// Seal the key carried by `slot` (when it is an API-key slot) and scrub
    /// its plaintext `key` field for the on-disk slot file.
    pub(super) fn seal_slot_api_key(&self, slot: &mut Slot) -> Result<(), EngineError> {
        if slot.profile.auth_kind != zeron_proto::AgentAuthKind::ApiKey {
            return Ok(());
        }
        let Some(key) = key_entry_secret(slot.harness, &slot.credentials) else {
            return Ok(());
        };
        let provider = slot
            .store_key
            .clone()
            .or_else(|| slot.account_key.split(":key:").next().map(str::to_owned))
            .unwrap_or_default();
        let label = zeron_proto::providers::account_group_label(slot.harness, &provider);
        self.store_api_key_in_vault(
            slot.harness,
            &provider,
            &label,
            &key,
            slot.profile.display_name.as_deref(),
        )?;
        if let Some(object) = slot.credentials.as_object_mut() {
            object.remove("key");
        }
        Ok(())
    }

    /// Refill a scrubbed API-key slot from the Local Vault. Best-effort: a
    /// missing vault/record leaves the slot key-less, so the operation that
    /// needs the key fails closed instead of using stale plaintext.
    pub(super) fn hydrate_slot_api_key(&self, slot: &mut Slot) {
        if slot.profile.auth_kind != zeron_proto::AgentAuthKind::ApiKey {
            return;
        }
        if key_entry_secret(slot.harness, &slot.credentials).is_some() {
            return;
        }
        let Some(digest) = slot_digest(slot) else {
            return;
        };
        let provider = slot
            .store_key
            .clone()
            .or_else(|| slot.account_key.split(":key:").next().map(str::to_owned))
            .unwrap_or_default();
        let id = secret_id(slot.harness, &provider, &digest);
        let Ok(vault) = self.local_vault() else {
            return;
        };
        let Ok(material) = vault.material_for_use(&id, "slot_hydrate", None) else {
            return;
        };
        let value = material.expose_for_grant();
        let key = value
            .as_str()
            .map(str::to_owned)
            .or_else(|| value.get("key").and_then(|v| v.as_str()).map(str::to_owned));
        if let Some(key) = key
            && let Some(object) = slot.credentials.as_object_mut()
        {
            object.insert("key".into(), json!(key));
        }
    }

    /// Remove a forgotten API-key slot's vault connection and record.
    pub(super) fn remove_slot_api_key_from_vault(&self, slot: &Slot) {
        if slot.profile.auth_kind != zeron_proto::AgentAuthKind::ApiKey {
            return;
        }
        let Some(digest) = slot_digest(slot) else {
            return;
        };
        let provider = slot
            .store_key
            .clone()
            .or_else(|| slot.account_key.split(":key:").next().map(str::to_owned))
            .unwrap_or_default();
        let Ok(vault) = self.local_vault() else {
            return;
        };
        let _ = vault.delete_connection(&connection_id(slot.harness, &provider, &digest));
        let _ = vault.delete_secret(&secret_id(slot.harness, &provider, &digest));
    }
}

pub(super) fn key_suffix(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}
