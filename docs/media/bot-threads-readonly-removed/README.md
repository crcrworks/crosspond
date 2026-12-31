# Bot-level read-only removal: before/after captures

Captures for "Remove bot-level read-only setting" (#1159).

Both pairs were rendered offscreen from the production `Shell` by gpui's
`Window::render_to_image` with the existing `audit_shots` test in
`apps/zgx/src/audit_shots.rs`. They are not OS screen recordings.

- `before-bot-settings-threads.png` / `after-bot-settings-threads.png`:
  the bot pane's settings, opened on `#panel-bot-info-gear` and cropped to
  `#panel-bot-info-group-model-body` (the Conversation/Threads/Workflow roles
  group), 460x1500 @2 dark on `bot_pane_fixture.luau`. Before, the Threads
  section carries the `Read-only` switch and its explanation below the thread
  model; after, only the thread model remains. The Workflow roles rows below
  are unchanged, and the subbot-level read-only setting is a different surface
  left as it was.
- `before-preset-editor-threads.png` / `after-preset-editor-threads.png`:
  Settings -> Presets -> "my recipe" preset, cropped to
  `#settings-preset-card-my-recipe`, 1200x2200 @2 dark on `shell_fixture.luau`.
  Before, the preset's Threads editor carries the Read-only switch beside
  the thread model; after, only the thread model remains. The "Read-only"
  wording in the bundled workflow/preset description (`pi/plan`) is unrelated
  and remains.

The before pair was captured in a detached worktree at the branch base
`4fb8bd4b2`; the after pair in the work branch `zeron/swift-falcon-15`.
The after capture also ran after the stale fixtures/tests were updated in the
same change, so both sides run the same shot list on their respective code.

```
AUDIT_OUT=<dir> AUDIT_SCALE=2 \
  AUDIT_SHOTS='bot_pane_fixture.luau@460x1500|^#panel-bot-info-gear|^#panel-bot-info-group-model|#panel-bot-info-group-model-body' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=<dir> AUDIT_SCALE=2 \
  AUDIT_SHOTS='shell_fixture.luau@1200x2200|!fixture.bots|!shell.settings|^#settings-nav >> role:tab "Preset"|#settings-preset-card-my-recipe' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
