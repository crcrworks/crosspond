# 0084 — A bot has no main conversation

- Status: Accepted
- Date: 2026-12-11
- Issue: [#425](https://github.com/crcrworks/crosspond/issues/425) (Phase 3)
- Follows: [ADR 0074](0074-a-bots-row-opens-its-dashboard.md) (Phase 1: the
  row opens the Dashboard; Phase 2: the bot's own `dashboard.luau`),
  [ADR 0078](0078-one-to-one-bot-delegation-is-a-chat-of-the-target-bot.md)
  (a one-to-one hand-off names a chat)
- Retires: [ADR 0045](0045-a-bots-main-conversation-is-its-row-not-a-row-under-it.md)
  (the main conversation is the bot's row)

## Context

`Bot::conversation_chat_id` was one chat doing four unrelated jobs: the
person's conversation with the bot, the address automation cards and run
results landed at, the address `[owed]` commitment wakes, `[mention]` answers
and bot-to-bot mail were delivered to, and the bot's default working context.
One transcript mixed three kinds of thing, grew without bound, and made every
piece of machinery depend on a row a bot might not have.

Phase 1 (`/bot/:id`) and Phase 2 (the bot's own `dashboard.luau`) gave the bot a
surface that does not need a conversation. This phase removes the role.

## Decision

1. **The field is gone.** `Bot` no longer carries `conversation_chat_id`, the
   registry stops writing `conversationChatId`, and nothing reads it as an
   address. A chat is a chat of a bot's because its own row says so
   (`botChatKind: chat`), not because the bot's row names it — a row written
   before the kind existed reads as it always did: a bot-owned chat with no
   parent was the bot's conversation, and one with a parent is a thread it
   started (`Chat::is_bot_user_chat`).

2. **A wake names its chat.** Nothing routes work into "the bot's chat" any
   more. Each wake resolves the chat it belongs to, in this order:
   - **Automations**: the chat that made the automation, when the automation's
     `surface` says it is read there, and that chat is still live on the bot's
     device; else the bot's **workroom**.
   - **Commitments (`[owed]`)**: the chat the obligation was raised in, while
     it is still there and open; else the workroom.
   - **Reply waits**: the chat that asked; else the workroom.
   - **Mentions**: the bot's own chat when it was mentioned in one, else the
     workroom — and the answer is still posted into the chat that named it
     (`bot_mentions`), so a mention works from any transcript.
   - **Threads** (`SpawnBotThread`): the parent is named by the caller; a
     caller that names none gets the bot's newest conversation, or the
     workroom when the bot has none.
   - **A one-to-one `MessageBot`** stays the rule ADR 0078 set: a named chat,
     else the pair's recorded chat, else the single chat the target has.

3. **A bot's workroom is machinery's, not a conversation.** The engine derives
   its id from the bot's (`bot-workroom-<botId>`, `bot_chat::workroom_chat_id`)
   and makes it on first use: on the bot's device, configured with its binding,
   working in its home, `botChatKind: thread`, so no list draws it as a chat
   (`Chat::is_top_level` excludes it). It is one per bot, not one per run, and
   it is where unattended work leaves a transcript the Bot Dashboard can read.
   It is *not* a default: no caller is handed it when a more specific chat
   exists, and nothing stores it on the bot row.

4. **Automations run in the background, recorded on the Dashboard.** A run is a
   turn on the bot's durable queue in the chat it resolved (the chat that made
   the automation, or the workroom), and its evidence — status, due slot,
   reason, result, the chat it ran in — is the run ledger the Bot Dashboard
   reads (`ListAutomationRuns`, `bot_sections.Automations`). A new
   `Automation.surface` chooses where it is read:
   - `dashboard` (default): nothing is posted into any chat; the card is not
     written and no conversation moves.
   - `chat`: the card lives in the chat that made the automation and the run
     reports there, so the person reads the work where it belongs.
   The field replaced `thread` (`child`/`main`); a row written by an older
   build is decoded by the same lenient rule (`child`/`background` →
   `dashboard`, `main`/`conversation` → `chat`), so an existing automation
   keeps the behaviour it asked for.

5. **A bot is created without a conversation.** `CreateBot` makes the row and
   its home only. The settings bot still seeds one first chat (the person needs
   somewhere to be greeted) and a chat made by the person or the bot itself is
   `NewBotChat` / `NewBotConversation`, both of which say
   `BotChatKind::Chat` outright. `OpenBotConversation` survives as the
   clients' "open this bot" call: it opens the bot's most recently moved
   conversation, and makes one (as `NewBotChat` would) only when there is none.

6. **Existing main conversations are demoted, never deleted.** On the first
   boot after the upgrade, `RegistryDoc::migrate_bot_conversations` takes each
   bot row's legacy `conversationChatId`, archives that chat, stamps it
   `botChatKind: chat` (so it stays a readable chat of the bot) and clears the
   column. The transcript is untouched: the person finds it on the bot's
   Dashboard's Conversations and in the Archived shelf, and can unarchive it as
   an ordinary chat. The column is cleared in the same write, so a second boot
   migrates nothing; a peer that still writes it is cleared the same way.

## Consequences

- A bot with no conversation has a working Dashboard, automations that fire,
  obligations that wake it, and mentions that reach it.
- The sidebar's bot row draws every chat under it and no chat is singled out;
  its unread count and running threads are the sum of its chats'. The
  Dashboard's Conversations list has no "Main conversation" mark and the header
  has no link to one.
- The Bot Dashboard's automations list reads the runs' ledger instead of a
  chat's card: a background automation shows its last run (status, result) on
  the Dashboard, and a surfaced one additionally shows its card in the chat
  that made it.
- A bot's unattended transcript lives in one place (the workroom) and is
  bounded by the automation ledger's own pruning rather than by a conversation
  that grew forever.
- `[owed]` wakes and reply waits no longer land in a conversation the person is
  reading "by accident": they land where the obligation belongs, and the
  Dashboard reads the rest.
- A client that still sends `conversationChatId` to `CreateBot` gets that chat
  made as one of the bot's chats; a client that reads it back gets `null`.
