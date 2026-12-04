//! Settings → Subbots (issue #241, ADR 0046 §5): the identities a bot's threads
//! run as, beside Bots and never people's correspondents. The page writes
//! through the same calls the settings bot makes (`CreateSubbot`,
//! `ConfigureSubbot`, `SetSubbotDone`); the host here notes each one and
//! answers the rows it keeps, so a write's landing reads as the page would.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// The rows `subbots.list` answers with after a write landed: the fixture's
/// four, as the engine serialises them — each bot's `worker` first, then the
/// identities with rows of their own.
const ROWS: &str = r#"{"subbots":[
    {"id":"Ada:worker","name":"worker","scope":"own","ownerBotId":"Ada","deviceId":"mac","model":{"inheritParent":true},"memory":"inherit","readOnly":false},
    {"id":"s1","name":"implementer","scope":"shared","deviceId":"mac","model":{"inheritParent":true},"memory":"own","readOnly":true},
    {"id":"s2","name":"Umi's reviewer","scope":"own","ownerBotId":"Umi","deviceId":"mac","model":{"inheritParent":false,"binding":{"harness":"pi","model":"plan"}},"memory":"inherit","readOnly":true},
    {"id":"s3","name":"draft","scope":"shared","deviceId":"mac","model":{"inheritParent":true},"memory":"off","readOnly":false,"doneAt":"2026-12-01T00:00:00Z"}
]}"#;

/// What the host was asked: the action's name and its arguments, in order.
type Calls = Rc<RefCell<Vec<(String, String)>>>;

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn page() -> (TestApp, Calls) {
    let path = ui_dir().join("subbots_settings_fixture.luau");
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        let rows = Value::from_json(ROWS).unwrap();
        host.async_action("subbots.list", move |_| {
            let answer = rows.clone();
            async move { Ok(answer) }
        });
        // Every write is noted; the engine's answer is the row it wrote.
        for name in ["subbots.create", "subbots.configure", "subbots.done"] {
            let seen = seen.clone();
            host.async_action(name, move |arg: Value| {
                seen.borrow_mut().push((name.to_owned(), arg.to_json()));
                async move { Ok(Value::Nil) }
            });
        }
        // (Nothing here asks for the roles a template names: that is the bot's
        // pane (ui/tests/bot_pane_roles.test.luau), not this page.)
        host
    });
    // (Tall enough for three rows of five settings and the form under them: the
    // page is one scroller, and a control under the fold cannot be clicked.)
    app.ui.scene.borrow_mut().resize(1100., 2600.);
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

/// Open a row's model picker: the composer's own (ds.ModelSetting), so a picker
/// showing a model opens folded onto it and is opened out to pick another.
fn open(app: &mut TestApp, handle: &str) {
    // (The row's box wraps the chip: the chip's own button is what opens.)
    app.click(&format!("{handle} >> role:button"));
    app.frames(20);
    if app.find(&format!("{handle} >> .folded")).is_some() {
        app.click(&format!("{handle} >> .folded"));
        app.frames(20);
    }
}

