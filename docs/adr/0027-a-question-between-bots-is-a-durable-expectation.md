# ADR 0027: A question between bots is a durable expectation, not a hope

- Status: Accepted (implemented: `ReplyExpectation`, `reply-expectations.json`,
  `expectsReply`/`expectationId`, `DeclineReply`, `CancelReply`,
  `ListReplyExpectations`, the `[declined by …]` label, and the waiting rows)
- Date: 2026-12-01
- Issue: #79
- Builds on: [ADR 0008](0008-bot-to-bot-mail.md),
  [ADR 0021](0021-a-bots-conversation-is-speakers-drawn-as-cards.md),
  [ADR 0026](0026-routine-machinery-folds-backstage.md)
- Superseded in part: decision 6's `[reply from …]` ending, by
  [ADR 0029](0029-bot-mail-reads-as-a-speaker-card.md) — the answer is the
  answering bot's speaker card on the page, not a backstage row (issue #112)

## Context

Bot-to-bot mail is durable for **delivery** (ADR 0008): the turn queue writes a
row before anything acts, defers a busy chat, retries, and reports
`[undelivered to …]` rather than dropping silently. It says nothing about a
**reply**, though, and that is the half people actually watch.

Three things follow from the gap:

- **Silence is ambiguous.** Nothing remembers that a message wanted an answer,
  so "still thinking", "decided not to answer" and "the reply path is stuck"
  all look identical from the sender's side. A bot cannot tell the person which
  one it is, and a person cannot either.
- **Nothing correlates an answer to its question.** `reply: true` says "this is
  a reply", not "this is the reply to *that*". A bot that asked twice got two
  loose answers and a guess.
- **The manual commitment ledger cannot be the backbone.** A commitment (ADR
  0018) is a bot's own note about its own obligation, written when the bot
  remembers to write it. An expectation is a property of the *mail*: it exists
  because a message was sent, whether or not any model mentions it — the same
  reason the turn queue is not a memory, and the same reason `[undelivered]` is
  not a promise.

## Decision

1. **An expectation is a row, written by the send.** `expectsReply: true` on
   `MessageBot` writes a `zeron_proto::ReplyExpectation` (`crates/proto/src/
   reply_expectation.rs`) — the two bots and their conversations, the message
   turn it belongs to, a one-line subject and the question's words, a status, a
   `check_at`, how it closed, and its wake count — into a device-local
   `reply-expectations.json` beside `bot-turns.json`
   (`crates/engine/src/reply_expectations.rs`, atomic writes, closed rows pruned
   to the recent 2000). The message turn carries the expectation's id, so the
   pair is correlated in both directions. Opt-in: loose FYI mail obliges nobody.

2. **The recipient is told how to close it, in machinery, not prose.**
   The hand-over appends a `[reply requested: <id>]` block *after* the body has
   been quoted, so text another model wrote can never forge it (the same
   guarantee as the label). The block names the id, both tools
   (`message_bot` with `reply: true, expectation_id`, and `decline_reply`), and
   the rule: **silence is not a decline**.

3. **Closing is exactly once, and only by the pair.** A reply closes the wait by
   `expectationId` — validated as a question from that sender's conversation to
   this one — or, without an id, the *one* open wait between the two
   conversations (two is ambiguous, and guessing would close the wrong one).
   `DeclineReply` closes it as `declined` and queues one `[declined by …]` turn
   in the asking bot's conversation; `CancelReply` lets the *sender* close its
   own wait as `cancelled` (the recipient is not told: nothing was owed to it).
   A second close changes nothing and says so.

4. **Undeliverable mail closes its wait.** When the turn queue gives up on a
   message, the expectation it carried becomes `undeliverable` — a question
   nobody was ever asked is not left pending for a watchdog to raise.

5. **One watchdog, one `[owed]` turn per window.** A pending wait past its
   `check_at` enqueues an `[owed]` turn onto the asking bot's durable turn queue
   and moves `check_at` out by a recheck window (30 min), counting the wake —
   so a quiet question is raised once per window, not once per tick. Nothing is
   raised while either conversation is live, or while the previous wake's turn
   has not been delivered. The engine performs no work of its own: what a wait
   means stays with the bot.

6. **The sender's conversation says how long, as a backstage row.** The read is
   `ListReplyExpectations`; the app draws each open wait with `ds/backstage` —
   the same row, glyph, fold and ink as the machinery ADR 0026 folded — above a
   bot conversation's transcript, in that transcript's own column and measure.
   The row says the awaited bot's name ("Waiting for Pond's reply"), the
   question in one line, and how long it has waited where a backstage row keeps
   its time; opened, it shows the question as the sender wrote it (the row's
   bounded `body`), which is the exchange the person wants without hunting the
   tool call that sent it.
   It is coordination state, not a working state: no spinner, because nothing is
   running, and it sits outside the scrolling rows, so it never yanks a reader
   who is scrolled up (ADR 0024's append, issue #56's asynchronous scroll) and never counts as a
   second working line. The endings are read where the conversation is: the
   answer arrives as `[reply from …]` and draws as the answering bot's speaker
   card ([ADR 0029](0029-bot-mail-reads-as-a-speaker-card.md)), while a decline
   as `[declined by …]`, an undelivered message as `[undelivered to …]` and an
   overdue wait as the bot's `[owed]` turn are the transcript's own backstage
   rows — so a wait's resolution is read where the conversation is,
   not in a badge that flashes once.
   Deliberately, nothing more is drawn: a **cancelled** wait simply leaves (the
   sender withdrew it, and it owes nobody an explanation), and an **overdue**
   one has no badge or colour — its age keeps growing, which is the honest
   reading, and the bot itself is raised with `[owed]`. A person who wants the
   closed rows asks the app's list, which keeps them.

7. **Identity and scope mirror mail.** The three calls are on the agent-scoped
   allow-list; an agent is pinned to the bot whose conversation is calling (it
   reads its own waits, declines only a question put to it, cancels only its
   own), and the app reads every row — the surface a later sidepane shows as
   who is waiting on whom.

## Consequences

- A bot can be honest about a question it will not answer, and a sender is told
  rather than guessing.
- A stuck reply path is visible as an old wait, not as a busy bot.
- Two ledgers now exist for "something is owed" (commitments, expectations) with
  different owners: the bot's own note versus the mail's row. They are not
  merged: an expectation closes when the *message* is answered, declined,
  cancelled or found undeliverable, which a commitment has no way to observe.
- The app's waiting surface is the conversation's own ledger line; a fuller
  sidepane (who is waiting on what, across bots) reads the same rows.
