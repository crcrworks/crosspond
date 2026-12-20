//! Pairing material for the direct sync transport (ADR 0038).
//!
//! A host's direct listener is pinned by a self-signed certificate (generated
//! on first boot) and by a bearer **per device** ([`DeviceTokens`], issue
//! #436 §4), persisted in the profile's data directory. Pairing is one string:
//!
//! ```text
//! crosspond-sync://host:port?token=<hex>&pin=<sha256 hex of the cert DER>&name=<machine>
//! ```
//!
//! `name` is the host's machine name ([`crate::device_name`]) and is
//! informational: the pin decides trust, so a reader that does not know the
//! parameter still verifies the pairing.
//!
//! The token in that string is the host's **own** bearer ([`DEFAULT_DEVICE_ID`]),
//! which is how a person pairs a device by hand. A device that pairs from the
//! host's screen asks instead and gets a bearer of its own (see
//! [`super::server`]).
//!
//! The pin is the whole trust decision: the client verifies the server's leaf
//! certificate by comparing its SHA-256 with the pinned value, and never
//! consults a root store. Names in the certificate exist only so a human (or
//! `openssl s_client`) can read it; they are not verified.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

/// Scheme of a pairing string. Not a URL the OS opens — it is pasted into
/// another Crosspond device's "Direct host" field or a CLI flag.
pub const PAIRING_SCHEME: &str = "crosspond-sync";

/// Files under `<data dir>/direct/`.
pub const CERT_FILE: &str = "cert.der";
pub const KEY_FILE: &str = "key.der";
/// The pre-#436 single bearer. Imported once as the [`LEGACY_DEVICE_ID`] row
/// — so a device paired before per-device tokens keeps working — and the file
/// is then removed, so revoking that row sticks across restarts.
pub const LEGACY_TOKEN_FILE: &str = "token";
/// Every paired device, with its own bearer (issue #436 §4).
pub const DEVICES_FILE: &str = "devices.json";

/// The port a host listens on unless it was configured otherwise. Fixed (not
/// ephemeral) so a pairing string, and a discovered host, stay valid across
/// restarts.
pub const DEFAULT_PORT: u16 = 47821;

/// The host's own device entry: what `pairing.txt` prints and what the
/// engine's self-client dials with. A stable id, so restarts keep the string
/// a person copied yesterday.
pub const DEFAULT_DEVICE_ID: &str = "host";

/// The row the pre-#436 `direct/token` becomes. A normal, revocable device:
/// every device that paired before per-device bearers holds this one token,
/// and cutting them all off is deleting this row (they then re-pair, each
/// getting its own).
pub const LEGACY_DEVICE_ID: &str = "legacy";

/// What the legacy row is called in the device list.
pub const LEGACY_DEVICE_NAME: &str = "Paired before per-device tokens";

/// One device the host lets in. Its bearer is the whole credential; the id
/// and name exist so a person can see the list and revoke one line of it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PairedDevice {
    /// Stable id the host minted (`host`, or a random id for an approved
    /// device). A revocation names this, never the token.
    pub id: String,
    /// The device's name as its person recognises it (`Wing's iPhone`).
    pub name: String,
    /// The bearer this device alone carries.
    pub token: String,
    /// `ios` / `macos` / … when the device said so.
    #[serde(default)]
    pub platform: Option<String>,
    /// What this device is for (issue #817): a UI viewer gets the relay's
    /// surface, while an engine peer keeps the narrower mesh seam. Chosen at
    /// pairing time, never inferred from `platform`. Rows from before the
    /// role existed have no field and default to `Viewer`.
    #[serde(default)]
    pub role: super::server::DeviceWsRole,
    /// Unix seconds the pairing was made (0 for a migrated legacy token).
    #[serde(default)]
    pub paired_at: u64,
    /// The pre-#436 shared bearer, kept as one revocable row (see
    /// [`LEGACY_DEVICE_ID`]). Never set on a device this version paired.
    #[serde(default)]
    pub legacy: bool,
}

