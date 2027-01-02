//! Shared Bot v2 user identity and device linking (PR 1).
//!
//! A device that acts as the holding device keeps one Ed25519 user key at
//! `<data_dir>/identity/user-key` (PKCS#8 DER, mode 0600). Its public User ID
//! is `uid:` followed by the lowercase hex SHA-256 of
//! `"crosspond-user-id-v1\0" || user_public_key`.
//!
//! Every device has its own Ed25519 device key at
//! `<data_dir>/identity/device-key` (PKCS#8 DER, mode 0600). A [`DeviceGrant`]
//! binds the existing engine device id and device public key to a User ID and
//! its user public key, signed in a dedicated domain with the user key.
//! Private keys never leave this module or appear in wire values.
//!
//! Device linking is local: the new device offers its device key and a
//! disposable nonce, the holding device checks the offer and signs a grant,
//! and the new device verifies the answer against its offer and local device
//! key before saving the grant. Approving an offer requires an existing user
//! key; this module never creates one implicitly.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use chrono::{DateTime, Duration, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use zeron_proto::{
    DEVICE_GRANT_VERSION, DEVICE_LINK_OFFER_VERSION, DeviceGrant, DeviceLinkAnswer,
    DeviceLinkOffer, SharedBotRelease, UserId, shared_bot_release_signing_payload,
};

use crate::EngineError;

/// Directory under the engine data dir that holds identity material.
pub const IDENTITY_DIR: &str = "identity";
/// User secret key file (PKCS#8 DER, 0600).
pub const USER_KEY_FILE: &str = "user-key";
/// Device secret key file (PKCS#8 DER, 0600).
pub const DEVICE_KEY_FILE: &str = "device-key";
/// Issued/received DeviceGrant records.
pub const GRANTS_FILE: &str = "grants.json";
/// The last link offer made by this device, for checking its answer.
pub const PENDING_OFFER_FILE: &str = "pending-offer.json";

/// Domain prefix hashed into a User ID, exactly as the design specifies.
pub const USER_ID_DOMAIN: &str = "crosspond-user-id-v1\0";
/// Domain prefix signed for a DeviceGrant. Separate from plugin/template and
/// all other signing domains.
pub const GRANT_SIGNING_DOMAIN: &str = "crosspond-device-grant-v1\n";
/// How long a link offer stays approvable.
pub const OFFER_TTL_SECS: i64 = 10 * 60;

/// Public view of this device's User ID (never includes a private key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserIdentityView {
    pub user_id: UserId,
    pub user_public_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GrantsFile {
    grants: Vec<DeviceGrant>,
}

struct Ed25519Secret {
    pair: Ed25519KeyPair,
}

impl Ed25519Secret {
    fn generate() -> Result<(Self, Vec<u8>), EngineError> {
        let rng = SystemRandom::new();
        let der = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| identity_error("couldn't generate an Ed25519 key"))?;
        let pair = Ed25519KeyPair::from_pkcs8(der.as_ref())
            .map_err(|_| identity_error("couldn't open a generated Ed25519 key"))?;
        let bytes = der.as_ref().to_vec();
        Ok((Self { pair }, bytes))
    }

    fn from_pkcs8(der: &[u8]) -> Result<Self, EngineError> {
        Ed25519KeyPair::from_pkcs8(der)
            .map(|pair| Self { pair })
            .map_err(|_| identity_error("invalid Ed25519 PKCS#8 key"))
    }

    fn public_bytes(&self) -> Vec<u8> {
        self.pair.public_key().as_ref().to_vec()
    }

    fn public_b64(&self) -> String {
        B64URL.encode(self.pair.public_key().as_ref())
    }

    fn sign_b64(&self, message: &[u8]) -> String {
        B64URL.encode(self.pair.sign(message).as_ref())
    }
}

/// Persistence and operations for User ID keys, device keys, and grants under
/// `<data_dir>/identity/`.
#[derive(Clone)]
pub struct UserIdentityStore {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
}

/// A short alias matching the module name.
pub type UserIdentity = UserIdentityStore;

