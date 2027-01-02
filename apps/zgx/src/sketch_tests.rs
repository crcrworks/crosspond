//! Sketch's middle-button pan: the host listener on the window root publishes
//! cumulative drag deltas in `sketch.pan`, ends on the middle button's release
//! (not on leaving the board), and leaves Sketch's own primary-button drawing
//! gestures alone. Mounted on the chat fixture headless, its pads drawn by
//! ui/ds/sketch.luau.

use zgx::input::{InputEvent, Modifiers, PointerButton};
use zgx_script::{ScriptHost, Value, testing::TestApp};

use crate::sketch;

const W: f32 = 1000.;
const H: f32 = 900.;

fn mount_with_sketch() -> (TestApp, zgx::input::InputBinding) {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/chat_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(30);
    assert!(app.host.run_command("go_home"), "go_home runs");
    app.frames(60);
    app.click("role:button \"Attach\"");
    app.frames(20);
    assert!(
        app.find("role:menuitem \"Sketch\"").is_some(),
        "the Attach menu offers Sketch"
    );
    app.click("role:menuitem \"Sketch\"");
    app.frames(30);
    assert!(
        app.find("#composer-sketch-board").is_some(),
        "the sketch board opens"
    );
    assert!(
        app.error().is_none(),
        "the sketch fixture errored: {:?}",
        app.error()
    );
    let binding = sketch::pan(&app.host, &app.handle, &app.ui);
    (app, binding)
}

fn pan_state(app: &TestApp) -> Option<(bool, f64, f64)> {
    let (_, value) = app
        .host
        .states()
        .into_iter()
        .find(|(name, _)| name == "sketch.pan" || name.ends_with("::sketch.pan"))?;
    let active = matches!(value.field("active"), Some(Value::Bool(true)));
    Some((
        active,
        value.field("dx").and_then(Value::as_f64)?,
        value.field("dy").and_then(Value::as_f64)?,
    ))
}

fn send(app: &mut TestApp, event: InputEvent) {
    app.ui.dispatch_with_modifiers(event, Modifiers::default());
    app.settle();
}

fn send_move(app: &mut TestApp, x: f32, y: f32) {
    send(app, InputEvent::PointerMove { x, y });
}

fn board_center(app: &mut TestApp) -> (f32, f32) {
    let b = app.bounds("#composer-sketch-board");
    assert!(
        b.width > 0. && b.height > 0.,
        "the board is laid out: {b:?}"
    );
    (b.x + b.width / 2., b.y + b.height / 2.)
}

fn attach_line(app: &mut TestApp) -> String {
    app.tree()
        .lines()
        .find(|line| line.contains("#composer-sketch-attach"))
        .unwrap_or_default()
        .to_string()
}

fn assert_pan(app: &TestApp, active: bool, dx: f64, dy: f64) {
    let got = pan_state(app).unwrap_or_else(|| panic!("no sketch.pan state published"));
    assert_eq!(got.0, active, "pan active: {got:?}");
    assert!((got.1 - dx).abs() <= 0.01, "pan dx: {got:?}");
    assert!((got.2 - dy).abs() <= 0.01, "pan dy: {got:?}");
}

#[test]
fn middle_drag_publishes_cumulative_pan_and_ends_on_release() {
    let (mut app, _binding) = mount_with_sketch();
    let (sx, sy) = board_center(&mut app);
    assert!(
        attach_line(&mut app).contains("disabled"),
        "the pad starts with no marks"
    );

    send_move(&mut app, sx, sy);
    send(
        &mut app,
        InputEvent::PointerDown {
            x: sx,
            y: sy,
            button: PointerButton::Middle,
        },
    );
    assert_pan(&app, true, 0., 0.);
    let captured = app.ui.input.captured();
    assert!(
        captured.is_some(),
        "a middle press captures the pointer for the drag"
    );

    send_move(&mut app, sx + 10., sy + 6.);
    assert_pan(&app, true, 10., 6.);
    // Leaving the board does not end the drag: the captured moves keep
    // coming, as they do when the pointer crosses the pad's toolbar.
    send(&mut app, InputEvent::PointerLeave);
    assert_pan(&app, true, 10., 6.);
    send_move(&mut app, sx + 25., sy - 4.);
    assert_pan(&app, true, 25., -4.);
    assert!(
        attach_line(&mut app).contains("disabled"),
        "a middle-button drag over the pen tool draws nothing"
    );

    // The middle release ends it at the last offset, letting the pointer go.
    send(
        &mut app,
        InputEvent::PointerUp {
            x: sx + 25.,
            y: sy - 4.,
            button: PointerButton::Middle,
        },
    );
    assert_pan(&app, false, 25., -4.);
    assert!(
        app.ui.input.captured().is_none(),
        "the pan releases the pointer"
    );
    assert!(
        attach_line(&mut app).contains("disabled"),
        "the middle release leaves the pad without marks"
    );
    let ended = pan_state(&app).unwrap();

    // Moves after the release are not pan moves.
    send_move(&mut app, sx + 80., sy + 40.);
    assert_pan(&app, ended.0, ended.1, ended.2);
}

