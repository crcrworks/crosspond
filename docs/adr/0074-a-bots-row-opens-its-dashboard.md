# 0074 — A bot's row opens its Dashboard, not a chat

- Status: Accepted (Phase 1 implemented: `route.open_bot`, `screens/bot/dashboard`,
  `screens/panel/bot_sections`, `ui/tests/bot_dashboard.test.luau`. Phase 2
  implemented: `crates/engine/src/bot_dashboards.rs`, `GetBotDashboard` /
  `ListBotDashboards` / `WatchBotDashboard`, `crates/visual`'s
  `Visual::load_page`, `apps/zgx/src/dashboards.rs`, `screens/bot/page`,
  `account/dashboards`, `ui/tests/bot_dashboard_page.test.luau`. Phase 3 —
  the main conversation's role retired — implemented; see
  [ADR 0082](0082-a-bot-has-no-main-conversation.md))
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

## Phase 2 — a bot's own `dashboard.luau`

5. **The script is the bot's file, read through the engine.** Each bot's home
   may carry `dashboard.luau`; the engine reads it (`bot_dashboards.rs`) and
   serves it as data: `GetBotDashboard {botId}` → `{botId, state, stamp,
   source?, error?, file}`, `ListBotDashboards`, and `WatchBotDashboard` for the
   hot reload. `state` is `missing` (no file — the ordinary case, and the
   default Dashboard draws), `ready`, or `broken` (there, and unusable, with
   `error` naming why: not text, too large, empty, or a compile error with its
   line). The read is device-addressed, so the same file arrives whichever
   device shows the Dashboard.

6. **`stamp` is what hot reload turns on.** It is a checksum of the bytes: the
   app holds the script it was given at one stamp, and a stamp it has not seen
   starts it again. The engine watches the bots' root (the hub the memory index
   already uses) and its watch stream sends a frame per change, so a bot that
   rewrites its own file reaches every Dashboard showing it with no restart and
   no second store.

7. **The page is a visual, in the visual sandbox.** `Visual::load_page(source,
   seed, data)` runs `dashboard.luau` in exactly the sandbox a reply's visual
   runs in — no I/O, no `os`/`io`/`dofile`, a memory cap, a time budget — and
   hands the bot's data over as the global `data`: plain tables built from the
   stores the Dashboard already reads (profile, chats, threads, tasks,
   automations), never a function and never a file. The tree comes back as the
   same plain data a visual's does, and `ds/visual`'s builders draw both, so a
   page and a visual cannot draw differently.

   **The page draws from its shape.** `Visual.Page` builds through
   `ui.presence` on the tree's signature — the same key a reply's visual uses —
   so a chat added to the bot (a tree with one more row) is a new build. Keying
   a `ui.show` on "ready" alone leaves the first tree mounted, and a page would
   never show a record that appeared after it was first drawn.

   **The data rides with the read.** The Dashboard reads the script once, at
   one stamp, carrying both the bot's tables and the device that holds its home
   (`dashboards.follow(bot, device, data)`): a page is started from that read,
   so it draws with data on its first render. There is never a second read for
   a page at the same stamp — a second, device-less read is what once asked
   this device for a bot whose home was elsewhere and answered `missing` over a
   good `ready`. When the stores move afterwards, `dashboards.data` hands the
   newer tables to the page already on screen, and the host runs the same
   script once more: the engine is asked nothing, and the sandbox's copy of
   `data` (which it may not swap under a running VM) is rebuilt rather than
   pushed.

8. **The seam is an ask, not an action — and only a press asks.** A page may
   call `ui.open { what, id? }`; that records a request, and the host does
   nothing with it. The Dashboard reads the asks (`dashboards.ask`) and honours
   only navigations — `chat`, `task`, `settings`, `home` — and one deliberate
   `new-chat`, which goes through the same one-empty-chat rule as the
   Dashboard's own `+` (issue #212).

   The ask is heard **only while a handler runs**, never while the view renders
   or a canvas draws. The view function is run to draw on every render,
   including the first, which nothing the reader did caused: an ask made there
   would open a chat by being looked at, and again on each redraw. So
   `ui.open` outside a handler records nothing at all — not a filtered verb, a
   refused call. A page therefore cannot spawn a turn, start a thread, write a
   store or a file, or fill the sidebar with chats: what it can do is what a
   person pressing one of its controls could do. This is constraint 5 of the
   issue applied to the customization itself.

9. **A script that fails never takes the page away.** A missing file draws the
   default Dashboard with no notice. A broken one — one that does not compile,
   or a first render that throws before any tree exists — draws the default
   Dashboard with a notice above it that names the reason
   (`#bot-dashboard-page-error`/`:why`, with the script's own message).

   One that throws **after** drawing (a control's handler, a later render) is
   not the default Dashboard's case: the view it last drew **stays**, with a
   notice above it saying the script threw and the message in the same row
   (`bot_dashboard.page_failed`, distinct from the broken file's wording). Its
   controls keep working, so the failure costs one view rather than the page.

   Reading the script never blanks the page: the default stands until the bot's
   own is ready, then gives way to it.

10. **Reading is not consent, and the script is not a plugin.** A bot may edit
    its own `dashboard.luau` with its ordinary file tools and the change is
    visible at once (no person's nod), because what it can do is bounded by the
    seam above: it draws and it navigates, and a page that got something wrong is
    named on its own Dashboard rather than trusted. Nothing is installed, signed
    or run outside the bot's own Dashboard.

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
- A bot's Dashboard is its own file, and a broken one is explained in place
  rather than silently missing: the same posture `WorkflowTemplates` takes with
  a `workflows/*.yaml` that does not load.
- The default Dashboard is always what a bot without a script shows, so Phase 3
  (removing the main conversation's role) has a surface that does not depend on
  any bot-authored file.
- A page's data is a copy per render: a Dashboard with many chats and tasks
  hands over what the page reads, and nothing the page does writes any of it
  back.
