# 0055 — A bot's marks stand inside its held corner slot, the last of them at the `+`

- Status: accepted
- Date: 2026-12-04
- Issue: #280
- Revises: [ADR 0046](0046-a-rows-marks-end-at-its-trailing-inset-and-the-corner-is-held.md)
  decision 2 (where a bot's corner slot stands in its row), and
  [ADR 0051](0051-a-bot-rows-state-is-its-corner-glyph-alone.md) decision 2
  (the corner standing just inside the `+`, after the counts)
- Builds on: [ADR 0053](0053-background-work-wears-its-own-mark.md) (the mark
  of a bot's running threads)

## Context

ADR 0046 gave a bot's row a corner slot of the ring's own 14 points, held
whether or not the bot has a state, standing "just inside the `+` that ends the
row". Held empty, that slot stood *between* the marks a bot puts at its end and
the `+`: a bot counting three running threads and resting drew the background's
glyph and its numeral, and then 26 points of nothing before the `+` — the empty
slot's 14 and the two small gaps on either side of it — where a bot with a
state drew the count 6 points from the ring, which stood 6 from the `+`. The
room right of the count was twice the gap between any two of the row's marks
(issue #280). A bot's unread count had the same room right of it whenever its
corner stood empty; the issue named the count of running threads because a bot
with neither read evenly.

The slot cannot simply be given up: #222's other half is that the `+` does not
move as the state comes and goes, and a bot's row cannot spend a session
corner's 16 points (#104, ADR 0046). Held, the slot must stand somewhere at the
row's end; the question is which side of the marks it stands on.

## Decision

**A bot's corner slot is the first of the marks at its row's end, and the
marks stand inside it.** The row's end is the 14-point slot, then each mark the
row has — where the bot runs, how many messages wait unread, how many threads
run — a small gap apart, and then the `+`, whose box stands flush against the
last mark that shows. The slot is held whether or not there is a state, so a
state coming and going still moves neither the words, nor the counts, nor the
`+` (ADR 0046 decision 2).

The row's end spends the width it did: the line's trailing 8, the slot's 14,
and the `+`'s 22, and the 6-point gaps are no more numerous than before — the
corner stood one gap from the count beside it and stands one gap from the count
beside it still, only from the other side of itself. The `+` stands flush
against the mark that shows, as the corner stood flush against it before, so a
row with no marks keeps the corner flush against the `+`, as it was.

## Consequences

- `ds/bot_row`'s `BotRow` builds its row's end as the slot, then a group of the
  row's marks with `$zeron.space.tight` between them, then the `+` with no gap
  of its own. The last mark that shows ends the marks' group at the `+`'s box,
  and the room left beside the `+`'s glyph is the button's own 4-point inset,
  as it was between the corner and the `+`.
- A bot's state is no longer the mark nearest the `+`; its counts are, and the
  counts are what stays put. They keep their place — and so does the `+` — as
  the state comes and goes, and the slot is the mark that moves: its right edge
  stands at the count's left edge less the 6-point gap while a count shows, and
  at the `+`'s box when none does. A bot that starts running something takes its
  corner's glyph, and the state's name with it, inward by the count's width and
  that gap. The trade is the one the held slot makes: what ADR 0046's corner
  used to keep is now the counts'. A row with a count and a state reads state,
  count, `+` where it read count, state, `+`.
- A compact row (`compact = true`: no `+` and no where-it-runs mark) reads the
  same way round — its corner first, then its counts, ending at the line's
  trailing pad. Nothing there held a gap open, so only the order moved.
- A chat row under a bot is unchanged: its corner is the row's last box at the
  trailing pad (ADR 0046 decision 1), and its unread count and running threads
  stand before it.
- `fixture.sora_resting_threads` (`ui/shell_fixture.luau`) puts Sora's three
  running threads on a row whose corner is empty, and
  `ui/tests/bot_tree.test.luau` reads the count's box meeting the `+`'s box at
  rest and at work, and the unread count's meeting it too.

## Alternatives

- **Hold the slot and let the mark beside the `+` be whichever one shows,
  moving it 28 points as a state appears.** The `+` stays where it is and
  nothing stands empty, but the count jumps under the reader's eye every time
  the bot's conversation starts or stops working — the fault #222 fixed, moved
  to another mark.
- **Give the `+` a gap of its own after the marks.** Then every row with a mark
  spends 6 points more at its end, and the name at the sidebar's narrowest
  loses them (#104); the width the corner and the `+` shared pays for it
  instead.
- **Keep the marks before the slot and fill an empty slot with a mark.** A
  resting state's glyph in it says nothing — the noise #249 took out — and a
  waiting row would draw the background's own glyph twice.
- **Give a bot's row a session corner's 16 points and let the state end it.**
  Two points past what #104 leaves the name (ADR 0046's alternatives), and the
  `+` would no longer be the row's last box (ADR 0051).
