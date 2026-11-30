//! Settings → Bots (issue #37, ADR 0022): every bot on one page — the model
//! its own turns run — and the model registry's purpose labels, which its
//! threads may be started on — with a selection that retunes several bots at
//! once. The page writes through the same calls the composer's picker and the
//! settings bot make (`SetBotBinding`, `SetModelRegistryEntry`,
//! `DeleteModelRegistryEntry`); the host here notes each one.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// The entries `models.list` answers with: the fixture's two, as the engine
/// serialises them.
const ENTRIES: &str = r#"{"entries":[
    {"id":"m1","label":"implementation","harness":"claude-code","model":"opus-4.5","reasoning":"high"},
    {"id":"m2","label":"review","botId":"Umi","harness":"pi"}
]}"#;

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
        let listed = Value::from_json(ENTRIES).unwrap();
        host.async_action("models.list", move |_| {
            let answer = listed.clone();
            async move { Ok(answer) }
        });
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
        for name in [
            "models.set",
            "models.remove",
            "sessions.set_bot_binding",
            "sessions.rename_bot",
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
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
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
    let app = TestApp::new(|runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("shell_fixture.luau"));
        host.async_action("models.list", |_| {
            let answer = Value::from_json(ENTRIES).unwrap();
            async move { Ok(answer) }
        });
        host
    });
    app.ui.scene.borrow_mut().resize(1200., 900.);
    app.frames(30);
    assert!(app.error().is_none(), "the shell errored: {:?}", app.error());
    app
}

