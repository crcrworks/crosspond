# ADR 0065: Merging the pull request is the person's word

- Status: Accepted (implemented: `ForgePublisher::pull_request_merged`,
  `GitHubCli::merged`, `WorkflowStore::person_merge_pending`,
  `EngineRpc::settle_merged_pull_request`)
- Amended by: [0090](0090-the-agent-merges-and-the-engine-verifies-the-receipt.md)
  (issue #844) — the settlement now moves a `confirm` run into the `merge`
  stage and records the verified receipt from the same forge read
- Date: 2026-12-06
- Issue: [#354](https://github.com/crcrworks/crosspond/issues/354)
- Builds on: [0058](0058-a-workflow-says-who-says-done.md) (`confirm` waits for
  the person's verdict), [0061](0061-a-workflow-declares-its-forge-steps.md)
  (the run publishes its own pull request), [0063](0063-a-person-facing-step-wakes-the-conversation-that-started-the-work.md)
  (the person is asked by the conversation that started the work),
  [0064](0064-a-runs-position-is-its-tasks-status.md) (a task's status follows
  its run)

## Context

ADR 0058 made `confirm` the default: a run does not move into its terminal stage
until a verdict the person recorded — one with no thread, so no agent wrote it —
is unspent for the stage it leaves. That is the guard the procedure's §6 had
promised and the engine had not kept.

It also added a question. In the #349 dogfooding the person told the main bot
(`Crosspond Dev`) to squash-merge PR #350. The bot merged it, and then asked the
person a second time whether it could close the task as `done`: the merge had
happened, but `mergeMode: confirm` still waited for a separate
`RecordWorkflowVerdict` (`judge: "person"`) that nobody had been asked for.

The second question is the shape being wrong, not the guard. The verdict exists
to answer *has the person decided this work is finished?* — and merging the pull
request is that decision, made, on the forge, in the person's own hands. The
engine was asking them to say it twice: once by merging, once by clicking
approve in the app.

The engine cannot read consent out of prose. It can read the forge: the run
published the pull request (ADR 0061 records the URL on the stage visit), and
GitHub says whether it was merged.

## Decision

1. **The forge is asked, and the answer is the person's verdict.** When a
   `confirm` run's last gate is the only thing left — a `confirm` template, on
   the stage whose declared `advance` ends it, every other condition of that move
   already met, no person verdict unspent, and a pull request this run published
   — the engine asks the forge whether that pull request was merged. When it was,
   the engine records the person's `advance` for that stage itself
   (`judge: "person"`, no thread: ADR 0058 §2's structural half) and takes the
   template's declared last step once. When it was not, nothing is written and
   the run keeps waiting for the person's own word.

2. **The read that notices the wait is where it is settled.** `workflow_state`
   is what the run's own chat, the conversation that asked the person, and the
   app all read, so that is where the check happens: a merge that landed while
   nothing was running is found the next time anybody looks, with no boot-time
   poller and no timer to keep right. A refused `advance` into the terminal stage
   makes the same check before it reports the refusal, so a bot that reaches for
   the last move after merging gets the finished run rather than a demand for a
   verdict. Both are the same ledger write the app's `RecordWorkflowVerdict`
   makes; the settlement is not a second kind of decision.

3. **A decision already on the run is never overwritten.** A person's `loopBack`
   on the stage is an answer of its own, and the pending check reports nothing
   while one is unspent: the merge does not turn "one more round" into "done".
   Their `escalate`, an exhausted loop and a stage still owed a deliverable keep
   the run where it is for the same reason — the merge is read only as the word
   the run was waiting for, never as a word that outranks one already given.

4. **A forge that cannot answer changes nothing.** `ForgePublisher::pull_request_merged`
   defaults to `Unavailable`, so a scripted forge, another provider or a `gh`
   that is not signed in leaves the run waiting for the person's verdict exactly
   as before; the failure is logged at debug and is not an error of the read.
   This is an additional way a `confirm` run can settle, never a new way for a
   read to fail.

5. **The task follows the run, as it does for every way a run finishes.** A run
   settled here reaches its terminal stage through the same `drive` /
   `advance` any other move goes through, so the task reconciliation of ADR 0064
   (#339) closes the task with it: `done` for the task when the run is `done`,
   `waitingUser` when it is waiting on the person. The settlement calls that
   reconciliation on the run it ends as well, so a run whose last move could not
   be taken still leaves its task saying it waits on the person rather than
   `inProgress`. Nothing here is a second rule about task status; it is the one
   rule, reached by one more path.

## Consequences

- The `confirm` gate keeps its meaning — the person's verdict is still what ends
  the run, and an agent's own `advance` still cannot supply it. What changes is
  that one way of giving it is now read off the forge instead of asked for a
  second time in the app.
- The task closes with the run (ADR 0064 §2): the settlement ends the run through
  the ordinary move, so the person sees the task finished without an agent having
  to report it.
- The procedure's §6 changes with it: it now says that merging is the word, and
  what to ask for when the person wants the run closed without a merge.
- A `mergeMode: confirm` run that publishes no pull request (nowhere to publish
  to, `on_unavailable: skip`) is unaffected: the pending check finds no URL and
  the person's verdict is the only path, as before.
- Reading a merged pull request is one `gh pr view --json state` — the single
  field the question needs, not the board's full detail read (checks, review
  threads, viewer identity: four more calls) — and it only happens while the run
  is waiting for its last word, not on every `workflow_state`. The answer is
  cached the way every other read is (five minutes), so a task sheet that reads
  the run repeatedly asks GitHub once.
