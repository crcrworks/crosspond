# Issue #945 — Android bot-centered screens (before/after)

The after captures are from the Android emulator (`Pixel_6_Pro_API_33_2`,
1440×3120, 560 dpi) on the debug build of this branch, in demo mode (the demo
host now answers the bot ledgers with fixture rows so the real screens are
exercised end to end through the shared FFI).

- `before-sessions.png` — the repository's `apps/android/screenshots/sessions.png`
  on `main` before this change (a 445×1000 repo capture, not an emulator
  capture): no Bots section; bot chats are mixed into the ordinary sessions
  list and there is no Dashboard/Info/tray entry.
- `after-sessions-bots.png` — Sessions with the **Bots** section: each bot's
  row with its wash avatar and `+`, its chats nested under it (main first,
  unread/subagent/state on the row), and bot chats kept out of the ordinary
  Chats list.
- `bot-chat-chips.png` — a bot conversation's composer strip with `Tasks 3`
  and `Threads 2` chips (waiting-on-you ink and dot).
- `bot-tasks-tray.png` — the `Tasks 3` tray: open tasks with attached threads
  indented underneath, status words and ages.
- `bot-threads-tray.png` — the `Threads 2` tray: this chat's open child
  threads with `Working` / `Needs input` state.
- `bot-task-detail.png` — a task's read-only detail: workflow stage, loops,
  acceptance criteria, attached threads and where it was asked.
- `bot-dashboard.png` / `bot-dashboard-running.png` — tapping a bot row opens
  its Dashboard: Conversations (`+` starts/reuses one), open Tasks,
  Automations with pause switches, and Running threads; the info button opens
  Bot Info.
- `bot-info.png` / `bot-info-lower.png` — Bot Info: Running, Tasks,
  Automations, Waiting (reply expectations, waiting tasks, asking threads) and
  the Archive of settled threads.
- `dark-sessions-bots.png` / `dark-bot-dashboard.png` — the same surfaces in
  dark appearance.
- `bot-pinned-filter.png` — after pinning the bot conversation `Atlas`, the
  ordinary Pinned filter shows only the two non-bot pinned chats (bot chats
  stay out of Pinned and the reorder sheet).

Reproduce a capture with:

```sh
adb shell am start -n sh.zeron.android/.MainActivity --ez demo true --es route bot:bot-atlas
adb shell am start -n sh.zeron.android/.MainActivity --ez demo true --es route chat:chat-atlas --es companion tasks-tray
adb shell am start -n sh.zeron.android/.MainActivity --ez demo true --es route chat:chat-atlas --es companion threads-tray
adb exec-out screencap -p > shot.png
```
