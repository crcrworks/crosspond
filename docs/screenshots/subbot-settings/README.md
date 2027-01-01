# Settings → Subbot screenshots

Offscreen `audit_shots` captures of the Subbot settings page on
`ui/shell_fixture.luau`, dark theme, 1447×1900 (matching viewport/theme for the
before/after pair).

Before (`shell-before.png`) was captured from base `4fb8bd4b2` in a throwaway
worktree; the others from the implementation branch:

```sh
AUDIT_OUT=docs/screenshots/subbot-settings \
AUDIT_SHOTS='shell@1447x1900|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|~before' \
  cargo test --manifest-path /tmp/base/apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=docs/screenshots/subbot-settings \
AUDIT_SHOTS='shell@1447x1900|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|~after-collapsed,shell@1447x1900|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|^#settings-subbots-toggle-s1|+200|~after-expanded,shell@1447x1900|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|^#settings-subbots-add-toggle|+200|~after-add' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `shell-before.png`: cards always expanded, long row descriptions, Read-only
  switches, and the Add a subbot card at the bottom.
- `shell-after-collapsed.png`: cards collapsed by default, compact descriptions,
  no Read-only control, and the top + button.
- `shell-after-expanded.png`: one card opened in place, settings in Name →
  Description → Model → Memory order.
- `shell-after-add.png`: the add form opened above the cards from the + button,
  with no Read-only toggle.
