//! Settings → Models (issue #1081): the app-wide model settings every bot on
//! this device shares — the shared bot default, the Decision Model and the
//! Title Model — at the top of the page, and the preset recipes below it. The
//! page writes through the same device-wide calls the settings bot makes; the
//! host here notes each one. The rows come from `ui/models_settings_fixture.luau`.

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

/// The page's fixture, with the engine refusing the model writes when `refuse`
/// says so (the catalog check, from the page's side).
fn page_with(refuse: bool) -> (TestApp, Calls) {
    let path = ui_dir().join("models_settings_fixture.luau");
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        // The device's shared bot default starts unset: the row says Agent
        // default, and a write echoes what it stored — or, when it refuses,
        // says why by name and stores nothing.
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
        // The device-wide common Decision Model / Title Model: read and
        // written as one shared binding each, echoed back as stored.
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
            (
                "models.browser_decision_model",
                "models.set_browser_decision_model",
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
        // The preset recipes' save: noted and echoed, so the page reads back
        // what it wrote.
        let seen_presets = seen.clone();
        host.async_action("presets.list", |_| async {
            Ok(Value::from_json(r#"{"presets":[]}"#).unwrap_or(Value::Nil))
        });
        host.async_action("presets.update", move |arg: Value| {
            seen_presets
                .borrow_mut()
                .push(("presets.update".to_owned(), arg.to_json()));
            async move {
                if refuse {
                    return Err("the catalog offers no such model".to_owned());
                }
                Ok(Value::from_json(&arg.to_json()).unwrap_or(Value::Nil))
            }
        });
        host
    });
    app.ui.scene.borrow_mut().resize(1200., 1800.);
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    (app, calls)
}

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
    if app.find(&format!("{handle} >> .folded")).is_some() {
        app.click(&format!("{handle} >> .folded"));
        app.frames(20);
    }
}

/// Pick `model` on `agent`'s tab, in the panel of the row `handle` names.
fn pick(app: &mut TestApp, handle: &str, agent: &str, model: &str) {
    app.click(&format!("{handle} >> role:tab \"{agent}\""));
    app.frames(10);
    app.click(&format!("{handle} >> role:option ~\"{model}\""));
    app.frames(20);
}

