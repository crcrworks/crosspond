# ADR 0064: A run's position is its task's status

- Status: Accepted (implemented: `TaskStore::reconcile_run` /
  `reconcile_open_tasks` and `standing_of` in `crates/engine/src/tasks.rs`,
  `settle_task` in `crates/engine/src/rpc/workflows.rs`, the boot reconcile in
  `crates/engine/src/lib.rs`)
- Date: 2026-12-05
- Issue: [#339](https://github.com/crcrworks/crosspond/issues/339)
- Builds on: [0022](0022-task-entity.md) (a task is pure data with its threads),
  [0060](0060-the-engine-takes-the-declared-transition.md) (the engine walks the
  run), [0063](0063-a-person-facing-step-wakes-the-conversation-that-started-the-work.md)
  (a step only the person can take is named as such)

## Context

A task's status was the bot's word alone: `SetTaskStatus` moved it, and nothing
else did. That was written when the bot took every step of a walk.

ADR 0060 moved the walk into the ledger, and the two truths drifted apart. In the
first real dogfooding run, workflow run `workflow-bb7e4e46-…` reached `done`
through `merge-done` at 05:26:24Z while task `task-33db74ce-…` still read
`status: inProgress`, with `updatedAt` still at the moment it was created. No
agent was awake to call `SetTaskStatus` — the engine had taken the last move
itself — so the sidepane kept drawing finished workflow work as active, for as
long as the row lived.

The same hole runs the other way, and is quieter: a `confirm` workflow's last
move waits for the person (ADR 0058). The run cannot move, the person has not
been asked by the task, and the task still says work is in flight. A run whose
reviewer escalated has the same shape.

## Decision

1. **The run decides, and the task is written to agree.** While a task is open,
   its workflow run's position is what its status says: a run at the template's
   terminal stage closes the task `done` (with `closedAt`, its threads kept);
   a run waiting on a step only a person can take stands it `waitingUser`; every
   other position is `inProgress`. The answer is *derived* from the ledger
   (`standing_of`) rather than stored, so the boot that reads the rows back
   reaches the conclusion the engine's last move did, without a second table to
   keep in step.

2. **Whose wait it is, is on the record.** `WorkflowAttention.forPerson` carries
   the distinction `attention` already computes (ADR 0063): a `confirm` merge, an
   escalated verdict and an exhausted loop are the person's, and everything else a
   refusal can be — a deliverable still owed, a fan-out to join, a forge step
   that refused — is the run's own thread's. Only the person's wait moves the
   task, so a worker-side exception does not make the sidepane say the person owes
   an answer.

3. **The engine reclaims only its own wait.** `Task.runWaiting` says the standing
   `waitingUser` is the run's word. When the run moves on (which clears the
   attention row) the task goes back to `inProgress` — but a `waitingUser` the bot
   stated stays, because a bot's own "I cannot move without you" is not for the
   run to overrule. A caller's `SetTaskStatus` clears the flag: after that the
   status is the caller's again.

4. **Three places reconcile, and they are all of the places the position
   changes.** Every step the engine takes (`drive`, after the move and after the
   stage the run landed in), a hand-driven `advance`, and boot
   (`reconcile_open_tasks` over every open workflow task, in the engine
   assembly). The boot pass is what makes the rule survive a restart, and what
   repairs rows the dogfooding already left behind.

5. **A closed task is never reopened.** A task closed while its run is mid-stage
   is issue #247's case: the person ended the container, and the ledger does not
   flip it back to `done` or `inProgress` behind them. That rule and #247's are
   two halves of the same statement — while a task is open the run decides, and
   once a task is closed nothing does.

## Consequences

- The sidepane tells the truth without polling: a run that finished shows
  `done`, and a run waiting on the person shows `waitingUser` in the same read
  that draws its stage.
- A task row can be written by machinery the bot did not ask for. The writes are
  logged (`a task's status followed its run`) and named in the ledger, and a task
  ledger that cannot write is a warning rather than an error of the run's own
  move: the run has moved, and the boot pass reads the rows again.
- The rule is one-way. Nothing here starts, drives or reopens work: the
  reconcile reads a run and writes a status, which keeps ADR 0022's "pure data,
  never a third executor" intact.
- #247 still has to define what closing a task does to a mid-flight run. This
  ADR only fixes the direction that was silent: the run moving first.
