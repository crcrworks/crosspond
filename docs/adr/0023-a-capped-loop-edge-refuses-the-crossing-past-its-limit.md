# ADR 0023: A capped loop edge refuses the crossing past its limit

- Status: Accepted (implemented: `WorkflowStore::advance` refuses a capped edge
  once its limit is reached, the bundled skill states the refusal, the ledger's
  unit and engine integration tests cover it).
- Date: 2026-11-30
- Issue: [#43](https://github.com/crcrworks/crosspond/issues/43)
- Amends: [0021](0021-lightweight-workflows.md) (which left per-edge guards to
  this issue)

## Context

ADR 0021 kept the machine layer to three facts — the stage, the loop counts and
the frozen criteria — and declared the `development` template's fix loop as
`review-fix` with `limit: Some(3)`. It declined to enforce anything beyond shape:
"the engine validates writes, not judgement."

That left the limit as a number nothing kept. `advance` counted `review-fix`
monotonically and `workflow_state` reported `limitReached`, but a fourth
`review-fix` was accepted and counted, so the bundled skill's "at most three fix
rounds" was advice the engine could not back, and the one guarantee the ledger
does make — that a count survives a restart — protected a cap that never bit. The
person reading the run saw `review-fix ×4` against a declared limit of 3, with no
way to tell a deliberate exception from a loop that had quietly become a grind.

The cap is also exactly the case the two sides agree on already: the skill says
three rounds and then "stop guessing — that is a question for the person, not a
fourth round", and the template declares the same number. Enforcing it moves no
judgement into the engine; it makes the declared shape true.

## Decision

1. **A declared cap is a guard.** `WorkflowStore::advance`
   (`crates/engine/src/workflows.rs`) refuses a crossing of an edge whose
   declared `limit` the run has already reached: `review-fix` is accepted three
   times and the fourth is an error naming the edge, the cap, the count and the
   fact that the loop is exhausted. Validation happens under the ledger's one
   lock before anything is counted or moved, so a refused crossing leaves the
   stage, the counts and the history exactly as they were. The edge is resolved
   to the workflow's own spelling first (`WorkflowTemplate::edge_name`), as a
   stage already is: a caller's `Review-Fix` is the same edge as `review-fix`, so
   it passes validation, reads the count the cap watches and is stored under that
   one key — not a second key no limit ever sees.

2. **The engine still does not choose the destination.** The refusal names the
   procedure (`workflow_skill`) and the two things the skill says: propose what
   is there (`review-merge`), or stop and ask the person. It does not move the run
   itself and does not invent an `escalate` stage — a destination is judgement,
   and choosing one here would be the second planner ADR 0018 warned about. An
   uncapped edge (`review-merge`, `merge-done`) still moves the task out of the
   loop, so a capped loop never traps the work.

3. **Another round is a new task.** A person who decides the fourth round is
   worth it starts a new task with its own criteria and its own run, exactly as a
   changed goal already requires (ADR 0021 §3, ADR 0022). Reopening a frozen run
   to reset a count would make the count, the criteria and the position all
   rewritable halfway through.

4. **`on_exhaust` stays unmodelled.** Issue #43's schema draft named
   `limit`/`on_exhaust`; v1 keeps the limit and drops the destination, because the
   only exhaustion behaviour that needs no judgement is "refuse, and say what the
   skill says". A template that wants an automatic destination is a later slice
   and needs its own decision.

## Consequences

- A run records at most `review-fix ×3`, and the number is the same one the
  skill teaches and `workflow_state` reports; a fourth round is a visible refusal
  rather than a row that contradicts the template.
- The refusal is a shape check, not a review: the engine still cannot tell a good
  fix from a bad one, and a bot that arrives at `review-merge` with the findings
  unmet leaves that in its history exactly as before.
- A capped loop that keeps failing ends at the person, which is where the skill
  already sends it — the engine now makes that the only path that records.
- Uncapped templates and uncapped edges are untouched: only an edge whose
  template declares a limit can be refused.
