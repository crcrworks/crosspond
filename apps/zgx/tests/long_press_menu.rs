//! A long press on a thread row in the home list opens its context menu:
//! the same menu a secondary click opens, on the row that was pressed, and
//! its Archive acts on that thread alone. A short tap opens the chat as it
//! always did; moving the pointer (a scroll or drag) or lifting it before
//! the hold ends opens no menu.

use std::path::PathBuf;

use zgx::input::{InputEvent, Modifiers, PointerButton};
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn open_chats() -> TestApp {
    let mut app = open();
    app.click("#sidebar-tabs >> role:radio \"Chats\"");
    app.frames(30);
    app
}

fn open() -> TestApp {
    let path = ui_dir().join("shell_fixture.luau");
    let app = TestApp::new(move |runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1200., 1000.);
    app.frames(30);
    assert!(
        app.host.run_command("fixture.bot_chats"),
        "no command fixture.bot_chats"
    );
    app.frames(30);
    assert!(
        app.error().is_none(),
        "the fixture errored: {:?}",
        app.error()
    );
    app
}

fn route(app: &TestApp) -> String {
    app.host
        .states()
        .into_iter()
        .find(|(name, _)| name == "shell_route_path" || name.ends_with("::shell_route_path"))
        .map(|(_, value)| match value {
            Value::Str(s) => s.to_string(),
            other => format!("{other:?}"),
        })
        .unwrap_or_default()
}

fn calls(app: &TestApp) -> String {
    app.host
        .states()
        .into_iter()
        .find(|(name, _)| name == "calls")
        .map(|(_, value)| match value {
            Value::Str(s) => s.to_string(),
            other => format!("{other:?}"),
        })
        .unwrap_or_default()
}

fn menu_open(app: &mut TestApp) -> bool {
    app.tree()
        .lines()
        .any(|line| line.contains("menu \"Session actions\"") && !line.contains("hidden"))
}

fn pointer(app: &mut TestApp, event: InputEvent) {
    app.ui.dispatch_with_modifiers(event, Modifiers::default());
    app.frames(2);
}

fn long_press(app: &mut TestApp, target: &str) {
    let b = app.bounds(target);
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    pointer(app, InputEvent::PointerMove { x, y });
    pointer(
        app,
        InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    // (Well past the 500 ms hold; the menu opens on its own turn after that.)
    app.frames(40);
    app.frames(5);
}

fn release(app: &mut TestApp, target: &str) {
    let b = app.bounds(target);
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    pointer(
        app,
        InputEvent::PointerUp {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    app.frames(10);
}

#[test]
fn a_long_press_opens_the_row_menu_and_archive_acts_on_that_thread_only() {
    let mut app = open_chats();
    let target = "#shell-sidebar >> role:button \"Write the docs\"";
    let before = route(&app);
    long_press(&mut app, target);
    assert!(
        menu_open(&mut app),
        "long press did not open the menu:\n{}",
        app.tree()
    );
    assert_eq!(route(&app), before, "long press also opened the chat");
    release(&mut app, target);
    assert!(menu_open(&mut app), "the menu closed on release");
    app.click("role:menuitem \"Archive\"");
    app.frames(20);
    let said = calls(&app);
    assert!(
        said.contains("archive:a2"),
        "Archive did not target the pressed row: {said}"
    );
    assert!(
        app.find("#shell-sidebar >> role:button \"Write the docs\"")
            .is_none(),
        "the archived row stayed"
    );
    assert!(
        app.find("#shell-sidebar >> role:button \"Fix the build\"")
            .is_some(),
        "another row was archived"
    );
    assert!(
        app.error().is_none(),
        "the shell errored: {:?}",
        app.error()
    );
}

#[test]
fn a_long_press_on_a_bot_chat_opens_its_menu_and_archives_only_it() {
    let mut app = open();
    let target = "#bot-chat-bot-umi-2";
    let before = route(&app);
    long_press(&mut app, target);
    assert!(
        menu_open(&mut app),
        "long press on a bot chat opened no menu:\n{}",
        app.tree()
    );
    assert_eq!(route(&app), before, "long press also opened the bot chat");
    release(&mut app, target);
    app.click("role:menuitem \"Archive\"");
    app.frames(20);
    assert!(
        calls(&app).contains("archive:bot-umi-2"),
        "Archive did not target the bot chat: {}",
        calls(&app)
    );
    assert!(app.find(target).is_none(), "the archived bot chat stayed");
    assert!(
        app.find("#bot-chat-bot-umi").is_some(),
        "another chat of the bot was archived"
    );
    assert!(
        app.error().is_none(),
        "the shell errored: {:?}",
        app.error()
    );
    // (A following tap still opens a chat: the release's click was consumed,
    // not the next one.)
    app.click("#bot-chat-bot-umi");
    app.frames(20);
    assert_eq!(
        route(&app),
        "/session/bot-umi",
        "the next tap did not open its chat"
    );
}

#[test]
fn a_short_tap_still_opens_the_chat_and_leaves_no_menu() {
    let mut app = open_chats();
    let target = "#shell-sidebar >> role:button \"Write the docs\"";
    let b = app.bounds(target);
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    pointer(&mut app, InputEvent::PointerMove { x, y });
    pointer(
        &mut app,
        InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    app.frames(10);
    pointer(
        &mut app,
        InputEvent::PointerUp {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    app.frames(10);
    assert!(!menu_open(&mut app), "a short tap opened the menu");
    assert_eq!(
        route(&app),
        "/session/a2",
        "a short tap did not open the chat"
    );
}

#[test]
fn moving_or_lifting_before_the_hold_opens_no_menu() {
    let mut app = open_chats();
    let target = "#shell-sidebar >> role:button \"Write the docs\"";
    let b = app.bounds(target);
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    pointer(&mut app, InputEvent::PointerMove { x, y });
    pointer(
        &mut app,
        InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    // (A scroll or drag: moved past the slop before 500 ms.)
    pointer(&mut app, InputEvent::PointerMove { x, y: y + 16. });
    app.frames(40);
    assert!(!menu_open(&mut app), "moving the pointer opened a menu");
    pointer(
        &mut app,
        InputEvent::PointerUp {
            x,
            y: y + 16.,
            button: PointerButton::Primary,
        },
    );
    app.frames(10);
    assert!(!menu_open(&mut app), "lifting after a move opened a menu");
    // (Held briefly, then lifted: no menu either.)
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    pointer(&mut app, InputEvent::PointerMove { x, y });
    pointer(
        &mut app,
        InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    app.frames(10);
    pointer(
        &mut app,
        InputEvent::PointerUp {
            x,
            y,
            button: PointerButton::Primary,
        },
    );
    app.frames(40);
    assert!(!menu_open(&mut app), "a lifted press opened a menu later");
    assert!(
        app.error().is_none(),
        "the shell errored: {:?}",
        app.error()
    );
}
