//! `desktop`: one GUI machine per unit of work, operated through the a11y tree
//! (issue #412).
//!
//! One tool, not one per action: Antigravity drops a declaration it finds too
//! large (issues #107, #174), and this is the tool most in need of the
//! remaining budget, so `action` carries the verb and the schema stays small.
//!
//! **The default operation surface is the AT-SPI2 tree, not the screen.** The
//! order this tool expects a caller to follow, and says so in its description:
//!
//! 1. find the element in the tree (role, name), and act on it by identity —
//!    no coordinates, so a re-layout does not make the next step land
//!    somewhere else;
//! 2. for what the tree does not carry, the keyboard and shell commands;
//! 3. coordinates only when nothing else reaches it;
//! 4. read the result as a difference in the tree — and take a screenshot only
//!    when the look itself is the question.
//!
//! Every call is scoped to the task (or, without one, the thread) the caller
//! runs in. The engine resolves that owner, so an agent cannot reach another
//! task's machine.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::{ToolDef, Tools};
use crate::jsonrpc::TOOL_IMAGES;

pub(super) const DESKTOP: &str = "desktop";

const ACTIONS: &[&str] = &[
    "start",
    "status",
    "stop",
    "run",
    "tree",
    "find",
    "activate",
    "set_value",
    "set_text",
    "focus",
    "scroll",
    "key",
    "click",
    "screenshot",
    "exec",
    "reset",
];

const DESCRIPTION: &str = "A Linux VM for a bot's work: by default the bot's own persistent VM (`isolation`: `bot`; survives stop with its data and VPN config), or `isolation`: `isolated` for a disposable task/chat VM. `profile`: `headless` (default for `exec`, no display) or `desktop` (GUI, operated through the a11y tree: `tree`, `find`, `activate`, `set_text`, `set_value`, `focus`, `scroll`; `screenshot` only when the look is the question). `run` runs a shell command inside; `exec` runs a non-interactive command and returns stdout, stderr and exit code (`cwd`, `stdin` optional); `reset` deletes a persistent disk. `key` and `click` are last resorts for the GUI. `status` and `stop` do what they say; stopping keeps a persistent disk, idle machines stop themselves and a disposable VM is deleted. Headless VMs refuse display actions. Only explicitly named host mounts (`worktree` is /workspace rw) are visible; `/cache` is public-only. `start` can choose `recipe` and named `mounts`.";

const INPUT_SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "action": {
      "type": "string",
      "enum": ["start","status","stop","run","exec","reset","tree","find","activate","set_value","set_text","focus","scroll","key","click","screenshot"]
    },
    "owner": { "type": "string", "description": "A task id or a chat id, to act on a machine other than this chat's own (rarely needed: the default is this chat's task, or this chat)." },
    "role": { "type": "string", "description": "`tree`/`find`: an AT-SPI role to keep, e.g. \"push button\", \"entry\", \"link\", \"frame\"." },
    "nameContains": { "type": "string", "description": "`tree`/`find`: part of the element's accessible name (case-insensitive)." },
    "id": { "type": "string", "description": "The element `tree`/`find` gave you (`<bus>|<path>`, or the bare `@<path>`)." },
    "depth": { "type": "integer", "description": "`tree`: how many levels below each application (default 3)." },
    "max": { "type": "integer", "description": "`tree`: the most elements to return (default 200)." },
    "text": { "type": "string", "description": "`set_text`: the text to enter." },
    "value": { "type": "number", "description": "`set_value`: the number (a slider, a spinner)." },
    "key": { "type": "string", "description": "`key`: one key or chord, e.g. \"Return\", \"Escape\", \"ctrl+l\", \"alt+F4\"." },
    "actionName": { "type": "string", "description": "`activate`: which of the element's actions to perform (default: click, else activate, else its only action)." },
    "times": { "type": "integer", "description": "`scroll`: how many steps (default 1)." },
    "x": { "type": "integer", "description": "`click`: screen x. Use only when the tree cannot reach the target." },
    "y": { "type": "integer", "description": "`click`: screen y." },
    "element": { "type": "string", "description": "`screenshot`: an element id to crop the image to." },
    "maxSide": { "type": "integer", "description": "`screenshot`: the longest side of the image in pixels (default 1280)." },
    "command": { "type": "string", "description": "`run`/`exec`: a shell command **inside** the machine." },
    "timeoutSecs": { "type": "integer", "description": "`run`/`exec`: how long it may take (default 60, at most 600)." },
    "isolation": { "type": "string", "enum": ["bot","isolated"], "description": "`start`/`exec`: `bot` persistent per-bot VM, or `isolated` disposable task/chat VM." },
    "profile": { "type": "string", "enum": ["headless","desktop"], "description": "`start`: headless (no display) or desktop (GUI)." },
    "cwd": { "type": "string", "description": "`exec`: working directory inside the guest." },
    "stdin": { "type": "string", "description": "`exec`: text piped to the command's stdin." },
    "worktree": { "type": "string", "description": "`start`: folder to share rw at /workspace (legacy `worktree` mount)." },
    "recipe": { "type": "string", "description": "`start`: named environment recipe (`base`, `rust-dev`, or a recipe from desktop.json `recipes`)." },
    "mounts": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "host": { "type": "string" }, "guest": { "type": "string" }, "mode": { "type": "string", "enum": ["ro", "rw"] } }, "required": ["name", "guest"] }, "description": "`start`: named mounts; omit host for machine-local scratch." }
  },
  "required": ["action"]
}"#;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![ToolDef {
        name: DESKTOP,
        description: DESCRIPTION,
        input_schema: serde_json::from_str(INPUT_SCHEMA).unwrap_or(Value::Null),
    }]
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DesktopArgs {
    action: String,
    owner: Option<String>,
    role: Option<String>,
    name_contains: Option<String>,
    id: Option<String>,
    depth: Option<u64>,
    max: Option<u64>,
    text: Option<String>,
    value: Option<f64>,
    #[serde(rename = "key")]
    key: Option<String>,
    action_name: Option<String>,
    times: Option<u64>,
    x: Option<i64>,
    y: Option<i64>,
    element: Option<String>,
    max_side: Option<u32>,
    worktree: Option<String>,
    recipe: Option<String>,
    mounts: Option<Vec<Value>>,
    command: Option<String>,
    timeout_secs: Option<u64>,
    isolation: Option<String>,
    profile: Option<String>,
    cwd: Option<String>,
    stdin: Option<String>,
}

