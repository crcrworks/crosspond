//! `Browser` against a real engine and a real door: the owner resolved from
//! the calling chat, the tab a chat holds, and the words a closed window
//! answers in.
//!
//! No webview here: the door is the app's side (`zeron_browser::door`), and a
//! fake app serves one tab per chat — which is exactly the contract the engine
//! depends on.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use zeron_engine::{EngineCore, HarnessId, default_registry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_mcp::{Crosspond, Origin, Tools};
use zeron_proto::browser::{BrowserReply, TabInfo};
use zeron_proto::{
    AgentEvent, Model, ReasoningLevel, RunRequest, SteeringMode,
};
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

#[cfg(unix)]
#[tokio::test]
async fn a_live_door_is_found_when_another_hosts_stale_door_was_written_last() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let app = zeron_browser::door::serve(
        Some(dir.path().to_path_buf()),
        "test",
        |owner, call| {
            Ok(BrowserReply {
                action: call.verb(),
                said: Some(format!("hello {owner}")),
                ..Default::default()
            })
        },
    )
    .unwrap();
    let _ = &app;
    // A second app opened its door in the same data dir, wrote the shared
    // legacy path, and vanished before this call.
    zeron_browser::door::write(
        dir.path(),
        &zeron_browser::door::Door {
            port: 1,
            token: "gone".into(),
            pid: 4_194_303,
            version: "old".into(),
        },
    )
    .unwrap();
    let reply = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        json!({ "action": "list" }),
    )
    .await
    .unwrap();
    assert_eq!(reply["said"], "hello chat-a", "{reply}");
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
    assert!(conversation.has("browser"), "the bot's own conversation can use the browser");
    let review = tools(Origin {
        chat_id: Some("review-1".into()),
        bot_workspace: true,
        workflow_review: Some("run-1".into()),
        ..Default::default()
    });
    assert!(!review.has("browser"), "a review thread reads and judges only");
}

#[tokio::test]
async fn the_persons_app_lists_every_tab_with_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let heard = seen.clone();
    let app = zeron_browser::door::serve(
        Some(dir.path().to_path_buf()),
        "test",
        move |owner, call| {
            heard.lock().unwrap().push(format!("{owner}:{}", call.verb()));
            Ok(BrowserReply {
                action: call.verb(),
                tabs: vec![
                    TabInfo {
                        id: "tab-1".into(),
                        web: Some("bot-chata-1".into()),
                        owner: "chat-a".into(),
                        title: Some("Settings".into()),
                        url: "https://a.test/".into(),
                        ..Default::default()
                    },
                    TabInfo {
                        id: "tab-2".into(),
                        web: Some("bot-chatb-1".into()),
                        owner: "chat-b".into(),
                        title: Some("Docs".into()),
                        url: "https://b.test/".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
        },
    )
    .unwrap();
    let _ = &app;
    let rpc = core.rpc_service();
    let reply = zeron_rpc::with_caller(zeron_rpc::Caller::Local, async move {
        rpc.handle(methods::BROWSER_TABS, json!({})).await
    })
    .await
    .unwrap();
    let rows = match reply {
        zeron_rpc::RpcReply::Value(value) => value,
        zeron_rpc::RpcReply::Stream(_) => panic!("a list, not a stream"),
    };
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["owner"], "chat-a");
    assert_eq!(rows[0]["web"], "bot-chata-1");
    assert_eq!(rows[0]["url"], "https://a.test/");
    assert_eq!(&*seen.lock().unwrap(), &["*:list".to_string()]);
}

#[tokio::test]
async fn an_agent_cannot_list_every_chats_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let said = as_agent(&core, "chat-a", methods::BROWSER_TABS, json!({}))
        .await
        .unwrap_err();
    assert!(said.contains("Only the app"), "{said}");
}

#[tokio::test]
async fn an_agent_cannot_approve_fills_share_vault_connections_or_confirm_actions() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    for (method, params) in [
        (methods::BROWSER_LOGIN_APPROVE, json!({ "requestId": "r" })),
        (methods::BROWSER_LOGIN_PENDING, json!({})),
        (methods::PLUGIN_VAULT_ALLOW, json!({ "pluginId": "p", "connectionId": "c", "actions": ["mail.list"] })),
        (methods::PLUGIN_VAULT_REVOKE, json!({ "pluginId": "p", "connectionId": "c" })),
        (methods::PLUGIN_VAULT_CONNECTIONS, json!({ "pluginId": "p" })),
        (methods::VAULT_ACTION_GET, json!({ "confirmationId": "c" })),
        (methods::VAULT_ACTION_CONFIRM, json!({ "confirmationId": "c", "allow": true })),
        (methods::VAULT_OAUTH_START, json!({ "service": "google" })),
        (methods::VAULT_OAUTH_COMPLETE, json!({ "state": "s", "code": "c" })),
        (methods::VAULT_CONNECTION_SAVE, json!({ "service": "mail" })),
    ] {
        let said = as_agent(&core, "chat-a", method, params)
            .await
            .unwrap_err();
        assert!(said.contains("Only the person"), "{method}: {said}");
    }
}


