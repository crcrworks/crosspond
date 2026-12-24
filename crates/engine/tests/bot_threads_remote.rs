//! A bot's thread hosted on **another device** (issue #90, ADR 0030): the
//! spawn places it there, that device's engine runs the brief, and the result
//! comes back to the bot's conversation — whole, and once.
//!
//! Two real engines and a device room that behaves as the edge's does. Engine A
//! owns the bot, its conversation and the thread row; engine B hosts the child
//! chat because the spawn said so. A has **no edge**, so its chat2 rows never
//! reach a room (the rows-dark shape the relay escort exists for): the command
//! crosses the peer link instead, and B claims the client-minted id in its
//! processed ledger before running it.
//!
//! The two channels back are simulated the way the product's are separate: the
//! registry's session row (`record_session`, what a peer's row sync lands as)
//! and the transcript's rows (pushed in as chat2 would). The order is the point
//! — the turn-ended signal arrives **before** the words, which is exactly the
//! window where a single-shot read used to report an empty result.

// tungstenite's `accept_hdr_async` callback signature fixes the Err type as a
// full `Response` — its size is not ours to shrink.
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::server::{
    Request as WsRequest, Response as WsResponse,
};

use zeron_engine::bot_threads::Timing as ThreadTiming;
use zeron_engine::bot_turns::Timing as TurnTiming;
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, Device, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SessionStatus,
    SteeringMode,
};
use zeron_rpc::{
    DeviceFrameHeader, LinkCache, LinkCacheConfig, StaticToken, decode_device_frame,
    encode_device_frame, methods,
};

const BOT: &str = "ada";
const CONVERSATION: &str = "ada-chat";
const BRIEF: &str = "run the parser suite on the build machine";

// ---------------------------------------------------------------------------
// The device room (route-only subset of the DO semantics), as `relay_delivery.rs`
// builds it: the host of the room routes to its clients, a client routes to it.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RelayState {
    host: Option<mpsc::UnboundedSender<Vec<u8>>>,
    clients: HashMap<String, mpsc::UnboundedSender<Vec<u8>>>,
}

async fn fake_device_room() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind relay");
    let url = format!(
        "http://127.0.0.1:{}",
        listener.local_addr().expect("addr").port()
    );
    let state = Arc::new(Mutex::new(RelayState::default()));
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let mut uri = String::new();
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(
                    stream,
                    |req: &WsRequest, res: WsResponse| {
                        uri = req.uri().to_string();
                        Ok(res)
                    },
                )
                .await
                else {
                    return;
                };
                let query = uri.split_once('?').map(|(_, q)| q).unwrap_or("");
                let is_host = query.contains("role=host");
                let conn_id = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("connId="))
                    .unwrap_or("anon")
                    .to_string();
                let (mut sink, mut ws_stream) = ws.split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                {
                    let mut st = state.lock().expect("lock");
                    if is_host {
                        st.host = Some(tx);
                    } else {
                        st.clients.insert(conn_id.clone(), tx);
                    }
                }
                let writer = tokio::spawn(async move {
                    while let Some(bytes) = rx.recv().await {
                        if sink.send(WsMessage::Binary(bytes)).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(message)) = ws_stream.next().await {
                    let WsMessage::Binary(bytes) = message else {
                        continue;
                    };
                    let Ok((header, payload)) = decode_device_frame(&bytes) else {
                        break;
                    };
                    let st = state.lock().expect("lock");
                    if is_host {
                        let Some(to) = header.to else { continue };
                        if let Some(client) = st.clients.get(&to) {
                            let stripped = DeviceFrameHeader::new(header.s, header.k);
                            let _ = client
                                .send(encode_device_frame(&stripped, &payload).expect("encode"));
                        }
                    } else if let Some(host) = &st.host {
                        let mut routed = DeviceFrameHeader::new(header.s, header.k);
                        routed.from = Some(conn_id.clone());
                        let _ = host.send(encode_device_frame(&routed, &payload).expect("encode"));
                    }
                }
                writer.abort();
            });
        }
    });
    (url, task)
}

// ---------------------------------------------------------------------------
// A harness that records what it was asked, and answers with words that name it.
// ---------------------------------------------------------------------------

