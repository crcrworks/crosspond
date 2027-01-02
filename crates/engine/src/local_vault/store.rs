//! Local Vault service: `{data_dir}/vault/store.json` plus sealed records,
//! connections, kill switch, and audit trail (design §3.2, §3.3, stage 1).
//!
//! Only metadata and ciphertext envelopes live in `store.json`; plaintext is
//! opened just in time at the grant/injection/reveal boundary and registered
//! in the process-wide known-secret registry. Every mutation takes the
//! per-vault write lock (process mutex + advisory file lock), bumps the
//! record generation inside that lock, atomically writes the new envelope and
//! metadata (temp → 0600 → fsync → rename → directory fsync), and appends a
//! secret-free audit entry.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use zeron_proto::vault::{
    Connection, ConnectionKind, ConnectionStatus, Grant, GrantMaterial, SecretKind, SecretMaterial,
    SecretRecord, SecretStatus, View,
};

use super::crypto::{
    Keyring, VaultError, next_generation, record_aad,
};
use super::key_provider::{
    FileKeyProvider, KeyProvider, KeyStorageKind, INSECURE_KEY_FILE_NOTICE, FallbackKeyProvider,
    vault_dir, vault_key_path,
};

pub const STORE_VERSION: u32 = 1;
const AUDIT_CAP: usize = 1000;
pub const LOCAL_VAULT_ID: &str = "local";
pub const STORE_FILE: &str = "store.json";
pub const AUDIT_FILE: &str = "audit.jsonl";
pub const KILL_SWITCH_FILE: &str = "kill-switch";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn trim_audit(audit: &mut Vec<AuditEntry>) {
    if audit.len() > AUDIT_CAP {
        let excess = audit.len() - AUDIT_CAP;
        audit.drain(0..excess);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Process-wide gates keyed by the canonical store path so two handles (MCP,
/// agent accounts, RPC) cannot interleave read-modify-write on one vault.
fn path_gate(path: &Path) -> Arc<Mutex<()>> {
    static GATES: OnceLock<Mutex<std::collections::HashMap<PathBuf, Arc<Mutex<()>>>>> =
        OnceLock::new();
    let map = GATES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    lock(map)
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Advisory cross-process lock on `{vault_dir}/store.lock`. Dropped on the
/// guard going out of scope (unlock-on-close semantics).
struct FileLockGuard {
    file: fs::File,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(unix)]
use std::os::unix::io::AsRawFd;

fn acquire_file_lock(dir: &Path) -> Result<FileLockGuard, VaultError> {
    create_owner_only_dir(dir)?;
    let path = dir.join("store.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(VaultError::Io(std::io::Error::last_os_error()));
        }
    }
    Ok(FileLockGuard { file })
}

fn create_owner_only_dir(dir: &Path) -> Result<(), VaultError> {
    if !dir.exists() {
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn sync_dir(dir: &Path) -> Result<(), VaultError> {
    #[cfg(unix)]
    {
        fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

/// Atomic private write: exclusive temp in the same dir, mode 0600 before
/// bytes, fsync, rename over target, fsync the directory.
fn write_private_atomic_synced(target: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    create_owner_only_dir(parent)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let nonce = sha256_hex(
        format!(
            "{}-{}-{}",
            std::process::id(),
            now_ms(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        )
        .as_bytes(),
    );
    let temp = parent.join(format!(".{name}.{}.tmp", &nonce[..16]));
    let result = (|| -> Result<(), VaultError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, target)?;
        sync_dir(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// One secret-free audit entry (design §6.3). Never carries secret values,
/// headers, refresh tokens, or client secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub at: i64,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub result: String,
    #[serde(default)]
    pub generation: u64,
}

/// Security/status summary for Settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub vault_id: String,
    pub storage: String,
    pub using_key_file: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    pub kill_switch: bool,
    pub records: usize,
    pub connections: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskStore {
    version: u32,
    vault_id: String,
    #[serde(default)]
    records: Vec<SecretRecord>,
    #[serde(default)]
    connections: Vec<Connection>,
    /// High-water generation for every record/connection id, so deleting and
    /// recreating an id never reuses a generation (AAD anti-replay).
    #[serde(default)]
    generations: BTreeMap<String, u64>,
    #[serde(default)]
    kill_switch: bool,
    #[serde(default)]
    audit: Vec<AuditEntry>,
}

impl DiskStore {
    fn empty(vault_id: &str) -> Self {
        Self {
            version: STORE_VERSION,
            vault_id: vault_id.to_owned(),
            ..Default::default()
        }
    }

    fn next_gen(&mut self, id: &str, current: u64) -> u64 {
        let floor = self
            .generations
            .get(id)
            .copied()
            .unwrap_or(0)
            .max(current);
        let next = next_generation(floor);
        self.generations.insert(id.to_owned(), next);
        next
    }
}

/// Local Vault service handle. Cheap to clone via `Arc`; all state is on disk
/// under the vault lock, with the keyring cached in memory.
pub struct LocalVault {
    dir: PathBuf,
    store_path: PathBuf,
    vault_id: String,
    provider: Arc<dyn KeyProvider>,
    keyring: Mutex<Option<Keyring>>,
    gate: Arc<Mutex<()>>,
}

impl fmt::Debug for LocalVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalVault")
            .field("dir", &self.dir)
            .field("vault_id", &self.vault_id)
            .field("storage_kind", &self.provider.storage_kind())
            .finish()
    }
}

impl LocalVault {
    /// Open the device-local vault at `{data_dir}/vault/`. Prefers an OS
    /// secure-store key and falls back to the owner-only 0600 key file.
    pub fn open(data_dir: &Path) -> Result<Self, VaultError> {
        let dir = vault_dir(data_dir);
        create_owner_only_dir(&dir)?;
        let provider: Arc<dyn KeyProvider> = {
            let fallback = FileKeyProvider::new(vault_key_path(data_dir));
            let preferred = platform_key_provider(&dir);
            Arc::new(FallbackKeyProvider::new(preferred, fallback))
        };
        Self::open_with_provider_dir(dir, provider, LOCAL_VAULT_ID)
    }

    /// Open with an explicit key provider (tests, rotation, injected keys).
    pub fn with_provider(
        data_dir: &Path,
        provider: Arc<dyn KeyProvider>,
    ) -> Result<Self, VaultError> {
        let dir = vault_dir(data_dir);
        create_owner_only_dir(&dir)?;
        Self::open_with_provider_dir(dir, provider, LOCAL_VAULT_ID)
    }

    pub fn open_with_provider_dir(
        dir: PathBuf,
        provider: Arc<dyn KeyProvider>,
        vault_id: &str,
    ) -> Result<Self, VaultError> {
        let store_path = dir.join(STORE_FILE);
        // Load once up front so OS-store fallback status is known immediately
        // and a broken key file fails at open, not on the first write.
        let keyring = load_keyring(provider.as_ref())?;
        let gate = path_gate(&store_path);
        // Ensure the vault directory is owner-only even on an existing install.
        create_owner_only_dir(&dir)?;
        Ok(Self {
            dir,
            store_path,
            vault_id: vault_id.to_owned(),
            provider,
            keyring: Mutex::new(Some(keyring)),
            gate,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    pub fn vault_id(&self) -> &str {
        &self.vault_id
    }

    pub fn storage_kind(&self) -> KeyStorageKind {
        self.provider.storage_kind()
    }

    pub fn using_key_file(&self) -> bool {
        self.provider.storage_kind() == KeyStorageKind::OwnerOnlyFile
    }

    pub fn security_notice(&self) -> Option<String> {
        if self.using_key_file() {
            Some(INSECURE_KEY_FILE_NOTICE.to_owned())
        } else {
            None
        }
    }

    fn keyring(&self) -> Result<Keyring, VaultError> {
        let cached = {
            let guard = lock(&self.keyring);
            guard
                .as_ref()
                .map(|ring| Keyring::new(ring.current().clone(), ring.previous().cloned()))
        };
        if let Some(ring) = cached {
            return Ok(ring);
        }
        let ring = load_keyring(self.provider.as_ref())?;
        *lock(&self.keyring) = Some(Keyring::new(ring.current().clone(), ring.previous().cloned()));
        Ok(ring)
    }

    fn reload_keyring(&self) -> Result<Keyring, VaultError> {
        let ring = load_keyring(self.provider.as_ref())?;
        *lock(&self.keyring) = Some(Keyring::new(ring.current().clone(), ring.previous().cloned()));
        Ok(ring)
    }

    fn lock_vault(&self) -> Result<MutexGuard<'_, ()>, VaultError> {
        let guard = lock(&self.gate);
        Ok(guard)
    }

    fn read_disk(&self) -> Result<DiskStore, VaultError> {
        match fs::read(&self.store_path) {
            Ok(bytes) => {
                let mut store: DiskStore = serde_json::from_slice(&bytes)
                    .map_err(|err| VaultError::Unavailable(format!("store unreadable: {err}")))?;
                if store.version > STORE_VERSION {
                    return Err(VaultError::Unavailable(format!(
                        "store version {} is newer than supported {STORE_VERSION}",
                        store.version
                    )));
                }
                trim_audit(&mut store.audit);
                Ok(store)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(DiskStore::empty(&self.vault_id))
            }
            Err(err) => Err(VaultError::Io(err)),
        }
    }

    fn write_disk(&self, store: &DiskStore) -> Result<(), VaultError> {
        let mut bytes = serde_json::to_vec_pretty(store)
            .map_err(|err| VaultError::Unavailable(format!("store encode failed: {err}")))?;
        bytes.push(b'\n');
        write_private_atomic_synced(&self.store_path, &bytes)?;
        // Keep the kill-switch marker in sync for simple external checks.
        let marker = self.dir.join(KILL_SWITCH_FILE);
        if store.kill_switch {
            if !marker.exists() {
                write_private_atomic_synced(&marker, b"1\n")?;
            }
        } else if marker.exists() {
            let _ = fs::remove_file(&marker);
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Run `f` exclusively against the on-disk store, then persist any
    /// mutation while still holding the token and file locks.
    fn mutate<T>(
        &self,
        f: impl FnOnce(&mut DiskStore, &Keyring) -> Result<(T, bool), VaultError>,
    ) -> Result<T, VaultError> {
        let _gate = self.lock_vault()?;
        let _file = acquire_file_lock(&self.dir)?;
        let mut disk = self.read_disk()?;
        let mut ring = self.keyring()?;
        let (value, dirty) = f(&mut disk, &ring)?;
        if dirty {
            self.write_disk(&disk)?;
        }
        // Keep compiler happy about ring being used across closure borrow.
        let _ = &mut ring;
        Ok(value)
    }

    fn read_locked<T>(
        &self,
        f: impl FnOnce(&mut DiskStore, &Keyring) -> Result<(T, bool), VaultError>,
    ) -> Result<T, VaultError> {
        self.mutate(f)
    }

    fn append_audit(&self, disk: &mut DiskStore, entry: AuditEntry) {
        disk.audit.push(entry.clone());
        trim_audit(&mut disk.audit);
        // Also append to a dedicated 0600 audit log. Never includes secrets.
        let path = self.dir.join(AUDIT_FILE);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
            if let Ok(line) = serde_json::to_string(&entry) {
                let _ = writeln!(file, "{line}");
                let _ = file.sync_all();
            }
        }
    }

    fn decrypt_locked(
        &self,
        disk: &mut DiskStore,
        ring: &Keyring,
        record_id: &str,
        register: bool,
    ) -> Result<(SecretRecord, SecretMaterial, bool), VaultError> {
        let index = disk
            .records
            .iter()
            .position(|r| r.id == record_id)
            .ok_or_else(|| VaultError::Unavailable("secret record not found".into()))?;
        let record = disk.records[index].clone();
        let aad = record_aad(
            &self.vault_id,
            &record.id,
            record.kind.as_str(),
            record.generation,
        );
        let mut opened_ring = Keyring::new(ring.current().clone(), ring.previous().cloned());
        let opened = match opened_ring.open(&record.material, &aad) {
            Ok(opened) => opened,
            Err(err) if err.is_unknown_key() => {
                // Key rotation: a previous key may have been installed since
                // the keyring was cached. Reload once, never fall back to
                // plaintext.
                let reloaded = self.reload_keyring()?;
                opened_ring = Keyring::new(reloaded.current().clone(), reloaded.previous().cloned());
                opened_ring.open(&record.material, &aad)?
            }
            Err(err) => return Err(err),
        };
        let value: serde_json::Value = serde_json::from_slice(&opened.plaintext)
            .map_err(|err| VaultError::Unavailable(format!("record JSON decode failed: {err}")))?;
        let material = SecretMaterial::new(value.clone());
        if register {
            register_material(&value);
        }
        let mut dirty = false;
        if opened.rewrap {
            let resealed = opened_ring.seal(&opened.plaintext, &aad)?;
            disk.records[index].material = resealed;
            disk.records[index].updated_at = now_ms();
            dirty = true;
        }
        Ok((record, material, dirty))
    }

    fn view_for_record(record: &SecretRecord, connection: Option<&Connection>) -> View {
        let header_keys = connection
            .map(|c| {
                // Header names are metadata; the material itself is never
                // consulted here. Connections store none, so MCP callers
                // pass them through identifiers instead.
                c.allowed_consumers
                    .iter()
                    .filter(|v| v.starts_with("header:"))
                    .map(|v| v.trim_start_matches("header:").to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        View {
            id: record.id.clone(),
            kind: record.kind.as_str().to_owned(),
            service: connection
                .map(|c| c.service.clone())
                .unwrap_or_else(|| record.provider.clone()),
            provider: Some(record.provider.clone()),
            label: Some(record.label.clone()),
            account_label: connection.and_then(|c| c.account_label.clone()),
            identifiers: record.identifiers.clone(),
            header_keys,
            allowed_endpoints: connection
                .map(|c| c.allowed_endpoints.clone())
                .unwrap_or_default(),
            allowed_devices: connection
                .map(|c| c.allowed_devices.clone())
                .unwrap_or_default(),
            allowed_consumers: connection
                .map(|c| {
                    c.allowed_consumers
                        .iter()
                        .filter(|v| !v.starts_with("header:"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            status: connection
                .map(|c| c.status.as_str().to_owned())
                .unwrap_or_else(|| record.status.as_str().to_owned()),
            expires_at: None,
            generation: record.generation,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }

    // ── records ─────────────────────────────────────────────────────────────

    /// Store or update a secret record with an explicit id. The material is
    /// sealed under the current key with a fresh generation inside the vault
    /// write lock.
    #[allow(clippy::too_many_arguments)]
    pub fn put_secret_with_id(
        &self,
        id: &str,
        kind: SecretKind,
        provider: &str,
        label: &str,
        identifiers: BTreeMap<String, String>,
        material: &SecretMaterial,
        status: SecretStatus,
    ) -> Result<View, VaultError> {
        if id.trim().is_empty() {
            return Err(VaultError::Unavailable("secret id is required".into()));
        }
        let value = material.expose_for_storage().clone();
        register_material(&value);
        let now = now_ms();
        let vault_id = self.vault_id.clone();
        self.mutate(move |disk, ring| {
            let existing = disk.records.iter().find(|r| r.id == id).cloned();
            let generation = disk.next_gen(id, existing.as_ref().map_or(0, |r| r.generation));
            let aad = record_aad(&vault_id, id, kind.as_str(), generation);
            let sealed = ring.seal_json(&value, &aad)?;
            let record = SecretRecord {
                id: id.to_owned(),
                kind: kind.clone(),
                provider: provider.to_owned(),
                label: label.to_owned(),
                identifiers: identifiers.clone(),
                material: sealed,
                generation,
                status,
                created_at: existing.as_ref().map_or(now, |r| r.created_at),
                updated_at: now,
            };
            if let Some(slot) = disk.records.iter_mut().find(|r| r.id == id) {
                *slot = record.clone();
            } else {
                disk.records.push(record.clone());
            }
            if disk.kill_switch {
                self.append_audit(
                    disk,
                    AuditEntry {
                        at: now,
                        operation: "put_secret".into(),
                        record_id: Some(id.to_owned()),
                        connection_id: None,
                        provider: Some(provider.to_owned()),
                        result: "kill_switch".into(),
                        generation,
                    },
                );
                return Err(VaultError::Unavailable(
                    "Vault is disabled by the kill switch".into(),
                ));
            }
            let connection = disk
                .connections
                .iter()
                .find(|c| c.auth_ref.as_deref() == Some(id))
                .cloned();
            self.append_audit(
                disk,
                AuditEntry {
                    at: now,
                    operation: if existing.is_some() { "update_secret" } else { "put_secret" }.into(),
                    record_id: Some(id.to_owned()),
                    connection_id: None,
                    provider: Some(provider.to_owned()),
                    result: "ok".into(),
                    generation,
                },
            );
            Ok((Self::view_for_record(&record, connection.as_ref()), true))
        })
    }

    pub fn put_secret(
        &self,
        kind: SecretKind,
        provider: &str,
        label: &str,
        identifiers: BTreeMap<String, String>,
        material: &SecretMaterial,
    ) -> Result<View, VaultError> {
        let base = format!(
            "{}-{}",
            provider.to_ascii_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
            &sha256_hex(
                format!(
                    "{}:{}:{}",
                    provider,
                    label,
                    serde_json::to_string(material.expose_for_storage()).unwrap_or_default()
                )
                .as_bytes()
            )[..16]
        );
        self.put_secret_with_id(&base, kind, provider, label, identifiers, material, SecretStatus::Active)
    }

    /// Decrypt a record for an approved boundary (Settings reveal or grant).
    /// Registers every decrypted string leaf in the known-secret registry.
    pub fn reveal_material(&self, id: &str) -> Result<SecretMaterial, VaultError> {
        let vault_id = self.vault_id.clone();
        let _gate = self.lock_vault()?;
        let _file = acquire_file_lock(&self.dir)?;
        let mut disk = self.read_disk()?;
        if disk.kill_switch {
            self.append_audit(
                &mut disk,
                AuditEntry {
                    at: now_ms(),
                    operation: "reveal".into(),
                    record_id: Some(id.to_owned()),
                    connection_id: None,
                    provider: None,
                    result: "kill_switch".into(),
                    generation: 0,
                },
            );
            self.write_disk(&disk)?;
            return Err(VaultError::Unavailable(
                "Vault is disabled by the kill switch".into(),
            ));
        }
        let ring = self.keyring()?;
        let result = self.decrypt_locked(&mut disk, &ring, id, true);
        match &result {
            Ok((record, _, _)) => {
                self.append_audit(
                    &mut disk,
                    AuditEntry {
                        at: now_ms(),
                        operation: "reveal".into(),
                        record_id: Some(id.to_owned()),
                        connection_id: None,
                        provider: Some(record.provider.clone()),
                        result: "ok".into(),
                        generation: record.generation,
                    },
                );
            }
            Err(err) => {
                self.append_audit(
                    &mut disk,
                    AuditEntry {
                        at: now_ms(),
                        operation: "reveal".into(),
                        record_id: Some(id.to_owned()),
                        connection_id: None,
                        provider: None,
                        result: safe_error_code(err),
                        generation: 0,
                    },
                );
            }
        }
        // Always persist: audit and any rewrap/decrypt-side metadata update
        // must be durable even when decryption failed.
        self.write_disk(&disk)?;
        let _ = vault_id;
        result.map(|(_, material, _)| material)
    }

    /// Settings reveal: string value (or JSON text for structured records).
    pub fn reveal(&self, id: &str) -> Result<String, VaultError> {
        let material = self.reveal_material(id)?;
        match material.expose_for_grant() {
            serde_json::Value::String(s) => Ok(s.clone()),
            other => Ok(other.to_string()),
        }
    }

    /// Internal grant/injection access. Same kill-switch/decryption rules as
    /// reveal, but audited under the operation that uses it.
    pub fn material_for_use(
        &self,
        id: &str,
        operation: &str,
        connection_id: Option<&str>,
    ) -> Result<SecretMaterial, VaultError> {
        let _gate = self.lock_vault()?;
        let _file = acquire_file_lock(&self.dir)?;
        let mut disk = self.read_disk()?;
        let op = operation.to_owned();
        if disk.kill_switch {
            self.append_audit(
                &mut disk,
                AuditEntry {
                    at: now_ms(),
                    operation: op,
                    record_id: Some(id.to_owned()),
                    connection_id: connection_id.map(str::to_owned),
                    provider: None,
                    result: "kill_switch".into(),
                    generation: 0,
                },
            );
            self.write_disk(&disk)?;
            return Err(VaultError::Unavailable(
                "Vault is disabled by the kill switch".into(),
            ));
        }
        // A use addressed through a connection must name an existing,
        // enabled connection that actually points at this secret.
        if let Some(cid) = connection_id {
            let connection = disk.connections.iter().find(|c| c.id == cid).cloned();
            let refusal = match connection {
                None => Some("connection not found"),
                Some(conn) if conn.auth_ref.as_deref() != Some(id) => {
                    Some("connection has no secret")
                }
                Some(conn) if conn.status == ConnectionStatus::Disabled => {
                    Some("connection is disabled")
                }
                Some(_) => None,
            };
            if let Some(refusal) = refusal {
                self.append_audit(
                    &mut disk,
                    AuditEntry {
                        at: now_ms(),
                        operation: op,
                        record_id: Some(id.to_owned()),
                        connection_id: Some(cid.to_owned()),
                        provider: None,
                        result: "refused".into(),
                        generation: 0,
                    },
                );
                self.write_disk(&disk)?;
                return Err(VaultError::Unavailable(refusal.into()));
            }
        }
        let ring = self.keyring()?;
        let result = self.decrypt_locked(&mut disk, &ring, id, true);
        let record_meta = disk.records.iter().find(|r| r.id == id).cloned();
        match &result {
            Ok((record, _, _)) => self.append_audit(
                &mut disk,
                AuditEntry {
                    at: now_ms(),
                    operation: op,
                    record_id: Some(id.to_owned()),
                    connection_id: connection_id.map(str::to_owned),
                    provider: Some(record.provider.clone()),
                    result: "ok".into(),
                    generation: record.generation,
                },
            ),
            Err(err) => self.append_audit(
                &mut disk,
                AuditEntry {
                    at: now_ms(),
                    operation: op,
                    record_id: Some(id.to_owned()),
                    connection_id: connection_id.map(str::to_owned),
                    provider: record_meta.as_ref().map(|r| r.provider.clone()),
                    result: safe_error_code(err),
                    generation: record_meta.as_ref().map_or(0, |r| r.generation),
                },
            ),
        }
        self.write_disk(&disk)?;
        result.map(|(_, material, _)| material)
    }

    pub fn delete_secret(&self, id: &str) -> Result<bool, VaultError> {
        let id_owned = id.to_owned();
        self.mutate(move |disk, _ring| {
            let before = disk.records.len();
            disk.records.retain(|r| r.id != id_owned);
            if disk.records.len() == before {
                return Ok((false, false));
            }
            // Connections pointing at a removed secret can no longer
            // authenticate: keep their metadata as needs_reconnect, drop
            // auth_ref? The reference is metadata; mark status instead.
            for conn in &mut disk.connections {
                if conn.auth_ref.as_deref() == Some(id_owned.as_str()) {
                    conn.status = ConnectionStatus::NeedsReconnect;
                    conn.updated_at = now_ms();
                }
            }
            self.append_audit(
                disk,
                AuditEntry {
                    at: now_ms(),
                    operation: "delete_secret".into(),
                    record_id: Some(id_owned),
                    connection_id: None,
                    provider: None,
                    result: "ok".into(),
                    generation: 0,
                },
            );
            Ok((true, true))
        })
    }

    pub fn list_secret_views(&self) -> Result<Vec<View>, VaultError> {
        self.read_locked(|disk, _ring| {
            let views = disk
                .records
                .iter()
                .map(|record| {
                    let connection = disk
                        .connections
                        .iter()
                        .find(|c| c.auth_ref.as_deref() == Some(record.id.as_str()));
                    Self::view_for_record(record, connection)
                })
                .collect();
            Ok((views, false))
        })
    }

    pub fn list_views(&self) -> Result<Vec<View>, VaultError> {
        self.list_secret_views()
    }

    pub fn record(&self, id: &str) -> Result<Option<SecretRecord>, VaultError> {
        self.read_locked(|disk, _ring| {
            Ok((disk.records.iter().find(|r| r.id == id).cloned(), false))
        })
    }

    // ── connections ─────────────────────────────────────────────────────────

    pub fn put_connection(&self, connection: Connection) -> Result<Connection, VaultError> {
        let now = now_ms();
        self.mutate(move |disk, _ring| {
            let existing = disk
                .connections
                .iter()
                .find(|c| c.id == connection.id)
                .cloned();
            let id = connection.id.clone();
            let generation = disk.next_gen(&id, existing.as_ref().map_or(0, |c| c.generation));
            let saved = Connection {
                generation,
                created_at: existing.as_ref().map_or(now, |c| c.created_at),
                updated_at: now,
                ..connection
            };
            if let Some(slot) = disk.connections.iter_mut().find(|c| c.id == id) {
                *slot = saved.clone();
            } else {
                disk.connections.push(saved.clone());
            }
            self.append_audit(
                disk,
                AuditEntry {
                    at: now,
                    operation: "put_connection".into(),
                    record_id: saved.auth_ref.clone(),
                    connection_id: Some(saved.id.clone()),
                    provider: Some(saved.service.clone()),
                    result: "ok".into(),
                    generation,
                },
            );
            Ok((saved, true))
        })
    }

    pub fn get_connection(&self, id: &str) -> Result<Option<Connection>, VaultError> {
        self.read_locked(|disk, _ring| {
            Ok((disk.connections.iter().find(|c| c.id == id).cloned(), false))
        })
    }

    pub fn list_connections(&self) -> Result<Vec<Connection>, VaultError> {
        self.read_locked(|disk, _ring| Ok((disk.connections.clone(), false)))
    }

    pub fn connection_views(&self) -> Result<Vec<View>, VaultError> {
        self.read_locked(|disk, _ring| {
            let views = disk
                .connections
                .iter()
                .map(|conn| View {
                    id: conn.id.clone(),
                    kind: conn.kind.as_str().to_owned(),
                    service: conn.service.clone(),
                    account_label: conn.account_label.clone(),
                    identifiers: BTreeMap::new(),
                    allowed_endpoints: conn.allowed_endpoints.clone(),
                    allowed_devices: conn.allowed_devices.clone(),
                    allowed_consumers: conn
                        .allowed_consumers
                        .iter()
                        .filter(|v| !v.starts_with("header:"))
                        .cloned()
                        .collect(),
                    header_keys: conn
                        .allowed_consumers
                        .iter()
                        .filter_map(|v| v.strip_prefix("header:").map(str::to_owned))
                        .collect(),
                    status: conn.status.as_str().to_owned(),
                    generation: conn.generation,
                    created_at: conn.created_at,
                    updated_at: conn.updated_at,
                    ..View::default()
                })
                .collect();
            Ok((views, false))
        })
    }

    pub fn delete_connection(&self, id: &str) -> Result<bool, VaultError> {
        let id_owned = id.to_owned();
        self.mutate(move |disk, _ring| {
            let before = disk.connections.len();
            disk.connections.retain(|c| c.id != id_owned);
            if disk.connections.len() == before {
                return Ok((false, false));
            }
            self.append_audit(
                disk,
                AuditEntry {
                    at: now_ms(),
                    operation: "delete_connection".into(),
                    record_id: None,
                    connection_id: Some(id_owned),
                    provider: None,
                    result: "ok".into(),
                    generation: 0,
                },
            );
            Ok((true, true))
        })
    }

    /// Issue a short-lived host grant for a connection. This is the only
    /// generic material accessor; callers inside the engine use it at the
    /// gateway/injection boundary, never plugins or agents directly.
    pub fn grant(
        &self,
        connection_id: &str,
        action: &str,
        ttl_ms: i64,
    ) -> Result<Grant, VaultError> {
        let connection = self
            .get_connection(connection_id)?
            .ok_or_else(|| VaultError::Unavailable("connection not found".into()))?;
        if connection.status == ConnectionStatus::Disabled {
            return Err(VaultError::Unavailable("connection is disabled".into()));
        }
        let auth_ref = connection
            .auth_ref
            .clone()
            .ok_or_else(|| VaultError::Unavailable("connection has no secret".into()))?;
        let material = self.material_for_use(&auth_ref, action, Some(connection_id))?;
        let value = material.expose_for_grant().clone();
        let expires_at = now_ms() + ttl_ms.max(1);
        let mut grant = match value {
            serde_json::Value::String(access_token) => {
                let token_type = "Bearer".to_owned();
                Grant::oauth(
                    connection_id,
                    connection.service.clone(),
                    action,
                    expires_at,
                    access_token,
                    token_type,
                )
            }
            serde_json::Value::Object(map) => {
                if let Some(headers) = map.get("headers").and_then(|v| v.as_object()) {
                    let headers = headers
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
                        .collect::<BTreeMap<_, _>>();
                    let mut g = Grant::headers(
                        connection_id,
                        connection.service.clone(),
                        action,
                        expires_at,
                        headers,
                    );
                    g.generation = connection.generation;
                    g
                } else {
                    let access = map
                        .get("accessToken")
                        .or_else(|| map.get("access_token"))
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned();
                    if !access.is_empty() {
                        let token_type = map
                            .get("tokenType")
                            .or_else(|| map.get("token_type"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("Bearer")
                            .to_owned();
                        let mut g = Grant::oauth(
                            connection_id,
                            connection.service.clone(),
                            action,
                            expires_at,
                            access,
                            token_type,
                        );
                        g.generation = connection.generation;
                        g
                    } else {
                        let mut headers = BTreeMap::new();
                        for (k, v) in &map {
                            if let Some(v) = v.as_str() {
                                headers.insert(k.clone(), v.to_owned());
                            }
                        }
                        let mut g = Grant::headers(
                            connection_id,
                            connection.service.clone(),
                            action,
                            expires_at,
                            headers,
                        );
                        g.generation = connection.generation;
                        g
                    }
                }
            }
            _ => return Err(VaultError::Unavailable("secret material shape is unusable".into())),
        };
        if grant.generation == 0 {
            grant.generation = connection.generation;
        }
        Ok(grant)
    }

    // ── kill switch / audit / status ────────────────────────────────────────

    pub fn kill_switch_enabled(&self) -> Result<bool, VaultError> {
        self.read_locked(|disk, _ring| {
            let killed = disk.kill_switch || self.dir.join(KILL_SWITCH_FILE).exists();
            Ok((killed, false))
        })
    }

    pub fn set_kill_switch(&self, enabled: bool) -> Result<(), VaultError> {
        self.mutate(move |disk, _ring| {
            disk.kill_switch = enabled;
            self.append_audit(
                disk,
                AuditEntry {
                    at: now_ms(),
                    operation: if enabled { "kill_switch_on" } else { "kill_switch_off" }.into(),
                    record_id: None,
                    connection_id: None,
                    provider: None,
                    result: "ok".into(),
                    generation: 0,
                },
            );
            Ok(((), true))
        })
    }

    pub fn audit(&self) -> Result<Vec<AuditEntry>, VaultError> {
        self.read_locked(|disk, _ring| Ok((disk.audit.clone(), false)))
    }

    pub fn status(&self) -> Result<VaultStatus, VaultError> {
        let disk = self.read_disk()?;
        let killed = disk.kill_switch || self.dir.join(KILL_SWITCH_FILE).exists();
        Ok(VaultStatus {
            vault_id: self.vault_id.clone(),
            storage: match self.storage_kind() {
                KeyStorageKind::OsSecureStore => "os_secure_store".into(),
                KeyStorageKind::OwnerOnlyFile => "owner_only_file".into(),
            },
            using_key_file: self.using_key_file(),
            notice: self.security_notice(),
            kill_switch: killed,
            records: disk.records.len(),
            connections: disk.connections.len(),
        })
    }
}

fn register_material(value: &serde_json::Value) {
    let registry = crate::secret_redaction::KnownSecretRegistry::global();
    registry.register_json_strings(value);
}

fn load_keyring(provider: &dyn KeyProvider) -> Result<Keyring, VaultError> {
    let current = provider.load_current()?;
    let previous = provider.load_previous()?;
    Ok(Keyring::from_bytes(current, previous))
}

fn safe_error_code(err: &VaultError) -> String {
    match err {
        VaultError::UnknownKey { kid } => format!("unknown_key:{kid}"),
        VaultError::Unavailable(_) => "unavailable".into(),
        VaultError::UnrecognizedEnvelope => "unrecognized_envelope".into(),
        VaultError::InvalidKey(_) => "invalid_key".into(),
        VaultError::Encrypt => "encrypt_failed".into(),
        VaultError::Authentication => "authentication_failed".into(),
        VaultError::KeyProvider(_) => "key_provider_failed".into(),
        VaultError::Io(_) => "io_error".into(),
    }
}

/// OS secure-store provider. On macOS this is the login Keychain via the
/// `security` command (`security -i` keeps the key off argv); on Linux the
/// Secret Service via `secret-tool`; on Windows the key is protected with
/// user-scoped DPAPI (`CryptProtectData` / `CryptUnprotectData`) and kept as a
/// ciphertext blob in the vault directory. They return `VaultError::Unavailable`
/// when the store is missing/locked so [`FallbackKeyProvider`] can use the
/// owner-only key file and Settings can show the notice. Other platforms
/// currently report unavailable and use the fallback.
fn platform_key_provider(dir: &Path) -> Box<dyn KeyProvider> {
    let account = sha256_hex(dir.to_string_lossy().as_bytes());
    #[cfg(target_os = "macos")]
    {
        if is_temporary_vault_dir(dir) {
            Box::new(TemporaryVaultDirProvider)
        } else {
            Box::new(MacKeychainProvider::new(account))
        }
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxSecretServiceProvider::new(account))
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsDpapiProvider::new(dir, account))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = account;
        Box::new(UnavailableOsProvider)
    }
}

struct UnavailableOsProvider;

impl KeyProvider for UnavailableOsProvider {
    fn load_current(&self) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
        Err(VaultError::Unavailable(
            "no OS secure store provider on this platform".into(),
        ))
    }
    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OsSecureStore
    }
}

const OS_SERVICE: &str = "com.crosspond.local-vault";

fn decode_provider_key(raw: &str) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
    use base64::Engine as _;
    let trimmed = raw.trim();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed))
        .or_else(|_| {
            if trimmed.len() == super::crypto::KEY_LEN * 2 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
                (0..trimmed.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&trimmed[i..i + 2], 16))
                    .collect::<Result<Vec<u8>, _>>()
            } else {
                Ok(Vec::new())
            }
        })
        .map_err(|_| VaultError::KeyProvider("OS key entry is not valid base64".into()))?;
    if bytes.len() != super::crypto::KEY_LEN {
        return Err(VaultError::KeyProvider(format!(
            "OS key entry must decode to {} bytes",
            super::crypto::KEY_LEN
        )));
    }
    let mut key = [0u8; super::crypto::KEY_LEN];
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn encode_provider_key(key: &[u8; super::crypto::KEY_LEN]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key)
}

fn random_provider_key() -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut key = [0u8; super::crypto::KEY_LEN];
    SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| VaultError::Unavailable("OS random source failed".into()))?;
    Ok(key)
}

#[cfg(target_os = "macos")]
const SECURITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Temporary data directories (unit/integration tests, e2e scratch homes) must
/// never read or create items in the user's real login Keychain.
#[cfg(target_os = "macos")]
fn is_temporary_vault_dir(dir: &Path) -> bool {
    let canonical_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let roots = [
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/private/tmp"),
    ];
    roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| canonical_dir.starts_with(root))
}

#[cfg(target_os = "macos")]
struct TemporaryVaultDirProvider;

#[cfg(target_os = "macos")]
impl KeyProvider for TemporaryVaultDirProvider {
    fn load_current(&self) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
        Err(VaultError::Unavailable(
            "temporary Local Vault data directory uses owner-only key file".into(),
        ))
    }

    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OsSecureStore
    }
}

/// Run `security` with a bounded wait so a Keychain prompt cannot block the
/// engine forever. Only stdout is captured; the secret for `security -i` is
/// written to stdin, never argv.
#[cfg(target_os = "macos")]
fn run_security(
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<(std::process::ExitStatus, Vec<u8>), VaultError> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("security")
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| VaultError::Unavailable(format!("Keychain unavailable: {err}")))?;
    if let Some(input) = stdin {
        if let Some(mut writer) = child.stdin.take() {
            if let Err(err) = writer.write_all(input) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VaultError::Unavailable(format!(
                    "Keychain write failed: {err}"
                )));
            }
        }
    }
    let stdout = child.stdout.take();
    let reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout {
            std::io::Read::read_to_end(&mut out, &mut buf)?;
        }
        Ok(buf)
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= SECURITY_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Err(VaultError::Unavailable(
                        "macOS Keychain command timed out".into(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(VaultError::Unavailable(format!(
                    "Keychain wait failed: {err}"
                )));
            }
        }
    };
    let output = reader
        .join()
        .map_err(|_| VaultError::Unavailable("Keychain output reader failed".into()))?
        .map_err(|err| VaultError::Unavailable(format!("Keychain output failed: {err}")))?;
    Ok((status, output))
}

/// Without a default login keychain `security find-generic-password` reports
/// "not found" and `security -i add-generic-password` triggers SecurityAgent's
/// "Keychain Not Found" dialog. Probe first and fall back to the owner-only
/// key file instead.
#[cfg(target_os = "macos")]
fn ensure_default_login_keychain() -> Result<(), VaultError> {
    let (status, stdout) = run_security(&["default-keychain"], None)?;
    if !status.success() {
        return Err(VaultError::Unavailable(
            "no default macOS login keychain is available".into(),
        ));
    }
    let raw = String::from_utf8_lossy(&stdout);
    let path = raw.trim().trim_matches('"');
    if path.is_empty() || !Path::new(path).is_file() {
        return Err(VaultError::Unavailable(
            "default macOS login keychain path is missing".into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
struct MacKeychainProvider {
    account: String,
}

#[cfg(target_os = "macos")]
impl MacKeychainProvider {
    fn new(account: String) -> Self {
        Self { account }
    }

    fn service(for_previous: bool) -> &'static str {
        if for_previous {
            "com.crosspond.local-vault.previous"
        } else {
            OS_SERVICE
        }
    }

    fn lookup(&self, previous: bool) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        ensure_default_login_keychain()?;
        let (status, stdout) = run_security(
            &[
                "find-generic-password",
                "-s",
                Self::service(previous),
                "-a",
                &self.account,
                "-w",
            ],
            None,
        )?;
        if status.success() {
            let raw = String::from_utf8_lossy(&stdout);
            return decode_provider_key(&raw).map(Some);
        }
        if status.code() == Some(44) {
            return Ok(None);
        }
        Err(VaultError::Unavailable(
            "macOS Keychain is locked or unavailable".into(),
        ))
    }

    fn store(&self, previous: bool, key: &[u8; super::crypto::KEY_LEN]) -> Result<(), VaultError> {
        ensure_default_login_keychain()?;
        let encoded = encode_provider_key(key);
        // Secret goes on stdin to `security -i`, never argv.
        let script = format!(
            "add-generic-password -s {} -a {} -w {} -U\n",
            Self::service(previous),
            self.account,
            encoded
        );
        let (status, _) = run_security(&["-i"], Some(script.as_bytes()))?;
        if status.success() {
            Ok(())
        } else {
            Err(VaultError::Unavailable("Keychain write failed".into()))
        }
    }
}

#[cfg(target_os = "macos")]
impl KeyProvider for MacKeychainProvider {
    fn load_current(&self) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
        if let Some(key) = self.lookup(false)? {
            return Ok(key);
        }
        let key = random_provider_key()?;
        self.store(false, &key)?;
        // Read back: another process may have raced the add (`-U` updates, but
        // convergence on the item actually stored is required).
        self.lookup(false)?
            .ok_or_else(|| VaultError::Unavailable("Keychain item missing after write".into()))
    }

    fn load_previous(&self) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        self.lookup(true)
    }

    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OsSecureStore
    }
}

#[cfg(target_os = "linux")]
struct LinuxSecretServiceProvider {
    account: String,
}

#[cfg(target_os = "linux")]
impl LinuxSecretServiceProvider {
    fn new(account: String) -> Self {
        Self { account }
    }

    fn service(for_previous: bool) -> &'static str {
        if for_previous {
            "com.crosspond.local-vault.previous"
        } else {
            OS_SERVICE
        }
    }

    fn lookup(&self, previous: bool) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        let output = std::process::Command::new("secret-tool")
            .args([
                "lookup",
                "service",
                Self::service(previous),
                "account",
                &self.account,
            ])
            .output()
            .map_err(|err| VaultError::Unavailable(format!("Secret Service unavailable: {err}")))?;
        if output.status.success() {
            let raw = String::from_utf8_lossy(&output.stdout);
            return decode_provider_key(&raw).map(Some);
        }
        if output.stdout.is_empty() {
            return Ok(None);
        }
        Err(VaultError::Unavailable(
            "Linux Secret Service is locked or unavailable".into(),
        ))
    }

    fn store(&self, previous: bool, key: &[u8; super::crypto::KEY_LEN]) -> Result<(), VaultError> {
        use std::io::Write as _;
        let mut child = std::process::Command::new("secret-tool")
            .args([
                "store",
                &format!("--label=Crosspond Local Vault {}", Self::service(previous)),
                "service",
                Self::service(previous),
                "account",
                &self.account,
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|err| VaultError::Unavailable(format!("Secret Service unavailable: {err}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(encode_provider_key(key).as_bytes());
            let _ = stdin.write_all(b"\n");
        }
        let status = child
            .wait()
            .map_err(|_| VaultError::Unavailable("Secret Service write failed".into()))?;
        if status.success() {
            Ok(())
        } else {
            Err(VaultError::Unavailable("Secret Service write failed".into()))
        }
    }
}

#[cfg(target_os = "linux")]
impl KeyProvider for LinuxSecretServiceProvider {
    fn load_current(&self) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
        if let Some(key) = self.lookup(false)? {
            return Ok(key);
        }
        let key = random_provider_key()?;
        self.store(false, &key)?;
        self.lookup(false)?
            .ok_or_else(|| VaultError::Unavailable("Secret Service item missing after write".into()))
    }

    fn load_previous(&self) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        self.lookup(true)
    }

    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OsSecureStore
    }
}

