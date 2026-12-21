# 0088 — `message_bot` opens a new chat by default, and background inboxes are retired

- Status: Accepted (implemented: `crates/engine/src/rpc/bots.rs`,
- Amended by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — `message_bot` maps onto a direct room holding both bots and writes no BotMail mirror.
  `crates/engine/src/bots.rs`, `crates/doc/src/registry.rs`, the Dashboard and
  `message_bot` descriptions)
- Date: 2026-12-16
- Issue: [#699](https://github.com/crcrworks/crosspond/issues/699)
- Amends: ADR 0074's Phase 3 (background chat), ADR 0078 decision 3 (unnamed
  mail continues a pair chat), ADR 0015's Settings inbox amendment (#603)
- Related: #425, #470, #579, #580

## Context

ADR 0074 Phase 3 gave every bot a hidden `bot-inbox-<botId>` background chat
where work not started from a chat ran, and ADR 0078 kept one-to-one
delegation in the target bot's chat while treating that hidden inbox as a
routable chat. #579/#582 made the inbox addressable and visible enough to
audit, but the underlying mechanism remained a second, hidden conversation the
person cannot see in the sidebar, with special id rules, a special chat kind,
a special UI section, and fallback routing that disagreed with the normal
user-facing chat set.

The person decided (2026-12-16) to retire the hidden inbox completely:
`message_bot` with no `chat` should open a new user-facing chat of the target,
and ongoing background exchanges between bots belong in collaboration threads.

## Decision

1. **No hidden background chats.** `bot_inbox` modules and
   `BotChatKind::Background` are removed. Every chat a bot runs as itself is a
   user-facing chat; `is_bot_own_chat`/`is_bot_own_chat_of` collapse into
   `is_bot_user_chat`/`is_bot_user_chat_of`. `is_top_level` no longer hides a
   `bot-inbox-*` id, and the Dashboard loses its Background card and KPI.

2. **`message_bot` with no `chat` opens a new user-facing chat.**
   - A non-reply call with no `chat`/`chatId` creates a new `BotChatKind::Chat`
     of the target (device, binding, home, `createdByChatId` = the sender chat),
     delivers the turn there, and returns its `chatId`. Each such call is a
     fresh chat; the sender reuses it by passing the returned id as `chat`
     (`createChat` is harmless for an id that already exists).
   - A named `chat` must be one of the target's user-facing chats; `createChat`
     makes it. Threads, other bots' chats and archived chats are refused.
   - A new id shaped `bot-inbox-*` is refused: the retired inbox cannot be
     recreated.
   - `reply: true` keeps its contract: an open expectation routes the answer to
     the wait's `sender_chat_id`; an expectationless reply still uses the
     durable pair record (or the target's single surviving chat). A reply never
     creates a chat; with no wait, no pair record and no single chat it is
     refused asking for `chat`.

3. **Every other unattended path uses an existing chat and never creates one.**
   Mentions, commitments, reply-expectation watchdog wakes, an unparented
   thread, `WakeBot` with no chat id and an automation with no anchor use the
   bot's live legacy `conversation_chat_id` when it is a user-facing chat on
   this device, else its newest live user-facing chat. When the bot has none:
   a mention is reported unresolved, commitment/reply wakes are skipped with a
   log, an automation fires nothing, and `SpawnBotThread`/`WakeBot` are refused
   by name. Only `message_bot`'s explicit no-`chat` default opens a new chat on
   a bot's behalf; `NewBotChat`/`NewBotConversation`/settings seeding remain
   the person's or a bot's explicit paths.

4. **Legacy profiles keep their history.** On workspace open, a one-shot
   migration reclassifies every non-deleted chat row with
   `botChatKind = "background"` or a `bot-inbox-*` id (and no thread kind) to
   `BotChatKind::Chat`, when the row carries a `botId`. The id, title,
   transcript, archived flag and child relationships are preserved; the former
   inbox appears as an ordinary chat under its bot and stays addressable by id.
   No row or transcript is deleted. The migration is idempotent and runs on
   every boot until no such rows remain.

## Consequences

- A bot-to-bot delegation is visible by default in the target's chats, and the
  sender holds the `chatId` to continue in it; there is no hidden fallback.
- A bot with no user-facing chat is no longer silently given a hidden one:
  unattended paths degrade cleanly, and `message_bot` creates a visible chat
  only when the caller asks for one by omitting `chat`.
- Existing background chats become ordinary chats rather than disappearing, so
  their transcripts remain reachable after upgrade.
- Collaboration threads carry the shared/background multi-party use case that
  would otherwise have wanted an inbox.
