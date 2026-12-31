//! `browser`: the app's own browser tabs, as a bot's work (issue #472).
//!
//! The pages live in the app that shows them (`ui.web` controllers, zgx), and
//! the engine reaches them through the app's own loopback door
//! (`zeron_browser::door`) — never a debug port and never a page's JavaScript.
//! This tool is the one shape a caller uses, built for a model rather than a
//! protocol:
//!
//! 1. `list` (or `open`) — every tab Crosspond's window holds, the person's
//!    own and other chats' included;
//! 2. `snapshot` — the page as a bounded tree of nodes, each with a short ref
//!    (`e12@3`), its role, its name and the states that matter;
//! 3. `click` / `fill` / `press` / `scroll` — by that ref, nothing else;
//! 4. `snapshot` again when it helps, or `includeSnapshot` on the act that
//!    moves the page: a ref belongs to its element, and survives a new
//!    snapshot. Only a replaced document or a node that left the page makes
//!    one stale, and the refusal says which.
//!
//! One tool with an `action`, like `desktop`, because a harness drops a
//! declaration it finds too large (issues #107, #174) and because a page is a
//! conversation of small steps rather than fifteen tools.
//!
//! **What it does not do.** No arbitrary JavaScript (the scripts are the
//! host's, `zeron_browser::script`); no coordinates; a password, a payment, a
//! one-time code or a confirmation is the person's, refused with words that say
//! so; and a tab the person is using is theirs until they let it go
//! ([`BrowserError::TakenOver`]). A tab records the chat that opened it (or the
//! person, for a tab they opened), and the engine, never the arguments, says
//! which chat is calling; every chat may use any tab in the window.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_proto::browser::{ACTIONS, BrowserCall};
use zeron_rpc::methods;

use super::{ToolDef, Tools};
use crate::jsonrpc::TOOL_IMAGES;

pub(super) const BROWSER: &str = "browser";

const DESCRIPTION: &str = "The browser tabs of Crosspond's own window (issue #472), not an external browser. `list` every tab the window holds — the person's and every chat's, with its `tab` id, `web`, `owner`, address and title; `open` one at `url` for this chat; `snapshot` any tab as a bounded tree of nodes with refs (`e12@3`), role, name and states, plus body `text` on a separate bounded channel (viewport first). Snapshot filters: `scope` (a ref subtree or a landmark like `main`), `role`, `nameContains`; when truncated, totals and narrowing hints say what was cut. `click`, `fill`, `press`, `scroll` one of those refs; `navigate`, `back`, `forward`, `reload` the page; `wait` for text (`textAs`), a ref, or the page to settle; `close` and `status`. `goal` (with `goal` and optional `maxSteps`, default 6) runs an opt-in Decision Model fast loop of click/scroll/wait when one is chosen in Settings → Models; it returns `escalated: true` with the latest snapshot and `trace` when text input, low confidence, sensitive/login/CAPTCHA/blocked pages, a stall, an error/timeout or the step cap needs the main model. `screenshot` is refused by the production host (no native capture hook yet). Name a tab by its `tab` id (or its `web` id) when it is not this chat's. A ref belongs to its element: taking another snapshot keeps the refs of nodes still in the page, so an old ref is still good. An act reply's `changed` says the page may have moved; `includeSnapshot` returns a fresh snapshot in that same reply, so do not take one just to confirm an act. A ref is stale only when its document was replaced or its node left or changed: the error says which and names the live generation — take a new snapshot once and retry with its ref. A password, a payment, a code or a confirmation is the person's. A tab the person takes over is theirs while they hold it. No JavaScript.";