/// Windows DPAPI provider. The 32-byte key is encrypted with the current
/// Windows user's DPAPI credentials (the same security boundary as the login
/// Keychain) and written as a ciphertext blob in the vault directory. Missing
/// blobs are created atomically; a failed protect means DPAPI is unavailable
/// and lets [`FallbackKeyProvider`] fall back to the owner-only key file. A
/// present blob that cannot be unprotected is an error (never silently
/// replaced with a weaker key).
#[cfg(target_os = "windows")]
const DPAPI_KEY_FILE: &str = "key.dpapi";
#[cfg(target_os = "windows")]
const DPAPI_PREVIOUS_KEY_FILE: &str = "key.dpapi.previous";

#[cfg(target_os = "windows")]
struct WindowsDpapiProvider {
    current_path: PathBuf,
    previous_path: PathBuf,
    entropy: Vec<u8>,
}

#[cfg(target_os = "windows")]
impl WindowsDpapiProvider {
    fn new(dir: &Path, account: String) -> Self {
        let entropy = format!("{OS_SERVICE}|{account}|local-vault-key").into_bytes();
        Self {
            current_path: dir.join(DPAPI_KEY_FILE),
            previous_path: dir.join(DPAPI_PREVIOUS_KEY_FILE),
            entropy,
        }
    }

