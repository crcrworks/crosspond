//! Asking the person for a secret in a Vault card.
//!
//! The bot describes what it needs (a service, an optional label and why);
//! Crosspond shows the masked card in the calling chat's composer. The person
//! types the value there, the host writes it straight into this device's
//! Local Vault, and the tool receives only the created `vault_secret_ref` (or
//! that the person cancelled). The value never reaches the model.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::{RpcError, methods};

use super::{ToolDef, Tools};

pub(super) const REQUEST_VAULT_SECRET: &str = "request_vault_secret";
pub(super) const NAMES: [&str; 1] = [REQUEST_VAULT_SECRET];

/// How long `request_vault_secret` may wait for the person, at most.
const MAX_WAIT: Duration = Duration::from_secs(600);
/// How often a waiting card is looked at again.
const POLL: Duration = Duration::from_secs(2);

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![ToolDef {
        name: REQUEST_VAULT_SECRET,
        description: concat!(
            "Ask the person to enter a secret (an API key, token, password, …) for a service in a masked Vault card in this chat's composer. ",
            "The value is typed only into Crosspond's card and saved straight into this device's Local Vault: you never see it, it never enters the chat transcript or your context, and it is never logged. ",
            "Returns only the created `vault_secret_ref` (pass that id where an existing Vault secret is wanted) or that the person cancelled. ",
            "Only the person can fill or cancel the card; the card is bound to this chat and cannot be answered by a bot. ",
            "With wait_secs, waits up to that long for their answer; otherwise returns at once with the request's id, and calling with the same service/label asks about the same pending card."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "service": { "type": "string", "description": "What the secret is for, e.g. openrouter, github, mail (letters, digits, '-', '_', '.')." },
                "label": { "type": "string", "description": "A short name for the person to recognise it (e.g. Work key)." },
                "kind": { "type": "string", "description": "What kind of secret it is: api_key (default), password, oauth_bundle, totp, app_password or headers." },
                "reason": { "type": "string", "description": "Why you need it, in a sentence, shown in the card." },
                "wait_secs": { "type": "integer", "minimum": 0, "maximum": 600, "description": "Wait up to this long for the person's answer (default 0: return at once)." }
            },
            "required": ["service"]
        }),
    }]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestArgs {
    service: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    wait_secs: u64,
}

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) => message,
        RpcError::UnknownMethod(name) => {
            format!("This Crosspond can't open Vault secret cards yet ({name}); update Crosspond to use it.")
        }
        other => other.to_string(),
    }
}

impl Tools {
    pub(super) async fn vault_secret(&self, tool: &str, args: Value) -> Result<Value, String> {
        match tool {
            REQUEST_VAULT_SECRET => self.request_vault_secret(args).await,
            other => Err(format!("unknown Vault secret tool: {other}")),
        }
    }

    async fn request_vault_secret(&self, args: Value) -> Result<Value, String> {
        let args: RequestArgs =
            serde_json::from_value(args).map_err(|e| format!("request_vault_secret: {e}"))?;
        let chat = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| {
                "request_vault_secret: this connection names no chat to show the card in".to_string()
            })?;
        let mut params = json!({
            "chatId": chat,
            "service": args.service,
        });
        if let Some(label) = args.label {
            params["label"] = json!(label);
        }
        if let Some(kind) = args.kind {
            params["kind"] = json!(kind);
        }
        if let Some(reason) = args.reason {
            params["reason"] = json!(reason);
        }
        let asked = self
            .zeron
            .call_rpc(methods::REQUEST_VAULT_SECRET, params)
            .await
            .map_err(plain)?;
        let id = asked["request"]["id"]
            .as_str()
            .ok_or_else(|| "request_vault_secret: the engine returned no request id".to_string())?
            .to_owned();
        let mut polled = json!({
            "request": asked["request"],
            "status": asked["request"]["status"],
            "vaultSecretRef": Value::Null,
        });
        let wait = Duration::from_secs(args.wait_secs).min(MAX_WAIT);
        let until = Instant::now() + wait;
        while !wait.is_zero() && Instant::now() < until {
            if polled["status"].as_str().unwrap_or_default() != "pending" {
                break;
            }
            tokio::time::sleep(POLL).await;
            polled = self
                .zeron
                .call_rpc(methods::GET_VAULT_SECRET_REQUEST, json!({ "requestId": id }))
                .await
                .map_err(plain)?;
        }
        let status = polled["status"].as_str().unwrap_or_default().to_owned();
        let vault_secret_ref = polled["vaultSecretRef"].as_str().map(str::to_owned);
        let said = match status.as_str() {
            "pending" => "Waiting for the person to enter it in the Vault card in this chat.".to_owned(),
            "answered" => match &vault_secret_ref {
                Some(_) => "Saved in this device's Local Vault. Use vault_secret_ref by its id; never ask for the value.".to_owned(),
                None => "The card closed without a Vault reference.".to_owned(),
            },
            "cancelled" => "The person cancelled the Vault card; nothing was saved.".to_owned(),
            "expired" => "The Vault card expired; nothing was saved.".to_owned(),
            other => format!("The Vault card closed as {other}; no secret value is available."),
        };
        let mut out = json!({
            "request": polled["request"],
            "status": status,
            "vaultSecretRef": vault_secret_ref,
            "said": said,
        });
        if let Some(secret_ref) = out["vaultSecretRef"].as_str().map(str::to_owned) {
            out["vault_secret_ref"] = json!(secret_ref);
        }
        Ok(out)
    }
}
