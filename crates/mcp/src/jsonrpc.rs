//! MCP stdio transport: newline-delimited JSON-RPC 2.0 on stdin/stdout.
//!
//! Requests are handled concurrently (a `wait_for_turn` may block for
//! minutes while the client keeps pinging); responses are serialized through
//! one writer task so frames never interleave. The one notification the server
//! sends on its own, `notifications/tools/list_changed` (when the engine's
//! plugin tools change), goes through the same writer.
//!
//! The server must outlive anything its client sends: a client never restarts
//! a stdio server that exits (its agent loses the tools for the session), so
//! a bad line is skipped, never fatal, and a reply too big for the client to
//! read is cut down rather than sent whole. A long call reports progress, as
//! clients abort a call that goes quiet; `notifications/cancelled` stops one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use zeron_proto::HarnessId;

use crate::tools::Tools;

/// Protocol revisions this server knows. The client's requested revision
/// is echoed when it is one of these; otherwise the newest is offered and
/// the client decides whether to continue (per the MCP handshake rules).
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL: &str = "2025-06-18";

/// What every agent Crosspond launches reads on every request (Claude Code puts
/// a server's instructions in its context whole, while its tools load only
/// when searched for), so it says only what the agent needs to reach for a
/// tool. How to use one is in that tool's own description: chat kinds,
/// hosts, Cloud and the one-level rule in `create_chat`, the visual API and
/// its style in `show_visual`.
const INSTRUCTIONS: &str = "\
Crosspond runs coding agents in chats, each on a device and optionally in a project there. \
Crosspond is a separate repository from `zeronsh/zeron`, and its built-in MCP server is named \
`crosspond`. These tools find devices, projects, harnesses, models and chats; create chats to delegate \
work to, on any connected provider (not only your own); and message, wait on, read and \
answer them, on any of the person's devices. `run_command` runs shell commands on any online \
device as your own shell tool does here. Chats are named by id, unique id prefix, or exact \
title; `whoami` gives yours. \
For parallel work, start every chat before waiting on any: `create_chats` or `send_messages` \
(or `wait: false`, then `wait_for_turn`).\n\
\n\
Where `show_visual` is offered and a chart, table, diagram, dashboard, or 3D view would say \
more than prose, show one with it before your final reply, and don't restate it there. Show \
an image file with `show_image`.\n\
\n\
Your tool list is this chat's complete surface for its context: a tool your instructions name \
but your list lacks is one that appears in another context (a collaboration thread, a bot's \
own conversation, a task's review thread), not a missing feature. `describe_tool` names every \
tool, says where the ones not offered here appear, and gives one tool's full declaration — ask \
it instead of re-listing tools or searching files for a schema.";

/// Appended to [`INSTRUCTIONS`] where the agent is offered
/// `wait_on_background` ([`zeron_proto::McpServer::WAITS_ON_BACKGROUND_ENV`]).
/// (Claude Code also gets the longer note in its system prompt.)
const WAITS_ON_BACKGROUND: &str = "\n\n\
Before ending a turn while background work you'll come back to is still running (tests, a \
build), call `wait_on_background` with its task id; never for a dev server or a watcher.";

/// How [`INSTRUCTIONS`] says to work in parallel; what takes its place where
/// the host runs delegated work in the background ([`crate::Delegation`]).
const PARALLEL: &str = "For parallel work, start every chat before waiting on any: `create_chats` or `send_messages` \
(or `wait: false`, then `wait_for_turn`).";
/// [`PARALLEL`] for a bot's own conversation: its work is threads, not chats.
const PARALLEL_THREADS: &str = "For parallel work, start every thread before ending the turn: `create_thread`, one per \
independent task.";
const DELEGATES: &str = "Work you delegate runs in the background: put a whole task in `create_chat`'s (or, for several \
at once, `create_chats`') `prompt`, carry on, and when there is nothing else to do, end your turn. Your chat reads as \
waiting and Crosspond wakes you with the results in one message; don't wait for them or poll. Work with your own child \
chats. Start a standalone chat, or act on a chat that isn't your child (`peer: true`), only when the person asks or \
there is no other way.";
const DELEGATE: &str = "Another chat delegated this work to you: your final reply goes back to it as your result, by \
itself, so make that reply complete, and don't message the other chat to report. Ask a question only if you can't go on.";

/// Appended to [`INSTRUCTIONS`] when the host launched the agent without its
/// own subagent tools ([`zeron_proto::McpServer::SIDE_CHATS_ONLY_ENV`]).
const SIDE_CHATS_ONLY: &str = "\n\n\
Your own subagent tools are turned off in Crosspond's settings: where you would start a \
subagent, delegate through Crosspond chats instead, with `create_chats` (or `create_chat`).";

