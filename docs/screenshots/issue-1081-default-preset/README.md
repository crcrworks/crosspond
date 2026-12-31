# Default preset / Models settings / onboarding step screenshots (issue #1081)

Offscreen `audit_shots` captures (dark scheme, 2x), no engine or account.

- `before-bot-page.png` / `after-bot-page.png`: Settings → Bot on
  `ui/bots_settings_fixture.luau`, 1100x1700. Before, the page opens with the
  "Defaults" and "For every bot" cards (the shared bot default, Decision Model
  and Title Model) above "All bots". After, those app-wide model settings are
  gone from the Bot page: it is each bot's own settings (All bots + Thread
  limits), and the shared values live in Settings → Models.
- `before-preset-page.png`: Settings → Preset at the base commit
  `8e63ea87b`, on `ui/shell_fixture.luau` at 1200x900 (Settings opened on
  Preset), showing the Preset tab below Bot with the read-only "Development"
  recipe (Built in badge, no editor, Duplicate only).
- `after-models.png`: Settings → Models on `ui/models_settings_fixture.luau`,
  1100x2200. The Preset page is now Models, above Bot; the app-wide models
  (New bot default model, Decision Model, Title Model) stand at the top under
  "For every bot", and the presets stand below under "Presets".
- `after-default-card.png`: the Default preset's card on the same fixture,
  cropped to `#settings-preset-card-default`: the Default recipe is edited in
  place (name, description, model, threads, workflow roles, Save changes) and
  offers Duplicate but no Delete.
- `after-onboarding-preset.png`: the new first-install setup step after
  providers, on `ui/onboarding_preset_fixture.luau` at 680x500: "Default
  preset" with the new bot model picker, Back / Skip for now / Continue.

Captured from this checkout after the change; the before pair was captured at
the base commit `8e63ea87b` (a detached worktree) with the same tool:

```sh
# before (at the base worktree)
AUDIT_OUT=/tmp/shots-1081-before AUDIT_SCALE=2 AUDIT_DARK=1 \
AUDIT_SHOTS='bots_settings_fixture.luau@1100x1700|~before-bot-page,shell_fixture.luau@1200x900|~before-preset-page|!fixture.bots|!shell.settings|^#settings-nav >> role:tab "Preset"' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

# after
AUDIT_OUT=/tmp/shots-1081-after AUDIT_SCALE=2 AUDIT_DARK=1 \
AUDIT_SHOTS='models_settings_fixture.luau@1100x2200|~after-models,models_settings_fixture.luau@1100x1800|~after-default-card|#settings-preset-card-default,bots_settings_fixture.luau@1100x1700|~after-bot-page,onboarding_preset_fixture.luau@680x500|~after-onboarding-preset' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
