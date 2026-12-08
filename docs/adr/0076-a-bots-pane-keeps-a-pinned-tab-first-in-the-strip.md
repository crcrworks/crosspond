# 0076 — A bot's pane keeps its own tab, pinned first in the strip

- Status: Accepted (implemented: the pinned chip in
  `apps/zgx/ui/screens/panel/init.luau`, its fallback in the panel's
  `close_now`, `ui/tests/bot_pane_pinned_tab.test.luau`, and Crosspond v2's
  copy of the panel, blessed)
- Date: 2026-12-08
- Issue: [#439](https://github.com/crcrworks/crosspond/issues/439)
- Amends: [0016](0016-a-bot-conversation-owns-the-right-sidebar.md) (its
  "no tab bar until a tab is open", and the pane as what the panel shows when
  no tab is)
- Amended by:
  [0078](0078-a-bot-panes-plus-opens-the-new-tab-page.md) — "+" opens the
  panel's new-tab page rather than coming back to the bot; the pinned tab
  stays the way back (issue #476).

## Context

ADR 0016 made a bot's conversation own the right panel: where the chat
belongs to a bot, and no tab is open, the pane shows `BotInfo.Pane` — who the
bot is, its threads, its automations, its archive, its settings — and the
strip above it was hidden while there was no tab, because "no tabs means no
mode to switch between".

That reading held while a bot's panel was a place a person dipped into. It
broke at the edges:

- **The last tab closed the pane.** Settings → General's "Close the panel with
  its last tab" (on by default) shuts the panel when its last tab closes. On
  a bot's conversation that took the bot's own surface away with the tab, and
  the way back was reopening the pane.
- **Nothing said the pane was the bot's.** The bot at work looked like the
  panel's home: a page with no tab on it, reachable only by closing every
  tab.

A bot's pane is not one of several things a person opens and closes, the way
a file or a terminal is. It is where the bot is, and it should be as
un-closable as the chat itself.

## Decision

1. **A pinned tab, first in the strip.** In a bot's context — its
   conversation, or a thread a bot started, as `BotInfo.context` reads them —
   the strip starts with a tab for the bot. It is drawn before the strip's
   scroll, so it never scrolls out of view, and it is the same in every tab
   count.

   It is an `id = "panel-bot-tab"` row of the strip's own: `role = "tab"`,
   its `label` (for assistive technology) the bot's name, and a tooltip of
   that name, but no title drawn in it.

2. **The avatar alone.** The tab is a `CHIP_H` square holding the bot's
   `ds.Avatar` at 18 points and nothing else: no name, no state, no count.
   It sits on the chosen wash while the pane shows the bot itself (no tab in
   front, `active() == nil`) and takes the hover wash under the pointer
   otherwise — the same pair every tab in the strip wears.

3. **It cannot be closed.** It has no ×, no secondary-click menu, and no
   path through `close_now`. Clicking it goes back to the bot at work
   (`state.activate(k, nil)` — the pane's own view), which is also what ⌘W
   leaves it as: with no other tab in front there is nothing for ⌘W to
   close.

4. **The last tab gone, the pinned one shows.** In a bot's context the
   panel's `close_now` no longer shuts the pane: `close_with_last` is
   consulted only where `BotInfo.context` answers nil. The tab closes, the
   strip is left with the bot's tab, and the pane shows `BotInfo.Pane` —
   never the panel's empty page.

5. **The strip stands from the first tab.** The "hidden while no tab is
   open" rule (ADR 0016's point 2) goes: the pinned tab is a tab, so a bot's
   strip is there before anything else is opened, and it is the way back.

6. **An ordinary chat keeps today's panel**, exactly: no pinned tab, and
   "Close the panel with its last tab" still shuts it.

(Amended by ADR 0078: "+" no longer means "no tab in front" here, so it opens
the new-tab page instead of the bot's surface. The pinned tab's click, ⌘W and
the last tab's closing are what still come back to the bot.)

## Consequences

- A bot's conversation has no state in which its panel is a bare home or a
  shut pane: the pinned tab is always there, so the panel always has
  something to show and something to come back to. (ADR 0078: the panel's
  new-tab page it now can show is asked for, not fallen into — "+" pressed
  over the bot — so what the pane falls back to is still the bot.)
- The pinned tab is not in `panel/state`: it is the bot's context drawn in
  the strip, not a tab a person opened, so switching sessions, a reload or a
  template swapped in can never leave a stale one behind, and no code that
  walks `state.of(key).tabs` has to learn to skip it.
- A bot's tabs are still per session and still close as they did; what
  changed is only what closing the *last* one leaves.
- Crosspond v2 replaces `screens/panel/init.luau`, so its copy got the same
  pinned tab (its strip has no drag machinery, so the chip is drawn in the
  strip's own row) and `.base.json` was re-recorded
  (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`).
- Not in this change: a pinned tab for a project's panel (a project has no
  bot to be), a count or state on the bot's tab (the avatar alone was asked
  for, and the sidebar's bot row already says the state), or any change to
  what the bot's pane itself shows.
