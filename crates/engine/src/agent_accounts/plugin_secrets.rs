//! Local Vault migration for Claude Code's legacy `pluginSecrets` sibling key.
//!
//! `pluginSecrets` sits beside `claudeAiOauth` in Claude Code's credential
//! blob and was copied into saved account slots before Vault stage 3. The
//! stage-2/3 inventory found no Crosspond plugin reading it, but existing
//! stored secrets must not be dropped on upgrade (docs/design/vault.md §8).
//!
//! Migration seals the opaque JSON value in the device's Local Vault and
//! records it as a [`ConnectionKind::Plugin`] connection whose only allowed
//! consumer is the host-side Claude Code adapter. Plugin-owned connections
//! are never handed to plugin VMs or scripts. The secret id and connection id
//! are deterministic from the value's digest, so retrying a partially failed
//! migration is idempotent and two distinct legacy generations are both kept
//! rather than overwriting each other.
//!
//! Source data is only scrubbed after both the secret record and its
//! connection have been stored. If the Vault is unavailable or the write
//! fails, the original live credential blob and slot file are left untouched.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use zeron_proto::vault::{
    Connection, ConnectionKind, ConnectionStatus, SecretKind, SecretMaterial, SecretStatus,
};

use super::{AgentAccounts, HarnessId, Slot};
use crate::EngineError;

pub(super) const CLAUDE_PLUGIN_SECRETS_KEY: &str = "pluginSecrets";

const PLUGIN_SECRET_PREFIX: &str = "plugin-secret";
const CONNECTION_PREFIX: &str = "plugin";
const SERVICE: &str = "claude-code";
const HOST_CONSUMER: &str = "host:claude-code";
const LABEL: &str = "Claude Code plugin secrets";

pub(super) fn has_claude_plugin_secrets(credentials: &serde_json::Value) -> bool {
    credentials.get(CLAUDE_PLUGIN_SECRETS_KEY).is_some()
}

pub(super) fn remove_claude_plugin_secrets(credentials: &mut serde_json::Value) -> bool {
    credentials
        .as_object_mut()
        .and_then(|object| object.remove(CLAUDE_PLUGIN_SECRETS_KEY))
        .is_some()
}

fn plugin_secret_digest(value: &serde_json::Value) -> String {
    let canonical = serde_json::to_vec(value).unwrap_or_default();
    crate::repos::hex(&Sha256::digest(&canonical))[..16].to_string()
}

fn plugin_secret_id(digest: &str) -> String {
    format!("{PLUGIN_SECRET_PREFIX}:{SERVICE}:{CLAUDE_PLUGIN_SECRETS_KEY}:{digest}")
}

fn plugin_connection_id(digest: &str) -> String {
    format!("{CONNECTION_PREFIX}:{SERVICE}:{CLAUDE_PLUGIN_SECRETS_KEY}:{digest}")
}

impl AgentAccounts {
    /// Migrate `slot`'s legacy `pluginSecrets` into the Local Vault and remove
    /// it from the in-memory slot only after storage succeeds.
    pub(super) fn migrate_claude_plugin_secrets_from_slot(
        &self,
        slot: &mut Slot,
    ) -> Result<bool, EngineError> {
        if slot.harness != HarnessId::ClaudeCode {
            return Ok(false);
        }
        let source = format!("slot:{}", slot.id);
        self.migrate_claude_plugin_secrets_value(&mut slot.credentials, &source)
    }

    /// Migrate a legacy `pluginSecrets` value out of `credentials` into the
    /// Local Vault. Returns whether the key was present and removed. On any
    /// error the caller's JSON is untouched.
    pub(super) fn migrate_claude_plugin_secrets_value(
        &self,
        credentials: &mut serde_json::Value,
        source: &str,
    ) -> Result<bool, EngineError> {
        let Some(value) = credentials.get(CLAUDE_PLUGIN_SECRETS_KEY).cloned() else {
            return Ok(false);
        };
        if !SecretMaterial::new(value.clone()).is_empty() {
            self.store_claude_plugin_secrets(&value, source)?;
        }
        Ok(remove_claude_plugin_secrets(credentials))
    }

    fn store_claude_plugin_secrets(
        &self,
        value: &serde_json::Value,
        source: &str,
    ) -> Result<(), EngineError> {
        let vault = self.local_vault()?;
        let digest = plugin_secret_digest(value);
        let secret_id = plugin_secret_id(&digest);
        let mut identifiers = BTreeMap::new();
        identifiers.insert("harness".into(), SERVICE.into());
        identifiers.insert("siblingKey".into(), CLAUDE_PLUGIN_SECRETS_KEY.into());
        identifiers.insert("digest".into(), digest.clone());
        identifiers.insert("source".into(), source.to_owned());
        let material = SecretMaterial::new(value.clone());
        vault
            .put_secret_with_id(
                &secret_id,
                SecretKind::Other("plugin_secrets".into()),
                SERVICE,
                LABEL,
                identifiers,
                &material,
                SecretStatus::Active,
            )
            .map_err(|err| {
                EngineError::Other(format!(
                    "Local Vault could not store Claude Code plugin secrets: {err}"
                ))
            })?;
        let connection = Connection {
            id: plugin_connection_id(&digest),
            kind: ConnectionKind::Plugin,
            service: SERVICE.into(),
            allowed_endpoints: Vec::new(),
            auth_ref: Some(secret_id),
            scopes: Vec::new(),
            account_label: Some(LABEL.into()),
            allowed_devices: vec!["local".into()],
            allowed_consumers: vec![HOST_CONSUMER.into()],
            status: ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        };
        vault.put_connection(connection).map_err(|err| {
            EngineError::Other(format!(
                "Local Vault could not store the Claude Code plugin-secrets connection: {err}"
            ))
        })?;
        Ok(())
    }
}
