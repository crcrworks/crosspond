# ADR 0061: A workflow declares its forge steps, and the engine runs them at the gate

- Status: Accepted (implemented: `PublishDeclaration` on `StageContract`, the
  bundled `development` contracts, `WorkflowPublication` rows with their
  `skipped` flag, `GitHubForge` behind `ForgePublisher`, `advance` publishing
  before it moves)
- Date: 2026-12-07
- Issue: [#292](https://github.com/crcrworks/crosspond/issues/292)
- Amends: [0021](0021-lightweight-workflows.md) §2/§4 (the template's contracts,
  what `advance` validates), [0058](0058-a-workflow-says-who-says-done.md) (the
  reviewer's verdict is now also written to the forge)
- Amended by: [0090](0090-the-agent-merges-and-the-engine-verifies-the-receipt.md)
  (issue #844) — forge steps are evidence publication only; merge execution
  moved to the agent's `merge` stage and `merge-pr` is refused at load
- Builds on: [#295](https://github.com/crcrworks/crosspond/issues/295) (the
  dogfooding program: the agreed direction is "publish steps in YAML, engine
  executes with provenance; the reviewer's path to the forge is a structural
  grant, not a capability")

## Context

A workflow run walked `implement → review → …` and never touched a forge. The
work lived in a local checkout, the reviewer's verdict lived in
`workflows.json`, and the pull request the person actually reviews existed only
because an agent remembered to run `gh`. Two failures followed from that:

- **Publication was a habit, not a contract.** A run could reach `review` (or
  `done`) with nothing published. Nothing in the ledger said whether a pull
  request existed, so "published" was the model's account of itself.
- **The verdict never reached the person's forge.** The reviewer thread's
  judgment — the one artifact a person is supposed to read — was only in the
  engine's own file, next to a pull request that did not know about it.

#295 settled the direction: the steps belong in the template, the engine
executes them, and the reviewer's route to the forge is structural. This ADR is
how that is built.

## Decision

1. **A stage contract declares its forge steps.** `StageContract.publishes:
   Vec<PublishDeclaration>`, one entry per step, with two steps, spelled in YAML
   as they are in the ledger:
   - `publish-pr` — push the run's branch and open (or adopt) its pull request;
   - `post-review` — post the stage's unspent verdict to that pull request as a
     review.

   The step name alone is the whole declaration (`publishes: [publish-pr]`); the
   long form adds the policy of §5:

   ```yaml
   contracts:
     - stage: implement
       publishes:
         - step: publish-pr
           on_unavailable: fail   # or `skip`, which is the default
   ```

   An unknown step or an unknown policy is a **load error** for a bot's YAML, and
   `post-review` on a stage that declares no judgment is refused when the file
   loads: a template that publishes nothing at a gate is a template that says so.

2. **The bundled `development` declares them where the gates are**:
   `implement` publishes `publish-pr` (the work is visible before it is
   reviewed), `review` and `merge-proposal` publish `post-review` (each
   certification lands on the pull request), and `fix` publishes `publish-pr`
   again — see §2a. `done` publishes nothing.

   The review loop is why `fix` publishes: `implement → review → fix → review →
   merge-proposal` never returns to `implement`, so the only push in the loop
   would be the first one, and the second review and the merge proposal would
   certify a pull request whose head predates the fix. A person merging that
   would get the tree the first reviewer saw.

2a. **A publish step pushes before it adopts.** `GitHubForge::publish_pull_request`
   pushes the branch *first* and looks the pull request up after, so the two
   promises the step makes hold together: a pull request exists for the branch
   (adopt what is there), and it holds the run's work at this gate (the push is a
   no-op when the remote already points at the commit, so `implement`'s second
   attempt and `fix`'s first both do the right thing).

3. **The engine executes them before it moves, and only after `advance`'s own
   checks pass.** `advance` is split into `check_move` (read-only, exported as
   `preview_advance`), `publish_stage`, then `apply_move`. A move that will be
   refused therefore writes nothing to a forge, and a step the forge refuses
   **refuses the move** — the run stays where it is, and the ledger records the
   attempt. Publication is the gate, not a notification sent after it.

4. **Every step is recorded with provenance.** `WorkflowRun.publications` holds
   one `WorkflowPublication` per step per stage visit: the step, the stage visit,
   whether the forge took it, the URL it answered, the chat whose move ran it
   (`by`) and the verdict it carried (`verdict`). A successful step is looked up
   by `(stage, visit, step)` before it runs again, so a retried move adopts the
   pull request/ review already there instead of writing twice.

5. **A run with nowhere to publish to is a legitimate run, and the template says
   what to do about it.** Not every workflow run has a forge: an investigation,
   a non-code production, a task started with no working folder. Each declaration
   carries `on_unavailable`, and it is **data, not an engine default**:
   - `skip` (omitted means `skip`) — the step is not attempted; the ledger gets a
     row with `published: false, skipped: true` and a `skipped/no-repo: …`
     detail, and the stage moves;
   - `fail` — the refusal is a refusal: the run stays where it is and the ledger
     records the attempt, exactly as it does for a forge that answered with an
     error.

   "Unavailable" is the narrow classification — no checkout, a checkout that is
   not a Git repository, a remote that names no GitHub repository, no pull
   request to post a review to. A forge that was reachable and refused is a
   failure under either policy.

   "Names no GitHub repository" is decided before the forge is asked anything,
   and it means exactly what this engine can address: `gh` is pinned to
   github.com by every request source control makes (`github_request`), so a
   remote that is a local path, absent, or another host (GitLab, Forgejo, an SSH
   alias `parse_git_remote` cannot read) is **unavailable**, not a refusal. The
   classification has to happen before the pull-request lookup: asking the
   provider first turns "not a GitHub remote" into a lookup failure, which no
   policy forgives — and that is how a mirror or GitLab checkout would lose
   `implement → review` on the bundled template.

   *Why `skip` is the default.* Three reasons, in the order they weighed:
   1. **A thin machine carries no implicit strictness.** The engine's job is to
      keep the ledger and run what the template says (ADR 0021). Deciding on the
      bot's behalf that every run must be publishable would be the engine
      imposing a workflow policy the template never asked for; the template is
      where policy goes.
   2. **A skip loses nothing.** The work is still in the checkout and the audit
      is still in the ledger — the row says the write did not happen and why. The
      ledger is the original and GitHub is a projection of it (issue #295,
      ADR 0021 §2): a projection that is missing is a line to draw later, not a
      fact destroyed.
   3. **`fail` would make repo-less runs unable to complete.** The bundled
      `development` publishes at `implement`; a template that has to be
      edited to run an investigation breaks the #248 line of flow (a bot starts
      a workflow to think, not to ship). A gate that refuses work that never
      had a repository is a gate that forbids the wrong runs.

   We deliberately did **not** adopt the third option on the table — refusing
   such a run at start. A run without a repository is legitimate, and refusing it
   at start would move the same implicit strictness earlier, where the person has
   no ledger row to read. A bot that *does* want the hard gate writes
   `on_unavailable: fail` on the step, and gets it.

6. **The reviewer's route is structural.** The verdict that `post-review` posts
   is the unspent verdict on the judged stage — the ledger row the move is about
   to consume — not a string the implementer passes. The reviewer thread remains
   the only context that can write it (ADR 0046 §8, ADR 0021 §5), and its access
   to the checkout stays read-only: the *engine* writes to the forge, from the
   run's own record. No new tool grants an agent forge credentials, and the
   reviewer is not given one.

   On a `confirm` workflow the reviewer's certification and the person's merge
   decision are two facts, and `post-review` publishes the first (issue #338):
   the person's later `advance` answers the terminal gate, and is never posted as
   the stage's review. The stage's gate runs as soon as the reviewer certifies
   it, before the run waits for the person, so the certification is on the forge
   while the decision is being made; the person's move reads the published row
   back instead of writing a second, relabelled review.

7. **The forge is a seam.** `ForgePublisher` (`crates/engine/src/workflow_publish.rs`)
   is the engine's whole forge surface for this feature; `GitHubForge`
   (`crates/engine/src/source_control_forge.rs`) implements it through the
   existing `ProcessRunner`/`gh` seam, and `EngineRpc::with_forge` /
   `EngineCore::set_forge` substitute a scripted one in tests. The composed text
   (`pull_request_text`, `review_text`) is a pure function of the run.

## Consequences

- A run on the bundled workflow publishes to GitHub when it can: `gh`
  (authenticated, with a GitHub remote) opens the pull request on the way out of
  `implement`, `fix` pushes a round's commits to it, and the reviewers' verdicts
  land on it. When it cannot — no checkout, not a repository, a remote that is
  not GitHub — the default `skip` records the omission and the run still
  finishes, so no existing task changes behaviour. A template that
  means "no pull request, no result" writes `on_unavailable: fail`, and then the
  refusal names `publish-pr`, the stage and the reason.
- The pull request is current, not merely present: the adopt path pushes too, so
  a fix round's commits are on the pull request before the next review is posted,
  and the URL the ledger keeps is a pull request that holds the run's `HEAD`.
- A repair or a re-run of a stage visit does not open a second pull request: the
  publication row is the idempotence key. A row that was *skipped* is not one —
  nothing was written, so the step is attempted again if the run later does have
  a forge. A forge write that fails ambiguously is
  **not** retried by the engine (the same rule as `GitHubCli::post_comment`: never
  retry a write after an ambiguous failure); the retry is the caller's next
  `advance`, which is a deliberate, recorded act.
- The pull request's review is a `COMMENT` review, never an approval: the
  person's own verdict is what ends a `confirm` workflow (ADR 0058), and a bot
  must not pre-empt it.
- `advance` became an `async` RPC. The dispatcher boxes it (like
  `start_workflow_review`) so the handler's frame stays small.
- Workflow templates carry a forge dependency they did not have. A method that
  publishes nothing is still valid, so the feature is additive for bot-written
  YAML.
