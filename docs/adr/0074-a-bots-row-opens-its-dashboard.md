# 0074 — A bot's row opens its Dashboard, not a chat

- Status: Accepted (Phase 1 implemented: `route.open_bot`, `screens/bot/dashboard`,
  `screens/panel/bot_sections`, `ui/tests/bot_dashboard.test.luau`. Phase 2
  implemented: `crates/engine/src/bot_dashboards.rs`, `GetBotDashboard` /
  `ListBotDashboards` / `WatchBotDashboard`, `crates/visual`'s
  `Visual::load_page`, `apps/zgx/src/dashboards.rs`, `screens/bot/page`,
  `account/dashboards`, `ui/tests/bot_dashboard_page.test.luau`. Phase 3
  implemented then superseded in part by ADR 0088: the background chat and
  `BotChatKind::Background` were retired in issue #699, while the main
  conversation retirement and Dashboard/sidebar changes below remain)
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

## Phase 3 — scheduled work runs in a background chat, and the main conversation is retired

11. **A bot has one background chat, made lazily and never again.** Its id is a
    function of the bot (`bot-inbox-<botId>`, `crates/proto/src/bot_inbox.rs`;
    the built-in Settings bot is per device, so its id is
    `bot-inbox-settings@<deviceId>`, ADR 0015), so it is *find or make* rather
    than something to remember: two racing
    callers make one row, a deleted one is made again on the next wake, and a
    bot with ten automations and a hundred wakes still holds exactly one. It is
    a chat like any other — same runs, same turn queue, same transcript, same
    tools — but it takes no sidebar row and is not a conversation the person
    talks to the bot in: `Chat::is_bot_user_chat` answers false for it, it
    counts against no chat cap, and it never hangs under the bot's row. A new
    kind (`BotChatKind::Background`, wire `"background"`) says what it is; the
    id prefix says it even when the row has not arrived yet. `Chat::is_top_level`
    excludes it, and `Chat::is_bot_own_chat` includes it — it is the bot working
    as itself (its home, memory, skills, MCP servers, mail, threads,
    commitments), just not a place the person reads.

12. **Nothing the person did not ask for makes a chat they read.** The engine's
    unattended paths now resolve a chat in two ways, never by creating one:

    - `bot_inbox::ensure` is *where scheduled work runs* — the background chat.
      Automations (`thread = child` or `main`), a run with no anchor chat, and
      the cards of a row whose chat is gone all use it. A run still records
      `chat_id` and its child thread hangs under the background chat, so the
      Dashboard's automations and threads show the work without a transcript
      being added anywhere a person reads.
    - `bot_inbox::address` is *where something addressed to the bot lands* —
      the chat the person already reads the bot in (the legacy
      `conversation_chat_id` while it is alive, else the newest chat of the
      bot), and the background chat only when there is none. Mail from another
      bot, mentions, `[owed]` commitments (preferring the chat the obligation
      was raised in), reply expectations and a thread that names no chat all
      use it. The method is a preference, not a requirement: a bot with no
      `conversation_chat_id` answers exactly as one that has it.

    The bound on proliferation is structural: automations and every other
    unattended path create **zero** chats the person reads, and the one chat
    they may create is per bot by construction. A chat a person reads is still
    made only by a person's own action (`NewBotChat`, the Dashboard's `+`) or by
    a bot at a person's word through `NewBotConversation`, which records
    provenance (`createdByChatId`) and has no count or daily cap (ADR 0086).

13. **`OpenBotConversation` no longer creates anything.** The method is kept for
    older clients: it answers the chat the bot row already names (if it is still
    live), and refuses by name when the bot has none — "open one with
    `NewBotChat`". It never mints a chat and never writes
    `conversation_chat_id`. Existing main chats are untouched: they are ordinary
    user-facing chats (`bot_kind = "chat"`), listed under the bot with the rest.
    `Bot::conversation_chat_id` is legacy metadata: it is still read as a
    preference when resolving where addressed work lands, and no longer decides
    identity, routing, or whether a bot can be woken, mailed, mentioned or have
    a thread.

14. **The ZGX Dashboard and sidebar stop treating one chat as "the" chat.**
    `bot_sections.chats_of` and the sidebar's bot branch list every chat with
    `bot_kind = "chat"` (plus, for a legacy row with no kind, the one the bot row
    still names), newest moved first; none leads by rule and none is marked
    "Main conversation". The Dashboard's header loses its main-chat link
    (`#bot-dashboard-main-chat`), its chat list loses the `main` mark and the
    page data's `main` flag, and `sessions.open_bot` is documented as the
    legacy lookup it is. The bot's row is its identity and the way into its
    Dashboard, not a conversation: it carries no chat's state, unread count or
    running threads (issues #545, #575). Every chat is a row under it and says
    its own; a bot with no visible chat shows no state, and its work is read on
    its Dashboard. The background chat appears in none of them; the Dashboard's
    Threads list still shows the threads it holds, because those are the bot's
    work.

## Consequences

- A bot with no conversation still has a working Dashboard (the page does not
  need `conversation_chat_id`), which is the shape Phase 3 needs.
- A bot with no chat at all can be woken, mailed, mentioned, given an
  automation, and can start a thread: the first of those makes its background
  chat, and none makes a chat a person reads. That is what "scheduled work
  cannot proliferate chats" means in practice — the one chat it can make is
  per bot, hidden, and reused.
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

## Amendment (issue #545): the bot's row counts no threads of its own

Phase 3 makes every chat of a bot a row under it, so the count the row copied
from its newest chat (item 14 above) was drawn twice a few points apart — the
bot's row and the chat row under it saying the same number, which reads as two
pieces of work. The bot's row drops the running-thread count: the count is the
conversation's that runs the threads, so the row that carries it is that chat's
(`ds/bot_row`'s chat row, `SessionRow.subagents`), never the bot's as well.
The state and unread count were left for the follow-up that became issue #575.

## Amendment (issue #575): the bot's row keeps no chat's state or unread

#545 left the row's copies of its lead chat's state and unread count, and the
lead it copied was `row.chats[1]` — the id-lexicographically smallest chat,
not the newest one item 14 promised. Since every chat is a row under the bot,
that state glyph and unread badge were drawn a second time a few points from
the chat row that owns them, and an old idle chat could lend its marks to the
bot while the newest active chat sat below with different ones.

The bot's row now duplicates neither mark. It is the bot's avatar, name and
`+`: an identity and an entry point to its Dashboard, not a conversation. Every
chat row says its own state, unread count and running threads. A bot with no
visible chat shows no state at all; its background work is read on its
Dashboard. The sidebar no longer picks a lead chat, by id order or by
`updated`, so the id-smallest-chat bug cannot come back.

## Amendment (issue #699): the background chat is retired

ADR 0088 retires the hidden `bot-inbox-<botId>` background chat and
`BotChatKind::Background` completely. `bot_inbox::ensure` and
`bot_inbox::address` no longer exist: `message_bot` with no `chat` opens a new
user-facing chat of the target, while mentions, commitments, reply wakes,
unparented threads, wakes and anchorless automations use an existing
user-facing chat and never open one (they degrade gracefully when the bot has
none). Existing `bot-inbox-*` rows are reclassified as ordinary user-facing
chats on workspace open, preserving their transcripts; the Dashboard's
Background card/KPI and the sidebar's `background` kind handling are removed.
