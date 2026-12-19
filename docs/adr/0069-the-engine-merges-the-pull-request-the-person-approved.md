# ADR 0069: The engine merges the pull request the person approved

- Status: Superseded by [0090](0090-the-agent-merges-and-the-engine-verifies-the-receipt.md)
  (issue #844). The engine no longer executes the merge: `PublishStep::Merge`,
  `GitHubForge::merge_pull_request`, `GitHubCli::merge` and `merge_text` are
  removed, and a YAML declaring `merge-pr` is refused at load. This record is
  kept as the context the replacement answers.
- Date: 2026-12-06
- Issue: [#377](https://github.com/crcrworks/crosspond/issues/377)
- Builds on: [0061](0061-a-workflow-declares-its-forge-steps.md) (a workflow
  declares its forge steps and the engine runs them at the gate),
  [0058](0058-a-workflow-says-who-says-done.md) (`confirm` waits for the
  person's verdict), [0065](0065-merging-the-pull-request-is-the-persons-word.md)
  (merging is the person's word already given)

## Context

A `development` run publishes its pull request (`publish-pr`, ADR 0061) and
posts the reviewer's certification to it (`post-review`), and `mergeMode:
confirm` waits for the person's own verdict before the last move (ADR 0058).
What nothing did was merge the pull request. The person approved the proposal in
the app, the run walked to `done`, and the pull request stayed open — unless the
bot ran `gh pr merge` by hand, which is a write to the forge outside the ledger:
no `publications` row, no verdict it stood on, and a failure that nothing
recorded or refused.

ADR 0065 made the mirror case work: when the person merges on GitHub, the
engine reads the forge, records their verdict and finishes the run. The other
direction had no owner.

## Decision

1. **Merging is a declared forge step, like the other two.** `PublishStep`
   gains `Merge` (`merge-pr`), and a template declares it per stage. The bundled
   `development` declares it on `merge-proposal`, after `post-review`, with
   `on_unavailable: skip`, so a run that never published a pull request still
   finishes.

2. **It runs on the move the decision allows, not merely on leaving the
   stage.** A stage is left by more than one route, and only one of them is the
   person's approval: `merge-pr` is declared with `PublishStep::acts_on_the_move`,
   and `WorkflowTemplate::publishes_on` runs it only on an `advance` that lands
   on the terminal stage. The `loopBack` that sends a proposal back for another
   round is a "no", and a "no" merges nothing — the first cut of this ran every
   step on every exit from `merge-proposal`, so a rejected proposal merged its
   pull request and #354's settlement could then close it as approved (review
   round 1). For a `confirm` template that `advance` is the move only the
   person's verdict allows; an `auto` template merges on the reviewer's verdict,
   because that verdict is the `advance` there.

3. **The step that acts on the decision waits for the decision.** A `confirm`
   stage publishes its evidence early — `post-review` posts the reviewer's
   certification while the run still waits for the person (issue #338) — and
   `merge-pr` is excluded from that early publication by
   `PublishStep::waits_for_the_decision`. Publishing the certification is not
   approving the merge; a run whose only gate ran `merge-pr` there would merge
   what the person has not read.

4. **It is idempotent at the forge.** `GitHubCli::merge` reads the pull
   request's `state` first and returns "already merged" rather than merging
   again. That is what lets the step coexist with ADR 0065: the person may merge
   on GitHub themselves, the settlement records their verdict and drives the
   same last step, and the step finds the merge already made instead of
   failing on it.

5. **A refusal refuses the move.** A merge the forge refuses — a conflict above
   all, a closed pull request, a required check, a signed-out `gh` — is
   `PublishFailure::Failed`, so the move into `done` is refused and the run
   stays in `merge-proposal` with a `publications` row carrying the reason. The
   person's verdict is still on the run, so resolving the conflict on the branch
   and moving again retries the merge rather than asking them again. The reason
   is composed from classified keywords (a conflict, a closed pull request, a
   repository's merge conditions, a rate limit, a missing sign-in), never from
   `gh`'s raw output, which `ChangeRequestError` deliberately never carries.

6. **Nowhere to merge is not a failure.** A run with no published pull request
   is `Unavailable`, which `on_unavailable: skip` forgives — the same rule
   `post-review` keeps for a run with no pull request to review. The ledger row
   says `skipped` and why.

7. **The bot does not merge by hand.** The procedure says so: a `gh pr merge` of
   the bot's own writes to the forge outside the ledger, and leaves the step
   that was to merge it recording a receipt. The person's approval is recorded,
   and the merge follows from the ledger.

## Consequences

- A `confirm` run that the person approves ends with the pull request merged,
  and the `publications` row says which URL, at which visit, and on which
  verdict. A run whose proposal is sent back merges nothing, and the row is
  absent rather than recorded as a refusal: no write was attempted.
- The two ways a run finishes (the person merges, the person approves) meet at
  the same place: `merge-pr` is the move's gate in both, and it is idempotent
  over the merge ADR 0065 already read.
- A merge conflict stops the run instead of being reported as done. Fixing it
  is a `fix` round (or a push to the branch) and another `advance`, not a new
  way to finish.
- A template that declares `merge-pr` and never publishes a pull request is a
  load error: the step would have nothing to merge.
