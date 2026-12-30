# Sidebar model-setting affordance

Before/after screenshots of the Model card in the bot pane's sidebar, rendered
headlessly at 2x in the dark theme with `audit_shots`.

The temporary capture fixture was a copy of `apps/zgx/ui/bot_pane_fixture.luau`
whose Ada backend, bot threads setting, and catalog entry named the synthetic
long model `DeepSeek V4.1 Flash 1214 Ultra` (effort `high`), and whose
`implementer` role resolved to that model. The copy was not committed; the
checked-in fixture is unchanged. Both `before-*` and `after-*` use that same
synthetic model, with `before-*` captured on `origin/main` (`b40e8cbb7`, the
current UI with no bot-level read-only toggle or `→` source labels) and
`after-*` captured with this change.

Captured from `apps/zgx` with:

```sh
AUDIT_OUT=/tmp/model-setting-after AUDIT_SHOTS="_model_setting_fixture.luau@980x780|^#panel-bot-info-gear|^#panel-bot-info-group-model|~wide-card|#panel-bot-info-group-model-card,_model_setting_fixture.luau@360x780|^#panel-bot-info-gear|^#panel-bot-info-group-model|~narrow-card|#panel-bot-info-group-model-card" cargo test --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `before-wide.png`: on `origin/main`, the Conversation and Threads pickers
  already use the field-shaped trigger, but the workflow-role pickers still
  use the default filled trigger with no full-width fill, edge, or chevron.
- `after-wide.png`: all three triggers — Conversation, Threads, and the
  Workflow roles (`implementer`, `reviewer`) — use the field-shaped trigger:
  full-width fill, hairline edge, chevron, hover and open edge state. The long
  model name and effort fit (or fade at the end of the free width rather than
  clipping at a fixed cap).
- `before-narrow.png`: the same card at a 360px window before this change,
  with the workflow-role pickers still unedged.
- `after-narrow.png`: the same 360px window after the change; all three
  pickers are field-shaped, and the full model name and effort both read
  without clipping.

SHA256:

- `before-wide.png`: `b91f0b528eec5e24090a782e56d6e7d2ab921230de18ceee4177db900d349efe`
- `after-wide.png`: `48fa575949b5b6392fa52f3e9296c85ad75372f9329287d0cffdf202a65632b6`
- `before-narrow.png`: `27b7f1c1cc51fa9f13d59694ea0cd2104b1ff7c64ea09e6d41587fd1a0683870`
- `after-narrow.png`: `dfdc89850a4f392e7c2db30e796149f348666e9d8fb3a7bc8f37c41330b8385d`
