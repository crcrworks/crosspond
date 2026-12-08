//! `Browser` against a real engine and a real door: the owner resolved from
//! the calling chat, the tab a chat holds, and the words a closed window
//! answers in.
//!
//! No webview here: the door is the app's side (`zeron_browser::door`), and a
//! fake app serves one tab per chat — which is exactly the contract the engine
//! depends on.

use std::sync::Arc;

use serde_json::json;
use zeron_proto::browser::BrowserReply;
use zeron_engine::{EngineCore, HarnessId, default_registry};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_rpc::{RpcService, methods};

fn core(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(dir, Arc::new(default_registry()), HarnessId::Mock, None).unwrap()
}

async fn as_agent(
    core: &EngineCore,
    chat: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let rpc = core.rpc_service();
    let method = method.to_string();
    let reply = zeron_rpc::with_caller(
        zeron_rpc::Caller::Agent {
            chat: Some(chat.to_owned()),
        },
        async move { rpc.handle(&method, params).await },
    )
    .await
    .map_err(|error| error.to_string())?;
    match reply {
        zeron_rpc::RpcReply::Value(value) => Ok(value),
        zeron_rpc::RpcReply::Stream(_) => Err("a stream, not a value".into()),
    }
}

#[tokio::test]
async fn a_closed_window_says_so_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    // (No app has written a door: the window is not running, and the answer
    // says that rather than opening a second browser.)
    let said = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        json!({ "action": "open", "url": "https://a.test/" }),
    )
    .await
    .unwrap_err();
    assert!(said.contains("Crosspond's window"), "{said}");
}

#[tokio::test]
async fn a_call_reaches_the_apps_door_as_the_calling_chat() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    // The app's door, where the engine looks for it: the engine's own data
    // dir (`browser-host.json` beside `ipc-token`).
    let data_dir = dir.path().to_path_buf();
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let heard = seen.clone();
    let app = zeron_browser::door::serve(Some(data_dir), "test", move |owner, call| {
        heard.lock().unwrap().push(format!("{owner}:{}", call.verb()));
        Ok(BrowserReply {
            action: call.verb(),
            said: Some(format!("hello {owner}")),
            ..Default::default()
        })
    })
    .unwrap();
    let _ = &app;
    let reply = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        // (A `chatId` in the call is a claim: the transport's chat wins.)
        json!({ "action": "list", "chatId": "chat-b" }),
    )
    .await
    .unwrap();
    assert_eq!(reply["said"], "hello chat-a", "{reply}");
    assert_eq!(&*seen.lock().unwrap(), &["chat-a:list".to_string()]);
}

#[tokio::test]
async fn a_call_that_names_no_chat_has_no_tab() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let rpc = core.rpc_service();
    let said = match rpc.handle(methods::BROWSER, json!({ "action": "list" })).await {
        Ok(_) => panic!("a call with no chat was answered"),
        Err(err) => err.to_string(),
    };
    assert!(said.contains("belongs to a chat"), "{said}");
}

#[tokio::test]
async fn the_browser_tool_is_offered_where_a_bot_works() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let tools = |origin: Origin| {
        Tools::new(Arc::new(Crosspond::with_client(
            zeron_rpc::memory_client(core.rpc_service()),
            origin,
        )))
    };
    let work = tools(Origin {
        chat_id: Some("chat-thread".into()),
        bot_workspace: true,
        ..Default::default()
    });
    assert!(work.has("browser"));
    let conversation = tools(Origin {
        chat_id: Some("chat-ada".into()),
        bot_id: Some("ada".into()),
        bot_workspace: true,
        ..Default::default()
    });
    assert!(!conversation.has("browser"), "a bot's conversation coordinates");
}
