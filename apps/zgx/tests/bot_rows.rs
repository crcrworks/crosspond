//! The bots' section of the sidebar renders its rows (ADR 0009), on the
//! shell's own fixture (ui/shell_fixture.luau): a row per bot (no heading
//! over them, issue #890) for the bots there at start and for one made while
//! the app runs, a click opening the bot's Dashboard, and every chat's state
//! and unread count on its own chat row rather than copied onto the bot's row
//! (issue #575).
//!
//! The shell hands `ds.Sidebar` a **computed** (`screens/shell/sidebar`'s
//! `bots`, a `ui.computed`), which is a state userdata rather than a list:
//! `ds.Sidebar` read it as a table when the prop was neither a function nor a
//! table, so `ui.each`'s list was right (`#` of a state is its value's length —
//! the heading showed, with its count) while each row's `cur()` looped over
//! the userdata and errored, so no row ever appeared. Issue #17.

use std::path::PathBuf;

use zgx::input::{InputEvent, Key, Modifiers, PointerButton};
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

/// The route's path, as `screens/shell/route` keeps it (`/bot/<id>`, a
/// Dashboard; `/session/<id>`, a chat).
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

#[test]
fn the_bots_there_at_start_are_rows_in_the_bots_section() {
    let mut app = shell_with_bots();
    let section = bots_section(&mut app).unwrap_or_else(|| panic!("no bots section:\n{}", app.tree()));
    // No heading over the rows (issue #890).
    assert!(
        app.find("#shell-sidebar >> #sidebar-bots >> \"Bots\"").is_none(),
        "the section has a heading:\n{}",
        app.tree()
    );
    // One row per bot, each showing its name.
    for name in ["Sora", "Umi"] {
        let at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        assert!(at.height > 0., "{name}'s row has no height: {at:?}");
        // (In the section: above the sidebar's own list, not under it.)
        assert!(at.y >= section.y - 1., "{name}'s row {at:?} is not in {section:?}");
        assert!(at.y + at.height <= section.y + section.height + 1., "{name}'s row {at:?} left {section:?}");
    }
    // (Under the Bots / Chats tabs, which own the sidebar's top; issue #748.)
    let tabs = app.bounds("#shell-sidebar >> #sidebar-tabs");
    let umi = row(&mut app, "Umi").expect("Umi's row");
    assert!(
        umi.y >= tabs.y + tabs.height,
        "the bots sit under the tabs: {umi:?} vs {tabs:?}"
    );
}

#[test]
fn a_bot_row_is_one_line_tall_with_its_content_centred() {
    let mut app = shell_with_bots();
    // (Issue #22. A bot's row is an activity row's height, not a session's
    // two-line one, and what it holds — its name, where it runs, its `+` —
    // sits across its middle rather than at its top. Its name is its whole
    // identity (issue #349): its handle is not beside it.)
    for name in ["Sora", "Umi"] {
        let at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        let row_id = app
            .find(&format!("#shell-sidebar >> #sidebar-bots >> role:button \"{name}\""))
            .unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        assert!((at.height - 30.).abs() < 1.,"{name}'s row is one line tall, not {at:?}");
        let middle = at.y + at.height / 2.;
        let words = texts(&mut app, row_id);
        assert!(
            !words.iter().any(|(word, _)| word.starts_with('@')),
            "{name}'s row says no handle:\n{}",
            app.tree()
        );
        // (Its name on the row's middle, one line tall.)
        let (_words, name_at) = words
            .iter()
            .find(|(words, _)| words == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name}'s name:\n{}", app.tree()));
        assert!(name_at.height < 20., "{name}'s name is one line: {name_at:?}");
        assert!(
            (name_at.y + name_at.height / 2. - middle).abs() < 4.,
            "{name}'s name sits on its row's middle ({middle}), not {name_at:?}"
        );
    }
}

/// The shell with the bots the row's layout is read on (`fixture.bot_rows`):
/// one working with threads running in its conversation, one idle, one with a
/// long name.
fn shell_with_bot_rows() -> TestApp {
    let mut app = shell();
    assert!(app.host.run_command("fixture.bot_rows"), "no command fixture.bot_rows");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    app
}

