//! Settings → Subbots (issue #241, ADR 0046 §5): the identities a bot's threads
//! run as, beside Bots and never people's correspondents. The page writes
//! through the same calls the settings bot makes (`CreateSubbot`,
//! `ConfigureSubbot`, `SetSubbotDone`); the host here notes each one and
//! answers the rows it keeps, so a write's landing reads as the page would.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// The rows `subbots.list` answers with after a write landed: the fixture's
/// three, as the engine serialises them — the identities with rows of their
/// own. A `worker` is not here: the account's list holds no worker (issue
/// #316), and a bot's own listing is the bot pane's.
const ROWS: &str = r#"{"subbots":[
    {"id":"s1","name":"implementer","description":"Builds the change and runs the tests.","scope":"shared","deviceId":"mac","model":{"inheritParent":true},"memory":"own","readOnly":true},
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
    // (Tall enough for three rows of six settings and the form under them: the
    // page is one scroller, and a control under the fold cannot be clicked.)
    app.ui.scene.borrow_mut().resize(1100., 3000.);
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

/// Wait for a `name` call about `subbot` to land: a control may answer one
/// gesture with the same write twice (a field's commit and the button's click),
/// so a test that means one row's write counts by the row, not by the call.
fn waited_for(app: &mut TestApp, calls: &Calls, name: &str, subbot: &str) -> bool {
    app.wait_until(|_| {
        called(calls, name)
            .iter()
            .any(|args| args["subbot"] == serde_json::json!(subbot))
    })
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
    // What it is for (issue #452), then whose it is, and what each runs.
    assert!(
        tree.contains("Builds the change and runs the tests. \u{00b7} Every bot"),
        "the described one: {tree}"
    );
    // Whose each is, and what each runs.
    assert!(tree.contains("Every bot \u{00b7} Follows the bot's model"), "the shared one: {tree}");
    assert!(tree.contains("Umi \u{00b7} pi/plan"), "Umi's own, and the model it runs: {tree}");
    // The one thing every row says: it is not someone you message.
    assert!(tree.contains("Never talks to you"), "{tree}");
    assert!(tree.contains("1 retired"), "the retired row is called out: {tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Every bot's `worker` is that bot's own identity, read in the bot's own pane
/// (#316): the account's list holds the subbots people made, and nothing of a
/// worker — not its row, not the words only it needed, not a control that would
/// offer what the engine refuses for one.
#[test]
fn the_page_holds_the_subbots_people_made_and_no_worker() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    assert!(!tree.contains("Can't be retired"), "no worker's card: {tree}");
    assert!(!tree.contains("Default"), "no worker's badge: {tree}");
    assert!(
        !tree.contains("The bot's \u{2014} the worker shares its bot's memory."),
        "no worker's memory line: {tree}"
    );
    assert!(app.find("#settings-subbots-model-Ada:worker").is_none(), "no worker row: {tree}");
    assert!(app.find("#settings-subbots-cannot-retire-Ada:worker").is_none(), "{tree}");
    assert!(app.find("#settings-subbots-read-only-Ada:worker").is_none(), "{tree}");
    assert!(app.find("#settings-subbots-done-Ada:worker").is_none(), "{tree}");
    // What a person made is all that stands: the fixture's three.
    assert!(app.find("#settings-subbots-model-s1").is_some(), "{tree}");
    assert!(app.find("#settings-subbots-model-s2").is_some(), "{tree}");
    assert!(app.find("#settings-subbots-model-s3").is_some(), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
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

/// What a subbot is for is edited in place (issue #452): the row's description
/// field writes what the person left in it, and an emptied field takes the
/// description away rather than keeping the old one.
#[test]
fn a_subbot_s_description_is_written_in_place_and_can_be_emptied() {
    let (mut app, calls) = page();
    assert!(app.find("#settings-subbots-description-s1").is_some(), "{:?}", app.tree());
    // A described row: the field holds the row's description, and changing it
    // writes the sentence.
    assert!(
        app.tree().contains("Builds the change and runs the tests."),
        "{:?}",
        app.tree()
    );
    app.fill("#settings-subbots-description-s1 >> role:textbox", "Reviews the tests, not the code.");
    app.frames(10);
    app.click("#settings-subbots-description-save-s1");
    app.frames(20);
    assert!(
        waited_for(&mut app, &calls, "subbots.configure", "s1"),
        "the description was not written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "s1");
    assert_eq!(wrote[0]["description"], "Reviews the tests, not the code.");
    assert!(wrote[0].get("clearDescription").is_none(), "{:?}", wrote[0]);

    // Emptied, it is taken away: the field writes `clearDescription` rather
    // than an empty description the engine would refuse to read as anything.
    app.fill("#settings-subbots-description-s1 >> role:textbox", "");
    app.frames(10);
    app.click("#settings-subbots-description-save-s1");
    app.frames(20);
    let cleared = app.wait_until(|_| {
        called(&calls, "subbots.configure").iter().any(|args| {
            args["subbot"] == serde_json::json!("s1")
                && args["clearDescription"] == serde_json::json!("true")
        })
    });
    assert!(cleared, "the description was not cleared: {:?}", calls.borrow());

    // An undescribed row's field starts empty, and putting something in it
    // writes a description.
    app.fill("#settings-subbots-description-s3 >> role:textbox", "a draft nobody uses");
    app.frames(10);
    app.click("#settings-subbots-description-save-s3");
    app.frames(20);
    assert!(waited_for(&mut app, &calls, "subbots.configure", "s3"), "{:?}", calls.borrow());
    let wrote: Vec<_> = called(&calls, "subbots.configure")
        .into_iter()
        .filter(|args| args["subbot"] == serde_json::json!("s3"))
        .collect();
    assert_eq!(wrote[0]["description"], "a draft nobody uses");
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
    // (The description first: a field's commit is the form's own submit, so
    // the name — which finishes the row — goes last.)
    app.fill("#settings-subbots-add-description >> role:textbox", "Watches the build.");
    app.frames(10);
    app.fill("#settings-subbots-add-name >> role:textbox", "watcher");
    app.frames(10);
    app.click("#settings-subbots-add");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.create", 1), "not made: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.create");
    assert_eq!(wrote[0]["name"], "watcher");
    assert_eq!(wrote[0]["description"], "Watches the build.", "{wrote:?}");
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
