# Issue #967 — Android Bots flat list (Option C, before/after)

Captures on the Android emulator `Pixel_6_Pro_API_33_2` (1440×3120, 560 dpi,
3.5 px/dp) with the debug build in demo mode
(`--ez demo true --ez signedout true`), following the approved Option C mock in
`docs/screenshots/issue-965-android-bots-flat-list/`.

- `before-sessions.png` — base (`main` with #961): per-row bot and child cards
  with vertical gaps and a 1dp `onSurface` 12% branch line at x=47dp.
- `after-sessions.png` — the flat list: bot rows are 48dp and child rows 40dp
  directly on the page with no cards or gaps; each bot has its own 1.5dp
  `outline` 55% spine at x=28dp starting 2dp below the avatar, rounded 7dp
  elbows into each child row centre, arms ending at x=48dp (4dp before the
  child icon at x=52dp), and the last child closing the spine at its centre.
- `after-sessions-dark.png` — the same flat list in dark appearance (theme
  `outline` at 55%, transparent rows on the page background).
- `before-sessions-dark.png` — the dark base for comparison.
- `after-bots-collapsed.png` — the Bots section collapsed: no rows or spines
  are drawn, and expanding restores the same tree.

Measured from `after-sessions.png`: avatar 28dp at x=14dp (centre 28dp), trunk
column 27.1–28.6dp with full-coverage pixel `#C0C0C6` (`outline` #97979F at
55% over #F3F3F5), 0 ink in the 2dp gap below each avatar, horizontal arms end
at 47.7dp, and 0 ink below the last child's centre (`Memory pruning pass`,
y=873.4dp). No rail ink appears between bot groups. The fold/expand closing
rule and these dimensions are covered by `BotsTest`.

Reproduce a capture with:

```sh
adb shell am start -n sh.zeron.android/.MainActivity --ez demo true --ez signedout true
adb exec-out screencap -p > after-sessions.png
```
