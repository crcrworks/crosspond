use futures::StreamExt;
use std::{sync::Arc, time::Duration};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_proto::{HarnessId, PreviewService};
use zeron_rpc::{RpcReply, RpcService, methods};

fn service(device: &str, cwd: &std::path::Path, id: &str) -> PreviewService {
    PreviewService {
        id: id.into(),
        project_id: "project".into(),
        project_name: "project".into(),
        project_cwd: cwd.to_string_lossy().into_owned(),
        device_id: device.into(),
        device_name: device.into(),
        hostname: format!("{device}.{id}.localhost"),
        name: "Vite".into(),
        port: 5173,
        pid: 123,
        cwd: cwd.to_string_lossy().into_owned(),
        started_at: 1,
        zeron_owned: true,
        chat_id: None,
        process: String::new(),
    }
}
#[tokio::test]
async fn preview_watch_follows_the_session_checkout_and_owning_device() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let core = EngineCore::assemble(
        &temp.path().join("engine"),
        Arc::new(HarnessRegistry::new()),
        HarnessId::Mock,
        None,
    )
    .unwrap();
    core.workspace
        .create_chat(
            "chat",
            None,
            Some("peer"),
            None,
            Some(a.to_string_lossy().into_owned()),
        )
        .unwrap();
    let catalog = core.previews.catalog();
    catalog
        .set_remote(
            "peer",
            vec![service("peer", &a, "a"), service("peer", &b, "b")],
        )
        .unwrap();
    catalog
        .set_remote("other", vec![service("other", &a, "other")])
        .unwrap();
    let rpc = core.rpc_service();
    let RpcReply::Stream(mut stream) = rpc
        .handle(
            methods::WATCH_PREVIEWS,
            serde_json::json!({"chatId":"chat", "targetDeviceId":"peer"}),
        )
        .await
        .unwrap()
    else {
        panic!("expected preview watch")
    };
    let first = stream.next().await.unwrap();
    assert_eq!(first["services"].as_array().unwrap().len(), 1);
    assert_eq!(first["services"][0]["id"], "a");
    assert_eq!(first["remote"], true);
    core.workspace
        .set_chat_cwd("chat", &b.to_string_lossy())
        .unwrap();
    let next = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next["services"][0]["id"], "b");
    catalog.remove_remote("peer");
    let next = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next["services"], serde_json::json!([]));
    drop(stream);
    core.shutdown().await;
}


struct PreviewToken(String);

#[async_trait::async_trait]
impl zeron_preview::signaling::TokenSource for PreviewToken {
    async fn token(&self) -> anyhow::Result<String> {
        Ok(self.0.clone())
    }
}

struct RefuseStreams;

#[async_trait::async_trait]
impl zeron_preview::mux::Connector for RefuseStreams {
    async fn connect(&self, _service: &str) -> anyhow::Result<zeron_preview::mux::BoxIo> {
        anyhow::bail!("preview test device serves nothing")
    }
}

/// The preview coordinator in direct mode is a self-signed direct listener:
/// signaling must dial it with the edge's pinned TLS, learn its catalog and
/// stay connected, rather than failing with UnknownIssuer.
#[tokio::test]
async fn direct_preview_signaling_dials_the_pinned_listener() {
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let temp = tempfile::tempdir().unwrap();
    let identity = zeron_sync::direct::DirectIdentity::load_or_create(temp.path()).unwrap();
    let server = zeron_sync::direct::DirectServer::start(
        "127.0.0.1:0".parse().unwrap(),
        identity,
    )
    .await
    .unwrap();
    let token = server.token();

    // An observer in the same preview room sees the engine device's catalog
    // only once the signaling client has authenticated and joined.
    let url = format!(
        "wss://127.0.0.1:{}/preview/local/ws?token={}&device=observer",
        server.port(),
        token
    );
    let request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
            url.as_str(),
        )
        .unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let tls = zeron_sync::direct::pinned_client_config(server.fingerprint()).unwrap();
    let (mut observer, _) = tokio_tungstenite::client_async_tls_with_config(
        request,
        tcp,
        None,
        Some(tokio_tungstenite::Connector::Rustls(tls)),
    )
    .await
    .unwrap();

    let stop = tokio_util::sync::CancellationToken::new();
    let catalog = zeron_preview::catalog::Catalog::open(
        temp.path().join("previews.json"),
        "viewer-device".into(),
        "Viewer".into(),
    )
    .unwrap();
    let (peers, outgoing) = zeron_preview::peer::Peers::new(
        "viewer-device".into(),
        Arc::new(RefuseStreams),
        stop.child_token(),
    );
    let config = zeron_preview::signaling::Config {
        edge_url: server.local_url(),
        org_id: "local".into(),
        tokens: Arc::new(PreviewToken(token)),
        tls: Some(zeron_sync::direct::pinned_client_config(server.fingerprint()).unwrap()),
    };
    let signaling = tokio::spawn(zeron_preview::signaling::run(
        config,
        catalog,
        peers,
        outgoing,
        stop.clone(),
    ));

    let seen = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(Ok(WsMessage::Text(text))) = observer.next().await else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if value["type"] == serde_json::json!("catalog")
                && value["device"] == serde_json::json!("viewer-device")
            {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false);
    stop.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), signaling).await;
    server.shutdown().await;
    assert!(seen, "pinned preview signaling joined the direct preview room");
}
