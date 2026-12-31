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
        for name in [
            "subbots.create",
            "subbots.configure",
            "subbots.archive",
            "subbots.done",
        ] {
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
    // (Tall enough for the open card's rows: the page is one scroller, and a
    // control under the fold cannot be clicked.)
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

/// Open a subbot card's settings (cards start closed, as the Bot page's do).
fn open_card(app: &mut TestApp, id: &str) {
    app.click(&format!("#settings-subbots-toggle-{id}"));
    app.frames(20);
}

#[test]
fn the_page_lists_live_subbots_and_says_what_they_are() {
    let (mut app, _calls) = page();
    let tree = app.tree();
    // The live subbots stand; the archived one is out of this list (Settings →
    // Archived holds it).
    assert!(tree.contains("implementer"), "{tree}");
    assert!(tree.contains("Umi's reviewer"), "{tree}");
    assert!(!tree.contains("draft"), "an archived subbot is not listed: {tree}");
    // What it is for (issue #452), then whose it is, and what each runs.
    assert!(
        tree.contains("Builds the change and runs the tests. \u{00b7} Every bot"),
        "the described one: {tree}"
    );
    // Whose each is, and what each runs.
    assert!(tree.contains("Umi \u{00b7} pi/plan"), "Umi's own, and the model it runs: {tree}");
    // The row no longer wears a "Never talks to you" badge.
    assert!(!tree.contains("Never talks to you"), "{tree}");
    // Retire is gone: the action is Archive, and the page no longer opens
    // with its two long explanations.
    assert!(tree.contains("Archive"), "{tree}");
    assert!(!tree.contains("Retire"), "{tree}");
    assert!(!tree.contains("1 retired"), "{tree}");
    assert!(!tree.contains("The identities a bot's threads run as"), "{tree}");
    assert!(!tree.contains("Every subbot this profile knows"), "{tree}");
    // Cards start closed: the header is there, the detail is not.
    assert!(app.find("#settings-subbots-detail-s1").is_none(), "{tree}");
    assert!(app.find("#settings-subbots-toggle-s1").is_some(), "{tree}");
    // Opening the shared one shows the model it follows.
    open_card(&mut app, "s1");
    assert!(
        app.find("#settings-subbots-model-s1 >> \"Follows the bot's model\"").is_some(),
        "the shared one's model: {:?}",
        app.tree()
    );
    // The read-only capability is a switch on the opened card.
    assert!(app.find("#settings-subbots-read-only-s1").is_some(), "{:?}", app.tree());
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
    // What a person made and is live is all that stands: the fixture's two.
    assert!(app.find("#settings-subbots-card-s1").is_some(), "{tree}");
    assert!(app.find("#settings-subbots-card-s2").is_some(), "{tree}");
    assert!(app.find("#settings-subbots-card-s3").is_none(), "archived is not here: {tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_row_s_controls_are_the_subbot_s_own() {
    let (mut app, calls) = page();
    open_card(&mut app, "s1");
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
    open_card(&mut app, "s2");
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
    open_card(&mut app, "s1");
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
    open_card(&mut app, "s2");
    app.fill("#settings-subbots-description-s2 >> role:textbox", "a reviewer nobody uses");
    app.frames(10);
    app.click("#settings-subbots-description-save-s2");
    app.frames(20);
    assert!(waited_for(&mut app, &calls, "subbots.configure", "s2"), "{:?}", calls.borrow());
    let wrote: Vec<_> = called(&calls, "subbots.configure")
        .into_iter()
        .filter(|args| args["subbot"] == serde_json::json!("s2"))
        .collect();
    assert_eq!(wrote[0]["description"], "a reviewer nobody uses");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_live_subbot_is_archived_from_its_row() {
    let (mut app, calls) = page();
    app.click("#settings-subbots-archive-s1");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "subbots.archive", 1),
        "not archived: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "subbots.archive");
    assert_eq!(wrote[0]["subbot"], "s1");
    assert_eq!(wrote[0]["archived"], "true");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// The subbot cards stand apart (the page's gap between them, not zero), each
/// its own card.
#[test]
fn subbot_cards_are_spaced_apart() {
    let (mut app, _calls) = page();
    let a = app.bounds("#settings-subbots-card-s1");
    let b = app.bounds("#settings-subbots-card-s2");
    assert!(b.y > a.y + a.height, "s1 {a:?} / s2 {b:?}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_name_is_changed_in_place_and_a_new_subbot_is_made_from_the_form() {
    let (mut app, calls) = page();
    open_card(&mut app, "s2");
    // A rename is written only when it differs from the row's own name.
    app.fill("#settings-subbots-name-s2 >> role:textbox", "reviewer two");
    app.frames(10);
    app.click("#settings-subbots-name-save-s2");
    app.frames(20);
    assert!(waited(&mut app, &calls, "subbots.configure", 1), "not renamed: {:?}", calls.borrow());
    let wrote = called(&calls, "subbots.configure");
    assert_eq!(wrote[0]["subbot"], "s2");
    assert_eq!(wrote[0]["name"], "reviewer two");
    // The add form is closed until the plus button above the list opens it,
    // and it stands above the first card.
    assert!(app.find("#settings-subbots-add").is_none(), "{:?}", app.tree());
    app.click("#settings-subbots-add-toggle");
    app.frames(20);
    let form = app.bounds("#settings-subbots-add");
    let first = app.bounds("#settings-subbots-card-s1");
    assert!(form.y < first.y, "the form sits above the cards: form {form:?} / card {first:?}");
    assert!(app.find("#settings-subbots-add-read-only").is_some(), "{:?}", app.tree());
    // The form makes one of the account's: a name, whose it is (every bot's,
    // while nobody is picked), and the model it follows.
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
    assert!(wrote[0].get("memory").is_none(), "memory defaults to none on the engine: {:?}", wrote[0]);
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Cards collapse like the Bot page's: closed at first, the header stays, and
/// opening grows the same card with the settings in Name, Description, Model,
/// Memory, Read-only order.
#[test]
fn a_subbot_card_collapses_and_its_settings_run_name_description_model_memory_read_only() {
    let (mut app, _calls) = page();
    let closed = app.bounds("#settings-subbots-card-s1");
    assert!(app.find("#settings-subbots-detail-s1").is_none(), "{:?}", app.tree());
    assert!(app.find("#settings-subbots-card-s1 >> .settings-rule").is_none(), "{:?}", app.tree());
    open_card(&mut app, "s1");
    assert!(app.find("#settings-subbots-card-s1 >> #settings-subbots-detail-s1").is_some(), "{:?}", app.tree());
    let name = app.bounds("#settings-subbots-name-s1");
    let description = app.bounds("#settings-subbots-description-s1");
    let model = app.bounds("#settings-subbots-model-s1");
    let memory = app.bounds("#settings-subbots-memory-s1");
    let read_only = app.bounds("#settings-subbots-read-only-s1");
    assert!(name.y < description.y, "Name above Description: {name:?} / {description:?}");
    assert!(description.y < model.y, "Description above Model: {description:?} / {model:?}");
    assert!(model.y < memory.y, "Model above Memory: {model:?} / {memory:?}");
    assert!(memory.y < read_only.y, "Memory above Read-only: {memory:?} / {read_only:?}");
    let opened = app.bounds("#settings-subbots-card-s1");
    assert!(opened.height > closed.height + 100.0, "closed {closed:?} / open {opened:?}");
    // Each row names the field once: the row's own label, not a second
    // field label underneath it (as Bot settings does).
    let tree = app.tree();
    assert_eq!(tree.matches("text \"Name\"").count(), 1, "duplicate Name label: {tree}");
    assert_eq!(
        tree.matches("text \"Description\"").count(),
        1,
        "duplicate Description label: {tree}"
    );
    open_card(&mut app, "s1");
    assert!(app.find("#settings-subbots-detail-s1").is_none(), "collapsed again: {:?}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// A settings-search hit on "Add a subbot" opens the form it lands on.
#[test]
fn a_search_hit_on_add_opens_the_form() {
    let (mut app, _calls) = page();
    assert!(app.find("#settings-subbots-add").is_none(), "{:?}", app.tree());
    app.host
        .set_state("settings_search_lit", Value::Str("add".into()))
        .expect("the search's lit row");
    app.frames(20);
    assert!(
        app.find("#settings-subbots-add").is_some(),
        "the search hit opened the form: {:?}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn with_no_subbots_the_page_says_so_and_offers_the_form() {
    let (mut app, _calls) = page();
    assert!(app.host.run_command("test.subbots_settings_none"), "no command test.subbots_settings_none");
    app.frames(20);
    let tree = app.tree();
    assert!(tree.contains("No subbots yet"), "{tree}");
    assert!(app.find("#settings-subbots-add").is_none(), "the form starts closed: {tree}");
    app.click("#settings-subbots-add-toggle");
    app.frames(20);
    assert!(app.find("#settings-subbots-add").is_some(), "the plus opens the form: {:?}", app.tree());
    assert!(!tree.contains("Retire"), "no Retire action remains: {tree}");
    assert!(!tree.contains("1 retired"), "nothing is archived: {tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}
