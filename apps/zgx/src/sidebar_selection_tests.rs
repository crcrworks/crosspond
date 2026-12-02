//! A row's wash is its own (issue #202): a bot's chat and thread rows asked
//! the shell's selection with `peek`, so a row never heard the choice move.
//! Every chat the person had opened went on looking chosen and the one they
//! were in could go without its wash — the sidebar read as all rows lit.
//! Mounted headless on the shell's fixture, whose `fixture.bot_chats` gives
//! Umi a second chat with a thread hanging under it.
//!
//! (What a row paints is how it is seen here: a wash is a colour.)

use zgx::scene::{Color, NodeKind};
use zgx_script::{ScriptHost, Value, testing::TestApp};

/// Umi's own conversation, the second chat the fixture gives it, and that
/// chat's thread.
const MAIN: &str = "#bot-chat-bot-umi";
const CHAT: &str = "#bot-chat-bot-umi-2";
const THREAD: &str = "#bot-thread-bot-umi-2-t1";

fn mount() -> TestApp {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1240., 1000.);
    app.frames(30);
    assert!(app.host.run_command("fixture.bot_chats"), "the fixture's bot chats");
    app.frames(30);
    assert_eq!(app.error(), None, "the shell failed");
    app
}

/// What `target` draws its box with, as it paints now.
fn fill(app: &mut TestApp, target: &str) -> Color {
    let id = app.target(target).unwrap_or_else(|e| panic!("no {target}: {e}"));
    match app.ui.scene.borrow().kind(id) {
        NodeKind::Panel { quad, .. } | NodeKind::Quad(quad) => quad.fill,
        _ => panic!("{target} paints no box of its own"),
    }
}

/// Chosen from outside the tree, as opening it elsewhere would: no chat
/// opens and no row is made again, so the row has to hear the choice move.
fn select(app: &mut TestApp, chat: &str) {
    app.host
        .set_state("shell_selected", Value::Str(chat.into()))
        .expect("the shell's selection");
    app.frames(30);
}

/// `target` chosen with a click of its own row.
fn choose(app: &mut TestApp, target: &str) {
    app.click(target);
    app.frames(30);
    assert_eq!(app.error(), None, "choosing {target} failed");
}

#[test]
fn a_bots_chat_and_thread_rows_wash_follows_the_selection() {
    let mut app = mount();
    select(&mut app, "bot-umi-2");
    let chosen = fill(&mut app, CHAT);
    let plain = fill(&mut app, MAIN);
    assert_ne!(chosen, plain, "the chat selected is washed and the other is not");
    // The other way: the wash goes to the chat selected and leaves the one
    // selected before it (which stayed behind, lit, before #202).
    select(&mut app, "bot-umi");
    assert_eq!(fill(&mut app, MAIN), chosen, "the chat selected takes the wash");
    assert_eq!(fill(&mut app, CHAT), plain, "the chat selected before gives it up");
    // A thread of that chat: the wash goes to the thread's own row, and the
    // chat it hangs under lets go of it too.
    select(&mut app, "bot-umi-2-t1");
    assert_ne!(fill(&mut app, THREAD), plain, "the thread selected is washed");
    assert_eq!(fill(&mut app, CHAT), plain, "its chat gives the wash up");
}

#[test]
fn a_click_of_a_rows_own_chooses_it_and_no_other() {
    let mut app = mount();
    choose(&mut app, CHAT);
    let chosen = fill(&mut app, CHAT);
    let plain = fill(&mut app, MAIN);
    assert_ne!(chosen, plain, "the chat clicked is washed and the other is not");
    choose(&mut app, MAIN);
    assert_eq!(fill(&mut app, MAIN), chosen, "the chat clicked now takes the wash");
    assert_eq!(fill(&mut app, CHAT), plain, "the chat clicked before gives it up");
    choose(&mut app, THREAD);
    assert_ne!(fill(&mut app, THREAD), plain, "the thread clicked is washed");
    assert_eq!(fill(&mut app, CHAT), plain, "its chat gives the wash up");
}

#[test]
fn a_chat_row_still_washes_under_the_pointer() {
    let mut app = mount();
    select(&mut app, "bot-umi");
    let plain = fill(&mut app, CHAT);
    assert_ne!(fill(&mut app, MAIN), plain, "the chat selected is washed");
    app.hover(CHAT);
    app.frames(30);
    assert_ne!(fill(&mut app, CHAT), plain, "the pointer resting on it washes it");
    app.hover(MAIN);
    app.frames(30);
    assert_eq!(fill(&mut app, CHAT), plain, "and leaving it takes the wash away");
}