#[test]
fn the_page_lists_every_subbot_and_says_what_it_is() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    // The account's subbots, the retired one included (kept as reference).
    assert!(tree.contains("implementer"), "{tree}");
    assert!(tree.contains("Umi's reviewer"), "{tree}");
    assert!(tree.contains("draft"), "{tree}");
    // Whose each is, and what each runs.
    assert!(tree.contains("Every bot \u{00b7} Follows the bot's model"), "the shared one: {tree}");
    assert!(tree.contains("Umi \u{00b7} pi/plan"), "Umi's own, and the model it runs: {tree}");
    // The one thing every row says: it is not someone you message.
    assert!(tree.contains("Never talks to you"), "{tree}");
    assert!(tree.contains("1 retired"), "the retired row is called out: {tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Every bot's `worker` is first among the rows, said to be the default, and
/// given only what the engine allows (issue #307): its model and read-only
/// capability, never its name, its memory, or the way to retire it.
#[test]
fn the_worker_is_first_and_says_it_is_the_default() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    assert!(tree.contains("worker"), "{tree}");
    assert!(
        tree.contains("The default: a thread that names no subbot runs it"),
        "the worker says what it is: {tree}"
    );
    assert!(tree.contains("Default"), "the worker is marked the default: {tree}");
    // It stands above the identity rows it answers for.
    let worker = app.bounds("#settings-subbots-model-Ada:worker");
    let shared = app.bounds("#settings-subbots-model-s1");
    assert!(worker.y < shared.y, "the worker is first: {worker:?} vs {shared:?}");
    // What the engine would refuse is not offered: no retire, no memory pick,
    // no name field — said instead of a control that would fail.
    assert!(app.find("#settings-subbots-done-Ada:worker").is_none(), "no retire: {tree}");
    assert!(
        app.find("#settings-subbots-cannot-retire-Ada:worker").is_some(),
        "it says it cannot be retired: {tree}"
    );
    assert!(tree.contains("Can't be retired"), "{tree}");
    assert!(
        app.find("#settings-subbots-memory-Ada:worker").is_some(),
        "the memory says whose it is: {tree}"
    );
    assert!(
        tree.contains("The bot's \u{2014} the worker shares its bot's memory."),
        "the memory says whose it is: {tree}"
    );
    assert!(
        tree.contains("worker \u{2014} the name is reserved"),
        "the name is said, not offered: {tree}"
    );
    // Its model and read-only capability are the person's to set.
    let (mut app2, calls) = page();
    app2.click("#settings-subbots-read-only-Ada:worker >> role:switch");
    app2.frames(20);
    assert!(
        waited(&mut app2, &calls, "subbots.configure", 1),
        "the worker's capability was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "Ada:worker");
    assert_eq!(wrote[0]["readOnly"], "true");
    open(&mut app2, "#settings-subbots-model-Ada:worker");
    app2.click("#settings-subbots-model-Ada:worker >> role:tab \"Claude Code\"");
    app2.frames(10);
    app2.click("#settings-subbots-model-Ada:worker >> role:option ~\"Sonnet 5\"");
    app2.frames(20);
    assert!(
        waited(&mut app2, &calls, "subbots.configure", 2),
        "the worker's model was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[1]["subbot"], "Ada:worker");
    assert_eq!(wrote[1]["model"], "sonnet-5");
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(app2.error().is_none(), "{:?}", app2.error());
}

#[test]
fn a_row_s_controls_are_the_subbot_s_own() {
    let (mut app, calls) = page();
    // The read-only capability: a switch, whose flip is written.
    app.click("#settings-subbots-read-only-s1 >> role:switch");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "subbots.configure", 1),
        "the capability was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "s1");
    assert_eq!(wrote[0]["readOnly"], "false");
    // Its memory: the choices are the bot's, its own, or none, and a pick is
    // written as the policy's own name.
    app.click("#settings-subbots-memory-s1");
    app.frames(20);
    app.click("#settings-subbots-memory-s1 >> role:menuitem ~\"Its own\"");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "subbots.configure", 2),
        "the memory was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[1]["subbot"], "s1");
    assert_eq!(wrote[1]["memory"], "own");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_row_s_model_is_picked_or_left_to_follow_the_bot() {
    let (mut app, calls) = page();
    // Umi's own reviewer follows a model of its own: picking another writes the
    // agent with it, and only the model's declared id (the picker's value is
    // `<agent>/<id>`).
    open(&mut app, "#settings-subbots-model-s2");
    app.click("#settings-subbots-model-s2 >> role:tab \"Claude Code\"");
    app.frames(10);
    app.click("#settings-subbots-model-s2 >> role:option ~\"Sonnet 5\"");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "subbots.configure", 1),
        "the model was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "s2");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert_eq!(wrote[0]["modelInherit"], "false");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_retired_subbot_is_restored_and_a_live_one_retired() {
    let (mut app, calls) = page();
    app.click("#settings-subbots-done-s1");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.done", 1), "not retired: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.done");
    assert_eq!(wrote[0]["subbot"], "s1");
    assert_eq!(wrote[0]["done"], "true");
    // The retired row's button is the way back (the fixture's rows stay as they
    // are, so this reads the row the page was seeded with).
    app.click("#settings-subbots-done-s3");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.done", 2), "not restored: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.done");
    assert_eq!(wrote[1]["subbot"], "s3");
    assert_eq!(wrote[1]["done"], "false");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_name_is_changed_in_place_and_a_new_subbot_is_made_from_the_form() {
    let (mut app, calls) = page();
    // A rename is written only when it differs from the row's own name.
    app.fill("#settings-subbots-name-s3 >> role:textbox", "draft two");
    app.frames(10);
    app.click("#settings-subbots-name-save-s3");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.configure", 1), "not renamed: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "s3");
    assert_eq!(wrote[0]["name"], "draft two");
    // The form makes one of the account's: a name, whose it is (every bot's,
    // while nobody is picked), and the capability it starts with.
    app.fill("#settings-subbots-add-name >> role:textbox", "watcher");
    app.frames(10);
    app.click("#settings-subbots-add");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.create", 1), "not made: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.create");
    assert_eq!(wrote[0]["name"], "watcher");
    assert_eq!(wrote[0]["scope"], "shared");
    assert!(wrote[0].get("bot").is_none(), "a shared subbot has no owner: {:?}", wrote[0]);
    assert_eq!(wrote[0]["readOnly"], "true");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn with_no_subbots_the_page_says_so_and_offers_the_form() {
    let (mut app, _calls) = page();
    assert!(app.host.run_command("test.subbots_settings_none"), "no command test.subbots_settings_none");
    app.frames(20);
    let tree = app.tree();
    assert!(tree.contains("No subbots yet"), "{tree}");
    assert!(app.find("#settings-subbots-add").is_some(), "the form stands: {tree}");
    assert!(!tree.contains("1 retired"), "nothing is retired: {tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}
