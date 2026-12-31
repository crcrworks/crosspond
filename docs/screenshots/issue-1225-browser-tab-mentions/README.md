# Mention open inline browser tabs with `@` in the composer (issue #1225)

Offscreen `audit_shots` captures of `ui/chat_fixture.luau` on Ada's
conversation (`go_z1`), with `panel_tabs` holding a browser tab at
`https://example.com`, at the same viewport (1000x800 logical, 2x scale), dark
theme.

## Before (base `2cb7de53`)

- `chat-before-all.png`: full chat screen with the `@` launcher open. The
  launcher's scopes are `All / Bots / Files / Chats / Attachments`; there is no
  Tabs scope and no tab candidate.
- `chat-before-all-launcher.png`: the same launcher cropped to
  `#mention-launcher`.

## After (worktree change)

- `chat-after-all.png`: full chat screen after the change, same viewport and
  state. The launcher now counts `Tabs 1` and lists `example.com`
  (`https://example.com`) under a Tabs section.
- `chat-after-all-launcher.png`: cropped `#mention-launcher` pair to
  `chat-before-all-launcher.png`.
- `chat-after-tabs.png`: the launcher cropped to `#mention-launcher` after
  clicking the new Tabs scope.
- `chat-after-tabs-screen.png`: the same Tabs scope in the full chat screen.
- `chat-after-chip.png`: after picking the candidate, the composer holds the
  `example.com` chip with the globe icon (`#chat-composer`).
- `chat-after-sent.png`: after sending, the user bubble carries the same
  browser-tab chip; clicking it brings the panel's browser tab forward.

## Captured with

From the worktree root (after):

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1225-browser-tab-mentions" \
AUDIT_SHOTS='chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|~after-all,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|#mention-launcher|~after-all-launcher,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|^role:tab "Tabs"|#mention-launcher|~after-tabs,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|^role:tab "Tabs"|~after-tabs-screen,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|^role:tab "Tabs"|^role:option "example.com"|#chat-composer|~after-chip,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|^role:tab "Tabs"|^role:option "example.com"|+300|>Enter|+500|~after-sent' \
cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

From a detached scratch worktree at base `2cb7de53` (before; `AUDIT_OUT`
pointed back at this directory):

```sh
AUDIT_OUT=<worktree>/docs/screenshots/issue-1225-browser-tab-mentions \
AUDIT_SHOTS='chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|~before-all,chat@1000x800|!go_z1|!panel_tabs|=chat.composer.text:"@"|#mention-launcher|~before-all-launcher' \
cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
