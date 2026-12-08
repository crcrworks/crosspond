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
    assert_eq!(paired.name, None);
    // What a person pastes wrongly.
    assert!(PairedHost::parse("https://example.com/?token=x&pin=y").is_err());
    assert!(PairedHost::parse("crosspond-sync://host:1?token=t").is_err());
    assert!(PairedHost::parse(&format!(
        "crosspond-sync://host:1?token=t&pin={}",
        "z".repeat(64)
    ))
    .is_err());
}

// The phone's executor is Swift concurrency (UniFFI polls the future this crate
// returns on a task of the platform's own), so the pairing call is polled on a
// thread that never entered a Tokio runtime. A probe that awaited `reqwest`
// straight from the caller panicked there — "there is no reactor running, must
// be called from the context of a Tokio 1.x runtime" — before it sent anything
// (issue #215). The `#[tokio::test]` cases below hide that, because the test
// thread is already inside a runtime.
//
// This one is a plain `#[test]`: the host runs on its own runtime in its own
// thread, and the probe is polled here with no reactor of any kind.
#[test]
fn a_pairing_probed_outside_any_runtime_still_reaches_the_host() {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let host_thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let (server, _dir) = host().await;
            ready_tx.send(paired_from(&server)).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while done_rx.try_recv().is_err() && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            server.shutdown().await;
        });
    });
    let paired = ready_rx.recv().unwrap();
    futures::executor::block_on(paired.probe()).unwrap();
    done_tx.send(()).unwrap();
    host_thread.join().unwrap();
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

#[test]
fn a_pairing_string_carries_the_machines_name_as_the_host_prints_it() {
    // Issue #436 §4: the name a person sees on the host's own screen rides in
    // the string, so a paired device lists it under the same name (with a
    // space, and non-ASCII, both encoded and read back whole).
    let text = format!(
        "crosspond-sync://mac-studio.tail1234.ts.net:47821?token={}&pin={}&name=CRCR%E3%81%AEMac%20Studio",
        "a".repeat(64),
        "b".repeat(64)
    );
    let paired = PairedHost::parse(&text).unwrap();
    assert_eq!(paired.name.as_deref(), Some("CRCRのMac Studio"));
    assert_eq!(paired.display_name(), "CRCRのMac Studio");
    // A host that printed no name falls back to the address, not to "Local".
    let bare = PairedHost::parse(&format!(
        "crosspond-sync://box.tail1234.ts.net:47821?token={}&pin={}",
        "a".repeat(64),
        "b".repeat(64)
    ))
    .unwrap();
    assert_eq!(bare.display_name(), "box.tail1234.ts.net");
}

#[tokio::test]
async fn a_real_host_identifies_itself_as_crosspond_and_nothing_else_does() {
    let (server, _dir) = host().await;
    // What a discovery sweep asks, unauthenticated: the product, the machine
    // name the host's own screen shows, and the port it answers on.
    let identity = zeron_client::discovery::identify_host("127.0.0.1", server.port())
        .await
        .unwrap()
        .expect("a Crosspond host answers");
    assert!(identity.is_crosspond());
    assert_eq!(identity.name, server.device_name());
    assert_eq!(identity.port, server.port());
    assert!(identity.pairing);

    // A `/healthz` that says only "ok" (an older Crosspond, or any other
    // listener) is not a host: 200 alone proves nothing (issue #436 §2).
    let bare = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = bare.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = bare.accept().await {
            use tokio::io::AsyncWriteExt as _;
            let _ = socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                )
                .await;
        }
    });
    // The bare listener speaks no TLS, so the probe sees no identity at all:
    // "not a host", not an error.
    assert!(
        zeron_client::discovery::identify_host("127.0.0.1", port)
            .await
            .unwrap()
            .is_none()
    );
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
