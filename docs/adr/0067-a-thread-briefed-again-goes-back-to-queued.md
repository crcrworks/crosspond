# ADR 0067: A thread briefed again goes back to queued

- Status: Accepted (implemented: `reopen_briefed_thread` in
  `crates/engine/src/rpc/workflows.rs`, called from `push_prompt_to`)
- Date: 2026-12-05
- Issue: [#375](https://github.com/crcrworks/crosspond/issues/375)
- Builds on: [0006](0006-bot-child-threads.md) (a bot's child threads),
  [0022](0022-task-entity.md) (a task's threads),
  [0062](0062-a-runs-reviewer-is-a-first-class-thread.md) (the reviewer's row,
  and the reopen it already did)

## Context

A `BotThread` row is the thread: `ListBotThreads` answers with it, and the
task list, the bot's pane, the archive and the transcript's chips all draw its
`status`. The supervisor (`crates/engine/src/bot_threads.rs`) settles it when
the child's turn ends — `completed`, and the result turn that follows is the
bot's.

A workflow run loops back (`review → fix`), and the engine briefs the
implementer's chat again with `push_prompt_to`, the one funnel every
engine-sent turn goes through. That is a *new turn* in a chat whose previous
turn already settled the row. Nothing moved the row, and the supervisor only
watches open rows, so the task list kept drawing the thread as **Done** —
with the parent task reading `In progress` / `fix` above it — while the chat
was working on the fix.

The reviewer's thread never had this bug: `reopen_review_thread` puts its row
back to `queued` under the new brief's message id, spending the old round's
`settled_at` and `result_turn_id`.

## Decision

**The engine reopens the row of any thread it briefs.** `push_prompt_to`
writes the row back to `queued` under the turn's message id after the command
is queued, with `settled_at` and `result_turn_id` cleared and `created_at`
moved to now (so `status_of` reads the new turn's outcome, not the old one's).
Only a settled row moves — an open thread is already being watched — and a chat
that is no thread at all (the bot's own conversation) has no row to reopen.

This is one rule where the reviewer had a special case: the reviewer's reopen
stays (it also restates the brief, the title and the chip's anchor in the
ledger, which the generic path has no business knowing), and the implementer
now gets the same treatment through the funnel every brief already uses.

## Consequences

- A looped-back implementer thread reads as work in flight (queued, then
  working) in every list that draws the ledger, instead of Done.
- The supervisor reports the fix round's result, not the old round's: the
  cleared `result_turn_id` is what makes the row owe a result again.
- Reopening is idempotent for a thread that was already open, so a brief to a
  thread that never settled does not disturb its row.
