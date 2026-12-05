# ADR 0063: A step only a person can take wakes the conversation that started the work

- Status: Accepted (implemented: `awaits_the_person` in
  `crates/engine/src/workflows.rs`, `stating_chat` / `person_brief` /
  `attention` in `crates/engine/src/rpc/workflows.rs`)
- Date: 2026-12-06
- Issue: [#353](https://github.com/crcrworks/crosspond/issues/353)
- Builds on: [0022](0022-a-task-holds-the-threads-that-do-it.md) (a task is the
  conversation's work), [0058](0058-a-workflow-says-who-says-done.md) (`confirm`
  waits for the person's verdict), [0060](0060-the-engine-takes-the-declared-transition.md)
  (the engine walks the run), [0062](0062-a-runs-reviewer-is-a-first-class-thread.md)
  (the reviewer is a thread of the chat that did the work)

## Context

The engine walks a run itself (ADR 0060): a judged stage's verdict moves it, a
deliverable handover moves it, and when a step cannot be taken the run's own
chat — `run.chat_id`, the thread the task started — is woken with the exception.
That wake is right for the steps the worker can still take.

It is wrong for the steps it cannot. In the #349 dogfooding the reviewer thread
certified `merge-proposal`; the bundled `development` is `mergeMode: confirm`
(ADR 0058), so the move into `done` was refused for want of the person's verdict,
and the exception was pushed into the `implement` thread. That thread ran one
turn, had nothing it was allowed to do about it, and stopped. The conversation
the person actually talks to — the main bot — was never told anything, so the
person was never asked.

The same is true of an escalated verdict, and of a loop the cap has exhausted:
both are questions only the person can answer. A worker woken about them can
only repeat the question or guess at an answer neither is its to give.

## Decision

1. **The ledger says whether a refused step is the person's.** `WorkflowStore::awaits_the_person`
   answers true for the three refusals a person alone can resolve: an unspent
   verdict on the stage that allowed no move (an escalation), a `confirm`
   template's wait for the person's own verdict on its last move (ADR 0058,
   the same check `awaiting_person` already made for the publish gate), and an
   exhausted loop edge. Everything else a refusal can be — a deliverable still
   owed, a fan-out to join, a stage the template does not declare — stays the
   worker's, and is answered `false`. The wake and the recorded attention row
   therefore name the same fact instead of two callers guessing.

2. **A person-facing attention wakes the conversation that started the work.**
   `attention` takes whether the step is the person's, and `stating_chat` names
   the chat to wake: the run's task's `parent_chat_id` — the bot conversation a
   person talks to — where the run belongs to a task, and the calling chat where
   the run was started bare (`chat:<id>`, which is its own conversation). The
   wake is `person_brief`: the stage, the verdict that brought the run there
   (with its per-criterion scores), where the work was published, and the fact
   that the decision is recorded from the app rather than by any `advance` the
   bot could call. The recorded `attention` row is unchanged: one per stage
   visit, whatever chat hears about it.

3. **Worker-facing wakes do not move.** A stage brief, a loop-back into `fix`, a
   deliverable still owed, a forge step that refused, a reviewer that could not
   be opened: all keep waking `run.chat_id`, the thread doing the work. A run
   whose stating chat *is* its own chat (a task-less `chat:<id>` run) falls back
   to the exception brief, because there is no second context to tell.

4. **The reply says which happened.** `transition` carries `wokePerson` beside
   `wokeChat`, so a caller (and a test) can tell a wake that asked the worker
   from one that asked the conversation.

## Consequences

- The bot the person talks to is the one that asks them, in its own voice, with
  the verdict and the pull request in hand; the worker thread is not woken for a
  decision it cannot take.
- A task's run and the conversation that started it are two contexts with two
  different rights (ADR 0022): the task's thread does the work, the
  conversation speaks to the person. This is the wake half of that split — the
  result-turn half was already the bot thread's (`[result for …]`).
- The reviewer thread's parent stays the run's chat (ADR 0062): its own settle
  is a worker-facing handover, and the verdict it records is not a wake at all.
