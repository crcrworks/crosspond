# ADR 0006: A bot's child threads are chats, and their result comes back as a turn

- Status: Accepted (implemented for spawning, watching, the result turn, the
  `create_thread` tool and the two fan-out limits; the shell shows them in the
  composer's native subagents tray and the right sidebar's archive, both reading
  `ListBotThreads` — [ADR 0015](0015-bot-threads-ride-the-native-subagents-tray.md))
- Date: 2026-11-29
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the identity a thread runs is a subbot (the bot's `worker` by default), so
  decisions 2–3 read "the subbot"; the chat, the brief and the result turn are
  unchanged (issue #239).

## Context

Bots delegate. That is the whole point of a bot holding a conversation instead
of answering once: it hands a coding task to work of its own, goes on with what
else the person asked, and reports the outcome in its own voice. Issue #6 asks
for exactly that loop, closing:

> user asks a bot for a small coding task in a scratch repo; the bot spawns a
> child thread (in a worktree using the existing `0ndb` machinery); the child
> completes; the parent bot receives the result and reports it to the user in
> its own voice.

Two mechanisms already existed, and the decision is which one the loop is built
on:

- **Delegation** (`crates/engine/src/delegation.rs`, `delegated-tasks.json`):
  a *chat* hands work to a subagent chat and is woken **mid-conversation** with
  a `[Delegated work …]` results message. Its delivery goes through
  `DocHost::deliver_wake`, which writes a synthetic message into the caller's
  chat and is refused while that chat has a turn in flight.
- **The bot turn queue** (`crates/engine/src/bot_turns.rs`, `bot-turns.json`):
  a bot's *next turn*, written durably before anything acts on it, labelled
  with why it happened, and delivered exactly once — deferred, never dropped,
  while the bot is busy.

A bot's result is the second kind. The bot does not need an interjection inside
a turn it is already writing; it needs the next turn, with the same durable
delivery, the same busy-deferral and the same exactly-once story as
`[message from …]` already has.

## Decision

1. **A child thread is an ordinary chat, and its row is a `BotThread`.**
   `SpawnBotThread` makes the chat on the bot's device with
   `parentChatId` = the bot's conversation, `childKind` = subagent, `botId` =
   the bot, the bot's binding as its config, and the parent's `cwd`. The thread
   itself is a chat: run journal, boot recovery, steering, worktrees, diffs and
   previews all apply unchanged, and there is no second execution model.
   `zeron_proto::bot_thread::BotThread` (`bot-threads.json`, beside
   `delegated-tasks.json`) records what the chat row cannot: which turn of the
   bot started it, the brief, its state, and whether the result has been handed
   back.

2. **The child inherits the bot, not the bot's coordination rules.**
   `botId` on the chat means the engine prepends `BotStore::prompt` to every run
   — identity and `MEMORY.md`, and (only in the bot's own conversation)
   `BOTS.md`. A thread therefore knows what the bot knows and does not start
   answering the person as the bot (ADR 0004's separation, now with a caller
   that exercises it). `MEMORY.md` is read as the run starts, so an external
   edit reaches the next thread without a restart.

3. **Inheritance is the bot's binding, and it is not wider than the parent.**
   The chat's config is `bots::conversation_config(&bot.backend)` — harness,
   model, effort — and the bot's conversation is what caps its access. Nothing
   in the spawn call can ask for another provider, model or access level, so a
   bot that runs supervised cannot start a thread that asks nothing; that is
   structural here rather than a check on user input. Native parity is
   unchanged: a model the backend does not offer fails at the run, named.

4. **The engine starts the thread; the tool only asks — and the bot is the
   only thing an agent can ask as.** `create_thread` is offered to an agent only
   in a bot's own conversation (the engine stamps `ZERON_BOT_ID` on that run's
   server, `crates/mcp/src/tools/bot_threads.rs`), and it calls
   `SpawnBotThread` / `ListBotThreads`.

   Both methods **are** on the agent token's allow-list
   (`zeron_rpc::agent_allowed`): a bot's run has to be able to start its own
   thread, so the tool cannot work without them. What makes that safe is the
   engine's own gate in the methods, not the allow-list: for `Caller::Agent` the
   `botId` (and the conversation the result goes to) is **overwritten with the
   bot whose conversation is calling**, and a chat that is not a bot's
   conversation is refused by name. The tool therefore sends no `botId` at all,
   and a caller cannot start a thread as another bot, read another bot's
   threads, or pick a wider binding — the child's config comes from the bot row.
   Listing is scoped the same way: an agent's `ListBotThreads` reads its own
   conversation's threads whatever it named.

   "The bot's conversation" is read the way a run's identity reads it
   (`bot.conversationChatId == callingChat`), not as "carries this `botId`":
   a child thread *does* carry it, which is how it runs as the bot, and that
   must not make it a second place work is handed out of. So a child chat is
   refused by name — the feature is one level deep, deliberately, and both
   methods say so rather than the boundary resting on an unstated reading.

   So the brief discipline can be a prompt (below) rather than a parser: the
   caller cannot widen anything by what it writes, and what it can start is
   itself.

5. **The brief is one paragraph, and the discipline is stated where it is
   read.** `BotStore::prompt` appends `bots::BRIEF_DISCIPLINE` to a bot's main
   conversation only: under 100 words, link existing state instead of copying
   it, leave the approach to the thread, follow-ups carry only the change.
   The thread itself is told the other half — its final reply *is* its result
   and goes back by itself; it must not message the bot to report. Both are
   guidance, deliberately, because a rule the harness cannot enforce is better
   written as the shape the model is asked to fill.

6. **The result is a turn, queued once.** `bot_threads::Supervisor` watches
   each open thread by its chat's session row (the same evidence rules as
   delegation: a stale row says nothing, a turn that ended into a wait is not
   done, an engine's own interruption that `resumes` is not over). When its
   turn ends it reads the child's final words from the transcript and enqueues
   a `TurnLabel::Result { about: title }` turn in the bot's conversation —
   through `BotTurns`, so it inherits the queue's durability, its busy
   deferral and its exactly-once boot reconciliation. The body quotes the
   child's words (`delegation::quoted_result`) and quotes label-shaped text
   inside them (`bot_turn::quote_labels`), so a child cannot forge the framing
   or open another thread's result.

7. **The send is claimed before it is handed over, and boot decides the
   window.** A thread row is written before anything runs. The supervisor marks
   `sentAt` **before** queueing the `Run`, and the `Run`'s `message_id` is the
   thread's own. At boot a row whose message is in the child's transcript is
   sent (nothing more to do); one whose message is not, and whose claim is
   older than a few seconds, is sent again — once. Where delegation writes a
   delegation message and retries it, this row is idempotent by construction:
   `dispatch_queued` writes the user entry under the row's id, so a retry
   cannot produce a second brief.

8. **Fan-out is bounded by what a bot has open, by name.**
   `OPEN_PER_BOT = 6` counts a bot's threads across turns, and a settling thread
   gives its slot back. It refuses with the reason and the current count rather
   than trimming silently. Writing is still single-threaded where it matters
   (Cognition's "Multi-Agents: What's Actually Working"; sequentially dependent
   work parallelised is up to 70% worse, Kim et al.), so a bot that wants more
   is told to do it itself instead.

   The per-turn cap (`FANOUT_PER_TURN = 3`) was **removed** by issue #453: it
   refused ordinary work — a thread stopped and restarted as another subbot, a
   `start_task` after a `create_thread`, a turn whose `parentTurnId` never
   advanced, which blocked the bot for the whole session — and it duplicated a
   bound the open cap already makes. The open cap is the guard against a runaway
   loop, and it is configurable: per device, and per bot over that (issue #406,
   `SetThreadLimits` / `SetBotThreadLimits`).

9. **A thread on code gets its own worktree.** When the bot's conversation has
   a project whose folder is a git checkout, the `Run` carries a
   `WorktreeSpec` (`repoPath` = the project folder, `base` = the parent's
   branch or `HEAD`), which the host materializes at drain time — the existing
   `0ndb` path, not a new one. A conversation with no repository runs in the
   folder it already had.

## Consequences

- The loop closes end to end: `crates/engine/tests/bot_threads.rs` runs the
  whole thing against a real `EngineCore` — spawn, brief, child run, result
  turn, the bot's own turn on it — plus a restart between the row and the send,
  the two limits, and every refusal.
- The engine, not the tool, decides *as whom* a thread starts: an agent's
  `botId` is replaced by its own conversation's bot, so the allow-list entry is
  a capability of the bot, not of the model.
- A result is exactly once because the queue is: the thread is marked reported
  in the same change that queues the turn, and the turn's own delivery is the
  queue's problem (ADR 0005).
- A child's question does not wake the bot mid-turn. It reads `awaitingInput`
  in `ListBotThreads`; the person can answer it in the thread, and the bot hears
  about the outcome when the thread ends. Delegation's `[question]` wake is not
  reused: a bot's answer belongs in a turn, not in someone else's.
- Archived or deleted threads settle as `cancelled` with the reason in their
  row — the same rule the queue applies to a chat the person closed.
- Deliberately not in this change: the shell's right-sidebar archive (it reads
  `ListBotThreads`; the composer shows the same rows in its native subagents
  tray, ADR 0015), follow-ups on an existing thread (the `brief` of a second
  spawn), the workflow engine's review sessions, and the commitment ledger.
