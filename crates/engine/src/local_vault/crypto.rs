//! AES-256-GCM envelope cryptography for Local Vault.
//!
//! `v2.{kid}.{iv}.{ct}`: `kid` names the key, `iv` is a fresh 96-bit nonce,
//! and `ct` is ciphertext‖GCM tag. AAD binds a ciphertext to
//! `local|{vaultId}|{recordId}|{kind}|{generation}`, so a record copied to
//! another slot or replayed at a later generation cannot be opened.

use std::fmt;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};

pub const ENVELOPE_VERSION: &str = "v2";
pub const KEY_LEN: usize = 32;
pub const IV_LEN: usize = 12;
pub const KID_LEN: usize = 16;

/// Encryption/key errors. None of these carry plaintext material.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    /// The vault/key is missing or otherwise unusable. Callers may surface
    /// this as "Vault unavailable" and retry once the key is configured.
    #[error("vault unavailable: {0}")]
    Unavailable(String),
    /// An envelope names a key neither current nor previous. Never fall back
    /// to plaintext; the record must be reported unavailable/reconnected.
    #[error("record sealed under key {kid}, which is no longer configured")]
    UnknownKey { kid: String },
    #[error("unrecognized envelope")]
    UnrecognizedEnvelope,
    #[error("invalid vault key: {0}")]
    InvalidKey(String),
    #[error("vault encryption failed")]
    Encrypt,
    #[error("record authentication failed")]
    Authentication,
    #[error("key provider failed: {0}")]
    KeyProvider(String),
    #[error("vault i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl VaultError {
    pub fn unknown_key_kid(&self) -> Option<&str> {
        match self {
            VaultError::UnknownKey { kid } => Some(kid),
            _ => None,
        }
    }

    pub fn is_unknown_key(&self) -> bool {
        matches!(self, VaultError::UnknownKey { .. })
    }

    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            VaultError::Unavailable(_)
                | VaultError::UnknownKey { .. }
                | VaultError::KeyProvider(_)
        )
    }
}

/// Alias matching the Cloud Vault's `VaultUnavailable` concept.
pub type VaultUnavailable = VaultError;