/// [`SIDE_CHATS_ONLY`] for a bot's own conversation, where `create_chat` is
/// refused for an implicit child: heavy work is a thread, so its result is
/// queued (issue #570).
const SIDE_CHATS_ONLY_BOT: &str = "\n\n\
Your own subagent tools are turned off in Crosspond's settings: for heavy work you would \
delegate, start a thread instead, with `create_thread` (or `start_task` when the work is one \
task to see through). A child chat made here reports nothing.";

/// Appended to [`INSTRUCTIONS`] where the runtime keeps its own delegation
/// tools that Crosspond cannot take away at launch (issue #283). A runtime's
/// own prompt recommends them, so the rule names them.
const NATIVE_SUBAGENTS: &str = "\n\n\
Your runtime's own subagent tools ({tools}) are not Crosspond's: work you start there never \
becomes a thread, lands in no ledger and is never seen by the person. {instead}, even where the \
runtime suggests its own tool.";

/// What a bot's own conversation uses instead: the tools only it is offered
/// (`CREATE_THREAD`, `START_TASK`).
const START_A_THREAD: &str =
    "For work that belongs in a thread, use `create_thread` (or `start_task` when the work is one task to see through)";

/// What every other run uses instead: a thread and a collaboration run are
/// offered no `create_thread` of their own, so the chat they work in delegates
/// with `create_chat`, the tool [`SIDE_CHATS_ONLY`] already names.
const OPEN_A_CHAT: &str = "Delegate through `create_chat`";

/// The runtime's own delegation tools that `initialize` must name for
/// `harness`, because Crosspond cannot launch that harness without them (issue
/// #283): an ACP agent's tools ride the agent, not the launch. Antigravity's
/// `acp` has no switch for them, and its `invoke_subagent` starts work with no
/// transcript of its own; Devin's `run_subagent` is the same agent-side tool.
/// Claude Code is launched with `--disallowedTools` where the person turned
/// native subagents off (`zeron_harness::switches_native_subagents`), so it
/// gets [`SIDE_CHATS_ONLY`] instead; Codex, Opencode, Pi, Cursor, Muse and the
/// registry agents either keep each spawn as its own transcript or offer no
/// such tool.
fn native_delegation_tools(harness: Option<HarnessId>) -> Option<&'static str> {
    match harness {
        Some(HarnessId::Antigravity) => Some("`invoke_subagent` and `manage_subagents`"),
        Some(HarnessId::Devin) => Some("`run_subagent`"),
        _ => None,
    }
}

/// What `initialize` tells the agent: when to say it waits where it's offered
/// `wait_on_background`, the side-chat rule when its host turned the agent's
/// own subagents off, and the runtime tools it must not delegate through where
/// Crosspond cannot turn them off.
pub(crate) fn instructions(
    waits: bool,
    side_chats_only: bool,
    delegation: crate::Delegation,
    harness: Option<HarnessId>,
    bot_conversation: bool,
) -> std::borrow::Cow<'static, str> {
    // A bot's own conversation hands work to threads, never to an implicit
    // child chat (issue #570); every other shape keeps its own delegation
    // rule.
    let parallel = match (bot_conversation, delegation) {
        (true, _) => PARALLEL_THREADS,
        (false, crate::Delegation::Off) => PARALLEL,
        (false, crate::Delegation::Parent) => DELEGATES,
        (false, crate::Delegation::Child) => DELEGATE,
    };
    // The tool names only stand where the runtime kept those tools.
    let native = match side_chats_only {
        true => None,
        false => native_delegation_tools(harness),
    };
    if !waits && !side_chats_only && native.is_none() && delegation == crate::Delegation::Off && !bot_conversation {
        return INSTRUCTIONS.into();
    }
    let waits = if waits { WAITS_ON_BACKGROUND } else { "" };
    let side_chats = match (side_chats_only, bot_conversation) {
        (true, true) => SIDE_CHATS_ONLY_BOT,
        (true, false) => SIDE_CHATS_ONLY,
        (false, _) => "",
    };
    let native = match native {
        Some(tools) => NATIVE_SUBAGENTS
            .replace("{tools}", tools)
            .replace(
                "{instead}",
                match bot_conversation {
                    true => START_A_THREAD,
                    false => OPEN_A_CHAT,
                },
            ),
        None => String::new(),
    };
    let base = if bot_conversation {
        INSTRUCTIONS
            .replace("create chats to delegate work to", "start threads to delegate work to")
            .replace(PARALLEL, parallel)
    } else {
        INSTRUCTIONS.replace(PARALLEL, parallel)
    };
    format!("{base}{waits}{side_chats}{native}").into()
}

