# Sidebar model-setting affordance

Before/after screenshots of the Model card in the bot pane's sidebar, rendered
headlessly at 2x in the dark theme with `audit_shots`.

The temporary capture fixture was a copy of `apps/zgx/ui/bot_pane_fixture.luau`
whose Ada backend, worker model binding, and catalog entry named the synthetic
long model `DeepSeek V4.1 Flash 1214 Ultra` (effort `high`). The copy was not
committed; the checked-in fixture is unchanged. Both `before-*` and `after-*`
use that same synthetic model, with `before-*` captured before this change and
`after-*` after it.

Captured from `apps/zgx` with:

```sh
AUDIT_OUT=/tmp/model-setting-after AUDIT_SHOTS="_model_setting_fixture.luau@980x780|^#panel-bot-info-gear|^#panel-bot-info-group-model|~card|#panel-bot-info-group-model-card,_model_setting_fixture.luau@360x780|^#panel-bot-info-gear|^#panel-bot-info-group-model|~narrow-card|#panel-bot-info-group-model-card" cargo test --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `before-wide.png`: the Conversation and Threads model pickers are chip-tone
  triggers with no edge, fill, or chevron; the long model name is clipped by the
  chip's 160pt label cap, and the effort sits beside the clipped text.
- `after-wide.png`: both model pickers use the field-shaped trigger matching the
  workflow-role `ds.Select` rows (full-width fill, hairline edge, chevron, hover
  and open edge state); the model name and effort fit (or fade at the end of the
  free width rather than clipping at a fixed cap).
- `before-narrow.png`: the same card at a 360px window, reproducing the cramped
  `DeepSeek V4.1 Flash 1214 U` + `High` display.
- `after-narrow.png`: the same 360px window after the change; the full model name
  and effort both read without clipping.

SHA256:

- `before-wide.png`: `ce80c6510918a5c2d6354e6b192dab187b58140a2f5e94da4c4a9fc171fc8049`
- `after-wide.png`: `8342d9dab9f0d974ba20636907649d4a5e4921b82726af6961809dc6847bc2f6`
- `before-narrow.png`: `05abd774d5b64077b554193ab5b5a718d9691154cb52bb0b72aff693d853bedf`
- `after-narrow.png`: `1d6e8991060d031359ae68f0020ced3ef2fc882e75d680ac163f45ee3703cae6`
