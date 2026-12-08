# 0052 — A review is the reviewer subbot's thread, and the ledger records which one

- Status: Accepted (implemented: the role on a stage contract in
  `crates/proto/src/workflow.rs`, the review thread in
  `StartWorkflowReview` and `crates/engine/src/workflows.rs`, the
  `workflow_review` / `workflow_verdict` tools, the bundled skill, the
  workflow section of `ARCHITECTURE.md`, unit and engine integration tests).
- Date: 2026-12-03
- Issue: [#240](https://github.com/crcrworks/crosspond/issues/240)
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)'s
  [2026-12-05 amendment](0046-subbots-are-bot-entities-that-act-in-threads.md#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365)
  — decision 6's binding is the **account's** (one per role), not a bot's row's
  (issue #365); everything else here stands.
- Implements:
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) §5, §7, §8 and
  its memory amendment.
- Supersedes in part:
  [0025](0025-output-contracts-and-a-separated-judgment.md) — the engine-built
  judging chat, its `ZERON_WORKFLOW_JUDGE` marker and the per-judgment `model`
  option give way to the reviewer's own thread; the deliverable contracts, the
  verdict row, the scores and "the context that did the work cannot judge it"
  are kept.

## Context

ADR 0025 made review a separate context by *construction*: when a judged stage
needed a verdict, `StartWorkflowJudgment` built a chat — read-only, supervised,
no bot, marked `ZERON_WORKFLOW_JUDGE` — and the ledger refused a verdict from
the chat that did the work. Separation was real but thin and deliberately
ephemeral: the judging chat was made per stage and per round, remembered
nothing, and was "independent" only because the engine said so and because the
caller could name a different registry model.

ADR 0046 replaces the mechanism with an identity: a subbot acts in threads, a
workflow template names roles rather than subbots, and implement and review are
separate threads of the same task. Its §7 says the review thread persists across
one task's review rounds (a reviewer has to remember its own findings to verify
a fix) and is fresh across tasks; §8 says a verdict counts by structure — the
run's ledger records the reviewing thread and subbot — and that the implementer
is not offered the verdict tools at all.

This ADR records how #240 carries that into the workflow machine: what the run
keeps, how a review thread is opened, how a role resolves, and what the ledger
will and will not accept.

## Decision

1. **A stage contract may name a role, and never a subbot.** `StageContract`
   gains `role: Option<String>` (`contracts: stage, role?, produces, judged,
   fanout`). The bundled `development` template names `implementer` on
   `implement` and `fix`, `reviewer` on `review` and `merge-proposal`, and none
   on `done`. A template that names no role is walked by the run's own chat, as
   every stage was before subbots, so a bot-written YAML keeps working
   untouched. The role is resolution data, not a binding: the same template
   runs under whatever subbots each bot has. Judging is the reviewer role
   whatever a judged stage's contract names — a bot-written stage with
   `judged: true` and no role (or a role of its own) is reviewed the same way,
   which is also the compatibility rule: such a stage was reviewable before
   subbots and stays reviewable now.

2. **The run records its threads, not a judgment.** `WorkflowRun.judgment` is
   replaced by `threads: [WorkflowThread {role, chatId, subbotId?, startedAt,
   sentAt?, briefedStage?, briefedVisit?}]`. Starting a run records the entry
   stage's thread (the run's chat, role `implementer`); opening a review
   records the `reviewer` thread and the subbot that runs it. `briefedStage`
   and `briefedVisit` say which visit of which stage the thread's latest brief
   was for, so a later round can tell a new request from a repeat. The old
   `WorkflowJudgment` row and its `model` / `modelLabel` / `modelRequested`
   fields are gone: a review no longer runs on a registry purpose label, it
   runs on the subbot's own model configuration (ADR 0046 §5).

3. **A review thread is a chat of the task, run as a subbot.** The tool is
   `workflow_review`; the call is `StartWorkflowReview {run?, subbot?}`. It
   creates a child of the chat that did the work, in that chat's checkout,
   carrying the bot's id and the resolved subbot's id, configured `read-only` and
   `supervised` with no plan and no bot authority, titled
   `Review · {stage} · {task id}`. The brief is the frozen criteria plus the
   stage's deliverables by name and file — never the implementer's transcript.
   Its session is stamped `ZERON_WORKFLOW_REVIEW=<run id>`, which offers
   `workflow_state`, `workflow_skill` and `workflow_verdict` and nothing that
   writes or moves. The chat row makes it a bot's chat; the marker makes it a
   review context, and the marker wins: a review thread is not a bot workspace
   even though it runs as one of the bot's subbots.

