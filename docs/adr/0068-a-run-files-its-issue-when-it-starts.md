# ADR 0068: A run files its issue when it starts

- Status: Accepted (implemented: `PublishStep::Issue`, `issue_text`,
  `GitHubForge::publish_issue`, `StartWorkflow`'s start-time gate,
  `WorkflowPublication::number`, `WorkflowRun::published_issue*`, the
  `Closes #n` line in `pull_request_text`, the bundled `development`'s
  `implement` contract, `workflow_state` → `issue`)
- Date: 2026-12-08
- Issue: [#362](https://github.com/crcrworks/crosspond/issues/362)
- Amends: [0061](0061-a-workflow-declares-its-forge-steps.md) (a forge step is no
  longer only a stage's *gate*: the entry stage's steps run at a run's start,
  and there is a third step)

## Context

ADR 0061 gave the engine two forge steps and one place to run them: the gate of
the stage a run is leaving. What it did not give a run was an **address**. A task
existed as a frozen list of criteria in `workflows.json` and as a pull request
that appeared only once the implementation was done, so:

- **The task had no forge-side home until it was a pull request.** An issue is
  where a person files, discusses and prioritises work, and the run's frozen
  criteria are exactly what such an issue says. They are frozen at start, so the
  moment to write them is the moment they are frozen — not later, from a model's
  memory of what was agreed.
- **"Was the work filed?" was again a habit.** A bot that follows the bundled
  procedure runs `gh issue create` by hand or forgets to; the ledger cannot say
  which. That is the same failure ADR 0061 fixed for the pull request and the
  review, one artifact earlier. Worse, a bot that *does* remember duplicates the
  engine's write once the engine starts doing it too.

## Decision

1. **A third step, `publish-issue`.** `PublishStep::Issue`, declared in a
   stage's `publishes` with the same `on_unavailable: skip|fail` policy as the
   other two. It is the only step that belongs to a **start** rather than a
   gate — `PublishStep::at_start` — and a template that declares it on a stage
   other than its `entry` is a **load error**: a run is filed once, and a second
   issue beside the first is the duplicate the step exists to prevent.

2. **The entry stage's start-time steps run in `StartWorkflow`, before the run
   is written.** A step is the engine's write, not the model's, and an issue
   exists before the work does — so the gate is the run's birth, not the exit
   from `implement`. `StartWorkflow` collects the rows
   (`publish_start`) and records them on the run in the same call that writes it
   (`WorkflowStore::record_publications`), so no run exists on disk without the
   issue it was filed as. A step the forge **refuses** refuses the start: no run
   is written, and the refusal names the step, the stage and the reason. A run
   with nowhere to publish to is skipped under the template's policy like any
   other step, and the run starts (ADR 0061 §5).

   The text is composed from the run as it is about to be written —
   `issue_text`, a pure function of the criteria (titled by the first) and the
   start `note` — exactly as `pull_request_text` and `review_text` are composed
   from the ledger.

3. **An issue the run already names is adopted, not duplicated — and only the
   run's own words are read.** `PublishRequest.references` is the run's
   statement (the frozen criteria and the start `note`); `title`/`body` are the
   engine's *composition* for the forge, and adoption never reads them. The
   split is the fix for a bug the first implementation shipped: `issue_text`
   ended every body with a provenance footer naming `#362`, the step scanned the
   body it had just composed, and a bare `#362` there is a well-formed reference
   — so any run in a repository with an open #362 adopted that issue and filed
   nothing, and the pull request then said `Closes #362`, closing someone
   else's work. The engine's own words are not the run's, and no composed text
   may be mistaken for a statement. The footer now says `crosspond issue 362`
   (no `#`), which is readable provenance and cannot parse as a reference; but
   the structural fix is the field split, not the wording, and both landed.

   A reference is adopted when it is **open** and in the run's own repository:
   `https://github.com/o/r/issues/N`, `o/r#N`, or a bare `#N`. The restriction
   is not tidiness: a pull request's `Closes #n` closes an issue in the
   repository the pull request is merged into, so adopting an issue filed
   elsewhere would claim a link the merge does not make, and the pull request
   body is composed by this engine with no `owner/repo` to qualify it. A
   reference to a closed issue is a **refusal**, not an adoption: filing the
   work against an issue nobody will read loses it. Anything else — including a
   number glued to a word (`abc#1`, a Git ref) — is not a reference this step
   acts on, and the step files a new issue.

4. **`publish-pr` links the pull request to the issue.** `pull_request_text`
   starts the body with `Closes #<n>` when `run.published_issue_number()` is
   some, and says nothing about an issue when it is not. The link is composed
   from the ledger row every time, so a fix round's gate — which pushes and
   adopts the same pull request — carries it without anyone remembering it, and
   a skipped issue row links nothing.

5. **The ledger carries the number.** `WorkflowPublication::number` holds the
   issue number a `publish-issue` filed or adopted (`None` for every other
   step); `WorkflowRun::published_issue()` / `published_issue_number()` read the
   newest published row, as `published_pull_request()` does for the pull
   request; and `workflow_state` shows it as its own field, `issue`, because it
   is the task's address and not one of many forge writes.

6. **The bundled `development` gets it by default**, and the procedure says so
   once. `implement` declares `publish-issue` then `publish-pr`; the skill
   (`crates/engine/workflows/development.md`) tells the bot the engine files the
   issue at start, that it must not run `gh issue create` itself, how to have an
   existing issue adopted, and that `Closes #<n>` is the engine's link. The
   `workflow_state`, `advance` and `StartWorkflow` descriptions say the same.

## Consequences

- A run on the bundled `development` is filed before it implements: starting it
  opens the issue with the frozen criteria as its body, and the pull request the
  `implement` gate opens closes it. A run whose criteria name an issue works on
  that issue instead. A run with no forge skips both writes, records why, and
  walks — no existing repo-less task changes behaviour.
- A forge that cannot file refuses the start, which is a stronger statement than
  the gate's: a task the person believes was filed is not silently begun. A bot
  that wants the old, forgiving behaviour is asking for `on_unavailable: skip`
  (already the default on the bundled template); one that wants the hard gate
  says `fail`.
- Starting a run is now an `async` RPC (the dispatcher boxes it, like
  `advance`), because it may talk to a forge.
- The idempotence key is unchanged — `(stage, visit, step)`, and the entry stage
  is visit 1 — so a retried start is refused by the ledger (one open run per
  task) rather than filing twice.
- A template that publishes nothing at start is still valid: the step is
  additive, and `publish-issue` outside the entry stage is refused by name
  rather than silently ignored.
- **Review round 1 (same issue).** The first version read its own composed
  body for a reference and shipped a test double that hid it (the double looked
  at the first `#` only, which is a Markdown heading). Fixed by splitting
  `references` from `title`/`body`, rewording the footer, and replacing the
  double with one at least as strict as the forge: it reads `references`, scans
  every `#`, and asserts the engine's composed text never reaches the scan.
  `a_composed_issue_body_is_never_read_as_a_reference` fails against the old
  behaviour, and the integration suite (`the_engines_composed_issue_text_is_never_adopted_as_a_reference`)
  covers the real composition end to end.
