//! Wire types for Shared Bot v2 user identity and device linking.
//!
//! A User ID is a public identifier derived from an Ed25519 user key. A
//! [`DeviceGrant`] binds that User ID and its user public key to one device's
//! engine id and Ed25519 device key. The grant is signed by the user key; no
//! private key is ever part of these wire values.

use std::fmt;
use std::ops::Deref;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Prefix of every User ID string.
pub const USER_ID_PREFIX: &str = "uid:";
/// Length of the lowercase hexadecimal SHA-256 digest after the prefix.
pub const USER_ID_HEX_LEN: usize = 64;
/// Current [`DeviceGrant`] wire version.
pub const DEVICE_GRANT_VERSION: u32 = 1;
/// Current [`DeviceLinkOffer`] wire version.
pub const DEVICE_LINK_OFFER_VERSION: u32 = 1;

fn default_grant_version() -> u32 {
    DEVICE_GRANT_VERSION
}

fn default_offer_version() -> u32 {
    DEVICE_LINK_OFFER_VERSION
}

fn default_now() -> DateTime<Utc> {
    Utc::now()
}

fn default_offer_expiry() -> DateTime<Utc> {
    Utc::now() + chrono::Duration::minutes(10)
}

/// A public User ID: `uid:` followed by 64 lowercase hexadecimal characters.
///
/// The derivation from the user public key lives in the engine's
/// `user_identity` module; this wire type keeps the shape and spelling stable
/// for every RPC and document row.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UserId(pub String);

impl UserId {
    /// Whether `value` has the exact `uid:<64 lowercase hex>` shape.
    pub fn is_valid_str(value: &str) -> bool {
        let Some(hex) = value.strip_prefix(USER_ID_PREFIX) else {
            return false;
        };
        hex.len() == USER_ID_HEX_LEN
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }

    /// Parse a User ID only when it has the exact wire shape.
    pub fn parse(value: &str) -> Option<Self> {
        Self::is_valid_str(value).then(|| Self(value.to_string()))
    }

    /// Construct a User ID from an already checked string.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_valid(&self) -> bool {
        Self::is_valid_str(&self.0)
    }

    /// A short display spelling (never the full key material): `uid:1234…abcd`.
    pub fn short(&self) -> String {
        let value = self.as_str();
        if value.len() <= 16 {
            return value.to_string();
        }
        format!("{}…{}", &value[..12], &value[value.len() - 4..])
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Deref for UserId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for UserId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for UserId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<String> for UserId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for UserId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<UserId> for String {
    fn from(value: UserId) -> Self {
        value.0
    }
}

impl PartialEq<str> for UserId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for UserId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<String> for UserId {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl PartialEq<UserId> for str {
    fn eq(&self, other: &UserId) -> bool {
        self == other.0
    }
}

impl PartialEq<UserId> for &str {
    fn eq(&self, other: &UserId) -> bool {
        *self == other.0
    }
}

impl PartialEq<UserId> for String {
    fn eq(&self, other: &UserId) -> bool {
        *self == other.0
    }
}

/// A user-signed proof that one engine device id owns one device key under a
/// User ID. Grants have no expiry; Shared Bot device rows decide revocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceGrant {
    #[serde(default = "default_grant_version")]
    pub version: u32,
    pub grant_id: String,
    pub user_id: UserId,
    /// Base64url (no padding) raw Ed25519 user public key.
    pub user_public_key: String,
    /// The existing engine device id.
    pub device_id: String,
    /// Base64url (no padding) raw Ed25519 device public key.
    pub device_public_key: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default = "default_now")]
    pub issued_at: DateTime<Utc>,
    /// Base64url (no padding) user-key signature over the grant's domain-
    /// prefixed canonical JSON.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
}

impl DeviceGrant {
    /// A grant without its signature, ready for canonical signing.
    pub fn unsigned(&self) -> Self {
        let mut grant = self.clone();
        grant.signature.clear();
        grant
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_public_key(&self) -> &str {
        &self.device_public_key
    }

    pub fn user_id(&self) -> &UserId {
        &self.user_id
    }
}

/// The short-lived offer a new device shows to the holding device (QR or
/// copied text). Approval signs a [`DeviceGrant`] for this device key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLinkOffer {
    #[serde(default = "default_offer_version")]
    pub version: u32,
    pub device_id: String,
    /// Base64url (no padding) raw Ed25519 device public key.
    pub device_public_key: String,
    /// Disposable, cryptographically random nonce echoed by the answer.
    pub nonce: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default = "default_now")]
    pub issued_at: DateTime<Utc>,
    #[serde(default = "default_offer_expiry")]
    pub expires_at: DateTime<Utc>,
}

/// The holding device's signed answer to a [`DeviceLinkOffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLinkAnswer {
    /// The offer's nonce, binding this answer to that one offer.
    pub nonce: String,
    /// The signed device grant. It carries only public keys and public fields.
    pub grant: DeviceGrant,
}

impl DeviceLinkAnswer {
    pub fn device_id(&self) -> &str {
        &self.grant.device_id
    }

    pub fn device_public_key(&self) -> &str {
        &self.grant.device_public_key
    }

    pub fn user_id(&self) -> &UserId {
        &self.grant.user_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn user_id_wire_shape_is_strict() {
        let hex = "a".repeat(64);
        let good = format!("uid:{hex}");
        assert!(UserId::is_valid_str(&good));
        assert_eq!(UserId::parse(&good).unwrap().as_str(), good);
        assert!(UserId::parse(&format!("uid:{}", "A".repeat(64))).is_none());
        assert!(UserId::parse(&format!("uid:{}", "a".repeat(63))).is_none());
        assert!(UserId::parse(&format!("xid:{hex}")).is_none());
        assert!(UserId::parse(&format!("uid:{hex}0")).is_none());
        assert_eq!(UserId::new(good.clone()), good);
    }

    #[test]
    fn device_grant_round_trips_camel_case_json() {
        let grant = DeviceGrant {
            version: DEVICE_GRANT_VERSION,
            grant_id: "grant-1".into(),
            user_id: UserId::new(format!("uid:{}", "b".repeat(64))),
            user_public_key: "user-pk".into(),
            device_id: "device-1".into(),
            device_public_key: "device-pk".into(),
            device_name: "Laptop".into(),
            platform: "macos".into(),
            issued_at: Utc.with_ymd_and_hms(2026, 12, 31, 12, 0, 0).unwrap(),
            signature: "sig".into(),
        };
        let value = serde_json::to_value(&grant).unwrap();
        assert_eq!(value["userId"], grant.user_id.as_str());
        assert_eq!(value["devicePublicKey"], "device-pk");
        assert_eq!(value["deviceName"], "Laptop");
        let again: DeviceGrant = serde_json::from_value(value).unwrap();
        assert_eq!(again, grant);
    }
}
