//! Pure geometry rules run in Luau, where the production calculation lives.
use zgx_script::{ScriptHost, Value, testing::TestApp};

#[test]
fn composer_geometry_rules_have_boundary_header_and_purity_coverage() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("composer geometry:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("geometry tests load");
    assert_eq!(report.outcomes.len(), 11, "all geometry cases must run");
    assert_eq!(report.failed(), 0, "{report:?}");
}

#[test]
fn composer_headers_grow_and_shrink_without_replacing_or_covering_the_editor() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/composer_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(700., 600.);
    app.frames(30);
    app.fill("role:textbox", "keep this draft");
    app.frames(30);
    let field = app.find("role:textbox").unwrap();
    let editor = app.ui.editor_within(field).unwrap();
    editor.set_selection(1, 8);
    let short = app.bounds("role:textbox");
    for (state, value, header) in [
        (
            "test_composer_cargo",
            r#"[{"id":"f1","kind":"file","name":"notes.md"}]"#,
            "notes.md",
        ),
        (
            "test_composer_question",
            r#"{"text":"Choose a branch","options":[{"value":"main","label":"Main"}]}"#,
            "Choose a branch",
        ),
    ] {
        app.host
            .set_state(state, Value::from_json(value).unwrap())
            .unwrap();
        for _ in 0..30 {
            app.frames(1);
            let current = app.find("role:textbox").unwrap();
            let handle = app.ui.editor_within(current).unwrap();
            assert_eq!(handle.node, editor.node);
            assert_eq!(handle.selection(), (1, 8));
            assert_eq!(app.ui.input.focused(), Some(editor.node));
            assert_eq!(handle.editor.borrow().text().as_ref(), "keep this draft");
            assert_eq!(app.error(), None);
        }
        let field_box = app.bounds("role:textbox");
        let role = if state.ends_with("cargo") {
            "button"
        } else {
            "radiogroup"
        };
        let head = app
            .find(&format!("role:{role} \"{header}\""))
            .unwrap_or_else(|| panic!("{state}: missing {header}\n{}", app.tree()));
        let head_box = app.ui.scene.borrow().transformed_bounds(head);
        assert!(
            field_box.height > short.height,
            "header opens the expanded editor"
        );
        assert!(
            head_box.y + head_box.height <= field_box.y,
            "header overlaps the text: {head_box:?}, {field_box:?}"
        );
        app.host
            .set_state(
                state,
                if state.ends_with("cargo") {
                    Value::List(Vec::new().into())
                } else {
                    Value::Nil
                },
            )
            .unwrap();
        app.frames(40);
        let back = app.bounds("role:textbox");
        assert!(
            (back.y - short.y).abs() < 1. && (back.height - short.height).abs() < 1.,
            "removing header restores the compact draft"
        );
    }
}

#[test]
fn composer_shift_enter_breaks_one_line_at_line_height() {
    // Issue #620: a break in the composer opened a gap wider than the line
    // height. The layout itself is one line height per hard line, and one
    // Shift+Enter inserts one break (a list item continues its marker), on
    // the real font stack the desktop app ships (Geist + system CJK), not
    // only on the test scene's fallback shaper.
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/composer_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    let gpu = zgx_gpu::GpuRenderer::new(800, 600).expect("a GPU");
    for font in crate::fonts() {
        font.expect("the app's fonts").install(&mut gpu.text_system().borrow_mut());
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    app.ui.scene.borrow_mut().resize(700., 600.);
    app.frames(30);
    for (text, after) in [
        ("abc", "abc\n"),
        ("- abc", "- abc\n- "),
        ("\u{30c6}\u{30b9}\u{30c8}\u{3067}\u{3059}\u{3002}", "\u{30c6}\u{30b9}\u{30c8}\u{3067}\u{3059}\u{3002}\n"),
    ] {
        app.fill("role:textbox", text);
        let field = app.find("role:textbox").unwrap();
        let editor = app.ui.editor_within(field).unwrap();
        editor.set_selection(text.len(), text.len());
        app.keys("shift+Enter");
        app.frames(40);
        assert_eq!(editor.editor.borrow().text().as_ref(), after, "one break for {text:?}");
        assert_eq!(app.error(), None);
        let m = editor.text_metrics(600.).unwrap();
        assert_eq!(m.wrapped_height, 2. * m.line_height, "two lines for {after:?}");
        let first = editor.text_area(0..0).expect("caret on line 1");
        let second = editor.text_area(after.len()..after.len()).expect("caret on line 2");
        assert_eq!(second.y - first.y, m.line_height, "line pitch for {after:?}");
        assert_eq!(second.height, m.line_height, "caret height for {after:?}");
    }
}

#[test]
fn composer_dictation_transitions_keep_the_editors_draft_and_selection() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/composer_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(700., 600.);
    app.frames(30);
    app.fill("role:textbox", "retained draft");
    app.frames(30);
    let field = app.find("role:textbox").unwrap();
    let editor = app.ui.editor_within(field).unwrap();
    editor.set_selection(1, 8);
    for dictating in [true, false, true, false] {
        app.host
            .set_state("test_composer_dictating", Value::Bool(dictating))
            .unwrap();
        for _ in 0..30 {
            app.frame();
            assert_eq!(app.error(), None);
            let current = app.find("role:textbox").unwrap();
            assert_eq!(app.ui.editor_within(current).unwrap().node, editor.node);
            assert_eq!(editor.selection(), (1, 8));
            assert_eq!(editor.value().get(), "retained draft");
            assert_eq!(app.ui.input.focused(), Some(editor.node));
            let bounds = app.bounds("role:textbox");
            assert!(bounds.width > 0. && bounds.height > 0.);
        }
    }
}

#[test]
fn composer_newline_from_compact_keeps_the_first_line_in_view() {
    // Issue #946: adding a newline to the compact composer grows it to
    // expanded; the editor must not end up scrolled with the first line
    // clipped at the top (which reads as upside-down/garbled glyphs).
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/composer_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    let gpu = zgx_gpu::GpuRenderer::new(800, 600).expect("a GPU");
    for font in crate::fonts() {
        font.expect("the app's fonts")
            .install(&mut gpu.text_system().borrow_mut());
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    app.ui.scene.borrow_mut().resize(700., 600.);
    app.frames(30);
    app.fill(
        "role:textbox",
        "じゃあ、10時にロビーでちゃんと進めていいんだよ。",
    );
    app.frames(30);
    let field = app.find("role:textbox").unwrap();
    let editor = app.ui.editor_within(field).unwrap();
    let text = editor.editor.borrow().text().to_string();
    editor.set_selection(text.len(), text.len());
    app.keys("shift+Enter");
    app.frames(40);
    assert_eq!(app.error(), None);
    let field_box = app.bounds("role:textbox");
    let first_line = editor.text_area(0..0).expect("the first line's area");
    assert!(
        first_line.y >= field_box.y - 0.5,
        "the first line is scrolled above the field and clipped: line top {:.1}, field top {:.1}",
        first_line.y,
        field_box.y
    );
}
