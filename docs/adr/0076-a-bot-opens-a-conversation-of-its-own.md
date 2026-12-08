# 0076 — A bot opens a conversation of its own, bounded

- Status: Accepted
- Date: 2026-12-08
- Issue: [#455](https://github.com/crcrworks/crosspond/issues/455) (with the
  constraint from [#425](https://github.com/crcrworks/crosspond/issues/425) §5)

## Context

`NewBotChat` (issue #180) lets the *person* start one more user-facing chat of a
bot — from the sidebar `+` or the Bot Dashboard — creating a full chat running
as that bot (`bot_chat_kind = Chat`). A bot itself had no way to do the same:
`create_chat` makes a plain harness chat with none of the bot's identity,
instructions or workflow context, and `create_thread` / `start_task` make a
*child thread* under the current conversation (subject to `FANOUT_PER_TURN` /
`OPEN_PER_BOT`), not a new top-level conversation.

So a bot asked to carry an independent topic in a transcript of its own had to
either mix it into an existing conversation or use `create_chat`, which throws
away its identity. Issue #455 asks for the controlled tool.

The risk is the one issue #425 §5 names: anything that opens chats unattended
fills the person's sidebar. Issue #425's rule is that a chat is spawned only for
a human-facing reason, and that any automatic creator holds a bound "of the same
shape as the existing per-bot thread caps", with a number a reviewer can read.

## Decision

1. **A new engine method, `NewBotConversation`, and a tool
   `new_bot_conversation`.** It makes one more top-level, user-facing chat of
   the calling bot, the same shape `NewBotChat` makes: the bot's identity,
   binding, home and `BotChatKind::Chat`, top-level (`parentChatId` none). It is
   the bot's own version of `NewBotChat`; the person's `NewBotChat` and the
   `/bot/:id` Dashboard `+` are unchanged and stay the person's.

2. **The engine pins the bot; the caller never names it.** Like
   `SpawnBotThread`, `NewBotConversation` reads the bot from the *calling
   conversation* (`bot_conversation`): the chat must be a bot's own
   conversation — its main one or another the person talks to it in — not a
   thread it started, not a collaboration, not a plain chat, and not an archived
   bot's. A caller can therefore never open a chat as another bot, and the tool
   is offered only where a bot's own authority lives (`own.is_some()` in
   `crates/mcp`'s filter).

3. **Provenance is engine-stamped.** The new chat records `createdByChatId`:
   the chat whose bot opened it. It is written by the engine from the calling
   chat, never taken from the caller's word — the same posture as
   `Space::created_by_chat_id` (ADR 0057) and `CreateSpace`'s stamp. It grants
   nothing; it is how a person reads who made a chat.

4. **Two bounds, of the thread caps' shape, in `crates/proto/src/bot_chat.rs`.**
   - `MAX_BOT_CHATS = 12`: how many user-facing chats one bot may *hold* at
     once, its main conversation included. Past this the chat count is a list
     nobody reads.
   - `CHATS_PER_DAY = 3` over a rolling 24 h: how many a bot may *open for
     itself* in a day. A person's own `+` records no creator and so never counts
     or is counted; this bounds the unattended case, which is what #425 is
     about.
   Both are refused by name with the number actually enforced
   (`admit_bot_chat`, pure and tested), never silently trimmed. A named
   `chatId` is a retry, not a new chat: it is neither created again nor counted.

5. **A person's own presses stay unbounded.** `NewBotChat` records no
   `createdByChatId` and passes no admission. The bound exists because a bot acts
   without being watched; a person pressing `+` is deliberate and visible, which
   is exactly what the bound stands in for.

## Consequences

- A reviewer can answer "how many chats can this bot create in a week?" with
  `CHATS_PER_DAY × 7` (21), and the sidebar with `MAX_BOT_CHATS` per bot.
- The chat is a normal chat: the person talks to the bot there, and it has its
  own transcript, session and turn order. It is not where a thread reports back
  (that is the chat that started the thread), and it is not the bot's main
  conversation — `conversation_chat_id` does not move.
- A bot with no free slot under either bound is refused by name and told what to
  do instead (continue an existing chat, or ask the person to open one).
- The bound is a constant, not a setting yet: unlike the thread caps (issue
  #406) it is not per-bot or per-device configurable. If the person's own rises
  to need that, it is a setting of the same two-tier shape, added without moving
  this rule.
