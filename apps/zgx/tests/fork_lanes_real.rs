//! Fork-lane branch connector geometry against the real chat
//! 06abc626-3e9f-4796-9120-fbd1db47c2bc shape (root + left populated fork +
//! right empty fork, with the real reasoning/text rows and seam).
//!
//! The connector canvas is inspected directly: where the stroke starts, what
//! the arrowhead's tip is, and whether the tip lands cleanly at the target
//! first new message's top or the composer's top — never inside a message and
//! never in empty space when the target lane is offscreen.

use std::path::PathBuf;

use zgx::canvas::{Draw, Segment};
use zgx::scene::{NodeKind, Rect};
use zgx_script::{ScriptHost, testing::TestApp};

const ROOT: &str = "06abc626-3e9f-4796-9120-fbd1db47c2bc";
const EMPTY: &str = "e6caf5a9-a33a-49d5-968d-253adc307c7c";
const FULL: &str = "f16aa69e-22d3-44ec-9bec-61f223e2cffa";
const SOURCE_POINT: &str = "9f90a5ff-7bad-47f9-83bf-cd9b2af87894";
const FIRST_NEW: &str = "2772982e-26d4-45b3-8213-07383f118c2c";

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn open(width: f32, height: f32, command: &str) -> TestApp {
    let app = TestApp::new(move |runtime| {
        ScriptHost::new(runtime, ui_dir().join("forks_real_chat_fixture.luau"))
    });
    app.ui.scene.borrow_mut().resize(width, height);
    app.frames(20);
    assert!(app.host.run_command("forks_real.setup"), "fixture setup");
    app.frames(10);
    assert!(app.host.run_command(command), "fixture command {command}");
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(15));
        app.frames(25);
    }
    assert_eq!(app.error(), None, "the shell failed");
    app
}

fn bounds(app: &mut TestApp, selector: &str) -> Rect {
    let id = app
        .find(selector)
        .unwrap_or_else(|| panic!("missing `{selector}`:\n{}", app.tree()));
    app.ui.scene.borrow().bounds(id)
}

fn in_tree(app: &mut TestApp, selector: &str) -> bool {
    app.find(selector).is_some()
}

#[derive(Debug)]
struct Connector {
    anchor: (f32, f32),
    tip: (f32, f32),
    base_y: f32,
}

/// The connector's stroke start and arrowhead tip, in window coordinates.
fn connector(app: &mut TestApp, id: &str) -> Connector {
    let selector = format!("#fork-connector-{id}");
    let canvas_id = app
        .find(&selector)
        .unwrap_or_else(|| panic!("missing connector {selector}:\n{}", app.tree()));
    let scene = app.ui.scene.borrow();
    let mut stack = vec![canvas_id];
    let (canvas_bounds, canvas) = loop {
        let Some(id) = stack.pop() else {
            panic!("{selector} draws no canvas");
        };
        if let NodeKind::Canvas(canvas) = scene.kind(id) {
            break (scene.bounds(id), canvas);
        }
        stack.extend_from_slice(scene.children(id));
    };
    let mut anchor = None;
    let mut tip = None;
    let mut base_y = None;
    for draw in canvas.commands() {
        match draw {
            Draw::Stroke { path, .. } if anchor.is_none() => {
                if let Some(Segment::Move(p)) = path.segments().first() {
                    anchor = Some((canvas_bounds.x + p.x, canvas_bounds.y + p.y));
                }
            }
            Draw::Fill { path, .. } => {
                let mut points = Vec::new();
                for segment in path.segments() {
                    match segment {
                        Segment::Move(p) => points.push((p.x, p.y)),
                        Segment::Line(p) => points.push((p.x, p.y)),
                        _ => {}
                    }
                }
                if points.len() >= 3 {
                    let (x, y) = points[0];
                    let base = (points[1].1 + points[2].1) / 2.0;
                    tip = Some((canvas_bounds.x + x, canvas_bounds.y + y));
                    base_y = Some(canvas_bounds.y + base);
                    break;
                }
            }
            _ => {}
        }
    }
    Connector {
        anchor: anchor.unwrap_or_else(|| panic!("{selector} draws no stroke start")),
        tip: tip.unwrap_or_else(|| panic!("{selector} draws no arrowhead")),
        base_y: base_y.unwrap_or_else(|| panic!("{selector} draws no arrowhead base")),
    }
}

