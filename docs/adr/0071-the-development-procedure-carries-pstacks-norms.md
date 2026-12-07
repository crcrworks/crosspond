# ADR 0071: The development procedure carries pstack's norms

- Status: Accepted (implemented: `crates/engine/skills/development.md` — the
  "norms every stage keeps" section and the per-stage applications; the
  reviewer brief in `crates/engine/src/rpc/workflows.rs` (`review_brief`);
  drift tests in `crates/engine/src/workflows.rs` and
  `crates/engine/tests/workflows.rs`)
- Date: 2026-12-09
- Issue: [#414](https://github.com/crcrworks/crosspond/issues/414)
- Amends: [0021](0021-lightweight-workflows.md) (the procedure stays bundled
  data, but it now states the method's norms, not only the machine's steps)

## Context

ADR 0021 made the procedure a bundled markdown skill and the engine a thin
ledger of stage, loop counts and frozen criteria. What the markdown said was the
**walk** — where each stage hands over, what a deliverable is, who judges — and
almost nothing about the **work**: what to read before the diff, how large a
change should be, what makes a review finding a finding, or how a judgement is
justified.

The defaults that filled that silence were predictable. An implementer wrote a
plausible diff without reading why the code was that way; a reviewer with no
evidence standard scored a stage down on a sentence, or passed it because the
report said a test passed; a fix round answered a finding with an argument; a
merge proposal asked for approval with prose where a check belonged. Each of
those is a norm that existed only in a person's head.

pstack (`principle-*`, `interrogate`, `figure-it-out`) is where those norms are
written down, and the workflow's stages already have the shape for them:
`implement` has a report, `review` has an independent context and a verdict,
`fix` has the reviewer's findings, `merge-proposal` has a decision.

## Decision

1. **The skill states four norms that hold at every stage**, once, near the
   top: ground before you build (intent, the record, the premise); the smallest
   diff that meets the criteria (subtract before you add, no speculative
   machinery, verifiable units); proof, not prose (the command and its output
   against the real artifact, an inconclusive check is not a pass); and a
   judgement names its principle (in plain words, with the choice it changed).
   Each stage section then applies the ones that bind there, so the rule is not
   restated five times — the stage section narrows it.

2. **The per-stage application is where the teeth are.** `implement`'s report
   carries the intent, the record read, the premise and what was deliberately
   not added, and ends with the unrelated-failure line it already had. `review`
   is an attempt to break the change: a finding needs a run, the report's own
   verification is rerun rather than believed, unproven findings are dropped,
   "no verified findings" is a legitimate `advance`, and the minimal diff is
   part of the judgement (a line no criterion needs is a finding; style that
   would need a future change to matter is not). `fix` reruns each finding's
   repro, refutes with evidence rather than argument, fixes the cause the repro
   names, and tests a shared premise once two rounds have failed on it.
   `merge-proposal` carries the check per criterion and names what was refuted.

3. **The reviewer's brief restates the review norm.** The reviewer is a fresh
   thread with the frozen criteria and the artifacts, not necessarily the
   skill; a norm it has to fetch before it can judge is a norm that drifts. The
   brief says the same thing the skill's `review` section says, in the same
   words where the sentence is the standard.

4. **Drift is a test failure.** The bundled skill test asserts the four norm
   headings are present, and the review-brief integration test asserts the
   proof-based sentence reaches the reviewer's prompt — so a future edit that
   quietly removes a norm fails, rather than narrowing the method silently.

## Consequences

- The engine is unchanged: no new stage, tool, field or gate. The norms live in
  the two places a model reads (the procedure and the brief), which is where
  ADR 0021 put behaviour.
- A run's ledger still cannot prove a norm was followed — that would be a gate,
  and this is deliberately not one. What it can do is make the claim cheap to
  check: a report that names its intent, premise and commands is one a reviewer
  can rerun, and a finding that carries its command is one a fix round cannot
  answer with prose.
- The procedure grows by one section and a handful of paragraphs. The stage
  sections stay short because each norm is stated once and narrowed, not
  repeated.
- pstack's fan-out methods (arena, swarm, interrogate as a multi-reviewer run)
  are still templates a bot writes, not part of this procedure; this change
  takes the norms they share, not their machinery.
