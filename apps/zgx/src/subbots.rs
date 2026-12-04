//! Subbots, for Settings → Subbots and a bot's own pane (ADR 0046, issue
//! #241): the identities a bot's threads run as, and which one fills which
//! workflow role.
//!
//!   subbots.list { bot? }              `{ subbots }` — every row, or the ones
//!                                      `bot` may run (its `worker` first);
//!                                      the account's list also holds each
//!                                      bot's `worker`, first (#307)
//!   subbots.create { name, scope, bot?, model?, memory?, readOnly? }
//!                                      the row made
//!   subbots.configure { subbot, name?, model?, memory?, readOnly? }
//!                                      the row as it now reads
//!   subbots.done { subbot, done }       the row, retired or back
//!   bots.roles { bot, chat? }          `{ roles, sections }`: the roles the
//!                                      bot's workflow templates declare, each
//!                                      with the templates that name it
//!                                      (`[{role, templates}]`), and one section
//!                                      per template with that template's roles
//!                                      (`[{id, title, bundled, roles}]`, #310)
//!   bots.set_role { bot, template?, role, subbot? }
//!                                      the bot's row, with its bindings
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

/// The roles a bot's workflow templates name, folded for the pane's rows: one
/// entry per role — the templates that ask for it, deduplicated and in the
/// library's order (the bundled one first), so a row can say where a role comes
/// from (issue #307). The role is one fact whatever case a template spells it
/// in. Shapes are read leniently: a template this device did not write is a
/// role to show, never a panic inside an action.
pub(crate) fn roles_of(found: &Json) -> Vec<Json> {
    let mut roles: Vec<Json> = Vec::new();
    for template in found["templates"].as_array().into_iter().flatten() {
        let id = template["id"].as_str().unwrap_or_default().trim().to_owned();
        if id.is_empty() {
            continue;
        }
        let contracts = template["contracts"].as_array().cloned().unwrap_or_default();
        for contract in contracts {
            let role = contract["role"].as_str().unwrap_or_default().trim().to_owned();
            if role.is_empty() {
                continue;
            }
            let at = roles.iter().position(|seen| {
                seen["role"]
                    .as_str()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(&role)
            });
            match at {
                Some(at) => {
                    let entry = &mut roles[at];
                    if !entry["templates"].is_array() {
                        entry["templates"] = json!([]);
                    }
                    if let Some(templates) = entry["templates"].as_array_mut()
                        && !templates.iter().any(|seen| seen.as_str() == Some(id.as_str()))
                    {
                        templates.push(Json::from(id.clone()));
                    }
                }
                None => roles.push(json!({ "role": role, "templates": [id.clone()] })),
            }
        }
    }
    roles
}

/// One section per workflow template the bot carries (issue #310): the template
/// as the library lists it — the bundled `development` first, then the bot's own
/// YAML — with the roles its contracts name, deduplicated and in the template's
/// own order. A template that names no role is left out: a section with nothing
/// to assign is not a section. Shapes are read leniently, like the fold above: a
/// template this device did not write is a section to show, never a panic.
pub(crate) fn role_sections_of(found: &Json) -> Vec<Json> {
    let mut sections: Vec<Json> = Vec::new();
    for template in found["templates"].as_array().into_iter().flatten() {
        let id = template["id"].as_str().unwrap_or_default().trim().to_owned();
        if id.is_empty()
            || sections
                .iter()
                .any(|seen| seen["id"].as_str().is_some_and(|seen| seen.eq_ignore_ascii_case(&id)))
        {
            continue;
        }
        let mut roles: Vec<Json> = Vec::new();
        for contract in template["contracts"].as_array().into_iter().flatten() {
            let role = contract["role"].as_str().unwrap_or_default().trim().to_owned();
            if role.is_empty() {
                continue;
            }
            if roles.iter().any(|seen| {
                seen.as_str()
                    .is_some_and(|seen| seen.eq_ignore_ascii_case(&role))
            }) {
                continue;
            }
            roles.push(Json::from(role));
        }
        if roles.is_empty() {
            continue;
        }
        sections.push(json!({
            "id": id,
            "title": template["title"].as_str().unwrap_or_default().trim(),
            "bundled": template["bundled"].as_bool().unwrap_or(false),
            "roles": roles,
        }));
    }
    sections
}

pub fn install(host: &ScriptHost) {
    host.async_action("subbots.list", |arg| async move {
        let mut params = json!({});
        match arg.field("bot").map(text).filter(|bot| !bot.trim().is_empty()) {
            Some(bot) => params["botId"] = Json::from(bot),
            // The account's list shows the identity every bot has beside the
            // rows (issue #307): the `worker` first, as one bot's page does.
            None => params["workers"] = Json::from(true),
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
        if scope == "bot" {
            let owner = arg.field("bot").map(text).unwrap_or_default();
            if owner.trim().is_empty() {
                return Err("a subbot that belongs to one bot names it".into());
            }
            params["ownerBotId"] = Json::from(owner);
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
        if let Some(name) = arg.field("name").map(text).filter(|name| !name.trim().is_empty()) {
            params["name"] = Json::from(name);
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
    host.async_action("subbots.done", |arg| async move {
        let subbot = arg.field("subbot").map(text).unwrap_or_default();
        if subbot.trim().is_empty() {
            return Err("no subbot".into());
        }
        let done = arg.field("done").map(text).as_deref() == Some("true");
        let saved = engine::get()
            .call("SetSubbotDone", json!({ "subbotId": subbot, "done": done }))
            .await?;
        Ok(value(&saved))
    });
    // The roles a bot's workflow templates name (ADR 0046 §5): the bundled
    // `development` template's contracts, plus whatever the bot's own YAML
    // declares. Read from the templates themselves so a role a person wrote
    // into a template is assignable without the page knowing its name — and
    // each role carries the templates that name it (the bundled one first, as
    // the library orders them), so a pane can say where a role comes from
    // (issue #307). The same answer grouped by template is what the pane's
    // sections are (issue #310): one section per workflow the bot carries, each
    // with its own roles.
    host.async_action("bots.roles", |arg| async move {
        let chat = arg.field("chat").map(text).filter(|chat| !chat.trim().is_empty());
        let mut params = json!({});
        if let Some(chat) = chat {
            params["chatId"] = Json::from(chat);
        }
        let found = engine::get().call("ListWorkflowTemplates", params).await?;
        Ok(value(&json!({
            "roles": roles_of(&found),
            "sections": role_sections_of(&found),
        })))
    });
    // One role, one subbot at one level (or none, which is the level above — the
    // bot-wide fallback, then the bot's `worker`): written on the bot's own row,
    // so a workflow thread runs what the pane says. `template` scopes it to one
    // workflow (issue #310).
    host.async_action("bots.set_role", |arg| async move {
        let bot = arg.field("bot").map(text).unwrap_or_default();
        let role = arg.field("role").map(text).unwrap_or_default();
        if bot.trim().is_empty() || role.trim().is_empty() {
            return Err("a role binding needs a bot and a role".into());
        }
        let mut params = json!({ "botId": bot, "role": role });
        if let Some(template) = arg
            .field("template")
            .map(text)
            .filter(|template| !template.trim().is_empty())
        {
            params["template"] = Json::from(template);
        }
        if let Some(subbot) = arg.field("subbot").map(text).filter(|s| !s.trim().is_empty()) {
            params["subbot"] = Json::from(subbot);
        }
        let saved = engine::get().call("SetBotRole", params).await?;
        Ok(value(&saved))
    });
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