/// How often a call still running reports progress. Clients abort a call
/// that sends nothing for long enough (Claude Code: 30 minutes); a Crosspond
/// wait may run an hour.
const PROGRESS_EVERY: Duration = Duration::from_secs(30);

/// The largest reply this server writes. Claude Code drops its stdio
/// connection, for good, on a message past 16 MiB.
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

/// Requests in flight, by id, so `notifications/cancelled` can stop one.
type InFlight = Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>>;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Serve MCP on this process's stdin/stdout until stdin closes.
pub async fn serve_stdio(tools: Arc<Tools>) -> anyhow::Result<()> {
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    let list_watch = spawn_tool_list_watch(tools.clone(), out_tx.clone());
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
                || stdout.flush().await.is_err()
            {
                break;
            }
        }
    });

    let in_flight = InFlight::default();
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match stdin.read_until(b'\n', &mut buf).await {
            Ok(0) => break, // the client closed stdin: we're done
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                tracing::warn!(error = %err, "mcp: stdin failed");
                break;
            }
        }
        // A line that isn't UTF-8 fails to parse below, and is answered as
        // such, rather than ending the server.
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                let _ = out_tx
                    .send(
                        error_response(Value::Null, PARSE_ERROR, &format!("parse error: {err}"))
                            .to_string(),
                    )
                    .await;
                continue;
            }
        };
        let Some(response) = route(&tools, message, &out_tx, &in_flight) else {
            continue;
        };
        let _ = out_tx.send(response.to_string()).await;
    }
    // The watch holds a writer handle: stop it so the writer can drain.
    list_watch.abort();
    let _ = list_watch.await;
    drop(out_tx);
    let _ = writer.await;
    Ok(())
}

/// The notification a client re-lists its tools on.
fn list_changed_notification() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
}

/// Follow the engine's plugin tools and write `notifications/tools/list_changed`
/// to `out` (the shared writer) whenever their names change.
fn spawn_tool_list_watch(
    tools: Arc<Tools>,
    out: mpsc::Sender<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (changed_tx, mut changed) = mpsc::channel::<()>(1);
        let watch = tools.watch_plugin_tools(changed_tx);
        let forward = async {
            while changed.recv().await.is_some() {
                if out
                    .send(list_changed_notification().to_string())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        };
        tokio::join!(watch, forward);
    })
}

/// Classify one inbound message. Requests are answered asynchronously via
/// `out`; an immediate `Some` is a synchronous error reply.
fn route(
    tools: &Arc<Tools>,
    message: Value,
    out: &mpsc::Sender<String>,
    in_flight: &InFlight,
) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "expected a JSON-RPC object",
        ));
    };
    let id = object.get("id").cloned();
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match (id, method) {
        (Some(id), Some(method)) => {
            let tools = tools.clone();
            let out = out.clone();
            let key = id.to_string();
            let token = params
                .get("_meta")
                .and_then(|meta| meta.get("progressToken"))
                .cloned();
            let registry = in_flight.clone();
            let done_key = key.clone();
            // Held across the spawn, so a request that finishes at once
            // can't remove its entry before it is made.
            let mut requests = lock(in_flight);
            let task = tokio::spawn(async move {
                let progress = token.map(|token| spawn_progress(token, out.clone()));
                let response = handle_request(&tools, id, &method, params).await;
                if let Some(progress) = progress {
                    progress.abort();
                }
                let _ = out.send(cap_reply(response).to_string()).await;
                lock(&registry).remove(&done_key);
            });
            requests.insert(key, task.abort_handle());
            None
        }
        (None, Some(method)) if method == "notifications/cancelled" => {
            // The client gave up on a request: stop it (a wait holding a
            // subscription to the engine releases it) and send nothing back.
            let key = params.get("requestId").map(Value::to_string);
            if let Some(task) = key.and_then(|key| lock(in_flight).remove(&key)) {
                task.abort();
            }
            None
        }
        (None, Some(method)) => {
            tracing::debug!(method, "mcp: notification");
            None
        }
        // A response to a server-initiated request: we never send any.
        (Some(_), None) => None,
        (None, None) => Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "missing method",
        )),
    }
}