struct Recorder {
    prompts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Harness for Recorder {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Recorder"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Minimal, ReasoningLevel::High]
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![Model {
            kind: Default::default(),
            default: true,
            id: "mock-1".into(),
            label: "Mock 1".into(),
            provider: None,
            description: None,
            reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
            options: vec![],
        }])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().expect("lock").push(request.prompt.clone());
        // A thread's prompt carries the note about how its result returns, a
        // bot's does not: the answer says which side of the loop ran here.
        let answer = if request.prompt.contains("This is a thread a bot started.") {
            "the build machine says the parser suite is green"
        } else {
            "the bot answers its person"
        };
        let events = vec![
            Ok(AgentEvent::TextDelta {
                text: format!("done: {answer}"),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("bot-thread-remote".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Engine {
    core: EngineCore,
    prompts: Arc<Mutex<Vec<String>>>,
}

fn assemble(dir: &std::path::Path, device: &str) -> Engine {
    std::fs::create_dir_all(dir).expect("create data dir");
    std::fs::write(dir.join("device-id"), device).expect("write device id");
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(Recorder {
        prompts: prompts.clone(),
    }));
    let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
        .expect("engine assembles");    core.sessions.set_no_ipc_port();
    // Seconds of default waiting would make this test slow; the machinery is
    // the same, only tighter.
    if let Some(turns) = core.doc_host.bot_turns() {
        turns.set_timing(TurnTiming {
            tick: Duration::from_millis(50),
            retry: Duration::from_millis(20),
        });
    }
    if let Some(threads) = core.doc_host.bot_threads() {
        threads.set_timing(ThreadTiming {
            tick: Duration::from_millis(50),
            retry: Duration::from_millis(20),
        });
    }
    Engine { core, prompts }
}

impl Engine {
    async fn rpc(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    fn ran(&self) -> Vec<String> {
        self.prompts.lock().expect("lock").clone()
    }

    fn ran_containing(&self, needle: &str) -> usize {
        self.ran().iter().filter(|prompt| prompt.contains(needle)).count()
    }

    async fn wait_for(&self, what: &str, mut ready: impl FnMut(&Engine) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while !ready(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting: {what}\nprompts: {:?}",
                self.ran()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The bot and its conversation, as a client makes them.
async fn bot(a: &Engine) {
    a.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": BOT,
            "name": "Ada",
            "backend": { "harness": "mock", "model": "mock-1", "reasoning": "high" },
            "conversationChatId": CONVERSATION,
        }),
    )
    .await
    .expect("createBot");
    a.rpc(
        methods::MUTATE,
        json!({
            "op": "createChat",
            "chatId": CONVERSATION,
            "deviceId": a.core.device_id,
            "config": { "harness": "mock", "sandbox": "workspace-write" },
        }),
    )
    .await
    .expect("createChat");
    a.core
        .workspace
        .rename_chat(CONVERSATION, "Ada")
        .expect("pre-title (no auto-title run)");
}

/// The other computer, as the registry would have it: a stamped version (the
/// escort's gate) and a heartbeat inside the window `list_devices` calls online.
fn peer_row() -> Device {
    Device {
        id: "device-b".into(),
        name: "build-machine".into(),
        platform: "linux".into(),
        last_seen_at: Some(chrono::Utc::now()),
        created_at: None,
        version: Some("0.2.12".into()),
        cursor_sdk_version: None,
        capabilities: zeron_proto::capabilities::current(),
    }
}

/// What chat2 does when the host's rows land here: the same entries, under the
/// same ids, in the reader's own doc.
fn sync_transcript(from: &EngineCore, to: &EngineCore, chat: &str) {
    let entries = from
        .doc_host
        .open(chat)
        .expect("open on the host")
        .doc()
        .read_entries()
        .expect("read the host's transcript");
    let handle = to.doc_host.open(chat).expect("open on the reader");
    for entry in entries {
        handle.doc().push_message(&entry).expect("land the row");
    }
}

// ---------------------------------------------------------------------------

/// The whole loop across two devices: the spawn places the thread on B, B runs
/// the brief once, the result comes back to A's bot whole, and the settle waits
/// for the transcript rather than reporting the silence.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_placed_on_another_device_runs_there_and_reports_back_whole() {
    let (relay_url, _relay) = fake_device_room().await;
    let dirs = tempfile::tempdir().expect("tempdir");

    // B hosts the room; A dials peers through it and has no edge, so nothing of
    // A's ever reaches a chat room.
    let b = assemble(&dirs.path().join("b"), "device-b");
    let _host = b.core.start_host_relay(&relay_url);
    let a = assemble(&dirs.path().join("a"), "device-a");
    let mut link_config = LinkCacheConfig::new(
        relay_url.clone(),
        Arc::new(StaticToken("test-user".into())),
    );
    link_config.probe_timeout = Duration::from_secs(5);
    a.core.set_links(LinkCache::new(link_config));
    a.core.workspace.upsert_device_row(&peer_row());

    bot(&a).await;

    // The spawn, with the placement: the row and the child chat's host say B,
    // and nothing runs here.
    let spawned = a
        .rpc(
            methods::SPAWN_BOT_THREAD,
            json!({ "botId": BOT, "brief": BRIEF, "device": "build-machine" }),
        )
        .await
        .expect("spawn on the other device");
    assert_eq!(spawned["deviceId"], "device-b");
    assert_eq!(spawned["status"], "queued");
    let child = spawned["childChatId"].as_str().expect("child chat").to_string();
    let child_row = a
        .core
        .workspace
        .chat(&child)
        .expect("chat read")
        .expect("the child chat's row");
    assert_eq!(child_row.device_id, "device-b", "hosted by the placement");
    assert_eq!(
        child_row.parent_chat_id.as_deref(),
        Some(CONVERSATION),
        "still the bot's thread"
    );
    assert_eq!(a.ran_containing(BRIEF), 0, "A starts nothing for it");

    // B is woken by the escort and runs the brief — once. (The escort gives the
    // dark rows path its 10 s grace before relaying, so this waits.)
    b.wait_for("B ran the brief", |b| b.ran_containing(BRIEF) == 1).await;
    let brief_prompt = b
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains(BRIEF))
        .expect("the brief B ran");
    assert!(
        brief_prompt.contains("Your final reply is your result"),
        "the brief still carries the thread's note: {brief_prompt}"
    );

    // The registry syncs B's session row: its turn ended. The words have not
    // arrived yet — that is the window the settle gate exists for.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let row = loop {
        if let Some(row) = b
            .core
            .workspace
            .read_sessions()
            .expect("B's session rows")
            .into_iter()
            .find(|row| row.chat_id == child && row.status == SessionStatus::Idle)
        {
            break row;
        }
        assert!(tokio::time::Instant::now() < deadline, "B's turn never ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    a.core.workspace.record_session(&row);
    // Held: no reply has landed here, so nothing may be reported as an empty
    // result. (Without the gate this settles on the next tick with "(The thread
    // wrote no final reply…)".)
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let threads = a
        .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": CONVERSATION }))
        .await
        .expect("list threads");
    assert_eq!(
        threads["threads"][0]["status"], "queued",
        "an unlanded transcript is not a settled thread: {threads}"
    );
    assert_eq!(
        a.ran_containing("[result for"),
        0,
        "nothing is reported before the words arrive: {:?}",
        a.ran()
    );

    // The rows land (chat2's job in the real rig), and the settle reads them.
    sync_transcript(&b.core, &a.core, &child);
    a.wait_for("the bot was told", |a| a.ran_containing("[result for") == 1)
        .await;
    let result_prompt = a
        .ran()
        .into_iter()
        .find(|prompt| prompt.contains("[result for"))
        .expect("the bot's result turn");
    assert!(
        result_prompt.contains("the build machine says the parser suite is green"),
        "the thread's own words came back whole: {result_prompt}"
    );
    assert!(
        !result_prompt.contains("no final reply"),
        "and not as an empty result: {result_prompt}"
    );

    // Exactly once, on both sides, after everything settled: B ran the brief
    // once (the escort and any synced doc row are one execution), and A queued
    // one result turn.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(b.ran_containing(BRIEF), 1, "{:?}", b.ran());
    assert_eq!(a.ran_containing("[result for"), 1, "{:?}", a.ran());
    // The bot's own result turn names the brief; a *thread's* run is the one
    // that carries the note about how its result returns, and A ran none.
    assert_eq!(
        a.ran()
            .iter()
            .filter(|prompt| prompt.contains("This is a thread a bot started."))
            .count(),
        0,
        "A never runs the thread's work: {:?}",
        a.ran()
    );
    let settled = a
        .rpc(methods::LIST_BOT_THREADS, json!({ "chatId": CONVERSATION }))
        .await
        .expect("list threads");
    assert_eq!(settled["threads"][0]["status"], "completed");
    assert!(settled["threads"][0]["resultTurnId"].is_string());

    a.core.shutdown().await;
    b.core.shutdown().await;
}
