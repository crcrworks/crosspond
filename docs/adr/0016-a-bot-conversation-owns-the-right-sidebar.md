# ADR 0016: A bot's conversation owns the right sidebar

- Status: Accepted
- Date: 2026-11-29
- Issue: #38
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the pane gains the bot's role → subbot assignment, and its running threads
  name the subbot that ran them (issue #241).
- Amended by: [0076](0076-a-bots-pane-keeps-a-pinned-tab-first-in-the-strip.md)
  — the pane keeps a tab of its own, pinned first in the strip and never
  closed, and the pane falls back to it when the last ordinary tab closes
  instead of shutting; the "no tab bar until a tab is open" of point 2 goes
  with it (issue #439).
- Amended by:
  [0078](0078-a-bot-panes-plus-opens-the-new-tab-page.md) — the strip's "+"
  asks for the panel's new-tab page rather than coming back to the bot, so a
  bot's pane offers what an ordinary chat's does; the pinned tab is still
  the way back (issue #476).

## Context

ADR 0009 put the bots in the left sidebar, the running children in a strip
over the conversation's composer, and every thread — open and settled — in a
right sidebar **tab** of its own (`bot_threads`). That tab had to be asked for:
the panel's home offered it as one of the things that can open here
(`panel-open-bot-threads`), and the tab bar above it carried it beside a file
viewer, a terminal or a browser page. So a bot's conversation looked exactly
like a person's, and its own history was one click in, behind a mode switch.

The person's mock review (2026-11-29) settled the design for a bot's context:

> **No tabs.** The operational view is simply what the pane shows — no tab bar
> at all.
>
> **Gear icon at the pane's top right.** Pressing it switches the pane content
> to bot settings; a way back returns to the operational view.
>
> Running bot threads inline at the top of the pane … Automations section below
> the threads … "All threads →" archive entry at the bottom.

with "Side chats section does not appear in bot context. In ordinary
(non-bot) chats the sidepane keeps its current behavior", and "The old 'Bot
threads' mode-switch button goes away".

## Decision

1. **A bot's conversation has a pane of its own; every other chat keeps the
   panel it had.** `screens/panel/init` asks `screens/panel/bot_info`'s
   `context(chat)` whether the chat showing belongs to a bot — its own
   conversation, or a thread a bot started (both rows carry the bot's `bot`
   id, ADR 0009). Where it does, and no tab is open, the pane shows
   `BotInfo.Pane` in the panel home's place. Nothing else about the panel
   changes: a bot's pane opens the same tabs (a browser page, a terminal, its
   files), and a tab in front still covers the pane.

2. **No tab bar until a tab is open.** The strip above the pane's content is
   built as it always was, but in a bot's context it is hidden while the
   conversation has no tabs: the operational view is not one of several tabs,
   it is what the pane is. With a tab open the strip is back, because that is
   the only way to close it or get back — the mode switch the person rejected
   was between two *views of the same thing*, never between the pane and a real
   tab.

3. **The operational view is read top to bottom, as the mock draws it.**
   Who the bot is (its avatar, name, a `bot` badge, its `@handle`, the device
   it runs on, and the state dot of its conversation — the chat row's own
   reading), then its tools as icons alone (browser, terminal, files) with the
   provider its turns run on at the row's end. Under that: **Running** (its
   open threads, newest first — newest *created*, the archive's own order, not
   last-activity order — each with a status glyph, title, how long ago it
   moved and a state badge; a click opens the child's chat as the archive's
   rows do), **Automations** (an empty state until the engine's automations
   land — issue #31 — so the layout arrives once and says what would be there
   rather than vanishing), and the **All threads** row with every thread it
   ever started counted, which opens the panel's archive tab.

   *(Amended, issue #84: the row's end is the bot's tools — browser, terminal,
   files — and nothing else. The provider its turns run on is no longer
   spelled there: the settings' Model group says it, and a narrow pane's best
   corner belongs to what the person opens. The parts below read as cards of
   the settings pages' own kind — an edge, a title (or the row's own line)
   over a hairline, the content inside it — rather than rows on one plane:
   **Running**, **Automations** and the **All threads** row each in theirs.)*

4. **The gear swaps the same pane, it does not open another surface.** The
   pane's view is `"ops"` or `"settings"`, kept per conversation outside the
   view (so a reload, a template swapped in, or the panel built again finds it
   as it was). The settings view is a vertical stack of collapsible groups —
   profile (name, handle, device, where its instructions live), model (its
   binding: agent, model, effort, and a note that a model per purpose arrives
   with the per-purpose registry, issue #33), MCP servers (what the account
   has, each with its state), skills (the agent's own list for this
   conversation, read once through `chat.invocations`), memory (`MEMORY.md` and
   the `memory/` topics), and automations. A back control at its top and the
   gear itself both return to the operational view.

5. **Narrow first.** Every group is a full-width row and every value wraps
   under its name; nothing in the pane lays out side by side beyond a row's own
   name-and-value pair, which fades rather than pushes. No horizontal scroll at
   300 px, the panel's least width.

6. **The old entry is gone.** The panel home no longer offers the archive as
   one of its choices (`has_threads`, `panel-open-bot-threads`), and the
   `panel.empty.bot_threads` row is gone with it. The archive itself stays:
   it is what the **All threads** row opens, and what lists settled threads
   beside the running ones — but it is entered from the bot's pane, never from
   a mode switch.

   *(Amended, issue #164: the archive is the pane's own nested view now, a
   back row over the same list, rather than a tab the pane opens —
   [ADR 0036](0036-the-archive-nests-in-the-bot-pane.md).)*

7. **The threads are still read on a change, never on a clock.** The pane reads
   through `account/bot_threads` (`follow(chat, stamp)`, the same stamp the
   archive and the strip use), so the pane, the strip and the archive ask once
   for the same change and a settled child moves all three.

## Consequences

- A bot's conversation has no home of the panel's to fall back to; that is the
  point: what a bot has to say about itself is the pane. A side chat's strip
  and the "open here" choices stay where they are for people's chats.
- The pane holds no state the store does not: its view and its groups' folds
  are the only things kept here, and only to survive a reload. Its skills
  answer is kept the same way and for the same reason: read once per
  conversation through `chat.invocations`, it stands as read rather than
  asking again — a bot whose skills change during the session shows the list it
  was given until the next reload. (A list a click could refresh would be the
  alternative; nothing in the pane's shape needs one yet.)
- Automations and the per-purpose model registry are stated in the pane before
  they exist (an empty state, and a note) so that landing them is a fill-in
  rather than a redesign.
- The v2 template replaces `screens/panel/init`, so its copy got the same
  change and `.base.json` was re-recorded
  (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`).
- Not in this change, deliberately: the visual design beyond what the panel's
  own rows and badges give (no new chrome), an automations engine or its
  editor, per-purpose model selection, and any change to the left sidebar's
  bots' section (ADR 0009, issue #22).
