//! The right sidebar in a bot's context (ADR 0016, issue #38): a bot's
//! conversation shows the bot's own surface — who it is, its running
//! threads, its automations, the way into its archive, and (behind the gear)
//! its settings — where an ordinary conversation keeps the panel's home.
//!
//! The pane's Running list is newest first (the archive's order): the fixture
//! creates its two open threads in an order that is not their titles', so a
//! list left in creation order reads differently from one reversed.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use zgx_script::{ScriptHost, Value, testing::TestApp};

/// What the host was asked: the action's name and its arguments, in order
/// (the pane's own writes — its model picker and its name field — are host
/// calls, as the composer's are).
type Calls = Rc<RefCell<Vec<(String, String)>>>;

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn pane() -> TestApp {
    pane_with_calls().0
}

fn pane_with_calls() -> (TestApp, Calls) {
    pane_with(false)
}

/// The pane's fixture, with the engine refusing the bot binding's write when
/// `refuse` says so (a model this device does not offer, refused from the
/// engine's side rather than by the catalog the picker offers).
fn pane_with(refuse: bool) -> (TestApp, Calls) {
    let path = ui_dir().join("bot_pane_fixture.luau");
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        // (A thread's row opens a lane tab, whose own chat the host would
        // watch: here nothing is watched, the pane being what this looks at.)
        host.action("chat.open_lane", |_| {});
        // (The pane's own writes: its model picker's binding and its name
        // field. The model registry is no longer the pane's — issue #243.)
        // This device's thread limits (issue #406): the pane's rows say which
        // of them a bot follows, so the read is answered here.
        // (One stand-in answers both, chosen by the method asked, as the
        // engine's own `settings.engine` does.)
        host.async_action("settings.engine", |arg: Value| async move {
            let asked: serde_json::Value = serde_json::from_str(&arg.to_json()).unwrap_or_default();
            let answer = match asked["method"].as_str().unwrap_or_default() {
                "GetSendMode" => r#"{"settings":null,"resolved":"steer"}"#,
                _ => r#"{"settings":{},"resolved":{"openPerBot":6,"maxPerTask":12}}"#,
            };
            Ok(Value::from_json(answer).unwrap_or(Value::Nil))
        });
        for name in [
            "sessions.set_bot_binding",
            "sessions.set_bot_decision_model",
            "sessions.rename_bot",
            "sessions.set_bot_thread_limits",
            "sessions.set_bot_send_mode",
            "sessions.set_bot_mcp_servers",
            "sessions.set_bot_tool_profile",
            "sessions.set_bot_development_workflow",
        ] {
            let seen = seen.clone();
            let refuses = refuse && name == "sessions.set_bot_binding";
            host.async_action(name, move |arg: Value| {
                seen.borrow_mut().push((name.to_owned(), arg.to_json()));
                async move {
                    if refuses {
                        return Err("the catalog offers no such model".to_owned());
                    }
                    Ok(arg)
                }
            });
        }
        host
    });
    app.ui.scene.borrow_mut().resize(900., 800.);
    app.frames(30);
    assert!(
        app.error().is_none(),
        "the fixture errored: {:?}",
        app.error()
    );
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

/// Wait for the `n`th `name` call to land (the host runs it off the frame).
fn waited(app: &mut TestApp, calls: &Calls, name: &str, n: usize) -> bool {
    app.wait_until(|_| called(calls, name).len() >= n)
}

/// Open a row's picker: the composer's own (ds.ModelSetting), so a picker
/// showing a model opens folded onto it and is opened out to pick another.
fn open_picker(app: &mut TestApp, handle: &str) {
    app.click(&format!("{handle} >> role:button"));
    app.frames(20);
    if app.find(&format!("{handle} >> .folded")).is_some() {
        app.click(&format!("{handle} >> .folded"));
        app.frames(20);
    }
}

