//! The app-wide models, for Settings → Models (issues #85, #1001 and #1081):
//! the binding a new bot copies at birth, and the Decision Model and Title
//! Model every bot on this device shares.
//!
//!   models.bot_default                 `{backend?}`, the device's shared bot default
//!   models.set_bot_default { harness?, model?, reasoning? }
//!                                      the default now (none clears it)
//!   models.decision_model / models.title_model / models.browser_decision_model
//!                                      `{model?}`, the device-wide common
//!                                      Decision Model / Title Model and the
//!                                      opt-in Browser Decision Model fast loop
//!                                      (Settings → Models)
//!   models.set_decision_model / models.set_title_model /
//!   models.set_browser_decision_model { harness?, model?, reasoning? }
//!                                      that common value now (none clears it)
//!
//! The Model catalog the app used to read and write (`models.list`, `models.set`
//! and `models.remove`) is gone (issue #475): a subbot, a workflow role and a bot
//! each name their own harness, model and effort directly, so a named set of
//! catalog entries was a second name for what those rows already hold.
//!
//! The engine is the one that checks a binding: a harness it does not run, or a
//! model or effort that harness does not declare, is refused by name
//! (`SetBotModelDefault`), and its words are what the page shows.

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

pub fn install(host: &ScriptHost) {
    // The device's shared **bot default** (issue #85): the binding an unpinned
    // bot's own conversation runs, above the harness's own default. Read and
    // written here as two doors of one setting — the Default card's bot picker
    // — and nil (`GetBotModelDefault`'s absent backend) when none is set.
    host.async_action("models.bot_default", |arg| async move {
        let mut params = json!({});
        target_device(&arg, &mut params);
        let found = engine::get().call("GetBotModelDefault", params).await?;
        Ok(value(found.get("backend").unwrap_or(&Json::Null)))
    });
    // Setting needs a harness to go with the model (a model is its agent's);
    // sending none clears it, and the harness's own default decides again.
    host.async_action("models.set_bot_default", |arg| async move {
        let harness = arg.field("harness").map(text).unwrap_or_default();
        let mut params = json!({});
        target_device(&arg, &mut params);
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
    // The device-wide common Decision Model and Title Model (Settings → Models):
    // one checked binding each for every bot on this device. They share the
    // shape of the bot default's doors: nil when unset, and a pick with an
    // empty harness clears it.
    for (action, method, field) in [
        ("models.decision_model", "GetDecisionModel", "model"),
        ("models.title_model", "GetTitleModel", "model"),
        ("models.browser_decision_model", "GetBrowserDecisionModel", "model"),
    ] {
        host.async_action(action, move |arg| async move {
            let mut params = json!({});
            target_device(&arg, &mut params);
            let found = engine::get().call(method, params).await?;
            Ok(value(found.get(field).unwrap_or(&Json::Null)))
        });
    }
    for (action, method) in [
        ("models.set_decision_model", "SetDecisionModel"),
        ("models.set_title_model", "SetTitleModel"),
        ("models.set_browser_decision_model", "SetBrowserDecisionModel"),
    ] {
        host.async_action(action, move |arg| async move {
            let harness = arg.field("harness").map(text).unwrap_or_default();
            let mut params = json!({});
            target_device(&arg, &mut params);
            if !harness.trim().is_empty() {
                let mut binding: serde_json::Map<String, Json> = serde_json::Map::new();
                binding.insert("harness".into(), Json::from(harness));
                for key in ["model", "reasoning"] {
                    if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
                        binding.insert(key.into(), Json::from(v));
                    }
                }
                params["model"] = Json::Object(binding);
            } else {
                params["clearModel"] = Json::from(true);
            }
            let saved = engine::get().call(method, params).await?;
            Ok(value(saved.get("model").unwrap_or(&Json::Null)))
        });
    }
}

fn target_device(arg: &Value, params: &mut Json) {
    if let Some(device) = arg
        .field("targetDeviceId")
        .map(text)
        .filter(|device| !device.trim().is_empty())
    {
        params["targetDeviceId"] = Json::from(device);
    }
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}