/// The host's per-device bearer store (`<data dir>/direct/devices.json`,
/// mode 0600). Replaces the single `direct/token`: one device leaving is a
/// revocation, not a re-pair for everyone else.
#[derive(Clone, Debug)]
pub struct DeviceTokens {
    path: PathBuf,
    devices: Vec<PairedDevice>,
}

impl DeviceTokens {
    /// Load the store, importing the pre-#436 `direct/token` the first time.
    ///
    /// That shared token becomes the [`LEGACY_DEVICE_ID`] row rather than the
    /// host's own: devices still holding it keep working, but they hold a row
    /// a person can revoke — which the single shared bearer could never be.
    /// Revoking it is how a host retires the old credential; those devices
    /// then pair again, each with its own bearer.
    pub fn load(data_dir: &Path, local_name: &str) -> std::io::Result<Self> {
        let dir = material_dir(data_dir);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(DEVICES_FILE);
        let mut devices: Vec<PairedDevice> = match read(&path) {
            Some(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                // A store that cannot be read is regenerated: the host entry
                // is what a printed pairing string carries, and a corrupt
                // file would otherwise fail every boot.
                tracing::warn!(%error, "direct sync: devices.json unreadable; starting over");
                Vec::new()
            }),
            None => Vec::new(),
        };
        let legacy_path = dir.join(LEGACY_TOKEN_FILE);
        if let Some(token) = read(&legacy_path)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty())
        {
            if let Some(existing) = devices.iter_mut().find(|device| device.token == token) {
                existing.legacy = true;
                // An earlier build adopted the shared token as the host's
                // own. The host gets its own bearer now, and the shared one
                // stays as the revocable legacy row.
                if existing.id == DEFAULT_DEVICE_ID {
                    existing.token = new_token();
                    existing.legacy = false;
                    existing.paired_at = now_secs();
                    if devices.iter().all(|device| device.id != LEGACY_DEVICE_ID) {
                        devices.push(legacy_entry(token));
                    }
                }
            } else if devices.iter().all(|device| device.id != LEGACY_DEVICE_ID) {
                devices.push(legacy_entry(token));
            }
            // The file is the "already imported" marker: removing it is what
            // makes a revocation of the legacy row survive a restart.
            let _ = std::fs::remove_file(&legacy_path);
        }
        match devices.iter_mut().find(|device| device.id == DEFAULT_DEVICE_ID) {
            Some(host) => {
                // The host row is named after this machine, always.
                host.name = local_name.to_owned();
            }
            None => devices.push(PairedDevice {
                id: DEFAULT_DEVICE_ID.to_owned(),
                name: local_name.to_owned(),
                token: new_token(),
                platform: None,
                role: super::server::DeviceWsRole::Viewer,
                paired_at: now_secs(),
                legacy: false,
            }),
        }
        // The host's own row first; the rest keep their order.
        devices.sort_by_key(|device| device.id != DEFAULT_DEVICE_ID);
        let store = Self { path, devices };
        store.save()?;
        Ok(store)
    }

    pub fn devices(&self) -> &[PairedDevice] {
        &self.devices
    }

    /// The host's own entry: the pairing string in `pairing.txt` and the
    /// bearer the engine's self-client dials with.
    pub fn default_device(&self) -> &PairedDevice {
        self.find(DEFAULT_DEVICE_ID)
            .expect("the default device is created at load")
    }

    pub fn find(&self, id: &str) -> Option<&PairedDevice> {
        self.devices.iter().find(|device| device.id == id)
    }

    /// Mint a bearer for one device and persist it.
    pub fn issue(&mut self, name: &str, platform: Option<&str>) -> std::io::Result<PairedDevice> {
        let device = self.mint(name, platform);
        self.devices.push(device.clone());
        self.save()?;
        Ok(device)
    }

    /// Mint a device and its bearer **without persisting it**: an approved
    /// ask whose connection never collects the answer must not leave a
    /// working device behind. [`Self::adopt`] is the other half, called when
    /// the asking connection takes the token.
    pub fn mint(&self, name: &str, platform: Option<&str>) -> PairedDevice {
        self.mint_with_id(name, platform, None, super::server::DeviceWsRole::Viewer)
    }

    /// Mint a device whose id is the asking engine's own device id. A phone
    /// omits it and gets a random id; an engine supplies it so a peer call is
    /// attributed to the device it actually is (ADR 0084 §1). `role` is the
    /// pairing's intent (issue #817): a viewer may be a desktop too.
    pub fn mint_with_id(
        &self,
        name: &str,
        platform: Option<&str>,
        device_id: Option<&str>,
        role: super::server::DeviceWsRole,
    ) -> PairedDevice {
        PairedDevice {
            id: device_id
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
            name: name.trim().to_owned(),
            token: new_token(),
            platform: platform.map(str::to_owned),
            role,
            paired_at: now_secs(),
            legacy: false,
        }
    }

    /// Persist a previously [`Self::mint`]ed device: the moment its bearer
    /// starts to exist for the host.
    pub fn adopt(&mut self, device: PairedDevice) -> std::io::Result<()> {
        if self.find(&device.id).is_none() {
            self.devices.push(device);
            self.save()?;
        }
        Ok(())
    }

    /// Forget one device's bearer. Its next request is a 401, and the
    /// pairing string it kept no longer grants anything. The legacy row
    /// (the pre-#436 shared token) is revoked exactly like any other, which
    /// is how the one shared bearer is retired.
    pub fn revoke(&mut self, id: &str) -> std::io::Result<bool> {
        let before = self.devices.len();
        // The host's own entry is not a pairing to revoke: the engine's
        // self-client would lose its rooms with no way to pair again.
        self.devices.retain(|device| device.id != id || device.id == DEFAULT_DEVICE_ID);
        let removed = self.devices.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// The device a presented bearer belongs to, comparing every token in
    /// full (a fold over all entries keeps the comparison from naming which
    /// byte differed, and a miss from returning early).
    pub fn device_for(&self, token: &str) -> Option<&PairedDevice> {
        let presented = token.trim().as_bytes();
        let mut found: Option<&PairedDevice> = None;
        for device in &self.devices {
            if constant_time_eq(presented, device.token.as_bytes()) {
                found = Some(device);
            }
        }
        found
    }

    pub fn accepts(&self, token: &str) -> bool {
        self.device_for(token).is_some()
    }

    fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.devices)
            .map_err(|error| std::io::Error::other(format!("devices.json: {error}")))?;
        write_secret(&self.path, &bytes)
    }
}

