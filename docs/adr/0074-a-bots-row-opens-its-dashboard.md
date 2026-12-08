# 0074 — A bot's row opens its Dashboard, not a chat

- Status: Accepted (Phase 1 implemented: `route.open_bot`, `screens/bot/dashboard`,
  `screens/panel/bot_sections`, `ui/tests/bot_dashboard.test.luau`)
- Date: 2026-12-07
- Issue: [#425](https://github.com/crcrworks/crosspond/issues/425) (Phase 1 of
  its rollout; Phase 2 — a bot's own `dashboard.luau` — and Phase 3 — removing
  the main conversation's role — follow)

## Context

A bot's row in the sidebar opened the bot's *main conversation*
(`screens/shell/sidebar` `open_bot` → `sessions.open_bot` →
`OpenBotConversation`). That one chat was at once the person's conversation
with the bot, the place automation cards and run results landed, the address
`[owed]` commitment wakes, `[mention]` answers and bot-to-bot mail were
delivered to, and the bot's default working context. One transcript mixed
three unrelated things and grew without bound, and the row said "the bot" while
opening "a chat".

Issue #425 replaces the click target with a **Bot Dashboard** (`/bot/:id`): the
bot's operational home, where its conversations, threads, tasks, automations
and settings are read, and where conversations are started deliberately. It
then removes the main conversation's role in a later phase.

## Decision

1. **The sidebar's bot row is the bot.** `open_bot` calls
   `route.open_bot(id)`; the route is `/bot/:id` (`screens/shell/route`, a
   `bot` route beside `session`, `settings` and `plugin`). The row's wash comes
   from the route (`bot_selected`), not from a conversation id, and no chat is
   opened by the click — `route.chat` holds the last chat as settings does,
   but the Dashboard is a page of its own (`route.bot`), with no chat and no
   composer under it.

2. **The Dashboard is the pane's surface, promoted to a route.** Its parts
   live in `screens/panel/bot_sections` (`Conversations`, `Threads`, `Tasks`
   with an optional Kanban board, `Automations`) over the same stores the
   sidepane reads (`account/bot_threads`, `account/tasks`,
   `account/automations`), and its settings are `bot_info`'s own groups
   (`BotInfo.Settings`), so the two surfaces cannot drift. The view it shows
   (`bot_dashboard_state`: home, settings, archive, `task:<id>`) is kept
   outside the screen, per bot, as the pane's view already is.

3. **The main conversation survives Phase 1 as one chat among the others.**
   `Conversations` lists it first, marked "Main conversation", and the
   Dashboard's header carries a one-click link to it
   (`#bot-dashboard-main-chat`). Nothing about engine routing changes: the
   automation cards, wakes, mentions and mail still go where they went. Phase 3
   removes that role and makes the link unnecessary.

4. **A conversation is started deliberately.** The Dashboard's `+` and the
   sidebar's `+` both call `NewBotChat` (issue #180) and open the chat it
   makes; a click on a conversation row opens that chat's own session route.

## Consequences

- A bot with no conversation still has a working Dashboard (the page does not
  need `conversation_chat_id`), which is the shape Phase 3 needs.
- The settings opened over the Dashboard (`⌘,`) return to the Dashboard on the
  way back (`route.leave_settings`), as they return to the chat they were
  opened from.
- The default template (`templates/zeron-v2`) draws the same Dashboard area and
  hides the chat under it, so a template swap does not lose the route.
- `bot_info`'s settings groups are one module-level function
  (`settings_groups`), read by both the pane and `M.Settings`.
- The page follows its bot's row rather than reading it once: a relaunch
  onto a saved `/bot/:id` builds the page when `WatchBots` brings the row,
  and a rename or a new linked project reaches it where it stands
  (`bot_sections.live_bot`).
- The Dashboard's `+` and the sidebar's share one rule for which chat a press
  opens (`bot_sections.empty_chat`, issue #212), so pressing either twice in a
  row makes one empty chat.
