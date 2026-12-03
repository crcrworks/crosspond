# ADR 0022: A task is a container a bot holds, and the engine only keeps the list

- Status: Accepted (implemented: `zeron_proto::Task`/`TaskStatus`/`TaskThread`,
  the `tasks.json` ledger, `StartTask`/`ListTasks`/`SetTaskStatus`, the
  `start_task`/`tasks`/`update_task` tools, and the frozen criteria a workflow
  task carries).
- Date: 2026-11-30
- Issue: [#47](https://github.com/crcrworks/crosspond/issues/47)
- Builds on: ADRs [0020](0020-thread-first-bot-coordination.md) (threads do the
  work) and [0021](0021-lightweight-workflows.md) (the run records a stage).
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  a task holds the implement thread and the review thread, not one thread; the
  ledger's statuses and its "data, not an executor" rule are unchanged (issue
  #240).

## Context

ADR 0020 made the thread the place work happens: a bot hands a brief to a thread
of its own, the thread owns the changes, and its result comes back as a
`[result for …]` turn. That answers *where* the work runs. It does not answer
*what the person asked for*. After a few turns of work the answer to "what is
that bot doing for me?" lives in a transcript, a handful of thread rows and, at
best, the bot's memory — three places, none of them a list a person can look at,
and none of them what a sidepane can draw (#38).

The obvious wrong turn is to make the task a third kind of executor: a task row
that spawns a run, or that itself advances a state machine with a scheduler
behind it. That is the second planner ADR 0018 warned about, and it duplicates
what a bot plus a thread (ADR 0020) and a workflow run (ADR 0021) already do.
Crosspond has exactly two executors — a bot and a chat — and it should keep
them.

## Decision

1. **A task is data, not an executor.** `zeron_proto::Task`
   (`crates/proto/src/task.rs`) is the durable container of one unit of work:
   `taskId, botId, parentChatId, parentTurnId?, title, status, workflow?,
   workflowRunId?, criteria, criteriaFrozenAt?, threads, createdAt, updatedAt,
   closedAt?`. `TaskThread` is `threadId, chatId, addedAt` — the threads doing
   the work, oldest first, at most twelve (`MAX_THREADS`: more than that is
   several tasks). Nothing in a task starts, drives, schedules or supervises
   anything: a task never runs, its threads do.

2. **`start_task` creates the task and its thread together, and the crash
   window is chosen.** `StartTask {title, brief, workflow?, criteria?, project?,
   parentChatId?, botId?}` starts **one ordinary thread** through exactly the
   machinery `SpawnBotThread` uses — the same `thread_owner`/`start_thread`
   helpers in `crates/engine/src/rpc/bot_threads.rs` (same brief discipline, same
   fan-out and open-thread limits, the same durable write of the row before the
   send, the same `[result for …]` return) — and records the task that holds it,
   in one call. The write order is: thread row, then the workflow run when one is
   attached, then the task row that links them. A crash in that window leaves a
   thread that works and is simply not grouped yet; the reverse order would leave
   a container whose work never started, which is the one shape nobody can fix by
   rereading the transcript. Validation (`tasks::prepare`) runs before the first
   write, so a refused task starts no thread.

3. **The workflow attachment is 0..1, and the criteria freeze with it.** A task
   with `workflow: "development"` opens its run at the template's entry stage with
   the task's own id as the run's `taskId`, so the run's stage, loop counts and
   history belong to this unit of work rather than to whatever chat happens to be
   walking it, and `ListTasks` can show the stage. With a workflow attached the
   `criteria` are **required** and frozen in both rows (ADR 0021 §3): what makes
   this done, agreed before the work started, is read back from the task and
   cannot be rewritten. Without a workflow the task is plain — research, an
   investigation, a one-off — with no stages and no frozen goal. A workflow this
   engine does not bundle is refused by name, and a workflow task with no
   criteria is refused before any thread exists.

4. **A status is where the container stands, not what the work is doing.** The
   five statuses are `open`, `inProgress`, `waitingUser`, `done`, `cancelled`,
   matching the commitment ledger's vocabulary (ADR 0018): `waitingUser` is the
   one that matters — the bot cannot move without the person. `done` and
   `cancelled` close the row, stamp `closedAt`, and keep **every thread it held**:
   closing ends the container, not the work, so the transcript, the checkout and
   the thread rows are untouched. A closed task does not move again (reopening
   work is a new task), and a status the vocabulary does not know is refused by
   name.

5. **The ledger is one device-local file.** `crates/engine/src/tasks.rs` keeps
   `tasks.json` under the profile's store root, beside `bot-turns.json`,
   `bot-threads.json`, `commitments.json` and `workflows.json` (ADR 0011): one
   `State` behind a single mutex, atomic tmp-write/rename per change, a restart
   reopens it as it was. Open tasks are never pruned; closed ones are kept to 90
   days, at most 50 per bot. There is no supervisor and no tick: a task with a
   stale status stays stale until the bot or the person moves it, which is the
   honest record of what happened.

6. **The list is per bot, and the caller is pinned.** `ListTasks {botId?, chatId?,
   open?}` returns a bot's tasks newest first, each with its stage and run (null
   for a plain task) and `open`; that is the sidepane's read (#38), not a stream.
   The tools (`start_task`, `tasks`, `update_task`) are offered only in a bot's
   **own conversation**, marked on the session by `ZERON_BOT_ID`: the
   conversation holds the container, and a thread it started does the work, so a
   thread starts no task of its own (the engine's `bot_conversation` refuses it,
   exactly as it refuses `create_thread`). Every call is pinned to the bot whose
   conversation is calling — the engine reads the calling chat, never a
   parameter — so a bot starts, reads and moves only its own units of work; the
   app's own connection names `botId` and reads all of them.

## Consequences

- "What is that bot doing for me?" becomes a query: a bot's tasks with their
  status, the threads doing them and, for a workflow task, the stage it is in.
  The answer survives a restart, a compaction and a new turn.
- The engine gains no third executor, no scheduler and no per-task state
  machine: a task is a row plus a link, and the only behaviour attached to it is
  the one ADR 0021 already records.
- Because a task has no supervisor, a bot that forgets to close one leaves an
  open row. That is visible (the sidepane lists it, `tasks` shows it) and the
  person can close it; the commitment ledger's `[owed]` wake (ADR 0018) is the
  later hook for nagging about it.
- A task holds threads, not chats: a thread that is reopened is a new row, and
  moving a chat between tasks is not a thing the ledger can express. Fan-out is
  bounded to twelve threads per task, which is why the limit is refused by name
  rather than silently truncated. `StartTask` is the only IPC path that adds a
  thread to a task today, so a task holds exactly the one it started with; the
  store already takes later threads (`attach_thread`, `set_workflow_run`) and
  the limit exists for the fan-out a follow-up tool will expose.
- Criteria freeze only with a workflow attachment. A plain task's `criteria` are
  a note the bot may refine — there are no stages to hold them to — so
  `criteriaFrozenAt` is set only when the task walks a workflow.
- A task is resolved inside its bot's rows: titles are the bot's own words, and
  two bots may each have a task called "fix the importer".
- Criteria are frozen per task, so two tasks walking the same workflow with
  different goals are two rows, not one row edited twice.
