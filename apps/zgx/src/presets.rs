//! Preset recipes (issue #640, phase 2 of #634) for Settings → Preset:
//! listing saved recipes, duplicating one to edit, and previewing/applying a
//! recipe to a bot (issue #642).
//!
//!   presets.list {}                       `{ presets }`
//!   presets.create { name, description?, presetId?, backend?, threads?,
//!                    roles?, toolProfile? } the preset row
//!   presets.update { preset, name?, description?, clearDescription?,
//!                    backend?, clearBackend?, threads?, clearThreads?,
//!                    roles?, toolProfile?, clearToolProfile? } the preset row
//!   presets.duplicate { preset, name? }   the new editable preset row
//!   presets.delete { preset }             `{ deleted }`
//!   presets.preview_apply { preset, bot } `{ presetId, botId, changes, hasChanges }`
//!   presets.apply { preset, bot }         `{ bot, presetId, changes, hasChanges }`
//!
//! The engine owns every rule: which items a preset declares, the previewed
//! difference, the refusal to delete the Default preset (it is what every new
//! bot starts from), model validation and the "only declared items change"
//! apply rule. This host only translates the page's spelling of ids and fields
//! to the RPC's.

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

pub fn install(host: &ScriptHost) {
    host.async_action("presets.list", |arg| async move {
        let mut params = json!({});
        target_device(&arg, &mut params);
        let found = engine::get().call("ListPresets", params).await?;
        Ok(value(&found))
    });
    host.async_action("presets.create", |arg| async move {
        let mut params = json!({ "name": arg.field("name").map(text).unwrap_or_default() });
        target_device(&arg, &mut params);
        if let Some(id) = arg.field("presetId").map(text).filter(|id| !id.trim().is_empty()) {
            params["presetId"] = Json::from(id);
        }
        if let Some(description) = arg
            .field("description")
            .map(text)
            .filter(|description| !description.trim().is_empty())
        {
            params["description"] = Json::from(description);
        }
        for key in ["backend", "threads", "toolProfile", "roles"] {
            if let Some(v) = json_field(&arg, key) {
                params[key] = v;
            }
        }
        let saved = engine::get().call("CreatePreset", params).await?;
        Ok(value(&saved))
    });
    host.async_action("presets.update", |arg| async move {
        let preset = arg.field("preset").map(text).unwrap_or_default();
        if preset.trim().is_empty() {
            return Err("no preset".into());
        }
        let mut params = json!({ "presetId": preset });
        target_device(&arg, &mut params);
        if let Some(name) = arg
            .field("name")
            .map(text)
            .filter(|name| !name.trim().is_empty())
        {
            params["name"] = Json::from(name);
        }
        if let Some(description) = arg.field("description").map(text) {
            if description.trim().is_empty() {
                params["clearDescription"] = Json::from(true);
            } else {
                params["description"] = Json::from(description);
            }
        }
        for key in ["clearDescription", "clearBackend", "clearThreads", "clearToolProfile"] {
            if arg.field(key).map(text).as_deref() == Some("true") {
                params[key] = Json::from(true);
            }
        }
        for key in ["backend", "threads", "toolProfile", "roles"] {
            if let Some(v) = json_field(&arg, key) {
                params[key] = v;
            }
        }
        let saved = engine::get().call("UpdatePreset", params).await?;
        Ok(value(&saved))
    });
    host.async_action("presets.duplicate", |arg| async move {
        let preset = arg.field("preset").map(text).unwrap_or_default();
        if preset.trim().is_empty() {
            return Err("no preset".into());
        }
        let mut params = json!({ "presetId": preset });
        target_device(&arg, &mut params);
        if let Some(name) = arg
            .field("name")
            .map(text)
            .filter(|name| !name.trim().is_empty())
        {
            params["name"] = Json::from(name);
        }
        let made = engine::get().call("DuplicatePreset", params).await?;
        Ok(value(&made))
    });
    host.async_action("presets.delete", |arg| async move {
        let preset = arg.field("preset").map(text).unwrap_or_default();
        if preset.trim().is_empty() {
            return Err("no preset".into());
        }
        let mut params = json!({ "presetId": preset });
        target_device(&arg, &mut params);
        let deleted = engine::get().call("DeletePreset", params).await?;
        Ok(value(&deleted))
    });
    host.async_action("presets.preview_apply", |arg| async move {
        let preset = arg.field("preset").map(text).unwrap_or_default();
        let bot = arg.field("bot").map(text).unwrap_or_default();
        if preset.trim().is_empty() || bot.trim().is_empty() {
            return Err("a preview needs a preset and a bot".into());
        }
        let mut params = json!({ "presetId": preset, "botId": bot });
        target_device(&arg, &mut params);
        let preview = engine::get()
            .call("PreviewPresetApply", params)
            .await?;
        Ok(value(&preview))
    });
    host.async_action("presets.apply", |arg| async move {
        let preset = arg.field("preset").map(text).unwrap_or_default();
        let bot = arg.field("bot").map(text).unwrap_or_default();
        if preset.trim().is_empty() || bot.trim().is_empty() {
            return Err("an apply needs a preset and a bot".into());
        }
        let mut params = json!({ "presetId": preset, "botId": bot });
        target_device(&arg, &mut params);
        let applied = engine::get().call("ApplyPreset", params).await?;
        Ok(value(&applied))
    });
}

/// The device whose engine should run this call when the caller selected one
/// (issue #1180): a bot's device for preview/apply, or the device whose model
/// catalog the editor is showing for a preset save. Omitted when nil, so the
/// engine keeps its own default (this device, or the bot's by its row).
fn target_device(arg: &Value, params: &mut Json) {
    if let Some(device) = arg
        .field("targetDeviceId")
        .map(text)
        .filter(|device| !device.trim().is_empty())
    {
        params["targetDeviceId"] = Json::from(device);
    }
}

/// One structured field as the engine's JSON, absent when nil or missing.
fn json_field(arg: &Value, key: &str) -> Option<Json> {
    let value = arg.field(key)?;
    let found: Json = serde_json::from_str(&value.to_json()).ok()?;
    if found.is_null() {
        None
    } else {
        Some(found)
    }
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}
