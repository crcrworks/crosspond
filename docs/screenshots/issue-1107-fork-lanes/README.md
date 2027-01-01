# Fork-lane peek visibility and framing (issue #1107)

Offscreen `audit_shots` captures of the shell fixture with a real-engine-shaped
fork (`apps/zgx/ui/forks_lanes_capture_fixture.luau`: copied messages, then the
fork seam as the last entry, with no reply on the fork yet), dark scheme, 1x,
at a typical 1240×800 window and a wide 1800×1000 window.

- `before-root-1240.png` / `before-root-1800.png`: root active. The right fork
  lane is blank because `PeekLane` sliced the real fork from the seam onward
  (only the seam, no copied boundary message), and the seam label was centred
  in a full-lane-width transcript outside the 200px peek.
- `after-root-1240.png` / `after-root-1800.png`: root active. The fork lane
  shows the copied fork-point message and seam framed inside the peek.
- `before-fork-1240.png` / `before-fork-1800.png`: fork active. The left
  source lane's message cards were full lane width (728–1288px) and hard-clipped
  mid-word at the 200px peek boundary.
- `after-fork-1240.png` / `after-fork-1800.png`: fork active. The source
  lane's transcript is bounded to the peek width and framed cleanly beside the
  active fork, with the fork point still aligned.

Before and after were captured with (from `apps/zgx`):

```sh
AUDIT_OUT=/tmp/fork-after AUDIT_SCALE=1 \
AUDIT_SHOTS='forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup|!forks_lanes.open_root|+200|~root1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup|!forks_lanes.open_root|+200|~root1800,forks_lanes_capture_fixture.luau@1240x800|!forks_lanes.setup|!forks_lanes.open_root|+200|!forks_lanes.open_fork|+200|~fork1240,forks_lanes_capture_fixture.luau@1800x1000|!forks_lanes.setup|!forks_lanes.open_root|+200|!forks_lanes.open_fork|+200|~fork1800' \
  cargo test --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```

Regression checks: `apps/zgx/ui/tests/fork_lanes_peek.test.luau` (seam-only
seam-last fork at 1240 and 1800; source-peek card containment at 1240 and
1800), plus existing `fork_lanes.test.luau` and `forks.test.luau`.
