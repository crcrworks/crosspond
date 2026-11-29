//! A bot's conversation model picker (issue #18, ADR 0011): the chip names
//! what the bot's turn actually runs. Ada's conversation runs pi with no model
//! pinned (`BotBinding { harness: "pi" }`), so the picker says so in words —
//! "Agent default (Pi)" — and never names a catalog model that turn would not
//! use, nor brings that model's provider's account row with it. An ordinary
//! chat is untouched: an unpinned model there is still its agent's catalog
//! default, which is what it runs.

use std::path::PathBuf;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn chat() -> TestApp {
    let app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 700.);
    app.frames(25);
    app
}

/// Opens a chat of the fixture's sessions (`go_s1`, `go_z1`: z1 is Ada's).
fn open(app: &mut TestApp, id: &str) {
    assert!(app.host.run_command(&format!("go_{id}")), "no command go_{id}");
    app.frames(30);
}

/// A script state's text value (`chat_model`, `calls`, …).
fn state(app: &TestApp, name: &str) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            // (A module's states are named with it: `screens/chat/composer.luau::chat_model`.)
            Value::Str(s) if key == name || key.ends_with(&format!("::{name}")) => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

/// What the host was asked, in order (`calls`, the fixture's `note`).
fn calls(app: &TestApp) -> String {
    state(app, "calls")
}

/// What the model chip says, as it stands folded on the composer: the names
/// drawn inside its button (the picker's own faces, never a menu's).
fn chip(app: &mut TestApp) -> Vec<String> {
    let tree = app.tree();
    let at = tree
        .lines()
        .position(|line| line.trim_start().starts_with('@') && line.contains("button \"Model\""))
        .unwrap_or(0);
    let button = tree.lines().nth(at).unwrap_or_default();
    let indent = button.len() - button.trim_start().len();
    let mut said: Vec<String> = Vec::new();
    for line in tree.lines().skip(at + 1) {
        if line.len() - line.trim_start().len() <= indent {
            break;
        }
        if line.contains("hidden") || !line.trim_start().starts_with('@') {
            continue;
        }
        if let Some(at) = line.find("text \"")
            && let Some(words) = line[at + 6..].split('"').next()
            && !words.is_empty()
        {
            said.push(words.to_string());
        }
    }
    // (A name rolling in is drawn letter by letter: joined, they are the name;
    // a settled one is one text.)
    let mut out: Vec<String> = Vec::new();
    for w in said {
        if w.chars().count() == 1
            && let Some(last) = out.last_mut()
        {
            last.push_str(&w);
            continue;
        }
        out.push(w);
    }
    out
}

