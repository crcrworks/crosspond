//! The bots' section of the sidebar renders its rows (ADR 0009), on the
//! shell's own fixture (ui/shell_fixture.luau): a row per bot under the
//! "Bots" heading for the bots there at start and for one made while the app
//! runs, a click opening the bot's conversation, and the row wearing its
//! conversation's state.
//!
//! The shell hands `ds.Sidebar` a **computed** (`screens/shell/sidebar`'s
//! `bots`, a `ui.computed`), which is a state userdata rather than a list:
//! `ds.Sidebar` read it as a table when the prop was neither a function nor a
//! table, so `ui.each`'s list was right (`#` of a state is its value's length —
//! the heading showed, with its count) while each row's `cur()` looped over
//! the userdata and errored, so no row ever appeared. Issue #17.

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

/// The shell with the engine's bots at start (`WatchBots` answered with two,
/// each with its own conversation, as the host publishes them).
fn shell_with_bots() -> TestApp {
    let mut app = shell();
    assert!(app.host.run_command("fixture.bots"), "no command fixture.bots");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    app
}

/// Where the bots' section stands, on the wide sidebar.
fn bots_section(app: &mut TestApp) -> Option<zgx::scene::Rect> {
    if app.find("#shell-sidebar >> #sidebar-bots").is_none() {
        return None;
    }
    Some(app.bounds("#shell-sidebar >> #sidebar-bots"))
}

/// The row of the bot named `name`, as the sidebar lists it.
fn row(app: &mut TestApp, name: &str) -> Option<zgx::scene::Rect> {
    let target = format!("#shell-sidebar >> #sidebar-bots >> role:button \"{name}\"");
    app.find(&target)?;
    Some(app.bounds(&target))
}

/// Every text node under `root`, in the tree's own order: the words and
/// where they were laid out.
fn texts(app: &mut TestApp, root: zgx::scene::NodeId) -> Vec<(String, zgx::scene::Rect)> {
    let scene = app.ui.scene.borrow();
    let mut out = vec![];
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let zgx::scene::NodeKind::Text { text, .. } = scene.kind(id)
            && let Some(at) = scene.visible_bounds(id)
        {
            out.push((text.to_string(), at));
        }
        stack.extend(scene.children(id).iter().copied());
    }
    out
}

/// The route's session, as `screens/shell/route` keeps it.
fn route_session(app: &TestApp) -> Option<String> {
    app.host
        .states()
        .into_iter()
        .find(|(n, _)| n.ends_with("shell_route_path"))
        .and_then(|(_, v)| match v {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
        .and_then(|path| path.strip_prefix("/session/").map(str::to_owned))
}

#[test]
fn the_bots_there_at_start_are_rows_in_the_bots_section() {
    let mut app = shell_with_bots();
    let section = bots_section(&mut app).unwrap_or_else(|| panic!("no bots section:\n{}", app.tree()));
    // The heading, as a node of its own, over the rows.
    assert!(
        app.find("#shell-sidebar >> #sidebar-bots >> \"Bots\"").is_some(),
        "the section's heading:\n{}",
        app.tree()
    );
    // One row per bot, each showing its name (and its handle beside it).
    for name in ["Sora", "Umi"] {
        let at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        assert!(at.height > 0., "{name}'s row has no height: {at:?}");
        // (In the section: above the sidebar's own list, not under it.)
        assert!(at.y >= section.y - 1., "{name}'s row {at:?} is not in {section:?}");
        assert!(at.y + at.height <= section.y + section.height + 1., "{name}'s row {at:?} left {section:?}");
    }
    // (Above the person's own sessions: the sidebar's list is its own node.)
    let list = app.bounds("#shell-sidebar >> #sidebar");
    let umi = row(&mut app, "Umi").expect("Umi's row");
    assert!(umi.y + umi.height <= list.y, "the bots sit above the sessions: {umi:?} vs {list:?}");
}

#[test]
fn a_bot_row_is_one_line_tall_with_its_content_centred() {
    let mut app = shell_with_bots();
    // (Issue #22. A bot's row is an activity row's height, not a session's
    // two-line one, and what it holds — its name, its handle beside it, its
    // state badge, its corner — sits across its middle rather than at its
    // top.)
    for (name, handle) in [("Sora", "@sora"), ("Umi", "@umi")] {
        let at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        let row_id = app
            .find(&format!("#shell-sidebar >> #sidebar-bots >> role:button \"{name}\""))
            .unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        assert!((at.height - 30.).abs() < 1.,"{name}'s row is one line tall, not {at:?}");
        let middle = at.y + at.height / 2.;
        let words = texts(&mut app, row_id);
        let (_handle, handle_at) = words
            .iter()
            .find(|(words, _)| words == handle)
            .cloned()
            .unwrap_or_else(|| panic!("{name}'s handle beside its name:\n{}", app.tree()));
        // (Its handle beside its name, one line for both.)
        assert!(handle_at.height < 20., "{name}'s handle is one line: {handle_at:?}");
        assert!(
            (handle_at.y + handle_at.height / 2. - middle).abs() < 4.,
            "{name}'s handle sits on its row's middle ({middle}), not {handle_at:?}"
        );
        // (And so does its name.)
        let (_words, name_at) = words
            .iter()
            .find(|(words, _)| words == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name}'s name:\n{}", app.tree()));
        assert!(
            (name_at.y + name_at.height / 2. - middle).abs() < 4.,
            "{name}'s name sits on its row's middle ({middle}), not {name_at:?}"
        );
    }
}

#[test]
fn a_bot_made_while_the_app_runs_becomes_a_row_without_a_restart() {
    let mut app = shell();
    assert!(row(&mut app, "Kite").is_none(), "Kite is not there yet:\n{}", app.tree());
    // (Two bots there first, so the row joins a section that shows.)
    assert!(app.host.run_command("fixture.bots"), "no command fixture.bots");
    app.frames(20);
    assert!(app.host.run_command("fixture.new_bot"), "no command fixture.new_bot");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        row(&mut app, "Kite").is_some(),
        "a bot made over IPC is a row at once:\n{}",
        app.tree()
    );
    // (The ones there before stay.)
    assert!(row(&mut app, "Sora").is_some());
}

#[test]
fn a_click_on_a_bot_opens_its_conversation() {
    let mut app = shell_with_bots();
    assert!(row(&mut app, "Sora").is_some());
    app.click("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"");
    app.frames(20);
    assert_eq!(
        route_session(&app).as_deref(),
        Some("bot-sora"),
        "{}\n{}",
        app.error().unwrap_or_default(),
        app.tree()
    );
}

#[test]
fn a_rows_state_is_its_conversations() {
    let mut app = shell_with_bots();
    // (Sora's conversation, made working: its own chat row, as the host
    // publishes it.)
    assert!(app.host.run_command("fixture.sora_working"), "no command fixture.sora_working");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(row(&mut app, "Sora").is_some(), "{}", app.tree());
    assert!(
        app.find("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\" >> \"Working\"").is_some(),
        "the bot's state badge:\n{}",
        app.tree()
    );
    // Asking, the row says that instead.
    assert!(app.host.run_command("fixture.sora_input"), "no command fixture.sora_input");
    app.frames(20);
    assert!(
        app.find("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\" >> \"Input\"").is_some(),
        "the badge follows the conversation:\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_row_carries_how_many_threads_run() {
    let mut app = shell_with_bots();
    // (Issue #24. The count an activity row's pill carries: the bot's
    // conversation's subagents and its working side chats.)
    let sora = "#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"";
    assert!(app.find(&format!("{sora} >> \"Subagent running\"")).is_none(), "nothing runs yet:\n{}", app.tree());
    assert!(app.host.run_command("fixture.sora_threads"), "no command fixture.sora_threads");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{sora} >> \"3 subagents running\"")).is_some(),
        "the bot's running threads, beside its state:\n{}",
        app.tree()
    );
    // (Umi's conversation runs nothing: its row carries no pill.)
    assert!(
        app.find("#shell-sidebar >> #sidebar-bots >> role:button \"Umi\" >> \"Subagent running\"").is_none(),
        "only the bot with threads:\n{}",
        app.tree()
    );
    // (The badge stays inside the row, not over its corner.)
    let row_at = row(&mut app, "Sora").expect("Sora's row");
    let badge = app.bounds(&format!("{sora} >> \"3 subagents running\""));
    assert!(badge.x >= row_at.x && badge.x + badge.width <= row_at.x + row_at.width + 1., "the pill sits in the row: {badge:?} vs {row_at:?}");
}

