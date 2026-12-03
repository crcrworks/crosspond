# 0051 — A bot row's state is its corner's glyph alone, and the `+` ends the row

- Status: accepted
- Date: 2026-12-03
- Issue: #249
- Amended by: [0053](0053-background-work-wears-its-own-mark.md) — the
  waiting ring it lists is now the background's layered mark
- Builds on: [ADR 0046](0046-a-rows-marks-end-at-its-trailing-inset-and-the-corner-is-held.md)
  (the held corner and the one trailing inset), [ADR 0050](0050-a-done-check-steps-aside-while-the-unread-count-shows.md)
  (the corner's state, and the count that steps it aside)

## Context

A bot's row in the sidebar carries its state twice: the 14-point corner draws
it as a glyph — a spinner ring while working, a circled check when done, a dot
when it waits on the person — and a text pill just before the `+` says the same
thing again in words (`Working`, `Input`, `Done`). The pill was normalized with
the row's other trailing marks in ADR 0046, so it sits at the trailing inset in
the same cluster as the running-threads pill, the unread count and the corner.

Two costs come with the words. The glyph and the pill move together, so the
cluster's width changes with the state on every turn — a row's `+` slides left
and right as a bot starts and stops working. And the words take the width the
bot's name and `@handle` need at the sidebar's narrow end, where a long name is
already fading before the handle (issue #104). A window full of bot rows reads
as a column of pills repeating what the corner says once (screenshot,
2026-12-03).

## Decision

1. **A bot's row carries no status word.** Its state is its corner's glyph
   alone: the working ring, the done check, the input and approval dots, the
   failed mark and the waiting ring. `ds/bot_row.luau` draws no state badge, and
   the `tone`/`state_badge` pair it needed goes with it; the row's other marks
   keep their tones.

   The state is still *said*, not only drawn: the corner takes the state's name
   as its label and tooltip — `status.KINDS[kind].long`, as `SessionRow.state`
   does — so a reader that cannot see the ring or the check hears `Working`,
   `Awaiting Input`, `Completed` from the corner, where the pill used to be
   read. The name moves with the glyph (the kind is read when it is drawn), and
   a corner with no state — idle, or a done check that stepped aside under
   ADR 0050 — has no name to give.

2. **The `+` is the row's last box, always.** It already ended the row at the
   line's trailing pad (ADR 0046); with the pill gone it is the last box in
   every state, so it stands in the same place whether the corner is empty, a
   ring is turning, a count is showing or threads are running. Nothing between
   the identity and the `+` reorders: the unread count, the running-threads
   pill and the corner keep their order, the corner just inside the `+`.

3. **The corner is still the one state surface, and still held.** A row with no
   state holds the 14-point slot empty (ADR 0046), a done check steps aside
   while the unread count shows (ADR 0050), and the archive under the pointer
   still takes that slot (ADR 0047). Only the words beside it are gone.

That the same glyph-only reading applies to a bot's *chat* rows already holds:
those rows have never carried a status word — their corner's glyph and the
unread count are what they say.

## Consequences

- `ds/bot_row.luau` no longer requires `ds/badge` for its state, and its corner's
  comment says the glyph is the row's one word on state. The corner carries the
  state's name as its `label` and `tooltip`, so removing the pill takes no
  state away from a reader who cannot see the glyph (`StatusIcon`'s icon is
  `aria_hidden`).
- `apps/zgx/tests/bot_rows.rs` reads the state at the corner now — the ring's
  shader under `#bot-corner-<id>` while working, the glyph's `img` role once it
  asks — and its `role:group` name (`Working`, `Awaiting Input`, `Completed`)
  instead of looking for a badge's text, and
  `apps/zgx/ui/tests/bot_tree.test.luau` pins both halves of the issue: no
  status word in the bot's tree in any state, the corner's own name following
  the state (and absent where the check steps aside), and the `+`'s box ending
  at the line's trailing pad whatever the row has to say (idle, working, done
  and unread, done and read).
- `ARCHITECTURE.md`'s sidebar section says a bot's row shows its conversation's
  state at its corner and that the `+` is the row's last box.

## Alternatives

- **Keep the words and drop the glyph.** The corner is the mark every row of
  the sidebar shares (ADR 0046) and the one the archive takes under the pointer
  (ADR 0047); a word at the trailing edge would take that slot and would still
  change the row's width with every turn.
- **Keep both, and let the `+` sit before them.** The pill is what moves the
  `+`; putting the `+` earlier only moves the sliding to a different mark, and
  the words' width remains at the row's narrow end.
- **Show the words only on the wide sidebar.** Two readings of one row, and
  the state would change shape as the sidebar is dragged, which is what
  ADR 0046's held slots exist to prevent.
