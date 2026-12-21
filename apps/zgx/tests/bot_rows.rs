//! The desktop's room-centric bot surfaces (issue #917): bots live behind the
//! sidebar's Bots entry in their own directory (no bot tree owning chats), a
//! directory row opens the bot's home, and the home's rooms card and Start a
//! room CTA work against the shell fixture. Also keeps the `BotRow` component
//! checks (`ui/bot_row_fixture.luau`), which the directory still uses.

use std::path::PathBuf;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn shell() -> TestApp {
    let path = ui_dir().join("shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1200., 900.);
    app.frames(30);
    assert!(app.error().is_none(), "the shell errored: {:?}", app.error());
    app
}

fn route_path(app: &TestApp) -> Option<String> {
    app.host
        .states()
        .into_iter()
        .find(|(n, _)| n.ends_with("shell_route_path"))
        .and_then(|(_, v)| match v {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
}

fn open_directory(app: &mut TestApp) {
    assert!(app.host.run_command("fixture.rooms"), "no command fixture.rooms");
    app.frames(20);
    app.click("#shell-sidebar >> #sidebar-bots-entry");
    app.frames(30);
}

#[test]
fn the_bots_entry_opens_the_directory_and_a_row_opens_its_home() {
    let mut app = shell();
    open_directory(&mut app);
    assert_eq!(route_path(&app).as_deref(), Some("/bots"), "{}", app.tree());
    assert!(app.find("#bot-directory").is_some(), "{}", app.tree());
    for name in ["Sora", "Umi", "Wiki"] {
        assert!(
            app.find(&format!("role:button \"{name}\"")).is_some(),
            "no directory row for {name}:\n{}",
            app.tree()
        );
    }
    app.click("#bot-directory-row-sora");
    app.frames(30);
    assert_eq!(route_path(&app).as_deref(), Some("/bot/sora"), "{}", app.tree());
    assert!(app.find("#bot-home-profile-card").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-rooms-card").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-start-room").is_some(), "{}", app.tree());
}

#[test]
fn a_bot_made_while_the_app_runs_appears_in_the_directory_without_a_restart() {
    let mut app = shell();
    assert!(app.host.run_command("fixture.bots"), "no command fixture.bots");
    app.frames(20);
    assert!(app.host.run_command("fixture.new_bot"), "no command fixture.new_bot");
    app.frames(20);
    app.click("#shell-sidebar >> #sidebar-bots-entry");
    app.frames(30);
    assert_eq!(route_path(&app).as_deref(), Some("/bots"), "{}", app.tree());
    assert!(
        app.find("role:button \"Kite\"").is_some(),
        "a bot made over IPC is a directory row at once:\n{}",
        app.tree()
    );
    assert!(app.find("role:button \"Sora\"").is_some(), "{}", app.tree());
}

#[test]
fn rooms_are_the_sidebar_list_with_participants_and_no_bot_tree() {
    let mut app = shell();
    assert!(app.host.run_command("fixture.rooms"), "no command fixture.rooms");
    app.frames(30);
    let tree = app.tree();
    assert!(app.find("#shell-sidebar >> #sidebar-bots").is_none(), "a bot tree is back:\n{tree}");
    assert!(app.find("#shell-sidebar >> #sidebar-tabs").is_none(), "tabs are back:\n{tree}");
    assert!(app.find("#shell-sidebar >> #sidebar-bots-entry").is_some(), "{tree}");
    // (Rooms, including bot-owned ones, are rows of the one list.)
    for title in ["Design review", "Release planning", "Umi's conversation"] {
        assert!(
            app.find(&format!("#shell-sidebar >> #sidebar >> role:button \"{title}\"")).is_some(),
            "no room row for {title}:\n{tree}"
        );
    }
    // (The room row carries its participants' faces/names.)
    let room = "#shell-sidebar >> role:button \"Design review\"";
    assert!(
        app.find(&format!("{room} >> \"Sora\"")).is_some(),
        "no Sora avatar on the room row:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{room} >> \"Umi\"")).is_some(),
        "no Umi avatar on the room row:\n{}",
        app.tree()
    );
}

#[test]
fn the_bot_home_lists_rooms_the_bot_is_in_and_starts_a_room() {
    let mut app = shell();
    open_directory(&mut app);
    app.click("#bot-directory-row-umi");
    app.frames(30);
    assert!(app.find("#bot-dashboard-room-room-design").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-room-room-release").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-room-room-wiki").is_some(), "{}", app.tree());
    app.click("#bot-dashboard-room-room-design");
    app.frames(30);
    assert_eq!(route_path(&app).as_deref(), Some("/session/room-design"), "{}", app.tree());
    // (Back to the home, its Start a room CTA makes a room and opens it.)
    app.click("#shell-sidebar >> #sidebar-bots-entry");
    app.frames(20);
    app.click("#bot-directory-row-umi");
    app.frames(30);
    app.click("#bot-dashboard-start-room");
    app.frames(30);
    assert_eq!(route_path(&app).as_deref(), Some("/session/bot-umi-new-1"), "{}", app.tree());
}

#[test]
fn a_compact_bot_row_keeps_its_content_and_height() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("bot_row_fixture.luau")));
    app.ui.scene.borrow_mut().resize(300., 200.);
    app.frames(20);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    let full = "#bot-row-full >> role:button \"Sora\"";
    let compact = "#bot-row-compact >> role:button \"Sora\"";
    for (what, selector) in [("full", full), ("compact", compact)] {
        let at = app.bounds(selector);
        assert!((at.height - 30.).abs() < 1., "the {what} row is one line tall: {at:?}");
        assert!(
            app.find(&format!("{selector} >> \"@sora\"")).is_none(),
            "the {what} row says no handle:\n{}",
            app.tree()
        );
    }
}

#[test]
fn a_bot_rows_name_stands_a_space_from_its_avatar() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("bot_row_fixture.luau")));
    app.ui.scene.borrow_mut().resize(300., 200.);
    app.frames(20);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    for what in ["full", "compact"] {
        let selector = format!("#bot-row-{what} >> role:button \"Sora\"");
        let at = app.bounds(&selector);
        let id = app.find(&selector).unwrap_or_else(|| panic!("no {what} row: {}", app.tree()));
        let name_at = {
            let scene = app.ui.scene.borrow();
            let mut stack = vec![id];
            let mut found = None;
            while let Some(node) = stack.pop() {
                if let zgx::scene::NodeKind::Text { text, .. } = scene.kind(node)
                    && text.as_ref() == "Sora"
                {
                    found = scene.visible_bounds(node);
                    break;
                }
                stack.extend(scene.children(node).iter().copied());
            }
            found
        };
        let name_at = name_at.unwrap_or_else(|| panic!("no name in the {what} row: {}", app.tree()));
        assert!(
            (name_at.x - at.x - 34.).abs() < 1.,
            "the {what} row's name starts 34 points in (8 past its avatar's right edge), not {:?} in row {:?}",
            name_at.x - at.x,
            at
        );
    }
}
