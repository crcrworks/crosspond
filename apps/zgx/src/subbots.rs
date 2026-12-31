//! Subbots, for Settings → Subbots and a bot's own pane (ADR 0046, issue
//! #241): the identities a bot's threads run as, and which one fills which
//! workflow role.
//!
//!   subbots.list { bot? }              `{ subbots }` — the rows this profile
//!                                      knows, or the ones `bot` may run (its
//!                                      `worker` first); a `worker` is a bot's
//!                                      own, so only that bot's listing holds it
//!                                      (#316)
//!   subbots.create { name, description?, scope, bot?, model?, memory?,
//!                    readOnly? }       the row made
//!   subbots.configure { subbot, name?, description?, clearDescription?,
//!                       model?, memory?, readOnly? }
//!                                      the row as it now reads
//!   subbots.archive { subbot, archived } the row, archived or back
//!   subbots.done { subbot, done }       the old spelling of the same write
//!   roles.list {}                     `{ roles }`: every role a template
//!                                      names, the subbot bound to it and the
//!                                      templates asking for it (#365)
//!   roles.set { role, subbot? }       the account's list, with the binding
//!
//! (The Luau stores spell the scope `bot`/`shared` and translate to the
//! engine's `scope`/`ownerBotId` here.) A subbot is an account-level entity
//! like a bot — its row syncs with the workspace — but it never talks to the
//! person: it acts in threads, which is why Settings shows it apart from the
//! bots rather than among them.
//!
//! The ids are minted here (a person names a subbot in words, and an id is
//! something a run addresses later), and the engine is the one that checks
//! everything else: a name already taken, a skill or server this device does
//! not offer, a model configuration that names no model, and a role bound to a
//! subbot the bot may not run are all refused by name, and the refusal's words
//! are what the page shows.

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

use crate::{auth::text, engine};

