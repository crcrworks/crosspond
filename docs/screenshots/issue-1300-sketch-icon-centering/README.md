# Center Sketch toolbar glyphs in their circular buttons (issue #1300)

Offscreen `audit_shots` captures of the chat composer at a 1240×820 viewport,
2x pixels, with a pen dot on the paper so Undo/Redo/Clear are enabled, plus
1x toolbar captures at an odd 1239×820 viewport. The Rectangle tool is hovered
in the toolbar shots; Undo is hovered in the undo shots.

- `before-toolbar-dark.png`, `after-toolbar-dark.png`: the whole Sketch toolbar
  with Rectangle hovered, dark scheme, before and after the glyph bounds
  centering fix.
- `before-toolbar-light.png`, `after-toolbar-light.png`: the same in light.
- `before-zoom-tools-dark.png`, `after-zoom-tools-dark.png`: 4× nearest zoom
  of the tool buttons; every 16-point glyph is centered in its 24-point
  circular button, including the hovered Rectangle. The Rectangle glyph was
  already geometrically centered before the fix; the Hand/Pan glyph moves to
  the centre.
- `before-zoom-undo-dark.png`, `after-zoom-undo-dark.png`: 4× nearest zoom of
  the history buttons with Undo hovered. Before, the Undo arrow sat about 1
  point below the circle's centre (and its mirror, Redo, did too); after, both
  history arrows and the Clear bin are centered in their circles.
- `before-odd-width-toolbar-dark.png`, `after-odd-width-toolbar-dark.png`: a
  658 × 51 crop of the toolbar at 1x from a 1239-wide window with Rectangle
  hovered. At an odd width the centered row landed on a half-point, so the
  button circles and their rasterized glyphs snapped to different pixels and
  every glyph drifted 1 point right of its circle (visible even on Rectangle,
  which was already centered at the even 2x viewport). Snapping the toolbar
  row to whole points puts both on the same grid: before → after x offsets
  from each 24-point button's centre for all ten buttons are +1.0 px → 0.0 px,
  with the y offsets unchanged at 0.0 px.

The painted glyph bounds were measured relative to each 24-point button center
at 2x (2480×1640). Before → after offsets in pixels from the button center:

| button | before (x, y) | after (x, y) |
| --- | --- | --- |
| Select | (0.0, 0.0) | (0.0, 0.0) |
| Pen | (0.0, 0.0) | (0.0, 0.0) |
| Line | (0.0, 0.0) | (0.0, 0.0) |
| Rectangle | (0.0, 0.0) | (0.0, 0.0) |
| Ellipse | (0.0, 0.0) | (0.0, 0.0) |
| Pan | (-0.5, -0.5) | (0.0, 0.0) |
| Undo | (-0.5, +2.0) | (0.0, 0.0) |
| Redo | (+0.5, +2.0) | (0.0, 0.0) |
| Clear | (0.0, -0.5) | (0.0, 0.0) |
| Minimize | (0.0, 0.0) | (0.0, 0.0) |

The layout inset is unchanged: every button is 24×24 with its 16×16 glyph
inset 4 points on all four sides at odd and even widths alike, preserving the
24-point circle and the pill's concentric corner alignment. The two parts of
the fix are the four SVG glyph bounds above (ink centers) and `snap = true` on
`#composer-sketch-toolbar` (whole-point alignment of the centered row at odd
widths).

Captured from this branch (`after`) and with the four changed SVG assets
restored to `bda7849b8` (`before`) using the same fixture and steps:

```sh
AUDIT_SCALE=2 AUDIT_OUT=/tmp/sketch-1300-shots \
AUDIT_SHOTS='chat_fixture.luau@1240x820|!go_home|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|^#composer-sketch-board|+200|*#composer-sketch-tool-rect|+200|~dark-hover-rect,chat_fixture.luau@1240x820|!theme_light|!go_home|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|^#composer-sketch-board|+200|*#composer-sketch-tool-rect|+200|~light-hover-rect,chat_fixture.luau@1240x820|!go_home|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|^#composer-sketch-board|+200|*#composer-sketch-undo|+200|~dark-hover-undo' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
