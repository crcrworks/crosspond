//! Key providers for Local Vault.
//!
//! A provider yields the current 32-byte key (and, during rotation, the
//! previous one). Platform providers use the macOS Keychain, the Linux Secret
//! Service, or Windows DPAPI; the owner-only 0600 key file is the fallback when
//! no OS store is available.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use ring::rand::{SecureRandom, SystemRandom};

use super::crypto::{KEY_LEN, VaultError};

/// Shown in Settings when Local Vault had to fall back to an owner-only key
/// file (design §3.3).
pub const INSECURE_KEY_FILE_NOTICE: &str =
    "この端末では OS の安全な保管が使えず、所有者だけが読める鍵ファイルに保存している";

/// Where a provider keeps its key, for the Settings security indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStorageKind {
    OsSecureStore,
    OwnerOnlyFile,
}

/// The key-retrieval boundary. Implementations return raw bytes only at the
/// crypto boundary; they must never log or format them.
pub trait KeyProvider: Send + Sync {
    fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError>;
    fn load_previous(&self) -> Result<Option<[u8; KEY_LEN]>, VaultError> {
        Ok(None)
    }
    fn storage_kind(&self) -> KeyStorageKind;
}


/// Prefer an OS secure-store provider and fall back to the owner-only key file
/// when the OS store is unavailable (design §3.3). Callers can read
/// [`is_using_fallback`](Self::is_using_fallback) and
/// [`fallback_reason`](Self::fallback_reason) to show the Settings security
/// indicator with [`INSECURE_KEY_FILE_NOTICE`].
pub struct FallbackKeyProvider {
    preferred: Box<dyn KeyProvider>,
    fallback: FileKeyProvider,
    using_fallback: AtomicBool,
    fallback_reason: Mutex<Option<String>>,
}

impl FallbackKeyProvider {
    pub fn new(preferred: Box<dyn KeyProvider>, fallback: FileKeyProvider) -> Self {
        Self {
            preferred,
            fallback,
            using_fallback: AtomicBool::new(false),
            fallback_reason: Mutex::new(None),
        }
    }

    /// Build the standard local chain once an OS provider exists. The
    /// preferred provider is expected to return a `VaultUnavailable`-class
    /// error when the OS store is missing/locked; any other error is surfaced
    /// instead of silently writing a weaker key file.
    pub fn is_using_fallback(&self) -> bool {
        self.using_fallback.load(Ordering::Acquire)
    }

    pub fn fallback_reason(&self) -> Option<String> {
        self.fallback_reason
            .lock()
            .ok()
            .and_then(|reason| reason.clone())
    }

    fn record_fallback(&self, err: &VaultError) {
        self.using_fallback.store(true, Ordering::Release);
        if let Ok(mut reason) = self.fallback_reason.lock() {
            *reason = Some(err.to_string());
        }
    }

    fn preferred_or_fallback<T>(
        &self,
        preferred: impl FnOnce(&dyn KeyProvider) -> Result<T, VaultError>,
        fallback: impl FnOnce(&FileKeyProvider) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        match preferred(self.preferred.as_ref()) {
            Ok(value) => {
                self.using_fallback.store(false, Ordering::Release);
                Ok(value)
            }
            Err(err) if err.is_unavailable() => {
                self.record_fallback(&err);
                fallback(&self.fallback)
            }
            Err(err) => Err(err),
        }
    }
}

impl KeyProvider for FallbackKeyProvider {
    fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
        self.preferred_or_fallback(
            |provider| provider.load_current(),
            |fallback| fallback.load_current(),
        )
    }

    fn load_previous(&self) -> Result<Option<[u8; KEY_LEN]>, VaultError> {
        match self.preferred.load_previous() {
            Ok(None) => {
                if self.is_using_fallback() {
                    self.fallback.load_previous()
                } else {
                    Ok(None)
                }
            }
            Ok(Some(key)) => Ok(Some(key)),
            Err(err) if err.is_unavailable() => {
                self.record_fallback(&err);
                self.fallback.load_previous()
            }
            Err(err) => Err(err),
        }
    }

    fn storage_kind(&self) -> KeyStorageKind {
        if self.is_using_fallback() {
            KeyStorageKind::OwnerOnlyFile
        } else {
            self.preferred.storage_kind()
        }
    }
}

