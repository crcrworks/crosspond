# ADR 0030: A verdict scores its rubric, and a child reports findings

- Status: Accepted (implemented: `WorkflowScore` and `ChildStatus` in
  `crates/proto/src/workflow.rs`, `record_verdict` / `record_child_outcome` in
  `crates/engine/src/workflows.rs`, the `workflow_verdict` and
  `workflow_child_report` tools, the bundled skill, the workflow section of
  `ARCHITECTURE.md`, unit and engine integration tests).
- Date: 2026-12-01
- Issue: [#144](https://github.com/crcrworks/crosspond/issues/144)
- Amends: [0025](0025-output-contracts-and-a-separated-judgment.md) (which made
  the verdict a separate context's write) and
  [0028](0028-one-stage-several-independent-executions.md) (which made a child's
  report the join's input).
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the verdict row also records the thread and the reviewer subbot that wrote
  it, which is what makes the identity structural (issue #240).

## Context

ADR 0025 gave a stage a judge and ADR 0028 gave it independent children, and both
landed the same shape: an enum, plus free text. A verdict is `advance` /
`loopBack` / `escalate` plus `reason`; a child outcome is `succeeded` / `failed` /
`cancelled` plus `reason` and a content file.

That is enough for the machine to move a stage and not enough for anything to
read *what was judged*. The pstack analysis (`crosspond-pstack-gap`, G2) found
the gap in four procedures at once:

- **arena** fixes a 3–6 item rubric before the candidates run and has the
  cross-judge score each criterion; here the scoring dissolves into `reason`.
- **interrogate** aggregates findings across reviewers into an agreement map and
  treats "two models raised it independently" as the strongest signal; findings
  cannot be counted, so agreement cannot be read.
- **swarm** asks each worker for `PASS` / `ISSUES` / `BLOCKED` plus evidence; a
  join can only see `succeeded` / `failed`, so "succeeded with issues" is prose.
- **figure-it-out** wants `VERIFIED` / `INCONCLUSIVE`; `succeeded` cannot say it.

The ledger could therefore say a judge passed a stage, but not that it scored
one — and "the judge scored it" is exactly the claim the harness should be able
to check instead of believe.

## Decision

Two optional structured fields, and no new gate.

**`WorkflowVerdict.scores: Vec<WorkflowScore>`.** One row per acceptance
criterion the judge could judge: `criterion`, `pass` (a condition) **or**
`score` (0–100, a graded rubric), and `note`. A row needs a criterion and at
least one of the two results; a score above 100 is refused. At most 32 rows per
verdict, each note capped at 1 000 characters.

**`WorkflowChildOutcomeRow.status: Option<ChildStatus>` and
`findings: Vec<String>`.** `status` is `pass` (nothing outstanding), `issues`
(handed over with findings) or `blocked` (could not finish); `findings` is one
item each, empty ones dropped, at most 32, each capped at 1 000 characters. A
parent recording a child that could not report writes neither: it reports what
stopped the child, not what the child found.

Both are optional and default to empty, so every verdict and outcome written
before this change reads as it did — the fields are additive, not a migration.

**`advance` validates the same shape as before.** Scores are not a condition of
a move: a stage still moves on an unspent verdict, not on a rubric being
complete. Making them required would break every existing run and would put a
judgement rule in the engine that ADR 0021 deliberately left to the skill. What
the engine does add is shape validation of a row that *is* given, so a malformed
score is refused by name rather than stored and read later as agreement.

**`workflow_state` surfaces them without a new view.** The run is serialised
whole, so `verdicts[].scores` and `fanouts[].children[].outcome.status` /
`.findings` appear in the read a bot already makes.

**The skill says how a judge scores.** `crates/engine/workflows/development.md`
asks the judge for one `scores` row per criterion and tells the worker to read
the rows back: a `loopBack` that names three failing criteria is three items for
`fix`. The judging brief and the child brief state the same fields, so the
instruction and the tool schema do not drift.

## Consequences

- "The judge scored the rubric" and "the child found these" are ledger rows, not
  sentences: arena's per-criterion comparison, interrogate's agreement map,
  swarm's rank-all and figure-it-out's verdict all have somewhere to land.
- A comparison of two rounds or two candidates reads `scores` and `findings`
  instead of re-reading two prose reasons.
- Nothing that worked before changes shape: a one-line verdict still moves a
  stage, and a child that reports only `succeeded` plus content still joins.
- The engine still does not judge. It validates that a score row is a score row;
  whether 40 out of 100 is a failure stays with the judge and the skill.
- Scores are bounded like every other ledger row (32 rows, 1 000 characters a
  note), so a rubric cannot grow the ledger without bound.