/// The shell with a bot's chats hanging under its row (`fixture.bot_chats`):
/// Sora's conversation and two of Umi's, each a row of its own.
fn shell_with_bot_chats() -> TestApp {
    let app = shell();
    assert!(app.host.run_command("fixture.bot_chats"), "no command fixture.bot_chats");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    app
}

/// The selector of the row of the bot named `name`.
fn row_of(name: &str) -> String {
    format!("#shell-sidebar >> #sidebar-bots >> role:button \"{name}\"")
}

/// The selector of a bot's chat row under its bot (`ds/bot_row`'s
/// `#bot-chat-<id>`), which is where a chat's own marks — its unread count and
/// the threads it runs — stand.
fn chat_row_of(id: &str) -> String {
    format!("#bot-chat-{id}")
}

/// The bot's name, where its row laid it out (issue #349: its name is its
/// whole identity now, so this is what a row's head is read by).
fn name_at(app: &mut TestApp, name: &str) -> zgx::scene::Rect {
    let id = app.find(&row_of(name)).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
    texts(app, id)
        .into_iter()
        .find(|(word, _)| word == name)
        .map(|(_, at)| at)
        .unwrap_or_else(|| panic!("no name {name} in its row:\n{}", app.tree()))
}

/// The `@handle`s a row still says, if any: a bot's row says none (issue
/// #349).
fn handles_in(app: &mut TestApp, name: &str) -> Vec<String> {
    let id = app.find(&row_of(name)).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
    texts(app, id)
        .into_iter()
        .map(|(word, _)| word)
        .filter(|word| word.starts_with('@'))
        .collect()
}

#[test]
fn a_bot_row_says_its_name_and_no_handle() {
    // (Issue #349. The `@handle` beside the name said the same bot again and
    // took the width the name needs: the row is its name, and what trails it
    // — where it runs, its `+` (issues #545, #575).)
    let mut app = shell_with_bot_rows();
    for name in ["Sora", "Umi", "Nimbus Collective Archive Assistant"] {
        let at = name_at(&mut app, name);
        let row_at = row(&mut app, name).unwrap_or_else(|| panic!("no row for {name}:\n{}", app.tree()));
        assert!(
            handles_in(&mut app, name).is_empty(),
            "{name}'s row says no handle:\n{}",
            app.tree()
        );
        assert!(at.width > 8., "{name}'s name is read, not gone: {at:?}");
        assert!(
            at.x + at.width <= row_at.x + row_at.width - 1.,
            "{name}'s name stays in its row: {at:?} vs {row_at:?}"
        );
    }
    // (The name has the head of the row to itself: what trails it — where it
    // runs, its `+` — keeps the far edge.)
    let sora = name_at(&mut app, "Sora");
    let plus = app.bounds(&format!("{sora_row} >> #bot-new-chat-sora", sora_row = row_of("Sora")));
    assert!(sora.x + sora.width <= plus.x, "the name is before the `+`: {sora:?} vs {plus:?}");
}

#[test]
fn a_bots_name_holds_the_head_of_its_row_through_every_state() {
    // (Issues #104, #349: idle, working, waiting, asking, failed, done, and
    // with threads running in its conversation — each is its chat's mark, and
    // none of them moves the bot's name off the row's head.)
    let mut app = shell_with_bot_rows();
    let umi = name_at(&mut app, "Umi");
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
        assert!(
            handles_in(&mut app, "Sora").is_empty(),
            "after {command} Sora's row still says no handle:\n{}",
            app.tree()
        );
        seen.push((command, name_at(&mut app, "Sora")));
    }
    for (command, at) in seen {
        assert!(
            (at.x - umi.x).abs() < 1.,
            "after {command} Sora's name starts at {at:?}, not at Umi's {umi:?}:\n{}",
            app.tree()
        );
    }
}

