# Update-failure errors wrap in full

Offscreen `audit_shots` captures in the dark scheme at 2x for issue #1046, from
the same fixtures and steps before and after the fix. `before` is `25f168d0c`
(the production UI unchanged; only the capture fixtures and test assertions were added), and
`after` has `apps/zgx/ui/screens/shell/updates.luau`'s `detail_text` helper.
Both surfaces use the updater's actual staged-binary error:

`staged binary reported "Crosspond 0.3.28" (exit exit status: 0), expected "zeron 0.3.28"`

| File | Surface | State |
| --- | --- | --- |
| `before-popover-error.png` / `after-popover-error.png` | Top-right update panel (`updates_error_capture_fixture.luau`, 420×260, `#updates-button` clicked) | Failed Crosspond row; before clips at `"C`, after wraps all four lines clear of `Skip` and `Retry update`. |
| `before-card-error.png` / `after-card-error.png` | Sidebar foot card (`updates_card_capture_fixture.luau` over `shell_fixture.luau`, 1200×800, `!fixture.update_error`, cropped to `#updates-card`) | Failed Crosspond row; before clips after the opening words, after wraps all three lines above `Retry update`. |
| `before-popover-normal.png` / `after-popover-normal.png` | Top-right update panel (`updates_icon_capture_fixture.luau`, 420×260, `#updates-button` clicked) | Available Crosspond + Claude Code rows; unchanged (identical SHA-256 before/after). |
| `before-card-normal.png` / `after-card-normal.png` | Sidebar foot card (`updates_card_capture_fixture.luau` default, 1200×800, cropped to `#updates-card`) | Available Crosspond card; unchanged (identical SHA-256 before/after). |

Captured with:

```sh
AUDIT_OUT=/tmp/update-error-after AUDIT_SCALE=2 \
AUDIT_SHOTS='updates_error_capture_fixture.luau@420x260|^#updates-button|~popover-error,updates_card_capture_fixture.luau@1200x800|!fixture.update_error|#updates-card|~card-error,updates_icon_capture_fixture.luau@420x260|^#updates-button|~popover-normal,updates_card_capture_fixture.luau@1200x800|#updates-card|~card-normal' \
  cargo test --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```

(The `before` captures used `AUDIT_OUT=/tmp/update-error-before` with the same
specs on the unmodified UI.)

- `before-popover-error.png` SHA-256 `8340a6faa38e8e564e5c15f783721caaeb0232a146d21bffaebbad16fc38edb5`
- `after-popover-error.png` SHA-256 `2907650ae41e128149fe57eebd1efb7ac84fb838c6231af94dddba6cce4a3b66`
- `before-card-error.png` SHA-256 `ebeb27bd16d09342af5f284e30af20e1e9db5ecbb7a2aefb325ace1ac8c464d3`
- `after-card-error.png` SHA-256 `b1fa2c20181b06b8571501bc8021c19086605ca4d8a48d28204dedfd1471fc72`
- `before-popover-normal.png` = `after-popover-normal.png` SHA-256 `80dc41a3de3ecb380d05312645d5b0e68611408d1103c7b0cdc03fdc602d3e54`
- `before-card-normal.png` = `after-card-normal.png` SHA-256 `6bebeba395e987461b87b11c1533137ddd6b2e780bd0f91242ceed4900e7f02d`
