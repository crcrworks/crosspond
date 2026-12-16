# 0085 — A subbot mention names a parent bot and starts a thread as that subbot

- Status: Accepted
- Date: 2026-12-11
- Issue: [#552](https://github.com/crcrworks/crosspond/issues/552)
- Builds on: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)
  (a subbot is an identity that acts in threads and has no conversation),
  [0007](0007-bot-mentions.md) (a mention wakes an identity and its answer comes
  back to the conversation that named it), [0076](0076-a-bot-opens-a-conversation-of-its-own.md)
  (a thread's result is reported to the bot that started it)

## Context

`@handle` resolves against bots only (`bot_mention::resolve`,
`MentionBots`). A bot's subbots are first-class identities that act in threads,
but a person cannot address one: the composer offers the bot, and the engine
hands the mention to the bot's own chat, where the bot runs as the bot.

Issue #552 asks for subbots in the composer's mention completion and for a
subbot mention to behave like `SpawnBotThread`'s `subbot` — a thread running as
that identity. The design question is the one the issue names: a subbot has no
conversation, so what does the mention wake?

The current bot mention path is (1) the composer derives `@handle` from the bot
name and offers it, (2) `MentionBots` resolves the handle against the bots this
device holds, (3) it queues a `[mention in …]` turn in the bot's own chat (the
bot's existing user-facing chat; the Phase 3 background chat was retired by
ADR 0088), and (4) the mention supervisor posts
that turn's words back into the naming chat as an attributed `BotReply`. Issue
#183 proposes changing step (3) for *bot* mentions: the execution should move
into a linked collaboration thread, not the bot's own conversation. #183 does
not give subbots a conversation either — a subbot cannot be a collaboration
member — so this ADR deliberately keeps the subbot case on the thread machinery
that already exists rather than inventing a second collaboration path. If #183
lands, `@bot` changes its host thread; `@bot:subbot` still starts the bot's child
thread described here.

## Decision

1. **A subbot handle is written through its parent: `@bot:subbot`.** The
   parent is part of the handle because a shared subbot answers for more than
   one bot; `@implementer` alone would have no single owner. The engine composes
   it with `bot_mention::subbot_handle_of` from the parent's `@handle` and the
   subbot's own, so both sides derive the same token (the composer's
   `ds/bot_mention` uses the same shape). The bot's implicit `worker` and a
   retired subbot are not offered: the worker is the bot's ordinary thread, and
   a retired row starts no run.

2. **Resolution is still "one target or nothing".** A handle resolves to a bot
   or to one `(bot, subbot)` pair. If both fit — for example a bot literally
   named `Ada:Implementer` and Ada's Implementer subbot — the handle is
   `ambiguous`, never guessed. An unknown subbot is `unknown`; a subbot on
   another device, or a thread refused by the bot's thread limits, is
   `unavailable` with the engine's reason. None of them creates a chat or a
   thread.

3. **The mention starts a child thread as the subbot, parented by the naming
   conversation.** `MentionBots` calls the same `start_thread` a
   `SpawnBotThread` with `subbot` uses: the child chat carries the parent bot's
   id and the subbot's id and home, and its `BotThread.parent_chat_id` is the
   chat where the person typed the mention. This is what makes the mention a
   thread rather than a message in the bot's own conversation, and it is
   visible as an ordinary thread of that conversation.

4. **The thread's words come back through the mention supervisor, not as a
   result turn.** A thread normally settles into a `[result for …]` turn for the
   bot that started it. A mention-started thread records a `mention_id` on its
   row and does not queue that turn: its parent chat may belong to another bot,
   and waking that bot (or the mentioned bot there) would put a second voice in
   the conversation. Instead the existing mention row waits on the child chat's
   brief message id and posts the child's answer into the naming chat as one
   attributed `BotReply`, exactly once. `BotReply` gains optional `subbot_id` /
   `subbot_name`, so the card says `Implementer` while the row still says which
   bot hosts it; an older reader drops the extra fields and still reads the
   bot's answer.

5. **A mention in the bot's own chat is no exception.** `@ada:implementer` in
   Ada's conversation starts Implementer's thread and posts its answer back
   there, rather than running Ada in place. That is the meaning of naming the
   identity: the subbot does the work in a thread.

6. **The composer lists what the engine will accept.** `sessions.bots` remains
   the bot list; the chat page reads `ListSubbots` through `@account/subbots`
   (`of_bot`, which already excludes workers and retired rows) and offers one
   row per `@bot:subbot`, labelled with the full handle and detailed with the
   parent bot's name. The send's `mentionable` check uses the same list, so a
   draft that names only a subbot still calls `MentionBots` rather than sending
   plain text.

## Consequences

- The end-to-end engine test creates an Implementer subbot, mentions it from a
  plain chat, and checks the thread row (`subbotId`, `parentChatId`, `mentionId`),
  the run's brief, the single attributed reply with `subbotId`/`subbotName`, and
  that no result turn was queued. A second test covers the bot's own chat.
- The proto resolver has tests for `@ada:implementer`, for the parent alone, for
  the worker not being addressable, for a shared subbot through each parent, and
  for the composed-handle collision being refused as ambiguous.
- A subbot mention inherits every existing bound: `admit_thread`'s open-thread
  and per-turn limits, the subbot's device (a thread runs where its home is),
  and a read-only subbot's sandbox. A refusal is an `unavailable` handle, not a
  half-started thread.
- Follow-ups are ordinary thread continuations (ADR 0071): the person can open
  the child thread or send it another message. A new `@bot:subbot` mention is a
  new thread, because that is what a mention asks for; it does not silently
  reopen the earlier one.
- Deliberately not in this change: `@subbot` without a parent, a subbot as a
  collaboration member, and any change to the `@bot` path that #183 owns.
