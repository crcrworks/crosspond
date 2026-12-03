# 0046 — A row's marks end at its trailing inset, and its corner slot is held

- Status: accepted
- Date: 2026-12-03
- Issue: #222
- Revises: [ADR 0044](0044-the-sidebars-tree-sits-on-one-grid-and-plus-opens-the-empty-chat.md)
  decision 1 (the grid and baseline every row sits on)

## Context

ADR 0044 gave the tree one indent grid and one baseline: every row's words, its
glyph, its unread count and its state icon centre on the row's own middle.
Where those marks *end* was never stated, and the rows disagreed.

`ds/session_row`'s line gives a session row a trailing pad — `pr` is the theme's
`space.2`, 8 points — and keeps a 16-point corner there for what a row has to
say about itself at its end: a state ring, a dot, a time. `ds/bot_row` drew
neither. A bot's row and the chats under it ran to the row's last point, so a
chat's state spinner was a bare 12-point icon whose right side met the row's
rounded edge and read as cut off, and the bot's `+` stood on that edge too.

The spinner was also drawn with `ui.show`, so a chat had no room for it while it
was at rest: the unread count beside it jumped 12 points left the moment the
chat started working and back when it stopped. The bot's own corner had the same
fault in the other direction — 0 points wide at rest, 14 while working — so the
`+` beside it moved every time the bot's conversation changed state.

## Decision

1. **Every row of the tree ends at the same trailing inset.** A bot's row and
   the chats under it hand their words the line's own `pr` (`space.2`, 8), so
   the last mark on any row — a state, an unread count, the bot's `+` — ends
   where a session row's corner does, never on the row's rounded edge.

2. **A row's state stands in the row's corner slot, and the slot is held.** The
   slot is the 16 points every row keeps at its end (`SessionRow.Corner`), and
   the state drawn in it is the corner's own mark (`SessionRow.state`: the
   14-point ring, or the dot, under the state's name as its label and tooltip).
   A row with no state keeps the slot, empty, as `ds/session_row`'s corner keeps
   an empty one. A spinner appearing or vanishing moves nothing beside it: not
   the words, not the unread count, not the `+`.

## Consequences

- `ds/bot_row`'s `BotRow` and its chat rows pad their words by the line's `pr`;
  the bot's corner is a 16-point slot at rest and at work, and the `+` before it
  no longer shifts when the bot's conversation starts or stops working.
- The chat's spinner is the corner's mark, not a bare icon: a working chat's
  ring is 14 points (it was 12), and it carries its state's name, so a reader
  hears "Working" in the chat's row as in any other.
- `fixture.umi_chat_working`, `fixture.umi_main_working` and
  `fixture.umi_main_resting` (`ui/shell_fixture.luau`) let
  `ui/tests/bot_tree.test.luau` read the spinner on a chat's row and on the
  bot's own row: the corner's 16-point box at the row's trailing inset and on
  its middle, the unread count where it was, and the `+` where it was.

## Alternatives

- **Pad the rows and leave the spinner as a shown/hidden icon.** No layout shift
  still needs the space reserved while nothing is drawn, and a state would go on
  being a mark of its own kind rather than the corner every other row already
  wears.
- **Reserve the room with a wider `pr` on a working row.** The pad would then
  follow the state, and it would still be the row's edge rather than the corner
  slot that a session row's marks line up with.
- **Give a chat a time in its corner, as a session row does.** A chat's last
  activity is a session row's reading of a conversation; a bot's chats say how
  they are doing, and nothing in the sidebar yet shows when a chat last spoke.
