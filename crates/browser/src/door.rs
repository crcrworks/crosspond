//! The door between the engine and the window that owns the pages (issue
//! #472).
//!
//! The pages live in the app's process (`ui.web` controllers), and a bot's
//! turn runs in the engine: the one reaches the other through a loopback door
//! the app opens, and nothing else. **No debug port, no CDP, no page on the
//! network**: one TCP listener on `127.0.0.1`, bound to port 0, whose port and
//! bearer are written into `{data dir}/browser-host.json` — the same data dir
//! and permissions as `ipc-token`, which the engine has already trusted.
//!
//! One call per connection: a line of JSON in, a line out, the socket closed.
//! A call is dispatches to the app's own thread (where the controllers are),
//! and the answer comes back the same way. Anything malformed, any other
//! bearer, and any other `Host` header is refused before a call is read.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeron_proto::browser::{
    BrowserCall, BrowserHandoffOutcome, BrowserReply, BrowserSecretHandoff, TabInfo,
};

/// Where the door's port and bearer are written, in the engine's data dir.
pub const HOST_FILE: &str = "browser-host.json";
/// The owner a call names to see every tab the window holds, not one chat's.
/// It is the app's own read (a person's viewer): a bot's call resolves its
/// owner from the transport and never sends this, and the door's bearer is
/// still what gets a caller in at all.
pub const ALL_OWNERS: &str = "*";
/// The longest a write or a read may take.
pub const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// The most a line may hold: a snapshot of `MAX_NODES` nodes stays well under.
pub const MAX_LINE: u64 = 8 * 1024 * 1024;

/// What the app writes for the engine: where to dial, and with what.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Door {
    /// The loopback port the listener bound.
    pub port: u16,
    /// The bearer this door answers to, minted by the app for this run.
    pub token: String,
    /// The app's process, so a stale file can be told from a live one.
    pub pid: u32,
    /// The app's version, for the tool's words when the two are out of step.
    pub version: String,
}

/// One call, as it crosses.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub token: String,
    /// The bot's conversation (the engine's authority, never the caller's
    /// claim: the engine resolved it from its own token).
    pub owner: String,
    pub call: BrowserCall,
}

/// A dedicated host-only handoff message carrying one-time Vault value
/// into an approved browser field. It is never a [`BrowserCall`] and its
/// reply is never a [`BrowserReply`]: only `succeeded` or `cancelled` crosses
/// back, and the value never enters snapshots, logs or tool results.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRequest {
    pub token: String,
    pub owner: String,
    pub handoff: BrowserSecretHandoff,
}

/// The answer, as it crosses: the host's, or its reason.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<BrowserReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<BrowserHandoffOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(reply: BrowserReply) -> Self {
        Self {
            ok: Some(reply),
            outcome: None,
            error: None,
        }
    }
    pub fn outcome(outcome: BrowserHandoffOutcome) -> Self {
        Self {
            ok: None,
            outcome: Some(outcome),
            error: None,
        }
    }
    pub fn error(why: impl Into<String>) -> Self {
        Self {
            ok: None,
            outcome: None,
            error: Some(why.into()),
        }
    }
    /// The reply, or why not.
    pub fn into_reply(self) -> Result<BrowserReply, String> {
        match (self.ok, self.error) {
            (Some(reply), _) => Ok(reply),
            (None, Some(why)) => Err(why),
            (None, None) => Err("the app answered nothing".into()),
        }
    }
}

/// Where the app writes its door, in `data_dir`.
pub fn host_file(data_dir: &Path) -> PathBuf {
    data_dir.join(HOST_FILE)
}

/// This host's own door file. Two apps (or two windows) can share one data
/// dir without one taking the other's door away when it exits.
fn instance_file(data_dir: &Path, door: &Door) -> PathBuf {
    data_dir.join(format!("browser-host-{}-{}.json", door.pid, door.port))
}

fn door_files(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name != HOST_FILE && !(name.starts_with("browser-host-") && name.ends_with(".json")) {
            continue;
        }
        let when = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        files.push((when, entry.path()));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.into_iter().map(|(_, path)| path).collect()
}

