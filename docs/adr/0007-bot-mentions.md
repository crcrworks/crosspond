# ADR 0007: A mention is a turn in the named bot's conversation, and its answer comes back to the conversation that named it

- Status: Accepted (implemented: `MentionBots`, the mention store and its
  supervisor, the `botReply` transcript seam, the composer's Bots section)
- Date: 2026-11-29

## Context

Bots so far can be talked to only in their own conversation (`OpenBotConversation`)
and can be woken only by machinery — another bot's message, a child thread's
result, the watchdog ([ADR 0004](0004-bot-layer-attachment-and-reactivity.md),
[ADR 0005](0005-bot-turn-queue-and-wake-labels.md),
[ADR 0006](0006-bot-child-threads.md)). Issue #7 asks for the other direction:
typing `@botname` in **any** conversation offers the bots, hands the message to
the named bot as a `[mention]` turn, and posts that bot's answer back into the
same conversation, attributed to it — without the person leaving it. A name that
is not a bot must never create anything silently.

Two facts from the tree decide the shape:

- **The turn queue already carries a mention.** `TurnLabel::Mention { chat }`
  exists and renders `[mention]` / `[mention in <chat>]`; `BotTurns` is durable,
  ordered, deferred while busy and exactly-once (ADR 0005). A mention needs no
  new delivery mechanism — only a caller that resolves the handle and a way for
  the answer to come back.
- **A doc message can carry a seam the shell reads.** `MessagePart` already has
  two additive system parts (`Fork`, `Switch`) that are invisible to older
  readers and shaped by the engine; attribution belongs there, not in a
  convention on a user bubble.

## Decision

1. **A handle is derived from the bot, never stored.**
   `zeron_proto::bot_mention::handle_of` reduces a bot's name (or its id when
   unnamed) to one token: letters of any script, digits, `.`, `:`, `_`, and `-`
   for everything else. A typed handle is compared through the same reduction
   with `-`/`_` and case set aside, so `@Ada`, `@ada-lovelace` and `@AdaLovelace`
   all find the bot called `Ada Lovelace`. Renaming a bot moves its handle; there
   is no second name to keep in sync.

2. **A name that resolves to nothing creates nothing.** `MentionBots` answers
   `{ mentions, unresolved }`. `unresolved` carries the handle as typed and why:
   `unknown` (no bot has it), `ambiguous` (more than one does, with the
   candidates named), or `unavailable` (the bot exists but cannot take this
   message here, with the engine's words — another device runs it, or it has no
   conversation yet). No bot, no chat and no turn is created for any of them: a
   typo cannot leave a silent empty conversation behind, which is the acceptance
   condition. Ambiguity is refused rather than guessed: handing the same words
   to two bots of one name is the worst of both answers, and picking one by
   registry order would be the silent wrong one.

3. **One turn per named bot, through the queue.** Each resolved bot gets one
   `[mention in <the conversation's title>]` turn in **its own** conversation —
   `[mention]` when the words were typed there — whose body quotes the message.
   A handle named twice in one message is one turn. The words ride
   `BotTurns`, so a busy bot defers instead of dropping the mention and it is
   delivered exactly once across a restart, with no new machinery.

4. **A bot is mentioned only where it runs.** A mention of a bot whose home is
   another device is resolved (`@ada` is the person's handle for that bot) and
   then refused as `unavailable` with where it runs named, as `WakeBot` and
   `SpawnBotThread` already refuse one: the turn queue is device-local and the
   only engine that can start a turn is the chat's host. An archived bot (ADR
   0004's "steps aside") is not mentionable at all — its handle resolves to
   nothing, so it reads as `unknown`.

5. **The answer comes back as a row of the naming conversation.** `MentionBots`
   queues the turn and records a row in `bot-mentions.json`
   (`crates/engine/src/bot_mentions.rs`) in the same call, before it answers: the
   bot, its name, the handle typed, the two chats and the turn id. One supervisor
   watches each waiting row's bot conversation and, when that conversation's turn
   on the mention ends, reads **that turn's** words — from the turn's own message
   up to the next person's row, not to the end of the transcript — and writes
   them into the naming conversation. Reading past the next message would hand a
   mention the words of a later turn, which this change made visible as an
   attributed answer.

6. **Attribution is structural.** The reply is a `system` entry carrying exactly
   one `MessagePart::BotReply { bot_id, bot_name, handle, text }` — old readers
   drop the unknown kind, and this shell draws a `bot` row: "Ada, answering
   `@ada`" over the words, set like a reply rather than as the person's bubble.
   It is a system entry because nobody in *that* conversation said it; a bubble
   would claim they did. The entry's id is the mention row's and the supervisor
   checks the transcript for it before writing (`push_message` itself appends
   unconditionally), so a retried post writes one entry; the row is marked posted
   in the same breath as the write.

7. **The message is not consumed.** The mention is the person's words: they go to
   the chat they were typed in *and* to each bot, the same as a delegation keeps
   the conversation going. Withholding it from the chat's own agent would make a
   mention a redirect; giving it to both is what the person asked for, and the
   bot is told (`mention_turn_body`) that its answer is posted back there.

8. **The composer lists what the engine will accept.** The shell watches
   `WatchBots`, derives each bot's handle with the same rule, and offers `@`'s
   Bots section ahead of its files. Only the bot's own conversation is left out
   of the reply path (a mention there is already in the right place, so no row is
   written and nothing is posted back).

## Consequences

- The loop closes end to end: `crates/engine/tests/bot_mentions.rs` runs a real
  `EngineCore` — a thread mentions a bot, the bot runs its own turn on it, the
  answer lands in the thread attributed and exactly once, plus several mentions
  in one message, an unknown handle writing nothing, an archived bot refused, a
  mention in the bot's own conversation, and a restart that posts nothing twice.
- `MentionBots` is **the app's** method (not the agent token's allow-list): a
  mention grants a bot work in a conversation the agent is not part of, which is
  the same reason `WakeBot` is the app's. It is not `local_only` — a peer's app
  may mention a bot hosted here.
- The reply moves the naming chat in the sidebar (`note_message`), because an
  answer arriving is a message arriving.
- A mention whose naming chat is deleted is dropped with the reason logged; a
  mention whose turn never reached the bot (a dropped queue row, an archived
  conversation) is dropped after a day rather than waiting forever.
- Deliberately not in this change: mentioning a *thread* (rather than a bot) as
  a target, bot-to-bot mention policy inside a bot's own turn (an agent's token
  cannot call `MentionBots`), and a workflow stage that mentions on the person's
  behalf. The label set already admits them (`TurnLabel::Mention { chat }`), and
  the queue is the channel they would use.
- Open item: whether a mention should also wake a bot whose home is another
  device by relaying the turn there. Today it is refused by name, which is the
  honest answer while the turn queue has no cross-device path.