#[test]
fn the_agents_tray_says_threads_in_a_bot_conversation() {
    let mut app = chat();
    // (Ada's conversation: the rows the bot hands work out to are Crosspond's
    // threads, not subagents of an agent's own — ADR 0015.)
    open(&mut app, "z1");
    assert!(app.host.run_command("bot_threads_bot"), "no command bot_threads_bot");
    app.frames(30);
    let tree = app.tree();
    assert!(tree.contains("Open Threads"), "the tray is Threads in a bot's conversation:\n{tree}");
    assert!(!tree.contains("Open Subagents"), "and not Subagents:\n{tree}");
    app.click("role:button \"Open Threads\"");
    app.frames(30);
    assert!(app.tree().contains("Audit the parser's fuzz targets"), "{}", app.tree());
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
    // (An ordinary chat's own tray is unchanged.)
    let mut app = chat();
    open(&mut app, "s1");
    assert!(app.host.run_command("subagents_running"), "no command subagents_running");
    app.frames(30);
    assert!(app.tree().contains("Open Subagents"), "{}", app.tree());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn a_bot_conversation_names_the_agents_own_default_never_a_model_it_does_not_run() {
    let mut app = chat();
    open(&mut app, "z1");
    let tree = app.tree();
    // Its binding pins no model: said so, by the agent's name, not as a model.
    assert!(chip(&mut app).contains(&"Agent default (Pi)".to_string()), "the chip says the binding pins none: {:?}", chip(&mut app));
    // (The catalog's model of that agent is not what runs, so it is not said.)
    assert!(
        !chip(&mut app).iter().any(|said| said.contains("Kimi")),
        "never the catalog's model in the chip: {:?}",
        chip(&mut app)
    );
    // Its panel lists the models (so a pick is possible); nothing of a model's
    // accounts hangs off a model that is not in use.
    assert!(!tree.contains("Kimi K3 account"), "no account row of a model not in use:\n{tree}");
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
}

/// A binding that pins a model is named as what runs: the chip says it (in
/// the picker's spelling, the catalog's name beside its agent's mark), and
/// nothing is said of the agent's default then.
#[test]
fn a_pinned_binding_names_its_model() {
    let mut app = chat();
    open(&mut app, "z1");
    assert!(app.host.run_command("bot_binding_pinned"), "no command bot_binding_pinned");
    app.frames(30);
    assert!(chip(&mut app).contains(&"Kimi K3".to_string()), "the chip names the pinned model: {:?}", chip(&mut app));
    assert!(!app.tree().contains("Agent default"), "a pinned model is not said as the default");
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
}

#[test]
fn choosing_a_model_in_a_bot_conversation_writes_the_bots_binding() {
    let mut app = chat();
    open(&mut app, "z1");
    // Opened out (the binding pins none, so the picker opens with every agent's
    // tab), then a model of the bot's agent.
    app.click("role:button \"Model\"");
    app.frames(30);
    app.click("role:tab \"Pi\"");
    app.frames(20);
    app.click("role:option \"Kimi K3\"");
    app.frames(30);
    let said = calls(&app);
    // (The binding's, not a composer pick carried with a message — the latter
    // would be `chat.configure`, which the engine's binding would overwrite.)
    assert!(said.contains("set_bot_binding:"), "the bot's binding was written: {said}");
    assert!(
        said.contains("set_bot_binding:Ada:pi:kimi-k3"),
        "with the model, in the binding's spelling, its agent unchanged: {said}"
    );
    assert!(!said.contains("chat.configure"), "never the chat config: {said}");
    // The turn it was picked during goes on republishing the conversation
    // (its status, its queue): the conversation's chat config still names no
    // model then — the engine refreshes that copy only between turns — and the
    // pick must not be undone by that copy (`set_bot_binding:Ada::`).
    assert!(app.host.run_command("task_running"), "no command task_running");
    app.frames(30);
    let said = calls(&app);
    assert!(
        !said.contains("set_bot_binding:Ada:pi::"),
        "a turn in flight never clears the pick just made: {said}"
    );
    // (What the binding goes on saying is not the conversation's config: an
    // effect that sent the config's nil would show here as a clearing write.)
    assert!(
        chip(&mut app).contains(&"Kimi K3".to_string()),
        "the chip settles on the pick: {:?}",
        chip(&mut app)
    );
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
}

/// A model of another agent takes its agent with it (issue #50): a bot whose
/// own agent can't run it is repaired by picking another agent's model, and the
/// model's id keeps every segment the agent declares (Pi's
/// `opencode-go/deepseek-v4.1-flash` is no `<agent>/…` pair to strip).
#[test]
fn choosing_another_agents_model_switches_the_bot_to_that_agent() {
    let mut app = chat();
    open(&mut app, "z1");
    assert!(app.host.run_command("bot_binding_claude"), "no command bot_binding_claude");
    assert!(app.host.run_command("catalog_pi_provider_model"), "no command catalog_pi_provider_model");
    app.frames(30);
    assert_eq!(state(&app, "fixture_bot_binding"), "claude-code/-", "bound to Claude Code, pinning none");
    // (Opened out: pinning none, the picker shows every agent's tab.)
    app.click("role:button \"Model\"");
    app.frames(30);
    app.click("role:tab \"Pi\"");
    app.frames(20);
    app.click("role:option \"DeepSeek V4.1 Flash opencode-go\"");
    app.frames(30);
    let said = calls(&app);
    assert!(
        said.contains("set_bot_binding:Ada:pi:opencode-go/deepseek-v4.1-flash"),
        "the model's own agent went with it, the id whole: {said}"
    );
    assert!(
        !said.contains("set_bot_binding:Ada:claude-code:"),
        "never the agent the bot left: {said}"
    );
    assert_eq!(
        state(&app, "fixture_bot_binding"),
        "pi/opencode-go/deepseek-v4.1-flash",
        "the binding the engine keeps: {}",
        calls(&app)
    );
    // (Read back from the binding's own agent, so the catalog names it — not
    // from the conversation's config, which still names Claude Code. The name
    // rolls in: given the frames it takes.)
    app.frames(60);
    assert!(
        chip(&mut app).contains(&"DeepSeek V4.1 Flash".to_string()),
        "the chip names the model now running: {:?}",
        chip(&mut app)
    );
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
}

/// The engine refusing the write changes nothing: the line above says so, and
/// the binding it keeps is the one the bot goes on running (issue #50).
#[test]
fn a_refused_binding_write_says_so_and_keeps_the_binding_in_use() {
    let mut app = chat();
    open(&mut app, "z1");
    assert!(app.host.run_command("bot_binding_pinned"), "no command bot_binding_pinned");
    assert!(app.host.run_command("bot_binding_fails"), "no command bot_binding_fails");
    app.frames(30);
    assert_eq!(state(&app, "fixture_bot_binding"), "pi/kimi-k3", "pinned to Pi's model first");
    app.click("role:button \"Model\"");
    app.frames(30);
    // (Folded onto the model it pins: opened out, then another agent's tab.)
    app.click(".folded");
    app.frames(20);
    app.click("role:tab \"Claude\"");
    app.frames(20);
    app.click("role:option \"Sonnet\"");
    app.frames(30);
    assert!(
        app.tree().contains("Couldn't change what the bot runs"),
        "the notice is said:\n{}",
        app.tree()
    );
    assert_eq!(
        state(&app, "fixture_bot_binding"),
        "pi/kimi-k3",
        "nothing was overwritten: {}",
        calls(&app)
    );
    assert_eq!(
        calls(&app).matches("set_bot_binding").count(),
        1,
        "one write, not a retry against a refusing engine: {}",
        calls(&app)
    );
    assert!(app.error().is_none(), "the chat page errored: {:?}", app.error());
}

#[test]
fn an_ordinary_chat_is_unchanged() {
    let mut app = chat();
    open(&mut app, "s1");
    // s1 names Opus, which it runs: the chip says it, not the bot's words.
    assert!(chip(&mut app).contains(&"Opus".to_string()), "the chip names the model it runs: {:?}", chip(&mut app));
    assert!(!app.tree().contains("Agent default"), "no bot words in an ordinary chat:\n{}", app.tree());
    // (Its own pick is kept as this chat's, to go with the next message —
    // the ordinary path, untouched — and never reaches a bot's binding.)
    app.click("role:button \"Model\"");
    app.frames(30);
    app.click(".folded");
    app.frames(30);
    app.click("role:option \"Sonnet\"");
    app.frames(30);
    assert_eq!(state(&app, "chat_model"), "sonnet", "the pick is the chat's own, as before");
    assert!(!calls(&app).contains("set_bot_binding"), "an ordinary chat never touches a bot's binding");
}