    fn lookup(&self, previous: bool) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        let path = if previous {
            &self.previous_path
        } else {
            &self.current_path
        };
        match fs::metadata(path) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(VaultError::InvalidKey(format!(
                        "DPAPI key path {} is not a regular file",
                        path.display()
                    )));
                }
                let blob = fs::read(path)?;
                dpapi_unprotect_key(&self.entropy, &blob).map(Some)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(VaultError::Io(err)),
        }
    }
}

#[cfg(target_os = "windows")]
impl KeyProvider for WindowsDpapiProvider {
    fn load_current(&self) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
        if let Some(key) = self.lookup(false)? {
            return Ok(key);
        }
        let key = random_provider_key()?;
        let blob = dpapi_protect_key(&self.entropy, &key)?;
        write_dpapi_blob_atomic(&self.current_path, &blob)?;
        // Read back: another process may have raced the create, so converge
        // on the blob that is actually in place.
        self.lookup(false)?.ok_or_else(|| {
            VaultError::Unavailable("DPAPI key entry missing after write".into())
        })
    }

    fn load_previous(&self) -> Result<Option<[u8; super::crypto::KEY_LEN]>, VaultError> {
        self.lookup(true)
    }

    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OsSecureStore
    }
}

#[cfg(target_os = "windows")]
fn dpapi_protect_key(
    entropy: &[u8],
    key: &[u8; super::crypto::KEY_LEN],
) -> Result<Vec<u8>, VaultError> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let mut input = CRYPT_INTEGER_BLOB {
        cbData: key.len() as u32,
        pbData: key.as_ptr() as *mut u8,
    };
    let mut entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(entropy.len())
            .map_err(|_| VaultError::InvalidKey("DPAPI entropy too large".into()))?,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: all input pointers stay alive across the call; DPAPI allocates
    // `output.pbData`, which is copied out and freed with LocalFree below.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            &entropy_blob,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(VaultError::Unavailable(format!(
            "Windows DPAPI unavailable (CryptProtectData failed: error {code})"
        )));
    }
    let protected = if output.cbData == 0 || output.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: DPAPI returned a non-null buffer of `output.cbData` bytes.
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec()
    };
    if !output.pbData.is_null() {
        // SAFETY: `output.pbData` was allocated by CryptProtectData.
        unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    }
    if protected.is_empty() {
        return Err(VaultError::Unavailable(
            "Windows DPAPI returned an empty protected key".into(),
        ));
    }
    Ok(protected)
}