/// First 16 lowercase hex characters of SHA-256(raw key). Identifies a key
/// without revealing it.
pub fn key_id(raw: &[u8; KEY_LEN]) -> String {
    let digest = Sha256::digest(raw);
    let mut out = String::with_capacity(KID_LEN);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest.iter().take(KID_LEN / 2) {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn valid_kid(kid: &str) -> bool {
    kid.len() == KID_LEN
        && kid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A 32-byte AES-256 key plus its derived kid. `Debug` never prints raw key
/// bytes. Drop zeroes the byte buffer on a best-effort basis (copies may
/// remain, which the design explicitly does not claim to prevent).
pub struct VaultKey {
    kid: String,
    raw: [u8; KEY_LEN],
}

impl VaultKey {
    pub fn from_bytes(raw: [u8; KEY_LEN]) -> Self {
        let kid = key_id(&raw);
        Self { kid, raw }
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() != KEY_LEN {
            return Err(VaultError::InvalidKey(format!(
                "key must be {KEY_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut raw = [0u8; KEY_LEN];
        raw.copy_from_slice(bytes);
        Ok(Self::from_bytes(raw))
    }

    pub fn from_base64(encoded: &str) -> Result<Self, VaultError> {
        let raw = URL_SAFE_NO_PAD
            .decode(encoded)
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(encoded))
            .map_err(|err| VaultError::InvalidKey(format!("not valid base64: {err}")))?;
        Self::from_slice(&raw).map_err(|_| {
            VaultError::InvalidKey(format!(
                "key must decode to {KEY_LEN} bytes, got {}",
                raw.len()
            ))
        })
    }

    pub fn random() -> Result<Self, VaultError> {
        let mut raw = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut raw)
            .map_err(|_| VaultError::Unavailable("OS random source failed".into()))?;
        Ok(Self::from_bytes(raw))
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn to_base64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.raw)
    }

    /// Explicit raw-key access for storage/provider boundaries only.
    pub fn expose_for_provider(&self) -> &[u8; KEY_LEN] {
        &self.raw
    }

    fn cipher(&self) -> Result<Aes256Gcm, VaultError> {
        Aes256Gcm::new_from_slice(&self.raw).map_err(|_| VaultError::InvalidKey("bad key".into()))
    }
}

impl Clone for VaultKey {
    fn clone(&self) -> Self {
        Self {
            kid: self.kid.clone(),
            raw: self.raw,
        }
    }
}

impl Drop for VaultKey {
    fn drop(&mut self) {
        for byte in &mut self.raw {
            // `write_volatile` keeps the zeroing store from being optimized away.
            // Best effort only; Rust copies may still exist elsewhere.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultKey")
            .field("kid", &self.kid)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// Current key plus an optional previous key kept across rotation.
pub struct Keyring {
    current: VaultKey,
    previous: Option<VaultKey>,
}

impl Keyring {
    /// A previous key equal to the current one is ignored (mirrors Cloud's
    /// `loadKeyring`), so rewrap decisions are unambiguous.
    pub fn new(current: VaultKey, previous: Option<VaultKey>) -> Self {
        let previous = previous.filter(|p| p.kid != current.kid);
        Self { current, previous }
    }

    pub fn from_bytes(current: [u8; KEY_LEN], previous: Option<[u8; KEY_LEN]>) -> Self {
        Self::new(
            VaultKey::from_bytes(current),
            previous.map(VaultKey::from_bytes),
        )
    }

    pub fn from_provider(provider: &dyn crate::local_vault::KeyProvider) -> Result<Self, VaultError> {
        let current = VaultKey::from_bytes(provider.load_current()?);
        let previous = match provider.load_previous()? {
            Some(raw) => Some(VaultKey::from_bytes(raw)),
            None => None,
        };
        Ok(Self::new(current, previous))
    }

    pub fn current(&self) -> &VaultKey {
        &self.current
    }

    pub fn previous(&self) -> Option<&VaultKey> {
        self.previous.as_ref()
    }

    pub fn current_kid(&self) -> &str {
        self.current.kid()
    }

    pub fn previous_kid(&self) -> Option<&str> {
        self.previous.as_ref().map(VaultKey::kid)
    }

    /// Seal bytes under the current key with a fresh random IV.
    pub fn seal(&self, plaintext: impl AsRef<[u8]>, aad: &str) -> Result<String, VaultError> {
        let mut iv = [0u8; IV_LEN];
        SystemRandom::new()
            .fill(&mut iv)
            .map_err(|_| VaultError::Unavailable("OS random source failed".into()))?;
        let cipher = self.current.cipher()?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&iv),
                Payload {
                    msg: plaintext.as_ref(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VaultError::Encrypt)?;
        Ok(format!(
            "{ENVELOPE_VERSION}.{}.{}.{}",
            self.current.kid,
            URL_SAFE_NO_PAD.encode(iv),
            URL_SAFE_NO_PAD.encode(ciphertext)
        ))
    }

    /// Open an envelope under current or previous key. `rewrap` is true when
    /// the previous key opened it, so the caller can re-seal under current.
    pub fn open(&self, envelope: &str, aad: &str) -> Result<Opened, VaultError> {
        let (kid, iv, ciphertext) = parse_envelope(envelope)?;
        let key = if kid == self.current.kid {
            &self.current
        } else if self.previous.as_ref().is_some_and(|p| p.kid == kid) {
            self.previous.as_ref().expect("checked")
        } else {
            return Err(VaultError::UnknownKey { kid: kid.to_owned() });
        };
        let cipher = key.cipher()?;
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&iv),
                Payload {
                    msg: &ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| VaultError::Authentication)?;
        Ok(Opened {
            plaintext,
            kid: kid.to_owned(),
            rewrap: key.kid != self.current.kid,
        })
    }

    pub fn seal_json<T: serde::Serialize>(
        &self,
        value: &T,
        aad: &str,
    ) -> Result<String, VaultError> {
        let json = serde_json::to_vec(value)
            .map_err(|err| VaultError::Unavailable(format!("JSON encode failed: {err}")))?;
        self.seal(json, aad)
    }

    pub fn open_json<T: serde::de::DeserializeOwned>(
        &self,
        envelope: &str,
        aad: &str,
    ) -> Result<(T, Opened), VaultError> {
        let opened = self.open(envelope, aad)?;
        let value = serde_json::from_slice(&opened.plaintext)
            .map_err(|err| VaultError::Unavailable(format!("JSON decode failed: {err}")))?;
        Ok((value, opened))
    }
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring")
            .field("current_kid", &self.current.kid)
            .field("previous_kid", &self.previous.as_ref().map(|k| &k.kid))
            .finish()
    }
}

/// The opened record plus rotation metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct Opened {
    pub plaintext: Vec<u8>,
    pub kid: String,
    /// Opened under the previous key: re-seal under current on this access.
    pub rewrap: bool,
}

impl Opened {
    pub fn plaintext_str(&self) -> Result<&str, VaultError> {
        std::str::from_utf8(&self.plaintext)
            .map_err(|_| VaultError::Unavailable("opened plaintext is not UTF-8".into()))
    }

    pub fn into_plaintext(self) -> Vec<u8> {
        self.plaintext
    }
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened")
            .field("plaintext", &"<redacted>")
            .field("kid", &self.kid)
            .field("rewrap", &self.rewrap)
            .finish()
    }
}

fn parse_envelope(envelope: &str) -> Result<(&str, [u8; IV_LEN], Vec<u8>), VaultError> {
    let mut parts = envelope.split('.');
    let (Some(version), Some(kid), Some(iv), Some(ct), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(VaultError::UnrecognizedEnvelope);
    };
    if version != ENVELOPE_VERSION || !valid_kid(kid) || iv.is_empty() || ct.is_empty() {
        return Err(VaultError::UnrecognizedEnvelope);
    }
    let iv_bytes = URL_SAFE_NO_PAD
        .decode(iv)
        .map_err(|_| VaultError::UnrecognizedEnvelope)?;
    if iv_bytes.len() != IV_LEN {
        return Err(VaultError::UnrecognizedEnvelope);
    }
    let mut iv = [0u8; IV_LEN];
    iv.copy_from_slice(&iv_bytes);
    let ciphertext = URL_SAFE_NO_PAD
        .decode(ct)
        .map_err(|_| VaultError::UnrecognizedEnvelope)?;
    // AES-GCM's authentication tag is 16 bytes; reject obviously truncated
    // ciphertext as malformed before handing it to the AEAD.
    if ciphertext.len() < 16 {
        return Err(VaultError::Authentication);
    }
    Ok((kid, iv, ciphertext))
}

/// Free-function form of [`Keyring::seal`].
pub fn seal(
    keyring: &Keyring,
    plaintext: impl AsRef<[u8]>,
    aad: &str,
) -> Result<String, VaultError> {
    keyring.seal(plaintext, aad)
}

/// Free-function form of [`Keyring::open`].
pub fn open(keyring: &Keyring, envelope: &str, aad: &str) -> Result<Opened, VaultError> {
    keyring.open(envelope, aad)
}

pub fn seal_json<T: serde::Serialize>(
    keyring: &Keyring,
    value: &T,
    aad: &str,
) -> Result<String, VaultError> {
    keyring.seal_json(value, aad)
}

pub fn open_json<T: serde::de::DeserializeOwned>(
    keyring: &Keyring,
    envelope: &str,
    aad: &str,
) -> Result<(T, Opened), VaultError> {
    keyring.open_json(envelope, aad)
}

/// Local Vault AAD: `local|{vaultId}|{recordId}|{kind}|{generation}`.
pub fn record_aad(
    vault_id: impl AsRef<str>,
    record_id: impl AsRef<str>,
    kind: impl AsRef<str>,
    generation: u64,
) -> String {
    format!(
        "local|{}|{}|{}|{}",
        vault_id.as_ref(),
        record_id.as_ref(),
        kind.as_ref(),
        generation
    )
}

/// Monotonic next generation. Never reuse a generation after deletion; a
/// recreated id gets the next higher generation so its AAD cannot replay.
pub fn next_generation(previous: u64) -> u64 {
    previous.saturating_add(1)
}

/// The kid an envelope names, without opening it (ops/tests).
pub fn envelope_kid(envelope: &str) -> Option<&str> {
    let mut parts = envelope.split('.');
    let version = parts.next()?;
    let kid = parts.next()?;
    let iv = parts.next()?;
    let ct = parts.next()?;
    if parts.next().is_some()
        || version != ENVELOPE_VERSION
        || !valid_kid(kid)
        || iv.is_empty()
        || ct.is_empty()
    {
        return None;
    }
    Some(kid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyring() -> Keyring {
        Keyring::from_bytes([7u8; KEY_LEN], None)
    }

    #[test]
    fn envelope_round_trips_and_names_kid() {
        let ring = keyring();
        let aad = record_aad("local-vault", "rec-1", "api_key", 1);
        let envelope = seal(&ring, "sk-secret", &aad).unwrap();
        assert!(envelope.starts_with("v2."));
        assert_eq!(envelope.split('.').count(), 4);
        assert_eq!(envelope_kid(&envelope), Some(ring.current_kid()));
        let opened = open(&ring, &envelope, &aad).unwrap();
        assert_eq!(opened.plaintext_str().unwrap(), "sk-secret");
        assert_eq!(opened.kid, ring.current_kid());
        assert!(!opened.rewrap);
        assert!(!format!("{opened:?}").contains("sk-secret"));
    }

    #[test]
    fn fresh_iv_per_record_keeps_ciphertexts_distinct() {
        let ring = keyring();
        let aad = record_aad("v", "r", "api_key", 1);
        let a = seal(&ring, "same-secret", &aad).unwrap();
        let b = seal(&ring, "same-secret", &aad).unwrap();
        assert_ne!(a, b, "same plaintext + AAD must still get new IVs");
        assert_eq!(open(&ring, &a, &aad).unwrap().plaintext_str().unwrap(), "same-secret");
        assert_eq!(open(&ring, &b, &aad).unwrap().plaintext_str().unwrap(), "same-secret");
    }

    #[test]
    fn tampered_ciphertext_iv_or_tag_fails() {
        let ring = keyring();
        let aad = record_aad("v", "r", "password", 4);
        let envelope = seal(&ring, "hunter2", &aad).unwrap();
        let parts: Vec<&str> = envelope.split('.').collect();
        let ct = URL_SAFE_NO_PAD.decode(parts[3]).unwrap();
        for index in [0, ct.len() / 2, ct.len() - 1] {
            let mut tampered = ct.clone();
            tampered[index] ^= 0x01;
            let bad = format!(
                "v2.{}.{}.{}",
                parts[1],
                parts[2],
                URL_SAFE_NO_PAD.encode(&tampered)
            );
            assert!(
                matches!(open(&ring, &bad, &aad), Err(VaultError::Authentication)),
                "ciphertext flip at {index} must fail authentication"
            );
        }
        let mut iv = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        iv[0] ^= 0x01;
        let bad_iv = format!(
            "v2.{}.{}.{}",
            parts[1],
            URL_SAFE_NO_PAD.encode(iv),
            parts[3]
        );
        assert!(matches!(
            open(&ring, &bad_iv, &aad),
            Err(VaultError::Authentication)
        ));
    }

    #[test]
    fn malformed_envelopes_are_rejected() {
        let ring = keyring();
        let aad = record_aad("v", "r", "api_key", 1);
        for bad in [
            "",
            "v1.0000000000000000.aXY.Y3Q",
            "v2.not-a-kid.aXY.Y3Q",
            "v2.0123456789abcdef.aXY",
            "v2.0123456789abcdef.aXY.Y3Q.extra",
            "v2.0123456789abcdef.!.Y3Q",
            "v2.0123456789abcdef.aXY.!",
        ] {
            assert!(
                matches!(open(&ring, bad, &aad), Err(VaultError::UnrecognizedEnvelope)),
                "expected unrecognized: {bad}"
            );
        }
    }

    #[test]
    fn aad_mixup_between_slots_kinds_or_generations_fails() {
        let ring = keyring();
        let aad = record_aad("vault-a", "rec-1", "oauth_bundle", 2);
        let envelope = seal(&ring, "refresh-secret", &aad).unwrap();
        for wrong in [
            record_aad("vault-b", "rec-1", "oauth_bundle", 2),
            record_aad("vault-a", "rec-2", "oauth_bundle", 2),
            record_aad("vault-a", "rec-1", "api_key", 2),
            record_aad("vault-a", "rec-1", "oauth_bundle", 3),
            "provider|user|rec-1|2".to_string(),
        ] {
            assert!(
                matches!(open(&ring, &envelope, &wrong), Err(VaultError::Authentication)),
                "AAD mixup must fail: {wrong}"
            );
        }
    }

    #[test]
    fn generation_reuse_cannot_open_old_ciphertext() {
        let ring = keyring();
        let generation = 5;
        let old_aad = record_aad("v", "record", "api_key", generation);
        let old_envelope = seal(&ring, "old-secret", &old_aad).unwrap();
        // Delete/recreate bumps generation; replaying the old envelope into
        // the new generation must fail even though the key and id match.
        let recreated_generation = next_generation(generation);
        let new_aad = record_aad("v", "record", "api_key", recreated_generation);
        assert!(
            matches!(
                open(&ring, &old_envelope, &new_aad),
                Err(VaultError::Authentication)
            ),
            "old generation ciphertext replayed at a higher generation must fail"
        );
        let new_envelope = seal(&ring, "new-secret", &new_aad).unwrap();
        assert_eq!(
            open(&ring, &new_envelope, &new_aad)
                .unwrap()
                .plaintext_str()
                .unwrap(),
            "new-secret"
        );
    }

    #[test]
    fn previous_key_opens_and_reports_rewrap() {
        let old = VaultKey::from_bytes([1u8; KEY_LEN]);
        let current = VaultKey::from_bytes([2u8; KEY_LEN]);
        let old_ring = Keyring::new(old.clone(), None);
        let aad = record_aad("v", "r", "totp", 9);
        let envelope = old_ring.seal("otpauth://secret", &aad).unwrap();
        assert_eq!(envelope_kid(&envelope), Some(old.kid()));

        let rotated = Keyring::new(current.clone(), Some(old.clone()));
        let opened = rotated.open(&envelope, &aad).unwrap();
        assert!(opened.rewrap);
        assert_eq!(opened.kid, old.kid());
        assert_eq!(opened.plaintext_str().unwrap(), "otpauth://secret");
        let rewrapped = rotated.seal(&opened.plaintext, &aad).unwrap();
        assert_eq!(rewrapped.split('.').nth(1), Some(current.kid()));
        let reopened = rotated.open(&rewrapped, &aad).unwrap();
        assert!(!reopened.rewrap);
        assert_eq!(reopened.kid, current.kid());

        // Dropping previous makes old ciphertext unavailable, never plaintext.
        let after_rotation = Keyring::new(current, None);
        let err = after_rotation.open(&envelope, &aad).unwrap_err();
        assert!(err.is_unknown_key());
        assert_eq!(err.unknown_key_kid(), Some(old.kid()));
        assert!(err.is_unavailable());
    }

    #[test]
    fn previous_equal_to_current_is_ignored() {
        let key = VaultKey::from_bytes([3u8; KEY_LEN]);
        let ring = Keyring::new(key.clone(), Some(key));
        assert!(ring.previous_kid().is_none());
    }

    #[test]
    fn our_own_envelopes_never_report_rewrap() {
        let raw = [4u8; KEY_LEN];
        let ring = Keyring::from_bytes(raw, Some([5u8; KEY_LEN]));
        let aad = record_aad("v", "r", "headers", 1);
        let envelope = ring.seal("aGVsbG8=", &aad).unwrap();
        assert!(!ring.open(&envelope, &aad).unwrap().rewrap);
    }

    #[test]
    fn json_helpers_round_trip() {
        let ring = keyring();
        let aad = record_aad("v", "r", "oauth_bundle", 1);
        let value = serde_json::json!({"accessToken": "secret", "scopes": ["read"]});
        let envelope = seal_json(&ring, &value, &aad).unwrap();
        let (back, opened): (serde_json::Value, _) = open_json(&ring, &envelope, &aad).unwrap();
        assert_eq!(back, value);
        assert!(!opened.rewrap);
    }

    #[test]
    fn key_debug_and_opened_debug_do_not_leak_bytes() {
        let key = VaultKey::from_base64("BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc").unwrap();
        let debug = format!("{key:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("BwcH"));
        let ring = Keyring::new(key, None);
        let debug = format!("{ring:?}");
        assert!(!debug.contains("BwcH"));
    }
}