const INPUT_SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "action": {
      "type": "string",
      "enum": ["list","open","close","navigate","snapshot","click","fill","press","scroll","wait","back","forward","reload","screenshot","status","goal","login"]
    },
    "tab": { "type": "string" },
    "url": { "type": "string" },
    "title": { "type": "string" },
    "ref": { "type": "string" },
    "text": { "type": "string" },
    "clear": { "type": "boolean" },
    "key": { "type": "string" },
    "direction": { "type": "string" },
    "times": { "type": "integer" },
    "amount": { "type": "integer" },
    "timeoutMs": { "type": "integer" },
    "textAs": { "type": "string" },
    "maxSide": { "type": "integer" },
    "scope": { "type": "string" },
    "role": { "type": "string" },
    "nameContains": { "type": "string" },
    "includeSnapshot": { "type": "boolean" },
    "goal": { "type": "string" },
    "maxSteps": { "type": "integer" },
    "service": { "type": "string" },
    "fieldKind": { "type": "string", "enum": ["password","username","email","one-time-code"] }
  },
  "required": ["action"]
}"#;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![ToolDef {
        name: BROWSER,
        description: DESCRIPTION,
        input_schema: serde_json::from_str(INPUT_SCHEMA).unwrap_or(Value::Null),
    }]
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BrowserArgs {
    action: String,
    tab: Option<String>,
    url: Option<String>,
    title: Option<String>,
    #[serde(rename = "ref")]
    reference: Option<String>,
    text: Option<String>,
    clear: Option<bool>,
    key: Option<String>,
    direction: Option<String>,
    times: Option<u32>,
    amount: Option<u32>,
    timeout_ms: Option<u64>,
    text_as: Option<String>,
    max_side: Option<u32>,
    scope: Option<String>,
    role: Option<String>,
    name_contains: Option<String>,
    include_snapshot: Option<bool>,
    goal: Option<String>,
    max_steps: Option<u32>,
    service: Option<String>,
    field_kind: Option<String>,
}

impl Tools {
    pub(super) async fn browser(&self, args: Value) -> anyhow::Result<Value> {
        let args: BrowserArgs = serde_json::from_value(args)
            .map_err(|err| anyhow::anyhow!("invalid arguments: {err}"))?;
        let action = args.action.trim().to_ascii_lowercase();
        anyhow::ensure!(
            action != "autofill",
            "the person approves a Vault fill in Crosspond's own screen: request `login`, then they choose the account"
        );
        anyhow::ensure!(
            ACTIONS.contains(&action.as_str()),
            "`{}` is not a browser action (one of: {})",
            args.action,
            ACTIONS.join(", ")
        );

        let chat = self.zeron.origin().chat_id.clone();
        let mut call = BrowserCall {
            action: action.clone(),
            tab: args.tab,
            url: args.url,
            title: args.title,
            service: args.service,
            field_kind: args.field_kind,
            connection_id: None,
            ref_id: args.reference,
            text: args.text,
            clear: args.clear,
            key: args.key,
            direction: args.direction,
            times: args.times,
            amount: args.amount,
            timeout_ms: args.timeout_ms,
            text_as: args.text_as,
            max_side: args.max_side,
            scope: args.scope,
            role: args.role,
            name_contains: args.name_contains,
            include_snapshot: args.include_snapshot,
            goal: args.goal,
            max_steps: args.max_steps,
        };
        if action == "goal" {
            anyhow::ensure!(
                call.goal_text().is_some(),
                "`goal` needs a `goal` stating what to accomplish"
            );
        }
        // (The owner is the engine's: a chat is what the run's token named,
        // and a call that names no chat reaches no tab at all.)
        anyhow::ensure!(
            chat.is_some(),
            "the browser's tabs belong to a chat: this server speaks for none, so it has no tab"
        );
        let params = serde_json::to_value(&call)
            .map_err(|err| anyhow::anyhow!("the call isn't one: {err}"))?;
        let reply = self
            .zeron
            .call_rpc(methods::BROWSER, params)
            .await
            .map_err(said)?;
        call.action.clear();
        Ok(reply_of(&action, reply))
    }
}

fn said(err: zeron_rpc::RpcError) -> anyhow::Error {
    match err {
        zeron_rpc::RpcError::UnknownMethod(_) => anyhow::anyhow!(
            "this engine has no browser tabs: it predates the `browser` tool, or the app that shows the pages isn't running"
        ),
        zeron_rpc::RpcError::Failed(message) => anyhow::anyhow!(message),
        other => anyhow::anyhow!("{other}"),
    }
}