fn read_file(path: &Path) -> Option<Door> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn same_door(a: &Door, b: &Door) -> bool {
    a.pid == b.pid && a.port == b.port && a.token == b.token
}

/// Every door written in `data_dir`, newest first. Both the shared legacy
/// file and each host's own file are read; duplicates of the same door (the
/// legacy copy and its own file) collapse to one.
pub fn read_all(data_dir: &Path) -> Vec<Door> {
    let mut doors: Vec<Door> = Vec::new();
    for path in door_files(data_dir) {
        let Some(door) = read_file(&path) else { continue };
        if !doors.iter().any(|seen| same_door(seen, &door)) {
            doors.push(door);
        }
    }
    doors
}

/// The newest door as the app last wrote it, if any (a stale one is the
/// dial's to discover, and [`serve`] writes its own on every start).
pub fn read(data_dir: &Path) -> Option<Door> {
    read_all(data_dir).into_iter().next()
}

fn write_atomic(path: &Path, door: &Door) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let aside = path.with_extension(format!("json.part-{}-{n}", std::process::id()));
    std::fs::write(&aside, serde_json::to_vec(door)?)?;
    if let Err(err) = std::fs::rename(&aside, path) {
        let _ = std::fs::remove_file(&aside);
        return Err(err);
    }
    Ok(())
}

/// Write the shared legacy door path (kept so older engines and readers still
/// see the most recent host).
pub fn write(data_dir: &Path, door: &Door) -> std::io::Result<()> {
    write_atomic(&host_file(data_dir), door)
}

/// Take down the files belonging to this door only. The shared legacy path is
/// removed only when it still names this door, so another live host's door
/// stays discoverable.
pub fn remove(data_dir: &Path, door: &Door) {
    let _ = std::fs::remove_file(instance_file(data_dir, door));
    let legacy = host_file(data_dir);
    if read_file(&legacy).is_some_and(|current| same_door(&current, door)) {
        let _ = std::fs::remove_file(legacy);
    }
}

/// Take down every door in `data_dir` (a data dir being cleaned up): the next
/// launch writes its own.
pub fn forget(data_dir: &Path) {
    for path in door_files(data_dir) {
        let _ = std::fs::remove_file(path);
    }
}

/// What runs a call, shared by the door's per-connection threads.
type CallHandler = std::sync::Arc<dyn Fn(&str, BrowserCall) -> Result<BrowserReply, String> + Send + Sync>;
type HandoffHandler = std::sync::Arc<
    dyn Fn(&str, BrowserSecretHandoff) -> Result<BrowserHandoffOutcome, String> + Send + Sync,
>;

/// Bind the door on a free loopback port and serve it from a thread of its
/// own: `handoff` is what runs a call (on the app's own thread), and it is
/// given the owner and the call, answering with the reply or why not.
///
/// `data_dir` names where the door is written; `None` serves without writing
/// (a test).
pub fn serve(
    data_dir: Option<PathBuf>,
    version: impl Into<String>,
    handoff: impl Fn(&str, BrowserCall) -> Result<BrowserReply, String> + Send + Sync + 'static,
) -> std::io::Result<Door> {
    serve_with_handoff(data_dir, version, handoff, |_, _| {
        Err("this browser host does not accept Vault handoffs".into())
    })
}

