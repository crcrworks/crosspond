//! Discord-style auto-focus on the chat composer: typing a printable
//! character while viewing a chat, with no text input or modal holding the
//! keyboard, gives the composer focus and types the character. The platform
//! sends KeyDown and then Text when KeyDown was not prevented (application.rs
//! `key_input`), so these tests drive both events through the shell fixture
//! (`ui/shell_fixture.luau`), unlike the Lua kit's `app:key` which sends only
//! the key.

use std::path::PathBuf;

use zgx::input::{InputEvent, Key, Modifiers};
use zgx_script::{ScriptHost, testing::TestApp};

const MESSAGE: &str = r#"#chat-composer >> role:textbox "Message""#;
const SIDE: &str = "#shell-sidebar";

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn mount() -> TestApp {
    let path = ui_dir().join("shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1200., 800.);
    app.frames(30);
    assert!(app.error().is_none(), "the shell errored: {:?}", app.error());
    app
}

fn message(app: &mut TestApp) -> zgx::scene::NodeId {
    app.target(MESSAGE).expect("the composer's message box")
}

fn focused_message(app: &mut TestApp) -> bool {
    let node = message(app);
    app.ui.input.focused() == Some(node)
}

/// The composer's draft text.
fn draft(app: &mut TestApp) -> String {
    let node = message(app);
    app.ui
        .editor(node)
        .expect("the message box is an editor")
        .editor
        .borrow()
        .text()
        .into_owned()
}

/// Click the composer and give the keys back with Escape, as a person does
/// before typing while nothing has focus.
fn away(app: &mut TestApp) {
    app.click(MESSAGE);
    app.key(Key::Escape);
    app.frames(2);
    assert!(!focused_message(app), "the composer still has the keys:\n{}", app.tree());
}

/// A key as the desktop window delivers it: KeyDown, then Text when it was
/// not prevented and no Cmd/Ctrl is held.
fn type_key(app: &mut TestApp, key: Key, text: Option<&str>, modifiers: Modifiers) {
    let result = app
        .ui
        .dispatch(InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false });
    if !result.default_prevented
        && !modifiers.control
        && !modifiers.meta
        && let Some(text) = text
        && !text.chars().any(char::is_control)
    {
        app.ui.dispatch(InputEvent::Text(text.to_string()));
    }
    app.ui.dispatch(InputEvent::KeyUp { key, modifiers });
    app.frames(2);
}

#[test]
fn typing_in_a_chat_focuses_the_composer_and_types() {
    let mut app = mount();
    app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
    app.frames(20);
    away(&mut app);

    type_key(
        &mut app,
        Key::Character("h".into()),
        Some("h"),
        Modifiers::default(),
    );
    assert!(focused_message(&mut app), "the composer takes the keys:\n{}", app.tree());
    assert_eq!(draft(&mut app), "h", "the first character lands in the draft");

    // The next keys go straight to the focused composer.
    type_key(&mut app, Key::Character("i".into()), Some("i"), Modifiers::default());
    assert_eq!(draft(&mut app), "hi", "typing continues in the composer");
}

#[test]
fn typing_on_a_new_chat_focuses_its_composer_and_keeps_shift_characters() {
    let mut app = mount();
    away(&mut app);

    type_key(
        &mut app,
        Key::Character("Z".into()),
        Some("Z"),
        Modifiers { shift: true, ..Modifiers::default() },
    );
    assert!(focused_message(&mut app), "the new chat's composer takes the keys");
    assert_eq!(draft(&mut app), "Z", "the shifted character is typed whole");
}

#[test]
fn shortcut_modifiers_and_non_printable_keys_never_focus_the_composer() {
    for (modifiers, label) in [
        (Modifiers { control: true, ..Modifiers::default() }, "Ctrl"),
        (Modifiers { meta: true, ..Modifiers::default() }, "Cmd/Meta"),
        (Modifiers { alt: true, ..Modifiers::default() }, "Alt"),
    ] {
        let mut app = mount();
        app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
        app.frames(20);
        away(&mut app);
        type_key(&mut app, Key::Character("a".into()), Some("a"), modifiers);
        assert!(!focused_message(&mut app), "{label}+a must not focus the composer");
        assert_eq!(draft(&mut app), "", "{label}+a must not type into the composer");
    }

    let mut app = mount();
    app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
    app.frames(20);
    away(&mut app);
    for key in [Key::Backspace, Key::Delete, Key::Escape, Key::Function(5)] {
        type_key(&mut app, key, None, Modifiers::default());
        assert!(!focused_message(&mut app), "a non-printable key must not focus the composer");
    }
    assert_eq!(draft(&mut app), "");
    // Space is left to controls' activation and scrolling.
    type_key(&mut app, Key::Space, Some(" "), Modifiers::default());
    assert!(!focused_message(&mut app), "Space must not steal a control's activation");
}

#[test]
fn another_text_input_or_modal_keeps_typing() {
    // An inline rename field on the sidebar: typing stays there.
    let mut app = mount();
    app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
    app.frames(20);
    away(&mut app);
    app.double_click(&format!("{SIDE} >> role:button \"Write the docs\""));
    let field = r#"#sidebar >> role:textbox "Session name""#;
    assert!(app.wait_until(|app| app.find(field).is_some()), "the rename field opens");
    let node = app.target(field).expect("rename field");
    assert_eq!(app.ui.input.focused(), Some(node), "the rename field takes the keys");
    type_key(&mut app, Key::Character("x".into()), Some("x"), Modifiers::default());
    assert_eq!(app.ui.input.focused(), Some(node), "typing stays in the rename field");
    assert_eq!(draft(&mut app), "", "the composer did not take the character");

    // The command palette is a modal with its own search field.
    let mut app = mount();
    app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
    app.frames(20);
    away(&mut app);
    assert!(app.host.run_command("shell.palette"), "the palette opens");
    app.frames(20);
    let search = r#"role:textbox "Search""#;
    let node = app.target(search).expect("palette search");
    type_key(&mut app, Key::Character("q".into()), Some("q"), Modifiers::default());
    assert_eq!(app.ui.input.focused(), Some(node), "the modal's search keeps the keys");
    assert_eq!(draft(&mut app), "", "the composer under the modal did not take it");
}

#[test]
fn panel_home_letter_shortcuts_still_win_over_auto_focus() {
    let mut app = mount();
    app.click(&format!("{SIDE} >> role:button \"Fix the build\""));
    app.frames(20);
    app.click("#titlebar >> role:button \"Panel\"");
    assert!(app.wait_until(|app| app.find("#panel-room").is_some()), "the room panel shows:\n{}", app.tree());
    app.frames(20);
    app.click("#panel-strip >> role:button \"New Tab\"");
    assert!(app.wait_until(|app| app.find("#panel-empty").is_some()), "the panel home shows:\n{}", app.tree());
    app.frames(20);
    away(&mut app);

    // "b" is the panel home's Browser row: consumed, not typed into the chat.
    let key = Key::Character("b".into());
    let result = app.ui.dispatch(InputEvent::KeyDown {
        key: key.clone(),
        modifiers: Modifiers::default(),
        repeat: false,
    });
    if !result.default_prevented {
        app.ui.dispatch(InputEvent::Text("b".into()));
    }
    app.ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
    app.frames(20);
    assert!(result.default_prevented, "the panel home consumes its letter shortcut");
    assert!(!focused_message(&mut app), "the shortcut never focuses the composer");
    assert_eq!(draft(&mut app), "", "the shortcut is not typed into the draft");
}
