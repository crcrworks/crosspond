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
    // state's glyph, its corner — sits across its middle rather than at its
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

/// The shell with the bots the row's layout is read on (`fixture.bot_rows`):
/// one working and counting its threads, one idle, one with a long name.
fn shell_with_bot_rows() -> TestApp {
    let mut app = shell();
    assert!(app.host.run_command("fixture.bot_rows"), "no command fixture.bot_rows");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    app
}

/// The selector of the row of the bot named `name`.
fn row_of(name: &str) -> String {
    format!("#shell-sidebar >> #sidebar-bots >> role:button \"{name}\"")
}

/// Where the bot's name and its handle were laid out in its row: the two
/// halves of its identity (issue #104).
fn identity(app: &mut TestApp, name: &str, handle: &str) -> (zgx::scene::Rect, zgx::scene::Rect) {
    let id = app.find(&row_of(name)).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
    let mut name_at = None;
    let mut handle_at = None;
    for (word, at) in texts(app, id) {
        if word == name {
            name_at = Some(at);
        } else if word == handle {
            handle_at = Some(at);
        }
    }
    match (name_at, handle_at) {
        (Some(name_at), Some(handle_at)) => (name_at, handle_at),
        _ => panic!("{name} and its {handle} in its row:\n{}", app.tree()),
    }
}

/// The gap between the name's right edge and the handle's left, as the row
/// lays them out: the row's own small gap (`space.tight`, 6), whatever state
/// the bot is in and however many threads it runs.
fn identity_gap(app: &mut TestApp, name: &str, handle: &str) -> f32 {
    let (name_at, handle_at) = identity(app, name, handle);
    handle_at.x - (name_at.x + name_at.width)
}

#[test]
fn a_bots_handle_sits_beside_its_name() {
    // (Issue #104. The handle reads as part of the bot's identity — a small
    // gap after its name — rather than as a trailing status element: the
    // row's free width opens after both, not between them.)
    let mut app = shell_with_bot_rows();
    for (name, handle) in [("Sora", "@sora"), ("Umi", "@umi")] {
        let gap = identity_gap(&mut app, name, handle);
        assert!(
            (gap - 6.).abs() < 1.5,
            "{name}'s handle sits one small gap after its name, not {gap}:\n{}",
            app.tree()
        );
        // (And it is not pushed out to the row's trailing edge: Sora's row
        // carries its state and its threads after the handle.)
        let row_at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        let (_name_at, handle_at) = identity(&mut app, name, handle);
        assert!(
            handle_at.x + handle_at.width <= row_at.x + row_at.width - 1.,
            "{name}'s handle stays in its row: {handle_at:?} vs {row_at:?}"
        );
    }
    // (The working bot's threads are still the row's last words: the count
    // did not take the handle's place beside the name.)
    let (_name_at, sora_handle) = identity(&mut app, "Sora", "@sora");
    let count = app
        .bounds(&format!("{} >> \"3 subagents running\"", row_of("Sora")));
    assert!(sora_handle.x + sora_handle.width <= count.x, "the handle is before the count: {sora_handle:?} vs {count:?}");
}

#[test]
fn a_bots_handle_keeps_its_place_through_every_state() {
    // (Issue #104: idle, working, waiting, asking, failed, done, and with a
    // running-thread count — none of them moves the handle away from the
    // name, though each trails the row with words of its own width.)
    let mut app = shell_with_bot_rows();
    let idle = identity_gap(&mut app, "Umi", "@umi");
    assert!((idle - 6.).abs() < 1.5, "Umi is idle, its handle one gap after its name: {idle}");
    let mut seen = vec![];
    for command in [
        "fixture.sora_working",
        "fixture.sora_waiting",
        "fixture.sora_input",
        "fixture.sora_approval",
        "fixture.sora_failed",
        "fixture.sora_done",
        "fixture.sora_threads",
    ] {
        assert!(app.host.run_command(command), "no command {command}");
        app.frames(20);
        assert!(app.error().is_none(), "{command}: {:?}", app.error());
        seen.push((command, identity_gap(&mut app, "Sora", "@sora")));
    }
    for (command, gap) in seen {
        assert!(
            (gap - idle).abs() < 1.,
            "after {command} Sora's handle is {gap} from its name, not {idle} as when idle:\n{}",
            app.tree()
        );
    }
}

