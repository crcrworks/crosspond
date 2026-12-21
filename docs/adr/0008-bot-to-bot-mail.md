# ADR 0008: Bot-to-bot mail is loose, asynchronous, and goes through the turn queue

- Status: Accepted (implemented: `message_bot` / `list_bots`, the `[reply from …]`
- Amended by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — BotMail mirrors are no longer written; bot-to-bot messages live once in a room.
  and `[undelivered to …]` labels, and the identity env for a bot's own
  conversation)
- Date: 2026-11-29
- Revised by: [0036](0036-a-collaboration-is-a-shared-thread-whose-runs-speak-as-a-member.md)
  decision 1 — a bot also speaks with its own identity inside a collaboration
  thread, which is nobody's own conversation. Mail itself is unchanged and
  remains the loose, one-shot channel.

## Context

The person decided (2026-11-28) that **loose, natural-language conversation
between bots is a first-class feature**, coexisting with the structured
hand-off of threads and tasks rather than replacing it. Bots are reactive
because something happened (ADR 0004); one of the things that happens is
another bot writing.

The pieces it needs already exist, and the question was only how to attach:

- **A wake path that is durable and exactly-once** — the turn queue
  ([ADR 0005](0005-bot-turn-queue-and-wake-labels.md)). It is chat-addressed,
  writes a row before acting, defers a busy chat, retries, and settles only on
  a delivery that happened.
- **An identity per chat** — `ZERON_CHAT_ID`, which the engine sets on the
  `zeron mcp` server it injects, and which the agent gate already trusts for
  the caller's own chat.
- **A label vocabulary** — `[message from …]` already existed for mail; the
  other direction (a reply) and the failure (undelivered) did not.

## Decision

1. **One tool pair, on the agent-scoped allow-list.** `list_bots` (the address
   book) and `message_bot` (write to one) are `ListBots` / `MessageBot` in
   `crates/rpc`, both reachable with an agent token. They are offered to an
   agent only in a bot's **own conversation** — `ZERON_BOT_ID` is set there and
   nowhere else — because that is the only chat with an identity to sign with
   and somewhere for an answer to come back to. A worker thread the bot spawned
   does not sign as the bot: it carries no bot id, so it cannot send as one.

2. **The sender is the calling chat, not an argument.** `MessageBot` signs with
   the chat its MCP server runs in (the same chat the agent gate pins it to);
   the app's own Local callers pass `fromChatId`. A chat that is not a bot's own
   conversation cannot send: refused by name, since a message "from nobody" and
   an answer with nowhere to land are both lies.

3. **Addressing is by id, then unique id prefix, then exact name.** A name two
   bots share is refused with both ids rather than guessed. Refusals are values
   the sender reads inside its own turn (an MCP tool error), never a silent
   drop: unknown bot, archived bot, ambiguous name, no conversation yet, an
   archived conversation, a conversation hosted on another device, a bot writing
   to itself.

4. **Delivery is the queue's, and the send never blocks.** `MessageBot` writes a
   turn row (`bot-turns.json`) and answers `{turnId, botId, chatId}`. The
   recipient is woken with `[message from <name>]` on the first line; the
   person sees the message in the recipient's transcript, under the queued
   row's own id. Nothing in the send path waits for the recipient's turn.

5. **The answer is a turn in the sender's own conversation.** `reply: true`
   labels it `[reply from <name>]`. The turn carries `reply_to` (the sender's
   bot and conversation) so the queue knows where an answer *or a failure*
   goes.

6. **A message that cannot land comes back as `[undelivered to <name>]`.** The
   queue drops a turn whose chat is gone, archived, or no longer hosted here
   (ADR 0005 §8); for a bot message that drop is not the end — the sender is
   owed an explanation, so the queue enqueues one in the sender's conversation.
   This is the acceptance criterion "returns an error to the sender as a turn,
   not a silent drop", enforced where the failure is discovered rather than
   where it is asked for.

7. **The etiquette lives in the prompt, where identity is assembled.**
   `BotStore::prompt` appends an "Other bots" section to a bot's **own**
   conversation only: who is reachable, that sending returns at once, that the
   answer arrives later as a new turn, and to answer with `reply: true`. The
   label discipline (ADR 0005) already says the labels are machinery. A worker
   thread gets neither, because it can do neither.

8. **The app shows mail as mail, and nobody else's words as mail.** A user
   entry that parses as `[message from …]` or `[reply from …]` is drawn as a
   bubble with the label hidden and the sender named over the words (the
   existing sender line) — but only in a chat whose **row** carries a `botId`
   (a bot's own conversation). A transcript entry never names a bot
   (`SessionMessageEntry` in `crates/doc/src/schema.rs` has no such field);
   `botId` is the chat row's (`KIND_CHATS` in `crates/doc/src/registry.rs`).
   The app therefore reads it where the engine writes it and carries it down
   the row builder (`apps/zgx/src/chat.rs`'s `RowContext::bot`). That test is
   what keeps the person's own text out of it: in their own chat, words typed
   as `[message from Ada]` are exactly that, and their first line is not
   machinery. Every other label is left in place: `[mention]`, `[owed]`,
   `[result for …]` and `[undelivered to …]` are the only thing saying why the
   bot woke, and hiding them would hide the reason. The engine writes nothing
   extra into the doc for this — the label already carries the name, and the
   doc keeps only what was said.

## Consequences

- Bot mail inherits every property of the turn queue: durable before it is
  acknowledged, deferred while the chat is busy, exactly once across a restart,
  inspectable with `ListBotTurns`.
- Mail is device-local in the same sense the queue is: a bot's turns run where
  its conversation is hosted, so a message to a bot whose conversation is
  elsewhere is refused with the device named. Cross-device mail is a later
  change against the same two methods (the queue would have to forward).
- No new transport, no new document kind, no second execution model: a message
  is one turn in one existing chat.
- The mail is fully visible to the person in both conversations; there is no
  private channel between bots.
- Not in this change: mentions (`@bot`) that wake a bot from a person's chat
  (issue #7), bot-spawned child threads with result return (issue #6), and the
  commitment ledger. All three write turns into the same queue.

## Errata (issue #273)

- **Mail is narrower than "any one-off question".** The person's direction
  (2026-12-03) is that a question they are involved in belongs in a
  collaboration thread even when it closes in its answer: they follow the
  question and the answer in one visible thread instead of a relay across two
  conversations they cannot follow. `message_bot` remains for the loose,
  machine-ish note — a heads-up, a pointer, a fact the other bot picks up on
  its own — not for asking another bot something on the person's behalf.
  ADR 0036 decision 8 drew the default at "more than one exchange"; this moves
  that line. What does not change: `message_bot` still delivers one labelled
  turn through the queue, still answers a `[message from …]` with `reply: true`,
  and the prompt and tool descriptions say so.
- **Superseded for one-to-one work by ADR 0078 (issue #470).** A collaboration
  thread is no longer the default transport for one bot handing work to one bot:
  that is a chat of the target bot's, reached with `message_bot` (`chat`,
  `createChat` on the first message) and continued there. A thread keeps the
  multi-party role this errata gave it — several bots, or the person following
  the exchange — not a single question.
