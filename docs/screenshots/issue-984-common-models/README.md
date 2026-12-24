# Common Decision Model / Title Model screenshots

Offscreen `audit_shots` captures of Settings → Bot on
`ui/bots_settings_fixture.luau` (three synthetic bots, no engine or account),
dark scheme, 1100x1700 at 2x. Both pairs take the same viewport, scheme and
steps so only the moved settings differ.

- `before-top.png`, `after-top.png`: the page's shared area. Before, the two
  settings are only in each bot's detail card; after, a "For every bot" card
  holds the common Decision Model and Title Model pickers above All bots.
- `before-detail.png`, `after-detail.png`: Ada's expanded bot detail card (the
  same `BotInfo.Detail` the bot pane draws), cropped to that card. Before,
  Decision Model and Title Model are its first and fourth groups; after,
  neither is in a bot's own card (Profile now leads), while the shared card
  above still edits both.

Captured from this checkout after the change; the before pair was captured at
the base commit `38502a091` with the same fixture and steps:

```sh
AUDIT_OUT=/tmp/before-984 AUDIT_SCALE=2 \
AUDIT_SHOTS='bots_settings_fixture.luau@1100x1700|~before-top,bots_settings_fixture.luau@1100x1700|~before-detail|^#settings-bots-toggle-Ada|#settings-bots-detail-Ada' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=docs/screenshots/issue-984-common-models AUDIT_SCALE=2 \
AUDIT_SHOTS='bots_settings_fixture.luau@1100x1700|~after-top,bots_settings_fixture.luau@1100x1700|~after-detail|^#settings-bots-toggle-Ada|#settings-bots-detail-Ada' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