4. **One reviewer thread per run, briefed again for each round.**
   `begin_review` is idempotent for the same stage's reviewer, and
   `workflow_review` returns the open thread rather than starting a second one,
   because a reviewer verifying a fix must remember what it found. The thread
   is not retired when its verdict is spent: the next round (`fix → review`) or
   the next judged stage (`review → merge-proposal`) is a new brief in the same
   thread — the frozen criteria, the stage's deliverables and the round it is
   for — and the brief is sent whenever the thread has not been briefed for the
   current stage *visit*, since the loop revisits `review`. A duplicate request
   for a visit the thread already has is answered without a second brief. Within
   one task it lives as long as the task's run; across tasks it is fresh. A run
   that already reviews in another chat refuses by name (`already reviews in
   thread …`), and a verdict for a stage that already has one is refused
   (`another review would judge the same work twice`).

5. **A verdict counts only from the run's recorded reviewer thread.** The
   ledger refuses, naming each: a verdict offered by the work chat ("the context
   that did this work cannot judge it"), a run with no `reviewer` thread
   recorded ("start the reviewer thread with `workflow_review`"), a chat that is
   not the recorded thread, and a recorded thread whose subbot does not match.
   The implementer's thread is not offered the verdict tool at all. This is
   ADR 0046 §8's structural identity: the guarantee no longer rests on a chat id
   the engine invented, but on the thread and subbot the run itself recorded.

6. **The role resolves to a subbot, and the caller may name one.** `subbot` on
   `workflow_review` accepts an id, a unique id prefix or a name, resolved the
   way a spawn resolves one and refused by name when nothing answers. Omitted,
   the role resolves through the **account's** binding for `reviewer` (ADR 0046
   §5, issues #241 and #365 — one binding per role, whichever template names
   it), else the bot's `worker` when the role is unbound. The binding, not a
   name a subbot happens to have, decides — a binding this bot cannot run is
   refused by name (the error says which role, which subbot and what it lacks),
   never quietly replaced by the worker. A review thread runs read-only whatever
   its subbot row says, since that is the reviewer's least capability and never
   replaced by a wider one.

7. **The memory policy follows the role.** An implementer's subbot keeps a
   subbot's memory (ADR 0046's amendment); a reviewer does not: it reads
   nothing, writes nothing and searches nothing, and its continuity is the
   review thread's own context for the life of the task. The engine does not
   enforce that policy here — it is the subbot row's configuration, which the
   resolver neither checks nor overrides — but the bundled skill and the review
   brief say it; a bot that binds `reviewer` to a memory-keeping subbot reviews
   with memory, and this ADR says so.

## Consequences

- The judging chat, `StartWorkflowJudgment`, `WorkflowJudgment`,
  `ZERON_WORKFLOW_JUDGE`, `workflow_judgment` and the judgment `model` option are
  removed rather than deprecated; a run row written by the old code decodes with
  no threads and is readable.
- `StartWorkflowReview` writes a chat row and a subbot row before it records the
  ledger, and deletes the chat when the ledger refuses, so a failed review
  leaves nothing half-made.
- The bundle now depends on a subbot existing: the `worker` is synthesized for
  every bot (ADR 0046 §2), so a bot that never configured a subbot still
  reviews — as its worker, with the worker's memory. A reviewer with no memory
  is a configuration a person chooses, not the default.
- The integration walk had to stop building a judge by hand: every judged stage
  now opens a review thread first, and the tests assert by name that the work
  chat is refused and that the review thread moves nothing.
- The registry stays a model catalog for subbot configuration (ADR 0046's
  supersession of the purpose-label ADR); it is no longer consulted by the
  workflow machine itself.

## Deferred

- The per-bot role **map** (role → subbot) and its Settings surface are #241;
  this ADR ships resolution with the documented fallback.
- The woven timeline that shows implement and review as one flow is #242.
- A review subbot's own viewer and its long-term account of past reviews are
  outside the workflow machine.
