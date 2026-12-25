//! A bot chat row's tree branch stops before the highlight pill's left edge
//! on selected and hovered rows, while a resting row keeps its full branch.
//! (The canvas path is what is drawn; its rightmost point is the branch tip.)

use zgx::canvas::{Draw, Segment};
use zgx::scene::{NodeKind, Rect};
use zgx_script::{ScriptHost, testing::TestApp};

const MAIN: &str = "#bot-chat-bot-umi";
const CHAT: &str = "#bot-chat-bot-umi-2";

fn mount_command(command: &str) -> TestApp {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1240., 1000.);
    app.frames(30);
    assert!(app.host.run_command(command), "the fixture's {command}");
    app.frames(30);
    assert_eq!(app.error(), None, "the shell failed");
    app
}

fn mount() -> TestApp {
    mount_command("fixture.bot_chats")
}

fn bounds(app: &mut TestApp, target: &str) -> Rect {
    let id = app.target(target).unwrap_or_else(|e| panic!("no {target}: {e}"));
    app.ui.scene.borrow().bounds(id)
}

/// The rightmost x of the branch a row draws, in its line canvas's coordinates.
fn branch_tip(app: &mut TestApp, target: &str) -> f32 {
    let root = app.target(target).unwrap_or_else(|e| panic!("no {target}: {e}"));
    let scene = app.ui.scene.borrow();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let NodeKind::Canvas(canvas) = scene.kind(id) {
            let mut right = f32::NEG_INFINITY;
            for draw in canvas.commands() {
                if let Draw::Fill { path, .. } = draw {
                    for segment in path.segments() {
                        let x = match segment {
                            Segment::Move(p) | Segment::Line(p) => p.x,
                            Segment::Quadratic(a, b) => a.x.max(b.x),
                            Segment::Cubic(a, b, c) => a.x.max(b.x).max(c.x),
                            Segment::Close => f32::NEG_INFINITY,
                        };
                        right = right.max(x);
                    }
                }
            }
            return right;
        }
        stack.extend_from_slice(scene.children(id));
    }
    panic!("{target} draws no canvas");
}

/// Where the highlight pill starts, in the line canvas's coordinates.
fn pill_left(app: &mut TestApp, row: &str, line: &str) -> f32 {
    bounds(app, row).x - bounds(app, line).x
}

#[test]
fn an_unselected_bot_chats_branch_keeps_its_full_length() {
    let mut app = mount();
    let line = format!("{MAIN}-line");
    assert_eq!(branch_tip(&mut app, &line), 25., "a resting row's branch reaches 4 points before its glyph");
    assert_eq!(pill_left(&mut app, MAIN, &line), 21., "the wash starts one gutter in");
}

#[test]
fn a_selected_bot_chats_branch_stops_before_the_highlight_pills_left_edge() {
    let mut app = mount();
    app.click(MAIN);
    app.frames(30);
    let line = format!("{MAIN}-line");
    let edge = pill_left(&mut app, MAIN, &line);
    let tip = branch_tip(&mut app, &line);
    assert!(tip <= edge, "the selected row's branch ends at {tip}, past the pill's left edge {edge}");
}

#[test]
fn a_hovered_bot_chats_branch_stops_before_the_highlight_pills_left_edge() {
    let mut app = mount();
    app.hover(CHAT);
    app.frames(30);
    let line = format!("{CHAT}-line");
    let edge = pill_left(&mut app, CHAT, &line);
    let tip = branch_tip(&mut app, &line);
    assert!(tip <= edge, "the hovered row's branch ends at {tip}, past the pill's left edge {edge}");
}

#[test]
fn a_hovered_bot_pager_branch_stops_before_its_wash() {
    let mut app = mount_command("fixture.bot_many_chats");
    let line = "#bot-more-umi-line";
    app.hover("#bot-more-umi");
    app.frames(30);
    let edge = pill_left(&mut app, "#bot-more-umi", line);
    let tip = branch_tip(&mut app, line);
    assert!(tip <= edge, "the hovered pager's branch ends at {tip}, past its wash's left edge {edge}");
}
