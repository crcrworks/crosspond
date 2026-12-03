# ADR 0025: A stage hands over its deliverable, and a judgment comes from another context

- Status: Accepted (implemented: stage contracts and artifacts in
  `crates/engine/src/workflows.rs`, the judging chat in
  `StartWorkflowJudgment`, the `workflow_artifact` / `workflow_judgment` /
  `workflow_verdict` tools, the bundled skill, ADR-0021 section of
  `ARCHITECTURE.md`, unit and engine integration tests).
- Date: 2026-11-30
- Issue: [#87](https://github.com/crcrworks/crosspond/issues/87)
- Amends: [0021](0021-lightweight-workflows.md) (which left the boundary between
  stages to the skill) and [0023](0023-a-capped-loop-edge-refuses-the-crossing-past-its-limit.md)
  (which already showed that a declared number can be a guard).
- Superseded in part by:
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) — the reviewer
  subbot's thread replaces the engine-built judging chat; the deliverable
  contracts, the verdict row and "the context that did the work cannot judge
  it" are kept, and the implementer is not offered the verdict tools (issue
  #240).

## Context

ADR 0021 made the machine layer honest about *position*: the stage, the loop
counts and the frozen criteria survive a restart, while behaviour stays in the
skill. It also made one deliberate refusal — "the engine validates writes, not
judgement" — and that refusal hid two holes the dogfooding runs kept hitting.

**A stage could be claimed, not delivered.** `advance` to `review` was accepted
whether or not anything had been produced. The next stage then had nothing to
read: the thread's own transcript was the only evidence, and a compaction, a
restart or a second thread made it unreadable. The skill said "record a note",
the note was one line, and the review that followed reviewed a sentence.

**The reviewer was the worker.** `review` was performed by the same chat that had
implemented, in the same conversation, with the same transcript and the same
inclination. It wrote "review passed" into `advance` and moved on. Nothing in the
record distinguished a real pass from a self-assessment, and the fix loop's cap
(ADR 0023) counted rounds of the same voice talking to itself.

Both are cases where the *shape* of the work is declarable, and where a declared
shape can be kept by the ledger without the engine having an opinion about
quality. That is the line this ADR draws: the engine can insist that a stage
produced what its contract says, and that the pass came from somewhere else. It
still cannot say whether the work is any good.

## Decision

1. **A stage contract is data on the template.** `StageContract { stage,
   produces: &[&str], judged: bool }` sits on `WorkflowTemplate.contracts`.
   `development` declares: `implement` → `implementation-report`, `review` →
   nothing, judged; `fix` → `fix-report`, `merge-proposal` → `merge-proposal`,
   judged; `done` terminal. A unit test reads the bundled markdown and fails if a
   contract's stage or a deliverable's name is never mentioned, so the procedure
   and the machine cannot drift apart silently.

2. **A deliverable is content, written to the run's own directory.** `WorkflowArtifact`
   is `{ name, stage, visit, summary, file, bytes, author, at }` and
   `RecordWorkflowArtifact` writes the content to
   `<store root>/workflow-artifacts/<run id>/<stage>-v<visit>-<name>.md` *before*
   the row is recorded. The next stage and the judge read the artifact itself, not
   a summary the producing turn wrote about it. A name the stage does not declare
   is refused by name; one deliverable per stage **and visit**, because a loop's
   second round hands over its own report rather than rewriting the first.
   `visit` is derived from the history (`WorkflowRun::visit_of`), so a restart
   cannot disagree with it.

3. **`advance` enforces the contracts it can see.** A move out of a stage with a
   missing declared deliverable is refused, naming the artifact; a judged stage
   without an unconsumed verdict for that stage is refused, naming the tool that
   obtains one. Both validations happen under the ledger's one lock, before
   anything is counted or moved.

4. **The judgment is built, not asked for.** `StartWorkflowJudgment` creates the
   judging chat itself: a child of the chat that did the work, same harness and
   model, `sandbox: read-only`, `access: supervised`, no bot, stamped with
   `ZERON_WORKFLOW_JUDGE=<run id>`. The engine writes the assignment
   (`WorkflowJudgment { id, stage, chat_id, started_at, sent_at }`) before the
   brief goes to the durable queue, and sends the brief with the frozen criteria
   and each artifact's name, summary and path. The marker offers that session
   `workflow_state`, `workflow_skill` and `workflow_verdict`, and nothing that
   writes; `workflow_artifact`, `workflow_judgment`, `advance` and
   `workflow_criteria` are not offered, and the IPC layer refuses them by name if
   a client calls anyway.

5. **Separation is identity.** `RecordWorkflowVerdict` refuses a verdict whose
   judging context is the run's own chat, whatever the caller claims: "the
   context that did this work cannot judge it". A `WorkflowVerdict`
   (`id, stage, verdict, reason, inputs, judge, at`) records `advance` or
   `loopBack` (both allow a move) and `escalate` (which does not); the step the
   move wrote names the verdict it consumed, so a verdict is spent by the move it
   allowed and the next visit to that stage needs a fresh one. `escalate` is a
   durable outcome: the run stays where it is and waits for the person, who
   records their own verdict through the app's connection with
   `judge: "person"`. That answer supersedes the escalation it responds to —
   the newest verdict for a stage is the one a move reads — while the escalation
   itself stays in `verdicts` as the record of what could not be judged in the
   run.

6. **The skill says what the machine keeps, and the machine keeps it.** The
   bundled `development.md` now describes both primitives at the stage where they
   are used — hand over `implementation-report`, ask for the judgment of
   `review`, act on its verdict, hand over `fix-report` per round, and only then
   propose the merge — and its closing "rules the engine enforces" list matches
   the refusals exactly. `workflow_state` reports `contract`, `owed`,
   `unspentVerdict` and `judgmentRunning`, so a work chat can see what it still
   owes without guessing.

## Consequences

- A stage can no longer be passed by saying it was. That is a real cost: a small
  task still writes a report, and the agent must produce content where a sentence
  used to do. In exchange the next stage and the person have something to read,
  and the run's record survives the transcript.
- Judging costs a chat. Every judged stage spins a read-only child that runs the
  same agent again; `review` and `merge-proposal` are the only judged stages, and
  `StartWorkflowJudgment` is idempotent per stage while its judgment is
  unanswered.
- The engine still cannot judge quality. It can check that a report exists and
  that the pass came from elsewhere; an honest-but-wrong judge is visible in the
  ledger (`judge`, `reason`, `inputs`) for a person to read, which is the most a
  machine layer can offer without owning the decision.
- `escalate` is deliberately not a stage. A run that escalates stops moving and
  looks, in `ListWorkflowRuns`, like a run in `review` with a verdict that is not
  a move — which is what it is, and a question the person can answer.
