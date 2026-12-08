//! A screenshot, kept small enough to be worth sending (issue #412).
//!
//! A raw 1280×800 framebuffer is 4 MB of RGBA and becomes ~5 MB of base64 for
//! the same reason a `show_image` is capped: an image is orders of magnitude
//! heavier in a model's context than a line of the a11y tree. So the host crops
//! to the region a caller asked about (an element's screen bounds) and shrinks
//! the long edge, then encodes PNG once. Nothing here is stored on disk: the
//! bytes go straight into an MCP image content block.

use crate::rfb::Framebuffer;
use base64::Engine as _;

/// The most pixels on a side an image reply carries.
pub const HARD_MAX_SIDE: u32 = 1600;

/// Crop `frame` to `crop` (clamped) and shrink its long edge to `max_side`.
pub fn crop_and_shrink(
    frame: &Framebuffer,
    crop: Option<(u16, u16, u16, u16)>,
    max_side: u32,
) -> Framebuffer {
    let (x, y, w, h) = frame.content_box(crop);
    let mut image = if (w, h) == (frame.width, frame.height) {
        frame.clone()
    } else {
        let mut cut = Framebuffer {
            width: w,
            height: h,
            rgba: Vec::with_capacity(usize::from(w) * usize::from(h) * 4),
        };
        for row in 0..h {
            let from = (usize::from(y + row) * usize::from(frame.width) + usize::from(x)) * 4;
            let to = from + usize::from(w) * 4;
            cut.rgba.extend_from_slice(&frame.rgba[from..to]);
        }
        cut
    };
    let limit = max_side.clamp(64, HARD_MAX_SIDE);
    let long = u32::from(image.width.max(image.height));
    if long > limit {
        image = shrink(&image, limit);
    }
    image
}

/// Nearest-neighbour shrink by an integer-ish ratio: cheap, and its artifacts
/// do not matter for "does this look right".
fn shrink(frame: &Framebuffer, limit: u32) -> Framebuffer {
    let long = u32::from(frame.width.max(frame.height));
    let scale = f64::from(limit) / f64::from(long);
    let width = ((f64::from(frame.width) * scale).round() as u32).max(1) as u16;
    let height = ((f64::from(frame.height) * scale).round() as u32).max(1) as u16;
    let mut out = Framebuffer {
        width,
        height,
        rgba: vec![0u8; usize::from(width) * usize::from(height) * 4],
    };
    for row in 0..height {
        let sy = (u32::from(row) * u32::from(frame.height) / u32::from(height))
            .min(u32::from(frame.height) - 1);
        for col in 0..width {
            let sx = (u32::from(col) * u32::from(frame.width) / u32::from(width))
                .min(u32::from(frame.width) - 1);
            let from = ((sy * u32::from(frame.width) + sx) * 4) as usize;
            let to = ((u32::from(row) * u32::from(width) + u32::from(col)) * 4) as usize;
            out.rgba[to..to + 4].copy_from_slice(&frame.rgba[from..from + 4]);
        }
    }
    out
}

/// PNG bytes for a framebuffer.
pub fn to_png(frame: &Framebuffer) -> Result<Vec<u8>, String> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut encoder =
            png::Encoder::new(&mut cursor, u32::from(frame.width), u32::from(frame.height));
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| format!("can't encode the screenshot: {err}"))?;
        writer
            .write_image_data(&frame.rgba)
            .map_err(|err| format!("can't encode the screenshot: {err}"))?;
    }
    Ok(cursor.into_inner())
}

/// The MCP `content` block an image goes back as.
pub fn image_block(png: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "type": "image",
        "mimeType": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(png),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u16, height: u16) -> Framebuffer {
        let mut rgba = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 7, 255]);
            }
        }
        Framebuffer {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn a_crop_keeps_only_the_asked_box() {
        let big = frame(100, 60);
        let cut = crop_and_shrink(&big, Some((10, 20, 30, 15)), 1600);
        assert_eq!((cut.width, cut.height), (30, 15));
        // The first pixel is the original (10, 20).
        assert_eq!(cut.pixel(0, 0), big.pixel(10, 20));
    }

    #[test]
    fn a_large_image_shrinks_to_the_long_edge() {
        let big = frame(1280, 800);
        let small = crop_and_shrink(&big, None, 640);
        assert_eq!(small.width, 640);
        assert_eq!(small.height, 400);
    }

    #[test]
    fn a_small_image_is_left_alone() {
        let big = frame(320, 200);
        let same = crop_and_shrink(&big, None, 1280);
        assert_eq!((same.width, same.height), (320, 200));
    }

    #[test]
    fn a_screenshot_is_a_png_block() {
        let png = to_png(&frame(4, 3)).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let block = image_block(&png);
        assert_eq!(block["type"], "image");
        assert_eq!(block["mimeType"], "image/png");
        let data = base64::engine::general_purpose::STANDARD
            .decode(block["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(data, png);
    }
}
