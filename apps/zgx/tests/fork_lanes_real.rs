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

fn open_fixture(fixture: &str, setup: &str, command: &str, width: f32, height: f32) -> TestApp {
    let fixture = fixture.to_owned();
    let app = TestApp::new(move |runtime| ScriptHost::new(runtime, ui_dir().join(fixture)));
    app.ui.scene.borrow_mut().resize(width, height);
    app.frames(20);
    assert!(app.host.run_command(setup), "fixture setup");
    app.frames(10);
    assert!(app.host.run_command(command), "fixture command {command}");
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(15));
        app.frames(25);
    }
    assert_eq!(app.error(), None, "the shell failed");
    app
}

fn open(width: f32, height: f32, command: &str) -> TestApp {
    open_fixture("forks_real_chat_fixture.luau", "forks_real.setup", command, width, height)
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

fn close(got: f32, want: f32) -> bool {
    (got - want).abs() <= 0.51
}

const EMPTY_POINT: &str = "1428d533-d5b7-425b-ae6c-f959aa8a1541";

fn active_lane(command: &str) -> &'static str {
    match command {
        "forks_real.open_left" => FULL,
        "forks_real.open_right" => EMPTY,
        _ => ROOT,
    }
}

#[test]
fn fork_lanes_match_the_composer_width_and_center_every_active_lane() {
    let mut failures = Vec::new();
    for (width, height) in [(1240.0, 800.0), (1800.0, 1000.0)] {
        for command in ["forks_real.open_root", "forks_real.open_left", "forks_real.open_right"] {
            let mut app = open(width, height, command);
            let composer = bounds(&mut app, "#chat-composer");
            let active = bounds(&mut app, &format!("#fork-lane-{}", active_lane(command)));
            for (name, id) in [("root", ROOT), ("full", FULL), ("empty", EMPTY)] {
                let lane = bounds(&mut app, &format!("#fork-lane-{id}"));
                if !close(lane.width, composer.width) {
                    failures.push(format!(
                        "{width}x{height} {command}: {name} lane width {:.1} != composer width {:.1}",
                        lane.width, composer.width
                    ));
                }
            }
            if !close(active.x, composer.x) {
                failures.push(format!(
                    "{width}x{height} {command}: active lane x {:.1} != composer x {:.1}",
                    active.x, composer.x
                ));
            }
            if !close(active.x + active.width / 2.0, composer.x + composer.width / 2.0) {
                failures.push(format!(
                    "{width}x{height} {command}: active lane center {:.1} != composer center {:.1}",
                    active.x + active.width / 2.0,
                    composer.x + composer.width / 2.0
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_populated_forks_connector_starts_at_the_source_cards_center_and_ends_at_the_first_new_cards_top_center() {
    let mut failures = Vec::new();
    for (width, height, command) in [
        (1800.0, 1000.0, "forks_real.open_root"),
        (1800.0, 1000.0, "forks_real.open_left"),
    ] {
        let mut app = open(width, height, command);
        let source = bounds(&mut app, &format!("#{SOURCE_POINT}"));
        let source_lane = bounds(&mut app, &format!("#fork-lane-{ROOT}"));
        let first = bounds(&mut app, &format!("#{FIRST_NEW}"));
        let lane = bounds(&mut app, &format!("#fork-lane-{FULL}"));
        let con = connector(&mut app, FULL);
        let label = format!("{width}x{height} {command} FULL");
        let source_center = source.y + source.height / 2.0;
        let lane_center = lane.x + lane.width / 2.0;
        eprintln!(
            "{label}: anchor=({:.1},{:.1}) source center y={:.1}; tip=({:.1},{:.1}) lane center x={:.1} first top y={:.1}; base y={:.1}",
            con.anchor.0,
            con.anchor.1,
            source_center,
            con.tip.0,
            con.tip.1,
            lane_center,
            first.y,
            con.base_y,
        );
        if !close(con.anchor.1, source_center) {
            failures.push(format!(
                "{label}: connector tail y {:.1} is not the source card's vertical center {:.1} ({:.1}..{:.1})",
                con.anchor.1,
                source_center,
                source.y,
                source.y + source.height,
            ));
        }
        if !(con.anchor.0 >= source_lane.x - 12.0
            && con.anchor.0 <= source_lane.x + source_lane.width + 12.0)
        {
            failures.push(format!(
                "{label}: connector tail x {:.1} is not beside the source lane {:.1}..{:.1}",
                con.anchor.0,
                source_lane.x,
                source_lane.x + source_lane.width,
            ));
        }
        if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
            failures.push(format!(
                "{label}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                con.anchor.1, con.tip.1, con.base_y,
            ));
        }
        if !close(con.tip.0, lane_center) {
            failures.push(format!(
                "{label}: arrowhead x {:.1} is not the target lane's horizontal center {:.1}",
                con.tip.0, lane_center,
            ));
        }
        if !close(con.tip.1, first.y) {
            failures.push(format!(
                "{label}: arrowhead y {:.1} is not the first new card's top {:.1}",
                con.tip.1, first.y,
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_empty_forks_connector_starts_at_the_source_cards_center_and_ends_at_the_composer_top_center_of_its_lane() {
    let mut failures = Vec::new();
    for (width, height, command) in [
        (1240.0, 800.0, "forks_real.open_right"),
        (1800.0, 1000.0, "forks_real.open_right"),
        (1800.0, 1000.0, "forks_real.open_root"),
    ] {
        let mut app = open(width, height, command);
        let source = bounds(&mut app, &format!("#{EMPTY_POINT}"));
        let source_lane = bounds(&mut app, &format!("#fork-lane-{ROOT}"));
        let composer = bounds(&mut app, "#chat-composer");
        let lane = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
        let con = connector(&mut app, EMPTY);
        let label = format!("{width}x{height} {command} EMPTY");
        let source_center = source.y + source.height / 2.0;
        let lane_center = lane.x + lane.width / 2.0;
        eprintln!(
            "{label}: anchor=({:.1},{:.1}) source center y={:.1}; tip=({:.1},{:.1}) lane center x={:.1} composer top y={:.1}; base y={:.1}",
            con.anchor.0,
            con.anchor.1,
            source_center,
            con.tip.0,
            con.tip.1,
            lane_center,
            composer.y,
            con.base_y,
        );
        if !close(con.anchor.1, source_center) {
            failures.push(format!(
                "{label}: connector tail y {:.1} is not the source card's vertical center {:.1} ({:.1}..{:.1})",
                con.anchor.1,
                source_center,
                source.y,
                source.y + source.height,
            ));
        }
        if !(con.anchor.0 >= source_lane.x - 12.0
            && con.anchor.0 <= source_lane.x + source_lane.width + 12.0)
        {
            failures.push(format!(
                "{label}: connector tail x {:.1} is not beside the source lane {:.1}..{:.1}",
                con.anchor.0,
                source_lane.x,
                source_lane.x + source_lane.width,
            ));
        }
        if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
            failures.push(format!(
                "{label}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                con.anchor.1, con.tip.1, con.base_y,
            ));
        }
        if !close(con.tip.0, lane_center) {
            failures.push(format!(
                "{label}: arrowhead x {:.1} is not the target lane's horizontal center {:.1}",
                con.tip.0, lane_center,
            ));
        }
        if !close(con.tip.1, composer.y) {
            failures.push(format!(
                "{label}: arrowhead y {:.1} is not the composer top {:.1}",
                con.tip.1, composer.y,
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_fork_connector_is_not_drawn_when_the_target_lane_center_is_offscreen() {
    for command in ["forks_real.open_root", "forks_real.open_left", "forks_real.open_right"] {
        let mut app = open(1240.0, 800.0, command);
        let viewport = bounds(&mut app, "#fork-lanes");
        for (id, name) in [(FULL, "FULL"), (EMPTY, "EMPTY")] {
            let lane = bounds(&mut app, &format!("#fork-lane-{id}"));
            let center = lane.x + lane.width / 2.0;
            let center_visible = center >= viewport.x + 4.0 && center <= viewport.x + viewport.width - 4.0;
            let drawn = in_tree(&mut app, &format!("#fork-connector-{id}"));
            if !center_visible {
                assert!(
                    !drawn,
                    "{command}: {name} target center x {center:.1} is outside the viewport {:.1}..{:.1} but its connector is drawn",
                    viewport.x,
                    viewport.x + viewport.width,
                );
            }
        }
    }
}

#[test]
fn connectors_stay_anchored_to_the_source_card_and_land_centered_in_every_active_lane_state() {
    let mut failures = Vec::new();
    for (width, height) in [(1240.0, 800.0), (1800.0, 1000.0)] {
        for command in ["forks_real.open_root", "forks_real.open_left", "forks_real.open_right"] {
            let mut app = open(width, height, command);
            let composer = bounds(&mut app, "#chat-composer");
            let viewport = bounds(&mut app, "#fork-lanes");

            if in_tree(&mut app, &format!("#fork-connector-{FULL}")) {
                let source = bounds(&mut app, &format!("#{SOURCE_POINT}"));
                let first = bounds(&mut app, &format!("#{FIRST_NEW}"));
                let lane = bounds(&mut app, &format!("#fork-lane-{FULL}"));
                let con = connector(&mut app, FULL);
                let at = format!("{width}x{height} {command} FULL");
                if !close(con.anchor.1, source.y + source.height / 2.0) {
                    failures.push(format!(
                        "{at}: anchor y {:.1} is not the source card center {:.1}",
                        con.anchor.1,
                        source.y + source.height / 2.0,
                    ));
                }
                if !close(con.tip.0, lane.x + lane.width / 2.0) {
                    failures.push(format!(
                        "{at}: arrowhead x {:.1} is not the lane center {:.1}",
                        con.tip.0,
                        lane.x + lane.width / 2.0,
                    ));
                }
                if !close(con.tip.1, first.y) {
                    failures.push(format!(
                        "{at}: arrowhead y {:.1} is not the first new card top {:.1}",
                        con.tip.1, first.y,
                    ));
                }
                if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
                    failures.push(format!(
                        "{at}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                        con.anchor.1, con.tip.1, con.base_y,
                    ));
                }
            } else {
                let lane = bounds(&mut app, &format!("#fork-lane-{FULL}"));
                let center = lane.x + lane.width / 2.0;
                let center_visible =
                    center >= viewport.x + 4.0 && center <= viewport.x + viewport.width - 4.0;
                if center_visible {
                    let source = bounds(&mut app, &format!("#{SOURCE_POINT}"));
                    let first = bounds(&mut app, &format!("#{FIRST_NEW}"));
                    let source_center = source.y + source.height / 2.0;
                    // When the target lane is centered in view, the connector
                    // is only omitted if the first new card is already at or
                    // above the fork tail (so there is no downward leg left).
                    if first.y > source_center + 8.0 {
                        failures.push(format!(
                            "{width}x{height} {command}: FULL target center is visible and the first new card is below the tail, but its connector is missing"
                        ));
                    }
                }
            }

            if in_tree(&mut app, &format!("#fork-connector-{EMPTY}")) {
                let source = bounds(&mut app, &format!("#{EMPTY_POINT}"));
                let lane = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
                let con = connector(&mut app, EMPTY);
                let at = format!("{width}x{height} {command} EMPTY");
                if !close(con.anchor.1, source.y + source.height / 2.0) {
                    failures.push(format!(
                        "{at}: anchor y {:.1} is not the source card center {:.1}",
                        con.anchor.1,
                        source.y + source.height / 2.0,
                    ));
                }
                if !close(con.tip.0, lane.x + lane.width / 2.0) {
                    failures.push(format!(
                        "{at}: arrowhead x {:.1} is not the lane center {:.1}",
                        con.tip.0,
                        lane.x + lane.width / 2.0,
                    ));
                }
                if !close(con.tip.1, composer.y) {
                    failures.push(format!(
                        "{at}: arrowhead y {:.1} is not the composer top {:.1}",
                        con.tip.1, composer.y,
                    ));
                }
                if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
                    failures.push(format!(
                        "{at}: arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                        con.anchor.1, con.tip.1, con.base_y,
                    ));
                }
            } else {
                let lane = bounds(&mut app, &format!("#fork-lane-{EMPTY}"));
                let center = lane.x + lane.width / 2.0;
                let center_visible =
                    center >= viewport.x + 4.0 && center <= viewport.x + viewport.width - 4.0;
                if center_visible {
                    failures.push(format!(
                        "{width}x{height} {command}: EMPTY target center is visible but its connector is missing"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_nested_forks_connector_starts_at_its_source_forks_card_and_ends_at_its_own_first_new_card() {
    let mut failures = Vec::new();
    for setup in [
        "forks_lanes_nested.setup_chain",
        "forks_lanes_nested.setup_chain_sides",
    ] {
        let mut app = open_fixture(
            "forks_lanes_nested_fixture.luau",
            setup,
            "forks_lanes_nested.open_nested",
            1800.0,
            1000.0,
        );
        let source = bounds(&mut app, "#fork-lane-fa >> #fa-new-reply");
        let source_lane = bounds(&mut app, "#fork-lane-fa");
        let first = bounds(&mut app, "#fork-lane-fc >> #fc-new-user");
        let lane = bounds(&mut app, "#fork-lane-fc");
        let con = connector(&mut app, "fc");
        let source_center = source.y + source.height / 2.0;
        let lane_center = lane.x + lane.width / 2.0;
        if !close(con.anchor.1, source_center) {
            failures.push(format!(
                "{setup}: nested connector tail y {:.1} is not its source card's vertical center {:.1}",
                con.anchor.1, source_center
            ));
        }
        if !(con.anchor.0 >= source_lane.x - 12.0
            && con.anchor.0 <= source_lane.x + source_lane.width + 12.0)
        {
            failures.push(format!(
                "{setup}: nested connector tail x {:.1} is not beside its source lane {:.1}..{:.1}",
                con.anchor.0,
                source_lane.x,
                source_lane.x + source_lane.width
            ));
        }
        if !close(con.tip.0, lane_center) {
            failures.push(format!(
                "{setup}: nested arrowhead x {:.1} is not the nested lane center {:.1}",
                con.tip.0, lane_center
            ));
        }
        if !close(con.tip.1, first.y) {
            failures.push(format!(
                "{setup}: nested arrowhead y {:.1} is not the nested lane's first new card top {:.1}",
                con.tip.1, first.y
            ));
        }
        if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
            failures.push(format!(
                "{setup}: nested arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                con.anchor.1, con.tip.1, con.base_y
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_third_or_fourth_fork_still_anchors_its_connector_to_the_source_card_and_its_own_lane() {
    let mut failures = Vec::new();
    for (setup, command, fork) in [
        ("forks_lanes_nested.setup_many3", "forks_lanes_nested.open_third", "fc"),
        ("forks_lanes_nested.setup_many4", "forks_lanes_nested.open_fourth", "fd"),
    ] {
        let mut app = open_fixture(
            "forks_lanes_nested_fixture.luau",
            setup,
            command,
            1800.0,
            1000.0,
        );
        let source = bounds(&mut app, "#fork-lane-a2 >> #m2");
        let first_lane = bounds(&mut app, "#fork-lane-a2");
        let composer = bounds(&mut app, "#chat-composer");
        let lane = bounds(&mut app, &format!("#fork-lane-{fork}"));
        let con = connector(&mut app, fork);
        let source_center = source.y + source.height / 2.0;
        let lane_center = lane.x + lane.width / 2.0;
        if !close(con.anchor.1, source_center) {
            failures.push(format!(
                "{setup}: {fork} connector tail y {:.1} is not the source card's vertical center {:.1}",
                con.anchor.1, source_center
            ));
        }
        if !(con.anchor.0 >= first_lane.x - 12.0
            && con.anchor.0 <= first_lane.x + first_lane.width + 12.0)
        {
            failures.push(format!(
                "{setup}: {fork} connector tail x {:.1} is not beside the source lane {:.1}..{:.1}",
                con.anchor.0,
                first_lane.x,
                first_lane.x + first_lane.width
            ));
        }
        if !close(con.tip.0, lane_center) {
            failures.push(format!(
                "{setup}: {fork} arrowhead x {:.1} is not its lane center {:.1}",
                con.tip.0, lane_center
            ));
        }
        if !close(con.tip.1, composer.y) {
            failures.push(format!(
                "{setup}: {fork} arrowhead y {:.1} is not the composer top {:.1}",
                con.tip.1, composer.y
            ));
        }
        if !(con.tip.1 > con.base_y && con.tip.1 > con.anchor.1 + 8.0) {
            failures.push(format!(
                "{setup}: {fork} arrow does not travel downward (anchor y {:.1}, tip y {:.1}, base y {:.1})",
                con.anchor.1, con.tip.1, con.base_y
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
