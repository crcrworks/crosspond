//! Local Vault foundation: envelope encryption and key providers.
//!
//! This module is deliberately independent of the existing Cloud
//! `zeron-vault` client, `VaultConnections`, local MCP storage, and
//! `agent_accounts`. It implements the local half of the shared Vault contract
//! from `docs/design/vault.md` §3.3:
//!
//! - envelope `v2.{kid}.{iv}.{ct}` (the same format as Cloud Vault);
//! - AES-256-GCM with a fresh random 12-byte IV per seal;
//! - `kid` = first 16 lowercase hex chars of SHA-256 of the raw 32-byte key;
//! - AAD `local|{vaultId}|{recordId}|{kind}|{generation}`, binding ciphertext
//!   to its slot and monotonic generation;
//! - current + optional previous key, with `Opened::rewrap` telling callers to
//!   re-seal under the current key;
//! - a key-provider boundary with an owner-only `0600` key-file fallback.

pub mod crypto;
pub mod key_provider;

pub use crypto::{
    ENVELOPE_VERSION, IV_LEN, KID_LEN, KEY_LEN, Keyring, Opened, VaultError, VaultKey, envelope_kid,
    key_id, next_generation, open, open_json, record_aad, seal, seal_json,
};
pub use key_provider::{
    FallbackKeyProvider, FileKeyProvider, INSECURE_KEY_FILE_NOTICE, KeyProvider, KeyStorageKind,
    MemoryKeyProvider, vault_dir, vault_key_path,
};

mod broker;
mod store;
pub use broker::{api_key_env_vars, CompositeRunEnvironment, LocalCredentialBroker};
pub use store::{
    AuditEntry, LocalVault, VaultStatus, AUDIT_FILE, KILL_SWITCH_FILE, LOCAL_VAULT_ID,
    STORE_FILE, STORE_VERSION,
};