#[test]
fn a_long_name_fades_before_the_handle_as_the_row_narrows() {
    // (Issue #104: the identity gives up its width before what trails the
    // row does. The name fades — what a row's long title does — and the
    // handle keeps its whole text beside what is left of the name; neither
    // runs under the row's trailing indicators.)
    let mut app = shell_with_bot_rows();
    let name = "Nimbus Collective";
    let handle = "@nimbus-collective";
    let (name_wide, handle_wide) = identity(&mut app, name, handle);
    let wide_row = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
    // (The sidebar's narrowest, ds.Sidebar's MIN_W.)
    app.host
        .set_state("shell_sidebar_width", Value::Num(242.))
        .expect("the sidebar's width");
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    let row_at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
    // (ds.Sidebar's MIN_W is 242: the sidebar lays its rows 226 wide there.)
    assert!(
        row_at.width <= 230. && row_at.width < wide_row.width - 10.,
        "the sidebar at its narrowest: {row_at:?} against {wide_row:?}"
    );
    let (name_narrow, handle_narrow) = identity(&mut app, name, handle);
    // (The name gave way: it shows less than it did with room.)
    assert!(
        name_narrow.width < name_wide.width - 8.,
        "the name fades as the row narrows: {name_narrow:?} against {name_wide:?}\n{}",
        app.tree()
    );
    assert!(name_narrow.width > 8., "the name is still read, not gone: {name_narrow:?}");
    // (The handle kept its whole width, beside the name and inside the row.)
    assert!(
        (handle_narrow.width - handle_wide.width).abs() < 1.,
        "the handle is whole: {handle_narrow:?} against {handle_wide:?}"
    );
    assert!(
        handle_narrow.x + handle_narrow.width <= row_at.x + row_at.width - 1.,
        "the handle stays in its row: {handle_narrow:?} vs {row_at:?}"
    );
    let gap = handle_narrow.x - (name_narrow.x + name_narrow.width);
    assert!(
        (gap - 6.).abs() < 1.5,
        "the handle is still one small gap after the name, not {gap}:\n{}",
        app.tree()
    );
}

#[test]
fn a_compact_bot_row_keeps_its_content_and_height() {
    // (Issue #104: a compact row shows no handle, as it showed none before
    // — one line, its name alone.)
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("bot_row_fixture.luau")));
    app.ui.scene.borrow_mut().resize(300., 200.);
    app.frames(20);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    // (The row's own name: what a click or a reader finds it by.)
    let full = "#bot-row-full >> role:button \"Sora\"";
    let compact = "#bot-row-compact >> role:button \"Sora\"";
    for (what, selector, handle_shown) in [("full", full, true), ("compact", compact, false)] {
        let at = app.bounds(selector);
        assert!((at.height - 30.).abs() < 1., "the {what} row is one line tall: {at:?}");
        assert_eq!(
            app.find(&format!("{selector} >> \"@sora\"")).is_some(),
            handle_shown,
            "the {what} row's handle:\n{}",
            app.tree()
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
    // publishes it. The row's corner wears its state's ring, and no word says
    // it beside the glyph (issue #249) — the corner carries the state's name
    // itself, as a chat row's corner does, so a reader still hears it.)
    assert!(app.host.run_command("fixture.sora_working"), "no command fixture.sora_working");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(row(&mut app, "Sora").is_some(), "{}", app.tree());
    let sora = row_of("Sora");
    let corner = format!("{sora} >> #bot-corner-sora");
    assert!(
        app.find(&format!("{sora} >> role:text \"Working\"")).is_none(),
        "the state is its glyph, not a word beside it:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{sora} >> role:group \"Working\"")).is_some(),
        "the corner names the state it draws:\n{}",
        app.tree()
    );
    let held = app
        .find(&corner)
        .unwrap_or_else(|| panic!("no corner on Sora's row:\n{}", app.tree()));
    assert!(
        !app.ui.scene.borrow().children(held).is_empty(),
        "the working ring stands in the corner:\n{}",
        app.tree()
    );
    // Asking, the row's corner says that instead — the state's own glyph in
    // the same 14-point slot — and still no word.
    assert!(app.host.run_command("fixture.sora_input"), "no command fixture.sora_input");
    app.frames(20);
    assert!(
        app.find(&format!("{sora} >> role:text \"Input\"")).is_none(),
        "the glyph follows the conversation, not a word:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{corner} >> role:img")).is_some(),
        "the asking glyph stands in the corner:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{sora} >> role:group \"Awaiting Input\"")).is_some(),
        "the corner's name follows the state:\n{}",
        app.tree()
    );
    assert!(
        (app.bounds(&corner).width - 14.).abs() < 1.,
        "the corner keeps its 14-point slot:\n{}",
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
    // (Its state is still the row's, drawn as its glyph alone: the corner's
    // ring takes nothing else with it, and no word joins it (issue #249).)
    let corner = format!("{sora} >> #bot-corner-sora");
    assert!(
        app.find(&format!("{sora} >> role:text \"Working\"")).is_none(),
        "no word says the state beside its glyph:\n{}",
        app.tree()
    );
    assert!(
        (app.bounds(&corner).width - 14.).abs() < 1.,
        "the corner's 14-point slot stands:\n{}",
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

/// Whether the node paints its box with a fragment shader (the working
/// ring's dashed fill).
fn draws_shader(kind: &zgx::scene::NodeKind) -> bool {
    use zgx::scene::NodeKind;
    let quad = match kind {
        NodeKind::Quad(quad) => quad,
        NodeKind::Panel { quad, .. } => quad,
        _ => return false,
    };
    matches!(
        quad.decoration.as_ref().and_then(|decoration| decoration.background.as_ref()),
        Some(zgx::decoration::Background::Shader(_))
    )
}

/// How many nodes of `kind` stand under `root` (a row's corner draws its
/// state's glyph: a shader while working, an SVG when settled).
fn count_kind(app: &TestApp, root: zgx::scene::NodeId, kind: fn(&zgx::scene::NodeKind) -> bool) -> usize {
    let scene = app.ui.scene.borrow();
    let mut n = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if kind(scene.kind(id)) {
            n += 1;
        }
        stack.extend(scene.children(id).iter().copied());
    }
    n
}

#[test]
fn a_bots_corner_glyph_follows_its_state_in_place() {
    // (Issue #161: the corner read its kind once, as the row was built, so a
    // bot first seen working wore its ring forever — done's check joined it
    // and no word was needed for the change. The glyph follows the state
    // now, and it is the row's only word on it (issue #249).)
    let mut app = shell_with_bots();
    let sora = row_of("Sora");
    let id = app.find(&sora).unwrap_or_else(|| panic!("no row for Sora:\n{}", app.tree()));
    let svg = |kind: &zgx::scene::NodeKind| matches!(kind, zgx::scene::NodeKind::Svg(_));
    let working = count_kind(&app, id, svg);
    assert!(app.host.run_command("fixture.sora_done"), "no command fixture.sora_done");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{sora} >> role:text \"Done\"")).is_none(),
        "the check says done; no word joins it:\n{}",
        app.tree()
    );
    let done = count_kind(&app, id, svg);
    assert_eq!(
        done,
        working + 1,
        "the corner draws done's glyph, not the ring it was built with ({working} SVGs while working, {done} now):\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_row_says_how_many_messages_wait_unread() {
    // (Issue #161: the engine counts a chat's unread messages on its row, so
    // a bot's row says how many wait, clamped as every count pill clamps.)
    let mut app = shell_with_bots();
    let sora = "#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"";
    assert!(
        app.find(&format!("{sora} >> \"unread message\"")).is_none(),
        "nothing waits yet:\n{}",
        app.tree()
    );
    assert!(app.host.run_command("fixture.unread"), "no command fixture.unread");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{sora} >> \"120 unread messages\"")).is_some(),
        "the bot's unread count, beside its state:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{sora} >> \"99+\"")).is_some(),
        "past 99 the pill says 99+, as every count does:\n{}",
        app.tree()
    );
    // (The person's own chat row carries its count too.)
    assert!(
        app.find("#shell-sidebar >> role:button \"Fix the build\" >> \"3 unread messages\" >> \"3\"").is_some(),
        "a chat's unread count:\n{}",
        app.tree()
    );
}