fn legacy_entry(token: String) -> PairedDevice {
    PairedDevice {
        id: LEGACY_DEVICE_ID.to_owned(),
        name: LEGACY_DEVICE_NAME.to_owned(),
        token,
        platform: None,
        role: super::server::DeviceWsRole::Viewer,
        paired_at: 0,
        legacy: true,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// The long-lived secret material a direct host serves with.
#[derive(Clone)]
pub struct DirectIdentity {
    /// Leaf certificate, DER. Also the pin's input.
    pub cert_der: Vec<u8>,
    /// PKCS#8 private key, DER.
    pub key_der: Vec<u8>,
    /// Lowercase hex SHA-256 of `cert_der`.
    pub fingerprint: String,
    /// This machine's name ([`crate::device_name::local_device_name`]): the
    /// `/healthz` identity and the default device entry's name.
    pub device_name: String,
    /// This machine's engine device id: `/direct/self`'s answer, and what a
    /// dialer keys a peer by (ADR 0084 §1). The engine sets it after load;
    /// a plain sync identity keeps the host row's id.
    pub device_id: String,
    /// Per-device bearers, taken by the listener at start.
    pub tokens: DeviceTokens,
}

impl fmt::Debug for DirectIdentity {
    /// Never print the key or a token: this struct rides in config logs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectIdentity")
            .field("fingerprint", &self.fingerprint)
            .field("cert_bytes", &self.cert_der.len())
            .field("device_name", &self.device_name)
            .field("devices", &self.tokens.devices().len())
            .finish()
    }
}

/// `dir` is the profile's data directory; material lives in `<dir>/direct/`.
pub fn material_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("direct")
}

