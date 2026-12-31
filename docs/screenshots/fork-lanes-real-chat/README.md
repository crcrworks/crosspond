# Fork-lane connector geometry on the real 06abc626 chat shape

Offscreen `audit_shots` captures of the shell fixture
`apps/zgx/ui/forks_real_chat_fixture.luau`, dark scheme, 1x. The fixture mirrors
the data shape of chat `06abc626-3e9f-4796-9120-fbd1db47c2bc`: root with four
messages (the second carrying a reasoning/thought group), a populated left fork
`f16aa69e-22d3-44ec-9bec-61f223e2cffa` forked at the fourth root message, and
an empty right fork `e6caf5a9-a33a-49d5-968d-253adc307c7c` forked at the second.

- `before-root-{1240,1800}.png` / `after-root-{1240,1800}.png`: root active.
  Before, the populated left connector's drop collapses onto the first new
  message and overlaps it, while the empty right connector runs to the foot of
  the screen. After, the left connector starts beside the source fork-point
  card, travels horizontally then down to the first new message's top, and the
  right connector lands at the composer top over its input.
- `before-left-{1240,1800}.png` / `after-left-{1240,1800}.png`: populated left
  fork active. Before, the active populated lane's first row is misplaced and
  the connector is flattened against the source row; at 1800 the empty right
  peek also gets a dangling connector at the viewport edge. After, the first
  new row sits below the source fork-point row with a clean downward arrow, and
  the empty peek is only connected when its visible slice overlaps the
  composer (so the 1240/1800 dangling edge arrow is gone).
- `before-right-{1240,1800}.png` / `after-right-{1240,1800}.png`: empty right
  fork active. The populated left connector (where visible) anchors at the
  source fork point and terminates at the first new row top; the empty fork's
  connector ends at the composer top.

Captured from this worktree with (before captures used the pre-fix
`apps/zgx/ui/screens/chat/forks.luau` from a detached worktree at
`cef876bce`, with `forks_real_chat_fixture.luau` copied into it):

```sh
AUDIT_OUT=/tmp/fork-lanes-after AUDIT_SCALE=1 AUDIT_DARK=1 \
AUDIT_SHOTS='forks_real_chat_fixture.luau@1240x800|!forks_real.setup|+100|!forks_real.open_root|+400|~root-1240,forks_real_chat_fixture.luau@1800x1000|!forks_real.setup|+100|!forks_real.open_root|+400|~root-1800,forks_real_chat_fixture.luau@1240x800|!forks_real.setup|+100|!forks_real.open_left|+400|~left-1240,forks_real_chat_fixture.luau@1800x1000|!forks_real.setup|+100|!forks_real.open_left|+400|~left-1800,forks_real_chat_fixture.luau@1240x800|!forks_real.setup|+100|!forks_real.open_right|+400|~right-1240,forks_real_chat_fixture.luau@1800x1000|!forks_real.setup|+100|!forks_real.open_right|+400|~right-1800' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