#[cfg(target_os = "windows")]
fn dpapi_unprotect_key(
    entropy: &[u8],
    blob: &[u8],
) -> Result<[u8; super::crypto::KEY_LEN], VaultError> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    if blob.is_empty() {
        return Err(VaultError::InvalidKey(
            "DPAPI-protected key file is empty".into(),
        ));
    }
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(blob.len())
            .map_err(|_| VaultError::InvalidKey("DPAPI-protected key blob too large".into()))?,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(entropy.len())
            .map_err(|_| VaultError::InvalidKey("DPAPI entropy too large".into()))?,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: all input pointers stay alive across the call; DPAPI allocates
    // `output.pbData`, which is copied out and freed with LocalFree below.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy_blob,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(VaultError::InvalidKey(format!(
            "Windows DPAPI could not unprotect the Local Vault key (error {code})"
        )));
    }
    let mut decrypted = if output.cbData == 0 || output.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: DPAPI returned a non-null buffer of `output.cbData` bytes.
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec()
    };
    if !output.pbData.is_null() {
        // SAFETY: `output.pbData` was allocated by CryptUnprotectData.
        unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    }
    let result = if decrypted.len() == super::crypto::KEY_LEN {
        let mut key = [0u8; super::crypto::KEY_LEN];
        key.copy_from_slice(&decrypted);
        Ok(key)
    } else {
        Err(VaultError::InvalidKey(format!(
            "DPAPI-protected key must decrypt to {} bytes, got {}",
            super::crypto::KEY_LEN,
            decrypted.len()
        )))
    };
    zeroize_bytes(&mut decrypted);
    result
}