#[test]
fn a_long_name_fades_as_the_row_narrows() {
    // (Issues #104, #349: the name is what gives up its width as the row
    // narrows — it fades, as a long title does — and it neither runs under
    // the row's trailing marks nor out of the row, since the handle that
    // used to sit beside it no longer takes its room.)
    let mut app = shell_with_bot_rows();
    let name = "Nimbus Collective Archive Assistant";
    let wide = name_at(&mut app, name);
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
    let narrow = name_at(&mut app, name);
    // (The name gave way: it shows less than it did with room.)
    assert!(
        narrow.width < wide.width - 8.,
        "the name fades as the row narrows: {narrow:?} against {wide:?}\n{}",
        app.tree()
    );
    assert!(narrow.width > 8., "the name is still read, not gone: {narrow:?}");
    assert!(
        narrow.x + narrow.width <= row_at.x + row_at.width - 1.,
        "the name stays in its row: {narrow:?} vs {row_at:?}"
    );
    // (And no handle appears where the name gave way.)
    assert!(
        handles_in(&mut app, name).is_empty(),
        "the narrow row still says no handle:\n{}",
        app.tree()
    );
}

#[test]
fn a_compact_bot_row_keeps_its_content_and_height() {
    // (Issue #104: a compact row is one line, its name alone; issue #349: the
    // full row says its name alone too.)
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("bot_row_fixture.luau")));
    app.ui.scene.borrow_mut().resize(300., 200.);
    app.frames(20);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    // (The row's own name: what a click or a reader finds it by.)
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
    // (Issue #776. The 22-point avatar centred in the row's 30-point leading
    // slot ends 4 points before the slot does, so the name right after the
    // slot stood only 4 points from the avatar — half the 8 points
    // (`$space.2`) every other avatar-and-name pairing keeps (`ds.People`'s
    // Person, a speaker card, the sidebar's own bot drag preview), and the
    // same 8 a session row's 14-point mark centred in the slot keeps before
    // its title. The name now starts 34 points in: the slot (30) plus
    // `$space.1` (4), so avatar-to-name is 8.)
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("bot_row_fixture.luau")));
    app.ui.scene.borrow_mut().resize(300., 200.);
    app.frames(20);
    assert!(app.error().is_none(), "the fixture errored: {:?}", app.error());
    for what in ["full", "compact"] {
        let selector = format!("#bot-row-{what} >> role:button \"Sora\"");
        let at = app.bounds(&selector);
        let id = app.find(&selector).unwrap_or_else(|| panic!("no {what} row: {}", app.tree()));
        let (_words, name_at) = texts(&mut app, id)
            .into_iter()
            .find(|(words, _)| words == "Sora")
            .unwrap_or_else(|| panic!("no name in the {what} row: {}", app.tree()));
        assert!(
            (name_at.x - at.x - 34.).abs() < 1.,
            "the {what} row's name starts 34 points in (8 past its avatar's right edge), not {:?} in row {:?}",
            name_at.x - at.x,
            at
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
fn a_click_on_a_bot_opens_its_dashboard() {
    // (Issue #425, Phase 1 / ADR 0074: the row is the bot, not a chat, so a
    // click opens its Dashboard (`/bot/:id`). Its conversations hang under
    // the row since Phase 3, each a row of its own to open.)
    let mut app = shell_with_bots();
    assert!(row(&mut app, "Sora").is_some());
    app.click("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"");
    app.frames(20);
    assert_eq!(
        route_path(&app).as_deref(),
        Some("/bot/sora"),
        "{}\n{}",
        app.error().unwrap_or_default(),
        app.tree()
    );
}

#[test]
fn a_bot_rows_state_is_its_chats() {
    let mut app = shell_with_bots();
    // (Issue #575: Sora's conversation is working, and that is its own chat
    // row's state — not the bot's row's. The chat's corner wears the state's
    // ring and names it for a reader that cannot see the glyph; the bot's row
    // has no corner of its own.)
    assert!(app.host.run_command("fixture.sora_working"), "no command fixture.sora_working");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(row(&mut app, "Sora").is_some(), "{}", app.tree());
    let sora = row_of("Sora");
    let chat = chat_row_of("bot-sora");
    assert!(
        app.find(&format!("{sora} >> #bot-corner-sora")).is_none(),
        "the bot's row has no state corner:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{sora} >> role:group \"Working\"")).is_none(),
        "the bot's row copies no state from its chat:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{chat} >> role:group \"Working\"")).is_some(),
        "the chat row names the state it draws:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{chat} >> role:text \"Working\"")).is_none(),
        "the state is its glyph, not a word beside it:\n{}",
        app.tree()
    );
    // Asking, the chat's corner says that instead — the state's own glyph in
    // the same 16-point slot — and still no word, on either row.
    assert!(app.host.run_command("fixture.sora_input"), "no command fixture.sora_input");
    app.frames(20);
    assert!(
        app.find(&format!("{chat} >> role:text \"Input\"")).is_none(),
        "the glyph follows the conversation, not a word:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{chat} >> role:group \"Awaiting Input\" >> role:img")).is_some(),
        "the asking glyph stands in the chat's corner:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{sora} >> role:group \"Awaiting Input\"")).is_none(),
        "the bot's row still says no state:\n{}",
        app.tree()
    );
    assert!(
        (app.bounds(&format!("{chat} >> role:group \"Awaiting Input\"")).width - 16.).abs() < 1.,
        "the chat's corner keeps its 16-point slot:\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_rows_threads_are_its_chats_to_say() {
    // (Issue #545. Since #425's Phase 3 every chat of a bot is a row under it
    // and the count of running threads belongs to the conversation that runs
    // them, so the bot's row carries none: drawn on both, the same mark and
    // the same number stood a few points apart and read as two pieces of work.)
    let mut app = shell_with_bot_chats();
    let sora = row_of("Sora");
    assert!(
        app.find(&format!("{sora} >> \"subagent running\"")).is_none(),
        "no count on the bot's row:\n{}",
        app.tree()
    );
    assert!(app.host.run_command("fixture.sora_threads"), "no command fixture.sora_threads");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{sora} >> \"3 subagents running\"")).is_none(),
        "the bot's row counts no threads of its own:\n{}",
        app.tree()
    );
    // (Its chat's row — the conversation that runs them — says the count.)
    assert!(
        app.find(&format!("{} >> \"3 subagents running\"", chat_row_of("bot-sora"))).is_some(),
        "the chat row carries the count it runs:\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_rows_context_is_not_a_ring() {
    // (Issue #59. The open conversation reports its context, and the bot's row
    // draws no ring for it: the row is its avatar, name, where it runs and its
    // `+`. Since issues #545 and #575 the state and unread count are its
    // chat's, not the bot row's.)
    let mut app = shell_with_bots();
    app.click("#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"");
    app.frames(20);
    assert!(app.host.run_command("fixture.sora_context"), "no command fixture.sora_context");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    let sora = "#shell-sidebar >> #sidebar-bots >> role:button \"Sora\"";
    assert!(
        app.find(&format!("{sora} >> #bot-corner-sora")).is_none(),
        "the bot's row has no corner to draw a context ring on:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{} >> role:group \"Working\"", chat_row_of("bot-sora"))).is_some(),
        "its chat row still says the state:\n{}",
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
    let sidebar = "#shell-sidebar >> #sidebar";
    for gone in ["Sora's conversation", "Umi's conversation"] {
        assert!(
            app.find(&format!("{sidebar} >> role:button \"{gone}\"")).is_none(),
            "{gone} belongs under its bot's row, not in the Activity list:\n{}",
            app.tree()
        );
    }
    // (The bots' own rows are there and their chats hang under them; the
    // person's own chats are untouched on the Chats tab.)
    assert!(row(&mut app, "Sora").is_some(), "{}", app.tree());
    assert!(
        app.find(&chat_row_of("bot-sora")).is_some(),
        "the bot's chat is under its row:\n{}",
        app.tree()
    );
    app.click("#shell-sidebar >> #sidebar-tabs >> role:radio \"Chats\"");
    app.frames(20);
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
fn a_bot_chats_corner_glyph_follows_its_state_in_place() {
    // (Issue #161: the corner read its kind once, as the row was built, so a
    // chat first seen working wore its ring forever — done's check joined it
    // and no word was needed for the change. The glyph follows the state now,
    // and it is the row's only word on it (issue #249). Since issue #575 it is
    // the chat's own row, not the bot's above it.)
    let mut app = shell_with_bots();
    let chat = chat_row_of("bot-sora");
    let id = app.find(&chat).unwrap_or_else(|| panic!("no chat row for Sora:\n{}", app.tree()));
    let svg = |kind: &zgx::scene::NodeKind| matches!(kind, zgx::scene::NodeKind::Svg(_));
    let working = count_kind(&app, id, svg);
    assert!(app.host.run_command("fixture.sora_done"), "no command fixture.sora_done");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{chat} >> role:text \"Done\"")).is_none(),
        "the check says done; no word joins it:\n{}",
        app.tree()
    );
    let id = app.find(&chat).unwrap_or_else(|| panic!("no chat row for Sora after done:\n{}", app.tree()));
    let done = count_kind(&app, id, svg);
    assert_eq!(
        done,
        working + 1,
        "the corner draws done's glyph, not the ring it was built with ({working} SVGs while working, {done} now):\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_rows_chats_say_how_many_messages_wait_unread() {
    // (Issue #161: the engine counts a chat's unread messages on its row, and
    // issue #575 says the chat row is where they are read — the bot's row
    // copies none.)
    let mut app = shell_with_bots();
    let sora = row_of("Sora");
    let chat = chat_row_of("bot-sora");
    assert!(
        app.find(&format!("{sora} >> \"unread message\"")).is_none(),
        "nothing waits yet, and no count on the bot's row:\n{}",
        app.tree()
    );
    assert!(app.host.run_command("fixture.unread"), "no command fixture.unread");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{sora} >> \"unread message\"")).is_none(),
        "the bot's row copies no unread count:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{chat} >> \"120 unread messages\"")).is_some(),
        "the chat's unread count sits on the chat's row:\n{}",
        app.tree()
    );
    assert!(
        app.find(&format!("{chat} >> \"99+\"")).is_some(),
        "past 99 the pill says 99+, as every count does:\n{}",
        app.tree()
    );
    // (The person's own chat row carries its count too, on the Chats tab.)
    app.click("#shell-sidebar >> #sidebar-tabs >> role:radio \"Chats\"");
    app.frames(20);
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
    // working ring. It is the chat's row that says it (issue #545): the bot's
    // row above carries none.)
    let mut app = shell_with_bot_chats();
    assert!(app.host.run_command("fixture.sora_threads"), "no command fixture.sora_threads");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    let row = chat_row_of("bot-sora");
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
fn a_waiting_bot_chat_wears_the_backgrounds_mark_not_the_working_ring() {
    // (Issue #233: a chat waiting on its background threads wears the
    // background treatment — a layered glyph in its own hue — where working
    // keeps its ring. Since issue #575 the mark is the chat row's, not the
    // bot row's above it.)
    let mut app = shell_with_bots();
    let chat = chat_row_of("bot-sora");
    assert!(app.host.run_command("fixture.sora_waiting"), "no command fixture.sora_waiting");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(
        app.find(&format!("{} >> #bot-corner-sora", row_of("Sora"))).is_none(),
        "the bot's row has no state corner:\n{}",
        app.tree()
    );
    let corner = format!("{chat} >> role:group \"Waiting\"");
    let id = app.find(&corner).unwrap_or_else(|| panic!("no waiting corner on Sora's chat:\n{}", app.tree()));
    let svg = count_kind(&app, id, |kind| matches!(kind, zgx::scene::NodeKind::Svg(_)));
    let shader = count_kind(&app, id, draws_shader);
    assert_eq!(shader, 0, "waiting draws no working ring:\n{}", app.tree());
    assert_eq!(svg, 1, "waiting draws the background's glyph:\n{}", app.tree());
    assert!(
        app.find(&format!("{chat} >> role:group \"Waiting\"")).is_some(),
        "the chat's corner still names the state:\n{}",
        app.tree()
    );
}

