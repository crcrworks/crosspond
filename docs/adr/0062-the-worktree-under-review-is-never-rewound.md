# 0062 — The worktree under review is never rewound

- Status: accepted (implemented: the bundled `development` skill's §0/§2/§4 and
  the `implementation-report` contract in
  `crates/engine/workflows/development.md`)
- Date: 2026-12-05
- Issue: [#343](https://github.com/crcrworks/crosspond/issues/343)
- Builds on: [0060](0060-a-tasks-run-works-in-its-threads-worktree.md) (a task's
  run works in its thread's worktree),
  [0057](0057-a-run-works-where-its-turn-did.md) (the run's threads and revived
  turns land in its recorded checkout),
  [#295](https://github.com/crcrworks/crosspond/issues/295) (the dogfooding
  program)

## Context

The second real dogfooding run (workflow `f677b86e`, the #338 implementation)
did the narrow work it was given, then spent the rest of its session chasing
broad-suite failures that were never its change's. While it chased them it used
the workflow worktree itself as the comparison checkout: `git checkout <base>
-- .` wrote the base over the tree, and a later `git checkout <base>` would
have detached it at the base commit. A human steer was needed to put
`zeron/<name>` back, declare the failures out of scope, and make the thread
submit its report.

Nothing was lost that time, but the failure was loaded twice over:

- **The checkout under review is the artifact.** The reviewer thread is built
  in `run.cwd` (ADR 0057) and the publish gate pushes the branch the worktree
  holds. A tree wound back to the base is a tree whose review certifies code
  that is no longer there — or, detached mid-run, a checkout whose branch the
  gate can no longer name.
- **The procedure gave failures nowhere to go.** The skill said "run the
  checks the repository asks for" and nothing about reds that are not the
  change's, so an honest implementer had no way to stop except by chasing
  them — and no field in the report to set them down in.

## Decision

The procedure — `crates/engine/workflows/development.md`, the bundled
`development` skill every run reads — gains three rules:

1. **Verification has a scope: the repository's checks, run on the change.** A
   failure is the implementer's when the change could have caused it — the
   check touches what was edited, or it was green on the commit the branch was
   cut from. Anything else is confirmed at most once (the named failure run on
   the base) and then reported, never investigated. A broad suite's reds are
   not a work order the criteria never wrote.
2. **A baseline is taken in a second tree.** `git worktree add --detach
   <scratch> <base>` gives the comparison its own checkout, removed when it has
   answered; a scratch clone answers the same way. The run's worktree is never
   detached, checked out over, reset or stashed once the run is walking — it is
   the artifact the review reads. A baseline that can only be taken by moving
   that tree is not taken: the failure is recorded `unconfirmed` instead.
3. **The report has a place to put them.** `implementation-report`'s content
   names *unrelated / pre-existing failures*, each with the base-side run that
   showed it was not the change's, so an implementer hands over honestly
   instead of turning someone else's red into an afternoon.

Enforcement stays procedural. The engine does not watch a chat's shell, so the
rule lives where the implementer reads it, and the reviewer judges the diff and
the ledger it can see. Making a detached or overwritten worktree *impossible*
rather than *instructed* is the same class of problem as the permission model
(issue #294) and is deferred with it.

## Consequences

- An implementer that finds broad-suite failures outside its change has a
  bounded move — confirm once on the base, in a scratch tree — and a report
  field to put the answer in, so stopping is the honest act rather than the
  lazy one.
- The worktree a run works in keeps one history from first edit to merge: the
  reviewer and the publish gate read the tree the work was done in, and no
  baseline comparison can silently swap it out.
- A scratch worktree is the caller's shell work, like the fan-out children's
  checkouts (ADR 0031): the engine still never makes or removes one.
