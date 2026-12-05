# ADR 0065: A run's threads chip on the conversation turn that started the task

- Status: Accepted (implemented: `chip_chat_id` / `chip_turn_id` on
  `BotThread` in `crates/proto/src/bot_thread.rs`, filled by
  `register_review_thread` / `reopen_review_thread` in
  `crates/engine/src/rpc/workflows.rs`, read by
  `ui/screens/chat/session.luau`)
- Date: 2026-12-05
- Issue: [#352](https://github.com/crcrworks/crosspond/issues/352)
- Builds on: [0006](0006-bot-child-threads.md) (a bot's child threads),
  [0032](0032-a-bot-conversation-reads-as-speakers-and-its-machinery-folds-backstage.md)
  (the transcript's rows), [0062](0062-a-runs-reviewer-is-a-first-class-thread.md)
  (the reviewer's row and its implement → review parent)

## Context

ADR 0062 made a run's reviewer a first-class thread: a `BotThread` row whose
`parentChatId` is the chat that did the work, so the implement → review edge is
the row's own parent, and `ListBotThreads` answers it one level down. The
review then appears in the task's detail, the pane's rows and the archive.

It did not appear in the bot's main transcript, where a thread the bot started
draws a chip (`ui/ds/thread_chip.luau`, issues #234, #256). A chip is drawn on
the reply that answers the turn a thread's row names: `threads_of(turn)` in
`ui/screens/chat/session.luau` matches the row's `parentTurnId` against the
transcript's own turns. The reviewer's row breaks that assumption twice over —
its turn is a message of the *implementer's* chat (`current_turn(parent.id)`),
which the conversation's transcript never holds, and its parent is that chat,
not the conversation.

The row's parent cannot move to fix this: the implement → review edge is what
ADR 0062 decided, and the task's thread list and the reviewer's own cohort
read it. The place the chip belongs is a second fact about the thread, not a
correction of the first.

## Decision

1. **A row says where its chip stands, when that is not its parent turn.**
   `BotThread` gains `chipChatId` and `chipTurnId`, both optional. Absent — a
   spawned thread, and every row written before this — reads as the row's own
   `parentChatId` / `parentTurnId`, exactly as before, so an upgrade rewrites
   nothing.

2. **The engine fills them from the task the run walks.** A task already
   records the turn of the conversation that started it (`Task.parentTurnId`,
   set from the thread the task adopted). `register_review_thread` writes the
   reviewer's chip against that turn — and `reopen_review_thread` rewrites it
   each round, since the same thread is re-briefed in place. A run walking a
   chat with no task of its own (`chat:<id>`) has no such turn: its reviewer
   keeps the spawn's place rather than a chip nowhere.

3. **The transcript reads the anchor as a second way into a turn's chips.** A
   row is a turn's chip when its `turn` matches, or when its `chipTurn` does
   (and its `chipChat`, when named, is the chat shown). Nothing else about the
   chip moves: it is still drawn on the bot's reply, it still says the
   thread's state in `ds/status`'s language, and a click still opens the
   thread's chat.

## Consequences

- A review the engine opens shows in the bot's main transcript as any thread
  the bot started does — `Working` while the reviewer reads, `Done` once the
  verdict lands — and its click opens the reviewer's lane.
- The anchor is data on the row, so the app needs no second read of the task
  list to draw the chip, and a task that never had a starting turn (an
  automation, a wake with no reply) simply gains no chip, as before.
- The edge ADR 0062 decided is untouched: the reviewer is still parented to
  the chat that did the work for the task's rows, the archive and the result
  turn.