/// Answer one request. Public for tests and for embedding the dispatcher
/// behind another transport.
pub async fn handle_request(tools: &Tools, id: Value, method: &str, params: Value) -> Value {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL);
            let version = if PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL
            };
            ok_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": {
                        "name": "crosspond",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": instructions(tools.waits_on_background(), tools.side_chats_only(), tools.delegation(), tools.harness(), tools.bot_conversation()),
                }),
            )
        }
        "ping" => ok_response(id, json!({})),
        "tools/list" => ok_response(id, json!({ "tools": tools.list_all().await })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return error_response(id, INVALID_PARAMS, "tools/call needs a tool name");
            };
            if !tools.has(name) && !crate::tools::is_plugin_tool_name(name) {
                // A built-in tool this chat is not offered, called anyway
                // (issue #271): answer where it appears. `unknown tool` read as
                // a missing feature, and a bot went looking through files.
                if let Some(appears) = tools.appears_elsewhere(name) {
                    return ok_response(
                        id,
                        json!({
                            "content": [{
                                "type": "text",
                                "text": format!(
                                    "`{name}` is a Crosspond tool, but not one this chat is offered: it appears {appears}. Nothing is missing from your tools — `describe_tool` with its name gives its full declaration and where it appears."
                                ),
                            }],
                            "isError": true,
                        }),
                    );
                }
                return error_response(id, INVALID_PARAMS, &format!("unknown tool: {name}"));
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let response = match tools.call(name, arguments).await {
                // A tool whose reply carries images (the `desktop` tool's
                // screenshot, issue #412) says so in the result itself: MCP's
                // image content block is what a harness turns into something
                // the model can look at, and one text block is all any other
                // tool needs.
                Ok(value) if value.get(TOOL_IMAGES).is_some() => {
                    let blocks = image_content(&value);
                    ok_response(
                        id,
                        json!({
                            "content": blocks,
                            "structuredContent": wrap_structured(strip_images(value)),
                            "isError": false,
                        }),
                    )
                }
                Ok(value) => ok_response(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": pretty(&value) }],
                        "structuredContent": wrap_structured(value),
                        "isError": false,
                    }),
                ),
                Err(message) => ok_response(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                    }),
                ),
            };
            cap_tool_result_response(tools, name, response)
        }
        // Optional capabilities we do not advertise; answer empty rather
        // than erroring so permissive clients do not log noise.
        "resources/list" => ok_response(id, json!({ "resources": [] })),
        "prompts/list" => ok_response(id, json!({ "prompts": [] })),
        other => error_response(id, METHOD_NOT_FOUND, &format!("unknown method: {other}")),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Report progress on token `token` every [`PROGRESS_EVERY`] until aborted.
fn spawn_progress(token: Value, out: mpsc::Sender<String>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut beat = 0u64;
        loop {
            tokio::time::sleep(PROGRESS_EVERY).await;
            beat += 1;
            let note = json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": { "progressToken": token, "progress": beat, "message": "still working" },
            });
            if out.send(note.to_string()).await.is_err() {
                return;
            }
        }
    })
}

/// Drop image blocks from a reply before it is cut for size.
///
/// A screenshot is tens of kilobytes of base64 — well under [`MAX_REPLY_BYTES`]
/// on its own — but a reply that also carried a giant text would be cut at a
/// character boundary inside the image's data, and a broken image is worse
/// than a smaller reply without it: the text still says what it showed.
fn drop_images(response: &mut Value) {
    let Some(blocks) = response
        .pointer_mut("/result/content")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    blocks.retain(|block| block.get("type").and_then(Value::as_str) != Some("image"));
}

/// Apply the entry cap to one `tools/call` reply before it reaches the
/// harness: an oversized text result is persisted whole under this server's
/// tool-output store and replaced by a head/tail preview with a file pointer.
/// Normal results come back byte-for-byte unchanged.
fn cap_tool_result_response(tools: &Tools, name: &str, response: Value) -> Value {
    cap_tool_result_value(response, &tools.output_dir(), &tools.chat_id(), name)
}

/// [`cap_tool_result_response`] with the store location and identity explicit
/// (tests and embedded callers).
pub(crate) fn cap_tool_result_value(
    response: Value,
    output_dir: &std::path::Path,
    chat_id: &str,
    tool_name: &str,
) -> Value {
    use zeron_proto::tool_output as store;

    let Some(result) = response.get("result").and_then(Value::as_object) else {
        return response;
    };
    let blocks = result.get("content").and_then(Value::as_array);
    let texts: Vec<&str> = blocks
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    let joined = if texts.len() == 1 {
        texts[0].to_owned()
    } else {
        texts.join("\n")
    };
    let structured = result.get("structuredContent").map(pretty);
    let text_oversized = store::is_oversized(&joined);
    let structured_oversized = structured
        .as_deref()
        .is_some_and(store::is_oversized);
    if !text_oversized && !structured_oversized {
        return response;
    }
    // The text is normally `pretty(value)` already; only pull the structured
    // copy in when a tool sent its size there beside a short text block.
    let full = if text_oversized {
        joined
    } else {
        let structured = structured.unwrap_or_default();
        if joined.trim().is_empty() {
            structured
        } else {
            format!("{joined}\n\n{structured}")
        }
    };
    let stored = match store::store_output(output_dir, chat_id, tool_name, &full) {
        Ok(stored) => stored,
        Err(err) => {
            // Never drop output without a pointer: if the store cannot write,
            // leave the result for the emergency `cap_reply` guard instead.
            tracing::warn!(chat = %chat_id, tool = %tool_name, error = %err, "tool result store failed");
            return response;
        }
    };
    let preview = store::cap_text(&full, &stored)
        .map(|capped| capped.text)
        .unwrap_or(full);
    let mut replacement = vec![json!({ "type": "text", "text": preview })];
    if let Some(blocks) = blocks {
        // Images are content, not a long text payload: keep them after the
        // preview so screenshots still reach the model.
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("image") {
                replacement.push(block.clone());
            }
        }
    }
    let mut response = response;
    if let Some(result) = response.get_mut("result").and_then(Value::as_object_mut) {
        result.insert("content".into(), Value::Array(replacement));
        // The structured copy would only repeat the full payload (or no longer
        // match the preview), as in `cap_reply`.
        result.remove("structuredContent");
    }
    response
}

