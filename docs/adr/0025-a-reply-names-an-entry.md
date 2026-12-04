# ADR 0025: A reply names an entry, and carries what it said

- Status: Accepted
- Date: 2026-12-02
- Issue: #64

## Context

A conversation is read as a line of turns, and a person often answers one part
of it: a prompt three replies back, a bot's claim, a line of mail from another
bot. Until now the only way to say so was to quote it in the message's own
words — the harness then sees a message that begins with someone else's text and
cannot tell a citation from a fact.

Two things had to be decided before the affordance could exist:

1. **What identifies the answered message.** A transcript entry already has one
   stable thing: `SessionMessageEntry.id`, the id the engine writes and every
   later entry, lane and child thread refers to. Everything else about a row —
   its role, the name it speaks under, its words, its time — either changes as
   the entry settles (a streaming reply's text) or is absent from the device
   that reads it (mail from a bot, a message from before this device was
   paired).
2. **Where the reference is rendered from.** A row's answerer must be able to
   draw the reference without being able to read the transcript around it — on
   another device, after the session's doc was compacted, or when the target is
   simply gone.

## Decision

1. **The id is the reference.** `SessionMessageEntry.reply_to` is a
   `zeron_proto::ReplyTarget`: `id` (the answered entry's `SessionMessageEntry.id`),
   plus `role`, `name`, `excerpt` and `created_at`. The id is never derived from
   the excerpt, and the excerpt is never parsed back into anything; it is
   presentation, captured at the moment the reply is chosen.

2. **The snapshot is captured with the reference.** Choosing Reply in the
   transcript's lane takes the target's role, the name it speaks under, its
   first words (an excerpt, one line) and its time, and the composer pins that
   under a `Replying to <who>` preview. The engine backfills `created_at` from
   the answered entry when the sender had only a clock time (a row's `at` is a
   formatted time, not an instant).

3. **The reference is additive on the wire and in the doc.** Both
   `RunRequest.reply_to` and `SessionMessageEntry.reply_to` are optional and
   skipped when absent (`replyTo`). An old host ignores it; an old doc reads as
   messages that answer nothing. A doc whose `replyTo` doesn't parse keeps its
   entry and loses only the reference (`doc/schema.rs`): a reference is not
   worth a message.

4. **The harness gets a block, the doc keeps the words.** Prompt construction
   (`engine/src/sessions.rs`) prepends `ReplyTarget::prompt_block()` to the wire
   prompt — a `[reply] … [/reply]` block naming who is being answered, the entry
   id, and the excerpt as a quote — and never writes it into the transcript. The
   doc records what the person said; the harness is told what it answers.

5. **A row that answers something wears the reference; the target is optional.**
   `ds/transcript` draws a compact strip (`ds/reply_ref`) above the message's
   words. Activating it moves the view to the target's row and briefly lights it
   when the row is in the transcript; when it isn't — another device's message,
   a compacted doc — the stored snapshot is what reads, and the activation is
   quiet (nothing to go to, nothing to say about it).

## Consequences

- A reply survives a restart, another device, and a compacted transcript: the
  strip is drawn from the entry's own fields.
- The engine, the harness adapters and the transcript all read one type, and the
  wire and the doc differ in one field rather than in shape.
- A reply's excerpt can go stale relative to the target's settled text (a
  streaming reply keeps growing). That is accepted: the strip is a pointer, not
  a copy — the row it points at is the message.
- Not in this change: replying to a selection of a message, threads branching
  from a reply, and any change to how a harness displays the block.

## Amendment (issue #110): every delivery path says it, and a reader can see it

Two gaps the first implementation left:

1. **The block was on the fresh-run path only.** A live, steerable harness
   takes its next turn through the run's steering mailbox
   (`engine/src/sessions.rs`, `dispatch_inner`), which is how a persistent warm
   session (Antigravity, Codex) receives an ordinary follow-up. That path handed
   the harness the bare words: the transcript row showed the reference, the
   agent never saw it. The block is now part of the mailbox delivery too, built
   in one place (`ReplyTarget::ahead_of`) so a fresh run, a warm mailbox
   delivery and a steered queue row all render the same shape. The at-least-once
   ledger keeps the bare prompt, and an orphaned steer re-dispatched as a fresh
   turn gets the block from the fresh path — exactly once on every path. A steer
   that answers nothing carries no target: a steer's request is built from the
   chat's last run config, so the target is set from the steer's own reply, not
   inherited from the earlier message.

2. **`read_chat` had no field for it.** An agent reading a transcript recovered
   the target only by parsing `[reply]` formatting out of prose it never
   received. `RenderedMessage` now carries `replyTo` (the same `ReplyTarget`:
   id, role, name, excerpt, createdAt), omitted when the message answers
   nothing — structured metadata, additive to the MCP result.

The excerpt stays presentation, as above; the id stays the link.

## Amendment (issue #123): a revived turn and a steered row keep the target

The #110 amendment left two narrower paths without it:

1. **Boot recovery rebuilt the run without the target.** `revival_request`
   (`engine/src/sessions.rs`) reconstructs a cut-off turn's config from the
   chat's workspace row (or the journal's cwd), which has no message in hand —
   so a reply interrupted by an engine restart was revived with
   `reply_to: None` and the harness answered without the block. The target is
   not re-derived: it is read from the transcript entry the revival re-dispatches
   under (`SessionMessageEntry.reply_to`, decision 1/3), the only copy that
   outlived the run, and set on the revived request. A revived message that
   answered nothing keeps no target, and never inherits the `last_request`
   config's earlier one. `drive_run` still renders the block, so a revival
   delivers it exactly once, like the run it replaces.

2. **A steered row was written without its reference.** `steer_with` hands the
   harness the block but wrote the visible row with `write_user_message`, so
   `read_chat` and the transcript drew a steered reply as a row that answers
   nothing. The row is now written with `write_user_message_with_reply` and the
   steer's own target, as a fresh send's row is; the doc keeps the words, the
   block stays the harness's context.

## Amendment (issue #129): a retried turn keeps its target, a queued fallback declines one

Two adjacent paths still lost, or lent, a target (found by the review of #127;
neither was introduced by it):

1. **The startup-crash retry rebuilt the run without the target.** `drive_run`
   keeps the request it was given for the one retry owed to a run that dies
   before `SessionStarted`, and rebuilt that clone with `reply_to: None`, so the
   retried turn reached the harness with no block. The retry re-dispatches the
   same user entry, so it now keeps the target it was sent with and `drive_run`
   renders the block once for the attempt that runs — nothing changes on the
   ledger or the row. A retried message that answered nothing still gains none,
   synthetic or inherited.

2. **The queued dispatch's last-resort fallback lent one.** When no chat row can
   supply a run config (`request_from_chat_row` → `None` — a doc host with no
   workspace, or a row this device does not hold), `dispatch_queued` reuses
   `last_request` for the queued send, and that request's `reply_to` belonged to
   the message that already went out. The queued prompt then reached the agent
   answering an unrelated message. The prior request is a config donor only
   (model, effort, options, auto-approve, worktree): only the send's own held
   request carries a target, so a queued prompt that answers nothing carries
   none.

## Amendment (issue #293): every entry is answerable, and a line quotes its line

The lane was drawn on a person's words and a bot's speech, so answering a
thought, a tool the reply ran, a notice, a wake, an automation's card, or the
seam a chat moved agents at meant re-stating it in the person's own words —
which is exactly what the id-and-excerpt split exists to avoid. The affordance
is now on every row, and every line inside a reply:

1. **The gate is the stream, not the role.** `answerable()` withholds Reply
   only from a row still being written (`streaming`): a message mid-answer has
   no settled text to excerpt, and the engine's entry is not finished either.
   Every other row — the machinery's notice, wake and automation card, the
   switch seam, a bot's card — offers it, and so does the foot of a reply that
   holds work in it.

2. **A row without words quotes its own fields.** A notice's and a wake's
   `text` is empty (what it says lives in `notice`), so the excerpt is the row's
   own line — `Backstage.summary`, the newest event's words (`ds/backstage`);
   the seam's is its sentence (the same string the row draws); an automation's
   is its name. The role stays `system` for all of them, which the harness
   already reads as "a system notice".

3. **A thought or a tool answers as the entry it stands in.** The reference is
   the reply entry's id (decision 1 stands: the id is the reference), because a
   block has no entry of its own — the engine's `[reply]` block names the
   message, and the strip scrolls to it. The excerpt is the line the reader
   answered: a thought's own words (its markdown markers collapsed — the quote
   is prose, not a rendering), a tool's verb and target (`Ran cargo test`), never
   the call's input dumped. Only the excerpt differs; nothing about the wire
   changes.

4. **Where the affordance stands.** A message's Reply stays in its lane under
   the row, and a card that drew no lane of its own — a bot's message posted
   into the chat (`ds/bot_message`), an automation's card — now draws one at its
   foot, inside the card's own boundary (`SpeakerCard`'s and `AutomationCard`'s
   `footer`): a card's box carries its lane, as a reply's card already did, so
   the cards keep their rhythm (issue #81) and the row grows by its own foot,
   not by air between rows. A line inside a reply (a tool, a thought) shows the
   same word at its own line's end, under the pointer only, over the fill so it
   hides nothing it can't reveal; the seam's stands at the row's free left end,
   over space the caption never takes. The machinery's one-line rows (a notice,
   a wake) draw no lane — their Reply is not worth a lane's reserved air on a
   row that says one thing — so theirs stands at the row's end, over the space
   the line leaves (its time and its toggle sit inside the row's own width).
   None of them reflows the row: a row that moves under the pointer would move
   the pointer off it.