#[test]
fn the_shared_model_settings_stand_above_the_presets() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    for handle in [
        "#settings-models-bot-default",
        "#settings-models-decision-model",
        "#settings-models-title-model",
    ] {
        assert!(
            app.find(&format!("{handle} >> role:button")).is_some(),
            "no picker at {handle}: {tree}"
        );
    }
    // The shared section reads before the preset cards, top to bottom.
    let shared = tree.find("For every bot").expect("the shared section");
    let recipes = tree.find("Presets").expect("the presets section");
    let default = tree.find("Default").expect("the Default preset card");
    assert!(
        shared < recipes && recipes < default,
        "the app-wide models do not stand above the presets: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #85/#1081: the shared bot default picks and clears through the
/// device-wide setting, shows what was stored, and leaves existing bots alone.
#[test]
fn the_shared_bot_default_picks_and_clears_through_its_own_setting() {
    let (mut app, calls) = page();
    assert!(
        app.find("#settings-models-bot-default >> \"Agent default\"")
            .is_some(),
        "the bot default's empty state is not what the agent decides: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-bot-default");
    pick(
        &mut app,
        "#settings-models-bot-default",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_bot_default", 1),
        "the bot default was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_bot_default");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(wrote[0].get("reasoning").is_none(), "{:?}", wrote[0]);
    assert!(app.host.run_command("test.models_settings_bot_default"));
    app.frames(20);
    assert!(
        app.find("#settings-models-bot-default >> \"Sonnet 5\"")
            .is_some(),
        "the row does not show the bot default: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-bot-default");
    app.click("#settings-models-bot-default-clear");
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

/// Issue #85/#1081: a pick the engine refuses is said out loud — naming what
/// it refused — and the row goes back to what is stored.
#[test]
fn a_refused_bot_default_is_said_and_the_picker_reverts() {
    let (mut app, calls) = page_with(true);
    open(&mut app, "#settings-models-bot-default");
    pick(
        &mut app,
        "#settings-models-bot-default",
        "Claude Code",
        "Sonnet 5",
    );
    assert!(
        waited(&mut app, &calls, "models.set_bot_default", 1),
        "the pick was not sent: {:?}",
        calls.borrow()
    );
    // (The refusal comes back off the frame and shows as a danger toast in
    // this fixture's root, naming what the engine said.)
    for _ in 0..60 {
        if app.find("role:alert").is_some() {
            break;
        }
        app.frames(2);
    }
    assert!(
        app.find("role:alert >> \"The bot default wasn't changed\"")
            .is_some(),
        "the refusal is not on screen: {}",
        app.tree()
    );
    assert!(
        app.find("role:alert >> \"the catalog offers no such model\"")
            .is_some(),
        "the refusal does not say what the engine said: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-models-bot-default >> \"Agent default\"")
            .is_some(),
        "the picker kept a default nothing stored: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #1001/#1081: the Decision Model and Title Model live in Settings →
/// Models' shared card, not inside any bot's own detail: a pick writes the
/// device-wide setting (no bot id) and no per-bot model action is touched.
#[test]
fn the_common_decision_and_title_models_pick_globally() {
    let (mut app, calls) = page();
    assert!(
        app.find("#settings-models-decision-model >> role:button")
            .is_some(),
        "no common Decision Model picker on the page: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-models-title-model >> role:button")
            .is_some(),
        "no common Title Model picker on the page: {}",
        app.tree()
    );
    // The unset common Decision Model says the reviewer fallback.
    assert!(
        app.find("#settings-models-decision-model >> \"Reviewer fallback\"")
            .is_some(),
        "the unset common decision model does not say the reviewer fallback: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-decision-model");
    pick(
        &mut app,
        "#settings-models-decision-model",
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
        app.find("#settings-models-decision-model >> \"Sonnet 5\"")
            .is_some(),
        "the common decision picker did not show the stored model: {}",
        app.tree()
    );

    open(&mut app, "#settings-models-title-model");
    pick(
        &mut app,
        "#settings-models-title-model",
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

/// Issue #1001/#1081: a configured common Decision Model shows its model,
/// keeps the stored effort on a pick, and clearing returns the stage to the
/// reviewer fallback.
#[test]
fn a_configured_common_decision_model_shows_and_clears_to_the_reviewer_fallback() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.models_settings_common_decision_model"),
        "no command test.models_settings_common_decision_model"
    );
    app.frames(20);
    assert!(
        app.find("#settings-models-decision-model >> \"Sonnet 5\"")
            .is_some(),
        "the configured common decision model is not shown: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-models-decision-model >> \"Reviewer fallback\"")
            .is_none(),
        "a configured common decision model still says reviewer fallback: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-decision-model");
    pick(
        &mut app,
        "#settings-models-decision-model",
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
    open(&mut app, "#settings-models-decision-model");
    app.click("#settings-models-decision-model-clear");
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
        app.find("#settings-models-decision-model >> \"Reviewer fallback\"")
            .is_some(),
        "clearing the common decision model did not return to the fallback: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #1001/#1081: the common Title Model picks and clears through the
/// device-wide setting.
#[test]
fn the_common_title_model_picks_and_clears_through_its_shared_setting() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.models_settings_common_title_model"),
        "no command test.models_settings_common_title_model"
    );
    app.frames(20);
    assert!(
        app.find("#settings-models-title-model >> \"Sonnet 5\"")
            .is_some(),
        "the configured common title model is not shown: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-title-model");
    pick(
        &mut app,
        "#settings-models-title-model",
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
    open(&mut app, "#settings-models-title-model");
    app.click("#settings-models-title-model-clear");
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

/// The Browser Decision Model is opt-in (Off by default), lives under Settings
/// → Models beside the other app-wide models, offers only Decision Model rows,
/// writes the device-wide setting with the provider model it picked, and
/// clears back to Off.
#[test]
fn the_browser_decision_model_picker_is_off_by_default_and_picks_a_decision_model() {
    let (mut app, calls) = page();
    assert!(
        app.find("#settings-models-browser-decision-model >> role:button")
            .is_some(),
        "no Browser Decision Model picker on the page: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-models-browser-decision-model >> \"Off\"")
            .is_some(),
        "the browser decision model does not default to Off: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-browser-decision-model");
    // Only Decision Model rows are offered: the standard Claude/pi models are
    // not in this picker.
    assert!(
        app.find("#settings-models-browser-decision-model >> role:tab \"Claude Code\"")
            .is_none(),
        "the browser picker offered a standard conversation agent: {}",
        app.tree()
    );
    pick(
        &mut app,
        "#settings-models-browser-decision-model",
        "Decision Model",
        "Gemini Decision 2",
    );
    assert!(
        waited(&mut app, &calls, "models.set_browser_decision_model", 1),
        "the browser decision pick wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_browser_decision_model");
    assert_eq!(wrote[0]["harness"], "gemini-decision");
    assert_eq!(wrote[0]["model"], "gemini-decision-2");
    assert!(
        wrote[0].get("bot").is_none(),
        "a browser decision pick named a bot: {:?}",
        wrote[0]
    );
    assert!(
        app.find("#settings-models-browser-decision-model >> \"Gemini Decision 2\"")
            .is_some(),
        "the picker did not show the stored browser model: {}",
        app.tree()
    );
    assert!(
        app.host.run_command("test.models_settings_browser_decision_model"),
        "no command test.models_settings_browser_decision_model"
    );
    app.frames(20);
    assert!(
        app.find("#settings-models-browser-decision-model >> \"Jev (jev-latest)\"")
            .is_some(),
        "the configured browser decision model is not shown: {}",
        app.tree()
    );
    open(&mut app, "#settings-models-browser-decision-model");
    app.click("#settings-models-browser-decision-model-clear");
    assert!(
        waited(&mut app, &calls, "models.set_browser_decision_model", 2),
        "clearing the browser decision model wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set_browser_decision_model");
    assert_eq!(wrote[1]["clear"], "true");
    assert!(
        app.find("#settings-models-browser-decision-model >> \"Off\"")
            .is_some(),
        "clearing the browser decision model did not return to Off: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #1180: Models selects which device's catalog it edits. Picking the
/// remote Mac mini shows that device's harnesses/models and saves the preset
/// through that device (`targetDeviceId` in the write), so a model only it
/// has (Pi) saves without this Mac's binary check refusing it.
#[test]
fn choosing_another_device_reads_its_catalog_and_targets_its_preset_save() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.models_settings_remote_catalog"),
        "no command test.models_settings_remote_catalog"
    );
    app.frames(20);
    app.click(r#"role:button "Device""#);
    app.frames(20);
    app.click(r#"role:menuitem "Mac mini""#);
    app.frames(30);

    // The Default preset's model picker now offers the remote catalog's Pi
    // model, and saving the recipe names that device as the target.
    open(&mut app, "#settings-preset-model-default");
    app.click(r#"#settings-preset-model-default >> role:tab "Pi""#);
    app.frames(10);
    assert!(
        app.find(r#"#settings-preset-model-default >> role:option ~"Remote Plan""#)
            .is_some(),
        "the preset picker did not offer the remote catalog: {}",
        app.tree()
    );
    app.click(r#"#settings-preset-model-default >> role:option ~"Remote Plan""#);
    app.frames(20);
    app.click("#settings-preset-save-default");
    assert!(
        waited(&mut app, &calls, "presets.update", 1),
        "saving the Default preset wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "presets.update");
    let row = wrote.last().expect("preset write");
    assert_eq!(row["targetDeviceId"], "mini", "{row:?}");
    assert_eq!(row["backend"]["harness"], "pi", "{row:?}");
    assert_eq!(row["backend"]["model"], "remote-plan", "{row:?}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #1081: the Default preset is editable in place and is what a new bot
/// is born from — no Duplicate-first step, and no way to delete it.
#[test]
fn the_default_preset_is_editable_in_place_and_cannot_be_deleted() {
    let (mut app, calls) = page();
    assert!(
        app.find("#settings-preset-editor-default").is_some(),
        "the Default preset has no editor: {}",
        app.tree()
    );
    assert!(
        app.find("#settings-preset-delete-default").is_none(),
        "the Default preset can be deleted: {}",
        app.tree()
    );
    // Save its model: one presets.update naming the Default preset.
    app.fill(
        "#settings-preset-name-default >> role:textbox",
        "Default",
    );
    app.click("#settings-preset-save-default");
    assert!(
        waited(&mut app, &calls, "presets.update", 1),
        "saving the Default preset wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "presets.update");
    assert_eq!(wrote[0]["preset"], "default", "{:?}", wrote[0]);
    assert!(app.error().is_none(), "{:?}", app.error());
}
