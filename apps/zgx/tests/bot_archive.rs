//! Issue #109: a bot conversation's archive tab ("All threads") lists the
//! threads the engine has for it — the settled ones with them — when the
//! panel is given its session the way the shell gives it: an object with an
//! `id` (`{ id, device, cwd?, title?, project? }`), not the id itself.
//!
//! Read as an id, that object asked the engine for no conversation at all,
//! and the archive stayed on "No threads yet" while the bot's own pane (which
//! reads the id off the panel's key) listed its running threads. The fixture
//! here keeps the shell's shape, so the regression cannot pass on a string.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// What the host was asked: the lane tab's watch, as `{ slot, id, chat, .. }`.
type Calls = Rc<RefCell<Vec<(String, String)>>>;

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn archive() -> (TestApp, Calls) {
    let path = ui_dir().join("bot_archive_fixture.luau");
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        // (A row opens a lane tab, whose own chat the host would watch: here
        // only what it asks is looked at.)
        host.action("chat.open_lane", move |arg: Value| {
            seen.borrow_mut().push(("chat.open_lane".to_owned(), arg.to_json()));
        });
        host
    });
    app.ui.scene.borrow_mut().resize(900., 800.);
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

fn shows(app: &mut TestApp, text: &str) -> bool {
    app.tree().contains(text)
}

#[test]
fn the_archive_lists_a_conversation_s_threads_when_its_session_is_an_object() {
    let (mut app, _) = archive();
    // The pane's Running list is the open ones: the settled thread is the
    // archive's to list.
    assert!(
        !shows(&mut app, "Measure the transcript's layout"),
        "the settled thread stands in the pane's Running list: {}",
        app.tree()
    );
    app.click("#panel-bot-info-archive");
    app.frames(30);
    let tree = app.tree();
    // Every thread it started, the settled one with them: an object-shaped
    // session names its conversation like the pane's key does.
    assert!(
        tree.contains("Measure the transcript's layout"),
        "the archive is empty for an object-shaped session: {tree}"
    );
    assert!(tree.contains("Audit the parser's fuzz targets"), "{tree}");
    assert!(tree.contains("Check the release notes"), "{tree}");
    // Newest first, as the archive's list is (`account/bot_threads.all`):
    // bt1 was created last, bt3 first.
    let audit = app.bounds("#bot-thread-bt1");
    let notes = app.bounds("#bot-thread-bt2");
    let layout = app.bounds("#bot-thread-bt3");
    assert!(
        audit.y < notes.y && notes.y < layout.y,
        "the archive is not newest first: bt1 {audit:?}, bt2 {notes:?}, bt3 {layout:?}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_archive_s_row_opens_the_child_chat_in_that_conversation() {
    let (mut app, calls) = archive();
    app.click("#panel-bot-info-archive");
    app.frames(30);
    app.click("#bot-thread-bt3");
    app.frames(30);
    assert!(
        app.wait_until(|_| !called(&calls, "chat.open_lane").is_empty()),
        "no lane opened: {:?}",
        calls.borrow()
    );
    let opened = called(&calls, "chat.open_lane");
    // (The child's chat, watched inside the conversation's panel: its parent
    // is that conversation, not nothing.)
    assert_eq!(opened[0]["id"], "k11");
    assert_eq!(opened[0]["chat"], "z1");
    // (The archive's row opened a tab: the strip is back, and the tab bar
    // with it.)
    assert!(app.find("#panel-strip").is_some(), "{}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// An ordinary chat's panel keeps its home: the archive is a bot's tab, and
/// the session it is given says which conversation it is either way.
#[test]
fn an_ordinary_chat_keeps_the_panel_s_home() {
    let (mut app, _) = archive();
    assert!(app.host.run_command("test_bot_archive_s2"), "no command test_bot_archive_s2");
    app.frames(30);
    let tree = app.tree();
    assert!(
        tree.contains("Open a tab") || tree.contains("File viewer"),
        "{tree}"
    );
    assert!(!tree.contains("Measure the transcript's layout"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}