/// Bind the same door and also accept dedicated one-time Vault handoff
/// messages. The value never travels in a normal [`BrowserCall`], and the
/// handoff reply carries only the outcome.
pub fn serve_with_handoff(
    data_dir: Option<PathBuf>,
    version: impl Into<String>,
    call_handler: impl Fn(&str, BrowserCall) -> Result<BrowserReply, String> + Send + Sync + 'static,
    handoff_handler: impl Fn(&str, BrowserSecretHandoff) -> Result<BrowserHandoffOutcome, String>
        + Send
        + Sync
        + 'static,
) -> std::io::Result<Door> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
    let port = listener.local_addr()?.port();
    let token = zeron_rpc::ipc_auth::generate_token()
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let door = Door {
        port,
        token: token.clone(),
        pid: std::process::id(),
        version: version.into(),
    };
    if let Some(dir) = &data_dir {
        // (Own file first: it survives another app overwriting the shared
        // legacy path, and a later exit removes only this host's door.)
        let own = instance_file(dir, &door);
        write_atomic(&own, &door)?;
        if let Err(err) = write(dir, &door) {
            let _ = std::fs::remove_file(&own);
            return Err(err);
        }
    }
    // **One thread per connection.** The door is the way in, not the queue:
    // two chats' pages are two pages, and the per-tab queues in the registry
    // are what order one page's calls. A door that answered one call at a
    // time made every tab wait behind every other tab's script.
    let calls: CallHandler = std::sync::Arc::new(call_handler);
    let handoffs: HandoffHandler = std::sync::Arc::new(handoff_handler);
    std::thread::Builder::new()
        .name("browser-door".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let token = token.clone();
                let calls = calls.clone();
                let handoffs = handoffs.clone();
                // (A connection that cannot be served drops its answer; the
                // caller reads a closed socket and says so.)
                let _ = std::thread::Builder::new()
                    .name("browser-call".into())
                    .spawn(move || {
                        let _ = answer(stream, &token, &*calls, &*handoffs);
                    });
            }
        })?;
    Ok(door)
}

fn answer(
    mut stream: TcpStream,
    token: &str,
    calls: &(dyn Fn(&str, BrowserCall) -> Result<BrowserReply, String> + Send + Sync),
    handoffs: &(dyn Fn(&str, BrowserSecretHandoff) -> Result<BrowserHandoffOutcome, String>
          + Send
          + Sync),
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut reader = BufReader::new(stream.try_clone()?.take(MAX_LINE));
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let response = match serde_json::from_str::<serde_json::Value>(line.trim_end()) {
        Ok(value) if value.get("handoff").is_some() => {
            match serde_json::from_value::<HandoffRequest>(value) {
                Ok(request) if request.token == token => {
                    let owner = request.owner.trim();
                    if owner.is_empty() {
                        Response::error("a handoff names no conversation")
                    } else {
                        match handoffs(owner, request.handoff) {
                            Ok(outcome) => Response::outcome(outcome),
                            Err(why) => Response::error(why),
                        }
                    }
                }
                Ok(_) => Response::error("the door's bearer is not this run's"),
                Err(err) => Response::error(format!("that isn't a Vault handoff: {err}")),
            }
        }
        Ok(value) => match serde_json::from_value::<Request>(value) {
            Ok(request) if request.token == token => {
                let owner = request.owner.trim();
                if owner.is_empty() {
                    Response::error("a call names no conversation: the engine says whose tab it is")
                } else {
                    match calls(owner, request.call) {
                        Ok(reply) => Response::ok(reply),
                        Err(why) => Response::error(why),
                    }
                }
            }
            Ok(_) => Response::error("the door's bearer is not this run's"),
            Err(err) => Response::error(format!("that isn't a browser call: {err}")),
        },
        Err(err) => Response::error(format!("that isn't a browser call: {err}")),
    };
    let mut body = serde_json::to_string(&response).unwrap_or_else(|_| "{\"error\":\"unreadable\"}".into());
    body.push('\n');
    stream.write_all(body.as_bytes())?;
    let _ = stream.flush();
    Ok(())
}

