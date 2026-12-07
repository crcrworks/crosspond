# ADR 0060: The engine takes the declared transition, and the bot does its stage

- Status: Accepted (implemented: `transitions` in the template, `drive` in
  `crates/engine/src/rpc/workflows.rs`, `WorkflowRun.attention`)
- Date: 2026-12-04
- Issue: [#301](https://github.com/crcrworks/crosspond/issues/301)
- Amended by: [0073](0073-a-template-declares-paths-and-outcomes.md) — a fourth
  trigger, `on: outcome`, routes one of a judged stage's declared names to its
  own destination, and `check_move` now consults the template's transitions for
  a move a verdict's named outcome allows (issue #419).
- Builds on: [0021](0021-lightweight-workflows.md) (the thin machine layer),
  [0046](0046-a-workflow-names-roles-not-subbots.md) (the reviewer subbot),
  [0058](0058-a-workflow-says-who-says-done.md) (the person's last word)

## Context

The ledger kept the position — the stage, the loop counts, the frozen criteria —
and the skill carried the procedure. Between them sat the bot, and every step of
the walk went through its context: read the verdict, call `advance`, notice the
stage is judged, call `workflow_review`, wait, read the next verdict, call
`advance` again. The engine could refuse a move, but it never made one.

That is a turn spent on bookkeeping, and the bookkeeping is where the walk broke.
A bot that skipped a step was refused by the ledger and then had to be told what
to do about it; a bot that made the step anyway was right by luck; a restart in
the middle lost the bot's plan while the ledger still knew the stage. The #296
and #300 dogfoods both ended with the implementer doing its own audit instead of
handing the work to the reviewer — the one step the procedure is least able to
express as a tool call, because it means "stop doing your stage and open
somebody else's".

Nothing about the happy path needs the bot's context. The criteria are frozen
data, the deliverables are recorded rows, the verdict is a recorded row, and
which stage comes next is a property of the template. A step taken by reading
three rows and writing a fourth is not a judgment; it is the engine's own work
being done through an agent that has other work to do.

## Decision

1. **The template declares its transitions as data.**
   `transitions: [{from, on, to, edge?}]`, where `on` is one of three triggers:
   `deliverables` (the stage handed over everything its contract produces),
   `advance` (the stage's own judgment passed) and `loopBack` (it sent the work
   back). The bundled `development` template declares six: `implement` →
   `review` on deliverables (`implement-review`), `review` → `merge-proposal` on
   advance (`review-merge`), `review` → `fix` and `merge-proposal` → `fix` on
   loopBack (`review-fix`), `fix` → `review` on deliverables (`fix-review`),
   `merge-proposal` → `done` on advance (`merge-done`). A template with no
   transitions keeps working: the engine takes no step and opens nothing on it
   (its bot opens its own review and calls `advance`, exactly as before #301), so
   a custom template written before this change still walks.

2. **A transition is validated when the template loads.** `from` and `to` must be
   declared stages, an `edge` must be one the template counts, one trigger from
   one stage has one next stage, and a `deliverables` step out of a judged stage
   is refused: a judged stage's deliverable opens its review, and the verdict is
   what moves it, so such a row would be a declaration nothing ever takes. The
   engine takes these steps without a bot to notice a typo, so the typo is
   refused at load with the stage and the trigger's valid values named.

3. **Three writes are the triggers, and the driver runs after them.**
   `workflow_artifact` (the stage's evidence may now be complete),
   `workflow_verdict` (`advance` and `loopBack` are the step the judgment
   allowed) and the fan-out join (a join can be the last thing a stage owes).
   Each records its write, then asks the template what the write triggers. The
   reply carries `transition: {stage, from, edge, reviewOpened, wokeChat,
   waiting}` so the caller reads the position rather than inferring it and asking
   again. The `deliverables` trigger is the stage's whole handover, not its first
   row: a stage that declares two deliverables writes them one call at a time,
   and the engine waits for the second instead of reporting a step it could not
   take while the stage was merely half-written.

4. **A judged stage's reviewer is opened by the engine.** On a template that
   declares transitions, when a judged stage's declared deliverables are in, the
   engine opens the reviewer subbot's thread
   (ADR 0046's construction: read-only, supervised, the run's own checkout) and
   briefs it with the frozen criteria and the deliverables. The implementer no
   longer asks for its own audit, which is the part of the procedure a bot
   reliably got wrong. `workflow_review` and `StartWorkflowReview` remain, as the
   explicit "open it now" the app and the tests use, and answer with the thread
   that is already reading rather than a second one. A review thread is never
   swapped for another subbot mid-run: the reviewer's memory of its own findings
   is what makes the next round's check a check.

5. **The bot is woken with the stage it was moved into, and nothing else.** A
   transition the engine takes lands the run in a stage somebody has to do the
   work of, so the run's own chat gets one prompt: the stage, the visit, the
   edge crossed, the verdict that sent it there with its scores, what the stage
   hands over, and the statement that the engine takes the next step. It is not
   told how to orchestrate, and it is not told to call `advance` — the position
   is read with `workflow_state`. A hand-driven `advance` does not wake the
   caller that just made it.

6. **A step the engine cannot take is the run's, recorded and woken once.**
   A capped loop, a `confirm` merge that waits for the person (ADR 0058), an
   escalated verdict, a stage that cannot open its review: the write that made it
   possible still succeeds, and the refusal becomes `WorkflowRun.attention`
   (`stage`, `reason`, `at`) in `workflows.json` rather than an error of the
   caller's call. The run's chat is woken with the exception — the one prompt the
   parent gets on that path — and only when the same stage visit has no attention
   row already: the row is durable, so a restart does not say it twice. `advance`
   clears it when the run finally moves.

7. **A declared step the engine already took is answered, not refused.**
   A bot that follows the older procedure — read the verdict, then `advance` to
   the stage it allowed — is answered with the run and `alreadyMoved: true`, as
   long as the edge it names is the one that was crossed. A bare "move it to the
   stage it is in" is still a caller that has lost its place, and the ledger says
   so.

## Consequences

- The implementer's whole part of a happy path is one `workflow_artifact`; the
  reviewer's is one `workflow_verdict`. Neither opens anything, moves anything,
  or is woken about a step that is not its own work.
- The triggers are rows, so a restart reads the position back with every step it
  took already in it. A crash *between* the row and the driver — the artifact
  recorded, the transition not yet taken — leaves the step untaken: `drive` runs
  only from the three writes, and no boot drives a run, so the stage's next write
  or a person moves it. That is a gap this change does not close, not a property
  it claims.
- The exceptions are what the parent is for, and they are visible: `attention`
  is in `workflow_state`, so "the run is waiting on a person" is a field rather
  than an absence of progress.
- The skill is shorter where it used to explain what to call and longer where it
  explains what the stage owes.
- A template that declares no transitions loses the engine's help but keeps its
  walk: the compatibility path is the old behaviour, not a broken one.