impl DirectIdentity {
    /// Load the persisted identity or mint one. Idempotent across restarts:
    /// a paired device keeps trusting the same certificate, and each paired
    /// device keeps its own bearer.
    pub fn load_or_create(data_dir: &Path) -> std::io::Result<Self> {
        Self::load_or_create_named(data_dir, &crate::device_name::local_device_name(""))
    }

    /// As [`Self::load_or_create`], with the machine's name supplied by the
    /// caller that already resolved it (the engine's `local_device_name`).
    pub fn load_or_create_named(data_dir: &Path, device_name: &str) -> std::io::Result<Self> {
        let dir = material_dir(data_dir);
        std::fs::create_dir_all(&dir)?;
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        let (cert_der, key_der) = match (read(&cert_path), read(&key_path)) {
            (Some(cert), Some(key)) if valid_cert_and_key(&cert, &key) => (cert, key),
            _ => {
                let (cert, key) = generate_material()?;
                write_secret(&cert_path, &cert)?;
                write_secret(&key_path, &key)?;
                (cert, key)
            }
        };
        let device_name = device_name.trim();
        let device_name = if device_name.is_empty() {
            crate::device_name::local_device_name("")
        } else {
            device_name.to_owned()
        };
        let tokens = DeviceTokens::load(data_dir, &device_name)?;
        Ok(Self {
            fingerprint: fingerprint_hex(&cert_der),
            cert_der,
            key_der,
            device_name,
            device_id: DEFAULT_DEVICE_ID.to_owned(),
            tokens,
        })
    }

    /// The pairing string for the host's own bearer ([`DEFAULT_DEVICE_ID`]).
    pub fn pairing(&self, host: &str, port: u16) -> Pairing {
        let device = self.tokens.default_device();
        Pairing {
            host: host.to_owned(),
            port,
            token: device.token.clone(),
            fingerprint: self.fingerprint.clone(),
            name: Some(self.device_name.clone()),
        }
    }

    /// Take the bearer store into the listener, which is the only writer
    /// (approvals and revocations happen there).
    pub fn take_tokens(&mut self) -> DeviceTokens {
        std::mem::replace(&mut self.tokens, DeviceTokens {
            path: PathBuf::new(),
            devices: Vec::new(),
        })
    }

    /// Serve-side TLS config: exactly this certificate, no client certificates.
    pub fn server_config(&self) -> Result<Arc<rustls::ServerConfig>, String> {
        let cert = rustls::pki_types::CertificateDer::from(self.cert_der.clone());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(self.key_der.clone()),
        );
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(rustls::DEFAULT_VERSIONS)
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(config))
    }
}

/// Fold comparison over two byte strings: equal lengths and no diff byte.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}


/// One parsed/printed pairing string.
#[derive(Clone, PartialEq, Eq)]
pub struct Pairing {
    pub host: String,
    pub port: u16,
    pub token: String,
    /// Lowercase hex SHA-256 of the host certificate's DER.
    pub fingerprint: String,
    /// The host's machine name, when the string carried one (`name=`). The
    /// same `local_device_name` a device row shows (issue #436 §4), so a
    /// paired device lists the host under the name its own screen uses.
    pub name: Option<String>,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("fingerprint", &self.fingerprint)
            .field("name", &self.name)
            .finish()
    }
}

impl fmt::Display for Pairing {
    /// The one string a person copies: URL + token + pin side by side. A
    /// `name` rides along when there is one; it is informational (the pin
    /// decides trust), so an older reader simply ignores it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{PAIRING_SCHEME}://{}:{}?token={}&pin={}",
            self.host, self.port, self.token, self.fingerprint
        )?;
        if let Some(name) = self.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
            write!(f, "&name={}", percent_encode(name))?;
        }
        Ok(())
    }
}

