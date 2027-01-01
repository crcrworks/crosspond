# Crosspond's full app icon in the update button and panel

Offscreen `audit_shots` captures of the update button and its panel with
Crosspond's own update row and an agent row, dark scheme, 900x700 at 2x,
cropped to the button and panel.

- `before.png`: Crosspond's row and the button's circle wear the old Zeron grid
  mark on the agents' white tile (`assets/icons/zeron-mark.svg`).
- `after.png`: Crosspond's row wears the full Crosspond app icon (violet tile
  with the gradient mark), and the button's circle holds the same 20px icon.

Captured from `apps/zgx/ui/updates_icon_capture_fixture.luau` (the same fixture
and steps for both; `before` with `updates.luau` and `zeron-mark.svg` from the
base commit):

```sh
AUDIT_OUT=/tmp/crosspond-icon-shots AUDIT_SCALE=2 \
AUDIT_SHOTS='updates_icon_capture_fixture.luau@900x700|^#updates-button|~panel' \
  cargo test --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```
