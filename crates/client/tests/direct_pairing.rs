//! Pairing by string (ADR 0039): what a phone checks before it keeps a host.
//!
//! The probe runs against a real [`DirectServer`] — the listener the host
//! engine serves — so the assertions are about the wire, not a mock: the
//! pinned handshake, the bearer, and the two failures a person can cause by
//! pasting the wrong thing.

use std::net::SocketAddr;

use zeron_client::{ClientError, PairedHost};
use zeron_sync::direct::{DirectIdentity, DirectServer};

async fn host() -> (DirectServer, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let identity = DirectIdentity::load_or_create(dir.path()).unwrap();
    let bind = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
    let server = DirectServer::start(bind, identity).await.unwrap();
    (server, dir)
}

fn paired_from(server: &DirectServer) -> PairedHost {
    PairedHost::parse(&server.pairing("127.0.0.1").to_string()).unwrap()
}

#[test]
fn a_pairing_string_carries_the_url_the_token_and_the_pin() {
    let text = format!(
        "crosspond-sync://mac-studio.tail1234.ts.net:47821?token={}&pin={}",
        "a".repeat(64),
        "b".repeat(64)
    );
    let paired = PairedHost::parse(&text).unwrap();
    assert_eq!(paired.host, "mac-studio.tail1234.ts.net");
    assert_eq!(paired.port, 47821);
    assert_eq!(paired.url, "https://mac-studio.tail1234.ts.net:47821");
    assert_eq!(paired.token, "a".repeat(64));
    assert_eq!(paired.fingerprint, "b".repeat(64));
    // What a person pastes wrongly.
    assert!(PairedHost::parse("https://example.com/?token=x&pin=y").is_err());
    assert!(PairedHost::parse("crosspond-sync://host:1?token=t").is_err());
    assert!(PairedHost::parse(&format!(
        "crosspond-sync://host:1?token=t&pin={}",
        "z".repeat(64)
    ))
    .is_err());
}

#[tokio::test]
async fn a_correct_pairing_probes_clean() {
    let (server, _dir) = host().await;
    paired_from(&server).probe().await.unwrap();
}

#[tokio::test]
async fn a_wrong_pin_names_the_certificate() {
    let (server, _dir) = host().await;
    let mut paired = paired_from(&server);
    paired.fingerprint = "0".repeat(64);
    match paired.probe().await {
        Err(ClientError::Auth(message)) => {
            assert!(message.contains("certificate"), "{message}");
        }
        other => panic!("expected an auth failure, got {other:?}"),
    }
}

#[tokio::test]
async fn a_token_the_host_did_not_mint_is_named() {
    let (server, _dir) = host().await;
    let mut paired = paired_from(&server);
    paired.token = "0".repeat(64);
    match paired.probe().await {
        Err(ClientError::Auth(message)) => {
            assert!(message.contains("token"), "{message}");
        }
        other => panic!("expected an auth failure, got {other:?}"),
    }
}

#[tokio::test]
async fn a_host_that_is_not_there_reads_as_unreachable() {
    let (server, _dir) = host().await;
    let paired = paired_from(&server);
    server.shutdown().await;
    match paired.probe().await {
        Err(ClientError::Network(message)) => {
            assert!(message.contains("couldn't reach"), "{message}");
        }
        other => panic!("expected a network failure, got {other:?}"),
    }
}
