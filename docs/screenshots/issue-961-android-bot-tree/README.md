# Issue #961 — Android Bots tree branch lines (before/after)

Captured on the Android emulator `Pixel_6_Pro_API_33_2` (1440×3120, 560 dpi)
with the debug build in demo mode (`--ez demo true --ez signedout true`).

- `before-sessions.png` — base (`main` after #958): bot chats are indented cards
  with no line connecting them to their bot row.
- `after-sessions.png` — the same Sessions screen after the change: a hairline
  trunk hangs under each bot's avatar and a rounded branch reaches every child
  row; a bot's last child stops the trunk at its middle. Multiple children
  (Atlas ×2, Veil ×5) share one continuous trunk, and the last child closes it.
- `after-bots-collapsed.png` — the Bots section collapsed; no branch lines or
  children are drawn, and expanding it restores the same tree.
- `after-sessions-dark.png` — the same tree in dark appearance (onSurface at
  12% alpha, matching the iOS hairline).

The fold/expand branch plan is also covered by
`bot_branch_plan_closes_on_the_last_chat_or_the_folded_more_row` in
`apps/android/app/src/test/java/sh/zeron/android/ui/BotsTest.kt`: a folded
branch leaves its first five chats open-ended and closes on the “N more” row,
while an opened branch closes on its last chat.

Reproduce a capture with:

```sh
adb shell am start -n sh.zeron.android/.MainActivity --ez demo true --ez signedout true
adb exec-out screencap -p > after-sessions.png
```
