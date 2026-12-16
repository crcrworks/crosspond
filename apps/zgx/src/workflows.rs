//! Workflow templates for Settings → Workflow (issue #642): the procedure side
//! of a bot's configuration, listed without subbots or models.
//!
//!   workflows.list { chat? }  `{ templates, rejected }` — the bundled
//!                              `development` plus the templates of the bot
//!                              whose chat is named (or the bundled ones alone)

use serde_json::json;
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

pub fn install(host: &ScriptHost) {
    host.async_action("workflows.list", |arg| async move {
        let mut params = json!({});
        if let Some(chat) = arg
            .field("chat")
            .map(text)
            .filter(|chat| !chat.trim().is_empty())
        {
            params["chatId"] = json!(chat);
        }
        let found = engine::get().call("ListWorkflowTemplates", params).await?;
        Ok(Value::from_json(&found.to_string()).unwrap_or(Value::Nil))
    });
}
