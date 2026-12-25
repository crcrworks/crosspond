# Fork-lane gap, hidden copied prefix and branch connectors (issue #1143)

Offscreen `audit_shots` captures of the shell fixture with a real-engine-shaped
fork (`apps/zgx/ui/forks_lanes_capture_fixture.luau`), dark scheme, 1x, at a
typical 1240×800 window and a wide 1800×1000 window, for both fork states:

- `before-empty-*.png`: base `b82b79a25` (after PR #1129). The source chat is
  active, the empty fork peeks at the right edge with the copied source message
  duplicated; the lane column stretches with the window, leaving a huge gap on
  the wide window and no connector arrow to the input.
- `after-empty-*.png`: the lane column is fixed at the conversation's prose
  width (724pt), so the two columns sit a constant compact gap apart at both
  widths; the copied prefix is gone from the fork lane, and the curved/elbow
  connector arrow runs from the fork-point message on the source lane right
  then down to the composer/input area.
- `before-populated-*.png`: base `b82b79a25` with new fork messages after the
  seam. The fork lane still duplicates the copied assistant message and its
  new messages are pushed offscreen; there is no connector arrow.
- `after-populated-*.png`: only the new fork messages render in the fork lane,
  the columns stay a constant compact gap apart at both widths, and the
  connector arrow runs from the source fork-point message right then down to
  the first new message (clamped to the visible peek edge at 1240, aimed at the
  new user bubble at 1800).

Captured with (from the worktree root):

```sh
# empty fork (seam-only, long source reply)
AUDIT_OUT=/tmp/issue-1143-after AUDIT_SCALE=1 \
AUDIT_SHOTS='forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup_long|!forks_lanes.open_root|+200|~empty-1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup_long|!forks_lanes.open_root|+200|~empty-1800,forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup_populated|!forks_lanes.open_root|+200|~populated-1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup_populated|!forks_lanes.open_root|+200|~populated-1800' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The before captures use the same fixture commands with the pre-change
`forks.luau`/`session.luau` at base `b82b79a25`.

Regression checks: `apps/zgx/ui/tests/fork_lanes_peek.test.luau` (fixed lane
width and compact gap at 1240/1800, copied prefix absent from both peeking and
active fork lanes, connector arrow to input for an empty fork and to the first
new message for a populated fork), plus existing `fork_lanes.test.luau`,
`forks.test.luau` and `lanes_in_place.test.luau`.
