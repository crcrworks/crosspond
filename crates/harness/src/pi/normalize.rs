use serde_json::Value;
use std::collections::HashMap;
use zeron_proto::{AgentEvent, DoneStatus, ToolCall, ToolDiff};

#[derive(Default)]
pub(super) struct Normalizer {
    text: HashMap<usize, String>,
    thinking: HashMap<usize, String>,
    tools: HashMap<String, (String, Value)>,
    pub error: Option<String>,
    pub aborted: bool,
    pub window: Option<u64>,
    model: Option<String>,
}
impl Normalizer {
    pub fn reset(&mut self) {
        self.error = None;
        self.aborted = false;
        self.text.clear();
        self.thinking.clear();
    }
    pub fn status(&self) -> DoneStatus {
        if self.aborted {
            DoneStatus::Interrupted
        } else if self.error.is_some() {
            DoneStatus::Errored
        } else {
            DoneStatus::Completed
        }
    }
    pub fn map(&mut self, frame: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        match string(frame, "type") {
            "message_start" if frame["message"]["role"] == "assistant" => {
                self.text.clear();
                self.thinking.clear();
                if let Some(model) = frame["message"]["model"]
                    .as_str()
                    .filter(|model| !model.is_empty())
                {
                    self.model = Some(model.to_owned());
                }
            }
            "message_update" => {
                let update = &frame["assistantMessageEvent"];
                let index = update["contentIndex"].as_u64().unwrap_or(0) as usize;
                let delta = string(update, "delta");
                match string(update, "type") {
                    "text_delta" => {
                        self.text.entry(index).or_default().push_str(delta);
                        events.push(AgentEvent::TextDelta { text: delta.into() });
                    }
                    "thinking_delta" => {
                        self.thinking.entry(index).or_default().push_str(delta);
                        events.push(AgentEvent::ReasoningDelta { text: delta.into() });
                    }
                    _ => {}
                }
            }
            "message_end" if frame["message"]["role"] == "assistant" => {
                let message = &frame["message"];
                self.error = (message["stopReason"] == "error").then(|| {
                    message["errorMessage"]
                        .as_str()
                        .unwrap_or("Pi provider failed")
                        .to_owned()
                });
                self.aborted = message["stopReason"] == "aborted";
                if let Some(content) = message["content"].as_array() {
                    for (index, part) in content.iter().enumerate() {
                        let (cache, value, reasoning) = match string(part, "type") {
                            "text" => (&mut self.text, string(part, "text"), false),
                            "thinking" => (&mut self.thinking, string(part, "thinking"), true),
                            _ => continue,
                        };
                        let previous = cache.entry(index).or_default();
                        if let Some(suffix) = value
                            .strip_prefix(previous.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            events.push(if reasoning {
                                AgentEvent::ReasoningDelta {
                                    text: suffix.into(),
                                }
                            } else {
                                AgentEvent::TextDelta {
                                    text: suffix.into(),
                                }
                            });
                        }
                        *previous = value.into();
                    }
                }
                let usage = &message["usage"];
                if usage.is_object() {
                    let n = |key| usage[key].as_u64().unwrap_or(0);
                    let uncached = n("input");
                    let cache_read = n("cacheRead");
                    let cache_write = n("cacheWrite");
                    let output = n("output");
                    let model = message["model"]
                        .as_str()
                        .filter(|model| !model.is_empty())
                        .map(str::to_owned)
                        .or_else(|| self.model.clone());
                    if let Some(model) = message["model"]
                        .as_str()
                        .filter(|model| !model.is_empty())
                    {
                        self.model = Some(model.to_owned());
                    }
                    let opt = |key| usage.get(key).and_then(Value::as_u64);
                    events.push(AgentEvent::Usage {
                        input_tokens: uncached,
                        output_tokens: output,
                        model,
                        cached_input_tokens: opt("cacheRead"),
                        cache_creation_tokens: opt("cacheWrite"),
                        reported_cost_usd: opt_cost(usage),
                        cumulative: false,
                        counter_id: None,
                    });
                    events.push(AgentEvent::ContextUsage {
                        tokens: Some(uncached + cache_read + cache_write + output),
                        window: self.window,
                    });
                }
            }
            "tool_execution_start" => {
                let id = string(frame, "toolCallId").to_owned();
                let name = string(frame, "toolName");
                if !self.tools.contains_key(&id) {
                    let args = frame["args"].clone();
                    events.push(AgentEvent::ToolCall {
                        id: id.clone(),
                        call: tool(name, &args),
                    });
                    self.tools.insert(id, (name.into(), args));
                }
            }
            "tool_execution_end" => {
                let id = string(frame, "toolCallId").to_owned();
                let info = self.tools.remove(&id);
                let result = &frame["result"];
                let output = result["content"].as_array().map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                let diff = info.as_ref().and_then(|(name, args)| {
                    if frame["isError"] == true {
                        return None;
                    }
                    match name.as_str() {
                        "edit" => Some(ToolDiff {
                            path: string(args, "path").into(),
                            old_text: Some(cap(string(args, "oldText"), 65536)),
                            new_text: cap(string(args, "newText"), 65536),
                        }),
                        "write" => Some(ToolDiff {
                            path: string(args, "path").into(),
                            old_text: None,
                            new_text: cap(string(args, "content"), 65536),
                        }),
                        _ => None,
                    }
                });
                events.push(AgentEvent::ToolResult {
                    id,
                    is_error: frame["isError"].as_bool().unwrap_or(false),
                    output: output.map(|s| cap(&s, 16384)),
                    diff,
                    preview_paths: Vec::new(),
                    image_payloads: Vec::new(),
                    exit_code: None,
                });
            }
            "compaction_end" => {
                if let Some(tokens) = frame["result"]["estimatedTokensAfter"].as_u64() {
                    events.push(AgentEvent::ContextUsage {
                        tokens: Some(tokens),
                        window: self.window,
                    });
                }
            }
            // A throwing extension handler is the extension's failure, not
            // the turn's: the model run goes on, so it is shown, not fatal.
            "extension_error" => {
                events.push(AgentEvent::Error {
                    message: format!("Pi extension: {}", string(frame, "error")),
                });
            }
            _ => {}
        }
        events
    }
}
fn opt_cost(usage: &Value) -> Option<f64> {
    // Pi documents usage.cost.total / totalFromProvider (plus its own
    // per-bucket breakdown); some bridges expose flat cost keys. Accept both,
    // preferring the provider-reported total when present.
    let nested = usage.get("cost");
    // `totalFromProvider` is a boolean flag in Pi's documented Usage (whether
    // `cost.total` came from the provider or Pi's local pricing); the numeric
    // amount is `cost.total`.
    let candidates = [
        nested.and_then(|cost| cost.get("total")),
        usage.get("costUsd"),
        usage.get("cost_usd"),
        usage.get("reportedCostUsd"),
        usage.get("totalCostUsd"),
        nested.filter(|cost| cost.is_number()),
    ];
    candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .find(|cost| cost.is_finite() && *cost > 0.0)
}

