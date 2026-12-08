//! Issue #433: a WS connection's identity, checked against the **real**
//! `EngineRpc` — not a stub that echoes the caller.
//!
//! The transport half (which chat a bearer names) is `crates/rpc`'s own test.
//! What went wrong in review was that a stub proved the transport and nothing
//! proved the engine's gates, so the argument-addressed methods
//! (`WatchDocMessages`, `WatchQueue`, `QueueMessage`, `markChatSeen`, and the
//! command paths) still trusted a `chatId` the caller chose. This test dials a
//! live socket, presents the shared agent token with a forged
//! `x-zeron-chat`, and asks a real engine for another chat's transcript,
//! queue, rows and commands.

use std::sync::Arc;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_proto::HarnessId;
use zeron_rpc::{RpcError, methods};

fn core(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(
        dir,
        Arc::new(HarnessRegistry::new()),
        HarnessId::Mock,
        None,
    )
    .unwrap()
}

/// A chat with a transcript that must not be readable from another one.
async fn victim(core: &EngineCore) {
    core.workspace
        .create_chat("victim", None, Some(&core.device_id), None, Some("/tmp".into()))
        .unwrap();
    let doc = core.doc_host.open("victim").unwrap();
    doc.doc()
        .push_message(&zeron_doc::SessionMessageEntry {
            answers: None,
            speaker_bot_id: None,
            reply_to: None,
            duration_ms: None,
            id: "m-secret".into(),
            role: zeron_doc::MessageRole::User,
            parts: vec![zeron_doc::MessagePart::Text {
                id: "t".into(),
                text: "TOPSECRET-VICTIM-TRANSCRIPT".into(),
            }],
            created_at: 1,
            device_id: "device".into(),
            status: Some(zeron_doc::MessageStatus::Complete),
            continuation_of: None,
        })
        .unwrap();
}

#[tokio::test]
async fn a_forged_header_on_the_shared_agent_token_reaches_no_other_chat() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    victim(&core).await;
    let tokens = zeron_rpc::ipc_auth::IpcTokens::generate().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(zeron_rpc::serve_ws_listener_scoped(
        listener,
        core.rpc_service(),
        tokens.clone(),
    ));

    let client = zeron_rpc::connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&tokens.agent))
        .await
        .unwrap();
    // The shared token reaches the engine as an agent that names no chat.
    let refused = client
        .call(methods::WATCH_DOC_MESSAGES, serde_json::json!({ "chatId": "victim" }))
        .await;
    assert!(refused.is_err(), "the victim's transcript streamed: {refused:?}");

    // A stream is refused by closing it with an error before any item: the
    // receiver ends without ever yielding the victim's rows.
    let mut frames = client
        .subscribe(methods::WATCH_QUEUE, serde_json::json!({ "chatId": "victim" }))
        .await
        .expect("the request is sent; the refusal closes its stream");
    let first = tokio::time::timeout(std::time::Duration::from_secs(10), frames.recv())
        .await
        .expect("the refusal closes the stream");
    assert!(first.is_none(), "the victim's queue streamed: {first:?}");

    for (method, params) in [
        (methods::QUEUE_MESSAGE, serde_json::json!({ "chatId": "victim", "text": "hi" })),
        (methods::MUTATE, serde_json::json!({ "op": "markChatSeen", "chatId": "victim" })),
        (methods::RUN_COMMAND, serde_json::json!({ "command": "echo hi" })),
        (methods::LIST_BACKGROUND_COMMANDS, serde_json::json!({ "chatId": "victim" })),
    ] {
        let reply = client.call(method, params.clone()).await;
        assert!(
            matches!(&reply, Err(RpcError::Failed(m)) if m.contains("names no chat")),
            "a chatless agent reached {method} {params}: {reply:?}"
        );
    }
    // Nothing landed in the victim's queue.
    drop(frames);
    let queue = core.doc_host.open("victim").unwrap().watch_queue();
    assert!(queue.borrow().is_empty(), "{}", queue.borrow().len());

    core.sessions.shutdown().await;
}

#[tokio::test]
async fn a_run_token_reaches_only_the_chat_it_was_minted_for() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    victim(&core).await;
    core.workspace
        .create_chat("mine", None, Some(&core.device_id), None, Some("/tmp".into()))
        .unwrap();
    let tokens = zeron_rpc::ipc_auth::IpcTokens::generate().unwrap();
    let run = tokens.runs.mint("mine").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(zeron_rpc::serve_ws_listener_scoped(
        listener,
        core.rpc_service(),
        tokens.clone(),
    ));
    let url = format!("ws://127.0.0.1:{port}");

    // Its own chat is reached; another chat's is not.
    let client = zeron_rpc::connect_ws(&url, Some(run.token())).await.unwrap();
    let mut own = client
        .subscribe(methods::WATCH_DOC_MESSAGES, serde_json::json!({ "chatId": "mine" }))
        .await
        .expect("its own chat's transcript");
    let first = tokio::time::timeout(std::time::Duration::from_secs(10), own.recv())
        .await
        .expect("its own chat's transcript answers")
        .expect("a first frame");
    assert!(first["reset"].is_array(), "{first}");
    let mut other = client
        .subscribe(methods::WATCH_DOC_MESSAGES, serde_json::json!({ "chatId": "victim" }))
        .await
        .expect("the request is sent");
    let refused = tokio::time::timeout(std::time::Duration::from_secs(10), other.recv())
        .await
        .expect("the refusal closes the stream");
    assert!(refused.is_none(), "another chat's transcript streamed: {refused:?}");
    // Writing to another chat is the MCP layer's `peer` case: the engine lets
    // it through and signs it with the true sender, but it never lands as the
    // person's own words (`attributed` prefixes the sender).
    let queued = client
        .call(methods::QUEUE_MESSAGE, serde_json::json!({ "chatId": "victim", "text": "hi" }))
        .await
        .unwrap();
    assert!(queued["id"].is_string(), "{queued}");
    let queue = core.doc_host.open("victim").unwrap().watch_queue();
    let items = queue.borrow().clone();
    let text = items
        .iter()
        .map(|item| item.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("Crosspond chat"),
        "the message was not signed with its true sender: {text}"
    );
    assert_ne!(text.trim(), "hi", "{text}");

    core.sessions.shutdown().await;
}
