# 0070 — A thread's words carry the subbot that wrote them

- Status: Accepted (implemented: `subbot` on the script-facing session and
  chat rows in `apps/zgx/src/chat.rs` and `apps/zgx/src/sessions.rs`, named by
  `sessions.chat_speaker` in `apps/zgx/ui/account/sessions.luau`,
  `ui/tests/bot_thread_speaker.test.luau` and the lane case in
  `ui/tests/lanes_in_place.test.luau`)
- Date: 2026-12-06
- Issue: [#385](https://github.com/crcrworks/crosspond/issues/385) (amended
  2026-12-06: `worker` threads name `worker`, not the parent bot — the person
  asked for the subbot they are attached to, and the worker is one)
- Builds on: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) (the
  subbot as an identity; the `worker` is the bot),
  [0021](0021-a-bots-conversation-is-speakers-drawn-as-cards.md) (a speaker
  card's attribution comes from the row, never the words),
  [0062](0062-a-runs-reviewer-is-a-first-class-thread.md) (the reviewer's
  thread is a first-class thread of the run)

## Context

ADR 0046 gave a thread an identity of its own: a workflow's implementer and
reviewer run as subbots, and a spawned thread may name one. `Chat::subbot_id`
and `BotThread::subbot_id` record it, and the run's own prompt says who the
run is.

The transcript never read it. `chat.rs`'s `session_value` handed scripts
`bot` (`botId`) and `bot_thread` but not the subbot, and `sessions.rs`'s chat
rows did the same; both UIs built the transcript's speaker from
`sessions.bot_speaker(s.bot)`, and a lane (`lane_tab.luau`) passed no speaker
at all for a subagent tab. So every reply in an implementer's or reviewer's
thread was drawn as the **parent bot** speaking — and with two workflow
threads open at once the person could not tell which one said what. A bot's
own conversation was wrong in the same direction but harmlessly: there the
bot *is* the actor.

## Decision

1. **A chat row says the subbot it runs as — `worker` included.** `subbot`
   joins `bot` on the script-facing session (`chat.rs` `session_value`) and on
   the chat and child rows (`sessions.rs` `child_row` / `top_row`), from
   `Chat::subbot_id` and, where a thread names none, from the bot's implicit
   `worker`: the id `<botId>:worker` (`sessions::thread_identity`). A thread
   that names no other subbot therefore says **`worker`**, not the bot — the
   worker is the identity that ran it, and the person asked to see the subbot
   they are attached to. It is absent where the chat's words are the bot's own
   or nobody's: its user-facing conversations (`botChatKind: "chat"`, and rows
   written before the kind existed that have no parent), a side chat
   (`childKind: "side"`), and a collaboration thread, whose entries name each
   member and whose fallback is its host.

2. **The transcript's speaker reads it.** `sessions.chat_speaker(bot,
   subbot)` answers the subbot's card when the row names one and the bot's
   otherwise, so a caller has one function to reach for and cannot half-migrate
   a surface. The chat page and both `lane_tab.luau` copies pass it (the lane's
   subagent tab no longer passes `nil`, which is what had it name nobody).

3. **The names are the subbot rows', kept once.** `@account/subbots` hands its
   id→name pairs to the sessions store (`sessions.subbots`) as its listing
   lands, and `ensure()` reads that listing once as a transcript mounts. The
   store keeps id and name only: nothing else of a subbot belongs in a
   transcript, and the dependency stays one-way (subbots → sessions), so there
   is no require cycle.

4. **Falling back is the bot, never "A bot".** A subbot id this device has not
   synced, or one since retired, keeps the parent bot's name: the card still
   says who the work answers to. The one exception is the `worker`, which needs
   no row to be read — every bot has it by definition (ADR 0046 §2) — so an id
   ending in `:worker` is named `worker` at once. The seed stays the subbot's
   id when it is known, so two thread cards never look like one voice.

## Consequences

- An implement thread and its review thread read as two speakers, each with
  its own header, in the conversation and in the lanes that open them.
- A thread that names no subbot now reads as `worker` rather than as the bot:
  the identity that ran it, distinguished from the bot's own conversation in
  the same window. The bot's user-facing conversations and side chats are
  unchanged — those are the bot speaking, and say its name.
- Grouped turns (one speaker line per run) follow the same speaker, since the
  card is the row's.
- Mobile's layout still names a bot conversation's speaker from the bot row
  alone; a thread there is not drawn as a bot conversation, so it has no
  speaker card to correct yet. Bringing `subbot_id` into
  `WorkspaceSnapshot` is the change that would, and it is not needed for the
  desktop surfaces this issue is about.
