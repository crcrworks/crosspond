//! Settings → Bot (issues #37, #642, ADR 0022): every bot on one page — the
//! model its own turns run — with expandable rows whose detail cards are the
//! same component the bot pane uses, a selection that retunes several bots at
//! once, the device's new-bot default and its thread limits. Per-bot role
//! bindings live in the expanded detail, not as an account-wide section. The
//! page writes through the same calls the composer's picker, the pane and the
//! settings bot make; the host here notes each one.
//!
//! The named **Model catalog** that stood on this page is gone (issue #475):
//! roles pick a model directly (issue #387) and a subbot carries its own model
//! configuration, so catalog entries were a second name for the same thing.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// What the host was asked: the action's name and its arguments, in order.
type Calls = Rc<RefCell<Vec<(String, String)>>>;

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn page() -> (TestApp, Calls) {
    page_with(false)
}

/// The page's fixture, with the engine refusing the bot default's writes when
/// `refuse` says so (the catalog check, from the page's side).
fn page_with(refuse: bool) -> (TestApp, Calls) {
    let path = ui_dir().join("bots_settings_fixture.luau");
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        // The device's shared bot default (issue #85) starts unset: the card
        // says Agent default, and a write echoes what it stored — or, when it
        // refuses, says why by name and stores nothing.
        host.async_action("models.bot_default", |_| async { Ok(Value::Nil) });
        let seen_default = seen.clone();
        host.async_action("models.set_bot_default", move |arg: Value| {
            seen_default
                .borrow_mut()
                .push(("models.set_bot_default".to_owned(), arg.to_json()));
            async move {
                if refuse {
                    return Err("the catalog offers no such model".to_owned());
                }
                Ok(arg)
            }
        });
        // The device-wide common Decision Model / Title Model (Settings → Bot):
        // read and written as one shared binding each, echoed back as stored.
        for (read, write, store) in [
            (
                "models.decision_model",
                "models.set_decision_model",
                std::sync::Arc::new(std::sync::Mutex::new(serde_json::Value::Null)),
            ),
            (
                "models.title_model",
                "models.set_title_model",
                std::sync::Arc::new(std::sync::Mutex::new(serde_json::Value::Null)),
            ),
        ] {
            let held = store.clone();
            host.async_action(read, move |_| {
                let held = held.clone();
                async move {
                    Ok(Value::from_json(&held.lock().unwrap().to_string())
                        .unwrap_or(Value::Nil))
                }
            });
            let seen_common = seen.clone();
            host.async_action(write, move |arg: Value| {
                let held = store.clone();
                let seen_common = seen_common.clone();
                async move {
                    seen_common
                        .borrow_mut()
                        .push((write.to_owned(), arg.to_json()));
                    let json: serde_json::Value =
                        serde_json::from_str(&arg.to_json()).unwrap_or_default();
                    let next = if json["harness"].as_str().is_some_and(|h| !h.is_empty()) {
                        serde_json::json!({
                            "harness": json["harness"],
                            "model": json["model"],
                            "reasoning": json["reasoning"],
                        })
                    } else {
                        serde_json::Value::Null
                    };
                    *held.lock().unwrap() = next.clone();
                    Ok(Value::from_json(&next.to_string()).unwrap_or(Value::Nil))
                }
            });
        }
        // This device's thread limits (issue #406): read and written through
        // `settings.engine`, as Settings → Bots does. A write is noted and
        // echoed back as the status `GetThreadLimits` answers.
        let seen_limits = seen.clone();
        let limits = std::sync::Arc::new(std::sync::Mutex::new(serde_json::json!({
            "settings": {"openPerBot": 6},
            "resolved": {"openPerBot": 6, "maxPerTask": 12}
        })));
        let stored = limits.clone();
        host.async_action("settings.engine", move |arg: Value| {
            let seen = seen_limits.clone();
            let stored = stored.clone();
            async move {
                let json: serde_json::Value =
                    serde_json::from_str(&arg.to_json()).unwrap_or_default();
                match json["method"].as_str().unwrap_or_default() {
                    "GetThreadLimits" => {
                        Ok(Value::from_json(&stored.lock().unwrap().to_string())
                            .unwrap_or(Value::Nil))
                    }
                    "SetThreadLimits" => {
                        seen.borrow_mut()
                            .push(("settings.engine".to_owned(), arg.to_json()));
                        let settings = json["params"]["settings"].clone();
                        let mut now = stored.lock().unwrap();
                        now["settings"] = settings.clone();
                        now["resolved"] = serde_json::json!({
                            "openPerBot": settings["openPerBot"].as_u64().unwrap_or(6),
                            "maxPerTask": settings["maxPerTask"].as_u64().unwrap_or(12),
                        });
                        Ok(Value::from_json(&now.to_string()).unwrap_or(Value::Nil))
                    }
                    _ => Ok(Value::Nil),
                }
            }
        });
        // The shared detail card reads the bot's own workflow roles and its
        // subbot listing when a row is expanded.
        host.async_action("subbots.list", |_| async {
            Ok(Value::from_json(r#"{"subbots":[]}"#).unwrap_or(Value::Nil))
        });
        host.async_action("roles.list", |arg: Value| {
            let asked: serde_json::Value =
                serde_json::from_str(&arg.to_json()).unwrap_or_default();
            let body = if asked["bot"].as_str() == Some("Ada") {
                r#"{"roles":[
                    {"role":"implementer","templates":["development"],"botId":"Ada"},
                    {"role":"reviewer","templates":["development"],"botId":"Ada","overrideSubbotId":"s2","resolved":{"layer":"its subbot","subbotId":"s2","harness":"claude-code","model":"opus-4.5"}}
                ]}"#
            } else {
                r#"{"roles":[]}"#
            };
            async move { Ok(Value::from_json(body).unwrap_or(Value::Nil)) }
        });
        for name in [
            "sessions.set_bot_binding",
            "sessions.set_bot_threads",
            "sessions.set_bot_decision_model",
            "sessions.set_bot_title_model",
            "sessions.set_bot_development_workflow",
            "sessions.rename_bot",
            "sessions.set_bot_archived",
            "roles.set",
        ] {
            let seen = seen.clone();
            host.async_action(name, move |arg: Value| {
                seen.borrow_mut().push((name.to_owned(), arg.to_json()));
                async move { Ok(arg) }
            });
        }
        host
    });
    // (Tall enough for the card, the default's section and the registry's own:
    // the page is one scroller, and a control under the fold cannot be clicked.)
    app.ui.scene.borrow_mut().resize(1100., 1700.);
    app.frames(30);
    assert!(
        app.error().is_none(),
        "the fixture errored: {:?}",
        app.error()
    );
    (app, calls)
}

