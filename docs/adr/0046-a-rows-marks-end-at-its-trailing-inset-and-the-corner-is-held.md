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
rounded edge and read as cut off, and the bot's `+` ended 6 points in at rest
and 20 while the bot worked.

The spinner was also drawn with `ui.show`, so a chat had no room for it while it
was at rest: the unread count beside it jumped 18 points left (the 12-point
icon and the 6-point `$zeron.space.tight`) the moment the chat started working
and back when it stopped. The bot's own corner had the same fault in the other
direction — 0 points wide at rest, 14 while working — so the `+` beside it
slid 14 points left every time the bot's conversation changed state.

## Decision

1. **Every row of the tree ends at the same trailing inset.** A bot's row and
   the chats under it hand their words the line's own `pr` (`space.2`, 8), and
   the mark that ends a row ends there too: the `+` that closes a bot's row and
   a chat's state slot both finish at those 8 points, where a session row's
   corner slot finishes, never on the row's rounded edge. A row's other marks
   stand before that line rather than on the edge: a chat's unread count 6
   points before its state slot, a bot's own corner inside its `+`.

2. **A row's state stands in the row's corner slot, and the slot is held.** A
   chat's slot is the 16 points every session row keeps at its end
   (`SessionRow.Corner`), and the state drawn in it is the corner's own mark
   (`SessionRow.state`: the 14-point ring, or the dot, under the state's name
   as its label and tooltip). The bot's own corner is the ring's 14 points in
   a slot of its own just inside the `+` that ends the row: a bot's row cannot
   spend the 16, because at the sidebar's narrowest the identity is already at
   the width it can keep and the name would fade away (issue #104). A row with
   no state keeps its slot, empty, as `ds/session_row`'s corner keeps an empty
   one. A spinner appearing or vanishing moves nothing beside it: not the
   words, not the unread count, not the `+`.
   empty, as `ds/session_row`'s corner keeps an empty one. A spinner appearing
   or vanishing moves nothing beside it: not the words, not the unread count,
   not the `+`.

## Consequences

- `ds/bot_row`'s `BotRow` and its chat rows pad their words by the line's `pr`.
  The bot's corner is its 14-point slot at rest and at work, in a row of its
  own just inside the `+`; with the `+` last, its box finishes at the pad and
  does not move at all as the bot's conversation starts or stops working. The
  corner's right edge is then 22 points in, where a chat's unread count ends.
- The chat's spinner is the corner's mark, not a bare icon: a working chat's
  ring is 14 points (it was 12), and it carries its state's name, so a reader
  hears "Working" in the chat's row as in any other.
- `fixture.umi_chat_working`, `fixture.umi_main_working` and
  `fixture.umi_main_resting` (`ui/shell_fixture.luau`) let
  `ui/tests/bot_tree.test.luau` read the spinner on a chat's row and on the
  bot's own row: a chat's slot and that row's `+` both ending at the pad, the
  slot on the row's middle, the unread count where it was, and the `+` where it
  was. The bot's
  row keeps the slot's id (`#bot-corner-<bot>`), so a test can read the empty
  slot as well as the ring.
- `apps/zgx/tests/bot_rows.rs`'s narrowest-sidebar test (`issue #104`) is what
  sets the bot's corner at 14: the row's end may give back the gap the `+` and
  the corner shared, and no more, or the name at 226 points is gone. The order
  of the `+` and the corner does not change that: the row's end spends the same
  8 + 14 + 22 either way.

## Alternatives

- **Pad the rows and leave the spinner as a shown/hidden icon.** The rows gain
  the pad, but a state still has no slot of its own to stand in, and the bot's
  own corner still goes from nothing to a ring and moves the `+` beside it.
- **Keep the `+` before the corner, as it stood.** Then the `+`'s box ends 22
  points in and the spinner lines up with the bot's own corner, not with the
  `+` that issue #222 named as the row's trailing mark.
- **Widen `pr` on a working chat only.** The pad would follow the state, so the
  unread count would still move as the ring comes and goes.
- **Give the bot's row the session corner's 16 points too.** It is the tidier
  number, and it costs 2 points at the row's end — which is the difference
  between a bot's name at the sidebar's narrowest and no name at all.
- **Give a chat a time in its corner, as a session row does.** A chat's last
  activity is a session row's reading of a conversation; a bot's chats say how
  they are doing, and nothing in the sidebar yet shows when a chat last spoke.