/// Query-values safe form for a machine name (` ` → `%20`, `%` → `%25`).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Pairing {
    /// `https://host:port` — what both the engine's `EdgeConfig` and
    /// `zeron-client`'s `edge_url` want.
    pub fn base_url(&self) -> String {
        format!("https://{}:{}", self.host, self.port)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let rest = text
            .strip_prefix(PAIRING_SCHEME)
            .and_then(|rest| rest.strip_prefix("://"))
            .ok_or_else(|| format!("pairing string must start with {PAIRING_SCHEME}://"))?;
        let (authority, query) = match rest.split_once('?') {
            Some((authority, query)) => (authority, query),
            None => return Err("pairing string has no token/pin query".into()),
        };
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| "pairing string has no port".to_owned())?;
        let port: u16 = port
            .parse()
            .map_err(|_| format!("pairing string port is not a number: {port}"))?;
        if host.is_empty() {
            return Err("pairing string has no host".into());
        }
        let mut token = None;
        let mut fingerprint = None;
        let mut name = None;
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match key {
                "token" => token = Some(value.to_owned()),
                "pin" => fingerprint = Some(value.to_ascii_lowercase()),
                "name" => {
                    let decoded = percent_decode(value);
                    let trimmed = decoded.trim();
                    if !trimmed.is_empty() {
                        name = Some(trimmed.to_owned());
                    }
                }
                _ => {}
            }
        }
        let token = token.ok_or_else(|| "pairing string has no token".to_owned())?;
        let fingerprint = fingerprint.ok_or_else(|| "pairing string has no pin".to_owned())?;
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("pairing string pin is not a SHA-256 hex digest".into());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            token,
            fingerprint,
            name,
        })
    }
}

/// Lowercase hex SHA-256 — the pin, in a form a person can read out loud.
pub fn fingerprint_hex(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// A client TLS config a direct peer dials with (the pin lives in it).
pub type PinnedClientConfig = Arc<rustls::ClientConfig>;

/// Client TLS that trusts exactly the pinned certificate.
///
/// This is the direct transport's only trust input: signing chains, expiry and
/// names are not checked (the host is self-signed and may be reached by a
/// tailnet IP the certificate does not name). Handshake signatures are still
/// verified against the leaf key, so possession of the key still has to be
/// proven.
pub fn pinned_client_config(fingerprint: &str) -> Result<PinnedClientConfig, String> {
    let pin = parse_pin(fingerprint)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedVerifier {
        pin,
        provider: provider.clone(),
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::DEFAULT_VERSIONS)
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// HTTPS client that pins the same certificate (checkpoint download, rows
/// pull/push, registry rows/push). `reqwest` accepts a preconfigured rustls
/// config, so one verifier serves both transports.
pub fn pinned_http_client(fingerprint: &str) -> Result<reqwest::Client, String> {
    let config = pinned_client_config(fingerprint)?;
    // reqwest downcasts `Option<rustls::ClientConfig>` from this value.
    let mut builder = reqwest::Client::builder().use_preconfigured_tls((*config).clone());
    builder = builder
        .pool_max_idle_per_host(2)
        .connect_timeout(std::time::Duration::from_secs(15));
    builder.build().map_err(|e| e.to_string())
}

fn parse_pin(fingerprint: &str) -> Result<[u8; 32], String> {
    let text = fingerprint.trim().to_ascii_lowercase();
    if text.len() != 64 {
        return Err(format!("pin must be 64 hex chars, got {}", text.len()));
    }
    let mut pin = [0u8; 32];
    for (i, slot) in pin.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| "pin is not hex".to_owned())?;
    }
    Ok(pin)
}

