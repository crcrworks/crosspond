# Fork-lane navigation snap-back and populated-fork alignment (issue #1155)

Offscreen `audit_shots` captures of the shell fixtures, dark scheme, 1x, for
the fork-lane fixes in `apps/zgx/ui/screens/chat/forks.luau`.

- `before-wide-root.png` / `after-wide-root.png`: two freshly empty forks, one
  left and one right, with the source chat active at 1800×1000.
- `before-wide-right-click.png` / `after-wide-right-click.png`: same state
  after clicking the right fork chip. Before, the lane-scroll centring clamps
  to the scroll maximum and the settle timer picks the source root as nearest
  lane, snapping the route back to Write the docs. After, the click stays on
  Fork right (the fork chip is active and the empty right fork lane opens).
- `before-populated-left-1240.png` / `after-populated-left-1240.png` and
  `before-populated-left-1800.png` / `after-populated-left-1800.png`: the left
  fork holds `hi` and its reply, with the source chat peeking on the right.
  Before, the active fork's first new row floated at the lane top and the
  connector's source anchor was clamped near the top edge, detached from the
  source fork-point row. After, the active fork lane starts at the fork point's
  height and the connector anchors at the source fork-point row and points at
  the fork's first new row.
- `before-populated-right-1240.png` / `after-populated-right-1240.png`: the
  existing real-engine-shaped `forks_lanes_capture_fixture.luau` populated fork
  opened as the active right lane.

Captured with (from the worktree root; before captures used base
`bf56872fc`, with the test-only `forks_lanes_nav_fixture.luau` copied into
that baseline worktree so the same fixture commands could seed the two forks):

```sh
SCCACHE_DISABLE=1 TRANSCRIBE_CMAKE_ARGS='-DGGML_NATIVE=OFF -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON -DGGML_BMI2=ON -DGGML_CCACHE=OFF' \
AUDIT_OUT=/tmp/issue-1155-after AUDIT_SCALE=1 AUDIT_DARK=1 \
AUDIT_SHOTS='forks_lanes_nav_fixture.luau@1800x1000|!forks_lanes_nav.setup|+100|!forks_lanes_nav.open_root|+200|~wide-root,forks_lanes_nav_fixture.luau@1800x1000|!forks_lanes_nav.setup|+100|!forks_lanes_nav.open_root|+200|^#fork-chip-fa|+350|~wide-right-click,forks_lanes_nav_fixture.luau@1240x800|!forks_lanes_nav.setup_populated_left|+100|!forks_lanes_nav.open_root|+200|!forks_lanes_nav.open_left|+300|~populated-left-1240,forks_lanes_nav_fixture.luau@1800x1000|!forks_lanes_nav.setup_populated_left|+100|!forks_lanes_nav.open_root|+200|!forks_lanes_nav.open_left|+300|~populated-left-1800,forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup_populated|!forks_lanes.open_root|+200|!forks_lanes.open_fork|+300|~populated-right-1240' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

Regression checks: `apps/zgx/ui/tests/fork_lanes_nav.test.luau` (empty forks
in wide/narrow windows stay on chip/click/scroll targets; full flow root ->
right fork -> send -> reply -> root -> left fork -> send -> reply; populated
fork first row aligns with source fork-point row), plus `fork_lanes.test.luau`,
`fork_lanes_peek.test.luau`, `forks.test.luau` and the existing lane tests.