#[test]
fn middle_pan_ends_on_cancel_and_blur() {
    for ending in [InputEvent::PointerCancel, InputEvent::Blur] {
        let (mut app, _binding) = mount_with_sketch();
        let (sx, sy) = board_center(&mut app);
        send_move(&mut app, sx, sy);
        send(
            &mut app,
            InputEvent::PointerDown {
                x: sx,
                y: sy,
                button: PointerButton::Middle,
            },
        );
        send_move(&mut app, sx + 8., sy - 3.);
        assert_pan(&app, true, 8., -3.);
        send(&mut app, ending);
        assert_pan(&app, false, 8., -3.);
        assert!(
            app.ui.input.captured().is_none(),
            "the pan lets the pointer go"
        );
        send_move(&mut app, sx + 40., sy + 20.);
        assert_pan(&app, false, 8., -3.);
    }
}

#[test]
fn middle_pan_does_not_start_during_a_primary_button_drag() {
    let (mut app, _binding) = mount_with_sketch();
    let (sx, sy) = board_center(&mut app);
    send_move(&mut app, sx, sy);
    send(
        &mut app,
        InputEvent::PointerDown {
            x: sx,
            y: sy,
            button: PointerButton::Primary,
        },
    );
    // The primary button is down on the board: a middle press there is not
    // a pan of its own.
    send(
        &mut app,
        InputEvent::PointerDown {
            x: sx,
            y: sy,
            button: PointerButton::Middle,
        },
    );
    send_move(&mut app, sx + 20., sy + 10.);
    assert!(
        pan_state(&app).is_none_or(|(active, _, _)| !active),
        "no pan while the primary button is held"
    );
    send(
        &mut app,
        InputEvent::PointerUp {
            x: sx + 20.,
            y: sy + 10.,
            button: PointerButton::Middle,
        },
    );
    send(
        &mut app,
        InputEvent::PointerUp {
            x: sx + 20.,
            y: sy + 10.,
            button: PointerButton::Primary,
        },
    );
    assert!(
        app.error().is_none(),
        "the primary drag errored: {:?}",
        app.error()
    );
    assert!(
        !attach_line(&mut app).contains("disabled"),
        "the primary drag itself still draws"
    );

    // Once the primary button is up, a middle drag pans.
    send_move(&mut app, sx, sy);
    send(
        &mut app,
        InputEvent::PointerDown {
            x: sx,
            y: sy,
            button: PointerButton::Middle,
        },
    );
    send_move(&mut app, sx - 6., sy + 9.);
    assert_pan(&app, true, -6., 9.);
    send(
        &mut app,
        InputEvent::PointerUp {
            x: sx - 6.,
            y: sy + 9.,
            button: PointerButton::Middle,
        },
    );
    assert_pan(&app, false, -6., 9.);
}

#[test]
fn middle_press_outside_the_board_does_not_pan() {
    let (mut app, _binding) = mount_with_sketch();
    let field = app.bounds("role:textbox \"Message\"");
    let (x, y) = (field.x + field.width / 2., field.y + field.height / 2.);
    send_move(&mut app, x, y);
    send(
        &mut app,
        InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Middle,
        },
    );
    send_move(&mut app, x + 15., y + 5.);
    assert!(
        pan_state(&app).is_none_or(|(active, _, _)| !active),
        "a middle press outside the board does not pan"
    );
    send(
        &mut app,
        InputEvent::PointerUp {
            x: x + 15.,
            y: y + 5.,
            button: PointerButton::Middle,
        },
    );
}

#[test]
fn middle_pan_ends_when_the_board_disappears() {
    let (mut app, _binding) = mount_with_sketch();
    let (sx, sy) = board_center(&mut app);
    send_move(&mut app, sx, sy);
    send(
        &mut app,
        InputEvent::PointerDown {
            x: sx,
            y: sy,
            button: PointerButton::Middle,
        },
    );
    send_move(&mut app, sx + 12., sy + 7.);
    assert_pan(&app, true, 12., 7.);

    // Reloading the interface replaces the board mid-drag; the next move
    // ends the pan with the last offset.
    let old_board = app.find("#composer-sketch-board").unwrap();
    app.host.reload().expect("the fixture reloads");
    app.frames(20);
    assert_ne!(
        app.find("#composer-sketch-board"),
        Some(old_board),
        "the board was rebuilt"
    );
    send_move(&mut app, sx + 30., sy + 20.);
    assert_pan(&app, false, 12., 7.);
    assert!(
        app.ui.input.captured().is_none(),
        "the vanished board ends the capture"
    );
}
