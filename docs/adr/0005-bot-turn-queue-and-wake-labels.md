# ADR 0005: A bot's turns are a durable labelled queue, drained by one engine task

- Status: Accepted (implemented for the queue, the wake call and the turn
  labels; the commitment ledger that will raise `[owed]` turns is post-MVP)
- Date: 2026-11-29

## Context

Bots are reactive ([ADR 0004](0004-bot-layer-attachment-and-reactivity.md)):
they do not act because the person typed, but because something else happened —
another bot wrote, a thread they spawned finished, the person mentioned them, an
old promise went quiet. What turns such an event into work is a *turn* in the
bot's conversation, and three properties decide whether the layer is worth
anything:

1. **Nothing is lost.** The engine is a background process that stops for
   updates, sleep and crashes. An event that arrives while it is down must still
   produce its turn tomorrow morning.
2. **Nothing is duplicated.** A turn is a message plus a run. Delivering one
   twice runs the agent twice on the same instruction — the failure mode Jaz's
   restart-continuation engineering exists to prevent.
3. **A busy chat defers rather than drops.** A bot answering one thing while
   another arrives must answer both, in order, without interleaving them.

Two facts from the tree constrain the answer:

- **`DocHost::deliver_wake` already knows how to start a turn that is not the
  person's** (`doc_host.rs`; delegation uses it). It takes the chat's dispatch
  guard and drain lock, refuses while a turn is in flight (`Ok(false)`), and
  otherwise dispatches a synthetic message through the queue path. It is keyed
  by **chat**, and it does **not** remember, retry or order anything: those
  duties are the caller's.
- **The command plane's durable receipt is not a turn receipt.** A `Run`
  command left pending in a chat's doc is re-drained on the next open — correct
  for the person's own sends, but a command entry is written by the sender and
  evaluated on the host, and a bot's wake has no client to write one. Building
  the queue out of command entries would put machinery turns in the person's
  outbox (visible as their own queued sends) and tie ordering to Loro merges.

## Decision

1. **A turn is a row in a profile-scoped file, written before it is acted on.**
   `crates/engine/src/bot_turns.rs` holds `BotTurns`, a `bot-turns.json` under
   the profile's store root beside `delegated-tasks.json`. A row is
   `{id, botId, chatId, label, body, createdAt, claimedAt?}`. Writing is
   durable before the call that asked for it returns, so a wake acknowledged to
   its caller survives the engine stopping a moment later.

2. **One engine task owns the queue.** `bot_turns::Supervisor` is spawned at
   assembly beside `delegation::Supervisor`. It delivers the **oldest turn of
   each chat** (never two for one chat at once), waits on the queue's own
   watch channel plus a bounded tick rather than polling with the file, and is
   the only writer of `claimedAt`. It is this task — not `deliver_wake` — that
   owns ordering, deferral and retry, exactly as `ARCHITECTURE-MAP.md` §8.2
   predicted.

3. **A busy chat defers; it never loses.** `deliver_wake` answering `Ok(false)`
   (a turn in flight, or work held for a boot/sleep) leaves the row queued and
   the supervisor retries with a doubling backoff capped at five seconds. The
   chat's own turn end also rouses the queue, so the cap only bounds a
   pathological case. Errors are retried the same way and logged; the row is
   never dropped for one.

4. **Exactly once across a restart, with the row's id as the message id.**
   - The row's id is the doc message id, and `dispatch_queued` writes the user
     entry under it (`write_user_message` is idempotent by id).
   - The supervisor marks `claimedAt` **before** it hands the turn over, so a
     crash in that window leaves evidence rather than silence.
   - At boot, `Supervisor::reconcile` decides each claimed row from the chat
     itself: the message is in the transcript ⇒ the turn was handed over, and
     the row is settled (a run that died there belongs to boot recovery, which
     already resumes a pending prompt once); the message is not ⇒ the claim
     never reached the chat, and the row waits again.
   - A turn is settled only after `deliver_wake` answers `Ok(true)`, so a row
     is never forgotten on a hand-over that did not happen.

5. **Turns carry a label, and the label is part of the message.**
   `zeron_proto::bot_turn::TurnLabel` is a closed set —
   `[message from …]`, `[result for …]`, `[mention]` (or `[mention in …]`),
   `[owed]` — rendered on the first line, a blank line, then the body. It is in
   the transcript (so the person can see why the bot woke) and in the run's
   prompt (so the bot does not have to infer it), and it is *the same text* in
   both: nothing is rewritten at delivery time.

   Anything label-shaped inside a body is quoted (`quote_labels`, the pattern
   delegation uses for its own wake head), so a message another model wrote
   cannot forge the framing machinery. A name inside a label is flattened
   (control characters and brackets removed) so it can neither break the line
   nor close the label early.

6. **The labels are machinery, and the bot is told so where identity is
   assembled.** `BotStore::prompt` appends `label_discipline()` to every bot
   turn's prompt: the label says why it was woken, must never be quoted or
   answered, and the body under it is what to answer. This is the one place
   every turn passes through, so it cannot drift from what the queue emits.

7. **`WakeBot` is the entry point; the queue is inspectable.**
   `WakeBot {botId, text, chatId?, label?}` → `{turnId, chatId}` writes the row
   and answers at once (delivery is the supervisor's). It refuses by name: an
   unknown bot, an archived bot, a label outside the set, a chat that is not
   that bot's conversation (a turn there would run with no identity at all —
   ADR 0004), and a chat another device hosts (this queue is this device's file
   and only the host can start a turn). `ListBotTurns {botId?}` → `{turns}`
   shows what is still owed, which is what a person needs to see after a busy
   stretch or a restart.

8. **A turn for a chat that is gone or archived is dropped, deliberately.**
   A deleted chat has no conversation to answer in; an archived one is one the
   person put away, and waking it would answer a conversation they closed. The
   drop is logged with the turn id. This is the only case where a queued turn
   is discarded rather than delivered or retried.

## Consequences

- The queue is device-local, like the bot homes (`{profile store root}`, not
  the synced registry): a bot's turns run where its home is. A wake for a chat
  hosted elsewhere is refused with the device named rather than queued into a
  file no one will read.
- The queue is bounded (`KEEP = 500` rows, oldest dropped first); a queue
  nobody drains is a bug, not a reason to grow without limit. The cap only ever
  bites on turns that can never be delivered, which the drop rules above
  already cover.
- `[owed]` exists as a channel before the ledger that raises it: the
  commitment ledger (post-MVP, `jaz-design-extraction.md` §2) will call the
  same `BotTurns::enqueue` with `TurnLabel::Owed`, and nothing here needs to
  change to accept it.
- Deliberately not in this change: the scheduler that derives `dueAt` from
  routines (`ARCHITECTURE-MAP.md` §8.2's `wakeAt`/`[routine]` timers), the
  bot-to-bot messaging and child-thread tools that will *enqueue* turns
  (issues #5 and #6), and the commitment ledger. This ADR is the channel they
  all write to.
- `deliver_wake` is unchanged. Its `Ok(false)` for a busy chat is now the
  queue's signal to hold, not a lost wake — the delegation path keeps its own
  retry as before.