impl UserIdentityStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join(IDENTITY_DIR),
            lock: Arc::new(Mutex::new(())),
        }
    }

    /// `<data_dir>/identity`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn identity_dir(&self) -> &Path {
        &self.root
    }

    pub fn user_key_path(&self) -> PathBuf {
        self.root.join(USER_KEY_FILE)
    }

    pub fn device_key_path(&self) -> PathBuf {
        self.root.join(DEVICE_KEY_FILE)
    }

    pub fn grants_path(&self) -> PathBuf {
        self.root.join(GRANTS_FILE)
    }

    pub fn pending_offer_path(&self) -> PathBuf {
        self.root.join(PENDING_OFFER_FILE)
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ensure_dir(&self) -> Result<(), EngineError> {
        std::fs::create_dir_all(&self.root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    fn load_user_secret_locked(&self) -> Result<Option<Ed25519Secret>, EngineError> {
        match std::fs::read(self.user_key_path()) {
            Ok(bytes) => Ed25519Secret::from_pkcs8(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn load_device_secret_locked(&self) -> Result<Option<Ed25519Secret>, EngineError> {
        match std::fs::read(self.device_key_path()) {
            Ok(bytes) => Ed25519Secret::from_pkcs8(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn load_or_create_device_secret_locked(&self) -> Result<Ed25519Secret, EngineError> {
        if let Some(key) = self.load_device_secret_locked()? {
            return Ok(key);
        }
        self.ensure_dir()?;
        let (key, der) = Ed25519Secret::generate()?;
        crate::runner::write_private_atomic(&self.device_key_path(), &der)?;
        Ok(key)
    }

    fn load_grants_locked(&self) -> Result<Vec<DeviceGrant>, EngineError> {
        let file: GrantsFile = read_private_json_or_default(&self.grants_path())?;
        Ok(file.grants)
    }

    fn save_grants_locked(&self, grants: &[DeviceGrant]) -> Result<(), EngineError> {
        self.ensure_dir()?;
        write_private_json(
            &self.grants_path(),
            &GrantsFile {
                grants: grants.to_vec(),
            },
        )
    }

    fn save_pending_offer_locked(&self, offer: &DeviceLinkOffer) -> Result<(), EngineError> {
        self.ensure_dir()?;
        write_private_json(&self.pending_offer_path(), offer)
    }

    fn load_pending_offer_locked(&self) -> Result<Option<DeviceLinkOffer>, EngineError> {
        match std::fs::read(self.pending_offer_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
                identity_error(format!(
                    "invalid pending link offer {}: {error}",
                    self.pending_offer_path().display()
                ))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Create (or load) this holding device's User ID key. Repeating this call
    /// returns the existing identity; it never rotates or replaces a key.
    pub fn create_user_id(&self) -> Result<UserIdentityView, EngineError> {
        let _guard = self.lock();
        if let Some(key) = self.load_user_secret_locked()? {
            let public = key.public_bytes();
            return Ok(UserIdentityView {
                user_id: derive_user_id(&public),
                user_public_key: B64URL.encode(&public),
            });
        }
        self.ensure_dir()?;
        let (key, der) = Ed25519Secret::generate()?;
        crate::runner::write_private_atomic(&self.user_key_path(), &der)?;
        let public = key.public_bytes();
        Ok(UserIdentityView {
            user_id: derive_user_id(&public),
            user_public_key: B64URL.encode(&public),
        })
    }

    /// This device's User ID, from its user key (holding device) or from the
    /// latest accepted DeviceGrant (linked device). `None` before either.
    pub fn get_user_id(&self) -> Result<Option<UserIdentityView>, EngineError> {
        let _guard = self.lock();
        if let Some(key) = self.load_user_secret_locked()? {
            let public = key.public_bytes();
            return Ok(Some(UserIdentityView {
                user_id: derive_user_id(&public),
                user_public_key: B64URL.encode(&public),
            }));
        }
        let grants = self.load_grants_locked()?;
        let Some(grant) = grants.last() else {
            return Ok(None);
        };
        verify_user_id(&grant.user_id, &grant.user_public_key)?;
        Ok(Some(UserIdentityView {
            user_id: grant.user_id.clone(),
            user_public_key: grant.user_public_key.clone(),
        }))
    }

    /// Whether this device holds the user secret key (the holding device).
    pub fn has_user_key(&self) -> Result<bool, EngineError> {
        let _guard = self.lock();
        match std::fs::metadata(self.user_key_path()) {
            Ok(meta) => Ok(meta.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Make a short-lived link offer for this device. Creates the device key
    /// on first use (0600) and remembers the offer for answer acceptance.
    pub fn create_device_link_offer(
        &self,
        device_id: &str,
        device_name: &str,
        platform: &str,
    ) -> Result<DeviceLinkOffer, EngineError> {
        if device_id.trim().is_empty() {
            return Err(identity_error("a device link offer needs a device id"));
        }
        let _guard = self.lock();
        let device_key = self.load_or_create_device_secret_locked()?;
        let mut nonce_bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| identity_error("couldn't generate a link nonce"))?;
        let now = Utc::now();
        let offer = DeviceLinkOffer {
            version: DEVICE_LINK_OFFER_VERSION,
            device_id: device_id.to_string(),
            device_public_key: device_key.public_b64(),
            nonce: B64URL.encode(nonce_bytes),
            device_name: device_name.to_string(),
            platform: platform.to_string(),
            issued_at: now,
            expires_at: now + Duration::seconds(OFFER_TTL_SECS),
        };
        self.save_pending_offer_locked(&offer)?;
        Ok(offer)
    }

    pub fn pending_device_link_offer(&self) -> Result<Option<DeviceLinkOffer>, EngineError> {
        let _guard = self.lock();
        self.load_pending_offer_locked()
    }

    /// Approve a new device's offer on the holding device and sign a grant.
    /// Refused when this device has no user key (it is not the holding
    /// device), when the offer is malformed/expired, or when the user key
    /// cannot sign.
    pub fn approve_device_link_offer(
        &self,
        offer: &DeviceLinkOffer,
    ) -> Result<DeviceLinkAnswer, EngineError> {
        let _guard = self.lock();
        let user_key = self.load_user_secret_locked()?.ok_or_else(|| {
            identity_error(
                "this device has no user key; only the holding device can issue a device grant",
            )
        })?;
        let now = Utc::now();
        validate_offer(offer, now)?;
        let user_public = user_key.public_bytes();
        let user_id = derive_user_id(&user_public);
        let mut grant = DeviceGrant {
            version: DEVICE_GRANT_VERSION,
            grant_id: format!("grant-{}", uuid::Uuid::new_v4().simple()),
            user_id,
            user_public_key: B64URL.encode(&user_public),
            device_id: offer.device_id.clone(),
            device_public_key: offer.device_public_key.clone(),
            device_name: offer.device_name.clone(),
            platform: offer.platform.clone(),
            issued_at: now,
            signature: String::new(),
        };
        grant.signature = user_key.sign_b64(&grant_signing_payload(&grant));
        verify_device_grant(&grant)?;
        let mut grants = self.load_grants_locked()?;
        upsert_grant(&mut grants, grant.clone());
        self.save_grants_locked(&grants)?;
        Ok(DeviceLinkAnswer {
            nonce: offer.nonce.clone(),
            grant,
        })
    }

    /// Accept a holding device's answer on the new device. Every check
    /// (nonce, device id, device public key, derived User ID, signature, and
    /// possession of this device's key) runs before the grant is saved.
    pub fn accept_device_link_answer(
        &self,
        offer: &DeviceLinkOffer,
        answer: &DeviceLinkAnswer,
    ) -> Result<DeviceGrant, EngineError> {
        let _guard = self.lock();
        let now = Utc::now();
        validate_offer(offer, now)?;
        if answer.nonce.is_empty() || answer.nonce != offer.nonce {
            return Err(identity_error(
                "device link answer nonce does not match the offer",
            ));
        }
        if answer.grant.device_id != offer.device_id {
            return Err(identity_error(
                "device link answer device id does not match the offer",
            ));
        }
        if answer.grant.device_public_key != offer.device_public_key {
            return Err(identity_error(
                "device link answer device public key does not match the offer",
            ));
        }
        verify_device_grant(&answer.grant)?;
        let local_key = self.load_device_secret_locked()?.ok_or_else(|| {
            identity_error("this device has no device key matching the link offer")
        })?;
        if local_key.public_b64() != answer.grant.device_public_key {
            return Err(identity_error(
                "device link answer is for a different device key than this device holds",
            ));
        }
        let mut grants = self.load_grants_locked()?;
        upsert_grant(&mut grants, answer.grant.clone());
        self.save_grants_locked(&grants)?;
        // A link offer nonce is single-use: consume the stored offer only
        // after every check and the grant save succeeded.
        match std::fs::remove_file(self.pending_offer_path()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(answer.grant.clone())
    }

    /// Accept an answer against the last offer this device made.
    pub fn accept_device_link_answer_against_pending(
        &self,
        answer: &DeviceLinkAnswer,
    ) -> Result<DeviceGrant, EngineError> {
        let offer = self
            .pending_device_link_offer()?
            .ok_or_else(|| identity_error("no pending device link offer on this device"))?;
        self.accept_device_link_answer(&offer, answer)
    }

    /// Every DeviceGrant recorded on this device.
    pub fn list_device_grants(&self) -> Result<Vec<DeviceGrant>, EngineError> {
        let _guard = self.lock();
        self.load_grants_locked()
    }

    /// Sign an arbitrary payload with this device's device key, creating the
    /// device key on first use just like a device link offer does. Used by
    /// Shared Bot v2 add-device requests, where both the existing device and
    /// the new device sign the request.
    pub fn sign_device_payload(&self, payload: &[u8]) -> Result<String, EngineError> {
        let _guard = self.lock();
        let key = self.load_or_create_device_secret_locked()?;
        Ok(key.sign_b64(payload))
    }

    /// The public key of this device's device key, when one has been made.
    pub fn device_public_key(&self) -> Result<Option<String>, EngineError> {
        let _guard = self.lock();
        Ok(self
            .load_device_secret_locked()?
            .map(|key| key.public_b64()))
    }

    /// This device's User ID (when it has one) and a verified DeviceGrant for
    /// `device_id` covering this device's current device key. The holding
    /// device can self-issue its owner-device grant once its User ID exists;
    /// a linked device returns the grant it already accepted. `None` before
    /// the device has any identity material.
    pub fn local_device_grant(
        &self,
        device_id: &str,
    ) -> Result<Option<(UserId, DeviceGrant)>, EngineError> {
        if device_id.trim().is_empty() {
            return Ok(None);
        }
        let _guard = self.lock();
        let user_secret = self.load_user_secret_locked()?;
        let user_view = if let Some(key) = user_secret.as_ref() {
            let public = key.public_bytes();
            Some((derive_user_id(&public), B64URL.encode(&public)))
        } else {
            let grants = self.load_grants_locked()?;
            grants.last().map(|grant| {
                (
                    UserId(grant.user_id.to_string()),
                    grant.user_public_key.clone(),
                )
            })
        };
        let Some((user_id, _user_public_key)) = user_view else {
            return Ok(None);
        };
        let device_key = match self.load_device_secret_locked()? {
            Some(key) => key,
            None if user_secret.is_some() => self.load_or_create_device_secret_locked()?,
            None => return Ok(None),
        };
        let device_public_key = device_key.public_b64();
        let mut grants = self.load_grants_locked()?;
        if let Some(existing) = grants.iter().find(|grant| {
            grant.user_id == user_id.as_str()
                && grant.device_id == device_id
                && grant.device_public_key == device_public_key
                && verify_device_grant(grant).is_ok()
        }) {
            return Ok(Some((user_id, existing.clone())));
        }
        let Some(user_key) = user_secret else {
            return Ok(None);
        };
        let now = Utc::now();
        let mut grant = DeviceGrant {
            version: DEVICE_GRANT_VERSION,
            grant_id: format!("grant-{}", uuid::Uuid::new_v4().simple()),
            user_id: user_id.clone(),
            user_public_key: B64URL.encode(&user_key.public_bytes()),
            device_id: device_id.to_string(),
            device_public_key,
            device_name: "Owner device".to_string(),
            platform: std::env::consts::OS.to_string(),
            issued_at: now,
            signature: String::new(),
        };
        grant.signature = user_key.sign_b64(&grant_signing_payload(&grant));
        verify_device_grant(&grant)?;
        upsert_grant(&mut grants, grant.clone());
        self.save_grants_locked(&grants)?;
        Ok(Some((user_id, grant)))
    }

    /// Sign a Shared Bot release's canonical payload with this device's key.
    pub fn sign_shared_bot_release(
        &self,
        release: &mut SharedBotRelease,
    ) -> Result<(), EngineError> {
        let payload = shared_bot_release_signing_payload(release);
        release.signature = self.sign_device_payload(&payload)?;
        Ok(())
    }
}

/// Verify the owner-device Ed25519 signature over a Shared Bot release. The
/// caller must already have selected the trusted owner device public key.
pub fn verify_shared_bot_release_signature(
    release: &SharedBotRelease,
    owner_device_public_key: &str,
) -> Result<(), EngineError> {
    if release.signature.trim().is_empty() {
        return Err(identity_error(
            "shared bot release signature is missing",
        ));
    }
    let payload = shared_bot_release_signing_payload(release);
    verify_device_signature(owner_device_public_key, &payload, &release.signature).map_err(
        |error| {
            identity_error(format!(
                "shared bot release signature does not verify: {error}"
            ))
        },
    )
}

/// Alias for [`verify_shared_bot_release_signature`].
pub fn verify_shared_bot_release(
    release: &SharedBotRelease,
    owner_device_public_key: &str,
) -> Result<(), EngineError> {
    verify_shared_bot_release_signature(release, owner_device_public_key)
}

/// Derive a User ID from raw Ed25519 user public key bytes.
pub fn derive_user_id(user_public_key: &[u8]) -> UserId {
    let mut hasher = sha2::Sha256::new();
    hasher.update(USER_ID_DOMAIN.as_bytes());
    hasher.update(user_public_key);
    let digest = hasher.finalize();
    let mut value = String::with_capacity(USER_ID_PREFIX_LEN + 64);
    value.push_str("uid:");
    for byte in digest {
        let _ = write!(value, "{byte:02x}");
    }
    UserId(value)
}

const USER_ID_PREFIX_LEN: usize = 4;

/// Derive a User ID from a base64url user public key, validating that it is a
/// 32-byte Ed25519 public key.
pub fn user_id_from_public_key(user_public_key_b64: &str) -> Result<UserId, EngineError> {
    let bytes = decode_public_key(user_public_key_b64, "user public key")?;
    Ok(derive_user_id(&bytes))
}

/// Recompute the User ID from the public key and check it matches `user_id`.
pub fn verify_user_id(user_id: &UserId, user_public_key_b64: &str) -> Result<(), EngineError> {
    let derived = user_id_from_public_key(user_public_key_b64)?;
    if *user_id != derived {
        return Err(identity_error(format!(
            "User ID {} does not match the user public key (expected {})",
            user_id, derived
        )));
    }
    Ok(())
}

/// Canonical JSON (keys sorted bytewise, no whitespace) of a grant without
/// its signature.
pub fn grant_signing_value(grant: &DeviceGrant) -> serde_json::Value {
    let mut value = serde_json::to_value(grant).unwrap_or(serde_json::Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("signature");
    }
    value
}

/// The exact bytes a DeviceGrant signature covers:
/// `GRANT_SIGNING_DOMAIN || canonical_json(grant without signature)`.
pub fn grant_signing_payload(grant: &DeviceGrant) -> Vec<u8> {
    let mut payload = GRANT_SIGNING_DOMAIN.as_bytes().to_vec();
    payload.extend(canonical_json(&grant_signing_value(grant)));
    payload
}

/// Sign `grant` with a PKCS#8 Ed25519 user key and fill its signature field.
pub fn sign_device_grant(
    user_key_pkcs8: &[u8],
    grant: &mut DeviceGrant,
) -> Result<(), EngineError> {
    let key = Ed25519Secret::from_pkcs8(user_key_pkcs8)?;
    grant.signature = key.sign_b64(&grant_signing_payload(grant));
    Ok(())
}

/// Verify a grant's User ID derivation, Ed25519 public keys, and user-key
/// signature over the domain-separated canonical payload.
pub fn verify_device_grant(grant: &DeviceGrant) -> Result<(), EngineError> {
    if grant.version != DEVICE_GRANT_VERSION {
        return Err(identity_error(format!(
            "unsupported device grant version {}",
            grant.version
        )));
    }
    if grant.grant_id.trim().is_empty() || grant.device_id.trim().is_empty() {
        return Err(identity_error(
            "device grant is missing its grant or device id",
        ));
    }
    let user_key = decode_public_key(&grant.user_public_key, "user public key")?;
    let derived = derive_user_id(&user_key);
    if grant.user_id != derived {
        return Err(identity_error(format!(
            "device grant User ID {} does not match its user public key (expected {})",
            grant.user_id, derived
        )));
    }
    decode_public_key(&grant.device_public_key, "device public key")?;
    let signature = B64URL
        .decode(&grant.signature)
        .map_err(|_| identity_error("device grant signature is not base64url"))?;
    if signature.len() != 64 {
        return Err(identity_error(
            "device grant signature has the wrong length",
        ));
    }
    let payload = grant_signing_payload(grant);
    UnparsedPublicKey::new(&ED25519, &user_key)
        .verify(&payload, &signature)
        .map_err(|_| identity_error("device grant signature does not verify"))?;
    Ok(())
}

/// Verify an Ed25519 signature made by a device key over `payload`. Device
/// signatures are base64url without padding, matching device keys and grants.
pub fn verify_device_signature(
    public_key_b64: &str,
    payload: &[u8],
    signature_b64: &str,
) -> Result<(), EngineError> {
    let public_key = decode_public_key(public_key_b64, "device public key")?;
    let signature = B64URL
        .decode(signature_b64)
        .map_err(|_| identity_error("device signature is not base64url"))?;
    if signature.len() != 64 {
        return Err(identity_error("device signature has the wrong length"));
    }
    UnparsedPublicKey::new(&ED25519, &public_key)
        .verify(payload, &signature)
        .map_err(|_| identity_error("device signature does not verify"))?;
    Ok(())
}

/// Verify a grant against the DeviceLinkOffer to which it answers.
pub fn verify_device_link_answer(
    offer: &DeviceLinkOffer,
    answer: &DeviceLinkAnswer,
) -> Result<(), EngineError> {
    if answer.nonce.is_empty() || answer.nonce != offer.nonce {
        return Err(identity_error(
            "device link answer nonce does not match the offer",
        ));
    }
    if answer.grant.device_id != offer.device_id {
        return Err(identity_error(
            "device link answer device id does not match the offer",
        ));
    }
    if answer.grant.device_public_key != offer.device_public_key {
        return Err(identity_error(
            "device link answer device public key does not match the offer",
        ));
    }
    verify_device_grant(&answer.grant)
}

fn validate_offer(offer: &DeviceLinkOffer, now: DateTime<Utc>) -> Result<(), EngineError> {
    if offer.version != DEVICE_LINK_OFFER_VERSION {
        return Err(identity_error(format!(
            "unsupported device link offer version {}",
            offer.version
        )));
    }
    if offer.device_id.trim().is_empty() {
        return Err(identity_error("device link offer is missing a device id"));
    }
    if offer.nonce.trim().is_empty() {
        return Err(identity_error("device link offer is missing a nonce"));
    }
    decode_public_key(&offer.device_public_key, "device public key")?;
    if offer.expires_at <= offer.issued_at {
        return Err(identity_error("device link offer has an invalid expiry"));
    }
    if now > offer.expires_at {
        return Err(identity_error("device link offer has expired"));
    }
    Ok(())
}

fn decode_public_key(encoded: &str, what: &str) -> Result<Vec<u8>, EngineError> {
    let bytes = B64URL
        .decode(encoded)
        .map_err(|_| identity_error(format!("{what} is not base64url")))?;
    if bytes.len() != 32 {
        return Err(identity_error(format!(
            "{what} is not a 32-byte Ed25519 key"
        )));
    }
    Ok(bytes)
}

fn upsert_grant(grants: &mut Vec<DeviceGrant>, grant: DeviceGrant) {
    if let Some(existing) = grants
        .iter_mut()
        .find(|existing| existing.grant_id == grant.grant_id)
    {
        *existing = grant;
    } else {
        grants.push(grant);
    }
}

fn canonical_json(value: &serde_json::Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &serde_json::Value, out: &mut Vec<u8>) {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            out.push(b'{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                out.extend(serde_json::to_vec(key).unwrap_or_default());
                out.push(b':');
                write_canonical(&map[key], out);
            }
            out.push(b'}');
        }
        serde_json::Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        scalar => out.extend(serde_json::to_vec(scalar).unwrap_or_default()),
    }
}

fn identity_error(message: impl Into<String>) -> EngineError {
    EngineError::Other(format!("user identity: {}", message.into()))
}

fn read_private_json_or_default<T: Default + DeserializeOwned>(
    path: &Path,
) -> Result<T, EngineError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            identity_error(format!(
                "invalid identity document {}: {error}",
                path.display()
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_private_json<T: Serialize>(path: &Path, value: &T) -> Result<(), EngineError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| identity_error(format!("couldn't encode identity document: {error}")))?;
    bytes.push(b'\n');
    crate::runner::write_private_atomic(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_key_pkcs8(store: &UserIdentityStore) -> Vec<u8> {
        std::fs::read(store.user_key_path()).expect("user key file")
    }

    fn device_public_key(store: &UserIdentityStore) -> Vec<u8> {
        std::fs::read(store.device_key_path()).expect("device key file")
    }

    #[test]
    fn user_id_is_derived_from_the_public_key_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let store = UserIdentityStore::new(dir.path());
        let view = store.create_user_id().unwrap();
        assert!(view.user_id.is_valid());
        assert_eq!(
            view.user_id,
            user_id_from_public_key(&view.user_public_key).unwrap()
        );
        verify_user_id(&view.user_id, &view.user_public_key).unwrap();
        // Same key gives the same ID; repeated create does not rotate it.
        assert_eq!(store.create_user_id().unwrap(), view);
        assert_eq!(store.get_user_id().unwrap(), Some(view.clone()));

        // A supported key is 32 raw bytes; a changed public key changes the ID.
        let raw = B64URL.decode(&view.user_public_key).unwrap();
        assert_eq!(raw.len(), 32);
        let mut other = raw.clone();
        other[0] ^= 1;
        assert_ne!(
            derive_user_id(&raw),
            derive_user_id(&other),
            "the public key is part of the derivation"
        );
        let wrong = derive_user_id(&other);
        assert!(verify_user_id(&wrong, &view.user_public_key).is_err());
    }

    #[test]
    fn keys_are_persisted_0600_and_carry_the_right_key_types() {
        let dir = tempfile::tempdir().unwrap();
        let store = UserIdentityStore::new(dir.path());
        store.create_user_id().unwrap();
        store
            .create_device_link_offer("device-new", "Laptop", "macos")
            .unwrap();
        for path in [store.user_key_path(), store.device_key_path()] {
            let metadata = std::fs::metadata(&path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(metadata.permissions().mode() & 0o777, 0o600, "{path:?}");
            }
        }
        // User and device keys are distinct files and distinct keys.
        assert_ne!(user_key_pkcs8(&store), device_public_key(&store));
        let user_pair = Ed25519Secret::from_pkcs8(&user_key_pkcs8(&store)).unwrap();
        let device_pair = Ed25519Secret::from_pkcs8(&device_public_key(&store)).unwrap();
        assert_ne!(user_pair.public_b64(), device_pair.public_b64());
        assert_ne!(
            user_key_pkcs8(&store),
            device_public_key(&store),
            "keys are separate PKCS#8 files"
        );
    }

    #[test]
    fn device_link_round_trip_links_offer_answer_and_grant() {
        let holding_dir = tempfile::tempdir().unwrap();
        let new_dir = tempfile::tempdir().unwrap();
        let holding = UserIdentityStore::new(holding_dir.path());
        let new_device = UserIdentityStore::new(new_dir.path());
        let user = holding.create_user_id().unwrap();

        let offer = new_device
            .create_device_link_offer("device-new", "Laptop", "macos")
            .unwrap();
        // The device key is on the new device, not the holding device.
        assert!(!new_device.has_user_key().unwrap());
        assert_eq!(
            new_device.pending_device_link_offer().unwrap(),
            Some(offer.clone())
        );

        let answer = holding.approve_device_link_offer(&offer).unwrap();
        assert_eq!(answer.nonce, offer.nonce);
        assert_eq!(answer.grant.user_id, user.user_id);
        assert_eq!(answer.grant.device_id, "device-new");
        assert_eq!(answer.grant.device_public_key, offer.device_public_key);
        verify_device_grant(&answer.grant).unwrap();

        let saved = new_device
            .accept_device_link_answer(&offer, &answer)
            .unwrap();
        assert_eq!(saved, answer.grant);
        assert_eq!(new_device.list_device_grants().unwrap(), vec![saved]);
        assert_eq!(
            new_device.get_user_id().unwrap().unwrap().user_id,
            user.user_id
        );
        assert_eq!(holding.list_device_grants().unwrap().len(), 1);
        assert_eq!(
            new_device.pending_device_link_offer().unwrap(),
            None,
            "an accepted offer is consumed"
        );

        // Wire answer contains only public material, never the PKCS#8 keys.
        let answer_json = serde_json::to_string(&answer).unwrap();
        let grant_json = serde_json::to_string(&answer.grant).unwrap();
        for text in [&answer_json, &grant_json] {
            assert!(!text.contains("PRIVATE KEY"));
            assert!(!text.contains(&B64URL.encode(&user_key_pkcs8(&holding))));
            assert!(!text.contains(&B64URL.encode(&device_public_key(&new_device))));
        }
        // The new device has no user key at all, and its device key is only
        // its public half on the wire.
        assert!(!new_device.user_key_path().exists());
    }

    #[test]
    fn accepting_rejects_every_mismatched_link_field_without_saving() {
        let holding_dir = tempfile::tempdir().unwrap();
        let new_dir = tempfile::tempdir().unwrap();
        let holding = UserIdentityStore::new(holding_dir.path());
        let new_device = UserIdentityStore::new(new_dir.path());
        holding.create_user_id().unwrap();
        let offer = new_device
            .create_device_link_offer("device-new", "Laptop", "macos")
            .unwrap();
        let answer = holding.approve_device_link_offer(&offer).unwrap();

        let mut bad_nonce = answer.clone();
        bad_nonce.nonce = "other-nonce".into();
        assert!(
            new_device
                .accept_device_link_answer(&offer, &bad_nonce)
                .is_err()
        );

        let mut bad_device = answer.clone();
        bad_device.grant.device_id = "device-other".into();
        assert!(
            new_device
                .accept_device_link_answer(&offer, &bad_device)
                .is_err()
        );

        let mut other_offer = offer.clone();
        other_offer.device_public_key = B64URL.encode([9u8; 32]);
        assert!(
            new_device
                .accept_device_link_answer(&other_offer, &answer)
                .is_err()
        );
        let mut other_answer = answer.clone();
        other_answer.grant.device_public_key = B64URL.encode([8u8; 32]);
        assert!(
            new_device
                .accept_device_link_answer(&offer, &other_answer)
                .is_err()
        );

        let mut bad_user = answer.clone();
        bad_user.grant.user_id = UserId::new(format!("uid:{}", "0".repeat(64)));
        assert!(
            new_device
                .accept_device_link_answer(&offer, &bad_user)
                .is_err()
        );

        // The same mismatch on the re-signed grant is caught by signature and ID
        // derivation checks; no failed branch wrote a grant.
        assert!(new_device.list_device_grants().unwrap().is_empty());
        assert!(new_device.has_user_key().unwrap() == false);
        assert!(new_device.pending_device_link_offer().unwrap().is_some());

        // Fixing every field lets the valid answer save.
        assert!(
            new_device
                .accept_device_link_answer(&offer, &answer)
                .is_ok()
        );
        assert_eq!(new_device.list_device_grants().unwrap().len(), 1);
    }

    #[test]
    fn approving_without_a_holding_device_user_key_is_refused() {
        let new_dir = tempfile::tempdir().unwrap();
        let not_holding = UserIdentityStore::new(new_dir.path());
        let offer = not_holding
            .create_device_link_offer("device-new", "Laptop", "macos")
            .unwrap();
        // A fresh device has no user key: it cannot issue grants for itself or
        // anyone else.
        assert!(!not_holding.has_user_key().unwrap());
        let error = not_holding
            .approve_device_link_offer(&offer)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no user key"), "{error}");
        assert!(not_holding.list_device_grants().unwrap().is_empty());
    }

    #[test]
    fn grant_signature_is_domain_separated_from_plugin_and_other_payloads() {
        use crate::plugins::signing::{PAYLOAD_PREFIX, canonical_json, payload_for};
        use std::collections::BTreeMap;
        let dir = tempfile::tempdir().unwrap();
        let store = UserIdentityStore::new(dir.path());
        store.create_user_id().unwrap();
        let offer = store
            .create_device_link_offer("device-1", "Laptop", "macos")
            .unwrap();
        let answer = store.approve_device_link_offer(&offer).unwrap();
        let grant = answer.grant;
        verify_device_grant(&grant).unwrap();

        // The signed bytes start with the grant domain, not the plugin domain.
        let payload = grant_signing_payload(&grant);
        assert!(payload.starts_with(GRANT_SIGNING_DOMAIN.as_bytes()));
        assert!(!payload.starts_with(PAYLOAD_PREFIX.as_bytes()));
        assert_ne!(GRANT_SIGNING_DOMAIN, PAYLOAD_PREFIX);

        // A plugin-format signature with the same user key does not verify as
        // a grant signature.
        let pkcs8 = user_key_pkcs8(&store);
        let user_pair = Ed25519Secret::from_pkcs8(&pkcs8).unwrap();
        let plugin_manifest = serde_json::json!({ "id": "focus", "name": "Focus" });
        let plugin_payload = payload_for(
            PAYLOAD_PREFIX,
            &plugin_manifest,
            &user_pair.public_b64(),
            &BTreeMap::new(),
        );
        let mut forged = grant.clone();
        forged.signature = user_pair.sign_b64(&plugin_payload);
        assert!(verify_device_grant(&forged).is_err());

        // Changing any signed field breaks verification.
        let mut changed = grant.clone();
        changed.device_name = "Other".into();
        assert!(verify_device_grant(&changed).is_err());

        // The canonical payload is stable regardless of JSON key order.
        let value = grant_signing_value(&grant);
        assert_eq!(
            canonical_json(&value),
            canonical_json(
                &serde_json::from_str::<serde_json::Value>(&serde_json::to_string(&value).unwrap())
                    .unwrap()
            )
        );
    }

    #[test]
    fn shared_bot_release_signature_covers_header_and_both_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let store = UserIdentityStore::new(dir.path());
        let mut release = SharedBotRelease {
            shared_bot_id: "team".into(),
            epoch: 1,
            generation: 7,
            owner_device_id: "device-owner".into(),
            owner_user_id: format!("uid:{}", "a".repeat(64)),
            issued_at: Utc::now(),
            bot_digest: "b".repeat(64),
            memory_digest: "c".repeat(64),
            bot_snapshot: "Ym90".into(),
            memory_snapshot: "bWVtb3J5".into(),
            signature: String::new(),
        };
        store.sign_shared_bot_release(&mut release).unwrap();
        let public_key = store.device_public_key().unwrap().expect("device key");
        verify_shared_bot_release(&release, &public_key).unwrap();
        let payload = shared_bot_release_signing_payload(&release);
        assert!(payload.starts_with(zeron_proto::SHARED_BOT_RELEASE_DOMAIN.as_bytes()));

        let mut missing = release.clone();
        missing.signature.clear();
        let error = verify_shared_bot_release(&missing, &public_key).unwrap_err();
        assert!(error.to_string().contains("signature is missing"), "{error}");

        for changed in [
            {
                let mut value = release.clone();
                value.generation += 1;
                value
            },
            {
                let mut value = release.clone();
                value.owner_user_id = format!("uid:{}", "d".repeat(64));
                value
            },
            {
                let mut value = release.clone();
                value.bot_digest = "e".repeat(64);
                value
            },
            {
                let mut value = release.clone();
                value.bot_snapshot.push('x');
                value
            },
            {
                let mut value = release.clone();
                value.memory_snapshot.push('x');
                value
            },
        ] {
            assert!(
                verify_shared_bot_release(&changed, &public_key).is_err(),
                "every release field is signed"
            );
        }

        let other_dir = tempfile::tempdir().unwrap();
        let other = UserIdentityStore::new(other_dir.path());
        let other_public_key = {
            let mut copy = release.clone();
            other.sign_shared_bot_release(&mut copy).unwrap();
            other.device_public_key().unwrap().unwrap()
        };
        assert!(
            verify_shared_bot_release(&release, &other_public_key).is_err(),
            "only the trusted owner device key verifies"
        );
    }

    #[test]
    fn expired_offer_is_refused() {
        let holding_dir = tempfile::tempdir().unwrap();
        let new_dir = tempfile::tempdir().unwrap();
        let holding = UserIdentityStore::new(holding_dir.path());
        let new_device = UserIdentityStore::new(new_dir.path());
        holding.create_user_id().unwrap();
        let mut offer = new_device
            .create_device_link_offer("device-new", "Laptop", "macos")
            .unwrap();
        offer.issued_at = Utc::now() - Duration::hours(1);
        offer.expires_at = Utc::now() - Duration::minutes(1);
        assert!(holding.approve_device_link_offer(&offer).is_err());
        assert!(holding.list_device_grants().unwrap().is_empty());
    }
}
