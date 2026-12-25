# Crosspond accent first and default

Settings → Appearance's Accent color row: Crosspond's preset is now the first
swatch and the default (nothing saved yet, or a first launch). The theme's own
("Theme default") follows it, then the other presets.

Offscreen captures of the row (`#setting-accent`) on `ui/shell_fixture.luau`,
dark, 1240×900 logical at 1×, same command on the base commit and this branch:

```sh
AUDIT_OUT=<dir> AUDIT_SCALE=1 \
AUDIT_SHOTS='shell@1240x900|!shell.settings|+300|^#settings-nav >> role:tab "Appearance"|+300|#setting-accent' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `accent-before.png`: base commit, Theme default first and selected.
- `accent-after.png`: Crosspond first and selected.
