//! A sketch pad's picture as a file to attach: the composer draws on a
//! `ui.canvas` and `ui.render_canvas` hands back a PNG in base64, while a
//! message's attachments are files, so the host writes it out as a PNG and
//! the composer carries that.
//!
//!   chat.sketch_save   {base64 PNG} -> its path in this app's own
//!                      temporary folder

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use zgx_script::{ScriptHost, Value};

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
        let name = if n == 0 { format!("Sketch {stamp}.png") } else { format!("Sketch {stamp}-{n}.png") };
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
        let dir = std::env::temp_dir().join(format!("zeron-zgx-sketch-test-{}", std::process::id()));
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
