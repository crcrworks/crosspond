# 0086 — A bot's own conversations have no count or daily cap

- Status: Accepted
- Date: 2026-12-15
- Issue: [#652](https://github.com/crcrworks/crosspond/issues/652)
- Supersedes in part: [ADR 0076](0076-a-bot-opens-a-conversation-of-its-own.md)
  decisions 4 and 5 — the `MAX_BOT_CHATS` count cap and the `CHATS_PER_DAY` rate
  cap on `NewBotConversation`
- Keeps: ADR 0076 decisions 1–3 — the `NewBotConversation` method and tool, the
  engine pinning the bot to the calling conversation, and the engine-stamped
  `createdByChatId` provenance

## Context

ADR 0076 let a bot open a top-level, user-facing conversation of its own through
`NewBotConversation`, and put two bounds on it to satisfy issue #425 §5's rule
that anything opening chats unattended must not fill the sidebar:
`MAX_BOT_CHATS = 12` (all user-facing chats a bot holds, its main conversation
included) and `CHATS_PER_DAY = 3` over a rolling 24 hours (only chats a bot
opened for itself). Refusals named the number enforced via `admit_bot_chat`.

In practice those bounds are an awkward half-measure:

- The person's own `+` (`NewBotChat`) is unlimited, yet the chats they open
  count toward the bot's `MAX_BOT_CHATS`. A person can freely fill a bot's row
  past twelve and then that same row blocks the bot from opening one more.
- Archived chats still count toward the count cap (and toward the daily window
  until they age out), so conversations the person already put away keep
  narrowing the bot's allowance.
- Sidebar pollution happens the same way whether the person or the bot creates
  the chat. The cap only slowed the unattended path while leaving the visible
  path unbounded, so it did not protect the sidebar's readability by itself.

Issue #652 decides to remove both bounds completely rather than relax them by
raising the numbers or excluding archived or person-made chats.

## Decision

1. **No count cap and no daily rate cap.** `MAX_BOT_CHATS`,
   `CHATS_PER_DAY`, `CHATS_PER_DAY_WINDOW`, `BotChatAdmission` and
   `admit_bot_chat` are removed from `crates/proto/src/bot_chat.rs` (the module
   is removed), and `NewBotConversation` no longer counts held or recently
   opened chats before creating one. A bot may open as many top-level
   conversations as it needs, in the same day or over its lifetime, exactly as
   a person's `NewBotChat` may. There is no refusal path for count or rate.

2. **Provenance and idempotence stay.** The opened chat still records
   `createdByChatId`, engine-stamped from the calling conversation, never from
   the caller's word. A named `chatId` is still a retry: an existing chat of the
   same bot is returned with `created: false`, not created again, and a named
   id that is not this bot's user-facing chat is still refused by name. The
   bot is still pinned to the calling conversation, and a thread, a plain chat,
   or an archived bot still cannot open one.

3. **The person's own control is unchanged.** `NewBotChat` (the sidebar `+` and
   the Dashboard's `+`) keeps making a chat with no `createdByChatId` and no
   admission. The asymmetry between person-created and bot-created chats is
   gone because neither is capped.

4. **Thread caps are untouched.** `OPEN_PER_BOT`, `MAX_PER_TASK`,
   `FANOUT_PER_TURN` and the rest of the thread limits (ADR 0077 and issue
   #425's thread machinery) still bound how much a bot runs at once. Removing
   conversation caps does not remove concurrency or spawn bounds.

5. **Provenance and existing chat controls are the safety valves.** Without a
   numeric cap, the person can see which conversation opened a chat from
   `createdByChatId` and can archive any chat with the existing chat controls.
   No new automated bound replaces the removed caps.

## Consequences

- A bot can open more than twelve conversations and more than three in one day;
  the tests that fixed the old refusals now fix the unbounded behaviour and keep
  checking `createdByChatId` and retry idempotence.
- A runaway unattended bot could grow a bot's row without limit. Thread and
  concurrency caps still limit simultaneous work, and the person can archive
  chats, but there is deliberately no conversation count or daily throttle.
- The answer to "how many chats can this bot open in a week?" is no longer
  `CHATS_PER_DAY × 7`; it is limited only by the bot's own behaviour and the
  person's archival.
- Related docs (`crates/rpc/src/lib.rs`, the MCP tool description, and ADR 0076
  itself) no longer describe a count or rate refusal.
