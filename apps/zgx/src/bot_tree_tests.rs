//! A bot's tree gutter is a hit band only (issue #1086): resting on it
//! brightens the line, never a wash behind it. The band keeps the whole
//! 21-point gutter, and the chat rows still stay out from under it.
//! (What the band paints is how it is seen here: a wash is a colour.)

use zgx::canvas::{Brush, Draw};
use zgx::scene::{Color, NodeKind};
use zgx_script::{ScriptHost, testing::TestApp};

const BAND: &str = "#bot-tree-umi";
const LINE: &str = "#bot-chat-bot-umi-line";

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

/// The colour the tree line is drawn with now.
fn ink(app: &mut TestApp, target: &str) -> Color {
    let root = app.target(target).unwrap_or_else(|e| panic!("no {target}: {e}"));
    let scene = app.ui.scene.borrow();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let NodeKind::Canvas(canvas) = scene.kind(id) {
            return canvas
                .commands()
                .iter()
                .find_map(|draw| match draw {
                    Draw::Fill { brush: Brush::Solid(color), .. } => Some(*color),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{target} fills no tree line"));
        }
        stack.extend_from_slice(scene.children(id));
    }
    panic!("{target} draws no canvas");
}

#[test]
fn a_bots_tree_gutter_stays_transparent_on_hover_and_brightens_only_the_line() {
    let mut app = mount();
    let transparent = Color(0, 0, 0, 0);
    assert_eq!(fill(&mut app, BAND), transparent, "the band is transparent at rest");
    let band_id = app.target(BAND).unwrap();
    let band = app.ui.scene.borrow().bounds(band_id);
    let rest_ink = ink(&mut app, LINE);

    app.hover(BAND);
    app.frames(30);
    assert_eq!(fill(&mut app, BAND), transparent, "hovering the tree gutter leaves no background wash");
    let hover_id = app.target(BAND).unwrap();
    let hovered = app.ui.scene.borrow().bounds(hover_id);
    assert_eq!((hovered.x, hovered.y, hovered.width, hovered.height), (band.x, band.y, band.width, band.height), "the whole 21-point hit band is unchanged");
    assert_eq!(band.width, 21., "the gutter stays 21 points wide");
    assert_ne!(ink(&mut app, LINE), rest_ink, "hovering brightens the line itself");
}