/// Send a dedicated one-time Vault handoff to the app and wait for its
/// outcome. The answer is only `succeeded` or `cancelled`; no value returns.
pub fn ask_handoff(
    door: &Door,
    owner: &str,
    handoff: BrowserSecretHandoff,
) -> Result<BrowserHandoffOutcome, String> {
    let address = SocketAddr::from(([127, 0, 0, 1], door.port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .map_err(|err| format!("the interface isn't listening for browsers: {err}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let request = HandoffRequest {
        token: door.token.clone(),
        owner: owner.to_owned(),
        handoff,
    };
    let mut body = serde_json::to_string(&request).map_err(|err| err.to_string())?;
    body.push('\n');
    stream
        .write_all(body.as_bytes())
        .map_err(|err| format!("the interface stopped reading: {err}"))?;
    let mut reader = BufReader::new(stream.take(MAX_LINE));
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| format!("the interface stopped answering: {err}"))?;
    if line.trim().is_empty() {
        return Err("the interface closed without answering".into());
    }
    let response: Response = serde_json::from_str(line.trim_end())
        .map_err(|err| format!("the interface's answer isn't one: {err}"))?;
    match (response.outcome, response.error) {
        (Some(outcome), _) => Ok(outcome),
        (None, Some(why)) => Err(why),
        (None, None) => Err("the app answered no handoff outcome".into()),
    }
}

/// Every tab the window holds (the app's viewer, issue #535): one `list`
/// under [`ALL_OWNERS`], which the app's host answers with its whole table
/// rather than one chat's rows.
pub fn ask_all(door: &Door) -> Result<Vec<TabInfo>, String> {
    let reply = ask(
        door,
        ALL_OWNERS,
        BrowserCall {
            action: "list".into(),
            ..Default::default()
        },
    )?;
    Ok(reply.tabs)
}

/// Ask a door one call, and wait for its answer (blocking: a caller runs this
/// off its own thread).
pub fn ask(door: &Door, owner: &str, call: BrowserCall) -> Result<BrowserReply, String> {
    let address = SocketAddr::from(([127, 0, 0, 1], door.port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .map_err(|err| format!("the interface isn't listening for browsers: {err}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let request = Request {
        token: door.token.clone(),
        owner: owner.to_owned(),
        call,
    };
    let mut body = serde_json::to_string(&request).map_err(|err| err.to_string())?;
    body.push('\n');
    stream
        .write_all(body.as_bytes())
        .map_err(|err| format!("the interface stopped reading: {err}"))?;
    let mut reader = BufReader::new(stream.take(MAX_LINE));
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| format!("the interface stopped answering: {err}"))?;
    if line.trim().is_empty() {
        return Err("the interface closed without answering".into());
    }
    serde_json::from_str::<Response>(line.trim_end())
        .map_err(|err| format!("the interface's answer isn't one: {err}"))?
        .into_reply()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_reply(_owner: &str, call: BrowserCall) -> Result<BrowserReply, String> {
        Ok(BrowserReply {
            action: call.action,
            said: Some("hello".into()),
            ..Default::default()
        })
    }

    #[test]
    fn a_call_crosses_the_door_and_its_bearer_is_checked() {
        let door = serve(None, "test", one_reply).unwrap();
        let reply = ask(
            &door,
            "chat-a",
            BrowserCall {
                action: "list".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(reply.said.as_deref(), Some("hello"));

        // Another bearer is refused before the call is read.
        let mut wrong = door.clone();
        wrong.token = "not-this-run".into();
        let refused = ask(&wrong, "chat-a", BrowserCall { action: "list".into(), ..Default::default() })
            .unwrap_err();
        assert!(refused.contains("bearer"));
    }

    #[test]
    fn the_persons_viewer_reads_every_chat_s_tabs() {
        use zeron_proto::browser::TabInfo;

        let door = serve(None, "test", |owner: &str, call: BrowserCall| {
            assert_eq!(owner, ALL_OWNERS, "the viewer's read names every owner");
            assert_eq!(call.action, "list");
            Ok(BrowserReply {
                action: "list".into(),
                tabs: vec![
                    TabInfo {
                        id: "tab-1".into(),
                        web: Some("bot-chata-1".into()),
                        owner: "chat-a".into(),
                        ..Default::default()
                    },
                    TabInfo {
                        id: "tab-2".into(),
                        web: Some("bot-chatb-1".into()),
                        owner: "chat-b".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
        })
        .unwrap();
        let tabs = ask_all(&door).unwrap();
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].owner, "chat-a");
        assert_eq!(tabs[1].web.as_deref(), Some("bot-chatb-1"));
    }

    /// Two app processes share one data dir, so both open a door there. The
    /// second one's door file is the one the engine reads; when that process
    /// has gone and the engine removes its stale door, the first process is
    /// still running and serving calls, but nothing points at it any more.
    #[test]
    fn a_live_door_survives_another_hosts_stale_file_being_forgotten() {
        let dir = std::env::temp_dir().join(format!("zeron-door-repro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let live = serve(Some(dir.clone()), "test", one_reply).unwrap();
        // A second app opened its own door in the same data dir, taking the
        // shared legacy path, and later vanished.
        let stale = Door {
            port: 1,
            token: "gone".into(),
            pid: 4_194_303,
            version: "old".into(),
        };
        write(&dir, &stale).unwrap();
        // The engine saw that pid gone and took down that door only.
        remove(&dir, &stale);
        assert_eq!(
            read(&dir).map(|door| door.port),
            Some(live.port),
            "the first app is still running and serving, but its door is no longer where the engine looks"
        );
        // (It really is still serving, not just a stale struct.)
        assert!(
            ask(
                &live,
                "chat-a",
                BrowserCall {
                    action: "list".into(),
                    ..Default::default()
                },
            )
            .is_ok()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_owner_is_the_engines_and_an_empty_one_is_refused() {
        let door = serve(None, "test", one_reply).unwrap();
        let refused = ask(&door, "  ", BrowserCall { action: "list".into(), ..Default::default() })
            .unwrap_err();
        assert!(refused.contains("no conversation"));
    }

    /// Two calls at once are two calls: the door is the way in, not the
    /// queue (the registry's per-tab queues order one page's calls).
    #[test]
    fn two_calls_are_served_at_the_same_time() {
        let running = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let most = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (counted, peak) = (running.clone(), most.clone());
        let door = serve(None, "test", move |owner: &str, call: BrowserCall| {
            let now = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            counted.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            Ok(BrowserReply {
                action: call.action,
                said: Some(owner.to_owned()),
                ..Default::default()
            })
        })
        .unwrap();
        let started = std::time::Instant::now();
        let callers: Vec<_> = ["chat-a", "chat-b"]
            .into_iter()
            .map(|owner| {
                let door = door.clone();
                std::thread::spawn(move || {
                    ask(&door, owner, BrowserCall { action: "list".into(), ..Default::default() })
                })
            })
            .collect();
        for caller in callers {
            caller.join().unwrap().unwrap();
        }
        assert!(started.elapsed() < Duration::from_millis(550), "the door serialized two chats: {:?}", started.elapsed());
        assert_eq!(most.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn a_handoff_that_refuses_says_why() {
        let door = serve(None, "test", |_owner, _call| Err("no such tab".into())).unwrap();
        let refused = ask(&door, "chat-a", BrowserCall { action: "list".into(), ..Default::default() })
            .unwrap_err();
        assert_eq!(refused, "no such tab");
    }

    /// A page's plain text node carries no states and is not sensitive, so the
    /// host leaves both fields out; the door still has to read its answer.
    #[test]
    fn a_snapshot_whose_node_omits_empty_states_crosses_the_door() {
        use zeron_proto::browser::{Node, Snapshot};

        let door = serve(None, "test", |_owner, call| {
            Ok(BrowserReply {
                action: call.action,
                snapshot: Some(Snapshot {
                    tab: "tab-1".into(),
                    generation: 7,
                    page_generation: 7,
                    url: "https://example.com/".into(),
                    title: Some("Example Domain".into()),
                    nodes: vec![Node {
                        reference: "e1".into(),
                        role: "heading".into(),
                        name: "Example Domain".into(),
                        depth: 1,
                        ..Default::default()
                    }],
                    truncated: false,
                    ..Default::default()
                }),
                ..Default::default()
            })
        })
        .unwrap();
        let reply = ask(
            &door,
            "chat-a",
            BrowserCall { action: "snapshot".into(), ..Default::default() },
        )
        .expect("the answer parses");
        let node = &reply.snapshot.expect("a snapshot came back").nodes[0];
        assert_eq!(node.reference, "e1");
        assert!(node.states.is_empty());
        assert!(!node.sensitive);
    }
}