#[test]
fn a_bot_row_never_borrows_the_id_smallest_chats_state_or_unread() {
    // (Issue #575. `fixture.bot_chat_order`'s id-smallest chat is the oldest
    // and working with 7 unread; its newest is asking with 3. A bot row that
    // copied `row.chats[1]` would show the old chat's marks, and after a
    // sort-by-updated it might show the newest's. Under the preferred policy
    // it shows neither: only the chat rows say state and unread.)
    let mut app = shell();
    assert!(app.host.run_command("fixture.bot_chat_order"), "no command fixture.bot_chat_order");
    app.frames(20);
    assert!(app.error().is_none(), "{:?}", app.error());
    let umi = row_of("Umi");
    assert!(app.find(&format!("{umi} >> \"unread message\"")).is_none(), "the bot's row has no unread count:\n{}", app.tree());
    assert!(app.find(&format!("{umi} >> #bot-corner-umi")).is_none(), "the bot's row has no state corner:\n{}", app.tree());
    assert!(app.find(&format!("{umi} >> role:group \"Working\"")).is_none(), "the bot's row does not borrow the old chat's state:\n{}", app.tree());
    assert!(app.find(&format!("{umi} >> role:group \"Awaiting Input\"")).is_none(), "the bot's row does not borrow the newest chat's state:\n{}", app.tree());
    // (The chats themselves still say what they are.)
    assert!(app.find(&format!("{} >> \"7 unread messages\"", chat_row_of("bot-umi"))).is_some(), "the oldest chat's own unread count:\n{}", app.tree());
    assert!(app.find(&format!("{} >> role:group \"Working\"", chat_row_of("bot-umi"))).is_some(), "the oldest chat's own state:\n{}", app.tree());
    assert!(app.find(&format!("{} >> \"3 unread messages\"", chat_row_of("bot-umi-3"))).is_some(), "the newest chat's own unread count:\n{}", app.tree());
    assert!(app.find(&format!("{} >> role:group \"Awaiting Input\"", chat_row_of("bot-umi-3"))).is_some(), "the newest chat's own state:\n{}", app.tree());
}

