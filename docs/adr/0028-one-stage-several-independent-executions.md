# 0028 — One stage, several independent executions, and the join that waits

- Status: accepted
- Date: 2026-02-14
- Issue: #89
- Builds on: 0021 (lightweight workflows), 0025 (output contracts and a separated
  judgment)
- Amended in part by:
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) — the judging
  context it describes gives way to the reviewer subbot's thread; the fan-out,
  each child's own report and the join hold (starts in #240).

## Context

ADR 0021 put the procedure in the skill and only the position in the engine, and
ADR 0025 made the standard of done checkable: a stage declares what it hands over
and whether it is judged, and the judging context is a chat the engine builds —
read-only, no bot, stamped `ZERON_WORKFLOW_JUDGE=<run id>` — so judgement is a
different context by construction rather than by instruction.

One construct covers *one* other context. Issue #89 asks for several: a review
done by two verifiers who wrote none of what they read, or two implementations to
compare. Without a machine for it, that work happens in the parent's prose —
"start a thread, wait, read it" — where nobody can check afterwards whether the
children were independent, whether one silently failed, or whether the parent
waited at all. A stage that says "independently verified" must be a fact of the
ledger.

## Decision

A stage that declares it may **fan out** into `WorkflowChild` executions, and the
run records the **join** that collects them.

**The fan-out is a row of the run.** `WorkflowFanOut` is
`id, stage, visit, join, quorum, children, startedAt, joinedAt?, abandoned?`, on
`WorkflowRun.fanouts`; a `WorkflowChild` is `id, slot, label, chatId, readOnly,
brief, startedAt, sentAt?, outcome?`. One open fan-out per stage and visit
(`live_fanout()`), at most 8 children, labels unique within it, and only the
stages whose contract sets `fanout` may fan out (`implement`, `review`, `fix`).

**The engine builds every child, and the marker is what it may do.** A child is a
chat of its own — a child of the chat that did the work, no bot,
`ZERON_WORKFLOW_CHILD=<child id>` — read-only by construction unless the caller
says `readOnly: false`, and even then it inherits the parent's sandbox rather
than a wider one. The marker offers `workflow_state`, `workflow_skill` and
`workflow_child_report`, and nothing that advances the run, hands over
deliverables, judges it or fans it out.

**Only a child reports its own success.** `ChildOutcome` is `succeeded`,
`failed` or `cancelled`, with a reason and the work itself; the content is
written to `<store root>/workflow-artifacts/<run id>/<fanout id>-s<slot>-<label>.md`
before the row, and one outcome per child is final. A child's call resolves to
its own row. The chat walking the run — and the app — records `failed` or
`cancelled` for a child that cannot report with `workflow_fanout`
`action: record` (the parent's tool), and is refused `succeeded` on its behalf:
a dead session must end in an outcome, not a parent waiting forever.

**The join is the machine's, and the stage moves only after it.** `JoinRule` is
`All`, `Any` or `Quorum { n }`. `JoinWorkflowFanOut` refuses while a child it has
not heard from is running (naming it) and while the rule is unsatisfied (naming
the children that failed); under `any`/`quorum` it cancels the children still
running with the join's reason, so every child ends with an outcome on the
record. A live fan-out refuses `advance`, and the refusal names the labels the
join is waiting on. `AbandonWorkflowFanOut` gives up on the record: the reason is
kept, the running children are cancelled with it, and the stage may move on with
the abandonment visible. A fan-out is never silently abandoned by a timeout in
the engine.

**Start is idempotent; the wait is bounded.** Asking again for the same stage and
visit returns the same children and sends only the briefs a crash left unsent
(`sent_at` is the record of what went out), so a restart never duplicates a child
that already ran. `workflow_fanout` action `join` waits at most 120 s and returns
`joined: false` with the refusal when the children are still out — the parent's
turn is not hung on them, and the children keep running.

## Consequences

- "Independently verified" and "two attempts compared" are readable from the
  ledger: who the children were, what each reported, on what rule they were
  joined, and — when it was abandoned — why.
- A child cannot certify, advance or edit its way out of the boundary it was
  built with, because the tools it lacks were never offered (`offered()` in
  `crates/mcp/src/tools.rs`) and the ledger pins its call to its own row.
- Fan-out is per stage visit, so a loop's second `review` fans out its own
  children rather than reusing the first round's verdicts.
- The machinery does not make the children honest; it makes their number,
  identity and outcomes checkable, exactly as ADR 0021 left "is this
  implementation good" with the skill and ADR 0025 left "did it pass" with the
  judge.
- A stage that fans out and is judged has two separations in a row: the children
  produce, the judge rules, and the parent does neither. That is deliberate, and
  the skill's `review` section says when it is worth the cost.
