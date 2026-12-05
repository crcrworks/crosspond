# ADR 0066: The person's verdict is taken in the app, on the task's own detail

- Status: Accepted (implemented: `sessions.tasks` carrying a task's run,
  `sessions.workflow_verdict`, the decision section of the task detail,
  `ui/tests/task_ui.test.luau`)
- Date: 2026-12-06
- Issue: [#341](https://github.com/crcrworks/crosspond/issues/341)
- Amends: [0058](0058-a-workflow-says-who-says-done.md) §5 and its
  Consequences (the judgement card it deferred is this one)

## Context

ADR 0058 made `confirm` the default and had `advance` refuse the move into a
terminal stage until a verdict the person recorded — one with no thread — is
unspent for the stage being left. The RPC path existed and the engine kept the
gate; the app did not.

The first real dogfooding run (issue #341) showed what that costs. In
`workflow-bb7e4e46-dd64-47d1-8836-1a00329a8b61` the reviewer certified the merge
proposal and the ledger's attention row said the run was waiting for the
person's word. Nothing in `apps/zgx` or `crates/mobile` called
`RecordWorkflowVerdict`: the run could only be finished by hand, over the local
IPC socket. A guard the person cannot answer is a stall, not a decision — the
same failure ADR 0058 was written to end, moved one step later.

## Decision

1. **The word is taken where the work is shown.** The task detail in the bot's
   pane (`ui/screens/panel/bot_info.luau`) gains a decision section, drawn only
   when the run is one the person must finish: `mergeMode: confirm`, a certified
   judgment on the stage the run is in, and a declared transition into the
   run's terminal stage. `mergeMode: auto` runs, uncertified stages, and
   finished runs show nothing — there is no decision there to offer.

2. **The section is the decision's whole context.** It carries the proposal (the
   last publication that landed a pull request, linked to where it lives), the
   reviewer's certification with its words and time, the engine's own reason for
   waiting (the run's `attention`), one line the person may write for the
   ledger, and one button per verdict: `advance` (done), `loopBack` (another
   round), `escalate` (left undecided). The three are the ledger's three, not a
   menu of the app's own: what the engine accepts is what the buttons say.

3. **The person's word and the reviewer's are read apart.** The engine's
   `unspentVerdict` is whichever judgment on the stage is newest, and after the
   person's own `escalate` that is theirs — a verdict with no thread, which no
   move spends because an escalate asks for none. The app therefore reads the
   run's `verdicts` (with the `history` that spends them) and splits them:
   `certification` is the newest unspent verdict written from a thread, and
   `decision` is the newest unspent one written from none. The section draws the
   reviewer's certification as a certification and the person's own earlier word
   as theirs ("You left it undecided"), so a person's escalation is never
   attributed to the reviewer.

4. **The write is the person's by construction.** The panel calls
   `sessions.workflow_verdict`, a host action that makes
   `RecordWorkflowVerdict` over the app's own connection — no calling chat. The
   engine's reader therefore records the row with `judge: "person"` and no
   thread, which is exactly the identity ADR 0058's gate reads. The app does not
   name itself as the judge; the absence of a chat is what makes it the person.
   The verdict's `reason` is the person's words when they wrote any, and the
   ledger's own sentence for that verdict when they wrote none — a verdict with
   no reason is refused by the ledger, and a button that silently fails is worse
   than a default sentence.

5. **The run comes with the task.** `sessions.tasks` (`ListTasks`) now carries
   each task's `run`, narrowed to what the detail draws: `id`, `stage`,
   `summary`, `mergeMode`, `terminal`, `nextStages`, the moves the template
   declares (`decisions`), the reviewer's unspent judgment as `certification`
   and the person's as `decision`, `attention`, and the published proposal. The detail reads the
   ledger's own rows rather than inferring the wait from prose, and the pane
   re-reads the conversation's tasks when a decision lands, so the stage it
   shows is the stage the engine moved the run into.

6. **The buttons are the answer, not the merge.** `advance` records the
   person's word that the work is done and the engine takes the declared
   `merge-done` step; nothing here merges a pull request, and the ledger keeps
   the proposal's address rather than a merge commit (ADR 0058 §5 stands). The
   app does not write the task's status: the engine follows the run it walks
   (ADR 0064, #339), so the move the verdict lets it take is what closes the
   task, and a second write from the app would argue with that reading.

## Consequences

- A `confirm` run is finished from the app: the reviewer certifies, the engine
  waits, the person decides, and the declared transition moves the run. The
  manual IPC call the dogfood needed is no longer the only path.
- The card is one way to give that word, not the only one. Merging the pull
  request is the same answer already given (ADR 0065, issue #354): the engine
  records the person's `advance` itself where it finds the work merged, so a
  person who finishes on the forge never has to say it twice here. The card
  stays for the runs they merge nowhere — a `loopBack`, an escalate, or a
  finish whose pull request is not on the forge.
- The application now writes verdicts, so the app's connection is a judging
  identity in the ledger. It is the narrowest one available — no thread, no
  chat, one field of `judge` — and the engine's gate is unchanged: it accepts
  this row because it is the person's by shape, not because the app asked it to.
- The mobile client (`crates/mobile`) still has no surface for it. The RPC is the
  same call over the same connection, so a mobile decision card is a screen and
  not a new permission; nothing in this ADR presumes the phone.
- A person who writes no words still leaves a ledger row that says what their
  verdict was. The alternative — refusing the click until a text field is filled
  — would make the last step of every `confirm` task a form.
- The pane's decision section is not a general verdict form: it appears only
  where the engine is waiting for the person. An `escalate` an agent recorded
  is shown in the run's own attention row instead, and answering it is the same
  three buttons on the same stage — the gate that decides who speaks is the
  engine's, not the app's.
