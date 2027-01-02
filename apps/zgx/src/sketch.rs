//! A sketch pad's picture as a file to attach: the composer draws on a
//! `ui.canvas` and `ui.render_canvas` hands back a PNG in base64, while a
//! message's attachments are files, so the host writes it out as a PNG and
//! the composer carries that.
//!
//!   chat.sketch_save   {base64 PNG} -> its path in this app's own
//!                      temporary folder

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use zgx::{
    compose::ViewHandle,
    input::{EventPhase, InputBinding, InputEvent, PointerButton},
    scene::NodeId,
    widgets::Ui,
};
use zgx_script::{ScriptHost, Shared, Value};

pub fn install(host: &ScriptHost) {
    host.async_action("chat.sketch_save", move |value| async move {
        let encoded = match &value {
            Value::Str(s) => s.to_string(),
            Value::Text(t) => t.to_string(),
            _ => return Err("No sketch picture was given".into()),
        };
        let bytes = STANDARD
            .decode(encoded.trim().as_bytes())
            .map_err(|e| format!("The sketch picture is not base64: {e}"))?;
        let path = off_thread(move || write_png(&folder(), &bytes))
            .await
            .ok_or("The sketch couldn't be saved")??;
        Ok(Value::from(path.to_string_lossy().as_ref()))
    });
}

/// Middle-button drag panning over the sketch board. The host listens before
/// the script because zgx's pointer events carry no button for moves, and
/// publishes the cumulative drag in the shared `sketch.pan` state:
/// `{ active = true, dx, dy }` while dragging, then `{ active = false, dx, dy }`
/// with the last delta when it ends. The Luau pad applies the deltas to its
/// view (ds/sketch.luau), so the widget needs no zgx changes.
pub fn pan(host: &ScriptHost, view: &ViewHandle, ui: &Ui) -> InputBinding {
    let signal = host.shared("sketch.pan", Value::Nil);
    let view = view.clone();
    let scene = ui.scene.clone();
    let mut primary_down = false;
    let mut active: Option<(PointerButton, f32, f32, NodeId)> = None;
    let mut last = (0.0_f32, 0.0_f32);
    ui.input.listen_first(view.node(), move |cx| {
        // A board replaced or removed mid-drag ends the pan with its last
        // delta (a reload remounts the board under a new node).
        if let Some((_, _, _, board)) = active
            && matches!(
                cx.event,
                InputEvent::PointerDown { .. }
                    | InputEvent::PointerUp { .. }
                    | InputEvent::PointerMove { .. }
                    | InputEvent::PointerCancel
                    | InputEvent::PointerLeave
                    | InputEvent::PointerEnter
                    | InputEvent::Scroll { .. }
                    | InputEvent::Pinch { .. }
            )
            && view.find("composer-sketch-board") != Some(board)
        {
            active = None;
            publish_pan(&signal, false, last.0, last.1);
            cx.release_pointer();
        }
        match &cx.event {
            InputEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            } => primary_down = true,
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | InputEvent::PointerCancel
            | InputEvent::Blur => primary_down = false,
            _ => {}
        }
        if active.is_some() {
            match &cx.event {
                InputEvent::PointerMove { x, y } => {
                    if let Some((_, sx, sy, _)) = active {
                        last = (x - sx, y - sy);
                        publish_pan(&signal, true, last.0, last.1);
                    }
                }
                InputEvent::PointerUp { button, .. } => {
                    if active.is_some_and(|(held, _, _, _)| held == *button) {
                        active = None;
                        publish_pan(&signal, false, last.0, last.1);
                        cx.release_pointer();
                    }
                }
                InputEvent::PointerCancel | InputEvent::Blur => {
                    active = None;
                    publish_pan(&signal, false, last.0, last.1);
                    cx.release_pointer();
                }
                _ => {}
            }
            return;
        }
        if let InputEvent::PointerDown {
            x,
            y,
            button: PointerButton::Middle,
        } = &cx.event
            && cx.phase == EventPhase::Capture
            && !primary_down
            && let Some(board) = view.find("composer-sketch-board").filter(|board| {
                *board == cx.target || scene.borrow().ancestors(cx.target).any(|id| id == *board)
            })
        {
            active = Some((PointerButton::Middle, *x, *y, board));
            last = (0.0, 0.0);
            publish_pan(&signal, true, 0.0, 0.0);
            cx.capture_pointer();
        }
    })
}

