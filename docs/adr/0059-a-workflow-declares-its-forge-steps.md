# ADR 0059: A workflow declares its forge steps, and the engine runs them at the gate

- Status: Accepted (implemented: `PublishStep` on `StageContract`, the bundled
  `development` contracts, `WorkflowPublication` rows, `GitHubForge` behind
  `ForgePublisher`, `advance` publishing before it moves)
- Date: 2026-12-07
- Issue: [#292](https://github.com/crcrworks/crosspond/issues/292)
- Amends: [0021](0021-lightweight-workflows.md) §2/§4 (the template's contracts,
  what `advance` validates), [0058](0058-a-workflow-says-who-says-done.md) (the
  reviewer's verdict is now also written to the forge)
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
   Vec<PublishStep>` with two steps, spelled in YAML as they are in the ledger:
   - `publish-pr` — push the run's branch and open (or adopt) its pull request;
   - `post-review` — post the stage's unspent verdict to that pull request as a
     review.

   An unknown step is a **load error** for a bot's YAML, and `post-review` on a
   stage that declares no judgment is refused when the file loads: a template
   that publishes nothing at a gate is a template that says so.

2. **The bundled `development` declares them where the gates are**:
   `implement` publishes `publish-pr` (the work is visible before it is
   reviewed), `review` and `merge-proposal` publish `post-review` (each
   certification lands on the pull request). `fix` and `done` publish nothing.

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

5. **The reviewer's route is structural.** The verdict that `post-review` posts
   is the unspent verdict on the judged stage — the ledger row the move is about
   to consume — not a string the implementer passes. The reviewer thread remains
   the only context that can write it (ADR 0046 §8, ADR 0021 §5), and its access
   to the checkout stays read-only: the *engine* writes to the forge, from the
   run's own record. No new tool grants an agent forge credentials, and the
   reviewer is not given one.

6. **The forge is a seam.** `ForgePublisher` (`crates/engine/src/workflow_publish.rs`)
   is the engine's whole forge surface for this feature; `GitHubForge`
   (`crates/engine/src/source_control_forge.rs`) implements it through the
   existing `ProcessRunner`/`gh` seam, and `EngineRpc::with_forge` /
   `EngineCore::set_forge` substitute a scripted one in tests. The composed text
   (`pull_request_text`, `review_text`) is a pure function of the run.

## Consequences

- A run on the bundled workflow now needs `gh` (authenticated, with a GitHub
  remote) to leave `implement`. That is the contract the dogfooding program
  wants, and it is visible: the refusal names `publish-pr`, the stage and the
  forge's reason, and the ledger keeps the row. A bot that works somewhere else
  writes its own template without the step.
- A repair or a re-run of a stage visit does not open a second pull request: the
  publication row is the idempotence key. A forge write that fails ambiguously is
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
