# Fork lanes beside the active chat (issue #1083)

Offscreen `audit_shots` captures of the chat page with two forked lanes
around the root conversation (`chat_fixture.luau`, `!go_s2` then
`!forks_setup`), dark scheme, 2x, cropped to `#fork-lanes` at 1240×820
(the chat page alone; the shell's 1240 window with its 282-pt sidebar gives
a 952-pt page).

- `before.png`: PR #1074's lane layout: `PEEK = 120`, `GAP = 16` with 120 pt
  of padding kept on both sides even when a side has no lane. Each fork lane
  peeks only ~104 pt, so the words run off the window edge ("ork two says
  hé", "Fork one say" clipped).
- `after.png`: this fix: `PEEK = 200`, `GAP = 8`, padding only where a lane
  peeks. Both fork messages are fully visible right beside the active
  conversation, the gap between lanes is half as wide, and the active chat
  keeps the room the empty side no longer wastes.

Captured with (from `apps/zgx`):

```sh
AUDIT_OUT=/tmp/fork-shots/after \
AUDIT_SHOTS='chat_fixture.luau|!go_s2|!forks_setup|+200|#fork-lanes|~lanes' \
  cargo test --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```
