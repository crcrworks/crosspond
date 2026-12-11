//! A truncated paragraph of Japanese text is read for what it shows without
//! a panic: zgx shows a panic inside a frame to the person as the toast
//! "Something went wrong: …", and one read this: "end byte index 84 is not a
//! char boundary; it is inside '私' (bytes 82..85 of string)" (issue #272).
//!
//! The cut is zgx's own (`crates/zgx-text`'s `ShapedText::line_carets`, in the
//! pinned rev): a truncated layout's last glyph is the synthetic ellipsis,
//! whose byte range in the *cut* text is `cut..cut + '…'.len_utf8()`, and the
//! walk cuts the node's *whole* text with it. Where the cut leaves one byte of
//! an ASCII character before a Japanese one, `cut + 3` lands inside that
//! character, and the slice panics. `Scene::text_lines`, which the window's
//! accessibility tree walks every frame, is what calls it.
//!
//! This asks the scene for the lines the way that tree does, on the real text
//! shaper (`zgx-gpu`'s `ShapedText`); the scene's own fallback shaper has no
//! `line_carets` and cannot show this.

use zgx_script::{ScriptHost, testing::TestApp};

/// A paragraph of Japanese prose, cut narrow enough that the ellipsis lands
/// past a cut in the middle of a character.
const ROWS: &str = r#"
return ui.column {
    w = 400, h = 300,
    ui.rich { id = "plain", "私はその人を常に先生と呼んでいた。だからここでもただ先生と書くだけで本名は打ち明けない。", truncate = true, w = 40 },
    ui.rich { id = "after-a-space", "a 私はその人を常に先生と呼んでいた。", truncate = true, w = 40 },
    ui.rich { id = "mixed", "abc 私はその人を常に先生と呼んでいたので、ここでは実名を控える。", truncate = true, w = 40 },
}
"#;

#[test]
fn a_truncated_paragraph_of_japanese_text_reads_its_lines() {
    let mut app = TestApp::inline(ROWS);
    let gpu = zgx_gpu::GpuRenderer::new(800, 600).expect("a GPU");
    for font in crate::fonts() {
        font.expect("the app's fonts").install(&mut gpu.text_system().borrow_mut());
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    app.ui.scene.borrow_mut().resize(400., 300.);
    app.frames(10);
    assert_eq!(app.error(), None, "the window built");
    // The paragraphs themselves: what the accessibility tree reads.
    let rows: Vec<_> = {
        let scene = app.ui.scene.borrow();
        let mut found = Vec::new();
        let mut queue = vec![scene.root()];
        while let Some(id) = queue.pop() {
            if matches!(scene.kind(id), zgx::scene::NodeKind::RichText { .. }) {
                found.push(id);
            }
            queue.extend_from_slice(scene.children(id));
        }
        found
    };
    assert_eq!(rows.len(), 3, "the three paragraphs");
    for node in rows {
        let id = node.number();
        let lines = app
            .ui
            .scene
            .borrow()
            .text_lines(node)
            .unwrap_or_else(|| panic!("paragraph {id} has lines to read"));
        assert!(!lines.is_empty(), "paragraph {id} laid out a line");
        for line in &lines {
            assert!(line.range.start <= line.range.end, "paragraph {id}: {:?}", line.range);
            assert!(line.carets.len() >= 2, "paragraph {id} has a caret at each end of its line");
        }
    }
}
