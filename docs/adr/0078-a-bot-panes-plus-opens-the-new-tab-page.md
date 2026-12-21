# 0078 — A bot's pane's "+" opens the panel's new-tab page

- Status: Accepted (implemented: `state.show_home` in
  `apps/zgx/ui/screens/panel/state.luau`, the strip's "+" and the `content`
  presence in `apps/zgx/ui/screens/panel/init.luau`, its Crosspond v2 copy,
  and `ui/tests/bot_pane_pinned_tab.test.luau`)
- Date: 2026-12-08
- Issue: [#476](https://github.com/crcrworks/crosspond/issues/476)
- Amends: [0076](0076-a-bots-pane-keeps-a-pinned-tab-first-in-the-strip.md)
  (its "the pane falls back to the pinned tab", which still holds for a
  click, for ⌘W's last tab and for closing one)

## Context

The strip's "+" is the panel's new-tab page: it calls `state.activate(key,
nil)`, which means "no tab in front", and on an ordinary chat that is
`screens/panel/home` — the list of what can open here, centred in the pane.

A bot's conversation is not an ordinary chat. ADR 0016 made "no tab in
front" mean the bot's own surface (`BotInfo.Pane`), and ADR 0076 added a
pinned tab that shows it. So in a bot's pane "+" showed the bot's detail
instead of the new-tab page, which looked like a button that does nothing:
the pane had been showing the bot already, and pressing "+" changed nothing
a person could see. The list of what can open here — Browser, Files,
Terminal, Desktop, side chats, plugins' rows — was unreachable from a bot's
pane except by closing every tab, which now lands on the pinned tab and so
on the bot again.

Nothing about that is intended: "+" is not a second way back to the bot
(the pinned tab is), it is the panel's own new-tab page, and a bot's pane
opens the same kinds of tabs an ordinary chat's does.

## Decision

1. **A third state beside "a tab" and "the bot".** `panel/state`'s `Session`
   gains `home: boolean?`: the empty page was asked for over whatever the
   key's context shows with no tab in front. `state.show_home(key)` sets it
   (and leaves `active` nil), `state.home(key)` reads it through the tracked
   `state.of`, so the panel's view and the pinned tab follow it as they
   follow the tabs. It is kept with the tabs, per key, so it outlives a
   view, a reload or a template swapped in exactly as they do.

2. **"+" asks for it, everywhere.** `new_tab_button` calls `show_home`
   rather than `activate(key, nil)`. On an ordinary chat the answer is the
   same page as before; on a bot's conversation it is the new-tab page
   rather than the bot's own surface.

3. **The content presence reads it.** The `{k}\0bot` branch is taken only
   where `BotInfo.context(k)` answers and `state.home(k)` is false; else
   `{k}\0empty`, the home. Its letter keys (`M.home_key`) work there as on
   any chat.

4. **Every other way to "no tab in front" still means the bot.** Turning to
   a tab, opening one, clicking the pinned tab and closing the last ordinary
   tab all clear `home` (`activate`, `open`) or never set it, so ADR 0076's
   fallback is untouched: the pinned tab is still the way back to the bot at
   work.

5. **The pinned tab stands where a tab would, with nothing open.** Its
   `front` (`selected`, the chosen wash) is "no tab in front **and** the
   empty page was not asked for": while the new-tab page shows, the pinned
   tab is not in front, as no ordinary tab is. And "+" is drawn with no
   ordinary tab open in a bot's pane (it still is not on an ordinary chat
   with none), because there the strip is never bare — the pinned tab is in
   it — and the new-tab page is otherwise unreachable from a fresh pane.

6. **An ordinary chat is unchanged**, in both the page "+" opens and the
   tab count it takes to show "+".

## Consequences

- A bot's pane and an ordinary chat's offer the same ways in: "+" is the
  new-tab page in both, and the page's letters work in both.
- `panel/state`'s "empty page" is now something a person can ask for over a
  context that would otherwise show its own surface. Code that walks
  `Session` copies the flag (`copy` does), and tests that set a session by
  hand (`panel_sessions`) simply have no `home`, which reads as false.
- Crosspond v2 replaces `screens/panel/init.luau` again, so its copy got the
  same change and `.base.json` was re-recorded for it alone
  (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`). The
  other files `.base.json` names are stale on main for reasons outside this
  change and are left as main has them.
- The pinned tab is still not in `panel/state` as a tab: `home` is a flag on
  the same session record, not a tab, and every existing walk of
  `state.of(key).tabs` is unaffected.
- **Amended for rooms (issue #917 follow-up):** a persisted `home = true`
  no longer hides a chat's own panel when that chat is shown. The panel clears
  `home` when the shell opens the panel on or switches it to a chat
  (`state.clear_home` in `screens/panel/init.luau`, its Crosspond v2 copy
  too), so an old flag left from before the room panel existed starts on the
  room panel (Participants, Invite a bot). A standalone panel mounted on its
  home without the shell's open state keeps what it was seeded with. "+" still
  opens the new-tab page for as long as the panel stays on that chat.
