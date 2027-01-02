# Chained and 3rd+ fork lane layout (issue #1171)

Offscreen `audit_shots` captures of `forks_lanes_nested_fixture.luau`, dark
scheme, 1x, for the multi-fork layout fixes in
`apps/zgx/ui/screens/chat/forks.luau`.

- `before-chain-root-wide.png` / `after-chain-root-wide.png`: `root -> right
  fork -> fork of the right fork` at 3800×1000 with the root active. Before,
  the nested fork lane sits at the far left of the root instead of after its
  source fork. After, lanes run root → right → fork of right with an 8 px gap,
  and the nested connector starts at the right fork's reply card center and
  lands on the nested lane's top center.
- `before-chain-nested.png` / `after-chain-nested.png`: the same chain at
  1800×1000 with the nested fork active. Before, its connector is detached
  from the right fork's message and the source fork lane is misplaced. After,
  the right fork peeks to the left, its reply card is the connector source,
  and the nested lane starts at that card's vertical center.
- `before-many3-root-wide.png` / `after-many3-root-wide.png`: three forks of
  the same root message with both sides occupied, root active at 3800×1000.
  Before, the 3rd fork's connector did not route cleanly past the occupied
  lane. After, lanes alternate outward (`fb, a2, fa, fc`) at one lane pitch
  with staggered source rails so every connector is readable.
- `before-many3-third.png` / `after-many3-third.png`: the 3rd fork active at
  1800×1000. Its offscreen root source still draws a visible rail over the
  intervening lane into the active lane instead of dropping the connector.
- `before-many4-root-wide.png` / `after-many4-root-wide.png`: a 4th fork of
  the same source, root active at 3800×1000 (`fd, fb, a2, fa, fc`). Before,
  the outer forks' rails collide/overlap; after, each side extends outward
  with staggered top rails and no lane overlap.
- `before-many4-fourth.png` / `after-many4-fourth.png`: the 4th fork active at
  1800×1000, showing the source card peeking on the right and the connector
  routed back to the active lane.

Before captures used the baseline `apps/zgx/ui/screens/chat/forks.luau` from
`ae2d7753b` with the same test-only fixture; after captures use the fixed
file. Reproduce with:

```sh
SCCACHE_DISABLE=1 AUDIT_OUT=/tmp/issue-1171-after AUDIT_SCALE=1 AUDIT_DARK=1 \
AUDIT_SHOTS='forks_lanes_nested_fixture.luau@3800x1000|!forks_lanes_nested.setup_chain|+150|!forks_lanes_nested.open_root|+250|~chain-root-wide,forks_lanes_nested_fixture.luau@1800x1000|!forks_lanes_nested.setup_chain|+150|!forks_lanes_nested.open_nested|+250|~chain-nested,forks_lanes_nested_fixture.luau@3800x1000|!forks_lanes_nested.setup_many3|+150|!forks_lanes_nested.open_root|+250|~many3-root-wide,forks_lanes_nested_fixture.luau@1800x1000|!forks_lanes_nested.setup_many3|+150|!forks_lanes_nested.open_third|+250|~many3-third,forks_lanes_nested_fixture.luau@3800x1000|!forks_lanes_nested.setup_many4|+150|!forks_lanes_nested.open_root|+250|~many4-root-wide,forks_lanes_nested_fixture.luau@1800x1000|!forks_lanes_nested.setup_many4|+150|!forks_lanes_nested.open_fourth|+250|~many4-fourth' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

Regression checks: `apps/zgx/ui/tests/fork_lanes_nested.test.luau` and
`apps/zgx/tests/fork_lanes_real.rs`, plus the existing fork-lane UI tests.
