# ADR 0090: The agent merges in a `merge` stage, and the engine verifies the receipt

- Status: Accepted (implemented: `StageContract.produces: [merge-receipt]`,
  `PublicationStep::Merge`, `WorkflowStore::record_merge_receipt`,
  `WorkflowTemplate::is_merge_stage`, `EngineRpc::record_workflow_merge`,
  `validate_merge_url`, the bundled `development` `merge` stage, and the
  load-time refusal of `merge-pr`)
- Date: 2026-12-19
- Issue: [#844](https://github.com/crcrworks/crosspond/issues/844)
- Amends: [0061](0061-a-workflow-declares-its-forge-steps.md) §2 and §6 (the
  engine's forge steps are evidence publication only; merging is no longer one),
  [0069](0069-the-engine-merges-the-pull-request-the-person-approved.md)
  (superseded: the engine no longer executes the merge)
- Keeps: [0065](0065-merging-the-pull-request-is-the-persons-word.md) (the
  person merging on the forge still settles a `confirm` run)
- Pairs with: [#845](https://github.com/crcrworks/crosspond/issues/845)
  (`workflow_wait`, used by the `merge` stage to wait for green CI across turns)

## Context

ADR 0069 put the merge in `PublishStep::Merge` (`merge-pr`), executed by
`GitHubForge` at the last stage's gate. That made the engine's `gh` merge call
the determinant of whether a run merged at all:

- `GitHubForge` is pinned to `github.com`. On a GitLab, Forgejo, self-hosted or
  SSH-alias remote every forge step is classified `Unavailable`, so `merge-pr`
  recorded `skipped/no-repo` and the run reached `done` without merging
  anything — by design under ADR 0061 §5, but silently.
- All three inputs a merge needs — the reviewed change-request URL and head, an
  approval, and the right CLI for the host — are knowable by the agent in the
  checkout. The engine's value is not the `gh api …/merge` call; it is refusing
  to call a run `done` before the approval and the merge both exist on the
  record.
- The approval gate itself was already engine-side (`MergeMode`, unspent
  verdicts, the `confirm` settlement) and stays so.

## Decision

1. **A dedicated `merge` stage owns merge execution, between the approval gate
   and `done`.** `review`'s `trivial` outcome and `merge-proposal`'s `advance`
   both enter `merge`; `merge` hands over `merge-receipt` and its `deliverables`
   transition moves to `done`. `merge` is unjudged, role `implementer`, no
   engine `publishes` steps. Every route that can change code includes it; the
   conclusion routes (`why`, `prototype`, `no-change`, `budget-met`,
   `eval-review: conclude`) still end in `done` without `merge` and without a
   receipt.

2. **Entering `merge` is the approval gate.** `auto` requires the reviewer's
   verdict/outcome on the finishing gate; `confirm` requires the person's own
   verdict (or a forge read of a pull request they merged). Leaving `merge` for
   `done` is the receipt handover, not a second decision.

3. **The agent merges; the engine verifies a receipt.** In `merge` the agent
   waits for green CI with `workflow_wait` when checks apply, merges with the
   forge CLI the checkout's remote actually uses (`gh`, `glab`, `tea`, plain
   `git`, …), and calls `workflow_merge { url, head_oid?, method? }`. The engine
   refuses the receipt by name and with nothing written unless all hold:

   - the run is in `merge` at this visit;
   - the verdict that entered it is the approval its `mergeMode` requires
     (`auto`: reviewer; `confirm`: person) and was an `advance`/approved
     outcome;
   - no successful merge receipt exists for this visit;
   - the URL is a well-formed `https` URL naming the same repository (host plus
     path) as the checkout remote — forge-agnostic, with the shape after
     owner/repo left to the forge (`/pull/N`, `/-/merge_requests/N`, … all
     valid); and
   - a pinned `head_oid` matches the checkout HEAD, and a URL differing from a
     published pull request row is refused unless that row's head has been
     superseded.

   Only then does the engine write the `merge` publication row (with `by` the
   calling chat, `verdict` the approval, `url`, `head_oid`) and the
   `merge-receipt` deliverable. The receipt is keyed to the stage visit and
   approval, never to a `publish-pr` row, so a GitLab/Forgejo run whose
   `publish-pr` was skipped merges the same way.

4. **An attestation, with a stated limit.** The engine does not re-ask the forge
   on this path: it cannot sandbox an agent with a shell from running
   `glab mr merge` or `gh pr merge` early. What it guarantees is the ledger
   invariant — no receipt is recorded and no run reaches `done` without the
   approval verdict and the stage gate. That is the same strength
   `post-review` has today (a shell-capable agent could always post a comment
   by hand); the approval words themselves remain structurally unforgeable by
   the implementer.

5. **The old `merge-pr` execution is removed, not kept as a fallback.** The
   `PublishStep::Merge` variant, `GitHubForge::merge_pull_request`,
   `GitHubCli::merge` and `merge_text` are gone. A workflow YAML still
   declaring `publishes: merge-pr` is refused at load, naming the `merge` stage,
   `merge-receipt` and `workflow_merge`; there is no legacy compatibility
   fallback that would silently stop merging. Ledger publication rows use
   `PublicationStep::Merge` (serialized as `merge`, decoding old `merge-pr`
   rows), so old ledgers still read.

6. **The #354 settlement is kept, and covers `merge`.** On a `confirm` run, a
   person merging the published pull request by hand is still their verdict:
   the engine reads the forge, records their verdict and moves the run into
   `merge`, recording the receipt from the same forge read rather than asking
   the agent to merge twice. A run already in `merge` on `confirm` whose pull
   request the person merged settles the same way; no second merge and no error.
   The forge read remains GitHub-only (generalising it is the wait mechanism's
   work, #845), and a forge that cannot answer leaves the person's verdict the
   way through.

## Consequences

- A GitHub run merges end-to-end with the agent performing the merge and the
  engine recording the verified receipt; no engine `gh pr merge` call remains.
- A run on a GitLab/Forgejo/non-`github.com` remote can reach `done` with a
  recorded receipt even when `publish-pr` was skipped, and records the MR/PR
  URL the host uses.
- `loopBack` out of `merge-proposal` or `review` never enters `merge` and
  records nothing; the pull request stays open for the next round.
- `auto` and `confirm` keep their meanings; the agent's receipt alone never
  substitutes for the approval. A conclusion route reaches `done` with no
  `merge` stage and no receipt.
- The procedure in `development.md` now tells the agent to check CI with
  `workflow_wait`, use the remote's CLI, merge, and record the receipt; the
  "do not run `gh pr merge` yourself" instruction is gone because the agent is
  now the one who merges.
- `workflow_merge` is offered to the working chat (never the review thread or
  a fan-out child); `merge-receipt` cannot be recorded with generic
  `workflow_artifact`, and `check_move` refuses to leave `merge` without the
  publication row even if the artifact were injected.
