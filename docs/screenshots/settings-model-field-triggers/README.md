# Settings and onboarding model pickers: field-shaped triggers

Offscreen `audit_shots` captures of the remaining `ds.ModelSetting` call
sites outside the sidebar (dark theme, 2x), from this worktree after the
change. No engine or account.

- `models_settings_fixture-settings-models.png`: Settings → Models
  (`ui/models_settings_fixture.luau`, 1100x2300). The app-wide pickers,
  each preset's conversation/threads/role pickers, and Apply to bot's bot
  picker all use the field trigger.
- `models_settings_fixture-settings-models-shared-open.png`: the shared New
  bot default model picker open on the same fixture (1100x760): the trigger
  takes the focus edge and its chevron points up.
- `bots_settings_fixture-settings-bots.png`: Settings → Bot
  (`ui/bots_settings_fixture.luau`, 1100x1500): each bot's model field and
  the All bots bulk model control.
- `bots_settings_fixture-settings-bots-selected.png`: the same page with a
  bot selected (1100x900), showing the bulk model control beside "1 selected".
- `subbots_settings_fixture-settings-subbots-expanded.png`: Settings → Subbot
  (`ui/subbots_settings_fixture.luau`, 1100x1100) with the first card open:
  its Model row is the full-width field trigger.
- `subbots_settings_fixture-settings-subbots-add.png`: the Add a subbot form
  open (1100x900), with its model field beside Every bot and Add.
- `onboarding_preset_fixture-onboarding-preset.png`: the onboarding Default
  preset step (`ui/onboarding_preset_fixture.luau`, 680x500), with the New
  bot model field.

Captured from this checkout with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/settings-model-field-triggers" AUDIT_SCALE=2 AUDIT_DARK=1 \
AUDIT_SHOTS='models_settings_fixture.luau@1100x2300|~settings-models,models_settings_fixture.luau@1100x760|^#settings-models-bot-default >> role:button|~settings-models-shared-open,bots_settings_fixture.luau@1100x1500|~settings-bots,bots_settings_fixture.luau@1100x900|^#settings-bots-select-Ada|~settings-bots-selected,subbots_settings_fixture.luau@1100x1100|^#settings-subbots-toggle-s1|~settings-subbots-expanded,subbots_settings_fixture.luau@1100x900|^#settings-subbots-add-toggle|~settings-subbots-add,onboarding_preset_fixture.luau@680x500|~onboarding-preset' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