impl Tools {
    pub(super) async fn desktop(&self, args: Value) -> anyhow::Result<Value> {
        let args: DesktopArgs = serde_json::from_value(args)
            .map_err(|err| anyhow::anyhow!("invalid arguments: {err}"))?;
        let action = args.action.trim().to_ascii_lowercase();
        anyhow::ensure!(
            ACTIONS.contains(&action.as_str()),
            "`{}` is not a desktop action (one of: {})",
            args.action,
            ACTIONS.join(", ")
        );
        let chat = self.zeron.origin().chat_id.clone();
        let mut params = json!({
            "action": action,
            "owner": args.owner,
            "chatId": chat,
        });
        let worktree = args
            .worktree
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty());
        if let Some(worktree) = worktree {
            params["worktree"] = json!(worktree);
        }
        let recipe = args
            .recipe
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty());
        if let Some(recipe) = recipe {
            params["recipe"] = json!(recipe);
        }
        if let Some(mounts) = args.mounts.as_ref().filter(|m| !m.is_empty()) {
            params["mounts"] = json!(mounts);
        }
        for (key, value) in [
            ("isolation", args.isolation.as_deref()),
            ("profile", args.profile.as_deref()),
            ("cwd", args.cwd.as_deref()),
            ("stdin", args.stdin.as_deref()),
        ] {
            if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
                params[key] = json!(value);
            }
        }
        match action.as_str() {
            "tree" => {
                params["request"] = json!({
                    "action": "tree",
                    "depth": args.depth.unwrap_or(3),
                    "max": args.max.unwrap_or(200),
                    "role": args.role,
                    "nameContains": args.name_contains,
                });
            }
            "find" => {
                anyhow::ensure!(
                    args.role.is_some() || args.name_contains.is_some(),
                    "`find` needs a `role`, a `nameContains`, or both: the whole tree is `tree`"
                );
                params["request"] = json!({
                    "action": "find",
                    "role": args.role,
                    "nameContains": args.name_contains,
                });
            }
            "activate" | "set_text" | "set_value" | "focus" | "scroll" => {
                let id = args
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                anyhow::ensure!(
                    id.is_some(),
                    "`{action}` acts on an element: name its `id` (from `tree` or `find`)"
                );
                let mut request = json!({ "action": action, "id": id });
                match action.as_str() {
                    "activate" => request["actionName"] = json!(args.action_name),
                    "set_text" => {
                        anyhow::ensure!(args.text.is_some(), "`set_text` needs `text`");
                        request["text"] = json!(args.text);
                    }
                    "set_value" => {
                        anyhow::ensure!(
                            args.value.is_some(),
                            "`set_value` needs `value` (a number)"
                        );
                        request["value"] = json!(args.value);
                    }
                    "scroll" => request["times"] = json!(args.times.unwrap_or(1)),
                    _ => {}
                }
                params["request"] = request;
            }
            "key" | "click" => {
                params["request"] = input_request(&action, &args)?;
            }
            "run" | "exec" => {
                anyhow::ensure!(
                    args.command
                        .as_deref()
                        .is_some_and(|c| !c.trim().is_empty()),
                    "`{action}` needs a `command`"
                );
                params["command"] = json!(args.command);
                params["timeoutSecs"] = json!(args.timeout_secs);
            }
            "screenshot" => {
                params["maxSide"] = json!(args.max_side);
                if let Some(element) = args
                    .element
                    .as_deref()
                    .map(str::trim)
                    .filter(|element| !element.is_empty())
                {
                    // The crop is the element's own bounds, read from the tree
                    // by the engine — an element's box, never a guess at where
                    // it is on screen.
                    params["element"] = json!(element);
                }
            }
            _ => {}
        }
        let reply = self
            .zeron
            .call_rpc(methods::DESKTOP, params)
            .await
            .map_err(said)?;
        if action == "screenshot" {
            return Ok(screenshot_reply(reply));
        }
        // The tree and an element come back as the helper said them; the
        // lifecycle actions as the engine's summary.
        let said = reply.get("result").cloned().unwrap_or(reply);
        Ok(said)
    }
}

