# ADR 0062: A run's reviewer is a first-class thread of the chat that did the work

- Status: Accepted (implemented: `register_review_thread` /
  `reopen_review_thread` in `crates/engine/src/rpc/workflows.rs`, and the
  descendant read in `list_bot_threads`)
- Date: 2026-12-05
- Issue: [#340](https://github.com/crcrworks/crosspond/issues/340)
- Builds on: [0006](0006-a-bot-hands-work-to-threads-of-its-own.md) (a bot's
  child threads), [0022](0022-a-task-holds-the-threads-that-do-it.md) (a task's
  threads), [0046](0046-a-workflow-names-roles-not-subbots.md) (the reviewer
  subbot), [0240-era review continuity] — the reviewer thread persists across
  rounds

## Context

The workflow's reviewer ran in a real chat — read-only, supervised, the reviewer
subbot's identity — but it was *recorded* nowhere the thread model reads. The
ledger (`workflows.json`) knew it as a `WorkflowThread{role: "reviewer"}` row,
which is what the verdict's identity check needs; nothing else did. No
`bot-threads.json` row meant `ListBotThreads` never answered with it, and no
`TaskThread` meant the task's thread list held only the implementer. In the app
the reviewer was invisible: a task mid-review showed one row, and the reviewer's
transcript could not be opened from the task at all.

That is the kind of model work the thread primitive exists to carry. The rule
the issue restates — all model work runs in first-class, user-visible threads —
is what a `BotThread` row *is*: the registry `ListBotThreads` answers from, the
supervisor that sends the first brief and reports the settle, and the
`[result for …]` turn that lands in the chat that started it.

## Decision

1. **The reviewer's chat is registered as a first-class thread.** When
   `open_review` builds the review chat it also writes a `BotThread` row —
   parent = the run's own chat, so the implement → review edge is the row's
   `parentChatId` — with the subbot it runs as (absent for the `worker`, as any
   thread reads) and the binding the chat was configured from. The task that
   holds the work gets a `TaskThread` for the reviewer's chat too, so
   implementer and reviewer are one task's threads.

2. **The row is born sent.** A spawned thread's row starts unsent and the
   thread supervisor sends its brief — adding a worktree to the run's request.
   The reviewer's brief is the workflow's own (`send_review_brief`: the frozen
   criteria, the deliverables, the one call it may make), and its cwd is the
   run's checkout — neither is the supervisor's to decide. So the row is written
   with `sent_at` and the brief's `message_id` already stamped, and the
   supervisor's half that stays is the one every thread gets: it watches the
   turn's end and queues the `[result for …]` turn into the chat that did the
   work. A reviewer thread from before it was listed is given its row on the
   next round's brief.

3. **A new round reopens the same row.** The reviewer is one chat and one
   ledger thread across rounds (its memory of earlier findings is the point);
   its first-class row goes back to `queued` under the new brief's message id,
   with `created_at` re-stamped so the last round's finished turn cannot settle
   it early, and `settled_at` / `result_turn_id` cleared so the next verdict is
   not reported as the old round's result.

4. **A conversation's thread list carries threads of its threads.**
   `ListBotThreads {chatId}` answers the rows parented to the chat *and* to any
   of its descendant chats — the reviewer is parented to the task's working
   chat, one level down — so the conversation's list, the task's rows and the
   archive all see the bot's work without the reviewer needing to masquerade as
   the conversation's own child.

## Consequences

- A task mid-review shows both rows — the implementer working or paused, the
  reviewer reading — and either transcript opens from the task's detail or its
  tray row, during the review and after it.
- The reviewer's settle delivers a `[result for …]` turn to the implementer's
  chat, as any thread's does; the verdict it may have recorded still moves the
  run through the workflow ledger, which is unchanged.
- `#242`'s woven timeline reads the same stores it already reads: the reviewer
  arrives as ordinary thread data, not a special case.
