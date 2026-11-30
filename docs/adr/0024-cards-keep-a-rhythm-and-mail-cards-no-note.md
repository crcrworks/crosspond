# ADR 0024: Cards keep a rhythm, and a mail card carries no note

- Status: Accepted
- Date: 2026-11-30
- Issue: #81
- Amended by: [0026](0026-routine-machinery-folds-backstage.md) — mail folds to
  a backstage row (opened for this card), and a wake takes its own row instead
  of none; the 16/8 rhythm itself is unchanged (issue #57).

## Context

ADR 0021 made a bot's turn a speaker card. Two things about it read wrong in
the shipping app (screenshots in chat, 2026-11-30):

- **Spacing was accidental.** `ds/transcript` gave every row of a turn already
  opened a 0pt top gap, and every row that opened a turn 16pt. For text rows
  that reads as "one reply goes on"; for a bounded, bordered card it does not,
  and on `origin/main` the gaps between cards came out as three unrelated
  numbers. A `[message from Pond]` card stood **8pt** above the answer it
  brought (same turn) — not by a rule, but because the bot-mail row wrapped its
  card in a column whose `gap = "$space.2"` still applied: a phantom 8pt under
  every settled mail card, with no waiting line to fill it. Two cards where
  neither was mail **touched at 0pt** (in the fixture, Ada's answer and the
  answer posted back by Umi, one turn): the turn's "this continues" gap meeting
  a card that is not a paragraph. And a card that opened its turn stood
  **16pt** down. So cards sat glued in one pair, 8 apart in another and 16 in a
  third, with nothing hierarchical about it.
- **The note repeated the header.** Ordinary mail drew `wrote here` /
  `replied here` beside the sender's name. The card's header already says whose
  card it is; the note said nothing the reader didn't have.

## Decision

1. **One rhythm, card-sized.** A card that goes on in a turn already opened
   keeps `CONTINUATION_GAP` (8) above it; a card that opens a turn keeps
   `TURN_GAP` (16); rows that are not speaker cards (a reply's continued parts)
   still go on from each other at 0. So consecutive speaker cards always have a
   visible, deterministic separation, and the same turn reads as tighter than a
   new one. A `role = "automation"` row is a card of its own
   (`ds/automation_card`) and is left as it was — this ADR is about the speech
   of bots, and no bot conversation is known to carry one.
   The rule lives in `ui/ds/transcript.luau` (`pt()`), and only applies where
   rows carry `turn` — a bot's conversation.
2. **The card's own row gap is the separation.** The bot-mail row no longer
   carries a column `gap`: the waiting line brings its own top room, so a card's
   row gap is the whole space between two cards (no phantom gap under a settled
   mail card).
3. **A mail card's header is its whole attribution.** `[message from X]` and
   `[reply from X]` draw the sender's avatar and name and no note; the locale
   keys `ds.bot_message.wrote` / `.replied` are gone. The note slot is kept for
   what the header can't say: a mention answer named by `@handle`
   (`answering @handle`), and its unnamed fallback.

The speaker card stays the bot's own: left-aligned, never the person's bubble
(ADR 0021), and machine notices stay seams of their own.

## Consequences

- A bot conversation now has two deliberate gaps (8 inside a turn, 16 across),
  measured by `ui/tests/bot_speaker_card.test.luau` on
  `ui/bot_conversation_fixture.luau`, which covers mail → same-turn answer, a
  following turn, and an answer posted back by a named bot.
- Anything that relied on the mail note for words is gone; the header carries
  the attribution.
- A locale translation of `wrote here` / `replied here` is no longer shipped;
  the keys are removed from `en.json`, `zh-Hans.json` and the generated
  `ui/ds/locale_en.luau`.
