//! A bot's own Dashboard script on the real host: `src/dashboards.rs` reading
//! a page through the visual sandbox, the seam that bounds what it may do, and
//! what a broken script leaves standing. `cargo test --bin zeron-zgx dashboards_tests`.
//!
//! The fixture (`ui/dashboard_page_fixture.luau`) draws the page component and
//! says what a page's asks did; a page already preloaded here is not asked of
//! the engine, so no engine is needed.

use serde_json::json;
use zgx_script::ScriptHost;
use zgx_script::testing::TestApp;

const DATA: fn() -> serde_json::Value = || {
    json!({
        "bot": { "id": "umi", "name": "Umi", "handle": "umi" },
        "chats": [ { "id": "bot-umi", "title": "Main conversation" } ],
        "tasks": [ { "id": "k1", "title": "Read the wiki", "status": "open" } ],
    })
};

fn mount() -> TestApp {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dashboard_page_fixture.luau");
    let mut app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path.clone());
        crate::dashboards::register(&host);
        host
    });
    app.ui.scene.borrow_mut().resize(800., 1200.);
    app.frames(20);
    app
}

#[test]
fn a_bot_with_a_page_draws_it_from_its_own_data() {
    crate::dashboards::preload(
        "umi",
        r#"
return function()
  local chats = {}
  for i, chat in ipairs(data.chats) do
    chats[i] = ui.text { chat.title }
  end
  return ui.column { gap = 10,
    ui.text { "Umi's own dashboard" },
    ui.text { data.bot.name },
    ui.stat { value = tostring(#data.tasks), label = "tasks" },
    table.unpack(chats),
  }
end
"#,
        DATA(),
    );
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    assert!(app.find("\"Umi's own dashboard\"").is_some(), "{}", app.tree());
    assert!(app.find("\"Main conversation\"").is_some(), "{}", app.tree());
    // (The default Dashboard is not drawn beside it.)
    assert!(app.find("\"The default Dashboard\"").is_none(), "{}", app.tree());
}

#[test]
fn a_page_that_does_not_compile_falls_back_and_names_why() {
    crate::dashboards::preload_broken("umi", "dashboard.luau does not compile: line 1");
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    // (The default Dashboard stands, and the failure is explained.)
    assert!(app.find("#bot-dashboard-default").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-page-error").is_some(), "{}", app.tree());
    // (The notice's own row says why, in the script's words.)
    let explained = app.text("#bot-dashboard-page-error-why");
    assert_eq!(explained, "dashboard.luau does not compile: line 1", "{}", app.tree());
}

#[test]
fn a_page_that_fails_while_rendering_falls_back_and_says_so() {
    crate::dashboards::preload(
        "umi",
        "return function() error('no tasks today') end",
        DATA(),
    );
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    assert!(app.find("#bot-dashboard-default").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-page-error").is_some(), "{}", app.tree());
    let explained = app.text("#bot-dashboard-page-error-why");
    assert!(explained.contains("no tasks today"), "{explained:?}");
}

#[test]
fn a_bot_with_no_page_draws_the_default_with_no_notice() {
    crate::dashboards::preload_missing("umi");
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    assert!(app.find("#bot-dashboard-default").is_some(), "{}", app.tree());
    assert!(app.find("#bot-dashboard-page-error").is_none(), "{}", app.tree());
}

#[test]
fn a_page_may_navigate_and_nothing_else() {
    crate::dashboards::preload(
        "umi",
        r#"
return function()
  return ui.column { gap = 8,
    ui.button { label = "Open chat", on_click = function()
      ui.open { what = "chat", id = "bot-umi-2" }
    end },
    ui.button { label = "Make a chat", on_click = function() ui.open { what = "new-chat" } end },
    ui.button { label = "Start a turn", on_click = function() ui.open { what = "send" } end },
    ui.button { label = "Read a file", on_click = function() ui.open { what = "read", id = "/etc/passwd" } end },
  }
end
"#,
        DATA(),
    );
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    for label in ["Open chat", "Make a chat", "Start a turn", "Read a file"] {
        app.click(&format!("role:button \"{label}\""));
        app.frames(10);
    }
    let acted = app.text("#fixture-asks");
    // (Only the navigations were acted on: an ask to send, or to read a file,
    // is not one of the Dashboard's verbs, so nothing happened for it.)
    assert!(acted.contains("chat:bot-umi-2"), "{acted}");
    assert!(acted.contains("new-chat:"), "{acted}");
    assert!(!acted.contains("send:"), "{acted}");
    assert!(!acted.contains("read:"), "{acted}");
}

#[test]
fn a_page_is_a_sandbox_with_no_engine_beside_its_data() {
    crate::dashboards::preload(
        "umi",
        r#"
local reachable = {}
for _, name in { "os", "io", "dofile" } do
  reachable[#reachable + 1] = name .. "=" .. tostring(_G[name])
end
return function()
  return ui.column { gap = 6, ui.text { table.concat(reachable, " ") } }
end
"#,
        DATA(),
    );
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    let tree = app.tree();
    assert!(tree.contains("os=nil"), "{tree}");
    assert!(tree.contains("io=nil"), "{tree}");
    assert!(tree.contains("dofile=nil"), "{tree}");
}

#[test]
fn the_page_is_read_once_with_its_data_and_its_device() {
    // (The reviewer's probe: the component asked twice — once for the script
    // and once for the data — and the second read's data was ignored. It is
    // one read now, carrying both, so the page starts with its tables.)
    crate::dashboards::preload_missing("umi");
    let mut app = mount();
    assert_eq!(app.error(), None, "{}", app.tree());
    let reads = app.text("#fixture-reads");
    assert_eq!(reads.matches("/data=true/").count(), 1, "{reads:?}");
    assert!(reads.contains("umi/data=true/device=mac"), "{reads:?}");
    assert!(!reads.contains("data=false"), "no read without the data: {reads:?}");
    assert_eq!(reads.matches("umi/").count(), 1, "one read: {reads:?}");
}

#[test]
fn a_page_whose_shape_changes_draws_the_new_rows() {
    // (The reviewer's probe: a page that lists its chats, one text each, kept
    // the tree it was first built with — a `ui.show` keyed on "ready" alone —
    // so a chat added to the bot never appeared, though the tree the host drew
    // had it. The page now rebuilds on its shape, as a reply's visual does.)
    crate::dashboards::preload(
        "umi",
        r##"
return function()
  local rows = {}
  for i, chat in ipairs(data.chats) do
    rows[i] = ui.text { chat.title }
  end
  return ui.column { gap = 4, table.unpack(rows) }
end
"##,
        // (The fixture's own tables: it reads `data()` from these, so the page
        // it starts with is the one the component keeps.)
        json!({
            "bot": { "id": "umi", "name": "Umi" },
            "chats": [
                { "id": "bot-umi", "title": "Main conversation" },
                { "id": "bot-umi-2", "title": "Wiki articles" },
            ],
        }),
    );
    let mut app = mount();
    // (The fixture's own data starts with two chats; its button adds one.)
    assert!(app.find("~\"Main conversation\"").is_some(), "{}", app.tree());
    assert!(app.find("~\"Wiki articles\"").is_some(), "{}", app.tree());
    assert!(app.find("~\"Extra chat 1\"").is_none(), "{}", app.tree());
    app.click("role:button \"Add a chat\"");
    app.frames(30);
    assert!(app.find("~\"Extra chat 1\"").is_some(), "{}", app.tree());
    assert_eq!(app.error(), None, "{}", app.tree());
}

#[test]
fn a_page_that_throws_after_drawing_keeps_its_tree_and_says_so() {
    // (ADR 0074 §9: "one that throws after drawing keeps its last good tree
    // and shows the message beside it". The page is not taken away for a
    // failed click — only one that never drew falls back.)
    crate::dashboards::preload(
        "umi",
        r##"
return function()
  return ui.column { gap = 4,
    ui.text { "the page's own words" },
    ui.button { label = "Boom", on_click = function() error("handler blew up") end },
  }
end
"##,
        DATA(),
    );
    let mut app = mount();
    assert!(app.find("~\"the page's own words\"").is_some(), "{}", app.tree());
    app.click("role:button \"Boom\"");
    app.frames(30);
    // (Its tree is still there, and the failure is named beside it.)
    assert!(app.find("~\"the page's own words\"").is_some(), "{}", app.tree());
    assert_eq!(
        app.text("#bot-dashboard-page-error-why").contains("handler blew up"),
        true,
        "{}",
        app.tree()
    );
    assert!(app.find("#bot-dashboard-default").is_none(), "{}", app.tree());
    // (The notice says what happened: the view it last drew, not "the default
    // one is shown" — which is the broken *file*'s notice.)
    assert!(
        app.find("~\"script threw; showing its last view\"").is_some(),
        "{}",
        app.tree()
    );
    assert_eq!(app.error(), None, "{}", app.tree());
}