pub(super) fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    let mut at = limit;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}\n… [truncated]", &text[..at])
}
fn tool(name: &str, args: &Value) -> ToolCall {
    match name {
        "bash" => ToolCall::Exec {
            command: string(args, "command").into(),
        },
        "read" => ToolCall::ReadFile {
            path: string(args, "path").into(),
        },
        "write" => ToolCall::WriteFile {
            path: string(args, "path").into(),
            content: args["content"].as_str().map(str::to_owned),
        },
        "edit" => ToolCall::EditFile {
            path: string(args, "path").into(),
            old_string: args["oldText"].as_str().map(str::to_owned),
            new_string: args["newText"].as_str().map(str::to_owned),
        },
        "grep" => ToolCall::Search {
            pattern: string(args, "pattern").into(),
            path: args["path"].as_str().map(str::to_owned),
        },
        "find" => ToolCall::Glob {
            pattern: string(args, "pattern").into(),
        },
        name if name.starts_with("crosspond_") => ToolCall::Mcp {
            server: "crosspond".into(),
            tool: name["crosspond_".len()..].into(),
            input: Some(args.clone()),
        },
        name if name.starts_with("zeron_") => ToolCall::Mcp {
            server: "zeron".into(),
            tool: name["zeron_".len()..].into(),
            input: Some(args.clone()),
        },
        _ => ToolCall::Unknown {
            name: name.into(),
            input: Some(args.clone()),
        },
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn final_message_reconciles_without_duplicate_text_and_retry_clears_error() {
        let mut n = Normalizer::default();
        n.map(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"hel"}}));
        let events = n.map(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"temporary","content":[{"type":"text","text":"hello"}]}}));
        assert!(matches!(&events[0], AgentEvent::TextDelta {text} if text == "lo"));
        assert_eq!(n.status(), DoneStatus::Errored);
        n.map(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[]}}));
        assert_eq!(n.status(), DoneStatus::Completed);
    }
    #[test]
    fn extension_errors_show_without_failing_the_turn() {
        let mut n = Normalizer::default();
        let events = n.map(&json!({"type":"extension_error","extensionPath":"/x.ts","event":"tool_call","error":"boom"}));
        assert!(
            matches!(&events[0], AgentEvent::Error {message} if message == "Pi extension: boom")
        );
        assert_eq!(n.status(), DoneStatus::Completed);
    }
    #[test]
    fn usage_keeps_cache_split_model_and_reported_cost() {
        let mut n = Normalizer::default();
        let events = n.map(&json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "model": "claude-sonnet-4-5[1m]",
                "stopReason": "stop",
                "content": [],
                "usage": {
                    "input": 120,
                    "output": 30,
                    "cacheRead": 4000,
                    "cacheWrite": 500,
                    "cost": {
                        "input": 0.00036,
                        "output": 0.00045,
                        "cacheRead": 0.0012,
                        "cacheWrite": 0.001875,
                        "total": 0.0125,
                        "totalFromProvider": true
                    }
                }
            }
        }));
        assert!(events.contains(&AgentEvent::Usage {
            input_tokens: 120,
            output_tokens: 30,
            model: Some("claude-sonnet-4-5[1m]".into()),
            cached_input_tokens: Some(4000),
            cache_creation_tokens: Some(500),
            reported_cost_usd: Some(0.0125),
            cumulative: false,
            counter_id: None,
        }));
        // Context occupancy still includes the cached prompt and reply.
        assert!(events.contains(&AgentEvent::ContextUsage {
            tokens: Some(120 + 4000 + 500 + 30),
            window: None,
        }));
    }
    #[test]
    fn tools_preserve_identity_and_edit_diff() {
        let mut n = Normalizer::default();
        let start = json!({"type":"tool_execution_start","toolCallId":"t","toolName":"edit","args":{"path":"a","oldText":"old","newText":"new"}});
        assert_eq!(n.map(&start).len(), 1);
        assert!(n.map(&start).is_empty());
        let events=n.map(&json!({"type":"tool_execution_end","toolCallId":"t","isError":false,"result":{"content":[{"type":"text","text":"ok"}]}}));
        assert!(
            matches!(&events[0],AgentEvent::ToolResult{id,diff:Some(diff),..} if id=="t" && diff.new_text=="new")
        );
    }
}
