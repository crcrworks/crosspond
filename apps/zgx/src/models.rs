//! The model registry, for Settings → Bots (ADR 0021, issue #33): the device's
//! model catalog — the entries a subbot's model configuration picks from (ADR
//! 0046). An entry no longer routes a thread: a thread runs the subbot it was
//! started as (issue #243).
//!
//!   models.list                        `{ entries }` (shared and per-bot)
//!   models.set { id?, label, botId, harness, model?, reasoning? }
//!                                      the stored entry
//!   models.remove { entry, botId? }    the entry that went
//!   models.bot_default                 `{backend?}`, the device's shared bot default
//!   models.set_bot_default { harness?, model?, reasoning? }
//!                                      the default now (none clears it)
//!
//! (The Luau store spells the scope `bot` and translates it to the engine's
//! `botId` here.) The engine is the one that checks an entry: a harness it
//! does not run, or a model or effort that harness does not declare, is
//! refused by name (`SetModelRegistryEntry`), and its words are what the page
//! shows. A bot's own entry wins over a shared one with the same label, so the
//! scope names whose arrangement is written (none: a shared preset every bot
//! may use).
//!
//! This is the app's door to the same calls a bot makes with `register_model`
//! (`crates/mcp/src/tools.rs`): everything Settings → Bots does is on the IPC
//! too, never UI-only.

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

pub fn install(host: &ScriptHost) {
    host.async_action("models.list", |_| async move {
        let found = engine::get().call("ListModelRegistry", json!({})).await?;
        Ok(value(&found))
    });
    // The entry is written flat (the script's table), and nested here as the
    // engine's params have it.
    host.async_action("models.set", |arg| async move {
        let mut entry: serde_json::Map<String, Json> = serde_json::Map::new();
        for key in ["id", "label", "botId", "harness", "model", "reasoning"] {
            if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
                entry.insert(key.into(), Json::from(v));
            }
        }
        if !entry.contains_key("label") || !entry.contains_key("harness") {
            return Err("a model entry needs a label and an agent".into());
        }
        let saved = engine::get()
            .call("SetModelRegistryEntry", json!({ "entry": Json::Object(entry) }))
            .await?;
        Ok(value(&saved))
    });
    // `entry` is an id (or a unique id prefix) or a label in `bot`'s scope:
    // the engine reads an agent's own scope from its conversation, and the
    // app's from this parameter.
    host.async_action("models.remove", |arg| async move {
        let entry = arg.field("entry").map(text).unwrap_or_default();
        if entry.trim().is_empty() {
            return Err("no model entry".into());
        }
        let mut params = json!({ "entry": entry });
        if let Some(bot) = arg.field("bot").map(text).filter(|b| !b.trim().is_empty()) {
            params["botId"] = Json::from(bot);
        }
        let removed = engine::get().call("DeleteModelRegistryEntry", params).await?;
        Ok(value(&removed))
    });
    // The device's shared **bot default** (issue #85): the binding an unpinned
    // bot's own conversation runs, above the harness's own default. Read and
    // written here as two doors of one setting — the Default card's bot picker
    // — and nil (`GetBotModelDefault`'s absent backend) when none is set.
    host.async_action("models.bot_default", |_| async move {
        let found = engine::get().call("GetBotModelDefault", json!({})).await?;
        Ok(value(found.get("backend").unwrap_or(&Json::Null)))
    });
    // Setting needs a harness to go with the model (a model is its agent's);
    // sending none clears it, and the harness's own default decides again.
    host.async_action("models.set_bot_default", |arg| async move {
        let harness = arg.field("harness").map(text).unwrap_or_default();
        let mut params = json!({});
        if !harness.trim().is_empty() {
            let mut backend: serde_json::Map<String, Json> = serde_json::Map::new();
            backend.insert("harness".into(), Json::from(harness));
            for key in ["model", "reasoning"] {
                if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
                    backend.insert(key.into(), Json::from(v));
                }
            }
            params["backend"] = Json::Object(backend);
        }
        let saved = engine::get().call("SetBotModelDefault", params).await?;
        Ok(value(saved.get("backend").unwrap_or(&Json::Null)))
    });
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}