#[test]
fn a_bot_rows_context_is_not_a_ring() {
    // (Issue #59. The open conversation reports its context, as the chat's
    // row carries it, and the bot's row wears no ring for it: the row is its
    // avatar, name, handle, state and running threads. The ring was the
    // row's only canvas; its state's glyph (a shader while working, an SVG
    // when done) and its badge stay.)
    let mut app = shell_with_bots();
    app.click("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"");
    app.frames(20);
    assert!(app.host.run_command("fixture.sora_context"), "no command fixture.sora_context");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    let sora = "#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"";
    // (Its state is still the row's: the ring took nothing else with it.)
    assert!(
        app.find(&format!("{sora} >> \"Working\"")).is_some(),
        "the bot's state badge:\n{}",
        app.tree()
    );
    let row_id = app.find(sora).unwrap_or_else(|| panic!("no row for Sora:\n{}", app.tree()));
    let canvases = {
        let scene = app.ui.scene.borrow();
        let mut canvases = 0;
        let mut stack = vec![row_id];
        while let Some(id) = stack.pop() {
            if matches!(scene.kind(id), zgx::scene::NodeKind::Canvas(_)) {
                canvases += 1;
            }
            stack.extend(scene.children(id).iter().copied());
        }
        canvases
    };
    assert_eq!(canvases, 0, "the bot's row draws no context ring:\n{}", app.tree());
}

#[test]
fn a_bot_conversation_is_not_a_chat_of_the_activity_list() {
    // (Issue #24: its own row in the bots' section already is it, so the
    // Activity list leaves it out; the person's chats stay.)
    let mut app = shell_with_bots();
    app.host
        .set_state("screens/shell/activity.luau::shell_sidebar_activity", Value::Bool(true))
        .expect("the activity view's state");
    app.frames(40);
    assert!(app.error().is_none(), "{:?}", app.error());
    let sidebar = "#shell-sidebar";
    for gone in ["Sora's conversation", "Umi's conversation"] {
        assert!(
            app.find(&format!("{sidebar} >> role:button \"{gone}\"")).is_none(),
            "{gone} belongs to its bot's row only:\n{}",
            app.tree()
        );
    }
    // (The bots' own rows are there, and so is every ordinary chat.)
    assert!(row(&mut app, "Sora").is_some(), "{}", app.tree());
    assert!(
        app.find(&format!("{sidebar} >> role:button \"Write the docs\"")).is_some(),
        "the person's chats are untouched:\n{}",
        app.tree()
    );
}