#[test]
fn a_rows_thread_count_stands_beside_its_background_mark() {
    // (Issues #161, #233: the count of running threads is the numeral beside
    // the background's layered mark — one mark, waiting's own, never a second
    // working ring.)
    let mut app = shell_with_bot_rows();
    let row = row_of("Sora");
    let mark = format!("{row} >> \"3 subagents running\"");
    let id = app.find(&mark).unwrap_or_else(|| panic!("no thread count:\n{}", app.tree()));
    let svg = count_kind(&app, id, |kind| matches!(kind, zgx::scene::NodeKind::Svg(_)));
    let shader = count_kind(&app, id, draws_shader);
    assert_eq!(svg, 1, "the background mark is a glyph, not a ring:\n{}", app.tree());
    assert_eq!(shader, 0, "no working ring carries the count:\n{}", app.tree());
    let glyph = app.bounds(&format!("{mark} >> role:img"));
    let digit = app.bounds(&format!("{mark} >> \"3\""));
    assert!(
        glyph.x + glyph.width <= digit.x,
        "the numeral follows the mark, in one indicator: {digit:?} after {glyph:?}\n{}",
        app.tree()
    );
    assert!(
        digit.x > glyph.x && digit.x + digit.width <= glyph.x + glyph.width + 24.,
        "the numeral stays in the mark's room: {digit:?} in {glyph:?}"
    );
}

#[test]
fn a_waiting_bot_wears_the_backgrounds_mark_not_the_working_ring() {
    // (Issue #233: a chat waiting on its background threads wears the
    // background treatment — a layered glyph in its own hue — where working
    // keeps its ring.)
    let mut app = shell_with_bots();
    let sora = row_of("Sora");
    assert!(app.host.run_command("fixture.sora_waiting"), "no command fixture.sora_waiting");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    let corner = format!("{sora} >> #bot-corner-sora");
    let id = app.find(&corner).unwrap_or_else(|| panic!("no corner on Sora's row:\n{}", app.tree()));
    let svg = count_kind(&app, id, |kind| matches!(kind, zgx::scene::NodeKind::Svg(_)));
    let shader = count_kind(&app, id, draws_shader);
    assert_eq!(shader, 0, "waiting draws no working ring:\n{}", app.tree());
    assert_eq!(svg, 1, "waiting draws the background's glyph:\n{}", app.tree());
    assert!(
        app.find(&format!("{sora} >> role:group \"Waiting\"")).is_some(),
        "the corner still names the state:\n{}",
        app.tree()
    );
}