#[cfg(target_os = "windows")]
fn write_dpapi_blob_atomic(target: &Path, blob: &[u8]) -> Result<(), VaultError> {
    use ring::rand::{SecureRandom as _, SystemRandom};

    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    create_owner_only_dir(parent)?;
    let mut nonce = [0u8; 8];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| VaultError::Unavailable("OS random source failed".into()))?;
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("key.dpapi"),
        std::process::id(),
        suffix
    ));
    let result = (|| -> Result<(), VaultError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options.open(&temp)?;
        file.write_all(blob)?;
        file.sync_all()?;
        drop(file);
        match fs::hard_link(&temp, target) {
            Ok(()) => {
                let _ = fs::remove_file(&temp);
                sync_dir(parent)?;
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another writer linked its blob first; keep theirs.
                let _ = fs::remove_file(&temp);
                sync_dir(parent)?;
                Ok(())
            }
            Err(err) => {
                let _ = fs::remove_file(&temp);
                Err(VaultError::Io(err))
            }
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(target_os = "windows")]
fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_vault::{KEY_LEN, MemoryKeyProvider};

    fn vault(dir: &Path) -> LocalVault {
        let provider = Arc::new(MemoryKeyProvider::new([11u8; KEY_LEN]));
        LocalVault::with_provider(dir, provider).unwrap()
    }

    #[test]
    fn secrets_seal_on_disk_and_reveal_registers_for_redaction() {
        crate::secret_redaction::KnownSecretRegistry::global().clear();
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let material = SecretMaterial::from_secret("sk-vault-super-secret-1234");
        let view = vault
            .put_secret_with_id(
                "api-key-1",
                SecretKind::ApiKey,
                "openai",
                "Work key",
                BTreeMap::from([("suffix".into(), "1234".into())]),
                &material,
                SecretStatus::Active,
            )
            .unwrap();
        assert_eq!(view.kind, "api_key");
        assert_eq!(view.generation, 1);
        let raw = fs::read_to_string(vault.store_path()).unwrap();
        assert!(!raw.contains("sk-vault-super-secret-1234"));
        assert!(raw.contains("v2."));
        assert_eq!(vault.reveal("api-key-1").unwrap(), "sk-vault-super-secret-1234");
        let redacted = crate::secret_redaction::KnownSecretRegistry::global()
            .redact_output("tool said sk-vault-super-secret-1234!");
        assert!(!redacted.contains("sk-vault-super-secret-1234"), "{redacted}");
        assert!(redacted.contains("[redacted]"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(vault.store_path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let debug = format!("{vault:?}");
        assert!(!debug.contains("sk-vault-super-secret-1234"));
    }

    #[test]
    fn generations_never_repeat_after_delete_and_recreate() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let material = SecretMaterial::from_secret("first-secret-value");
        let v1 = vault
            .put_secret_with_id(
                "r",
                SecretKind::Password,
                "svc",
                "R",
                BTreeMap::new(),
                &material,
                SecretStatus::Active,
            )
            .unwrap();
        assert_eq!(v1.generation, 1);
        assert!(vault.delete_secret("r").unwrap());
        let v2 = vault
            .put_secret_with_id(
                "r",
                SecretKind::Password,
                "svc",
                "R",
                BTreeMap::new(),
                &SecretMaterial::from_secret("second-secret-value"),
                SecretStatus::Active,
            )
            .unwrap();
        assert_eq!(v2.generation, 2);
    }

    #[test]
    fn kill_switch_blocks_decrypt_but_keeps_metadata_listable() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault
            .put_secret_with_id(
                "k",
                SecretKind::ApiKey,
                "p",
                "L",
                BTreeMap::new(),
                &SecretMaterial::from_secret("kill-switch-secret"),
                SecretStatus::Active,
            )
            .unwrap();
        vault.set_kill_switch(true).unwrap();
        assert!(vault.kill_switch_enabled().unwrap());
        assert!(vault.reveal("k").is_err());
        assert_eq!(vault.list_views().unwrap().len(), 1);
        assert!(vault.status().unwrap().kill_switch);
        vault.set_kill_switch(false).unwrap();
        assert_eq!(vault.reveal("k").unwrap(), "kill-switch-secret");
    }

    #[test]
    fn audit_contains_operation_and_no_secret_value() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let secret = "audit-secret-value-9999";
        vault
            .put_secret_with_id(
                "a",
                SecretKind::ApiKey,
                "p",
                "L",
                BTreeMap::new(),
                &SecretMaterial::from_secret(secret),
                SecretStatus::Active,
            )
            .unwrap();
        vault.reveal("a").unwrap();
        let log = fs::read_to_string(dir.path().join("vault").join(AUDIT_FILE)).unwrap();
        assert!(log.contains("put_secret"));
        assert!(log.contains("reveal"));
        assert!(!log.contains(secret), "{log}");
        for entry in vault.audit().unwrap() {
            assert!(!format!("{entry:?}").contains(secret));
        }
    }

    #[test]
    fn read_disk_trims_preexisting_audit_entries_over_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let mut disk = DiskStore::empty(vault.vault_id());
        for i in 0..(AUDIT_CAP + 5) {
            disk.audit.push(AuditEntry {
                at: i as i64,
                operation: format!("op-{i}"),
                record_id: None,
                connection_id: None,
                provider: None,
                result: "ok".into(),
                generation: 0,
            });
        }
        vault.write_disk(&disk).unwrap();
        let read = vault.read_disk().unwrap();
        assert_eq!(read.audit.len(), AUDIT_CAP);
        assert_eq!(read.audit.first().unwrap().operation, "op-5");
        assert_eq!(
            read.audit.last().unwrap().operation,
            format!("op-{}", AUDIT_CAP + 4)
        );
        let audit = vault.audit().unwrap();
        assert_eq!(audit.len(), AUDIT_CAP);
        assert_eq!(audit.first().unwrap().operation, "op-5");
    }

    #[test]
    fn connection_grant_uses_sealed_headers_without_leaking_debug() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let mut headers = BTreeMap::new();
        headers.insert("X-Api-Key".to_owned(), "header-secret-value".to_owned());
        let material = SecretMaterial::from(headers);
        vault
            .put_secret_with_id(
                "mcp:linear:credentials",
                SecretKind::Headers,
                "mcp",
                "Linear",
                BTreeMap::new(),
                &material,
                SecretStatus::Active,
            )
            .unwrap();
        vault
            .put_connection(Connection {
                id: "mcp:linear".into(),
                kind: ConnectionKind::Mcp,
                service: "linear".into(),
                allowed_endpoints: vec!["https://mcp.linear.app".into()],
                auth_ref: Some("mcp:linear:credentials".into()),
                scopes: Vec::new(),
                account_label: None,
                allowed_devices: Vec::new(),
                allowed_consumers: Vec::new(),
                status: ConnectionStatus::Connected,
                generation: 0,
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        let grant = vault.grant("mcp:linear", "call_tool", 60_000).unwrap();
        assert_eq!(grant.header_names(), vec!["X-Api-Key"]);
        let debug = format!("{grant:?}");
        assert!(!debug.contains("header-secret-value"));
        match grant.material {
            GrantMaterial::Headers(headers) => {
                assert_eq!(
                    headers.get("X-Api-Key").unwrap().as_str(),
                    Some("header-secret-value")
                );
            }
            _ => panic!("expected headers"),
        }
    }

    #[test]
    fn deleting_a_connection_keeps_its_sealed_secret_and_audits_it() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault
            .put_secret_with_id(
                "provider:pi:openrouter:1",
                SecretKind::ApiKey,
                "openrouter",
                "OpenRouter",
                BTreeMap::new(),
                &SecretMaterial::from_secret("sk-openrouter-secret"),
                SecretStatus::Active,
            )
            .unwrap();
        vault
            .put_connection(Connection {
                id: "provider:pi:openrouter:1".into(),
                kind: ConnectionKind::Provider,
                service: "openrouter".into(),
                allowed_endpoints: Vec::new(),
                auth_ref: Some("provider:pi:openrouter:1".into()),
                scopes: Vec::new(),
                account_label: Some("work".into()),
                allowed_devices: Vec::new(),
                allowed_consumers: Vec::new(),
                status: ConnectionStatus::Connected,
                generation: 0,
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        assert!(vault.delete_connection("provider:pi:openrouter:1").unwrap());
        assert!(!vault.delete_connection("provider:pi:openrouter:1").unwrap());
        assert!(vault.list_connections().unwrap().is_empty());
        assert_eq!(
            vault.reveal("provider:pi:openrouter:1").unwrap(),
            "sk-openrouter-secret"
        );
        let audit = vault.audit().unwrap();
        assert!(audit.iter().any(|e| e.operation == "delete_connection"
            && e.connection_id.as_deref() == Some("provider:pi:openrouter:1")));
        assert!(!format!("{audit:?}").contains("sk-openrouter-secret"));
    }

    #[test]
    fn fallback_provider_reports_key_file_notice_through_status() {
        struct Down;
        impl KeyProvider for Down {
            fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
                Err(VaultError::Unavailable("no store".into()))
            }
            fn storage_kind(&self) -> KeyStorageKind {
                KeyStorageKind::OsSecureStore
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let fallback = FileKeyProvider::new(vault_key_path(dir.path()));
        let provider = Arc::new(FallbackKeyProvider::new(Box::new(Down), fallback));
        let vault = LocalVault::with_provider(dir.path(), provider).unwrap();
        assert!(vault.using_key_file());
        assert_eq!(vault.security_notice().as_deref(), Some(INSECURE_KEY_FILE_NOTICE));
        let status = vault.status().unwrap();
        assert!(status.using_key_file);
        assert_eq!(status.notice.as_deref(), Some(INSECURE_KEY_FILE_NOTICE));
        assert_eq!(status.storage, "owner_only_file");
    }

    #[cfg(target_os = "macos")]
    const VAULT_TEST_CHILD_ENV: &str = "ZERON_LOCAL_VAULT_TEST_CHILD";

    #[cfg(target_os = "macos")]
    fn write_fake_security(root: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let path = bin.join("security");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(target_os = "macos")]
    const MISSING_DEFAULT_KEYCHAIN_SCRIPT: &str = r#"
printf '%s\n' "$*" >> "$FAKE_SECURITY_LOG"
case "$1" in
  default-keychain)
    echo 'security: SecKeychainCopyDefault: A default keychain could not be found.' >&2
    exit 1
    ;;
  find-generic-password)
    echo 'security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.' >&2
    exit 44
    ;;
  -i)
    cat >/dev/null
    exit 1
    ;;