impl fmt::Debug for FallbackKeyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FallbackKeyProvider")
            .field("preferred", &self.preferred.storage_kind())
            .field("using_fallback", &self.is_using_fallback())
            .field("fallback", &self.fallback)
            .finish()
    }
}

/// In-memory provider for tests and injected keys.
pub struct MemoryKeyProvider {
    current: [u8; KEY_LEN],
    previous: Option<[u8; KEY_LEN]>,
    kind: KeyStorageKind,
}

impl MemoryKeyProvider {
    pub fn new(current: [u8; KEY_LEN]) -> Self {
        Self {
            current,
            previous: None,
            kind: KeyStorageKind::OsSecureStore,
        }
    }

    pub fn with_previous(mut self, previous: [u8; KEY_LEN]) -> Self {
        self.previous = Some(previous);
        self
    }

    pub fn with_storage_kind(mut self, kind: KeyStorageKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn random() -> Result<Self, VaultError> {
        Ok(Self::new(random_key()?))
    }
}

impl KeyProvider for MemoryKeyProvider {
    fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
        Ok(self.current)
    }

    fn load_previous(&self) -> Result<Option<[u8; KEY_LEN]>, VaultError> {
        Ok(self.previous)
    }

    fn storage_kind(&self) -> KeyStorageKind {
        self.kind
    }
}

impl fmt::Debug for MemoryKeyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryKeyProvider")
            .field("current", &"<redacted>")
            .field("previous", &self.previous.as_ref().map(|_| "<redacted>"))
            .field("storage_kind", &self.kind)
            .finish()
    }
}

impl Drop for MemoryKeyProvider {
    fn drop(&mut self) {
        zeroize(&mut self.current);
        if let Some(previous) = &mut self.previous {
            zeroize(previous);
        }
    }
}

/// Owner-only raw 32-byte key file. Creation writes a temp file with mode
/// 0600, fsyncs it, links it into place without overwriting a racing writer,
/// removes the temp file, and fsyncs the directory. A malformed existing file
/// is an error, never silently replaced.
#[derive(Clone, Debug)]
pub struct FileKeyProvider {
    path: PathBuf,
    previous_path: PathBuf,
}

impl FileKeyProvider {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let previous_path = default_previous_path(&path);
        Self {
            path,
            previous_path,
        }
    }

    pub fn with_previous_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.previous_path = path.into();
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn previous_path(&self) -> &Path {
        &self.previous_path
    }

    fn read_key_file(path: &Path) -> Result<[u8; KEY_LEN], VaultError> {
        let mut file = fs::File::open(path)?;
        let mut bytes = Vec::with_capacity(KEY_LEN + 1);
        file.read_to_end(&mut bytes)?;
        if bytes.len() != KEY_LEN {
            return Err(VaultError::KeyProvider(format!(
                "key file {} must be {KEY_LEN} bytes, got {}",
                path.display(),
                bytes.len()
            )));
        }
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&bytes);
        zeroize_vec(&mut bytes);
        Ok(key)
    }

    fn load_or_create(&self) -> Result<[u8; KEY_LEN], VaultError> {
        match fs::metadata(&self.path) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(VaultError::KeyProvider(format!(
                        "key path {} is not a regular file",
                        self.path.display()
                    )));
                }
                return Self::read_key_file(&self.path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(VaultError::Io(err)),
        }

        let parent = self.path.parent().ok_or_else(|| {
            VaultError::KeyProvider(format!("key path {} has no parent", self.path.display()))
        })?;
        create_owner_only_dir(parent)?;
        let key = random_key()?;
        write_private_key_atomic(parent, &self.path, &key)?;
        // If another process won the link race, read what is actually in place
        // so both processes converge on the same key.
        Self::read_key_file(&self.path)
    }
}

