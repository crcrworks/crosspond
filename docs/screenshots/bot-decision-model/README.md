# Bot Decision Model screenshots

Offscreen `audit_shots` captures of Settings → Bot's expanded bot detail card
(the shared `BotInfo.Detail` card the bot pane also draws), dark scheme,
1100x1500 at 2x, using `apps/zgx/ui/bots_settings_fixture.luau` with Ada's row
expanded.

- `before.png`: the detail card before this change — Profile is its first group
  and there is no Decision Model row.
- `after.png`: the Decision Model group is now the card's first group, folded
  to its summary (`Reviewer fallback` when unset).
- `after-open.png`: the Decision Model group opened while unset: the shared
  model picker says `Reviewer fallback`, the note explains the setting and the
  line beneath says that judged stages use the reviewer fallback.
- `after-set.png`: the same group with `test.bots_settings_decision_model`
  seeding Ada's `decisionModel` (`claude-code` / `sonnet-5` / `high`), which the
  summary and picker show.

Captured from this checkout after the change (before was captured at the base
commit `39846ff51` with the same fixture and steps):

```sh
AUDIT_OUT=/tmp/decision-model-before AUDIT_SCALE=2 \
AUDIT_SHOTS='bots_settings_fixture.luau@1100x1500|~decision-before|^#settings-bots-toggle-Ada' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=/tmp/decision-model-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bots_settings_fixture.luau@1100x1500|~decision-after|^#settings-bots-toggle-Ada,bots_settings_fixture.luau@1100x1500|~decision-after-open|^#settings-bots-toggle-Ada|^#panel-bot-info-group-decision-model,bots_settings_fixture.luau@1100x1500|~decision-after-set|!test.bots_settings_decision_model|^#settings-bots-toggle-Ada|^#panel-bot-info-group-decision-model' \
  cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```