/// The app's answer as a model reads it: the tabs, a snapshot as lines, the
/// act's one line, or a screenshot as text and an image.
fn reply_of(action: &str, reply: Value) -> Value {
    if action == "screenshot" {
        let png = reply.get("png").and_then(Value::as_str).unwrap_or_default();
        let tab = reply.get("tab").cloned().unwrap_or(Value::Null);
        return json!({
            TOOL_IMAGES: {
                "text": format!(
                    "A picture of {}{}. It is the page as it looks, not a reading of it: take a `snapshot` to act on it.",
                    whereof(&tab),
                    reply.get("said").and_then(Value::as_str).map(|said| format!(" ({said})")).unwrap_or_default()
                ),
                "images": [{ "type": "image", "mimeType": "image/png", "data": png }],
            },
            "tab": tab,
            "width": reply.get("width"),
            "height": reply.get("height"),
        });
    }
    let mut out = json!({ "action": action });
    for key in [
        "said",
        "changed",
        "tab",
        "tabs",
        "width",
        "height",
        "status",
        "escalated",
        "reason",
        "explanation",
        "trace",
        "goal",
        "maxSteps",
        "login",
    ] {
        if let Some(value) = reply.get(key) {
            out[key] = value.clone();
        }
    }
    if let Some(snapshot) = reply.get("snapshot") {
        out["snapshot"] = snapshot.clone();
        out["tree"] = Value::String(tree(snapshot));
        if let Some(text) = snapshot.get("text").and_then(Value::as_str).filter(|text| !text.is_empty()) {
            out["text"] = Value::String(text.to_owned());
        }
    }
    out
}

fn whereof(tab: &Value) -> String {
    match (
        tab.get("title").and_then(Value::as_str),
        tab.get("url").and_then(Value::as_str),
    ) {
        (Some(title), Some(url)) => format!("{title} ({url})"),
        (None, Some(url)) => url.to_owned(),
        _ => "the page".to_owned(),
    }
}