impl KeyProvider for FileKeyProvider {
    fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
        self.load_or_create()
    }

    fn load_previous(&self) -> Result<Option<[u8; KEY_LEN]>, VaultError> {
        match fs::metadata(&self.previous_path) {
            Ok(meta) if meta.is_file() => Ok(Some(Self::read_key_file(&self.previous_path)?)),
            Ok(_) => Err(VaultError::KeyProvider(format!(
                "previous key path {} is not a regular file",
                self.previous_path.display()
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(VaultError::Io(err)),
        }
    }

    fn storage_kind(&self) -> KeyStorageKind {
        KeyStorageKind::OwnerOnlyFile
    }
}

/// `{data_dir}/vault`.
pub fn vault_dir(data_dir: impl AsRef<Path>) -> PathBuf {
    data_dir.as_ref().join("vault")
}

/// `{data_dir}/vault/key`.
pub fn vault_key_path(data_dir: impl AsRef<Path>) -> PathBuf {
    vault_dir(data_dir).join("key")
}

fn default_previous_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("key");
    path.with_file_name(format!("{name}.previous"))
}

fn random_key() -> Result<[u8; KEY_LEN], VaultError> {
    let mut key = [0u8; KEY_LEN];
    SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| VaultError::Unavailable("OS random source failed".into()))?;
    Ok(key)
}

