//! The HTTP client every edge/direct-host call shares, plus the bearer a
//! device presents — and the JWT helper still used to time a token out.
//!
//! There is no account any more (ADR 0083, issue #436 phase 4): the WorkOS
//! authorize URL, the code exchange, the organization listing and the rotating
//! refresh pair are gone with it. What a client presents now is one of two
//! things, and neither rotates:
//!
//! - a paired host's bearer (`Credentials::Direct`), fixed for the pairing;
//! - a dev bearer (`Credentials::Dev`), fixed for the launch.
//!
//! so [`TokenProvider`] is a plain reader of it.

use std::sync::OnceLock;
use std::time::Duration;

use crate::config::Credentials;
use crate::error::{ClientError, Result};
use crate::events::EventPump;

/// Production edge (edge/wrangler.jsonc, Minecraft-style hosted rooms a
/// `Credentials::Dev` bearer can still reach).
pub const PRODUCTION_EDGE_URL: &str = "https://edge.zeron.sh";

pub(crate) fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client")
    })
}

/// The bearer this client presents to its host, and the events a platform
/// would hear about it. A fixed bearer never expires, so nothing is emitted.
pub(crate) struct TokenProvider {
    bearer: Bearer,
    /// Kept so a failed request can still be attributed to its client (and so
    /// the type stays shape-compatible with the platforms that build it).
    #[allow(dead_code)]
    events: std::sync::Arc<EventPump>,
}

enum Bearer {
    /// The bearer is this string, for this client's whole life.
    Static(String),
    /// Demo mode: no host, no bearer.
    None,
}

impl TokenProvider {
    pub(crate) fn new(
        credentials: &Credentials,
        _edge_url: &str,
        events: std::sync::Arc<EventPump>,
    ) -> Self {
        let bearer = match credentials {
            Credentials::Demo(_) => Bearer::None,
            // A paired host's bearer never expires and never refreshes.
            Credentials::Direct { token } => Bearer::Static(token.clone()),
            Credentials::Dev { user_id, org_id } => Bearer::Static(if org_id.is_empty() {
                user_id.clone()
            } else {
                format!("{user_id}@{org_id}")
            }),
        };
        Self { bearer, events }
    }

    /// The current bearer. Nothing rotates it, so this cannot fail for a
    /// reason a retry would fix: a client with no host (demo) says so.
    pub(crate) async fn bearer(&self) -> Result<String> {
        match &self.bearer {
            Bearer::Static(bearer) => Ok(bearer.clone()),
            Bearer::None => Err(ClientError::Auth(
                "demo mode has no host credentials".into(),
            )),
        }
    }
}

/// Decode a JWT's `exp` claim (seconds). `None` for anything unparseable.
pub fn jwt_expiry(jwt: &str) -> Option<i64> {
    let mut segments = jwt.split('.');
    let (_, payload, _) = (segments.next()?, segments.next()?, segments.next()?);
    let bytes = base64url_decode(payload)?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("exp")?.as_f64().map(|exp| exp as i64)
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &c in input.as_bytes() {
        if c == b'=' {
            break;
        }
        buffer = (buffer << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Credentials;

    #[test]
    fn jwt_expiry_reads_the_exp_claim() {
        // {"exp": 4102444800}
        let claims = base64url_encode(br#"{"exp":4102444800}"#);
        assert_eq!(jwt_expiry(&format!("e30.{claims}.sig")), Some(4_102_444_800));
        assert_eq!(jwt_expiry("not-a-jwt"), None);
    }

    fn base64url_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[(n >> 6) as usize & 63] as char);
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[n as usize & 63] as char);
            }
        }
        out
    }

    #[tokio::test]
    async fn a_direct_bearer_is_the_pairing_token_and_never_rotates() {
        let events = crate::events::EventPump::new(std::sync::Arc::new(
            crate::events::NullListener,
        ));
        let provider = TokenProvider::new(
            &Credentials::Direct {
                token: "host-token".into(),
            },
            PRODUCTION_EDGE_URL,
            events,
        );
        assert_eq!(provider.bearer().await.unwrap(), "host-token");
        assert_eq!(provider.bearer().await.unwrap(), "host-token");
    }

    #[tokio::test]
    async fn a_dev_bearer_is_user_at_org() {
        let events = crate::events::EventPump::new(std::sync::Arc::new(
            crate::events::NullListener,
        ));
        let provider = TokenProvider::new(
            &Credentials::Dev {
                user_id: "u1".into(),
                org_id: "o1".into(),
            },
            "http://localhost:1",
            events,
        );
        assert_eq!(provider.bearer().await.unwrap(), "u1@o1");
    }

    #[tokio::test]
    async fn a_demo_has_no_bearer() {
        let events = crate::events::EventPump::new(std::sync::Arc::new(
            crate::events::NullListener,
        ));
        let provider = TokenProvider::new(
            &Credentials::Demo(Default::default()),
            PRODUCTION_EDGE_URL,
            events,
        );
        assert!(matches!(
            provider.bearer().await,
            Err(ClientError::Auth(_))
        ));
    }
}