esac
exit 1
"#;

    #[cfg(target_os = "macos")]
    fn run_vault_child(test_name: &str, envs: &[(&str, String)]) -> std::process::Output {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(format!("local_vault::store::tests::{test_name}"))
            .arg("--exact")
            .arg("--nocapture")
            .env(VAULT_TEST_CHILD_ENV, "1");
        for (key, value) in envs {
            cmd.env(key, value);
        }
        cmd.output().unwrap()
    }

    #[cfg(target_os = "macos")]
    fn child_output(output: &std::process::Output) -> String {
        format!(
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_temp_data_dir_uses_file_key_provider_without_contacting_security() {
        if std::env::var_os(VAULT_TEST_CHILD_ENV).is_some() {
            let data = PathBuf::from(std::env::var("ZERON_VAULT_TEST_DATA_DIR").unwrap());
            let vault = LocalVault::open(&data).unwrap();
            assert!(vault.using_key_file());
            assert_eq!(vault.storage_kind(), KeyStorageKind::OwnerOnlyFile);
            let status = vault.status().unwrap();
            assert!(status.using_key_file);
            assert_eq!(status.storage, "owner_only_file");
            assert!(vault_key_path(&data).exists());
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("security.log");
        let bin = write_fake_security(root.path(), MISSING_DEFAULT_KEYCHAIN_SCRIPT);
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let data = root.path().join("data");
        let output = run_vault_child(
            "macos_temp_data_dir_uses_file_key_provider_without_contacting_security",
            &[
                ("FAKE_SECURITY_LOG", log.display().to_string()),
                ("ZERON_VAULT_TEST_DATA_DIR", data.display().to_string()),
                ("HOME", home.display().to_string()),
                (
                    "PATH",
                    format!(
                        "{}:{}",
                        bin.display(),
                        std::env::var("PATH").unwrap_or_default()
                    ),
                ),
            ],
        );
        assert!(
            output.status.success(),
            "child failed: {}",
            child_output(&output)
        );
        let calls = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            calls.trim().is_empty(),
            "temporary data dir must not invoke security: {calls}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_provider_refuses_without_default_login_keychain() {
        if std::env::var_os(VAULT_TEST_CHILD_ENV).is_some() {
            let provider = MacKeychainProvider::new("test-account".into());
            let current = provider.load_current().unwrap_err();
            assert!(current.is_unavailable(), "{current:?}");
            let previous = provider.load_previous().unwrap_err();
            assert!(previous.is_unavailable(), "{previous:?}");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("security.log");
        let bin = write_fake_security(root.path(), MISSING_DEFAULT_KEYCHAIN_SCRIPT);
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let output = run_vault_child(
            "macos_keychain_provider_refuses_without_default_login_keychain",
            &[
                ("FAKE_SECURITY_LOG", log.display().to_string()),
                ("HOME", home.display().to_string()),
                (
                    "PATH",
                    format!(
                        "{}:{}",
                        bin.display(),
                        std::env::var("PATH").unwrap_or_default()
                    ),
                ),
            ],
        );
        assert!(
            output.status.success(),
            "child failed: {}",
            child_output(&output)
        );
        let calls = fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = calls
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        assert!(!lines.is_empty(), "expected a default-keychain probe");
        assert!(
            lines.iter().all(|line| *line == "default-keychain"),
            "provider touched Keychain items without a default keychain: {calls}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_provider_round_trips_when_default_keychain_available() {
        if std::env::var_os(VAULT_TEST_CHILD_ENV).is_some() {
            let provider = MacKeychainProvider::new("test-account".into());
            let first = provider.load_current().unwrap();
            assert_eq!(provider.load_current().unwrap(), first);
            assert_eq!(provider.storage_kind(), KeyStorageKind::OsSecureStore);
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("security.log");
        let store = root.path().join("keychain-item");
        let keychain = root.path().join("login.keychain-db");
        fs::write(&keychain, b"fake keychain").unwrap();
        let script = r#"
printf '%s\n' "$*" >> "$FAKE_SECURITY_LOG"
case "$1" in
  default-keychain)
    printf '    "%s"\n' "$FAKE_KEYCHAIN_PATH"
    exit 0
    ;;
  find-generic-password)
    if [ -f "$FAKE_KEYCHAIN_STORE" ]; then
      cat "$FAKE_KEYCHAIN_STORE"
      exit 0
    fi
    echo 'security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.' >&2
    exit 44
    ;;
  -i)
    IFS= read -r line
    line=${line#* -w }
    key=${line%% *}
    printf '%s\n' "$key" > "$FAKE_KEYCHAIN_STORE"
    exit 0
    ;;
esac
exit 1
"#;
        let bin = write_fake_security(root.path(), script);
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let output = run_vault_child(
            "macos_keychain_provider_round_trips_when_default_keychain_available",
            &[
                ("FAKE_SECURITY_LOG", log.display().to_string()),
                ("FAKE_KEYCHAIN_PATH", keychain.display().to_string()),
                ("FAKE_KEYCHAIN_STORE", store.display().to_string()),
                ("HOME", home.display().to_string()),
                (
                    "PATH",
                    format!(
                        "{}:{}",
                        bin.display(),
                        std::env::var("PATH").unwrap_or_default()
                    ),
                ),
            ],
        );
        assert!(
            output.status.success(),
            "child failed: {}",
            child_output(&output)
        );
        let calls = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            calls.lines().any(|line| line.trim() == "default-keychain"),
            "{calls}"
        );
        assert!(
            calls
                .lines()
                .any(|line| line.trim_start().starts_with("find-generic-password")),
            "{calls}"
        );
        assert!(calls.lines().any(|line| line.trim() == "-i"), "{calls}");
        assert!(fs::read_to_string(&store).is_ok_and(|value| !value.trim().is_empty()));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_local_vault_uses_dpapi_and_round_trips_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let vault = LocalVault::open(dir.path()).unwrap();
        assert_eq!(vault.storage_kind(), KeyStorageKind::OsSecureStore);
        assert!(!vault.using_key_file());
        assert!(vault.security_notice().is_none());

        let provider = platform_key_provider(vault.dir());
        let key = provider.load_current().unwrap();
        assert_eq!(provider.load_current().unwrap(), key);
        let blob = fs::read(vault.dir().join(DPAPI_KEY_FILE)).unwrap();
        assert!(blob.len() > KEY_LEN);
        assert!(
            !blob.windows(KEY_LEN).any(|window| window == &key[..]),
            "DPAPI blob must not contain the raw master key"
        );
        assert!(!vault_key_path(dir.path()).exists());

        vault
            .put_secret_with_id(
                "dpapi-secret",
                SecretKind::ApiKey,
                "test",
                "DPAPI",
                BTreeMap::new(),
                &SecretMaterial::from_secret("dpapi-secret-value"),
                SecretStatus::Active,
            )
            .unwrap();
        assert_eq!(vault.reveal("dpapi-secret").unwrap(), "dpapi-secret-value");
        drop(vault);

        let reopened = LocalVault::open(dir.path()).unwrap();
        assert_eq!(
            reopened.reveal("dpapi-secret").unwrap(),
            "dpapi-secret-value"
        );
        assert_eq!(reopened.storage_kind(), KeyStorageKind::OsSecureStore);
        assert!(!vault_key_path(dir.path()).exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dpapi_reads_previous_protected_key() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        create_owner_only_dir(&vault_dir).unwrap();
        let account = sha256_hex(vault_dir.to_string_lossy().as_bytes());
        let provider = WindowsDpapiProvider::new(&vault_dir, account);
        let previous = [7u8; KEY_LEN];
        let blob = dpapi_protect_key(&provider.entropy, &previous).unwrap();
        fs::write(vault_dir.join(DPAPI_PREVIOUS_KEY_FILE), blob).unwrap();
        assert_eq!(provider.load_previous().unwrap(), Some(previous));
        assert_eq!(provider.load_current().unwrap().len(), KEY_LEN);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dpapi_corruption_is_not_hidden_by_key_file_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        create_owner_only_dir(&vault_dir).unwrap();
        fs::write(vault_dir.join(DPAPI_KEY_FILE), b"not a dpapi blob").unwrap();
        let account = sha256_hex(vault_dir.to_string_lossy().as_bytes());
        let fallback = FileKeyProvider::new(vault_key_path(dir.path()));
        let provider = FallbackKeyProvider::new(
            Box::new(WindowsDpapiProvider::new(&vault_dir, account)),
            fallback,
        );
        let err = provider.load_current().unwrap_err();
        assert!(matches!(err, VaultError::InvalidKey(_)), "{err:?}");
        assert!(!provider.is_using_fallback());
        assert!(!vault_key_path(dir.path()).exists());
    }
}
