//! Pairing without a pasted string (issue #436 §2–3): a device that found a
//! host asks to be paired, and collects the bearer a person at the host
//! approved. The host is a real [`DirectServer`], so what is asserted is the
//! wire — the pinned ask, the secret only this device holds, and the bearer
//! that comes back once.

use std::net::SocketAddr;
use std::time::Duration;

use zeron_client::{PairAsk, PairedHost};
use zeron_sync::direct::{DirectIdentity, DirectServer};

async fn host() -> (std::sync::Arc<DirectServer>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let identity = DirectIdentity::load_or_create(dir.path()).unwrap();
    let bind = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
    let server = DirectServer::start(bind, identity).await.unwrap();
    (std::sync::Arc::new(server), dir)
}

/// A person at the host clicking Approve on this device's ask, as soon as it
/// is there (the device polls while this looks for the row).
async fn approve_when_it_asks(server: std::sync::Arc<DirectServer>, name: &'static str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if let Some(ask) = server
            .pending_pair_requests()
            .into_iter()
            .find(|ask| ask.name == name)
        {
            assert!(
                server.approve_pairing(&ask.id).is_some(),
                "the ask was still live"
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the device never asked to be paired");
}

#[tokio::test]
async fn a_device_asks_and_collects_the_bearer_a_person_approved() {
    let (server, _dir) = host().await;
    let fingerprint = server.fingerprint().to_owned();
    let port = server.port();
    let approver = tokio::spawn(approve_when_it_asks(server.clone(), "Wing's iPhone"));

    let asked = zeron_client::request_pairing(
        "127.0.0.1",
        port,
        &fingerprint,
        "Wing's iPhone",
        Some("ios"),
    )
    .await
    .expect("the ask reaches the host");
    approver.await.unwrap();

    let (device_id, token) = match &asked {
        PairAsk::Approved { device_id, token } => (device_id.clone(), token.clone()),
        other => panic!("expected an approval, got {other:?}"),
    };
    assert!(!device_id.is_empty());
    assert!(!token.is_empty());
    assert_ne!(
        token,
        server.token(),
        "one bearer per device, not the host's"
    );

    // The answer is an ordinary pairing: the same shape a pasted string
    // parses into, and it works as one.
    let paired: PairedHost = asked
        .paired("127.0.0.1", port, &fingerprint, Some("CRCR's Mac Studio"))
        .expect("an approved ask makes a pairing");
    assert_eq!(paired.host, "127.0.0.1");
    assert_eq!(paired.port, port);
    assert_eq!(paired.url, format!("https://127.0.0.1:{port}"));
    assert_eq!(paired.token, token);
    assert_eq!(paired.fingerprint, fingerprint);
    assert_eq!(paired.name.as_deref(), Some("CRCR's Mac Studio"));
    paired.probe().await.expect("the minted bearer is accepted");

    // The host lists the device it let in, and the ask is gone from the
    // waiting list (it was collected).
    assert!(
        server
            .devices()
            .iter()
            .any(|device| device.id == device_id && device.name == "Wing's iPhone"),
        "the approved device is in the host's list"
    );
    assert!(server.pending_pair_requests().is_empty());
}

/// Issue #1200: an engine enrolling as a peer says `role: "peer"` and carries
/// its own engine device id, and the host mints the bearer for that id as a
/// peer — not a viewer row.
#[tokio::test]
async fn an_engine_asks_as_a_peer_and_gets_a_peer_bearer_for_its_own_id() {
    let (server, _dir) = host().await;
    let fingerprint = server.fingerprint().to_owned();
    let port = server.port();
    let approver = tokio::spawn(approve_when_it_asks(server.clone(), "Engine B"));

    let asked = zeron_client::request_peer_pairing(
        "127.0.0.1",
        port,
        &fingerprint,
        "Engine B",
        Some("macos"),
        "device-b",
    )
    .await
    .expect("the peer ask reaches the host");
    approver.await.unwrap();

    match &asked {
        PairAsk::Approved { device_id, token } => {
            assert_eq!(device_id, "device-b", "the bearer names the asking engine");
            assert!(!token.is_empty());
        }
        other => panic!("expected an approval, got {other:?}"),
    }
    let paired = server
        .devices()
        .into_iter()
        .find(|device| device.id == "device-b")
        .expect("the peer row is in the host's list");
    assert_eq!(paired.role, zeron_sync::direct::server::DeviceWsRole::Peer);
}

#[tokio::test]
async fn a_refusal_is_an_answer_and_mints_nothing() {
    let (server, _dir) = host().await;
    let fingerprint = server.fingerprint().to_owned();
    let port = server.port();
    let refuser = {
        let server = server.clone();
        tokio::spawn(async move {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while std::time::Instant::now() < deadline {
                if let Some(ask) = server.pending_pair_requests().into_iter().next() {
                    assert!(server.refuse_pairing(&ask.id), "the ask was there");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("the device never asked");
        })
    };
    let asked = zeron_client::request_pairing(
        "127.0.0.1",
        port,
        &fingerprint,
        "Wing's iPhone",
        Some("ios"),
    )
    .await
    .expect("the ask reaches the host");
    refuser.await.unwrap();
    assert_eq!(asked, PairAsk::Refused);
    assert!(
        asked
            .paired("127.0.0.1", port, &fingerprint, None)
            .is_none()
    );
    // Only the host's own row remains: nothing was minted for a refusal.
    assert_eq!(server.devices().len(), 1);
}

#[tokio::test]
async fn a_host_that_does_not_take_asks_says_so_by_refusing() {
    let (server, _dir) = host().await;
    let fingerprint = server.fingerprint().to_owned();
    server.set_accepting_pairings(false);
    let asked = zeron_client::request_pairing(
        "127.0.0.1",
        server.port(),
        &fingerprint,
        "Wing's iPhone",
        Some("android"),
    )
    .await
    .expect("a refusal is an answer");
    assert_eq!(asked, PairAsk::Refused);
}

#[tokio::test]
async fn a_wrong_pin_is_named_as_the_pairing_problem_it_is() {
    let (server, _dir) = host().await;
    match zeron_client::request_pairing(
        "127.0.0.1",
        server.port(),
        &"0".repeat(64),
        "Wing's iPhone",
        Some("ios"),
    )
    .await
    {
        Err(zeron_client::ClientError::Auth(message)) => {
            assert!(message.contains("certificate"), "{message}");
        }
        other => panic!("expected a pin failure, got {other:?}"),
    }
}

/// The pin a discovered host's `/healthz` publishes is the one its pairing
/// string carries: that is what lets a phone ask a host it only found.
#[tokio::test]
async fn a_host_publishes_the_pin_its_pairing_string_carries() {
    let (server, _dir) = host().await;
    let identity = zeron_client::discovery::identify_host("127.0.0.1", server.port())
        .await
        .unwrap()
        .expect("a Crosspond host");
    assert_eq!(identity.fingerprint, server.fingerprint());
    let paired =
        PairedHost::parse(&server.pairing("127.0.0.1").to_string()).expect("the host's string");
    assert_eq!(identity.fingerprint, paired.fingerprint);
}
