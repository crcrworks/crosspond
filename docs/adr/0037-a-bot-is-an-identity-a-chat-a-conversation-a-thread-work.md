# ADR 0037: A bot is an identity, a chat is a conversation, a thread is work

- Status: Accepted
- Date: 2026-12-05
- Issue: #180
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  a bot still owns its chats and identity, but a thread's actor is a subbot;
  a subbot never owns a user-facing chat (issue #239).

## Context

ADR 0009 made a bot a row of the sidebar with **one** conversation: the chat
`Bot.conversationChatId` names, opened by `OpenBotConversation`, woken by mail
and mentions, and the only place a bot's words were read. Every other chat
carrying the bot's `botId` was a **thread** — work the bot handed out — and
threads were what ADR 0006's `SpawnBotThread` made.

That conflates two different things. A chat is a *conversational context*: its
own transcript, its own turn ordering, its own unread count and session state.
A thread is an *execution context*: a workroom for one piece of work, whose
result goes back to whoever asked for it. A bot that ingests a wiki has one
identity — its prompt, memory, skills, MCP servers, instructions and binding —
but needs many conversations, one per article or subject, and mixing them into
one transcript spoils each with the others' context. The machinery also had to
guess: a result, a notification or an automation reply had one place to land,
so work started in a second context reported into the first.

## Decision

1. **The bot owns identity; a chat owns a conversation.** A bot keeps its
   prompt, `MEMORY.md` and `memory/`, its skills, its MCP servers, its
   instructions and its binding (`SetBotBinding`: harness, model, effort,
   sandbox, access). Every user-facing chat of the bot runs **that** identity,
   in its own transcript, session and turn ordering. Memory stays shared
   because it belongs to the bot, not to a chat.

2. **A bot-owned chat says what it is.** `Chat.botChatKind` is `"chat"` for a
   chat the person talks to the bot in, `"thread"` for a worker it started.
   Absent — every row written before this — the main conversation is a `chat`
   and any other chat the bot owns is a `thread`, so nothing is rewritten on
   upgrade and no transcript moves. The proto helper
   `Chat::is_bot_user_chat(main_conversation)` (and `is_bot_user_chat_of(bot)`)
   is the single reading of that rule; the engine's sessions, prompts, model
   default, warm start and RPCs all ask it rather than comparing ids by hand.

3. **`NewBotChat {botId, title?, chatId?}` makes one more.** It creates a chat
   on the bot's device, with the bot's configuration and its home folder, marks
   it `botChatKind: "chat"`, and names it (given `chatId`, it is idempotent).
   The sidebar's `+` on a bot's row calls it and opens the answer. A chat made
   this way is a user-facing chat from its first row, not a thread promoted
   later.

4. **`SetBotBinding` reaches every chat of the bot.** A bot's binding is the
   bot's, so writing it applies to each user-facing chat (`bot_user_chat_ids`,
   skipping a chat with a turn in flight), and the engine's model default gate
   and its pane model picker apply to all of them, not only the main
   conversation.

5. **Work returns to the chat that asked.** A question is recorded by *bot*
   (`reply_wait(question_bot)`) with the `sender_chat_id` it was asked in, and
   an answer is delivered to that chat while it is still a live user-facing chat
   of the bot; the main conversation is the fallback when it is not, and the
   default address for automations, notifications and work with no more
   specific origin. A thread a chat starts is parented by that chat, and its
   `[result for …]` turn lands there.

6. **The desktop sidebar draws the tree, and nothing else joins the list.** A
   bot's row carries its user-facing chats (main conversation first) as rows
   under it; none of them is a row of the person's own session list any more.
   `SessionRow` says which it is (`is_bot_conversation`, `is_bot_user_chat`,
   `is_bot_child_thread`), so one pass builds the tree. (Revised by
   [ADR 0043](0043-the-sidebar-tree-is-chats-and-a-thread-is-never-a-row.md):
   the tree carries no thread row at all — a thread's work is read in the chat
   that started it.)

7. **Platform-neutral data model.** The kind is a `Chat` field written through
   the doc registry (`botChatKind`), and `NewBotChat` is an engine RPC, so
   mobile reads the same model and gets its own surface later.

## Consequences

- The engine distinguishes "the bot's conversation" from "a chat of the bot"
  everywhere it matters: `message_bot`'s destination, the mention turn, the
  reply expectation's recipient, `bot_of_conversation` (which now prefers the
  chat's own `botId` and falls back to scanning bots for legacy rows), the warm
  start's home folder, and the model default.
- A bot's chat can be archived or answered independently; archiving still
  refuses a bot's main conversation, and a thread still starts no grandchild.
- Existing tests and fixtures that gave a bot one conversation keep working:
  the kind is absent on those rows, which reads as the main conversation.
- The pane, the mention picker and the mobile sidebar still speak of *the*
  conversation; a follow-up can point them at the chat in hand (#181–#183).

## Alternatives

- **More bots instead of more chats.** Cheap, but wrong: identity, memory and
  binding would have to be duplicated, and a bot's knowledge would fragment.
- **Threads promoted to chats.** Loses the distinction between a workroom and
  a conversation, and leaves the result-routing question unanswered.
- **A separate `bot-chats.json` ledger.** A field on the chat's own row travels
  with the doc (and to mobile) with no second source of truth to reconcile.