fn publish_pan(signal: &Shared, active: bool, dx: f32, dy: f32) {
    signal.set(Value::record([
        ("active", Value::Bool(active)),
        ("dx", Value::Num(f64::from(dx))),
        ("dy", Value::Num(f64::from(dy))),
    ]));
}

/// Where sketches are kept until they're sent: this app's own folder in the
/// system's temporary one.
fn folder() -> PathBuf {
    std::env::temp_dir().join("zeron-zgx-sketch")
}

/// `bytes` (a PNG) as a file of its own in `dir`, named for when it was
/// drawn: its path.
fn write_png(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("The sketch picture is not a PNG".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let mut n = 0;
    let path = loop {
        let name = if n == 0 {
            format!("Sketch {stamp}.png")
        } else {
            format!("Sketch {stamp}-{n}.png")
        };
        let path = dir.join(name);
        if !path.exists() {
            break path;
        }
        n += 1;
    };
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// `work` on a thread of its own, its answer awaited here (None only if it
/// panicked), as pasted.rs's.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, mut rx) = zgx::task::latest();
    std::thread::spawn(move || {
        tx.send(work());
    });
    rx.recv().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_glyphs_are_centered_in_their_circles() {
        // Every Sketch toolbar IconButton is a 24-point circle with a 16-point
        // glyph; the toolbar draws these ten icons. Rasterize each at 8 px per
        // viewBox unit and measure its visible ink bounds: the glyph's centre
        // must sit on the viewBox centre (12, 12), or the icon looks off-centre
        // in its circle even though its layout box is centered.
        let icons = [
            "cursor",
            "pen",
            "sketch-line",
            "sketch-rect",
            "sketch-ellipse",
            "sketch-hand",
            "sketch-undo",
            "sketch-redo",
            "trash-bin-minimalistic",
            "alt-arrow-down",
        ];
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/assets/icons/ui");
        let side = 192u32;
        for icon in icons {
            let svg = std::fs::read(dir.join(format!("{icon}.svg"))).expect("icon asset");
            let image = zgx_gpu::assets::decode_svg(&svg, side, side).expect("rasterized icon");
            let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
            for y in 0..side {
                for x in 0..side {
                    let alpha = image.pixels()[((y * side + x) * 4 + 3) as usize];
                    if alpha > 16 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x + 1);
                        y1 = y1.max(y + 1);
                    }
                }
            }
            let cx = (x0 + x1) as f32 / 2.0;
            let cy = (y0 + y1) as f32 / 2.0;
            let centre = side as f32 / 2.0;
            assert!(
                (cx - centre).abs() <= 1.0 && (cy - centre).abs() <= 1.0,
                "{icon}: ink centre ({cx}, {cy}) is off the {side}px centre ({centre}, {centre})"
            );
        }
    }

    #[test]
    fn a_sketch_is_written_as_a_png_of_its_own() {
        let dir =
            std::env::temp_dir().join(format!("zeron-zgx-sketch-test-{}", std::process::id()));
        let bytes = b"\x89PNG\r\n\x1a\nnot-really-a-picture";
        let a = write_png(&dir, bytes).expect("written");
        let b = write_png(&dir, bytes).expect("written again");
        assert_ne!(a, b, "a second sketch doesn't overwrite the first");
        assert!(a.extension().is_some_and(|e| e == "png"));
        assert_eq!(std::fs::read(&a).unwrap(), bytes);
        assert!(write_png(&dir, b"nope").is_err(), "not a PNG");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
