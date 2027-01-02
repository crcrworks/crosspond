# Minimize Sketch to a `Sketch` chip (issue #1295)

Offscreen `audit_shots` captures of the chat composer at a 1240×820 viewport
(dark scheme, 1x), with s2's Tasks and Subagents chips present so the minimized
Sketch chip sits in the same chip row. A pen dot is drawn on the pad before
the toolbar's top-right button is pressed, so the preserved state is visible.

- `before-pad.png`: the Sketch pad open on base `01dd9ae05`; the toolbar's
  top-right button is `×` (Close).
- `after-pad.png`: the same pad on this branch; the top-right button is a
  down-chevron (Minimize), and the pen dot is on the paper.
- `before-closed.png`: after pressing `×` on base; the pad is gone and no
  sketch chip remains (the drawing is discarded).
- `after-minimized.png`: after pressing the minimize chevron on this branch;
  the pad is hidden and a `Sketch` chip appears beside `Tasks 3` and
  `Subagents 1`, keeping the drawing in memory for restore.

Captured from this branch (`after`) and a detached `01dd9ae05` worktree
(`before`) with the same fixture and steps (the before run uses the then-present
`Close` button for the last click):

```sh
AUDIT_SCALE=1 AUDIT_OUT=/tmp/sketch-minimize-after \
AUDIT_SHOTS='chat_fixture.luau@1240x820|!go_s2|!tasks|!child_chats|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|^#composer-sketch-board|+200|~pad,chat_fixture.luau@1240x820|!go_s2|!tasks|!child_chats|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|^#composer-sketch-board|+200|^role:button "Minimize"|+500|~minimized' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The `before` run is identical except the last click is `^role:button "Close"`
and the output labels are `~pad` and `~closed`.