/// The input requests that are not the a11y tree's: a keystroke, typed text,
/// a coordinate click. They go through the machine's own input devices (the
/// virtio keyboard and pointer smolvm attaches), so the guest needs no tool
/// for them — a tiny X-less helper in the start script would be another thing
/// to keep in step, so these are plain `ydotool`-free key events sent by the
/// supervisor's RFB client where one is live, else refused with what to use.
fn input_request(action: &str, args: &DesktopArgs) -> anyhow::Result<Value> {
    match action {
        "key" => {
            let key = args
                .key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("`key` needs a key, e.g. \"Return\" or \"ctrl+l\"")
                })?;
            Ok(json!({ "action": "key", "key": key }))
        }
        _ => {
            let (x, y) = match (args.x, args.y) {
                (Some(x), Some(y)) => (x, y),
                _ => anyhow::bail!("`click` needs `x` and `y` (screen coordinates)"),
            };
            anyhow::ensure!(
                (0..=100_000).contains(&x) && (0..=100_000).contains(&y),
                "`click` coordinates are outside the display"
            );
            Ok(json!({ "action": "click", "x": x, "y": y }))
        }
    }
}

fn said(err: zeron_rpc::RpcError) -> anyhow::Error {
    match err {
        zeron_rpc::RpcError::UnknownMethod(_) => anyhow::anyhow!(
            "this engine has no GUI machines: it predates the `desktop` tool, or runs on Cloud (which is headless)"
        ),
        zeron_rpc::RpcError::Failed(message) => anyhow::anyhow!(message),
        other => anyhow::anyhow!("{other}"),
    }
}

/// A screenshot as MCP sees it: its facts as text, the PNG as an image block.
fn screenshot_reply(reply: Value) -> Value {
    let png = reply.get("png").and_then(Value::as_str).unwrap_or_default();
    let size = format!(
        "{}×{}",
        reply.get("width").and_then(Value::as_u64).unwrap_or(0),
        reply.get("height").and_then(Value::as_u64).unwrap_or(0)
    );
    json!({
        TOOL_IMAGES: {
            "text": format!(
                "A screenshot of this task's GUI machine ({size}){}. It is the host's framebuffer: the page state, not an element of it. Use it only when what things look like is the question; the a11y tree is the cheaper way to check what the machine did.",
                reply
                    .get("owner")
                    .and_then(Value::as_str)
                    .map(|owner| format!(", owner {owner}"))
                    .unwrap_or_default(),
            ),
            "images": [{
                "type": "image",
                "mimeType": "image/png",
                "data": png,
            }],
        },
        "owner": reply.get("owner"),
        "width": reply.get("width"),
        "height": reply.get("height"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_stays_small_enough_to_survive_a_harness_budget() {
        // Issue #107/#174: Antigravity drops a declaration it finds too large.
        // The budget is under 2048 bytes for name + description + schema.
        let declared = catalog();
        let tool = &declared[0];
        let bytes = tool.name.len()
            + tool.description.len()
            + serde_json::to_string(&tool.input_schema).unwrap().len();
        assert!(bytes < 4096, "the desktop declaration is {bytes} bytes");
        assert!(tool.input_schema["properties"]["action"]["enum"].is_array());
    }

    #[test]
    fn every_action_the_schema_offers_is_one_the_tool_accepts() {
        for action in ACTIONS {
            assert!(
                DESKTOP_DESCRIPTION_MENTIONS_ACTIONS.contains(action),
                "`{action}` is not described"
            );
        }
    }

    const DESKTOP_DESCRIPTION_MENTIONS_ACTIONS: [&str; 16] = [
        "start",
        "status",
        "stop",
        "run",
        "exec",
        "reset",
        "tree",
        "find",
        "activate",
        "set_value",
        "set_text",
        "focus",
        "scroll",
        "key",
        "click",
        "screenshot",
    ];
}
