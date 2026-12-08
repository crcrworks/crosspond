# ADR 0026: Routine machinery folds backstage, and what needs a person stays open

- Status: Accepted
- Date: 2026-11-30
- Issue: #57
- Amends: [ADR 0021](0021-a-bots-conversation-is-speakers-drawn-as-cards.md), [ADR 0024](0024-cards-keep-a-rhythm-and-mail-cards-no-note.md)
- Superseded in part: decision 4 (mail is backstage) by
  [ADR 0029](0029-bot-mail-reads-as-a-speaker-card.md) — mail is the sender's
  speech, drawn as their card on the page (issue #112)

## Context

ADR 0021 gave a bot's own conversation its speakers: the bot's reply is a
speaker card, mail from another bot is that bot's card, and the machinery that
wakes the bot (`[result for …]`, `[mention]`, `[owed]`, `[undelivered to …]`,
`[automation: …]`) is a quiet `role = "notice"` seam carrying the label's
fields. ADR 0024 then gave the cards a rhythm.

On a bot that does real work, most of a day's transcript is that machinery.
Observed on the shipping app:

- **Mail is full-height speech.** A two-word answer from another bot takes a
  whole speaker card — header, border, body — as large as the reply it brought.
  A run of `[message from Pond]` / `[reply from Pond]` pushes the bot's own
  words apart, and there is nothing to fold: the card is the fold.
- **The wake takes room and says nothing.** Crosspond's wake of settled
  children (`delegation::wake_notice`) was `role = "wake"` with
  `ROW_ESTIMATE.height = 0`: a row in the list (a turn boundary, a gap) that the
  reader never sees. What it carried — which tasks came back, and how they
  ended — was only in the body the agent read.
- **The seam dropped the only thing worth opening.** A notice's body (the
  result block, the thread's title and what it did) was thrown away in
  `message_in`; the row said `[result for the parser]` and nothing could be
  opened to see why. An automation firing ten times a day drew ten identical
  seams.
- **Nothing was louder when it mattered.** A thread that *failed* and a
  message that *never landed* looked exactly like a thread that finished
  cleanly.

## Decision

1. **One kind of row, two states: folded and open.** `ui/ds/backstage.luau`
   (class `message message-backstage`) draws every routine event — a notice, a
   wake, mail from another bot — as one compact row: a glyph for what it is, the
   summary that names it (the thread's title, `Pond wrote here`, the automation's
   name, the task that came back and how it ended), a count when it stands for a
   run, and the time. It opens on a click to what the bot was given to read
   (`detail`, a `role = "notice"`/`wake` row's kept body), or — for mail — to
   the sender's speaker card, whole. So the machinery is still a row of its own
   (never the person's bubble, never the bot's speech) and its words are still
   available, one click down instead of always on the page.
   A *finished thread's* result is the one row that opens elsewhere: its action
   reads `Open thread` and opens the thread's child chat in the sidepane, as a
   thread chip's click does, so the outcome is read where the work is rather
   than in the result body the bot was given. The engine says which chat, off
   its own `<result … chat="…">` block (`bot_thread::result_chat`, never parsed
   out of the words); a result Crosspond didn't write names no chat, so the row
   says what it knows and opens nothing (an automation keeps its fold).
   A thread's row never unfolds, and a run of a thread's results (a wake, a
   coalesced history) never unfolds either (issue #434): what sits under one is
   Crosspond's own prompt to the bot around the child's result, which no person
   reads, and the thread is where it is read. So a row that needs the person is
   marked and says so in its own words (`Needs you`), and does not expand
   itself; the machinery whose body a person does read (a decline's reason, a
   bot's open question) keeps its fold.
2. **What needs a person never folds away unseen.** The engine marks it:
   `chat.rs`'s `notice_row`/`wake_row` set `attention = true` for a message that
   did not land, a thread whose `<result … status="failed">` (read by
   `bot_thread::result_status`, never parsed out of the words) says it failed,
   and a wake that carries a failed task or a child's question. An `attention`
   row draws in the warning ink with `Needs you` beside it and starts **open**
   (until the reader closes it) — open for the machinery's own body, and for no
   row at all where the body is a thread's prompt (issue #434). A routine row
   starts folded.
3. **A run of one producer's events is one row.** `chat.rs`'s
   `coalesce_backstage` folds consecutive backstage rows of the same `group`
   (`result:<about>`, `automation:<name>`, `mail:<from>`, `delegation`, …) into
   the first row's id — so nothing remounts and the scroll doesn't jump — with
   the newest event's fields (its words, its time), a count, and every event kept
   in `events`, in order, for the reader who opens it. Folding happens after
   `one_row_per_id` in `publish_messages`, before the list is drawn.
4. **Mail is backstage too.** A `[message from X]` / `[reply from X]` row keeps
   its `speaker` (`kind = "bot"`, the name; issue #55) and gains `backstage`,
   `detail` and `group = "mail:<name>"`. It is drawn by `ds/backstage`, not by
   `ds/speaker_card` — the card comes back when the reader opens the row. Mail
   keeps opening its turn (the reply after it is a card 8 under it): the row is
   the turn's opener, as the card was.
5. **A wake is a real row now.** `wake_row` carries `notice = {kind =
   "results"|"question", tasks = [{id, title, chat, status}], open}`, the body
   as `detail`, `group = "delegation"` and `attention` as above; the transcript
   draws it with `ds/backstage` and keeps the working line under it while the
   turn starts. `ROW_ESTIMATE.wake` is the row's own height, not 0.
6. **The rhythm is unchanged.** Backstage rows take the gaps ADR 0024 set: a
   row that opens a turn sits 16 under the one before, a reply that goes on in
   that turn 8. A folded mail row is not speech, so the `speech()` shortcut that
   used to give mail its own card gap no longer applies to it; a wake no longer
   takes 0.

## Consequences

- A bot's conversation is the bot's words, and the machinery is a quiet ledger
  under each turn: one line per event, or per run, opened for detail.
- Nothing the engine wrote is thrown away: result bodies, wake bodies and mail
  words stay on the row (`detail`) and can be read without asking the engine
  again.
- A failed thread, an undelivered message and a child's question are visible at
  a glance, in the app's warning ink, without opening anything.
- `ds/transcript` no longer draws notices itself: `notice_words`,
  `notice_icon` and `notice_row` moved into `ds/backstage`, which owns the
  `ds.backstage.*` catalog (show/hide, needs you, counts, task states).
- The engine decides what needs attention, the UI never guesses it from text:
  `bot_thread::result_status` reads the status attribute Crosspond itself
  writes, and an unknown or absent status is routine.
- Fixtures and tests follow:
  `ui/bot_conversation_fixture.luau` carries a routine result, two mails, a
  wake and a failed result (open); `ui/tests/bot_speaker_card.test.luau` covers
  folding, opening, the escalation and the rhythm. `chat.rs` covers the row
  fields, the coalescing and the attention rules.
