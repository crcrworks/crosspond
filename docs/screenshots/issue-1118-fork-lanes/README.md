# Fork-lane peeks at full chat width (issue #1118)

Offscreen `audit_shots` captures of the shell fixture with a real-engine-shaped
fork (`apps/zgx/ui/forks_lanes_capture_fixture.luau`, `forks_lanes.setup_long`:
a seam-last fork with the long Japanese reply from the screenshot feedback),
dark scheme, 1x, at a typical 1240×800 window and a wide 1800×1000 window.

- `before-root-1240.png` / `before-root-1800.png`: root active (base
  `05ec78e4f`, PR #1115). The right fork lane is constrained to a 200px box, so
  its reply wraps into a narrow tall column.
- `after-root-1240.png` / `after-root-1800.png`: root active. The right fork
  lane renders at the full chat lane width / prose measure (same 603px message
  width as the active chat), sits tight beside the active lane, and is cropped
  by the viewport's right edge with its fade.
- `before-fork-1240.png` / `before-fork-1800.png`: fork active (base
  `05ec78e4f`). The left source lane is likewise squeezed into the 200px peek
  column.
- `after-fork-1240.png` / `after-fork-1800.png`: fork active. The left source
  lane keeps the active fork's lane width and prose measure, is anchored toward
  the visible edge, and continues offscreen past the viewport's left edge.

Captured with (from the worktree root; the base captures use the same fixture
command with the pre-fix `forks.luau`):

```sh
AUDIT_OUT=/tmp/issue-1118-after AUDIT_SCALE=1 \
AUDIT_SHOTS='forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup_long|!forks_lanes.open_root|+200|~root-1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup_long|!forks_lanes.open_root|+200|~root-1800,forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup_long|!forks_lanes.open_root|+200|!forks_lanes.open_fork|+200|~fork-1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup_long|!forks_lanes.open_root|+200|!forks_lanes.open_fork|+200|~fork-1800' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

Regression checks: `apps/zgx/ui/tests/fork_lanes_peek.test.luau` (full lane and
message width parity with the active lane, viewport overflow on both sides and
both widths), plus existing `fork_lanes.test.luau`, `forks.test.luau` and
`lanes_in_place.test.luau`.