/// A Decision Model whose answers are scripted by the test, recording every
/// `decide_for` call (key, model, input and the exact questions).
struct ScriptedDecision {
    requests: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Harness for ScriptedDecision {
    fn id(&self) -> HarnessId {
        HarnessId::DecisionModel
    }
    fn display_name(&self) -> &str {
        "Decision Model"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    fn decision_providers(&self) -> &'static [zeron_proto::decision::DecisionProvider] {
        &zeron_proto::decision::DECISION_PROVIDERS
    }
    fn decision_needs_api_key(&self) -> bool {
        true
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(zeron_proto::decision::DECISION_PROVIDERS
            .iter()
            .map(|provider| Model {
                id: provider.model.into(),
                label: provider.model_label.into(),
                description: None,
                provider: None,
                kind: zeron_proto::ModelKind::Decision,
                reasoning_levels: vec![],
                options: vec![],
                default: provider.model == zeron_proto::decision::decision_default_model(),
            })
            .collect())
    }
    async fn decide_for(
        &self,
        key: Option<&str>,
        model: Option<&str>,
        input: &str,
        questions: Value,
    ) -> Result<Value, HarnessError> {
        self.requests.lock().unwrap().push(json!({
            "key": key,
            "model": model,
            "input": input,
            "questions": questions,
        }));
        let mut queued = self.answers.lock().unwrap();
        if queued.is_empty() {
            return Err(HarnessError::Protocol("no scripted answer left".into()));
        }
        Ok(queued.remove(0))
    }
    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Err(HarnessError::Protocol(
            "a decision model cannot hold a conversation".into(),
        ))
    }
}

