//! Asking the person to run one command with administrator privileges.
//!
//! The bot names the command, why, and where; Crosspond shows a masked card
//! in the calling chat. The person types their password into that card, the
//! host hands it in memory to its one-shot sudo executor, and the tool
//! receives only the command's exit status and output. The password is never
//! stored, logged, returned, or visible to the model.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::{RpcError, methods};

use super::{ToolDef, Tools};

pub(super) const RUN_PRIVILEGED_COMMAND: &str = "run_privileged_command";
pub(super) const NAMES: [&str; 1] = [RUN_PRIVILEGED_COMMAND];

const MAX_WAIT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_secs(2);

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![ToolDef {
        name: RUN_PRIVILEGED_COMMAND,
        description: concat!(
            "Ask the person to authorise one command with administrator privileges (sudo) on this macOS/Linux device. ",
            "Crosspond shows a masked card in this chat with the command and why; only the person types their password there. ",
            "The host runs the command once with sudo, clears sudo's timestamp before and after, and returns only the exit status and output. ",
            "The password is never stored in the Vault, never enters the chat, your context, or any log, and cannot be answered by a bot. ",
            "With wait_secs, waits up to that long for the run to finish; otherwise returns at once with the request's id."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The command to run with administrator privileges." },
                "cwd": { "type": "string", "description": "Folder to run it in (default: this chat's folder)." },
                "reason": { "type": "string", "description": "Why it needs administrator privileges, shown in the card." },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 600, "description": "How long it may run (default 120)." },
                "wait_secs": { "type": "integer", "minimum": 0, "maximum": 600, "description": "Wait up to this long for the result (default 0: return at once)." }
            },
            "required": ["command"]
        }),
    }]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    wait_secs: u64,
}

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) => message,
        RpcError::UnknownMethod(name) => {
            format!("This Crosspond can't run privileged commands yet ({name}); update Crosspond to use it.")
        }
        other => other.to_string(),
    }
}

impl Tools {
    pub(super) async fn privileged_command(
        &self,
        tool: &str,
        args: Value,
    ) -> Result<Value, String> {
        match tool {
            RUN_PRIVILEGED_COMMAND => self.run_privileged_command(args).await,
            other => Err(format!("unknown privileged command tool: {other}")),
        }
    }

    async fn run_privileged_command(&self, args: Value) -> Result<Value, String> {
        let args: RunArgs =
            serde_json::from_value(args).map_err(|e| format!("run_privileged_command: {e}"))?;
        let chat = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| {
                "run_privileged_command: this connection names no chat to show the card in"
                    .to_string()
            })?;
        let mut params = json!({ "chatId": chat, "command": args.command });
        if let Some(cwd) = args.cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(reason) = args.reason {
            params["reason"] = json!(reason);
        }
        if let Some(secs) = args.timeout_secs {
            params["timeoutMs"] = json!(secs.saturating_mul(1000));
        }
        let asked = self
            .zeron
            .call_rpc(methods::REQUEST_PRIVILEGED_COMMAND, params)
            .await
            .map_err(plain)?;
        let id = asked["request"]["id"]
            .as_str()
            .ok_or_else(|| {
                "run_privileged_command: the engine returned no request id".to_string()
            })?
            .to_owned();
        let mut polled = json!({
            "request": asked["request"],
            "status": asked["request"]["status"],
        });
        let wait = Duration::from_secs(args.wait_secs).min(MAX_WAIT);
        let until = Instant::now() + wait;
        while !wait.is_zero() {
            let status = polled["status"].as_str().unwrap_or_default();
            let result = &polled["request"]["result"];
            let done = result.is_object()
                || matches!(status, "cancelled" | "denied" | "expired");
            if done || Instant::now() >= until {
                break;
            }
            tokio::time::sleep(POLL).await;
            polled = self
                .zeron
                .call_rpc(
                    methods::GET_PRIVILEGED_COMMAND_REQUEST,
                    json!({ "requestId": id }),
                )
                .await
                .map_err(plain)?;
        }
        let status = polled["status"].as_str().unwrap_or_default().to_owned();
        let result = polled["request"]["result"].clone();
        if let Some(error) = result.get("error").and_then(|e| e.as_str()) {
            return Err(format!("the privileged command did not run: {error}"));
        }
        let said = match (&result, status.as_str()) {
            (v, _) if v.is_object() => {
                "The command ran once with administrator privileges; only its exit status and output are returned. The password was not stored or shared.".to_owned()
            }
            (_, "pending") => {
                "Waiting for the person to authorise the command in the card in this chat.".to_owned()
            }
            (_, "answered" | "running") => {
                "The person authorised the command; it is running and its result is not ready yet. Poll with another call or wait.".to_owned()
            }
            (_, "cancelled" | "denied") => {
                "The person declined the privileged command; nothing ran.".to_owned()
            }
            (_, "expired") => {
                "The privileged command card expired; nothing ran.".to_owned()
            }
            (_, other) => format!("The privileged command card closed as {other}."),
        };
        Ok(json!({
            "requestId": id,
            "status": status,
            "result": result,
            "said": said,
        }))
    }
}