/// The arguments of every `name` call, in order.
fn called(calls: &Calls, name: &str) -> Vec<serde_json::Value> {
    calls
        .borrow()
        .iter()
        .filter(|(n, _)| n == name)
        .map(|(_, json)| serde_json::from_str(json).expect("a call's arguments are JSON"))
        .collect()
}

/// Wait for the `n`th `name` call to land (the host runs it off the frame).
fn waited(app: &mut TestApp, calls: &Calls, name: &str, n: usize) -> bool {
    app.wait_until(|_| called(calls, name).len() >= n)
}

/// Open a row's picker: the composer's own (ds.ModelSetting), so a picker
/// showing a model opens folded onto it and is opened out to pick another.
fn open(app: &mut TestApp, handle: &str) {
    app.click(handle);
    app.frames(20);
    // (The panel is the row's own: another row's closed panel is still in the
    // tree, so everything inside is looked for in this one.)
    if app.find(&format!("{handle} >> .folded")).is_some() {
        app.click(&format!("{handle} >> .folded"));
        app.frames(20);
    }
}

/// Pick `model` on `agent`'s tab, in the panel of the row `handle` names (the
/// shared picker's: a pick goes through the agent's tab and its list).
fn pick(app: &mut TestApp, handle: &str, agent: &str, model: &str) {
    app.click(&format!("{handle} >> role:tab \"{agent}\""));
    app.frames(10);
    // (An option's name is its agent's mark and then the model's: the mark
    // is its own glyph, so the row is found by what its name holds.)
    app.click(&format!("{handle} >> role:option ~\"{model}\""));
    app.frames(20);
}