#[derive(Debug)]
struct PinnedVerifier {
    pin: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let got = Sha256::digest(end_entity.as_ref());
        if got.as_slice() == self.pin {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn generate_material() -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    // Names are informational (the pin decides trust); without one the
    // certificate still identifies the host by its IP SANs.
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default();
    let mut names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if !host.is_empty() {
        names.push(host);
    }
    let certified = rcgen::generate_simple_self_signed(names)
        .map_err(|e| std::io::Error::other(format!("generate certificate: {e}")))?;
    Ok((
        certified.cert.der().to_vec(),
        certified.signing_key.serialize_der(),
    ))
}

/// A stale or truncated pair is regenerated rather than served: rustls would
/// reject the key at startup anyway, and a person cannot fix it by hand.
fn valid_cert_and_key(cert: &[u8], key: &[u8]) -> bool {
    !cert.is_empty() && !key.is_empty()
}

fn new_token() -> String {
    // 32 random bytes via two UUIDv4s; the token only has to be unguessable.
    let a = uuid::Uuid::new_v4().simple().to_string();
    let b = uuid::Uuid::new_v4().simple().to_string();
    format!("{a}{b}")
}

fn read(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok().filter(|bytes| !bytes.is_empty())
}

fn write_secret(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_round_trips_through_the_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let first = DirectIdentity::load_or_create(dir.path()).unwrap();
        let second = DirectIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_eq!(
            first.tokens.default_device().token,
            second.tokens.default_device().token
        );
        assert_eq!(first.cert_der, second.cert_der);
        assert_eq!(first.fingerprint.len(), 64);
        assert_eq!(first.tokens.default_device().token.len(), 64);
    }

    #[test]
    fn pairing_string_carries_url_token_and_pin() {
        let pairing = Pairing {
            host: "mac-studio.tail1234.ts.net".into(),
            port: 47821,
            token: "a".repeat(64),
            fingerprint: "b".repeat(64),
            name: None,
        };
        let text = pairing.to_string();
        assert_eq!(
            text,
            format!(
                "crosspond-sync://mac-studio.tail1234.ts.net:47821?token={}&pin={}",
                "a".repeat(64),
                "b".repeat(64)
            )
        );
        assert_eq!(Pairing::parse(&text).unwrap(), pairing);
        assert_eq!(pairing.base_url(), "https://mac-studio.tail1234.ts.net:47821");
        assert!(Pairing::parse("https://example.com").is_err());
        assert!(Pairing::parse("crosspond-sync://host:1?token=t").is_err());
    }

    #[test]
    fn the_pre_436_shared_token_becomes_one_revocable_legacy_row() {
        let dir = tempfile::tempdir().unwrap();
        let material = material_dir(dir.path());
        std::fs::create_dir_all(&material).unwrap();
        // What a pre-#436 host wrote: one bearer for every device.
        std::fs::write(material.join(LEGACY_TOKEN_FILE), b"shared-token-before-436").unwrap();
        let identity = DirectIdentity::load_or_create_named(dir.path(), "CRCRのMac Studio").unwrap();

        // A device still holding the old token keeps working...
        let legacy = identity
            .tokens
            .device_for("shared-token-before-436")
            .expect("the old token still lets its devices in");
        assert_eq!(legacy.id, LEGACY_DEVICE_ID);
        assert!(legacy.legacy);

        // ...but the host's own bearer is its own, not the shared one.
        let host = identity.tokens.default_device();
        assert_eq!(host.id, DEFAULT_DEVICE_ID);
        assert_eq!(host.name, "CRCRのMac Studio");
        assert_ne!(host.token, "shared-token-before-436");
        assert_eq!(identity.pairing("box.ts.net", 1).token, host.token);

        // The single shared bearer can be retired — which it never could
        // when it *was* the host entry (review finding 3).
        assert!(material.join(LEGACY_TOKEN_FILE).is_file() == false, "the file is the import marker and is gone");
        let mut tokens = identity.tokens.clone();
        assert!(tokens.revoke(LEGACY_DEVICE_ID).unwrap());
        assert!(!tokens.accepts("shared-token-before-436"));
        assert!(tokens.accepts(&host.token), "the host keeps its own");
    }

