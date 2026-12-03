# 0050 — A done check steps aside while the unread count shows

- Status: accepted
- Date: 2026-12-03
- Issue: #226
- Builds on: [ADR 0046](0046-a-rows-marks-end-at-its-trailing-inset-and-the-corner-is-held.md)
  (the held corner slot), [ADR 0047](0047-a-bot-trees-chat-row-archives-from-its-corner.md)
  (the corner every row of the tree keeps)

## Context

A row's corner says what the row has to say about itself at its end (ADR 0046):
a session row's state ring, dot or time, a bot chat row's state, and a bot's own
row's state ring. One of those states is `done` — the turn ended and nobody has
looked at it since — drawn as a green circled check. The engine clears it when
the chat is seen.

The unread count beside that corner says nearly the same thing: how many of the
chat's messages the person has not read. The two arrive together — a turn ends
unseen, its messages wait unread — so a chat row can show a purple count badge
and the green check side by side, the same news twice (user report, screenshot,
2026-12-03). At the row's narrow end it is the loudest pair of marks on the
sidebar.

## Decision

1. **While the unread count is showing, the done check is not drawn.** The check
   is the corner's `done` state alone: `SessionRow.Corner` suppresses it when
   the row's session has `unread > 0`, and a bot's own row suppresses its state
   ring's check under the same rule. A working spinner, a waiting ring, an
   input or approval glyph, and the time a corner shows at rest are untouched:
   those say something the unread count does not.

2. **The slot is still held.** The 16-point slot of a session row's corner and
   the bot's 14-point corner stay in the row, empty, exactly as they do for a
   row with no state (ADR 0046). The unread count, the row's words and the `+`
   beside a bot's corner stay where they were, and the archive that takes the
   corner under the pointer (ADR 0047) keeps the same slot. Order is unchanged:
   the unread count stands before the corner, the corner last.

3. **Nothing changes when there is nothing unread.** With `unread = 0` the
   check keeps its corner as it always has, so a chat whose turn ended while the
   person was reading it still says so where it is the only mark that can.

## Consequences

- `ds/session_row.luau`'s `M.Corner` reads the session's `unread` through its
  own `cur` when it decides whether to draw the standing mark; `ds/bot_row.luau`
  hands a chat row's corner its chat's unread count, and its bot-row `corner`
  presence answers `none` for a done conversation with unread messages.
- `fixture.umi_chat_done`, `fixture.umi_chat_all_read`,
  `fixture.umi_main_done_unread` and `fixture.umi_main_done_read`
  (`ui/shell_fixture.luau`) let `ui/tests/bot_tree.test.luau` read both sides:
  the check gone beside the count with the count, the row and the held slot
  unmoved (the archive takes the corner at the trailing inset), and the check
  drawn in that same slot once nothing is unread, on a chat's row and on a
  bot's own.
- `ARCHITECTURE.md`'s sidebar section says the check steps aside where the
  count already says it.

## Alternatives

- **Drop the unread count while the check shows.** The count is the engine's
  number on every device and is what the person clears by reading; the check is
  a state the engine also clears, but says less (not how many). The count is
  the one to keep.
- **Drop the whole corner while unread shows.** That would take the archive's
  hover slot with it: the archive would appear in a different place than on
  every other row, and the count would move as it came and went. The held,
  empty slot keeps one corner for every row of the sidebar.
- **Hide the check in every state, not only `done`.** A working spinner or an
  approval glyph says what the unread count cannot, so only the redundant pair
  is split.