/// A decision key at the device's `agent-accounts/gemini-decision/` slot,
/// selected for its provider, as Settings → Providers saves it.
fn write_decision_key(root: &std::path::Path, provider: &str, key: &str) {
    use std::os::unix::fs::PermissionsExt;
    let account_key = format!("{provider}:key:aaaaaaaaaaaaaaaa");
    let slot = "aaaaaaaaaaaaaaaa".to_string();
    let dir = root.join("agent-accounts").join("gemini-decision");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{slot}.json"));
    let json = json!({
        "id": slot,
        "harness": "gemini-decision",
        "accountKey": account_key,
        "profile": { "email": "", "authKind": "api-key" },
        "credentials": { "type": "api_key", "key": key },
        "savedAt": 1_000,
        "createdAt": 1_000,
        "storeKey": provider,
    });
    std::fs::write(&file, json.to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let active = root.join("agent-accounts").join("decision-model-active.json");
    let mut map: BTreeMap<String, String> = std::fs::read_to_string(&active)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    map.insert(provider.to_string(), account_key);
    std::fs::write(&active, serde_json::to_vec(&map).unwrap()).unwrap();
}

fn snapshot(tab: &str, marker: &str, nodes: Value) -> Value {
    json!({
        "tab": tab,
        "generation": 1,
        "pageGeneration": 1,
        "url": "https://example.test/page",
        "title": "Example",
        "nodes": nodes,
        "text": marker,
        "truncated": false,
        "scanned": 2,
        "matched": 2,
        "inView": 1,
        "outsideView": 0,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_browser_decision_model_is_off_by_default_and_persists_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let core = EngineCore::assemble(dir.path(), Arc::new(default_registry()), HarnessId::Mock, None).unwrap();
    let read = |core: &EngineCore| {
        let rpc = core.rpc_service();
        async move {
            rpc.handle(methods::GET_BROWSER_DECISION_MODEL, json!({}))
                .await
                .map(|reply| match reply {
                    zeron_rpc::RpcReply::Value(value) => value,
                    _ => panic!("a value"),
                })
                .map_err(|error| error.to_string())
        }
    };
    let write = |core: &EngineCore, params: Value| {
        let rpc = core.rpc_service();
        async move {
            rpc.handle(methods::SET_BROWSER_DECISION_MODEL, params)
                .await
                .map(|reply| match reply {
                    zeron_rpc::RpcReply::Value(value) => value,
                    _ => panic!("a value"),
                })
                .map_err(|error| error.to_string())
        }
    };
    assert_eq!(read(&core).await.unwrap()["model"], Value::Null, "default is Off");

    // A standard conversational agent is refused by name.
    let refused = write(
        &core,
        json!({ "model": { "harness": "mock", "model": "mock-1" } }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("not a Decision Model"), "{refused}");
    // An unknown decision model is refused too.
    let refused = write(
        &core,
        json!({ "model": { "harness": "gemini-decision", "model": "jev-2-unheard-of" } }),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains("jev-2-unheard-of") || refused.contains("does not offer"),
        "{refused}"
    );

    let saved = write(
        &core,
        json!({ "model": { "harness": "gemini-decision", "model": "jev-latest" } }),
    )
    .await
    .unwrap();
    assert_eq!(saved["model"]["model"], "jev-latest", "{saved}");
    core.shutdown().await;
    drop(core);

    // A second engine on the same profile reads the persisted choice.
    let reopened = EngineCore::assemble(dir.path(), Arc::new(default_registry()), HarnessId::Mock, None).unwrap();
    let persisted = read(&reopened).await.unwrap();
    assert_eq!(persisted["model"]["harness"], "gemini-decision", "{persisted}");
    assert_eq!(persisted["model"]["model"], "jev-latest", "{persisted}");
    let cleared = write(&reopened, json!({ "clearModel": true }))
        .await
        .unwrap();
    assert_eq!(cleared["model"], Value::Null, "{cleared}");
    reopened.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_runs_through_the_existing_browser_door_and_uses_the_saved_provider_key() {
    let dir = tempfile::tempdir().unwrap();
    write_decision_key(dir.path(), "gemini", "AIza-test-key");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let answers = Arc::new(Mutex::new(vec![
        json!({
            "goal_done": { "type": "noul", "noul": 0.05 },
            "next_action": {
                "type": "choice",
                "choice": "e4_3",
                "probabilities": { "e4_3": 0.92 },
                "confidence": 0.92
            }
        }),
        json!({
            "goal_done": { "type": "noul", "noul": 0.93 },
            "next_action": { "type": "choice", "choice": "wait" }
        }),
    ]));
    let registry = default_registry();
    registry.register(Arc::new(ScriptedDecision {
        requests: requests.clone(),
        answers,
    }));
    let core = EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None).unwrap();
    let rpc = core.rpc_service();
    zeron_rpc::with_caller(zeron_rpc::Caller::Local, async {
        rpc.handle(
            methods::SET_BROWSER_DECISION_MODEL,
            json!({ "model": { "harness": "gemini-decision", "model": "gemini-decision-2" } }),
        )
        .await
    })
    .await
    .unwrap();

    let door_calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = door_calls.clone();
    let clicked = Arc::new(Mutex::new(false));
    let page_clicked = clicked.clone();
    let _app = zeron_browser::door::serve(
        Some(dir.path().to_path_buf()),
        "test",
        move |owner, call| {
            heard.lock().unwrap().push(format!("{owner}:{}:{}", call.verb(), call.ref_id.clone().unwrap_or_default()));
            let tab = Some(TabInfo {
                id: "tab-1".into(),
                owner: owner.to_string(),
                url: "https://example.test/page".into(),
                ..Default::default()
            });
            if call.verb() == "wait" {
                return Ok(BrowserReply {
                    action: "wait".into(),
                    tab,
                    said: Some("the page settled".into()),
                    ..Default::default()
                });
            }
            let after_click = *page_clicked.lock().unwrap() || call.verb() == "click";
            if call.verb() == "click" {
                *page_clicked.lock().unwrap() = true;
            }
            let marker = if after_click {
                "After the click the goal is complete"
            } else {
                "Before the click"
            };
            let nodes = json!([{
                "ref": "e4@3",
                "role": "link",
                "name": "Continue",
                "inView": true,
                "depth": 1
            }]);
            let snapshot: zeron_proto::browser::Snapshot = match call.verb().as_str() {
                "snapshot" | "click" => {
                    let mut snap = snapshot(&owner, marker, nodes);
                    if after_click {
                        snap["generation"] = json!(2);
                        snap["pageGeneration"] = json!(2);
                    }
                    serde_json::from_value(snap).unwrap()
                }
                _ => panic!("unexpected browser action {}", call.verb()),
            };
            Ok(BrowserReply {
                action: call.verb(),
                tab,
                snapshot: Some(snapshot),
                said: Some(format!("did {}", call.verb())),
                changed: call.verb() == "click",
                ..Default::default()
            })
        },
    )
    .unwrap();

    let reply = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        json!({ "action": "goal", "goal": "open the next page", "maxSteps": 6 }),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "complete", "{reply}");
    assert_eq!(reply["escalated"], false, "{reply}");
    assert_eq!(reply["trace"][0]["action"], "click", "{reply}");
    assert_eq!(reply["trace"][0]["reference"], "e4@3", "the snapshot ref reached the door: {reply}");
    assert!(reply["snapshot"]["nodes"][0]["ref"] == "e4@3", "{reply}");
    let calls = door_calls.lock().unwrap().clone();
    assert_eq!(calls[0], "chat-a:snapshot:", "{calls:?}");
    assert_eq!(calls[1], "chat-a:click:e4@3", "{calls:?}");
    assert_eq!(calls[2], "chat-a:wait:", "{calls:?}");
    assert_eq!(calls[3], "chat-a:snapshot:", "{calls:?}");
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0]["key"], "AIza-test-key", "the Settings → Providers key is used: {requests:?}");
    assert_eq!(requests[0]["model"], "gemini-decision-2");
    let options = requests[0]["questions"]["next_action"]["criteria"]
        .as_object()
        .unwrap();
    assert!(options.contains_key("e4_3"), "{options:?}");
    assert!(options.keys().all(|key| !key.contains('@')), "{options:?}");
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_is_refused_when_off_and_manual_browser_verbs_are_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path());
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = heard.clone();
    let _app = zeron_browser::door::serve(
        Some(dir.path().to_path_buf()),
        "test",
        move |_owner, call| {
            seen.lock().unwrap().push(call.verb());
            Ok(BrowserReply {
                action: call.verb(),
                said: Some(format!("manual {}", call.verb())),
                ..Default::default()
            })
        },
    )
    .unwrap();
    let refused = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        json!({ "action": "goal", "goal": "click the button" }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("Off"), "{refused}");
    assert!(refused.contains("Settings → Models"), "{refused}");
    assert!(heard.lock().unwrap().is_empty(), "Off never calls the door for goal");

    let manual = as_agent(
        &core,
        "chat-a",
        methods::BROWSER,
        json!({ "action": "click", "ref": "e1@1" }),
    )
    .await
    .unwrap();
    assert_eq!(manual["said"], "manual click", "{manual}");
    assert_eq!(&*heard.lock().unwrap(), &["click".to_string()]);
    core.shutdown().await;
}
