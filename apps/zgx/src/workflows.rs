//! Workflow templates and seeded-workflow updates for Settings → Workflow
//! (issues #642, #849): the procedure side of a bot's configuration, listed
//! without subbots or models, plus the locally-modified seeded pairs and the
//! explicit Update / Keep mine actions.
//!
//!   workflows.list { chat? }  `{ templates, rejected }` — the bundled
//!                              `development` plus the templates of the bot
//!                              whose chat is named (or the bundled ones alone)
//!   workflows.updates {}      `{ updates }` — locally modified seeded pairs
//!                              across this device's bot homes, with diffs
//!   workflows.update { bot, template? }  overwrite with the bundled pair
//!   workflows.keep { bot, template? }    keep mine for these hashes

use serde_json::json;
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

fn value(found: &serde_json::Value) -> Value {
    Value::from_json(&found.to_string()).unwrap_or(Value::Nil)
}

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
        Ok(value(&found))
    });
    host.async_action("workflows.updates", |_| async move {
        let found = engine::get().call("ListWorkflowUpdates", json!({})).await?;
        Ok(value(&found))
    });
    host.async_action("workflows.update", |arg| async move {
        let bot = arg.field("bot").map(text).unwrap_or_default();
        if bot.trim().is_empty() {
            return Err("no bot".into());
        }
        let mut params = json!({ "botId": bot });
        if let Some(template) = arg
            .field("template")
            .map(text)
            .filter(|template| !template.trim().is_empty())
        {
            params["templateId"] = json!(template);
        }
        let found = engine::get().call("UpdateWorkflowSeed", params).await?;
        Ok(value(&found))
    });
    host.async_action("workflows.keep", |arg| async move {
        let bot = arg.field("bot").map(text).unwrap_or_default();
        if bot.trim().is_empty() {
            return Err("no bot".into());
        }
        let mut params = json!({ "botId": bot });
        if let Some(template) = arg
            .field("template")
            .map(text)
            .filter(|template| !template.trim().is_empty())
        {
            params["templateId"] = json!(template);
        }
        let found = engine::get().call("KeepWorkflowSeed", params).await?;
        Ok(value(&found))
    });
}