/// Pick `model` on `agent`'s tab, in the panel of the row `handle` names.
fn pick(app: &mut TestApp, handle: &str, agent: &str, model: &str) {
    app.click(&format!("{handle} >> role:tab \"{agent}\""));
    app.frames(10);
    app.click(&format!("{handle} >> role:option ~\"{model}\""));
    app.frames(20);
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
    assert!(
        !shows(&mut app, "Measure the transcript's layout"),
        "{}",
        app.tree()
    );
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
    assert!(
        !shows(&mut app, "Profile"),
        "the settings stood in front at start: {}",
        app.tree()
    );
    app.click("#panel-bot-info-gear");
    app.frames(30);
    // A group per part of the bot's own settings, folded to its summary.
    assert!(shows(&mut app, "Profile"), "{}", app.tree());
    assert!(shows(&mut app, "MCP servers"), "{}", app.tree());
    assert!(shows(&mut app, "Skills"), "{}", app.tree());
    // Its running threads gave the view up to them.
    assert!(
        !shows(&mut app, "Audit the parser's fuzz targets"),
        "{}",
        app.tree()
    );
    app.click("#panel-bot-info-back");
    app.frames(30);
    assert!(
        shows(&mut app, "Audit the parser's fuzz targets"),
        "{}",
        app.tree()
    );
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
    assert!(
        app.host.run_command("test.bot_pane_s2"),
        "no command test.bot_pane_s2"
    );
    app.frames(30);
    let tree = app.tree();
    // The panel's own page, not the bot's: what can open here.
    assert!(
        tree.contains("Open a tab") || tree.contains("File viewer"),
        "{tree}"
    );
    assert!(!tree.contains("No automations yet."), "{tree}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_all_threads_row_opens_the_archive_of_every_thread() {
    let mut app = pane();
    assert!(
        !shows(&mut app, "Measure the transcript's layout"),
        "the archive is not in front at start: {}",
        app.tree()
    );
    app.click("#panel-bot-info-archive");
    app.frames(30);
    // Every thread it started, the settled one with them, newest first.
    let tree = app.tree();
    assert!(tree.contains("Measure the transcript's layout"), "{tree}");
    assert!(tree.contains("Audit the parser's fuzz targets"), "{tree}");
    assert!(tree.contains("Check the release notes"), "{tree}");
    // (The archive is the pane's own nested view (issue #164): its back row
    // stands over the list, and no tab of its own was opened.)
    assert!(app.find("#panel-bot-info-archive-view").is_some(), "{tree}");
    assert!(app.find("#panel-bot-info-archive-back").is_some(), "{tree}");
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
    assert!(
        !strip_hidden(&mut app, "#panel-strip"),
        "the strip is hidden with a panel that shows: {}",
        app.tree()
    );
    assert!(
        app.host.run_command("test.bot_pane_shut"),
        "no command test.bot_pane_shut"
    );
    app.frames(60);
    let tree = app.tree();
    assert!(
        strip_hidden(&mut app, "#panel-strip"),
        "a shut bot pane left its strip reachable by Tab: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_pane_s_settings_edit_the_bot_s_name_and_model() {
    let (mut app, calls) = pane_with_calls();
    app.click("#panel-bot-info-gear");
    app.frames(30);
    // Groups start closed (issue #740): open Model for its picker.
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    let tree = app.tree();
    // Its own model, in its picker (the binding's, in the picker's spelling),
    // and the effort that model declares.
    assert!(tree.contains("Opus 4.5"), "{tree}");
    assert!(tree.contains("High"), "{tree}");
    // One Model section (issues #106, #243 and #365): the two models this bot
    // sets — its own conversation's, and its worker's, which a thread that names
    // no subbot runs. Which subbot fills a workflow role is the account's list,
    // in Settings → Bots, so no role rows stand here any more.
    assert!(
        app.find("#panel-bot-info-model-part-bot").is_some(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-model-part-worker").is_some(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-model-part-thread").is_none(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-thread-default").is_none(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-preset-m1").is_none(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-role-development-implementer")
            .is_none(),
        "a role row is back in the pane: {}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-group-worker").is_none(),
        "the worker card is back: {}",
        app.tree()
    );

    // A pick writes the binding (the one write the composer's picker makes).
    // (The picker shows Ada's model folded — the chip is the control, the
    // wrapper it sits in the settings row: a press opens it out.)
    app.click("#panel-bot-info-model >> role:button");
    app.frames(20);
    app.click("#panel-bot-info-model >> .folded");
    app.frames(20);
    app.click("#panel-bot-info-model >> role:option ~\"Sonnet 5\"");
    app.frames(20);
    assert!(
        app.wait_until(|_| called(&calls, "sessions.set_bot_binding").len() >= 1),
        "no binding written: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_binding");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    // (The effort it ran, still declared by the model picked.)
    assert_eq!(wrote[0]["reasoning"], "high");

    // Its name, from the field beside it (in Profile, also closed at first).
    app.click("#panel-bot-info-group-profile");
    app.frames(30);
    app.fill("role:textbox \"Name\"", "Adah");
    app.frames(5);
    app.click("#panel-bot-info-name-save");
    app.frames(20);
    assert!(
        app.wait_until(|_| called(&calls, "sessions.rename_bot").len() >= 1),
        "no rename written: {:?}",
        calls.borrow()
    );
    let renamed = called(&calls, "sessions.rename_bot");
    assert_eq!(renamed[0]["bot"], "Ada");
    assert_eq!(renamed[0]["name"], "Adah");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_pane_groups_its_parts_into_cards() {
    let mut app = pane();
    // Each part of the bot at work is a card of its own: a surface with its
    // own edge, not rows on one plane.
    for part in [
        "#panel-bot-info-running-card",
        "#panel-bot-info-automations-card",
        "#panel-bot-info-archive-card",
    ] {
        assert!(app.find(part).is_some(), "no {part} in {}", app.tree());
    }
    let running = app.bounds("#panel-bot-info-running-card");
    let automations = app.bounds("#panel-bot-info-automations-card");
    let archive = app.bounds("#panel-bot-info-archive-card");
    // Stacked, each one starting below the last: three surfaces, never one.
    assert!(
        automations.y >= running.y + running.height,
        "the automations run into the running card: {running:?} / {automations:?}"
    );
    // With air between them, not merely no overlap: the pane's own
    // `$space.3` (12) between cards, as the settings pages' stack has.
    assert!(
        automations.y - (running.y + running.height) >= 8.,
        "the cards have no air between them: {running:?} / {automations:?}"
    );
    assert!(
        archive.y >= automations.y + automations.height,
        "the archive runs into the automations card: {automations:?} / {archive:?}"
    );
    // What each holds is inside it: a task's threads under its task, in the
    // tasks card (the fixture's open threads do a task's work, so they are
    // that task's rows, not loose ones in Running — issue #117), and a quiet
    // line in the empty automations card.
    let tasks = app.bounds("#panel-bot-info-tasks-card");
    let thread = app.bounds("#bot-info-thread-bt1");
    assert!(
        thread.y >= tasks.y && thread.y + thread.height <= tasks.y + tasks.height + 1.,
        "a task's thread stands outside the tasks card: {thread:?} in {tasks:?}"
    );
    let quiet = app.bounds("#panel-bot-info-automations-empty");
    assert!(
        quiet.y >= automations.y
            && quiet.y + quiet.height <= automations.y + automations.height + 1.,
        "the empty line stands outside its card: {quiet:?} in {automations:?}"
    );
    // The card's title sits over a hairline, its first row under it.
    assert!(
        app.find("#panel-bot-info-automations-card >> .panel-bot-info-rule")
            .is_some(),
        "a card has no rule under its title: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn an_automations_card_holds_its_rows_under_one_rule() {
    let mut app = pane();
    // The card with rows in it: the one a bot's pane mostly shows, and the
    // one its empty state (the other tests, the shots) cannot stand for.
    assert!(
        app.host.run_command("test.bot_pane_automation"),
        "no command test.bot_pane_automation"
    );
    app.frames(30);
    let tree = app.tree();
    assert!(
        app.find("#automation-au1").is_some(),
        "no automation row in {tree}"
    );
    assert!(
        app.find("#panel-bot-info-automations-empty").is_none(),
        "the quiet line stayed beside the row: {tree}"
    );
    // The row is in the card, the heading counts it, and the card draws one
    // hairline — the title's — not the title's and the section's, which would
    // be a 2 px divider unlike every other card.
    let card = app.bounds("#panel-bot-info-automations-card");
    let row = app.bounds("#automation-au1");
    assert!(
        row.y >= card.y && row.y + row.height <= card.y + card.height + 1.,
        "the automation's row stands outside its card: {row:?} in {card:?}"
    );
    assert!(
        app.find("#panel-bot-info-automations >> \"1\"").is_some(),
        "the heading does not count the automation: {tree}"
    );
    assert!(
        app.find("#panel-bot-info-automations-card >> .panel-bot-info-rule")
            .is_some(),
        "the card's hairline is not exactly one under its title: {tree}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_action_row_puts_the_bot_s_tools_at_its_end() {
    let mut app = pane();
    // No provider's name under the bot's name: what its turns run is the
    // settings' Model group to say (issue #84).
    assert!(
        app.find("#panel-bot-info-provider").is_none(),
        "the action row still carries a provider: {}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-actions >> \"claude-code\"")
            .is_none(),
        "the bot's harness is spelled in the action row: {}",
        app.tree()
    );
    // Its own tools, at the row's end, in their order, inside the pane.
    let row = app.bounds("#panel-bot-info-actions");
    let browser = app.bounds("#panel-bot-info-actions >> role:button \"Browser\"");
    let terminal = app.bounds("#panel-bot-info-actions >> role:button \"Terminal\"");
    let files = app.bounds("#panel-bot-info-actions >> role:button \"Files\"");
    eprintln!("row {row:?} browser {browser:?} terminal {terminal:?} files {files:?}");
    assert!(
        browser.x > row.x + row.width / 2.,
        "the bot's tools are not at the row's end: browser {browser:?} in {row:?}"
    );
    assert!(
        browser.x < terminal.x && terminal.x < files.x,
        "the tools changed order: {browser:?} / {terminal:?} / {files:?}"
    );
    assert!(
        (files.x + files.width) - (row.x + row.width) <= 1.,
        "the last tool stops short of the row's end: files {files:?} in {row:?}"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_settings_group_is_a_card_that_holds_its_open_content() {
    let mut app = pane();
    app.click("#panel-bot-info-gear");
    app.frames(30);
    // Closed at first (issue #740): the card is its title row alone, and a
    // click opens it. Folded again below, it comes back to this.
    let shut = app.bounds("#panel-bot-info-group-profile-card");
    assert!(
        app.find("#panel-bot-info-group-profile-body").is_none(),
        "a group started open: {}",
        app.tree()
    );
    app.click("#panel-bot-info-group-profile");
    app.frames(30);
    // A card per group, open: a title row, a hairline, and its content in
    // from the card's edge rather than nearly flush with it.
    let card = app.bounds("#panel-bot-info-group-profile-card");
    let body = app.bounds("#panel-bot-info-group-profile-body");
    let name = app.bounds("#panel-bot-info-name");
    eprintln!("card {card:?} body {body:?} name {name:?}");
    assert!(
        app.find("#panel-bot-info-group-profile-card >> .panel-bot-info-rule")
            .is_some(),
        "the open group has no rule under its title: {}",
        app.tree()
    );
    assert!(
        body.y >= card.y + 34.,
        "the content does not start under the group's title: {body:?} in {card:?}"
    );
    assert!(
        name.x - card.x >= 10.,
        "the content starts almost flush left: {name:?} in {card:?}"
    );
    // Folded, the card keeps its title and lets the content go.
    app.click("#panel-bot-info-group-profile");
    app.frames(30);
    let folded = app.bounds("#panel-bot-info-group-profile-card");
    assert!(
        folded.height < card.height && folded.height <= shut.height + 2.,
        "a folded group is as tall as an open one: {folded:?} was {card:?}"
    );
    assert!(
        app.find("#panel-bot-info-group-profile-body").is_none(),
        "a folded group left its content in the tree: {}",
        app.tree()
    );
    // And open again, the content it kept comes back.
    app.click("#panel-bot-info-group-profile");
    app.frames(30);
    let again = app.bounds("#panel-bot-info-group-profile-card");
    assert!(
        again.height > folded.height,
        "the group never opened again: {again:?}"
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
    assert!(
        app.tree().contains("Working"),
        "no state badge at the least width: {}",
        app.tree()
    );
    for part in ["#bot-info-thread-bt1", "#panel-bot-info-running"] {
        let at = app.bounds(part);
        eprintln!("{part} {at:?}");
        assert!(
            at.x + at.width <= pane.x + pane.width + 1.,
            "{part} runs past the pane: {at:?} in {pane:?}"
        );
    }
    // The header's controls stay inside it: the gear at its top right, and
    // the bot's tools at the action row's end (no provider text there: see
    // the action row's own test).
    assert!(
        app.find("#panel-bot-info-provider").is_none(),
        "{}",
        app.tree()
    );
    for part in ["#panel-bot-info-gear", "#panel-bot-info-actions"] {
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
        "#panel-bot-info-group-tools",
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

    app.click("#panel-bot-info-group-model");
    app.frames(30);
    // The model picker in that width (issue #97: the composer's own): its chip
    // stands in the pane, and its panel — the picker's whole self, opened —
    // stays inside the window rather than running off the pane's edge.
    let chip = app.bounds("#panel-bot-info-model");
    eprintln!("#panel-bot-info-model {chip:?}");
    assert!(
        chip.x + chip.width <= pane.x + pane.width + 1.,
        "the model's chip runs past the pane: {chip:?} in {pane:?}"
    );
    app.click("#panel-bot-info-model >> role:button");
    app.frames(30);
    let panel = app.bounds("#panel-bot-info-model >> role:dialog");
    eprintln!("model panel {panel:?}");
    assert!(
        panel.width > 0. && panel.height > 0.,
        "the picker did not open: {panel:?}"
    );
    assert!(
        panel.x >= -1.,
        "the picker runs past the window's left edge: {panel:?}"
    );
    assert!(
        panel.x + panel.width <= 301.,
        "the picker runs past the window's right edge: {panel:?}"
    );
    // (Back down to the picker's chip: its panel closed, so what is under it
    // takes clicks again.)
    app.click("#panel-bot-info-model >> role:button \"Model\"");
    app.frames(20);

    // The worker's rows stay in the pane's least width too (issues #365): they
    // are the second half of the Model card, and the pane is narrow first.
    app.scroll("#panel-bot-info-body", 420.);
    app.frames(20);
    for part in [
        "#panel-bot-info-worker-model",
        "#panel-bot-info-worker-read-only",
    ] {
        let at = app.bounds(part);
        eprintln!("{part} {at:?}");
        assert!(at.height > 0., "{part} has no height: {at:?}");
        assert!(
            at.x + at.width <= pane.x + pane.width + 1.,
            "{part} runs past the pane: {at:?} in {pane:?}"
        );
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): the pane's Model section writes a bot binding — a model
/// and the reasoning it runs — and a model's other options (Devin Fusion's lead
/// and sidekick) are a chat's own, so they are not offered here either.
#[test]
fn the_pane_does_not_offer_a_model_s_own_options() {
    let mut app = pane();
    assert!(
        app.host.run_command("test.bot_pane_fusion"),
        "no command test.bot_pane_fusion"
    );
    app.frames(30);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-model >> \"Fusion\"").is_some(),
        "the pane does not name the bot's model: {}",
        app.tree()
    );
    app.click("#panel-bot-info-model >> role:button");
    app.frames(20);
    for option in ["Lead", "Sidekick", "Fable 5.1", "SWE-2 High"] {
        assert!(
            app.find(&format!("#panel-bot-info-model >> {option:?}"))
                .is_none(),
            "the model's option {option:?} is offered where a pick cannot be stored: {}",
            app.tree()
        );
    }
    // (The reasoning it runs is what a binding keeps: the picker opens with
    // its own panel, and nothing in it offers a pick that goes nowhere.)
    assert!(
        app.find("#panel-bot-info-model >> role:dialog").is_some(),
        "the model picker did not open: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issues #106, #243 and #365: the Model section is one surface — the model the
/// bot's own conversation runs, then its worker's, which a thread that names no
/// subbot runs. The standalone Agent line and the harness name as a row of its
/// own are gone (the picker already names the agent), and so are the role rows:
/// a role is the account's, in Settings → Bots.
#[test]
fn the_model_section_holds_the_bot_s_model_and_its_worker_together() {
    let mut app = pane();
    app.click("#panel-bot-info-gear");
    app.frames(30);
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    let tree = app.tree();
    assert!(
        app.find("#panel-bot-info-model-part-bot").is_some(),
        "no Bot part: {tree}"
    );
    assert!(
        app.find("#panel-bot-info-model-part-thread").is_none(),
        "the removed Thread part is still here: {tree}"
    );
    assert!(
        app.find("#panel-bot-info-group-threads").is_none(),
        "a Thread models section is left beside Model: {tree}"
    );
    // In order, in the one section: the bot's own model, then its worker's.
    let bot = app.bounds("#panel-bot-info-model");
    let worker = app.bounds("#panel-bot-info-worker-model");
    assert!(
        bot.y < worker.y,
        "the worker is not under the bot's model: {tree}"
    );
    // No standalone Agent label, and the harness name is not a row of its own.
    for words in ["Agent", "claude-code"] {
        assert!(
            app.find(&format!("#panel-bot-info-settings >> {words:?}"))
                .is_none(),
            "the pane still says {words:?} on a line of its own: {tree}"
        );
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// ADR 0091: the shared detail card's Decision Model row stands first in the
/// bot pane too, says the reviewer fallback while unset, and writes the bot's
/// dedicated decision model through its own host action.
#[test]
fn the_bot_pane_s_decision_model_row_is_first_and_writes_the_decision_model() {
    let (mut app, calls) = pane_with_calls();
    app.ui.scene.borrow_mut().resize(460., 1600.);
    app.frames(30);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    let decision = app.bounds("#panel-bot-info-group-decision-model");
    let profile = app.bounds("#panel-bot-info-group-profile");
    assert!(
        decision.y < profile.y,
        "the Decision Model group is not first in the pane: {decision:?} / {profile:?}"
    );
    assert!(
        app.find("#panel-bot-info-group-decision-model >> \"Reviewer fallback\"")
            .is_some(),
        "the unset decision model does not say the reviewer fallback: {}",
        app.tree()
    );
    app.click("#panel-bot-info-group-decision-model");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-decision-model >> role:button")
            .is_some(),
        "no decision model picker in the pane: {}",
        app.tree()
    );
    open_picker(&mut app, "#panel-bot-info-decision-model");
    pick(&mut app, "#panel-bot-info-decision-model", "Claude Code", "Sonnet 5");
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_decision_model", 1),
        "the pick wrote nothing: {:?}",
        calls.borrow()
    );
    let wrote = called(&calls, "sessions.set_bot_decision_model");
    assert_eq!(wrote[0]["bot"], "Ada");
    assert_eq!(wrote[0]["harness"], "claude-code");
    assert_eq!(wrote[0]["model"], "sonnet-5");
    assert!(
        called(&calls, "sessions.set_bot_binding").is_empty(),
        "the decision pick touched the conversation binding: {:?}",
        calls.borrow()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #97 (review): the pane's own model picker writes a bot binding; a
/// refusal from the engine (a model this device does not run) is said where
/// the write was made, and the picker goes back to what is stored.
#[test]
fn a_refused_bot_binding_is_said_and_the_picker_reverts() {
    let (mut app, calls) = pane_with(true);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    app.click("#panel-bot-info-group-model");
    app.frames(30);
    open_picker(&mut app, "#panel-bot-info-model");
    pick(&mut app, "#panel-bot-info-model", "Claude Code", "Sonnet 5");
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_binding", 1),
        "no binding written: {:?}",
        calls.borrow()
    );
    // (The settings pane is tall enough that the whole tree, as `tree()` prints
    // it, is past its line budget: the toast stands last of all, so this reads
    // the texts themselves rather than the tree.)
    let said = app
        .texts()
        .iter()
        .any(|text| text.contains("The model wasn't changed"));
    assert!(said, "the refusal is not said: {:#?}", app.texts());
    assert!(
        app.find("#panel-bot-info-model >> \"Opus 4.5\"").is_some(),
        "the picker kept a model nothing stored: {}",
        app.tree()
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn the_settings_hold_the_thread_limits_and_each_one_says_whose_number_it_is() {
    let (mut app, calls) = pane_with_calls();
    app.ui.scene.borrow_mut().resize(460., 1500.);
    app.frames(30);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    // The group is the bot's own limits (issue #406), each cap a stepper: none
    // overridden here, so each row says it follows the device's default.
    assert!(
        app.find("#panel-bot-info-group-limits").is_some(),
        "{}",
        app.tree()
    );
    app.click("#panel-bot-info-group-limits");
    app.frames(30);
    // There is no per-turn cap (issue #453): the row is gone, not disabled.
    assert!(
        app.find("#panel-bot-info-limits-per-turn").is_none(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-limits-open >> role:spinbutton")
            .is_some(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-limits-task >> role:spinbutton")
            .is_some(),
        "{}",
        app.tree()
    );
    let tree = app.tree();
    assert!(tree.contains("Thread limits"), "{tree}");
    assert!(tree.contains("The device's default (6)"), "{tree}");
    // A step writes the bot's own value, the other cap left on the device's.
    app.click("#panel-bot-info-limits-open >> role:button ~\"Increase\"");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_thread_limits", 1),
        "{}",
        app.tree()
    );
    let asks = called(&calls, "sessions.set_bot_thread_limits");
    assert_eq!(asks[0]["bot"], "Ada");
    assert_eq!(asks[0]["openPerBot"], 7);
    assert!(asks[0].get("perTurn").is_none(), "{:?}", asks[0]);
    assert!(asks[0]["maxPerTask"].is_null(), "{:?}", asks[0]);
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #428: the pane's send-mode row shows the mode that will actually
/// bite — the device's default where the bot sets none — and a pick writes the
/// bot's own. Clearing it hands the bot back to the device's answer.
#[test]
fn the_settings_hold_the_send_mode_and_say_whose_choice_it_is() {
    let (mut app, calls) = pane_with_calls();
    app.ui.scene.borrow_mut().resize(460., 1500.);
    app.frames(30);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-group-send-mode").is_some(),
        "{}",
        app.tree()
    );
    app.click("#panel-bot-info-group-send-mode");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-send-mode >> role:radiogroup")
            .is_some(),
        "{}",
        app.tree()
    );
    let tree = app.tree();
    assert!(tree.contains("When it's working"), "{tree}");
    // (Nothing chosen here, so the built-in default is what the line says and
    // the track marks: Steer.)
    assert!(
        tree.contains("The device's default (Steer it in)"),
        "{tree}"
    );

    // A pick writes the bot's own mode: the bot follows the built-in default
    // until one is made, and Queue is still reachable per bot.
    app.click("#panel-bot-info-send-mode >> role:radio \"Queue it\"");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_send_mode", 1),
        "{}",
        app.tree()
    );
    let asks = called(&calls, "sessions.set_bot_send_mode");
    assert_eq!(asks[0]["bot"], "Ada");
    assert_eq!(asks[0]["mode"], "queue");

    // A second pick writes the other mode: the row never writes the default
    // on its own — "the device's default" is what a bot that chose nothing
    // keeps saying, which the reset hands it back to.
    app.click("#panel-bot-info-send-mode >> role:radio \"Steer it in\"");
    app.frames(20);
    let asks = called(&calls, "sessions.set_bot_send_mode");
    assert_eq!(asks.len(), 2, "{asks:?}");
    assert_eq!(asks[1]["mode"], "steer");
    assert!(app.error().is_none(), "{:?}", app.error());
}

/// Issue #659/#676: the bot's settings hold per-bot MCP attachments and the
/// optional zeron tool categories, calling the host actions that write them.
#[test]
fn the_settings_hold_per_bot_mcp_servers_and_zeron_tool_profile() {
    let (mut app, calls) = pane_with_calls();
    app.ui.scene.borrow_mut().resize(460., 2600.);
    app.frames(30);
    assert!(app.host.run_command("test.bot_pane_mcp_tools"));
    app.frames(20);
    app.click("#panel-bot-info-gear");
    app.frames(30);
    assert!(
        app.find("#panel-bot-info-group-mcp").is_some(),
        "{}",
        app.tree()
    );
    assert!(
        app.find("#panel-bot-info-group-tools").is_some(),
        "{}",
        app.tree()
    );

    app.click("#panel-bot-info-group-mcp");
    app.frames(30);
    app.click("#panel-bot-info-mcp-notion >> role:switch");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_mcp_servers", 1),
        "{}",
        app.tree()
    );
    let asks = called(&calls, "sessions.set_bot_mcp_servers");
    assert_eq!(asks[0]["bot"], "Ada");
    assert_eq!(
        asks[0]["mcpServers"],
        serde_json::json!(["linear", "plugin-git", "notion"])
    );

    app.click("#panel-bot-info-group-tools");
    app.frames(30);
    app.click("#panel-bot-info-tool-plugins >> role:switch");
    app.frames(20);
    assert!(
        waited(&mut app, &calls, "sessions.set_bot_tool_profile", 1),
        "{}",
        app.tree()
    );
    let asks = called(&calls, "sessions.set_bot_tool_profile");
    assert_eq!(asks[0]["bot"], "Ada");
    assert_eq!(
        asks[0]["categories"],
        serde_json::json!(["plugins", "themes"])
    );
    assert!(asks[0].get("profile").is_none(), "{:?}", asks[0]);
    assert!(app.error().is_none(), "{:?}", app.error());
}
