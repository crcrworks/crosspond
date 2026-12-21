# 0078 — One-to-one bot delegation is a chat of the target bot, not a collaboration thread

- Status: Accepted (implemented: `MessageBot`'s `chat`/`chatId`/`createChat`
- Amended by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — one-to-one contact is a direct room holding both bots; the old collaboration thread concept is retired.
  in `crates/engine/src/rpc/bots.rs`, the `message_bot` schema and
  descriptions in `crates/mcp/src/tools.rs`, and the bot prompt in
  `crates/engine/src/bots.rs`)
- Date: 2026-12-08
- Issue: [#470](https://github.com/crcrworks/crosspond/issues/470)
- Supersedes: ADR 0008's errata (issue #273) — the line that made a
  collaboration thread the default for anything with another bot that the person
  is involved in, a single question included.
- Follows: ADR 0074 (#425 Phase 1) and the Phase 3 removal of the main chat.
- Amended by: ADR 0088 (#699) — `message_bot` with no `chat` now opens a new
  user-facing chat of the target instead of reusing the pair/single chat, and
  hidden background chats are retired.

## Context

Issue #273 (ADR 0008's errata, and the ADR 0036 amendment beside it) moved one
bot's question to another out of mail and into a collaboration thread: the
person then reads the question and the answer in one visible transcript instead
of a relay across two conversations. That was right for what the person is
involved in, but it made a **collaboration thread the transport for one bot
handing work to one bot** — a shared, multi-speaker surface carrying a two-party
job. A thread is a group surface: members, a turn budget, whose turn it is, an
`outcomeMode`, a shared transcript the host has to close. Wrapping a one-to-one
hand-off in all of that is more machinery than the work needs, and it puts the
work in a chat that belongs to the *host*, not to the bot doing it.

Issue #425 (ADR 0074, Phase 1; Phase 3 follows) meanwhile retires the bot's
implicit `main chat` / `conversation_chat_id` as the default address for
everything. So the fix cannot be "send one-to-one work to the target bot's main
conversation": that would reintroduce exactly the default chat #425 removes.

## Decision

**One bot delegating to one bot works in a chat of the target bot's, named
outright, and continues in it.**

1. **`message_bot` addresses a chat, not a bot's inbox.** `MessageBot` takes
   `chat`/`chatId` — one of the target bot's *user-facing* chats (`Chat::
   is_bot_user_chat_of`: its main conversation or an additional `NewBotChat`
   chat, never a thread it spawned, never a chat of another bot). The request
   lands there, the target's own turn runs there with its own identity, and the
   answer returns to the chat the question came from (issue #180's rule, kept).

2. **The first message may make the chat; nothing is made on a guess.**
   `createChat: true` with `chat` naming an id makes that chat the way
   `NewBotChat` makes one — the target's device, its binding, its home, marked a
   chat from its first row — so a delegating bot with no chat yet to work in
   spawns one deliberately rather than being handed a default. A named id that
   already exists and is not the target's is refused; a chat an id points at
   that is archived is refused.

3. **With no chat named, a durable record decides — never a default chat.**
   *(Amended by ADR 0088: for a non-reply message with no `chat`, the engine
   now opens a new user-facing chat of the target and returns its id; the
   durable pair record remains the fallback for an expectationless
   `reply: true`, which never creates a chat.)* The queue remembers the chat a
   pair last exchanged in (`BotTurns::record_pair`, written both ways when a
   message is queued and kept after the turn settles, because a settled turn
   has no row left to route on), then a still-open wait's ledger row, then the
   single chat of the target's that exists. More than one candidate with no
   record is not a guess: the caller names the chat. This is how a reply
   continues the intended chat without opening a fresh one, and it never falls
   back to `conversation_chat_id`, so it does not depend on, create, or restore
   a bot's default chat — #425 Phase 3 drops that field with nothing here to
   change.

4. **A collaboration thread is narrowed, not removed.** It stays the shared
   surface for what genuinely involves more than one bot, or the person
   following the exchange as it happens: members, addressing, identity,
   `outcomeMode`, the turn budget, the close. Its prompt, tool descriptions and
   the bot's own `## Other bots` section now say *that* is what a thread is for,
   and that one bot's job is a chat of that bot's, rather than that a thread is
   the default.

5. **The reply and follow-up semantics are the queue's, unchanged.** The send
   returns at once; the answer arrives later as a `[reply from …]` turn;
   `expects_reply`/`expectationId` still open and close the durable wait. Only
   *where* the turn lands changed.

Bounds are reused, not invented: `createChat` goes through the same
`create_chat_hosted` + `set_chat_bot_as` a `NewBotChat` does, so a bot's chats
and threads are counted and limited exactly as the app's are, and no new cap was
added.

## Consequences

- A one-to-one delegation is visible to the person as a chat of the bot doing
  the work, where the request, the answer and the next ask sit together —
  instead of a thread the host opened and has to close.
- The delegating bot must keep the `chatId` its receipt carries and pass it on
  each follow-up; the tool's receipt and note say so.
- A bot with no chat and no record is asked which chat to use; the previous
  silent "its main conversation" is gone from the one-to-one path. Rows written
  before this keep working because the pair's record (or the single chat) is
  what routes.
- Collaboration threads keep every guarantee ADR 0036 gave them; only the
  *default* reading changed, so a multi-party discussion is the reason to open
  one, not a single question.
- `Bot::conversation_chat_id` is untouched by this decision and unused by the
  one-to-one path, so #425 Phase 3 can retire it without revisiting #470.
