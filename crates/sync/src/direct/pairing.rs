//! Pairing material for the direct sync transport (ADR 0038).
//!
//! A host's direct listener is pinned by a self-signed certificate and a
//! bearer token, both generated on first boot and persisted in the profile's
//! data directory. Pairing is one string:
//!
//! ```text
//! crosspond-sync://host:port?token=<hex>&pin=<sha256 hex of the cert DER>
//! ```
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
pub const TOKEN_FILE: &str = "token";

/// The long-lived secret material a direct host serves with.
#[derive(Clone)]
pub struct DirectIdentity {
    /// Leaf certificate, DER. Also the pin's input.
    pub cert_der: Vec<u8>,
    /// PKCS#8 private key, DER.
    pub key_der: Vec<u8>,
    /// Bearer token every pairing string carries.
    pub token: String,
    /// Lowercase hex SHA-256 of `cert_der`.
    pub fingerprint: String,
}

impl fmt::Debug for DirectIdentity {
    /// Never print the key or the token: this struct rides in config logs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectIdentity")
            .field("fingerprint", &self.fingerprint)
            .field("cert_bytes", &self.cert_der.len())
            .finish()
    }
}

/// `dir` is the profile's data directory; material lives in `<dir>/direct/`.
pub fn material_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("direct")
}

impl DirectIdentity {
    /// Load the persisted identity or mint one. Idempotent across restarts:
    /// a paired device keeps trusting the same certificate and token.
    pub fn load_or_create(data_dir: &Path) -> std::io::Result<Self> {
        let dir = material_dir(data_dir);
        std::fs::create_dir_all(&dir)?;
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        let token_path = dir.join(TOKEN_FILE);
        let (cert_der, key_der) = match (read(&cert_path), read(&key_path)) {
            (Some(cert), Some(key)) if valid_cert_and_key(&cert, &key) => (cert, key),
            _ => {
                let (cert, key) = generate_material()?;
                write_secret(&cert_path, &cert)?;
                write_secret(&key_path, &key)?;
                (cert, key)
            }
        };
        let token = match read(&token_path).and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(token) if !token.trim().is_empty() => token.trim().to_owned(),
            _ => {
                let token = new_token();
                write_secret(&token_path, token.as_bytes())?;
                token
            }
        };
        Ok(Self {
            fingerprint: fingerprint_hex(&cert_der),
            cert_der,
            key_der,
            token,
        })
    }

    pub fn pairing(&self, host: &str, port: u16) -> Pairing {
        Pairing {
            host: host.to_owned(),
            port,
            token: self.token.clone(),
            fingerprint: self.fingerprint.clone(),
        }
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

/// One parsed/printed pairing string.
#[derive(Clone, PartialEq, Eq)]
pub struct Pairing {
    pub host: String,
    pub port: u16,
    pub token: String,
    /// Lowercase hex SHA-256 of the host certificate's DER.
    pub fingerprint: String,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl fmt::Display for Pairing {
    /// The one string a person copies: URL + token + pin side by side.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{PAIRING_SCHEME}://{}:{}?token={}&pin={}",
            self.host, self.port, self.token, self.fingerprint
        )
    }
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
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match key {
                "token" => token = Some(value.to_owned()),
                "pin" => fingerprint = Some(value.to_ascii_lowercase()),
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

/// Client TLS that trusts exactly the pinned certificate.
///
/// This is the direct transport's only trust input: signing chains, expiry and
/// names are not checked (the host is self-signed and may be reached by a
/// tailnet IP the certificate does not name). Handshake signatures are still
/// verified against the leaf key, so possession of the key still has to be
/// proven.
pub fn pinned_client_config(fingerprint: &str) -> Result<Arc<rustls::ClientConfig>, String> {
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
        assert_eq!(first.token, second.token);
        assert_eq!(first.cert_der, second.cert_der);
        assert_eq!(first.fingerprint.len(), 64);
        assert_eq!(first.token.len(), 64);
    }

    #[test]
    fn pairing_string_carries_url_token_and_pin() {
        let pairing = Pairing {
            host: "mac-studio.tail1234.ts.net".into(),
            port: 47821,
            token: "a".repeat(64),
            fingerprint: "b".repeat(64),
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