/// One pointer event, then a few frames so the layout it asks for shows.
fn bot_pointer(app: &mut TestApp, event: InputEvent) {
    app.ui.dispatch_with_modifiers(event, Modifiers::default());
    app.frames(4);
}

/// A bot row dragged among the bots hides every chat tree while it is held;
/// Escape cancels the drag, bringing the trees back and keeping the order.
#[test]
fn a_bot_drag_hides_the_chat_tree_until_it_ends_or_is_cancelled() {
    let mut app = shell_with_bot_chats();
    let sora = row_of("Sora");
    assert!(app.find("#bot-chat-bot-sora").is_some(), "{}", app.tree());
    assert!(app.find("#bot-chat-bot-umi-2").is_some(), "{}", app.tree());
    let before = app.bounds(&sora);
    let (x, y) = (before.x + 40., before.y + before.height / 2.);
    let button = PointerButton::Primary;
    bot_pointer(&mut app, InputEvent::PointerMove { x, y });
    bot_pointer(&mut app, InputEvent::PointerDown { x, y, button });
    bot_pointer(&mut app, InputEvent::PointerMove { x: x + 16., y: y + 8. });
    bot_pointer(&mut app, InputEvent::PointerMove { x: x + 20., y: y + 20. });
    app.frames(10);
    assert!(app.ui.input.drag_state().is_some(), "a drag under way");
    // (The trees hide while the bot is held, leaving the bot rows.)
    assert!(
        app.find("#bot-chat-bot-sora").is_none(),
        "Sora's tree stayed while dragging:\n{}",
        app.tree()
    );
    assert!(
        app.find("#bot-chat-bot-umi-2").is_none(),
        "Umi's tree stayed while dragging:\n{}",
        app.tree()
    );
    assert!(app.find(&sora).is_some(), "Sora's row stays: {}", app.tree());
    assert!(app.find(&row_of("Umi")).is_some(), "Umi's row stays: {}", app.tree());
    // (Esc cancels: the trees come back and the order is unchanged.)
    app.key(Key::Escape);
    app.frames(10);
    bot_pointer(&mut app, InputEvent::PointerUp { x: x + 20., y: y + 20., button });
    app.frames(20);
    assert!(
        app.find("#bot-chat-bot-sora").is_some(),
        "Sora's tree did not come back after Esc:\n{}",
        app.tree()
    );
    assert!(
        app.find("#bot-chat-bot-umi-2").is_some(),
        "Umi's tree did not come back after Esc:\n{}",
        app.tree()
    );
    assert!(
        app.bounds(&row_of("Sora")).y < app.bounds(&row_of("Umi")).y,
        "the order changed on a cancelled drag"
    );
    assert_eq!(app.error(), None, "the shell errored");
}

