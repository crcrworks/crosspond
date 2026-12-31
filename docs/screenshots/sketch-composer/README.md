# Sketch composer screenshots

Offscreen captures of the app's sketch pad, made with `audit_shots` at a
1240 × 820 CSS viewport (2x pixels), so no display or window is needed.
They were written to a scratch directory and copied here under shorter names:

```sh
# dark (the default scheme):
AUDIT_OUT=/tmp/sketch-shots \
AUDIT_SHOTS='chat_fixture.luau@1240x820|!go_home|+300|^role:button "Attach"|+200|~attach-menu,chat_fixture.luau@1240x820|!go_home|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|~sketch-open,gallery:sketch@1240x820' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

# light:
AUDIT_LIGHT=1 AUDIT_OUT=/tmp/sketch-shots-light \
AUDIT_SHOTS='chat_fixture.luau@1240x820|!theme_light|!go_home|+300|^role:button "Attach"|+200|^role:menuitem "Sketch"|+500|~sketch-open-light' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `composer-before-dark.png`, `composer-before-light.png`: the new-chat composer before **+** is pressed (the unchanged pill; no menu or pad yet).
- `attach-menu.png`, dark: the **+** menu on a new chat, offering **Attach files** and **Sketch**.
- `sketch-open-dark.png`: the sketch pad chosen from **+**, its toolbar, white drawing paper and attach row replacing the pill's contents.
- `sketch-open-light.png`: the same sketch pad in the light theme.
- `gallery-sketch.png`: the design-system gallery's **Sketch** page, where the pad is shown on its own.
