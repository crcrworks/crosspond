# Sidebar top spacing (issue #896)

Offscreen `audit_shots` captures of the Chats tab's sidebar top on
`ui/shell_fixture.luau` (synthetic bots and sessions, no engine or account),
at 1200 × 900 in the dark and light schemes. Both pairs take the same route
(`fixture.bot_chats`, then the Chats tab) so only the sidebar top differs.

```sh
AUDIT_OUT=docs/screenshots/issue-896-sidebar-spacing \
AUDIT_SHOTS='shell@1200x900|!fixture.bot_chats|^#sidebar-tabs >> role:radio "Chats"|~dark' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_LIGHT=1 AUDIT_OUT=docs/screenshots/issue-896-sidebar-spacing \
AUDIT_SHOTS='shell@1200x900|!fixture.bot_chats|^#sidebar-tabs >> role:radio "Chats"|~light' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `before-dark.png`, `before-light.png`: before the change. The tabs sit close
  to the card's top edge, while New chat leaves a large empty band above the
  first project group.
- `after-dark.png`, `after-light.png`: after the change. The top of the tabs
  has more breathing room and the list starts closer under New chat, so the
  space above the tabs and below New chat reads balanced.

The pre-change captures were taken from `de9b89165`; only the sidebar top
spacing changed in the after captures.
