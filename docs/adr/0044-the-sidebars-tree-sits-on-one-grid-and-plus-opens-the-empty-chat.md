# 0044 — The sidebar's tree sits on one grid, and `+` opens the empty chat

- Status: accepted
- Date: 2026-12-03
- Issue: #212
- Revises: [ADR 0043](0043-the-sidebar-tree-is-chats-and-a-thread-is-never-a-row.md)
  decision 4 (`+` makes one more chat)

## Context

ADR 0043 gave the sidebar a bot tree of bots and their chats. Reading the tree
next to the person's session list showed three faults.

A chat's row drew its glyph and its words on top of the row rather than across
its middle: `SessionRow.Frame` hands a row's words a full-height column, and a
chat's words were a single line set at the column's top, so the title, the
unread numeral and the state icon sat eight to eleven points higher than the
same marks on any other row. The indent was also stated twice — a hard-coded
15 for the bots' trunk centre — so nothing said that a chat's step is the
session tree's own step.

A bot with no chat this device knows drew its row and nothing under it — which
is right — but nothing tested or stated it, so a future change could put an
empty branch under it again.

`+` called `NewBotChat` on every press. The RPC is idempotent only when the
caller names the chat's id, and the sidebar names none, so pressing it twice
made two chats with nothing said in either, and nothing in the list told them
apart.

## Decision

1. **One indent grid and one baseline.** A chat hangs one step in from its bot
   — the tree's 21-point gutter, which `ds/bot_row` now derives from
   `SessionRow.SLOT / 2` and the elbow instead of a second literal — and its
   glyph and words stand where a session row's under a project stand. Every
   row's words, its glyph, its unread count and its state icon are centred on
   the row's own middle: a row's words are a block that fills the row's height
   and centres its line, never a line left at its top.

2. **A bot with no chat is its row alone.** No chat row, no branch and no line
   under it, no empty state and no fold. The row keeps its `+` and its own
   marks; the chats it has elsewhere arrive as rows when they reach this
   device.

3. **`+` opens the bot's empty chat instead of making another.** The host gives
   every chat row an `empty` flag — nothing has been said in it, its row has no
   `lastMessageAt` — and the sidebar keeps each bot chat's flag. Pressing `+`
   opens the newest such chat if there is one; only when no chat of the bot is
   empty does it call `NewBotChat`. A chat with a message counts as used. While
   a chat is being made, a further press opens nothing: its row is not here
   yet, so a second `NewBotChat` would make a second empty chat.

## Consequences

- `ds/bot_row`'s `BotRow` and its chat rows both centre their words in the
  row; `BOT_TRUNK` is the row slot's centre, not a literal.
- The shell's `new_bot_chat` reads `empty` off the bot's chats (from
  `apps/zgx/src/sessions.rs`'s top rows) and opens the chat it finds.
- `fixture.bot_tree_shapes` gives the sidebar a bot with no chat, one with a
  chat and one with several; `fixture.bot_chat_used` marks a `+`-made chat as
  used, so both sides of the `+` rule are covered in `ui/tests/bot_tree.test`.
- Nothing about `NewBotChat` itself changes: a caller that wants one chat per
  press still names the id.

## Alternatives

- **Make `NewBotChat` idempotent for a bot's newest empty chat.** The engine
  would decide what the person meant, across devices and races, and would have
  to scan chats on every press; the sidebar already has the list.
- **Disable `+` while a bot has an empty chat.** It would take away the way to
  open that chat from the bot's row, which is what the person pressed for.
- **Hide empty chats from the tree.** They are chats the person made; the row
  is where they are opened again.
