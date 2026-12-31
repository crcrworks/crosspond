//! A bot's child threads in the shell (ADR 0009, ADR 0015): a conversation's
//! open threads are its child chats, so they show in the composer's own
//! Subagents tray — the pill's count and the list behind it — with the
//! right sidebar's archive keeping every thread, and a row opening the
//! child's chat. There is no strip of its own any more.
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

/// A script state's text value (`calls`, the fixture's `note`).
fn state(app: &TestApp, name: &str) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            zgx_script::Value::Str(s) if key == name || key.ends_with(&format!("::{name}")) => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn the_native_subagents_pill_holds_the_open_threads_and_lists_them() {
    let mut app = chat();
    // The two open threads, as the pill's count: both are running work.
    assert!(shows(&mut app, "Open Subagents"), "{}", app.tree());
    app.click("role:button \"Open Subagents\"");
    app.frames(30);
    // Each is a row by its child chat's title, and a click opens it.
    assert!(shows(&mut app, "Audit the parser's fuzz targets"), "{}", app.tree());
    assert!(shows(&mut app, "Check the release notes"), "{}", app.tree());
    // The settled one is not in the tray (its result went back into the
    // conversation): the archive, not the tray, keeps it.
    assert!(!shows(&mut app, "Measure the transcript's layout"), "{}", app.tree());
    app.click("role:button \"Open Audit the parser's fuzz targets\"");
    app.frames(10);
    let said = state(&app, "calls");
    assert!(said.contains("open_lane:s2:subagent:k9"), "{said}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// A thread the engine has spawned but not yet sent the brief of (its child
/// chat's session row has no status yet, `BotThreadStatus::Queued`) is still
/// the person's: the tray lists it, and opening it opens its chat. The strip
/// this change removes covered that window; the tray must too (ADR 0015).
#[test]
fn a_queued_thread_is_a_running_row_too() {
    let mut app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1200., 800.);
    app.frames(25);
    assert!(app.host.run_command("go_z1"), "no command go_z1");
    app.frames(30);
    assert!(app.host.run_command("bot_threads_queued"), "no command bot_threads_queued");
    app.frames(30);
    // (Nothing of the child's own row says it works: only its thread's row.
    // z1 is a bot's own conversation, so the tray says Threads.)
    assert!(shows(&mut app, "Open Threads"), "the pill is up from the spawn: {}", app.tree());
    app.click("role:button \"Open Threads\"");
    app.frames(30);
    assert!(shows(&mut app, "Sweep the flaky tests"), "the queued thread is a row: {}", app.tree());
    app.click("role:button \"Open Sweep the flaky tests\"");
    app.frames(10);
    let said = state(&app, "calls");
    assert!(said.contains("open_lane:z1:subagent:k13"), "{said}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// No strip of the shell's own stands over the pill: the block is the pill.
#[test]
fn no_custom_strip_stands_over_the_pill() {
    let mut app = chat();
    let block = app.bounds("#chat-composer-block");
    let pill = app.bounds("#chat-composer");
    eprintln!("BLOCK {block:?} PILL {pill:?}");
    let strip = app.find("#chat-child-strip");
    assert!(strip.is_none(), "no strip is drawn: {strip:?}");
    // (The block is the pill's own box: the same height, not the pill plus a
    // line of chips.)
    assert!((block.height - pill.height).abs() < 2., "the block is the pill: {block:?} vs {pill:?}");
    assert!((block.y - pill.y).abs() < 2., "and starts with it: {block:?} vs {pill:?}");
}

/// The block's foot stays the page's foot with a conversation's threads open.
#[test]
fn the_pill_keeps_its_foot_with_threads_open() {
    let mut app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1200., 800.);
    app.frames(25);
    assert!(app.host.run_command("go_s2"), "no command go_s2");
    app.frames(30);
    // (The page's own foot: the fixture's 800 px, as the scene was resized.)
    let foot = 800.0_f32;
    let alone = app.bounds("#chat-composer-block");
    assert!(app.host.run_command("bot_threads"), "no command bot_threads");
    app.frames(30);
    let with = app.bounds("#chat-composer-block");
    let foot_of = |b: zgx::scene::Rect| b.y + b.height;
    assert!(
        (foot_of(with) - (foot - 8.)).abs() < 2.,
        "with threads open, the block's foot is still the page's foot (8 px of it): {with:?} on {foot}"
    );
    assert!(
        (foot_of(with) - foot_of(alone)).abs() < 2.,
        "and moved nowhere: {with:?} vs {alone:?}"
    );
}

#[test]
fn the_sidebar_lists_the_bots_without_a_heading() {
    let mut app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("sidebar_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 700.);
    app.frames(30);
    app.click("#wide >> #sidebar-tabs >> role:radio \"Bots\"");
    app.frames(20);
    // The Bots tab lists its rows with no section heading over them (#890).
    assert!(app.find("#wide >> #sidebar-bots >> role:button \"Ada Lovelace\"").is_some(), "{}", app.tree());
    assert!(app.find("#wide >> #sidebar-bots >> role:button \"Pond\"").is_some(), "{}", app.tree());
    assert!(app.find("#wide >> #sidebar-bots >> \"Bots\"").is_none(), "the Bots heading is gone:\n{}", app.tree());
    // Each bot's row: its name, and the state of its conversation.
    let tree = app.tree();
    assert!(tree.contains("Working"), "{tree}");
    assert!(tree.contains("Input"), "{tree}");
    // The Chats tab still lists the sessions.
    app.click("#wide >> #sidebar-tabs >> role:radio \"Chats\"");
    app.frames(20);
    assert!(app.find("#wide >> #sidebar >> role:button \"Fix the build\"").is_some(), "{}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}