#[test]
fn a_populated_forks_connector_starts_beside_the_source_row_and_ends_at_the_first_new_rows_top() {
    let mut failures = Vec::new();
    for (width, height) in [(1240.0, 800.0), (1800.0, 1000.0)] {
        let mut app = open(width, height, "forks_real.open_root");
        let source = bounds(&mut app, &format!("#{SOURCE_POINT}"));
        let source_lane = bounds(&mut app, &format!("#fork-lane-{ROOT}"));
        let first = bounds(&mut app, &format!("#{FIRST_NEW}"));
        let target_lane = bounds(&mut app, &format!("#fork-lane-{FULL}"));
        let con = connector(&mut app, FULL);
        eprintln!(
            "{width}x{height}: lane y={:.1}..{:.1}; anchor=({:.1},{:.1}) source row y={:.1}..{:.1} lane x={:.1}..{:.1}; tip=({:.1},{:.1}) base y={:.1} first row y={:.1}..{:.1}",
            target_lane.y,
            target_lane.y + target_lane.height,
            con.anchor.0,
            con.anchor.1,
            source.y,
            source.y + source.height,
            source_lane.x,
            source_lane.x + source_lane.width,
            con.tip.0,
            con.tip.1,
            con.base_y,
            first.y,
            first.y + first.height,
        );
        if !(con.anchor.1 >= source.y && con.anchor.1 <= source.y + source.height) {
            failures.push(format!(
                "{width}x{height}: the connector starts at y {:.1}, off the source fork-point row {:.1}..{:.1}",
                con.anchor.1,
                source.y,
                source.y + source.height,
            ));
        }
        if !(con.anchor.0 >= source_lane.x - 12.0
            && con.anchor.0 <= source_lane.x + source_lane.width + 12.0)
        {
            failures.push(format!(
                "{width}x{height}: the connector starts at x {:.1}, not beside the source lane {:.1}..{:.1}",
                con.anchor.0,
                source_lane.x,
                source_lane.x + source_lane.width,
            ));
        }
        if !(con.tip.1 > con.base_y) {
            failures.push(format!(
                "{width}x{height}: the arrowhead points up (tip y {:.1}, base y {:.1})",
                con.tip.1, con.base_y,
            ));
        }
        if !(con.tip.1 <= first.y) {
            failures.push(format!(
                "{width}x{height}: the arrow tip at y {:.1} overlaps the first new message row {:.1}..{:.1} instead of stopping at its top",
                con.tip.1,
                first.y,
                first.y + first.height,
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_empty_forks_connector_ends_at_the_composer_top_when_its_lane_is_visible() {
    let mut app = open(1240.0, 800.0, "forks_real.open_root");
    let composer = bounds(&mut app, "#chat-composer");
    let lane = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
    let con = connector(&mut app, EMPTY);
    eprintln!(
        "empty: lane x={:.1}..{:.1}, composer y={:.1}, tip=({:.1},{:.1})",
        lane.x,
        lane.x + lane.width,
        composer.y,
        con.tip.0,
        con.tip.1,
    );
    assert!(con.tip.1 > con.base_y, "the empty fork's arrow points up");
    assert!(
        con.tip.1 <= composer.y && con.tip.1 >= composer.y - 12.0,
        "the empty fork's arrow tip at y {:.1} is not at the composer's top {:.1}",
        con.tip.1,
        composer.y,
    );
    assert!(
        con.tip.0 >= lane.x && con.tip.0 <= lane.x + lane.width,
        "the empty fork's arrow tip at x {:.1} is outside its lane {:.1}..{:.1}",
        con.tip.0,
        lane.x,
        lane.x + lane.width,
    );
    assert!(
        con.tip.0 >= composer.x && con.tip.0 <= composer.x + composer.width,
        "the empty fork's arrow tip at x {:.1} is outside the composer {:.1}..{:.1}",
        con.tip.0,
        composer.x,
        composer.x + composer.width,
    );
}

#[test]
fn a_fork_connector_is_not_drawn_into_empty_space_when_its_lane_is_offscreen() {
    // Left populated active at 1240: the right empty fork is entirely offscreen.
    let mut app = open(1240.0, 800.0, "forks_real.open_left");
    let viewport = bounds(&mut app, "#fork-lanes");
    let right = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
    let offscreen = right.x >= viewport.x + viewport.width || right.x + right.width <= viewport.x;
    assert!(offscreen, "fixture expectation: the right empty lane is offscreen");
    if in_tree(&mut app, &format!("#fork-connector-{EMPTY}")) {
        let con = connector(&mut app, EMPTY);
        assert!(
            con.tip.0 >= right.x && con.tip.0 <= right.x + right.width,
            "the offscreen empty fork's connector is drawn pointing at ({:.1},{:.1}) outside its lane {:.1}..{:.1}",
            con.tip.0,
            con.tip.1,
            right.x,
            right.x + right.width,
        );
    }

    // Right empty active at 1240: the left populated fork is entirely offscreen.
    let mut app = open(1240.0, 800.0, "forks_real.open_right");
    let viewport = bounds(&mut app, "#fork-lanes");
    let left = bounds(&mut app, &format!("#fork-lane-{FULL}"));
    let offscreen = left.x >= viewport.x + viewport.width || left.x + left.width <= viewport.x;
    assert!(offscreen, "fixture expectation: the left populated lane is offscreen");
    if in_tree(&mut app, &format!("#fork-connector-{FULL}")) {
        let con = connector(&mut app, FULL);
        assert!(
            con.tip.0 >= left.x && con.tip.0 <= left.x + left.width,
            "the offscreen populated fork's connector is drawn pointing at ({:.1},{:.1}) outside its lane {:.1}..{:.1}",
            con.tip.0,
            con.tip.1,
            left.x,
            left.x + left.width,
        );
    }
}

#[test]
fn connectors_stay_anchored_to_the_source_card_and_land_right_in_every_active_lane_state() {
    let mut failures = Vec::new();
    for (width, height) in [(1240.0, 800.0), (1800.0, 1000.0)] {
        for command in ["forks_real.open_root", "forks_real.open_left", "forks_real.open_right"] {
            let mut app = open(width, height, command);
            let composer = bounds(&mut app, "#chat-composer");
            let viewport = bounds(&mut app, "#fork-lanes");
            let root_lane = bounds(&mut app, &format!("#fork-lane-{ROOT}"));

            let full_visible = {
                let b = bounds(&mut app, &format!("#fork-lane-{FULL}"));
                b.x + b.width > viewport.x && b.x < viewport.x + viewport.width
            };
            let empty_visible = {
                let b = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
                b.x + b.width > viewport.x && b.x < viewport.x + viewport.width
            };

            if in_tree(&mut app, &format!("#fork-connector-{FULL}")) {
                let source = bounds(&mut app, &format!("#{SOURCE_POINT}"));
                let first = bounds(&mut app, &format!("#{FIRST_NEW}"));
                let lane = bounds(&mut app, &format!("#fork-lane-{FULL}"));
                let con = connector(&mut app, FULL);
                let at = format!("{width}x{height} {command} FULL");
                if !(con.anchor.1 >= source.y && con.anchor.1 <= source.y + source.height) {
                    failures.push(format!(
                        "{at}: anchor y {:.1} is not beside the source card {:.1}..{:.1}",
                        con.anchor.1,
                        source.y,
                        source.y + source.height,
                    ));
                }
                if !(con.anchor.0 >= root_lane.x - 12.0
                    && con.anchor.0 <= root_lane.x + root_lane.width + 12.0)
                {
                    failures.push(format!(
                        "{at}: anchor x {:.1} is not beside the root lane {:.1}..{:.1}",
                        con.anchor.0,
                        root_lane.x,
                        root_lane.x + root_lane.width,
                    ));
                }
                if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
                    failures.push(format!(
                        "{at}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                        con.anchor.1, con.tip.1, con.base_y,
                    ));
                }
                if !(con.tip.1 <= first.y && first.y - con.tip.1 <= 1.0) {
                    failures.push(format!(
                        "{at}: arrow tip y {:.1} does not stop at the first new row top {:.1}",
                        con.tip.1, first.y,
                    ));
                }
                if !(con.tip.0 >= lane.x && con.tip.0 <= lane.x + lane.width) {
                    failures.push(format!(
                        "{at}: arrow tip x {:.1} is outside its lane {:.1}..{:.1}",
                        con.tip.0,
                        lane.x,
                        lane.x + lane.width,
                    ));
                }
            } else if full_visible {
                failures.push(format!(
                    "{width}x{height} {command}: the visible populated fork has no connector"
                ));
            }

            if in_tree(&mut app, &format!("#fork-connector-{EMPTY}")) {
                let source = bounds(&mut app, &format!("#1428d533-d5b7-425b-ae6c-f959aa8a1541"));
                let lane = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
                let con = connector(&mut app, EMPTY);
                let at = format!("{width}x{height} {command} EMPTY");
                if !(con.anchor.1 >= source.y && con.anchor.1 <= source.y + source.height) {
                    failures.push(format!(
                        "{at}: anchor y {:.1} is not beside the source card {:.1}..{:.1}",
                        con.anchor.1,
                        source.y,
                        source.y + source.height,
                    ));
                }
                if !(con.anchor.0 >= root_lane.x - 12.0
                    && con.anchor.0 <= root_lane.x + root_lane.width + 12.0)
                {
                    failures.push(format!(
                        "{at}: anchor x {:.1} is not beside the root lane {:.1}..{:.1}",
                        con.anchor.0,
                        root_lane.x,
                        root_lane.x + root_lane.width,
                    ));
                }
                if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
                    failures.push(format!(
                        "{at}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                        con.anchor.1, con.tip.1, con.base_y,
                    ));
                }
                if !(con.tip.1 <= composer.y && composer.y - con.tip.1 <= 1.0) {
                    failures.push(format!(
                        "{at}: arrow tip y {:.1} does not stop at the composer top {:.1}",
                        con.tip.1, composer.y,
                    ));
                }
                if !(con.tip.0 >= lane.x && con.tip.0 <= lane.x + lane.width) {
                    failures.push(format!(
                        "{at}: arrow tip x {:.1} is outside its lane {:.1}..{:.1}",
                        con.tip.0,
                        lane.x,
                        lane.x + lane.width,
                    ));
                }
                if !(con.tip.0 >= composer.x && con.tip.0 <= composer.x + composer.width) {
                    failures.push(format!(
                        "{at}: arrow tip x {:.1} is outside the composer {:.1}..{:.1}",
                        con.tip.0,
                        composer.x,
                        composer.x + composer.width,
                    ));
                }
            } else if empty_visible {
                // An empty fork's connector points at the composer, so it is
                // only drawn when the visible slice of the lane overlaps the
                // composer's horizontal span.
                let lane_box = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
                let visible_l = lane_box.x.max(viewport.x);
                let visible_r = (lane_box.x + lane_box.width).min(viewport.x + viewport.width);
                if visible_r > composer.x && visible_l < composer.x + composer.width {
                    failures.push(format!(
                        "{width}x{height} {command}: the visible empty fork has no connector"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
