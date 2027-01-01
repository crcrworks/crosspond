# Development-build self-update chip

Before/after captures for the fix that shows this Mac's Crosspond update in the
top-bar update chip for a development build (`self_updating = false`,
`available = true`), and clears a skipped self-update after a manual check.

Captured in the dark theme (`zeron-dark`) from the production shell fixture
(`apps/zgx/ui/shell_fixture.luau`) with the host `updates` rows cleared and a
synthetic development-build `about` state: `app_version = engine_version =
0.2.131`, `latest = 0.2.140`, `available = true`, `self_updating = false`,
`flow = "idle"`. The window was about 1183×1400 points (the two top-bar
captures differ by 4 points in width from the window's placement).

| File | State |
| --- | --- |
| `before-topbar.png` | `4fb8bd4b2` UI: development build with an update available; no self-update chip appears beside the panel toggle. |
| `after-topbar.png` | `c61ca8ba9` UI, same state: the chip shows the Crosspond mark and download glyph beside the panel toggle. |
| `after-panel.png` | `c61ca8ba9` UI, chip opened: the panel lists Crosspond `0.2.131 → 0.2.140` with Skip and Update. |
| `before-manual-check.png` | `c61ca8ba9` UI: About & updates shows `Crosspond 0.2.140 is available`, while the self-update is still in `shell_updates_skipped` so the top-bar chip is absent. |
| `after-manual-check.png` | `c61ca8ba9` UI, after `Check for Updates…` succeeds: the self skip entry is cleared and the update chip returns beside the panel toggle. |

The captures are not bundled into the application.