fn write_private_key_atomic(
    parent: &Path,
    target: &Path,
    key: &[u8; KEY_LEN],
) -> Result<(), VaultError> {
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
            .unwrap_or("key"),
        std::process::id(),
        suffix
    ));

    let result = (|| -> Result<(), VaultError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(key)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }

        match fs::hard_link(&temp, target) {
            Ok(()) => {
                let _ = fs::remove_file(&temp);
                sync_dir(parent)?;
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another writer linked its key first; keep theirs.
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

fn create_owner_only_dir(dir: &Path) -> Result<(), VaultError> {
    if !dir.exists() {
        fs::create_dir_all(dir)?;
        sync_dir(dir.parent().unwrap_or(dir))?;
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

fn zeroize(bytes: &mut [u8; KEY_LEN]) {
    for byte in bytes {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn zeroize_vec(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_vault::crypto::{Keyring, open, record_aad, seal};

    #[test]
    fn memory_provider_builds_a_keyring_without_leaking_debug() {
        let provider = MemoryKeyProvider::new([9u8; KEY_LEN])
            .with_previous([8u8; KEY_LEN])
            .with_storage_kind(KeyStorageKind::OwnerOnlyFile);
        let debug = format!("{provider:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains('9'));
        let ring = Keyring::from_provider(&provider).unwrap();
        assert_eq!(ring.previous_kid().is_some(), true);
        assert_eq!(provider.storage_kind(), KeyStorageKind::OwnerOnlyFile);
    }

    #[test]
    fn key_file_is_created_once_with_32_bytes_and_owner_only_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = vault_key_path(dir.path());
        let provider = FileKeyProvider::new(&path);
        let first = provider.load_current().unwrap();
        let second = provider.load_current().unwrap();
        assert_eq!(first, second);
        assert_eq!(fs::read(&path).unwrap().len(), KEY_LEN);
        assert_eq!(provider.storage_kind(), KeyStorageKind::OwnerOnlyFile);
        assert_eq!(
            path,
            dir.path().join("vault").join("key"),
            "key lives at {{data_dir}}/vault/key"
        );
        // No temp files left behind.
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["key"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "key file must be owner-only");
            let dir_mode = fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "vault dir must be owner-only");
        }
    }

    #[test]
    fn key_file_round_trips_with_crypto_and_previous_key() {
        let dir = tempfile::tempdir().unwrap();
        let old = FileKeyProvider::new(dir.path().join("key"));
        let old_ring = Keyring::from_provider(&old).unwrap();
        let aad = record_aad("local", "r1", "api_key", 1);
        let envelope = seal(&old_ring, "secret", &aad).unwrap();

        let current_key = [42u8; KEY_LEN];
        let current_path = dir.path().join("rotated-key");
        fs::write(&current_path, current_key).unwrap();
        let provider =
            FileKeyProvider::new(&current_path).with_previous_path(dir.path().join("key"));
        let ring = Keyring::from_provider(&provider).unwrap();
        let opened = open(&ring, &envelope, &aad).unwrap();
        assert!(opened.rewrap);
        assert_eq!(opened.plaintext_str().unwrap(), "secret");
    }

    #[test]
    fn malformed_key_file_is_rejected_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        fs::write(&path, b"too-short").unwrap();
        let provider = FileKeyProvider::new(&path);
        let err = provider.load_current().unwrap_err();
        assert!(matches!(err, VaultError::KeyProvider(_)));
        assert_eq!(fs::read(&path).unwrap(), b"too-short");
    }

    #[test]
    fn previous_key_file_is_optional_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("key");
        fs::write(&current, [1u8; KEY_LEN]).unwrap();
        let provider = FileKeyProvider::new(&current);
        assert_eq!(provider.load_current().unwrap(), [1u8; KEY_LEN]);
        assert!(provider.load_previous().unwrap().is_none());
        fs::write(dir.path().join("key.previous"), [2u8; KEY_LEN]).unwrap();
        assert_eq!(provider.load_previous().unwrap(), Some([2u8; KEY_LEN]));
        fs::write(dir.path().join("key.previous"), b"bad").unwrap();
        assert!(provider.load_previous().is_err());
    }

    #[test]
    fn fallback_notice_explains_the_key_file_risk() {
        assert!(INSECURE_KEY_FILE_NOTICE.contains("OS"));
        assert!(INSECURE_KEY_FILE_NOTICE.contains("鍵ファイル"));
    }

    struct UnavailableOsProvider;

    impl KeyProvider for UnavailableOsProvider {
        fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
            Err(VaultError::Unavailable("no OS secure store here".into()))
        }

        fn storage_kind(&self) -> KeyStorageKind {
            KeyStorageKind::OsSecureStore
        }
    }

    #[test]
    fn fallback_provider_prefers_os_store_then_uses_owner_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let fallback =
            FileKeyProvider::new(dir.path().join("vault").join("key"));
        let provider = FallbackKeyProvider::new(Box::new(UnavailableOsProvider), fallback);
        assert_eq!(provider.storage_kind(), KeyStorageKind::OsSecureStore);
        let key = provider.load_current().unwrap();
        assert!(provider.is_using_fallback());
        assert_eq!(provider.storage_kind(), KeyStorageKind::OwnerOnlyFile);
        assert!(provider.fallback_reason().unwrap().contains("OS secure store"));
        assert_eq!(provider.load_current().unwrap(), key);

        // A working OS provider never touches the key file.
        let dir2 = tempfile::tempdir().unwrap();
        let file_path = dir2.path().join("vault").join("key");
        let provider = FallbackKeyProvider::new(
            Box::new(MemoryKeyProvider::new([11u8; KEY_LEN])),
            FileKeyProvider::new(&file_path),
        );
        assert_eq!(provider.load_current().unwrap(), [11u8; KEY_LEN]);
        assert!(!provider.is_using_fallback());
        assert_eq!(provider.storage_kind(), KeyStorageKind::OsSecureStore);
        assert!(!file_path.exists());
    }

    struct CorruptOsProvider;

    impl KeyProvider for CorruptOsProvider {
        fn load_current(&self) -> Result<[u8; KEY_LEN], VaultError> {
            Err(VaultError::InvalidKey("corrupt OS entry".into()))
        }

        fn storage_kind(&self) -> KeyStorageKind {
            KeyStorageKind::OsSecureStore
        }
    }

    #[test]
    fn fallback_provider_surfaces_non_unavailable_errors() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("vault").join("key");
        let provider = FallbackKeyProvider::new(
            Box::new(CorruptOsProvider),
            FileKeyProvider::new(&file_path),
        );
        let err = provider.load_current().unwrap_err();
        assert!(matches!(err, VaultError::InvalidKey(_)), "{err:?}");
        assert!(!provider.is_using_fallback());
        assert!(provider.fallback_reason().is_none());
        assert_eq!(provider.storage_kind(), KeyStorageKind::OsSecureStore);
        assert!(!file_path.exists());
    }
}