pub fn install(host: &ScriptHost) {
    host.async_action("subbots.list", |arg| async move {
        let mut params = json!({});
        target_device(&arg, &mut params);
        // The account's list is the subbots people made: no bot named, no
        // worker rows — a worker is read in its bot's own pane (#316).
        if let Some(bot) = arg.field("bot").map(text).filter(|bot| !bot.trim().is_empty()) {
            params["botId"] = Json::from(bot);
        }
        let found = engine::get().call("ListSubbots", params).await?;
        Ok(value(&found))
    });
    // The id is looked up rather than invented twice: a name already taken is
    // refused by the engine (with the bot's name in its words), and a fresh
    // one is minted here until it is free.
    host.async_action("subbots.create", |arg| async move {
        let name = arg.field("name").map(text).unwrap_or_default();
        if name.trim().is_empty() {
            return Err("a subbot needs a name".into());
        }
        let scope = arg.field("scope").map(text).unwrap_or_default();
        let mut params = json!({
            "subbotId": crate::sessions::new_id(),
            "name": name,
            "scope": if scope == "bot" { "own" } else { "shared" },
        });
        target_device(&arg, &mut params);
        if scope == "bot" {
            let owner = arg.field("bot").map(text).unwrap_or_default();
            if owner.trim().is_empty() {
                return Err("a subbot that belongs to one bot names it".into());
            }
            params["ownerBotId"] = Json::from(owner);
        }
        if let Some(description) = arg
            .field("description")
            .map(text)
            .filter(|description| !description.trim().is_empty())
        {
            params["description"] = Json::from(description);
        }
        if let Some(model) = model(&arg) {
            params["model"] = model;
        }
        if let Some(memory) = arg.field("memory").map(text).filter(|m| !m.trim().is_empty()) {
            params["memory"] = Json::from(memory);
        }
        params["readOnly"] = Json::from(arg.field("readOnly").map(text).as_deref() == Some("true"));
        let made = engine::get().call("CreateSubbot", params).await?;
        Ok(value(&made))
    });
    // Each field is applied only when named: the row keeps what the page did
    // not touch, so two surfaces editing one subbot do not undo each other.
    host.async_action("subbots.configure", |arg| async move {
        let subbot = arg.field("subbot").map(text).unwrap_or_default();
        if subbot.trim().is_empty() {
            return Err("no subbot".into());
        }
        let mut params = json!({ "subbotId": subbot });
        target_device(&arg, &mut params);
        if let Some(name) = arg.field("name").map(text).filter(|name| !name.trim().is_empty()) {
            params["name"] = Json::from(name);
        }
        // The description travels as the page spells it: a text to write, or
        // `clearDescription` to take one away (issue #452).
        if arg.field("clearDescription").map(text).as_deref() == Some("true") {
            params["clearDescription"] = Json::from(true);
        } else if let Some(description) = arg.field("description").map(text) {
            // An emptied field means "no description", not "keep the old one":
            // the page writes what the person left in it.
            if description.trim().is_empty() {
                params["clearDescription"] = Json::from(true);
            } else {
                params["description"] = Json::from(description);
            }
        }
        if let Some(model) = model(&arg) {
            params["model"] = model;
        }
        if let Some(memory) = arg.field("memory").map(text).filter(|m| !m.trim().is_empty()) {
            params["memory"] = Json::from(memory);
        }
        if let Some(read_only) = arg.field("readOnly").map(text) {
            params["readOnly"] = Json::from(read_only == "true");
        }
        let saved = engine::get().call("ConfigureSubbot", params).await?;
        Ok(value(&saved))
    });
    // Archive (or bring back) a subbot. The engine has kept this lifecycle as
    // `SetSubbotDone` / `doneAt` since before the app called it Archive; the
    // write is the same, and `subbots.done` stays as an old spelling.
    for (action, field) in [("subbots.archive", "archived"), ("subbots.done", "done")] {
        host.async_action(action, move |arg| async move {
            let subbot = arg.field("subbot").map(text).unwrap_or_default();
            if subbot.trim().is_empty() {
                return Err("no subbot".into());
            }
            let flag = arg.field(field).map(text).as_deref() == Some("true");
            let mut params = json!({ "subbotId": subbot, "done": flag });
            target_device(&arg, &mut params);
            let saved = engine::get().call("SetSubbotDone", params).await?;
            Ok(value(&saved))
        });
    }
    // The workflow-role bindings (ADR 0046 §5, issues #241, #310, #365 and
    // #387): every role the bots' templates name, the account's answer for it,
    // one bot's override, and — when a bot asked — what a run of it resolves to.
    // Read from the engine, which folds the templates of the bots on this device
    // (the bundled `development` plus whatever each bot's home declares), so a
    // role a person wrote into a template is assignable without this page
    // knowing its name.
    host.async_action("roles.list", |arg| async move {
        let mut params = json!({});
        target_device(&arg, &mut params);
        // `bot` asks for one bot's view: the account's answers, that bot's
        // overrides, and the one resolved line per role.
        if let Some(bot) = arg.field("bot").map(text).filter(|bot| !bot.trim().is_empty()) {
            params["bot"] = Json::from(bot);
        }
        let found = engine::get().call("ListRoleBindings", params).await?;
        Ok(value(&found))
    });
    // One role's write: without `bot` the account's answer, with it one bot's
    // override — who fills it (`subbot`) and what it runs (`harness`/`model`/
    // `reasoning`) said separately, and each taken away by its own clear.
    host.async_action("roles.set", |arg| async move {
        let role = arg.field("role").map(text).unwrap_or_default();
        if role.trim().is_empty() {
            return Err("a role binding needs a role".into());
        }
        let mut params = json!({ "role": role });
        target_device(&arg, &mut params);
        for key in ["bot", "subbot"] {
            if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
                params[key] = Json::from(v);
            }
        }
        for key in ["clearSubbot", "clearModel"] {
            if arg.field(key).map(text).as_deref() == Some("true") {
                params[key] = Json::from(true);
            }
        }
        let harness = arg.field("harness").map(text).unwrap_or_default();
        if !harness.trim().is_empty() {
            let mut binding: serde_json::Map<String, Json> = serde_json::Map::new();
            binding.insert("harness".into(), Json::from(harness));
            for key in ["model", "reasoning"] {
                if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
                    binding.insert(key.into(), Json::from(v));
                }
            }
            params["model"] = Json::Object(binding);
        }
        let saved = engine::get().call("SetRoleBinding", params).await?;
        Ok(value(&saved))
    });
}

/// The device whose engine should run this call when the caller selected one
/// (issue #1180): a subbot's home device or the bot whose role override is
/// being written. Omitted when nil.
fn target_device(arg: &Value, params: &mut Json) {
    if let Some(device) = arg
        .field("targetDeviceId")
        .map(text)
        .filter(|device| !device.trim().is_empty())
    {
        params["targetDeviceId"] = Json::from(device);
    }
}

/// A subbot's model configuration as the engine reads one: `inherit` (the
/// parent bot's, the default) or a concrete binding. Absent when the caller
/// named neither, so `configure` leaves the row's alone.
fn model(arg: &Value) -> Option<Json> {
    let inherit = match arg.field("modelInherit").map(text).as_deref() {
        Some("true") => true,
        Some("false") => false,
        // The engine's own default: a subbot follows its parent unless told
        // otherwise.
        _ => return None,
    };
    if inherit {
        return Some(json!({ "inheritParent": true }));
    }
    let harness = arg.field("harness").map(text).unwrap_or_default();
    if harness.trim().is_empty() {
        return Some(json!({ "inheritParent": false }));
    }
    let mut binding: serde_json::Map<String, Json> = serde_json::Map::new();
    binding.insert("harness".into(), Json::from(harness));
    for key in ["model", "reasoning"] {
        if let Some(v) = arg.field(key).map(text).filter(|v| !v.trim().is_empty()) {
            binding.insert(key.into(), Json::from(v));
        }
    }
    Some(json!({ "inheritParent": false, "binding": Json::Object(binding) }))
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}