/// A snapshot's nodes as lines a model reads cheaply: depth by indent, then
/// `ref role "name" [states]`, and whether it was cut.
fn tree(snapshot: &Value) -> String {
    let mut out = String::new();
    for node in snapshot.get("nodes").and_then(Value::as_array).into_iter().flatten() {
        let depth = node.get("depth").and_then(Value::as_u64).unwrap_or(0) as usize;
        let reference = node.get("ref").and_then(Value::as_str).unwrap_or_default();
        let role = node.get("role").and_then(Value::as_str).unwrap_or_default();
        let name = node.get("name").and_then(Value::as_str).unwrap_or_default();
        let states = node
            .get("states")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        let sensitive = node.get("sensitive").and_then(Value::as_bool).unwrap_or(false);
        out.push_str(&"  ".repeat(depth.saturating_sub(1)));
        out.push_str(reference);
        out.push(' ');
        out.push_str(role);
        if !name.is_empty() {
            out.push_str(&format!(" \"{name}\""));
        }
        if !states.is_empty() {
            out.push_str(&format!(" [{}]", states.join(" ")));
        }
        if sensitive {
            out.push_str(" (the person's)");
        }
        out.push('\n');
    }
    if snapshot.get("truncated").and_then(Value::as_bool).unwrap_or(false) {
        match snapshot.get("hint").and_then(Value::as_str) {
            Some(hint) => out.push_str(&format!("({hint})\n")),
            None => out.push_str("(cut: the page holds more than this)\n"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_stays_small_enough_to_survive_a_harness_budget() {
        let declared = catalog();
        let tool = &declared[0];
        let bytes = tool.name.len()
            + tool.description.len()
            + serde_json::to_string(&tool.input_schema).unwrap().len();
        assert!(bytes < 4096, "the browser declaration is {bytes} bytes");
        let offered = tool.input_schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        // A fill from the Vault is the person's choice in Crosspond's own
        // screen: the tool can request `login` but never offers `autofill`.
        let tool_actions = ACTIONS
            .iter()
            .copied()
            .filter(|action| *action != "autofill")
            .collect::<Vec<_>>();
        assert_eq!(offered.len(), tool_actions.len());
        for action in tool_actions {
            assert!(offered.iter().any(|value| value.as_str() == Some(action)), "{action}");
        }
        assert!(!offered.iter().any(|value| value.as_str() == Some("autofill")));
        for field in ["scope", "role", "nameContains", "goal", "maxSteps"] {
            assert!(tool.input_schema["properties"].get(field).is_some(), "{field}");
        }
        assert!(offered.iter().any(|value| value.as_str() == Some("goal")));
        assert!(tool.description.contains("production host"), "{}", tool.description);
        assert!(tool.description.contains("refused by the production host"));
    }

    #[test]
    fn a_snapshot_reads_as_lines_with_refs_to_act_on() {
        let snapshot = json!({
            "tab": "tab-1",
            "url": "https://example.com/",
            "nodes": [
                { "ref": "e1", "role": "textbox", "name": "Search", "depth": 2 },
                { "ref": "e2", "role": "button", "name": "Go", "states": ["disabled"], "depth": 2 },
                { "ref": "e3", "role": "textbox", "name": "Password", "kind": "password", "sensitive": true, "depth": 3 },
            ],
            "truncated": true,
        });
        let answer = reply_of("snapshot", json!({ "snapshot": snapshot, "said": "took a snapshot" }));
        let tree = answer["tree"].as_str().unwrap();
        assert!(tree.contains("e1 textbox \"Search\""), "{tree}");
        assert!(tree.contains("e2 button \"Go\" [disabled]"), "{tree}");
        assert!(tree.contains("e3 textbox \"Password\" (the person's)"), "{tree}");
        assert!(tree.contains("(cut: the page holds more than this)"), "{tree}");
        assert_eq!(answer["said"], "took a snapshot");
    }

    #[test]
    fn snapshot_text_is_a_separate_channel_and_a_truncation_hint_is_read() {
        let snapshot = json!({
            "tab": "tab-1",
            "url": "https://example.com/",
            "nodes": [{ "ref": "e1", "role": "button", "name": "Add rule", "inView": true, "depth": 1 }],
            "text": "Policy overview details for Zero Trust.",
            "truncated": true,
            "scanned": 10000,
            "matched": 1200,
            "inView": 1,
            "outsideView": 0,
            "hint": "truncated: scanned 10000 elements, 1200 matched, showing 1 (1 in viewport, 0 outside). Narrow with scope (a ref or landmark such as `main`), role, or nameContains, or scroll elements into view.",
        });
        let answer = reply_of("snapshot", json!({ "snapshot": snapshot }));
        assert_eq!(answer["text"], "Policy overview details for Zero Trust.");
        let tree = answer["tree"].as_str().unwrap();
        assert!(tree.contains("10000 elements"), "{tree}");
        assert!(tree.contains("nameContains"), "{tree}");
        assert!(tree.contains("scroll"), "{tree}");
    }

    #[test]
    fn an_acts_changed_and_fresh_snapshot_come_back_to_the_model() {
        let snapshot = json!({
            "tab": "tab-1",
            "url": "https://example.com/",
            "generation": 2,
            "nodes": [{ "ref": "e2@2", "role": "button", "name": "Save", "depth": 1 }],
            "truncated": false,
        });
        let answer = reply_of(
            "click",
            json!({ "said": "clicked e2@2", "changed": true, "snapshot": snapshot }),
        );
        assert_eq!(answer["changed"], true);
        assert!(answer["tree"].as_str().unwrap().contains("e2@2 button \"Save\""));
    }

    #[test]
    fn a_goal_escalation_carries_its_trace_and_latest_snapshot_tree() {
        let snapshot = json!({
            "tab": "tab-1",
            "url": "https://example.test/login",
            "nodes": [{ "ref": "e2@2", "role": "textbox", "name": "Password", "sensitive": true, "depth": 1 }],
            "truncated": false,
        });
        let answer = reply_of(
            "goal",
            json!({
                "status": "escalated",
                "escalated": true,
                "reason": "sensitive",
                "explanation": "the page has a sensitive field",
                "said": "the page has a sensitive field",
                "trace": [{ "step": 1, "action": "click", "reference": "e4@2", "changed": true }],
                "snapshot": snapshot,
                "goal": "sign in",
                "maxSteps": 6,
            }),
        );
        assert_eq!(answer["action"], "goal");
        assert_eq!(answer["escalated"], true);
        assert_eq!(answer["reason"], "sensitive");
        assert_eq!(answer["goal"], "sign in");
        assert_eq!(answer["trace"][0]["action"], "click");
        assert!(answer["tree"].as_str().unwrap().contains("e2@2 textbox \"Password\" (the person's)"));
    }

    #[test]
    fn a_screenshot_is_a_picture_and_a_line() {
        let answer = reply_of(
            "screenshot",
            json!({
                "png": "aGk=",
                "width": 800,
                "height": 600,
                "tab": { "id": "tab-1", "title": "Example", "url": "https://example.com/" },
            }),
        );
        let block = &answer[TOOL_IMAGES];
        assert!(block["text"].as_str().unwrap().contains("Example (https://example.com/)"));
        assert_eq!(block["images"][0]["mimeType"], "image/png");
        assert_eq!(block["images"][0]["data"], "aGk=");
    }
}