#[test]
fn settings_lists_the_bots_page_and_it_opens_over_every_bot() {
    let mut app = shell();
    assert!(app.host.run_command("fixture.bots"), "no command fixture.bots");
    assert!(app.host.run_command("shell.settings"), "no command shell.settings");
    app.frames(10);
    app.click("#settings-nav >> \"Bots\"");
    app.frames(30);
    let tree = app.tree();
    // The page, beside the other settings pages, over every bot at once.
    assert!(tree.contains("Every bot this profile knows"), "{tree}");
    assert!(tree.contains("Sora") && tree.contains("Umi"), "{tree}");
    // The registry's labels, and whose each is (the tree is cut short before
    // the page's second section, so the rows are found, not read).
    assert!(
        app.find("role:button \"Delete implementation\"").is_some(),
        "the shared purpose is not listed: {}",
        app.tree()
    );
    assert!(
        app.find("role:button \"Delete review\"").is_some(),
        "Umi's own purpose is not listed: {}",
        app.tree()
    );
    assert!(
        app.find("#setting-thread_models >> \"Every bot\"").is_some(),
        "the shared entry's scope: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn every_bot_stands_with_the_model_it_runs() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    // Every bot this profile knows, here and on another device.
    assert!(tree.contains("Ada") && tree.contains("Umi") && tree.contains("Kite"), "{tree}");
    assert!(tree.contains("@ada"), "{tree}");
    assert!(tree.contains("@kite") && tree.contains("Mac mini"), "where a bot away from here runs: {tree}");
    // Its own model, in its row's picker: Ada's pinned, Umi's and Kite's not.
    assert!(tree.contains("Opus 4.5"), "{tree}");
    assert!(tree.contains("Agent default"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_bot_s_row_names_the_thread_models_it_may_be_started_on() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    let row = |handle: &str| -> String { tree.lines().find(|l| l.contains(handle)).unwrap_or_default().to_owned() };
    // The shared purpose is every bot's; Umi's own is Umi's alone.
    assert!(row("@ada").contains("implementation"), "Ada's row: {:?}", row("@ada"));
    assert!(!row("@ada").contains("review"), "another bot's own purpose is not Ada's: {:?}", row("@ada"));
    assert!(row("@umi").contains("review"), "Umi's row: {:?}", row("@umi"));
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
    assert!(waited(&mut app, &calls, "sessions.set_bot_binding", 1), "nothing was written: {:?}", calls.borrow());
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
    // The trail picker is idle: the placeholder, not a model it would claim
    // for the bots ("Agent default" is a real choice of its own).
    assert!(app.tree().contains("Model for the selected"), "{}", app.tree());
    app.click("#settings-bots-bulk");
    app.frames(20);
    // Pi's model: the pick takes Pi with it for both, and Ada's effort (High,
    // which Plan does not declare) is let go rather than refused.
    pick(&mut app, "#settings-bots-bulk", "Pi", "Plan");
    app.frames(20);
    assert!(waited(&mut app, &calls, "sessions.set_bot_binding", 2), "not both: {:?}", calls.borrow());
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "pi");
    assert_eq!(wrote[0]["model"], "plan");
    assert!(wrote[0].get("reasoning").is_none(), "an effort Plan does not declare is let go: {:?}", wrote[0]);
    assert_eq!(wrote[1]["bot"], "Umi");
    assert_eq!(wrote[1]["harness"], "pi");
    assert_eq!(wrote[1]["model"], "plan");
    // (Kite was not selected: it keeps what it runs.)
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_purpose_label_is_deleted_from_where_it_is_listed() {
    let (mut app, calls) = page();
    app.click("#settings-bots-remove-m2");
    app.frames(20);
    assert!(waited(&mut app, &calls, "models.remove", 1), "nothing was removed: {:?}", calls.borrow());
    let removed = called(&calls, "models.remove");
    // With its scope: the engine must not have to guess whose entry it was.
    assert_eq!(removed[0]["entry"], "m2");
    assert_eq!(removed[0]["bot"], "Umi");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_purpose_label_is_added_from_the_page() {
    let (mut app, calls) = page();
    app.fill("role:textbox \"Purpose\"", "review");
    app.frames(10);
    assert!(app.tree().contains("review"), "the field holds what was typed: {}", app.tree());
    app.click("#settings-bots-add-model");
    app.frames(20);
    pick(&mut app, "#settings-bots-add-model", "Claude Code", "Sonnet 5");
    app.frames(10);
    app.click("#settings-bots-add-scope");
    app.frames(20);
    // (The option's role: the bots table has a "Kite" of its own.)
    app.click("role:menuitem \"Kite\"");
    app.frames(10);
    app.click("#settings-bots-add");
    app.frames(20);
    let wait = waited(&mut app, &calls, "models.set", 1);
    assert!(wait, "nothing was added: {:?}\n{}", calls.borrow(), app.tree());
    let wrote = called(&calls, "models.set");
    assert_eq!(wrote[0]["label"], "review");
    assert_eq!(wrote[0]["botId"], "Kite");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #78: the **Default** thread model stands on the page before any
/// purpose label exists — it is the fallback a person sets first — with a row
/// for the shared default and one per bot, so both scopes are reachable.
#[test]
fn the_default_thread_model_stands_before_any_purpose_label() {
    let (mut app, _calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_no_entries"),
        "no command test.bots_settings_no_entries"
    );
    app.frames(20);
    let tree = app.tree();
    assert!(tree.contains("Default thread model"), "{tree}");
    // The purposes are gone (the placeholder of the add form's label field is
    // not one); the default's rows are not.
    assert!(
        app.find("#setting-thread_models >> \"Nothing here yet.\"").is_some(),
        "an emptied registry still lists a purpose: {tree}"
    );
    assert!(
        app.find("#setting-defaults >> \"Thread default model\"").is_some(),
        "the shared default's row is not here: {tree}"
    );
    assert!(
        app.find("#setting-default >> \"Every bot\"").is_some(),
        "the every-bot row is not in the section: {tree}"
    );
    for id in [
        "#settings-bots-default-shared",
        "#settings-bots-default-thread",
        "#settings-bots-default-Ada",
        "#settings-bots-default-Umi",
        "#settings-bots-default-Kite",
    ] {
        assert!(app.find(id).is_some(), "{id} is missing: {tree}");
    }
    // Each row says what answers when nothing is set: the bot's own model.
    assert!(tree.contains("No default anywhere"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #78: the default is configured for every bot at once and for one
/// bot's own scope — the shared entry has no `botId`, the bot's own does, and
/// the bot's own wins over the shared one when a spawn resolves.
#[test]
fn the_default_is_set_for_every_bot_and_for_one_bot() {
    let (mut app, calls) = page();
    open(&mut app, "#settings-bots-default-shared");
    pick(&mut app, "#settings-bots-default-shared", "Claude Code", "Sonnet 5");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.set", 1),
        "nothing was written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set");
    assert_eq!(wrote[0]["label"], "default");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(
        wrote[0].get("botId").is_none(),
        "the shared default has no bot: {:?}",
        wrote[0]
    );

    open(&mut app, "#settings-bots-default-Umi");
    pick(&mut app, "#settings-bots-default-Umi", "Pi", "Plan");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.set", 2),
        "Umi's own default was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "models.set");
    assert_eq!(wrote[1]["label"], "default");
    assert_eq!(wrote[1]["botId"], "Umi");
    assert_eq!(wrote[1]["harness"], "pi");
    assert_eq!(wrote[1]["model"], "plan");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #85: the **Defaults** card stands at the top of the page, above every
/// bot, holding both device-wide defaults — the shared bot default an unpinned
/// bot runs, and the thread default an unnamed spawn falls back to — each with
/// its own call, and each showing "nothing set" as the state it is.
#[test]
fn the_defaults_card_holds_the_bot_and_the_thread_defaults() {
    let (mut app, calls) = page();
    let tree = app.tree();
    assert!(tree.contains("Defaults"), "{tree}");
    // The card is above the bots: it is what "not pinned" means, so it is read
    // before any bot's row.
    let card = tree.find("Defaults").expect("the card");
    let table = tree.find("All bots").expect("the bots table");
    assert!(card < table, "the defaults card is not above the bots: {tree}");

    // Both pickers, in the device's empty state.
    assert!(
        app.find("#settings-bots-default-bot >> \"Agent default\"").is_some(),
        "the bot default's empty state is not what the agent decides: {tree}"
    );
    assert!(
        app.find("#settings-bots-default-thread >> \"Not set\"").is_some(),
        "the thread default's empty state is not 'not set': {tree}"
    );

    // The bot picker writes the shared bot default — its model and agent, and
    // no reasoning unless one was picked.
    open(&mut app, "#settings-bots-default-bot");
    pick(&mut app, "#settings-bots-default-bot", "Claude Code", "Sonnet 5");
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
        app.find("#settings-bots-default-bot >> \"Sonnet 5\"").is_some(),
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
    pick(&mut app, "#settings-bots-default-bot", "Claude Code", "Sonnet 5");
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
        app.find("#settings-bots-default-bot >> \"Agent default\"").is_some(),
        "the picker kept a default nothing stored: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #78: each default row says which entry answers its bot — Umi's own
/// wins, the others inherit the shared one — and a bot that only inherits does
/// not pretend the shared entry is its own to clear.
#[test]
fn a_default_row_says_whether_it_is_the_bot_s_own_or_the_shared_one() {
    let (mut app, _calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_defaults"),
        "no command test.bots_settings_defaults"
    );
    app.frames(20);
    let tree = app.tree();
    assert!(
        tree.contains("This bot's own default"),
        "Umi's own default is not described: {tree}"
    );
    assert!(
        tree.contains("Inherits the shared default (sonnet-5)"),
        "the shared default is not inherited in words: {tree}"
    );
    assert_eq!(
        app.find("#settings-bots-default-Umi >> \"Plan\"").is_some(),
        true,
        "Umi's own default is not in its picker: {tree}"
    );
    assert_eq!(
        app.find("#settings-bots-default-Ada >> \"Not set\"").is_some(),
        true,
        "Ada's picker shows the shared entry as its own: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #78: "Not set" removes the entry that row owns — the bot's own, with
/// its scope, and the shared one on the every-bot row with no bot at all. A row
/// that only inherits has nothing of its own to clear.
#[test]
fn a_bot_s_own_default_is_cleared_from_its_row() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_defaults"),
        "no command test.bots_settings_defaults"
    );
    app.frames(20);
    // Ada inherits the shared default; clearing her row is not clearing it.
    open(&mut app, "#settings-bots-default-Ada");
    app.click("#settings-bots-default-Ada-clear");
    app.frames(20);
    assert!(
        called(&calls, "models.remove").is_empty(),
        "an inherited default was removed from a bot that has none: {:?}",
        calls.borrow()
    );

    open(&mut app, "#settings-bots-default-Umi");
    app.click("#settings-bots-default-Umi-clear");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.remove", 1),
        "Umi's own default was not cleared: {:?}",
        calls.borrow()
    );
    let removed = called(&calls, "models.remove");
    assert_eq!(removed[0]["entry"], "m4");
    assert_eq!(removed[0]["bot"], "Umi");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #78: the every-bot row clears the shared default, and names no bot
/// doing it (every bot inherits it; none owns it).
#[test]
fn the_shared_default_is_cleared_from_the_every_bot_row() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_defaults"),
        "no command test.bots_settings_defaults"
    );
    app.frames(20);
    open(&mut app, "#settings-bots-default-shared");
    app.click("#settings-bots-default-shared-clear");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.remove", 1),
        "the shared default was not cleared: {:?}",
        calls.borrow()
    );
    let removed = called(&calls, "models.remove");
    assert_eq!(removed[0]["entry"], "m3");
    assert!(
        removed[0].get("bot").is_none(),
        "the shared entry must be removed without a bot: {:?}",
        removed[0]
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #85 AC 3 / AC 6: the card's thread picker and the **Thread models**
/// section's every-bot row are two doors onto one entry — the registry's shared
/// `default` — so what one shows the other shows, and clearing it through the
/// table's row leaves the card saying there is none. One storage, two doors.
#[test]
fn the_card_and_the_every_bot_row_show_the_one_shared_default() {
    let (mut app, calls) = page();
    assert!(
        app.host.run_command("test.bots_settings_defaults"),
        "no command test.bots_settings_defaults"
    );
    app.frames(20);

    // The seeded shared default answers both doors, not a copy of it.
    for id in ["#settings-bots-default-thread", "#settings-bots-default-shared"] {
        assert!(
            app.find(&format!("{id} >> \"Sonnet 5\"")).is_some(),
            "{id} does not show the shared default: {}",
            app.tree()
        );
    }

    // Clearing it from the table's row clears the entry the card reads: after
    // the remove, both doors say there is none.
    open(&mut app, "#settings-bots-default-shared");
    app.click("#settings-bots-default-shared-clear");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "models.remove", 1),
        "the shared default was not cleared: {:?}",
        calls.borrow()
    );
    app.frames(20);
    for id in ["#settings-bots-default-thread", "#settings-bots-default-shared"] {
        assert!(
            app.find(&format!("{id} >> \"Not set\"")).is_some(),
            "{id} still shows a default nothing stored: {}",
            app.tree()
        );
    }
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
        app.find("#settings-bots-model-Ada >> \"DeepSeek V4.1 Flash\"").is_some(),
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
    pick(&mut app, "#settings-bots-model-Ada", "Pi", "DeepSeek V4.1 Flash");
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
    pick(&mut app, "#settings-bots-model-Ada", "Claude Code", "Sonnet 5");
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
            app.find(&format!("#settings-bots-model-Ada >> {option:?}")).is_none(),
            "the model's option {option:?} is offered where a pick cannot be stored: {}",
            app.tree()
        );
    }
    // (What a binding does keep — the model and the reasoning it runs — is
    // there: the picker opens its panel, and a pick writes the reasoning too.)
    assert!(
        app.find("#settings-bots-model-Ada >> role:dialog").is_some(),
        "the picker did not open: {}",
        app.tree()
    );
    pick(&mut app, "#settings-bots-model-Ada", "Claude Code", "Sonnet 5");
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
        app.find("#settings-bots-bulk >> \"Model for the selected\"").is_some(),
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