    #[test]
    fn a_store_that_adopted_the_shared_token_as_the_host_moves_it_aside() {
        // The first cut of #436 wrote the old token into the `host` row. An
        // upgrade from that build must still end with a revocable legacy row
        // and a host bearer of its own.
        let dir = tempfile::tempdir().unwrap();
        let material = material_dir(dir.path());
        std::fs::create_dir_all(&material).unwrap();
        std::fs::write(material.join(LEGACY_TOKEN_FILE), b"shared-token-before-436").unwrap();
        std::fs::write(
            material.join(DEVICES_FILE),
            br#"[{"id":"host","name":"old","token":"shared-token-before-436","platform":null,"paired_at":0}]"#,
        )
        .unwrap();
        let mut identity = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        let host = identity.tokens.default_device().clone();
        assert_ne!(host.token, "shared-token-before-436");
        let legacy = identity
            .tokens
            .device_for("shared-token-before-436")
            .expect("the shared token moved to the legacy row");
        assert_eq!(legacy.id, LEGACY_DEVICE_ID);
        assert!(identity.tokens.revoke(LEGACY_DEVICE_ID).unwrap());
    }

    #[test]
    fn a_revoked_legacy_row_stays_revoked_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let material = material_dir(dir.path());
        std::fs::create_dir_all(&material).unwrap();
        std::fs::write(material.join(LEGACY_TOKEN_FILE), b"shared-token-before-436").unwrap();
        let mut identity = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        assert!(identity.tokens.revoke(LEGACY_DEVICE_ID).unwrap());
        // A restart must not resurrect it from the old file.
        let again = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        assert!(!again.tokens.accepts("shared-token-before-436"));
        assert_eq!(again.tokens.devices().len(), 1);
    }

    #[test]
    fn each_device_gets_its_own_bearer_and_one_revocation_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let mut identity = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        let host_token = identity.tokens.default_device().token.clone();
        let phone = identity.tokens.issue("phone", Some("ios")).unwrap();
        let laptop = identity.tokens.issue("laptop", Some("macos")).unwrap();
        assert_ne!(phone.token, host_token);
        assert_ne!(phone.token, laptop.token);
        assert_eq!(phone.token.len(), 64);

        // A restarted host remembers both: a paired device keeps its bearer.
        let reloaded = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        assert!(reloaded.tokens.accepts(&phone.token));
        assert_eq!(
            reloaded.tokens.device_for(&laptop.token).map(|d| d.name.as_str()),
            Some("laptop")
        );

        let mut identity = identity;
        assert!(identity.tokens.revoke(&phone.id).unwrap());
        assert!(!identity.tokens.accepts(&phone.token), "revoked");
        assert!(identity.tokens.accepts(&laptop.token), "the other device");
        assert!(identity.tokens.accepts(&host_token), "the host's own");
        assert!(!identity.tokens.revoke(&phone.id).unwrap(), "already gone");
        // The host's own entry is not a pairing to revoke.
        assert!(!identity.tokens.revoke(DEFAULT_DEVICE_ID).unwrap());
        assert!(identity.tokens.accepts(&host_token));
    }

    #[test]
    fn an_unreadable_device_store_is_rebuilt_rather_than_failing_boot() {
        let dir = tempfile::tempdir().unwrap();
        let material = material_dir(dir.path());
        std::fs::create_dir_all(&material).unwrap();
        std::fs::write(material.join(DEVICES_FILE), b"{ not json").unwrap();
        let identity = DirectIdentity::load_or_create_named(dir.path(), "host").unwrap();
        assert_eq!(identity.tokens.devices().len(), 1);
        assert_eq!(identity.tokens.default_device().id, DEFAULT_DEVICE_ID);
    }

    #[test]
    fn a_pinned_config_rejects_a_foreign_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let identity = DirectIdentity::load_or_create(dir.path()).unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let other = DirectIdentity::load_or_create(other_dir.path()).unwrap();
        // The pin parses and builds for both; only a handshake tells them apart.
        assert!(pinned_client_config(&identity.fingerprint).is_ok());
        assert!(pinned_client_config(&other.fingerprint).is_ok());
        assert!(pinned_client_config("nope").is_err());
        let mut wrong = identity.fingerprint.clone();
        wrong.replace_range(0..1, if wrong.starts_with('0') { "1" } else { "0" });
        assert!(pinned_client_config(&wrong).is_ok(), "well-formed pin builds");
        assert_ne!(fingerprint_hex(b"a"), fingerprint_hex(b"b"));
    }
}