/// `response`, cut down to [`MAX_REPLY_BYTES`] when it is bigger: the
/// structured copy goes, and the text is truncated with a pointer to paging.
pub(crate) fn cap_reply(response: Value) -> Value {
    if response.to_string().len() <= MAX_REPLY_BYTES {
        return response;
    }
    let mut response = response;
    drop_images(&mut response);
    if response.to_string().len() <= MAX_REPLY_BYTES {
        return response;
    }
    let Some(result) = response.get("result") else {
        return response;
    };
    // The first *text* block, not necessarily the first block: a reply that
    // still carries an image has its text beside it.
    let text = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|block| block["text"].as_str())
        .unwrap_or_default();
    let mut end = (MAX_REPLY_BYTES / 2).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = format!(
        "{}\n… (reply cut short: too large to send whole. Ask for less, e.g. a smaller `limit` with `offset`.)",
        &text[..end]
    );
    json!({
        "jsonrpc": "2.0",
        "id": response["id"],
        "result": {
            "content": [{ "type": "text", "text": cut }],
            "isError": result["isError"],
        },
    })
}

/// `structuredContent` must be an object; arrays and scalars are wrapped.
/// The key a tool's reply uses to hand MCP image blocks to this layer: an
/// object with the `text` beside them and an `images` array of
/// `{type: "image", mimeType, data}` entries.
pub(crate) const TOOL_IMAGES: &str = "__images";

/// The `content` array for a reply that carries images: its text first (what
/// the tool said), then one block per image.
fn image_content(value: &Value) -> Vec<Value> {
    let mut blocks = Vec::new();
    let payload = value.get(TOOL_IMAGES);
    if let Some(text) = payload.and_then(|images| images.get("text"))
        && !text.is_null()
    {
        blocks.push(json!({ "type": "text", "text": pretty(text) }));
    }
    for image in payload
        .and_then(|images| images.get("images"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        blocks.push(image.clone());
    }
    blocks
}

/// The reply without its image payloads: `structuredContent` keeps the facts
/// (the size, the owner) but not megabytes of base64.
fn strip_images(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.remove(TOOL_IMAGES);
    }
    value
}

fn wrap_structured(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        json!({ "result": value })
    }
}

