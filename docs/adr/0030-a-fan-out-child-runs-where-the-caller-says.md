# 0030 — A fan-out child runs where the caller says

- Status: accepted
- Date: 2026-06-11
- Issue: #143
- Builds on: 0028 (one stage, several independent executions)

## Context

ADR 0028 gave a stage several independent child executions: each child is a chat
the engine builds, read-only unless the caller says otherwise, and the join is
the machine's. Independence there is *contextual* — no child sees another's
work — but not *physical*. Every child was built with `parent.cwd.clone()`
(`crates/engine/src/rpc/workflows.rs`), so children of the same fan-out all ran
in the parent's checkout.

That is enough for reading verifiers and not enough for the work fan-out exists
to make possible. Two candidates of an arena, two swarm workers writing
slices, an architect's design-twice, or figure-it-out's seam-splitting all
physically need separate trees: two children writing the same checkout is not
parallel work, it is a race. The engine is also the wrong place to fix that by
*creating* the trees — it does not know the branch names, the base, or when a
tree is done with, and a worktree left behind by a crashed run would be the
engine's leak, not the caller's.

## Decision

- **A child carries an optional `cwd`.** `ChildParams` (`StartWorkflowFanOut`),
  `FanoutChildArgs` (`workflow_fanout`), and `NewChildSlot` each gain an
  optional `cwd`; `WorkflowChild` records the checkout the child ran in, so the
  ledger reads back which tree each child used.
- **The engine honors the path; it does not make it.** The worktree is the
  caller's shell work (`git worktree add`, and the cleanup when the stage is
  done) and belongs in the brief, not in a new engine supervisor. An
  automatic create/cleanup pass is deliberately out of scope for v1: it would
  need branch and base policy the ledger does not have.
- **Omitting `cwd` is today's behavior.** The child inherits the work chat's
  cwd — the same value `create_chat_hosted` received before — and blank or
  whitespace-only `cwd` is the same as omitting it. Nothing about a fan-out that
  names no path changes.
- **Recorded, not derived.** The child row keeps the resolved path, so
  "these two children wrote in separate checkouts" is a fact a reader of the
  ledger can check, rather than an inference from the parent's chat row, which
  may have moved since.

## Consequences

- Parallel children that write are independent by construction, which is what
  arena candidates, swarm slices and design-twice need; a reviewer's read-only
  child is unaffected.
- A caller that names a path is responsible for it: the engine does not check
  that the directory exists (the session's own run reports that), and does not
  remove it. A dead worktree stays the caller's to reap.
- Nothing else moves: children are still born read-only by default, still
  stamped `ZERON_WORKFLOW_CHILD`, still joined by the machine, and no child gains
  a tool it did not have.
