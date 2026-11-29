//! The right sidebar in a bot's context (ADR 0014, issue #38): a bot's
//! conversation shows the bot's own surface — who it is, its running
//! threads, its automations, the way into its archive, and (behind the gear)
//! its settings — where an ordinary conversation keeps the panel's home.
//!
//! The pane's Running list is newest first (the archive's order): the fixture
//! creates its two open threads in an order that is not their titles', so a
//! list left in creation order reads differently from one reversed.

use std::path::PathBuf;

use zgx_script::{ScriptHost, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn pane() -> TestApp {
    let path = ui_dir().join("bot_pane_fixture.luau");
    let app = TestApp::new(|runtime| {
        let host = ScriptHost::new(runtime, path);
        // (A thread's row opens a lane tab, whose own chat the host would
        // watch: here nothing is watched, the pane being what this looks at.)
        host.action("chat.open_lane", |_| {});
        host
    });
    app.ui.scene.borrow_mut().resize(900., 800.);
    app.frames(30);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    app
}

fn shows(app: &mut TestApp, text: &str) -> bool {
    app.tree().contains(text)
}

#[test]
fn a_bot_conversation_shows_the_bot_s_pane() {
    let mut app = pane();
    let tree = app.tree();
    // Who it is: its name, its handle and where it runs.
    assert!(tree.contains("Ada"), "{tree}");
    assert!(tree.contains("@ada"), "{tree}");
    // Its threads, newest first, and only the open ones.
    assert!(shows(&mut app, "Audit the parser's fuzz targets"), "{tree}");
    assert!(shows(&mut app, "Check the release notes"), "{}", app.tree());
    assert!(!shows(&mut app, "Measure the transcript's layout"), "{}", app.tree());
    // (Created second, shown first: the list is newest first, not the
    // store's creation order. `bt1` was made after `bt2`.)
    let audit = app.bounds("#bot-info-thread-bt1");
    let notes = app.bounds("#bot-info-thread-bt2");
    assert!(
        audit.y < notes.y,
        "Running is oldest first: bt1 (newest) at {audit:?} is below bt2 at {notes:?}"
    );
    // The automations section stands, empty (the engine's automations are a
    // change of their own): it says so rather than vanishing.
    assert!(shows(&mut app, "No automations yet."), "{}", app.tree());
    // The way into the archive, with every thread it started counted.
    assert!(shows(&mut app, "All threads"), "{}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_gear_swaps_the_pane_to_the_bot_s_settings_and_back() {
    let mut app = pane();
    assert!(!shows(&mut app, "Profile"), "the settings stood in front at start: {}", app.tree());
    app.click("#panel-bot-info-gear");
    app.frames(30);
    // A group per part of the bot's own settings, folded to its summary.
    assert!(shows(&mut app, "Profile"), "{}", app.tree());
    assert!(shows(&mut app, "MCP servers"), "{}", app.tree());
    assert!(shows(&mut app, "Skills"), "{}", app.tree());
    // Its running threads gave the view up to them.
    assert!(!shows(&mut app, "Audit the parser's fuzz targets"), "{}", app.tree());
    app.click("#panel-bot-info-back");
    app.frames(30);
    assert!(shows(&mut app, "Audit the parser's fuzz targets"), "{}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_thread_row_opens_the_child_chat() {
    let mut app = pane();
    app.click("#bot-info-thread-bt1");
    app.frames(30);
    // (The pane's row opens a lane tab of the conversation's panel: a tab,
    // and the tab bar with it.)
    let tree = app.tree();
    assert!(tree.contains("Audit the parser's fuzz targets"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn an_ordinary_chat_keeps_the_panel_s_home() {
    let mut app = pane();
    assert!(app.host.run_command("test.bot_pane_s2"), "no command test.bot_pane_s2");
    app.frames(30);
    let tree = app.tree();
    // The panel's own page, not the bot's: what can open here.
    assert!(tree.contains("Open a tab") || tree.contains("File viewer"), "{tree}");
    assert!(!tree.contains("No automations yet."), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_all_threads_row_opens_the_archive_of_every_thread() {
    let mut app = pane();
    assert!(!shows(&mut app, "Measure the transcript's layout"), "the archive is not in front at start: {}", app.tree());
    app.click("#panel-bot-info-archive");
    app.frames(30);
    // Every thread it started, the settled one with them, newest first.
    let tree = app.tree();
    assert!(tree.contains("Measure the transcript's layout"), "{tree}");
    assert!(tree.contains("Audit the parser's fuzz targets"), "{tree}");
    assert!(tree.contains("Check the release notes"), "{tree}");
    // (A tab is in front now: the strip is back, and the tab bar with it.)
    assert!(app.find("#panel-strip").is_some(), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_bot_s_actions_open_its_own_tools() {
    let mut app = pane();
    // Its browser, a tab of the conversation's panel.
    app.click("role:button \"Browser\"");
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    // (A tab is open: the strip is back, and the tab bar with it.)
    assert!(app.find("#panel-strip").is_some(), "{}", app.tree());
}

#[test]
fn a_shut_bot_pane_keeps_its_strip_out_of_tab() {
    let mut app = pane();
    // A tab on the bot's pane, then the panel shut all the way: its tabs stay
    // built (opening again shows them as they were) but nothing shows, so
    // what is in it must not be reachable by Tab either.
    app.click("role:button \"Browser\"");
    app.frames(30);
    assert!(!strip_hidden(&mut app, "#panel-strip"), "the strip is hidden with a panel that shows: {}", app.tree());
    assert!(app.host.run_command("test.bot_pane_shut"), "no command test.bot_pane_shut");
    app.frames(60);
    let tree = app.tree();
    assert!(
        strip_hidden(&mut app, "#panel-strip"),
        "a shut bot pane left its strip reachable by Tab: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Whether the node `id` names is marked hidden in the tree: drawn where
/// nothing shows, kept out of Tab and assistive technology.
fn strip_hidden(app: &mut TestApp, id: &str) -> bool {
    let id = id.trim_start_matches('#');
    let want = format!(" #{id} ");
    app.tree()
        .lines()
        .find(|line| line.contains(&want))
        .map(|line| line.contains(" hidden"))
        .unwrap_or_else(|| panic!("no `{id}` in the tree"))
}

/// Every text row of the pane fits the pane's width at its least (300 px):
/// the settings view is narrow first, so no value runs past the edge and
/// nothing scrolls sideways.
#[test]
fn the_pane_fits_its_least_width() {
    let mut app = pane();
    app.ui.scene.borrow_mut().resize(300., 800.);
    app.frames(30);
    let pane = app.bounds("#panel-bot-info");
    eprintln!("PANE {pane:?}");
    assert!(pane.width <= 320., "the pane stands at its least: {pane:?}");
    // A thread's row keeps its badge, and the section heading its count, in
    // the pane's width.
    // Each running thread's row says how it stands, badge and all.
    assert!(app.tree().contains("Working"), "no state badge at the least width: {}", app.tree());
    for part in ["#bot-info-thread-bt1", "#panel-bot-info-running"] {
        let at = app.bounds(part);
        eprintln!("{part} {at:?}");
        assert!(
            at.x + at.width <= pane.x + pane.width + 1.,
            "{part} runs past the pane: {at:?} in {pane:?}"
        );
    }
    // The header's controls stay inside it: the gear at its top right, and
    // the provider the bot's turns run on beside it.
    for part in ["#panel-bot-info-gear", "#panel-bot-info-provider", "#panel-bot-info-actions"] {
        let at = app.bounds(part);
        eprintln!("{part} {at:?}");
        assert!(at.height > 0., "{part} is not drawn: {at:?}");
        assert!(
            at.x + at.width <= pane.x + pane.width + 1.,
            "{part} runs past the pane: {at:?} in {pane:?}"
        );
    }
    app.click("#panel-bot-info-gear");
    app.frames(30);
    for group in [
        "#panel-bot-info-group-profile",
        "#panel-bot-info-group-model",
        "#panel-bot-info-group-mcp",
        "#panel-bot-info-group-skills",
        "#panel-bot-info-group-memory",
        "#panel-bot-info-group-automations",
    ] {
        let at = app.bounds(group);
        assert!(at.height > 0., "{group} has no height: {at:?}");
        assert!(
            at.x + at.width <= pane.x + pane.width + 1.,
            "{group} runs past the pane: {at:?} in {pane:?}"
        );
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}
