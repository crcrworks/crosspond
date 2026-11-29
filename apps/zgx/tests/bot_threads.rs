//! A bot's child threads in the shell (ADR 0009): the strip over a
//! conversation's composer holds only what is still open, the right
//! sidebar's archive keeps every thread, and a chip opens the child's chat.
//! `ui/tests/bot_threads.test.luau` has the same checks from the scripts'
//! side (a kit that needs the `zgx test ui` CLI); this mounts the shell
//! fixture headless, which needs nothing installed.

use std::path::PathBuf;

use zgx_script::{ScriptHost, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn chat() -> TestApp {
    let app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1200., 800.);
    app.frames(25);
    assert!(app.host.run_command("go_s2"), "no command go_s2");
    app.frames(30);
    assert!(app.host.run_command("bot_threads"), "no command bot_threads");
    app.frames(30);
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
    app
}

/// Whether the tree shows `text` somewhere (a row's, a chip's words).
fn shows(app: &mut TestApp, text: &str) -> bool {
    app.tree().contains(text)
}

#[test]
fn the_strip_holds_the_open_threads_and_folds_them() {
    let mut app = chat();
    // The two open threads, by their titles; the settled one is not there
    // (its result already went back into the conversation).
    assert!(shows(&mut app, "Audit the parser's fuzz targets"), "{}", app.tree());
    assert!(shows(&mut app, "Check the release notes"), "{}", app.tree());
    assert!(!shows(&mut app, "Measure the transcript's layout"), "{}", app.tree());
    // Folded, one line: the fold says how many, and opens them.
    assert!(shows(&mut app, "Show what 2 threads are doing"));
    app.click("role:button \"Show what 2 threads are doing\"");
    app.frames(30);
    // Opened: what the thread is about (its brief's first line).
    assert!(shows(&mut app, "Add a fuzz target for the parser"), "{}", app.tree());
    assert!(shows(&mut app, "Fold the threads"));
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_strip_stands_over_the_pill_at_its_edges() {
    let mut app = chat();
    let strip = app.bounds("#chat-child-strip");
    let pill = app.bounds("#chat-composer");
    eprintln!("STRIP {strip:?} PILL {pill:?}");
    assert!((strip.x - pill.x).abs() < 2., "the strip starts at the pill's left edge: {strip:?} vs {pill:?}");
    assert!((strip.width - pill.width).abs() < 2., "and is as wide: {strip:?} vs {pill:?}");
}

#[test]
fn the_sidebar_lists_the_bots_above_the_sessions() {
    let mut app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("sidebar_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 700.);
    app.frames(30);
    let tree = app.tree();
    let bots = tree.find("\"Bots\"").unwrap_or_else(|| panic!("no Bots heading:\n{tree}"));
    let atlas = tree.find("\"Atlas\"").unwrap_or_else(|| panic!("no session group:\n{tree}"));
    assert!(bots < atlas, "the bots stand above the sessions:\n{tree}");
    // Each bot's row: its name, and the state of its conversation.
    assert!(tree.contains("Ada Lovelace"), "{tree}");
    assert!(tree.contains("Pond"), "{tree}");
    assert!(tree.contains("Working"), "{tree}");
    assert!(tree.contains("Input"), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}