fn pretty(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub(crate) fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::zeron::{Origin, Crosspond};
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::time::Duration;
    use zeron_rpc::{RpcError, RpcReply, RpcService, memory_client, methods};

    /// An engine whose plugin tools go from one to two, then stay.
    struct Watching;

    #[async_trait]
    impl RpcService for Watching {
        async fn handle(&self, method: &str, _params: Value) -> Result<RpcReply, RpcError> {
            let item = |names: &[&str]| {
                json!({
                    "device": { "id": "d", "name": "Studio" },
                    "tools": names.iter().map(|n| json!({
                        "plugin": "p", "plugin_name": "P", "tool": "t", "mcp_name": n,
                        "description": "", "input": {}, "open": true,
                    })).collect::<Vec<_>>(),
                })
            };
            match method {
                methods::WATCH_PLUGIN_TOOLS => Ok(RpcReply::Stream(
                    futures::stream::iter(vec![item(&["p__one"]), item(&["p__one", "p__two"])])
                        .chain(futures::stream::pending())
                        .boxed(),
                )),
                methods::LIST_PLUGIN_TOOLS => Ok(RpcReply::Value(item(&["p__one"]))),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    fn watching_tools() -> Arc<Tools> {
        Arc::new(Tools::new(Arc::new(Crosspond::with_client(
            memory_client(Arc::new(Watching)),
            Origin::default(),
        ))))
    }

    #[tokio::test]
    async fn list_changed_goes_out_when_the_plugin_tool_names_change() {
        let (out_tx, mut out) = mpsc::channel(8);
        let watch = spawn_tool_list_watch(watching_tools(), out_tx);
        let frame = tokio::time::timeout(Duration::from_secs(5), out.recv())
            .await
            .expect("a notification in time")
            .expect("writer open");
        let frame: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(frame, list_changed_notification());
        assert!(frame.get("id").is_none(), "a notification has no id");
        assert!(
            tokio::time::timeout(Duration::from_millis(200), out.recv())
                .await
                .is_err(),
            "one change, one notification"
        );
        watch.abort();
    }

    #[tokio::test]
    async fn initialize_names_the_harness_tools_a_bot_conversation_must_not_use() {
        // The payload an Antigravity bot's own conversation receives (issue
        // #283): the origin the engine stamps decides both the names and the
        // way out, and `initialize` is where the agent reads them.
        let origin = Origin {
            chat_id: Some("ada-conversation".into()),
            bot_id: Some("ada".into()),
            harness: Some(HarnessId::Antigravity),
            ..Origin::default()
        };
        let tools = Arc::new(Tools::new(Arc::new(Crosspond::with_client(
            memory_client(Arc::new(Watching)),
            origin,
        ))));
        let init = handle_request(&tools, json!(1), "initialize", json!({})).await;
        let text = init["result"]["instructions"].as_str().unwrap();
        assert!(text.contains("`invoke_subagent` and `manage_subagents`"), "{text}");
        assert!(text.contains("`create_thread`"), "{text}");
        assert!(!text.contains("turned off in Crosspond's settings"), "{text}");
    }

    #[tokio::test]
    async fn initialize_advertises_list_changed_and_the_listing_names_plugin_tools() {
        let tools = watching_tools();
        let init = handle_request(&tools, json!(1), "initialize", json!({})).await;
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
        let listed = handle_request(&tools, json!(2), "tools/list", json!({})).await;
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"whoami"));
        assert!(names.contains(&"p__one"));
        for tool in listed["result"]["tools"].as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }
    }

    /// Issue #691: lazy loading belongs to the Pi bridge, not the MCP server.
    /// `tools/list` stays the complete offered surface in one page with a
    /// deterministic order (catalog order, then plugin tools) and no cursor.
    #[tokio::test]
    async fn tools_list_stays_full_single_page_and_deterministic() {
        let tools = watching_tools();
        let listed = handle_request(&tools, json!(2), "tools/list", json!({})).await;
        let result = listed["result"].as_object().unwrap();
        assert!(result.get("nextCursor").is_none(), "single page, no cursor: {listed}");
        let names: Vec<String> = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        let mut expected: Vec<String> = tools.list().iter().map(|t| t.name.to_owned()).collect();
        expected.push("p__one".into());
        assert_eq!(names, expected, "full surface, catalog order then plugin tools");
        let again = handle_request(&tools, json!(3), "tools/list", json!({})).await;
        assert_eq!(again["result"]["tools"], listed["result"]["tools"], "same order each listing");
    }

    #[test]
    fn side_chats_only_instructions_add_the_delegation_rule() {
        assert_eq!(
            instructions(false, false, crate::Delegation::Off, None, false),
            INSTRUCTIONS
        );
        let side_chats = instructions(false, true, crate::Delegation::Off, None, false);
        assert!(side_chats.starts_with(INSTRUCTIONS));
        assert!(side_chats.ends_with("with `create_chats` (or `create_chat`)."));

        // In a bot's own conversation the same switch names the tool the run
        // is actually offered: work is a thread, and `create_chat` is refused
        // for an implicit child (issue #570).
        let bot = instructions(false, true, crate::Delegation::Off, None, true);
        assert!(bot.contains("`create_thread`"), "{bot}");
        assert!(!bot.contains("create_chat"), "{bot}");
        assert!(!bot.contains("create_chats"), "{bot}");
    }

    #[test]
    fn a_bot_conversations_instructions_never_send_it_to_create_chat() {
        for waits in [false, true] {
            for side_chats_only in [false, true] {
                for delegation in [
                    crate::Delegation::Off,
                    crate::Delegation::Parent,
                    crate::Delegation::Child,
                ] {
                    let text = instructions(waits, side_chats_only, delegation, None, true);
                    assert!(text.contains("`create_thread`"), "{text}");
                    assert!(!text.contains("create_chat"), "{text}");
                    assert!(!text.contains("create_chats"), "{text}");
                    assert!(!text.contains("delegate through Crosspond chats"), "{text}");
                }
            }
        }
    }

    /// Issue #283: the bot's harness (Antigravity) keeps its own subagent tools
    /// whatever Crosspond asks, so `initialize` names them instead of claiming
    /// they are off. A harness whose switch Crosspond does have, and one with
    /// no such tool, are told nothing extra. The way out names only the tools
    /// the run is offered: a bot's own conversation starts a thread, and a
    /// thread (or a collaboration run) opens a chat.
    #[test]
    fn a_harness_that_keeps_its_subagents_is_told_they_are_not_threads() {
        let antigravity = instructions(
            false,
            false,
            crate::Delegation::Off,
            Some(HarnessId::Antigravity),
            true,
        );
        assert!(antigravity.contains("start threads to delegate work to"));
        assert!(antigravity.contains("`invoke_subagent` and `manage_subagents`"));
        assert!(antigravity.contains("never becomes a thread"));
        assert!(antigravity.contains("`create_thread`"), "the bot's own way out");
        assert!(!antigravity.contains("turned off in Crosspond's settings"));
        // A thread has no `create_thread` of its own: it is not told to call one.
        let in_a_thread = instructions(
            false,
            false,
            crate::Delegation::Off,
            Some(HarnessId::Antigravity),
            false,
        );
        assert!(in_a_thread.contains("`create_chat`"));
        for absent in ["create_thread", "start_task"] {
            assert!(!in_a_thread.contains(absent), "{absent}: {in_a_thread}");
        }
        let devin = instructions(
            false,
            false,
            crate::Delegation::Off,
            Some(HarnessId::Devin),
            false,
        );
        assert!(devin.contains("`run_subagent`"));
        assert!(devin.contains("`create_chat`"));
        for harness in [HarnessId::ClaudeCode, HarnessId::Codex, HarnessId::Pi] {
            assert_eq!(
                instructions(
                    false,
                    false,
                    crate::Delegation::Off,
                    Some(harness),
                    false
                ),
                INSTRUCTIONS,
                "{harness:?}"
            );
            let bot = instructions(
                false,
                false,
                crate::Delegation::Off,
                Some(harness),
                true,
            );
            assert!(bot.contains("start threads to delegate work to"), "{bot}");
            assert!(!bot.contains("create_chat"), "{bot}");
        }
        // A run whose tools the host did remove is never told to avoid them.
        let off = instructions(
            false,
            true,
            crate::Delegation::Off,
            Some(HarnessId::ClaudeCode),
            true,
        );
        assert!(off.contains("turned off in Crosspond's settings"));
        assert!(!off.contains("`invoke_subagent`"));
    }

    #[test]
    fn background_delegation_replaces_waiting_with_ending_the_turn() {
        let parent = instructions(false, false, crate::Delegation::Parent, None, false);
        assert!(!parent.contains(PARALLEL) && parent.contains(DELEGATES));
        assert!(parent.contains("show_image"), "the rest stands");
        let child = instructions(true, false, crate::Delegation::Child, None, false);
        assert!(child.contains(DELEGATE) && child.ends_with(WAITS_ON_BACKGROUND));
    }

    #[test]
    fn a_reply_too_big_to_send_is_cut_down_not_dropped() {
        let small = ok_response(json!(1), json!({ "content": [{ "type": "text", "text": "hi" }], "isError": false }));
        assert_eq!(cap_reply(small.clone()), small);
        let huge = "é".repeat(MAX_REPLY_BYTES);
        let big = ok_response(
            json!(2),
            json!({
                "content": [{ "type": "text", "text": huge }],
                "structuredContent": { "messages": huge },
                "isError": false,
            }),
        );
        let cut = cap_reply(big);
        assert!(cut.to_string().len() <= MAX_REPLY_BYTES);
        assert_eq!(cut["id"], 2);
        assert!(cut["result"].get("structuredContent").is_none());
        assert!(cut["result"]["content"][0]["text"].as_str().unwrap().ends_with("`offset`.)"));
    }

    #[test]
    fn an_oversized_tool_result_is_previewed_with_a_pointer_and_keeps_the_full_file() {
        let dir = tempfile::tempdir().unwrap();
        let small = ok_response(
            json!(1),
            json!({
                "content": [{ "type": "text", "text": "short output" }],
                "structuredContent": { "ok": true },
                "isError": false,
            }),
        );
        assert_eq!(
            cap_tool_result_value(small.clone(), dir.path(), "chat-1", "read_chat"),
            small,
            "a normal result is untouched"
        );

        let full: String = (0..1_500)
            .map(|i| format!("row {i:04} {}\n", "x".repeat(20)))
            .collect();
        let big = ok_response(
            json!(2),
            json!({
                "content": [{ "type": "text", "text": full }],
                "structuredContent": { "text": full },
                "isError": false,
            }),
        );
        let capped = cap_tool_result_value(big, dir.path(), "chat-1", "read_chat");
        assert!(capped["result"].get("structuredContent").is_none());
        let preview = capped["result"]["content"][0]["text"].as_str().unwrap();
        assert!(preview.contains("row 0000"));
        assert!(preview.contains("row 1499"));
        assert!(preview.contains("saved at"));
        assert!(preview.contains("do not re-run the tool"));
        assert!(preview.len() < zeron_proto::tool_output::TOOL_RESULT_CAP_CHARS);
        // The pointer in the preview names a file holding the whole output,
        // and paging that stored output returns it intact.
        let pointer = preview
            .split("saved at ")
            .nth(1)
            .and_then(|rest| rest.split(" (").next())
            .expect("preview pointer");
        let path = std::path::Path::new(pointer);
        assert!(path.starts_with(dir.path()));
        assert_eq!(std::fs::read_to_string(path).unwrap(), full);
        let id = path.file_stem().unwrap().to_str().unwrap();
        let (round_trip, last) =
            zeron_proto::tool_output::read_output_all(dir.path(), "chat-1", id).unwrap();
        assert_eq!(round_trip, full);
        assert!(last.done && !last.trimmed);
    }

    #[test]
    fn an_oversized_tool_error_is_capped_too() {
        let dir = tempfile::tempdir().unwrap();
        let full = "E".repeat(zeron_proto::tool_output::TOOL_RESULT_CAP_CHARS + 100);
        let big = ok_response(
            json!(3),
            json!({
                "content": [{ "type": "text", "text": full }],
                "isError": true,
            }),
        );
        let capped = cap_tool_result_value(big, dir.path(), "chat-1", "whoami");
        assert_eq!(capped["result"]["isError"], true);
        let preview = capped["result"]["content"][0]["text"].as_str().unwrap();
        assert!(preview.contains("chars omitted"));
        assert!(preview.len() < full.len());
    }

    #[test]
    fn a_tool_result_with_images_becomes_text_then_image_blocks() {
        // What the `desktop` tool's screenshot hands back: the facts as text,
        // the PNG as MCP's own image block, and no base64 repeated into
        // `structuredContent` (issue #412).
        let value = json!({
            TOOL_IMAGES: {
                "text": "A screenshot of this task's GUI machine (1280×800).",
                "images": [{ "type": "image", "mimeType": "image/png", "data": "aGVsbG8=" }],
            },
            "owner": "task-a",
            "width": 1280,
            "height": 800,
        });
        let blocks = image_content(&value);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "text");
        assert!(blocks[0]["text"].as_str().unwrap().contains("1280×800"));
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["mimeType"], "image/png");
        let facts = strip_images(value);
        assert!(facts.get(TOOL_IMAGES).is_none());
        assert_eq!(facts["width"], 1280);
    }

    #[test]
    fn a_reply_cut_for_size_loses_its_image_not_the_text_beside_it() {
        // A huge text beside a small image: the image goes first, so the cut
        // can never land inside base64 and leave a broken picture.
        let response = ok_response(
            json!(3),
            json!({
                "content": [
                    { "type": "text", "text": "x".repeat(MAX_REPLY_BYTES + 1) },
                    { "type": "image", "mimeType": "image/png", "data": "aGVsbG8=" },
                ],
                "isError": false,
            }),
        );
        let cut = cap_reply(response);
        let blocks = cut["result"]["content"].as_array().unwrap();
        assert!(
            blocks.iter().all(|block| block["type"] != "image"),
            "the image was dropped rather than truncated"
        );
        assert!(
            blocks
                .iter()
                .any(|block| block["text"].as_str().is_some_and(|text| text.ends_with("`offset`.)"))),
            "the text is still there, cut: {cut}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_call_reports_progress_until_it_ends() {
        let (tx, mut rx) = mpsc::channel(8);
        let progress = spawn_progress(json!("tok-1"), tx);
        tokio::time::sleep(PROGRESS_EVERY * 2 + Duration::from_secs(1)).await;
        let first: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(first["method"], "notifications/progress");
        assert_eq!(first["params"]["progressToken"], "tok-1");
        assert_eq!(first["params"]["progress"], 1);
        let second: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(second["params"]["progress"], 2);
        progress.abort();
        tokio::time::sleep(PROGRESS_EVERY * 2).await;
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn only_an_agent_offered_wait_on_background_is_told_when_to_use_it() {
        assert!(!INSTRUCTIONS.contains("wait_on_background"));
        let waits = instructions(true, false, crate::Delegation::Off, None, false);
        assert!(waits.starts_with(INSTRUCTIONS));
        assert!(waits.contains("call `wait_on_background`"));
        let both = instructions(true, true, crate::Delegation::Off, None, false);
        assert!(both.contains("call `wait_on_background`"));
        assert!(both.ends_with("with `create_chats` (or `create_chat`)."));
    }
}