/// While a bot is held among the bots, a line stands where it would land
/// (issue #758): at the foot past the last row, or before the row it would
/// precede — and nowhere while it would land back where it was. Letting go
/// (here, Escape) takes the line away with the drag.
#[test]
fn a_bot_drag_shows_where_it_would_land() {
    let mut app = shell_with_bot_chats();
    let sora = row_of("Sora");
    let before = app.bounds(&sora);
    let (x, y) = (before.x + 40., before.y + before.height / 2.);
    let button = PointerButton::Primary;
    bot_pointer(&mut app, InputEvent::PointerMove { x, y });
    bot_pointer(&mut app, InputEvent::PointerDown { x, y, button });
    bot_pointer(&mut app, InputEvent::PointerMove { x: x + 16., y: y + 8. });
    bot_pointer(&mut app, InputEvent::PointerMove { x: x + 20., y: y + 20. });
    app.frames(10);
    assert!(app.ui.input.drag_state().is_some(), "a drag under way");
    // (Still over its own place: no line, a drop here changes nothing.)
    assert!(
        app.find("#bot-insert-sora").is_none() && app.find("#bot-insert-end").is_none(),
        "a line stood over the bot's own place:\n{}",
        app.tree()
    );
    // (Past Umi's middle: it would land after Umi, and the foot says so.
    // The rows have compacted (their trees hid), so read Umi where it stands.)
    let umi = app.bounds(&row_of("Umi"));
    bot_pointer(
        &mut app,
        InputEvent::PointerMove { x, y: umi.y + umi.height + 2. },
    );
    app.frames(10);
    assert!(
        app.find("#bot-insert-end").is_some(),
        "no insert line past the last row:\n{}",
        app.tree()
    );
    // (Back over Umi's top half is still its own place: the line goes.)
    bot_pointer(
        &mut app,
        InputEvent::PointerMove { x, y: umi.y + umi.height / 4. },
    );
    app.frames(10);
    assert!(
        app.find("#bot-insert-end").is_none(),
        "the insert line stayed over its own place:\n{}",
        app.tree()
    );
    // (Esc ends it: no line, the trees back, the order as it was.)
    app.key(Key::Escape);
    app.frames(10);
    bot_pointer(
        &mut app,
        InputEvent::PointerUp { x, y: umi.y + umi.height / 4., button },
    );
    app.frames(20);
    assert!(
        app.find("#bot-insert-end").is_none() && app.find("#bot-insert-umi").is_none(),
        "an insert line outlived the drag:\n{}",
        app.tree()
    );
    assert!(app.find("#bot-chat-bot-sora").is_some(), "{}", app.tree());
    assert!(
        app.bounds(&row_of("Sora")).y < app.bounds(&row_of("Umi")).y,
        "the order changed on a cancelled drag"
    );
    assert_eq!(app.error(), None, "the shell errored");
}