/// The shell on Settings, its pages as it lists them.
fn shell() -> TestApp {
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("shell_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1200., 900.);
    app.frames(30);
    assert!(
        app.error().is_none(),
        "the shell errored: {:?}",
        app.error()
    );
    app
}

#[test]
fn settings_lists_the_bots_page_and_it_opens_over_every_bot() {
    let mut app = shell();
    assert!(
        app.host.run_command("fixture.bots"),
        "no command fixture.bots"
    );
    assert!(
        app.host.run_command("shell.settings"),
        "no command shell.settings"
    );
    app.frames(10);
    app.click("#settings-nav >> role:tab \"Bot\"");
    app.frames(30);
    // The page, beside the other settings pages, over every bot at once.
    assert!(
        app.find("#settings-bots-card-sora").is_some()
            && app.find("#settings-bots-card-umi").is_some(),
        "the bots page did not open over every bot: {}",
        app.tree()
    );
    // Issue #475: the named Model catalog is gone from the page, and with it
    // the entries and the form that made one.
    assert!(
        app.find("#setting-catalog").is_none(),
        "the removed Model catalog section is still here: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-add").is_none(),
        "the removed add form is still here: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn every_bot_stands_with_the_model_it_runs() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    // Every bot this profile knows, here and on another device.
    assert!(
        tree.contains("Ada") && tree.contains("Umi") && tree.contains("Kite"),
        "{tree}"
    );
    assert!(tree.contains("@ada"), "{tree}");
    assert!(
        tree.contains("@kite") && tree.contains("Mac mini"),
        "where a bot away from here runs: {tree}"
    );
    // Its own model, in its row's picker: Ada's pinned, Umi's and Kite's not.
    assert!(tree.contains("Opus 4.5"), "{tree}");
    assert!(tree.contains("Agent default"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// A bot is archived from its row on the Bots page (`SetBotArchived`): the
/// button says Archive, writes the bot with archived true, and the live Bots
/// list no longer carries a Retire action.
#[test]
fn a_bot_s_row_archives_the_bot() {
    let (mut app, calls) = page();
    let tree = app.tree();
    assert!(!tree.contains("Retire"), "no Retire button remains: {tree}");
    app.click("#settings-bots-archive-Ada");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_archived", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_archived");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["archived"], "true");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// The bot cards stand apart on the page (the gap between them is the page's
/// own, not zero), and each is its own card.
#[test]
fn bot_cards_are_spaced_apart() {
    let (mut app, _calls) = page();
    let a = app.bounds("#settings-bots-card-Ada");
    let b = app.bounds("#settings-bots-card-Umi");
    assert!(b.y > a.y + a.height, "Ada {a:?} / Umi {b:?}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_pick_writes_that_bot_s_binding() {
    let (mut app, calls) = page();
    app.click("#settings-bots-model-Ada");
    app.frames(20);
    // A picker showing a model opens folded onto it: a press opens it out.
    app.click(".folded");
    app.frames(20);
    // A model of the same agent: the agent stays, the model changes, and the
    // effort is kept because the model declares it.
    app.click("#settings-bots-model-Ada >> role:option ~\"Sonnet 5\"");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert_eq!(wrote[0]["reasoning"], "high");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_selection_sets_one_model_on_every_selected_bot() {
    let (mut app, calls) = page();
    app.click("#settings-bots-select-Ada");
    app.click("#settings-bots-select-Umi");
    app.frames(20);
    assert!(app.tree().contains("2 selected"), "{}", app.tree());
    // The trail picker is idle: the explicit bulk action label, not a model
    // it would claim for the bots ("Agent default" is a real choice of its own).
    assert!(
        app.tree().contains("Apply to selected bots"),
        "{}",
        app.tree()
    );
    assert!(
        app.tree().contains("Apply to 2 selected"),
        "{}",
        app.tree()
    );
    app.click("#settings-bots-bulk");
    app.frames(20);
    // Pi's model: the pick takes Pi with it for both, and Ada's effort (High,
    // which Plan does not declare) is let go rather than refused.
    pick(&mut app, "#settings-bots-bulk", "Pi", "Plan");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 2),
        "not both: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "pi");
    assert_eq!(wrote[0]["model"], "plan");
    assert!(
        wrote[0].get("reasoning").is_none(),
        "an effort Plan does not declare is let go: {:?}",
        wrote[0]
    );
    assert_eq!(wrote[1]["bot"], "Umi");
    assert_eq!(wrote[1]["harness"], "pi");
    assert_eq!(wrote[1]["model"], "plan");
    // (Kite was not selected: it keeps what it runs.)
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #85: the **Defaults** card stands at the top of the page, above every
/// bot, holding the device-wide bot default an unpinned bot runs, showing
/// "nothing set" as the state it is. (The thread default that stood beside it
/// is gone with the purpose labels — issue #243.)
#[test]
fn the_defaults_card_holds_the_bot_default() {
    let (mut app, calls) = page();
    let tree = app.tree();
    assert!(tree.contains("Defaults"), "{tree}");
    // The card is above the bots: it is what "not pinned" means, so it is read
    // before any bot's row.
    let card = tree.find("Defaults").expect("the card");
    let table = tree.find("All bots").expect("the bots table");
    assert!(
        card < table,
        "the defaults card is not above the bots: {tree}"
    );

    // The picker, in the device's empty state.
    assert!(
        app.find("#settings-bots-default-bot >> \"Agent default\"")
            .is_some(),
        "the bot default's empty state is not what the agent decides: {tree}"
    );
    assert!(
        app.find("#settings-bots-default-thread").is_none(),
        "the removed thread default's row is still here: {tree}"
    );

    // The bot picker writes the shared bot default — its model and agent, and
    // no reasoning unless one was picked.
    open(&mut app, "#settings-bots-default-bot");
    pick(
        &mut app,
        "#settings-bots-default-bot",
        "Claude Code",
        "Sonnet 5",
    );
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.set_bot_default", 1),
        "the bot default was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_bot_default");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(wrote[0].get("reasoning").is_none(), "{:?}", wrote[0]);

    // A set default is what the card says, so a person can see what unpinned
    // bots run.
    assert!(app.host.run_command("test.bots_settings_bot_default"));
    app.frames(20);
    assert!(
        app.find("#settings-bots-default-bot >> \"Sonnet 5\"")
            .is_some(),
        "the card does not show the bot default: {}",
        app.tree()
    );

    // Agent default clears it: no binding, and the agent's own default decides.
    open(&mut app, "#settings-bots-default-bot");
    // (The clear action the picker holds with no model of its own: "Agent
    // default" is the state, not a model in the list.)
    app.click("#settings-bots-default-bot-clear");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.set_bot_default", 2),
        "clearing the bot default wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_bot_default");
    assert!(
        wrote[1].get("harness").is_none() && wrote[1].get("model").is_none(),
        "clearing sends no binding at all: {:?}",
        wrote[1]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #85: a pick the engine refuses is said out loud — naming what it
/// refused — and the card's picker goes back to what is stored, so it never
/// shows a default nothing kept.
#[test]
fn a_refused_bot_default_is_said_and_the_picker_reverts() {
    let (mut app, calls) = page_with(true);
    open(&mut app, "#settings-bots-default-bot");
    pick(
        &mut app,
        "#settings-bots-default-bot",
        "Claude Code",
        "Sonnet 5",
    );
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.set_bot_default", 1),
        "the pick was not sent: {:?}",
        calls.borrow()
    );
    let tree = app.tree();
    assert!(
        tree.contains("The bot default wasn't changed"),
        "the refusal is not on screen: {tree}"
    );
    assert!(
        tree.contains("the catalog offers no such model"),
        "the refusal does not say what the engine said: {tree}"
    );
    assert!(
        app.find("#settings-bots-default-bot >> \"Agent default\"")
            .is_some(),
        "the picker kept a default nothing stored: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 AC 4: a picker's value is `<agent>/<model>` while a binding stores
/// the declared id, and a model's own id may hold a `/` — only the agent's
/// prefix comes off, both ways. A level the picked model does not declare is
/// never written with it.
#[test]
fn a_model_id_holding_a_slash_round_trips_and_its_effort_follows() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_slashed"),
        "no command test.bots_settings_slashed"
    );
    app.frames(20);
    // Read back: the row names the catalog's own label, which it can only find
    // by the value `<agent>/<model>` built from the binding's declared id
    // (`pi` + `opencode-go/deepseek-v4.1-flash`), and the effort it runs.
    assert!(
        app.find("#settings-bots-model-Ada >> \"DeepSeek V4.1 Flash\"")
            .is_some(),
        "the row does not name the model: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-model-Ada >> \"Low\"").is_some(),
        "the row does not name the effort: {}",
        app.tree()
    );

    // And written back: picking the same model again sends the declared id,
    // whole — the `/` inside it is the model's, not the picker's.
    open(&mut app, "#settings-bots-model-Ada");
    pick(
        &mut app,
        "#settings-bots-model-Ada",
        "Pi",
        "DeepSeek V4.1 Flash",
    );
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "pi");
    assert_eq!(wrote[0]["model"], "opencode-go/deepseek-v4.1-flash");
    // (The effort it ran, still declared by the model picked.)
    assert_eq!(wrote[0]["reasoning"], "low");

    // A model that declares no such level clears it rather than sending one the
    // engine would refuse.
    open(&mut app, "#settings-bots-model-Ada");
    pick(
        &mut app,
        "#settings-bots-model-Ada",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 2),
        "the second pick was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[1]["harness"], "claude-code");
    assert_eq!(wrote[1]["model"], "sonnet-5");
    assert_eq!(
        wrote[1]["reasoning"], "low",
        "Sonnet 5 declares the level it runs: {:?}",
        wrote[1]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): a bot binding stores a model and its reasoning alone —
/// a model's other options (Devin Fusion's lead and sidekick) are a chat's own,
/// kept in the chat's options. Where there is no options state to write, the
/// picker offers none: a row whose pick would go nowhere is not shown.
#[test]
fn a_model_s_own_options_are_not_offered_on_a_bot_s_row() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_options"),
        "no command test.bots_settings_options"
    );
    app.frames(20);
    assert!(
        app.find("#settings-bots-model-Ada >> \"Fusion\"").is_some(),
        "the row does not name the model: {}",
        app.tree()
    );
    open(&mut app, "#settings-bots-model-Ada");
    for option in ["Lead", "Sidekick", "Fable 5.1", "SWE-2 High"] {
        assert!(
            app.find(&format!("#settings-bots-model-Ada >> {option:?}"))
                .is_none(),
            "the model's option {option:?} is offered where a pick cannot be stored: {}",
            app.tree()
        );
    }
    // (What a binding does keep — the model and the reasoning it runs — is
    // there: the picker opens its panel, and a pick writes the reasoning too.)
    assert!(
        app.find("#settings-bots-model-Ada >> role:dialog")
            .is_some(),
        "the picker did not open: {}",
        app.tree()
    );
    pick(
        &mut app,
        "#settings-bots-model-Ada",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert_eq!(
        wrote[0]["reasoning"], "high",
        "the reasoning the binding ran is kept: {:?}",
        wrote[0]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): a bot's row clears its binding to nothing pinned — the
/// agent's own default runs — the same clear a default row makes, with no
/// model and no reasoning sent.
#[test]
fn a_bot_s_row_clears_its_model_to_the_agent_s_default() {
    let (mut app, calls) = page();
    open(&mut app, "#settings-bots-model-Ada");
    app.click("#settings-bots-model-Ada-clear");
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "clearing the row wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    // (The agent stays: only the model is unpinned.)
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert!(
        wrote[0].get("model").is_none() && wrote[0].get("reasoning").is_none(),
        "clearing sends no model: {:?}",
        wrote[0]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): the bulk picker with nothing selected has nothing to
/// set — the pick is not a bot's to make, and nothing is written.
#[test]
fn the_bulk_picker_sets_nothing_when_no_bot_is_selected() {
    let (mut app, calls) = page();
    app.click("#settings-bots-bulk");
    app.frames(20);
    pick(&mut app, "#settings-bots-bulk", "Claude Code", "Sonnet 5");
    app.frames(20);
    assert!(
        called(&calls, "sessions.set_bot_binding").is_empty(),
        "a pick with no bot selected wrote a binding: {:?}",
        calls.borrow()
    );
    assert!(
        app.find("#settings-bots-bulk >> \"Apply to selected bots\"")
            .is_some(),
        "the picker kept a model nothing was set to: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): the bulk picker's clear takes the bots chosen off a
/// model — each keeps its agent and runs that agent's own default.
#[test]
fn the_bulk_clear_takes_the_selected_bots_off_a_model() {
    let (mut app, calls) = page();
    app.click("#settings-bots-select-Ada");
    app.click("#settings-bots-select-Umi");
    app.frames(20);
    app.click("#settings-bots-bulk");
    app.frames(20);
    app.click("#settings-bots-bulk-clear");
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 2),
        "the clear wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert!(wrote[0].get("model").is_none(), "{:?}", wrote[0]);
    assert_eq!(wrote[1]["bot"], "Umi");
    assert!(wrote[1].get("model").is_none(), "{:?}", wrote[1]);
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #642: a bot row expands to the shared detail card (the same
/// component the bot pane uses), and the old account-wide Workflow roles
/// section is gone from this page. Per-bot role bindings write with that bot.
#[test]
fn a_bot_row_expands_to_the_shared_detail_card_and_has_no_account_roles_section() {
    let (mut app, calls) = page();
    let tree = app.tree();
    assert!(
        !tree.contains("Workflow roles"),
        "the account workflow roles section is still on the page: {tree}"
    );
    assert!(
        app.find("#settings-bots-role-implementer").is_none(),
        "an account role row is still on the page: {tree}"
    );
    assert!(
        app.find("#settings-bots-detail-Ada").is_none(),
        "the row is open before it was toggled: {tree}"
    );

    let closed = app.bounds("#settings-bots-card-Ada");
    assert!(
        app.find("#settings-bots-card-Ada >> .settings-rule").is_none(),
        "the closed card has a stray rule: {}",
        app.tree()
    );
    app.click("#settings-bots-toggle-Ada");
    app.frames(30);
    assert!(
        app.find("#settings-bots-detail-Ada").is_some(),
        "the expanded row has no detail: {}",
        app.tree()
    );
    // Issue #688: the detail grows the bot's own card, inside it, with one
    // rule and no nested cards.
    assert!(
        app.find("#settings-bots-card-Ada >> #settings-bots-detail-Ada")
            .is_some(),
        "the detail is not inside the bot card: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-card-Ada >> .settings-rule").is_some(),
        "the open card has no rule before its detail: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-detail-Ada >> .panel-bot-info-card")
            .is_none(),
        "the embedded detail still draws nested cards: {}",
        app.tree()
    );
    let opened = app.bounds("#settings-bots-card-Ada");
    assert!(
        opened.height > closed.height + 100.0,
        "the card did not grow around its detail: closed {closed:?} / open {opened:?}"
    );
    // Groups start closed (issue #740): open Model for its parts and rows.
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    // The shared detail card's groups: the same component and ids the bot
    // pane's settings view draws.
    for id in [
        "#panel-bot-info-group-profile",
        "#panel-bot-info-group-model",
        "#panel-bot-info-group-limits",
        "#panel-bot-info-model-part-worker",
        "#panel-bot-info-model-part-roles",
    ] {
        assert!(
            app.find(&format!("#settings-bots-detail-Ada >> {id}")).is_some(),
            "missing shared detail {id}: {}",
            app.tree()
        );
    }
    // The bot's own role row is a control here, and its write names this bot.
    assert!(
        app.find("#panel-bot-info-role-implementer").is_some(),
        "no per-bot role row in the shared detail: {}",
        app.tree()
    );
    app.click("#panel-bot-info-role-subbot-implementer >> role:button");
    app.frames(20);
    app.click("#panel-bot-info-role-subbot-implementer >> role:menuitem ~\"Umi's reviewer\"");
    app.frames(20);
    let wrote = called(&calls, "roles.set");
    assert_eq!(wrote.len(), 1, "the pick wrote nothing: {:?}", calls.borrow());
    assert_eq!(wrote[0]["role"], "implementer");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["subbot"], "s2");
    // Collapsing puts the detail away again.
    app.click("#settings-bots-toggle-Ada");
    app.frames(20);
    assert!(
        app.find("#settings-bots-detail-Ada").is_none(),
        "the row did not collapse: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #987: a bot whose own workflows declare no roles shows no role rows
/// in the shared detail card — only the Workflow roles part and its empty
/// state. Umi's `roles.list { bot }` answer is empty in the fixture; Ada's has
/// rows.
#[test]
fn a_bot_with_no_workflow_shows_no_role_rows() {
    let (mut app, _calls) = page();
    app.click("#settings-bots-toggle-Umi");
    app.frames(30);
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-model-part-roles").is_some(),
        "the Workflow roles part is missing: {}",
        app.tree()
    );
    for role in ["implementer", "reviewer", "triage"] {
        assert!(
            app.find(&format!("#panel-bot-info-role-{role}")).is_none(),
            "workflow-less bot shows role {role}: {}",
            app.tree()
        );
    }
    let tree = app.tree();
    assert!(
        tree.contains("No workflow names a role yet"),
        "the empty state is missing: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// The common Decision Model and Title Model live in Settings → Bot's shared
/// card, not inside any bot's own detail: a pick writes the device-wide setting
/// (no bot id) and no per-bot model action is touched.
#[test]
fn the_common_decision_and_title_models_stand_on_the_page_and_pick_globally() {
    let (mut app, calls) = page();
    assert!(
        app.find("#settings-bots-decision-model >> role:button")
            .is_some(),
        "no common Decision Model picker on the page: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-title-model >> role:button")
            .is_some(),
        "no common Title Model picker on the page: {}",
        app.tree()
    );
    // The unset common Decision Model says the reviewer fallback.
    assert!(
        app.find("#settings-bots-decision-model >> \"Reviewer fallback\"")
            .is_some(),
        "the unset common decision model does not say the reviewer fallback: {}",
        app.tree()
    );
    app.click("#settings-bots-decision-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-decision-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-decision-model >> .folded");
        app.frames(20);
    }
    pick(
        &mut app,
        "#settings-bots-decision-model",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_decision_model", 1),
        "the decision pick wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_decision_model");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(
        wrote[0].get("bot").is_none(),
        "a common decision pick named a bot: {:?}",
        wrote[0]
    );
    assert!(
        app.find("#settings-bots-decision-model >> \"Sonnet 5\"")
            .is_some(),
        "the common decision picker did not show the stored model: {}",
        app.tree()
    );

    app.click("#settings-bots-title-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-title-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-title-model >> .folded");
        app.frames(20);
    }
    pick(
        &mut app,
        "#settings-bots-title-model",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_title_model", 1),
        "the title pick wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_title_model");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(
        wrote[0].get("bot").is_none(),
        "a common title pick named a bot: {:?}",
        wrote[0]
    );
    assert!(
        called(&calls, "sessions.set_bot_decision_model").is_empty()
            && called(&calls, "sessions.set_bot_title_model").is_empty()
            && called(&calls, "sessions.set_bot_binding").is_empty(),
        "a common pick touched a per-bot model row: {:?}",
        calls.borrow()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// No bot's own settings card shows Decision Model or Title Model any more,
/// even when a legacy per-bot row still carries one: those values are read
/// through by the engine, never edited per bot.
#[test]
fn a_bot_s_detail_shows_neither_decision_nor_title_model() {
    let (mut app, _calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_decision_model"),
        "no command test.bots_settings_decision_model"
    );
    assert!(
        app.host.run_command("test.bots_settings_title_model"),
        "no command test.bots_settings_title_model"
    );
    app.frames(20);
    app.click("#settings-bots-toggle-Ada");
    app.frames(30);
    assert!(
        app.find("#settings-bots-detail-Ada").is_some(),
        "Ada's detail card did not open: {}",
        app.tree()
    );
    for handle in [
        "#settings-bots-detail-Ada >> #panel-bot-info-group-decision-model",
        "#settings-bots-detail-Ada >> #panel-bot-info-group-title-model",
        "#settings-bots-detail-Ada >> #panel-bot-info-decision-model",
        "#settings-bots-detail-Ada >> #panel-bot-info-title-model",
    ] {
        assert!(
            app.find(handle).is_none(),
            "a per-bot settings card still shows {handle}: {}",
            app.tree()
        );
    }
    // The shared card is still where the two settings are edited.
    assert!(app.find("#settings-bots-decision-model >> role:button").is_some());
    assert!(app.find("#settings-bots-title-model >> role:button").is_some());
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// A configured common Decision Model shows its model, keeps the stored effort
/// on a pick, and clearing returns the stage to the reviewer fallback.
#[test]
fn a_configured_common_decision_model_shows_and_clears_to_the_reviewer_fallback() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_common_decision_model"),
        "no command test.bots_settings_common_decision_model"
    );
    app.frames(20);
    assert!(
        app.find("#settings-bots-decision-model >> \"Sonnet 5\"")
            .is_some(),
        "the configured common decision model is not shown: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-decision-model >> \"Reviewer fallback\"")
            .is_none(),
        "a configured common decision model still says reviewer fallback: {}",
        app.tree()
    );
    app.click("#settings-bots-decision-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-decision-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-decision-model >> .folded");
        app.frames(20);
    }
    pick(
        &mut app,
        "#settings-bots-decision-model",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_decision_model", 1),
        "the pick wrote nothing: {:?}",
        calls.borrow()
    );
    let picked = called(&calls, "models.set_decision_model");
    assert_eq!(picked[0]["harness"], "claude-code");
    assert_eq!(picked[0]["model"], "sonnet-5");
    assert_eq!(
        picked[0]["reasoning"], "high",
        "the effort the stored binding ran is kept when the picked model declares it: {:?}",
        picked[0]
    );
    app.click("#settings-bots-decision-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-decision-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-decision-model >> .folded");
        app.frames(20);
    }
    app.click("#settings-bots-decision-model-clear");
    assert!(
        waited(&mut app, &calls, "models.set_decision_model", 2),
        "the clear wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_decision_model");
    assert_eq!(wrote[1]["clear"], "true");
    assert!(
        wrote[1].get("harness").is_none()
            && wrote[1].get("model").is_none()
            && wrote[1].get("reasoning").is_none(),
        "a clear sent a model: {:?}",
        wrote[1]
    );
    assert!(
        app.find("#settings-bots-decision-model >> \"Reviewer fallback\"")
            .is_some(),
        "clearing the common decision model did not return to the fallback: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// The common Title Model picks and clears through the device-wide setting.
#[test]
fn the_common_title_model_picks_and_clears_through_its_shared_setting() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_common_title_model"),
        "no command test.bots_settings_common_title_model"
    );
    app.frames(20);
    assert!(
        app.find("#settings-bots-title-model >> \"Sonnet 5\"")
            .is_some(),
        "the configured common title model is not shown: {}",
        app.tree()
    );
    app.click("#settings-bots-title-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-title-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-title-model >> .folded");
        app.frames(20);
    }
    pick(
        &mut app,
        "#settings-bots-title-model",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_title_model", 1),
        "the pick wrote nothing: {:?}",
        calls.borrow()
    );
    let picked = called(&calls, "models.set_title_model");
    assert_eq!(picked[0]["harness"], "claude-code");
    assert_eq!(picked[0]["model"], "sonnet-5");
    assert_eq!(picked[0]["reasoning"], "high");
    app.click("#settings-bots-title-model >> role:button");
    app.frames(20);
    if app
        .find("#settings-bots-title-model >> .folded")
        .is_some()
    {
        app.click("#settings-bots-title-model >> .folded");
        app.frames(20);
    }
    app.click("#settings-bots-title-model-clear");
    assert!(
        waited(&mut app, &calls, "models.set_title_model", 2),
        "the clear wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_title_model");
    assert_eq!(wrote[1]["clear"], "true");
    assert!(
        wrote[1].get("harness").is_none()
            && wrote[1].get("model").is_none()
            && wrote[1].get("reasoning").is_none(),
        "a clear sent a model: {:?}",
        wrote[1]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_page_holds_this_device_s_thread_limits_and_a_step_writes_them() {
    let (mut app, calls) = page();
    // The device's defaults (issue #406, #453), each cap its own stepper: this
    // fixture's device names 6 open and nothing else, so the task cap reads its
    // built-in default.
    // There is no per-turn cap (issue #453): the row is gone, not disabled.
    assert!(
        app.find("#settings-bots-limits-per-turn").is_none(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-limits-open >> role:spinbutton")
            .is_some(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-limits-max-task >> role:spinbutton")
            .is_some(),
        "{}",
        app.tree()
    );
    let tree = app.tree();
    assert!(tree.contains("Thread limits"), "{tree}");
    // A step writes the whole setting: the value stepped, and the device's
    // others as the engine last answered them.
    app.click("#settings-bots-limits-open >> role:button ~\"Increase\"");
    app.frames(20);
    assert!(waited(&mut app, &calls, "settings.engine", 1), "no write");
    let asks = called(&calls, "settings.engine");
    let set = asks
        .iter()
        .find(|a| a["method"] == "SetThreadLimits")
        .unwrap_or_else(|| panic!("no write: {asks:?}"));
    assert_eq!(set["params"]["settings"]["openPerBot"], 7, "{set}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #999: the shared bot detail card in Settings → Bot carries the
/// per-bot Workflows switch. It reads the bot's row (off when disabled) and a
/// flip writes `SetBotDevelopmentWorkflow` with the bot and its new state.
#[test]
fn a_bot_s_development_workflow_switch_writes_the_bot_setting() {
    let (mut app, calls) = page();
    app.click("#settings-bots-toggle-Ada");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-group-workflows").is_some(),
        "the Workflows group is missing: {}",
        app.tree()
    );
    app.click("#panel-bot-info-group-workflows");
    app.frames(30);
    let switch = "#panel-bot-info-development-workflow >> role:switch";
    assert!(
        app.find(switch).is_some(),
        "the development workflow switch is missing: {}",
        app.tree()
    );
    app.click(switch);
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_development_workflow", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_development_workflow");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["enabled"], "false");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #999: a bot whose row has the development workflow off shows that in
/// the folded summary and the switch, and turning it on writes enabled true.
#[test]
fn a_bot_with_development_off_says_so_and_turns_it_on() {
    let (mut app, calls) = page();
    assert!(app.host.run_command("test.bots_settings_no_development"));
    app.frames(20);
    app.click("#settings-bots-toggle-Ada");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-group-workflows >> ~\"Development off\"").is_some(),
        "the folded summary does not say development is off: {}",
        app.tree()
    );
    app.click("#panel-bot-info-group-workflows");
    app.frames(30);
    app.click("#panel-bot-info-development-workflow >> role:switch");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_development_workflow", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_development_workflow");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["enabled"], "true");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// A bot living on another device picks its model from that device's
/// catalog, not the local machine's (and the local bot keeps its own).
#[test]
fn a_remote_bots_model_picker_reads_that_devices_catalog() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_remote_catalog"),
        "no command test.bots_settings_remote_catalog"
    );
    app.frames(20);
    app.click("#settings-bots-model-Kite");
    app.frames(20);
    if app.find("#settings-bots-model-Kite >> .folded").is_some() {
        app.click("#settings-bots-model-Kite >> .folded");
        app.frames(20);
    }
    app.click("#settings-bots-model-Kite >> role:tab \"Claude Code\"");
    app.frames(10);
    assert!(
        app.find("#settings-bots-model-Kite >> role:option ~\"Mini Opus\"")
            .is_some(),
        "Kite's picker did not offer its device's catalog: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-bots-model-Kite >> role:option ~\"Mini Only\"")
            .is_some(),
        "Kite's picker missed the second remote model: {}",
        app.tree()
    );
    pick(&mut app, "#settings-bots-model-Kite", "Claude Code", "Mini Opus");
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "the remote model pick was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Kite");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "mini-opus");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// The shared bot detail card's picker also reads the bot's own device
/// catalog when settings opens a bot that lives on another device.
#[test]
fn a_remote_bots_detail_picker_reads_that_devices_catalog() {
    let (mut app, _calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_remote_catalog"),
        "no command test.bots_settings_remote_catalog"
    );
    app.frames(20);
    app.click("#settings-bots-toggle-Kite");
    app.frames(30);
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    app.click("#panel-bot-info-model >> role:button");
    app.frames(20);
    if app.find("#panel-bot-info-model >> .folded").is_some() {
        app.click("#panel-bot-info-model >> .folded");
        app.frames(20);
    }
    app.click("#panel-bot-info-model >> role:tab \"Claude Code\"");
    app.frames(10);
    assert!(
        app.find("#panel-bot-info-model >> role:option ~\"Mini Opus\"")
            .is_some(),
        "Kite's detail picker did not offer its device's catalog: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}
