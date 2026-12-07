# ADR 0058: A workflow says who says done, and `confirm` is the default

- Status: Accepted (implemented: `MergeMode` on `WorkflowTemplate`, the
  `advance` refusal into a terminal stage, the bundled procedure §6)
- Date: 2026-12-06
- Issue: [#298](https://github.com/crcrworks/crosspond/issues/298)
- Amends: [0021](0021-lightweight-workflows.md) §2 (the bundled procedure and
  its template), [0030](0030-a-workflow-is-a-file-in-the-bot-home.md) (a bot's
  YAML declares the same field)
- Amended by: [0068](0068-auto-is-the-default-merge-mode.md) — the default and
  the bundled `development` are `auto` now (issue #379); §2, §3 and §5 of this
  ADR (the `confirm` gate, `auto`'s behaviour, the verdict as the terminal
  artifact) stand as written.

## Context

The bundled procedure said `done` needs the person, and the engine did not check
it. `crates/engine/workflows/development.md` §6 read "`advance` to `done` with
`edge: "merge-done"` once the judge has passed the proposal **and** the person
has merged or told you the work is finished", while `advance` only gated the edge
on the judged-stage verdict — which the reviewer thread can give. In the issue
#296 dogfood, five of five real runs went `merge-proposal → done` straight after
the reviewer's `advance`: no person was involved, and nothing in the ledger
marked a human decision. The run then read `finished: true`, with the agent's own
note as the reason for the last move.

That is a skill promising a guard the machine does not have. An agent that
follows the text waits for a person the machinery would not have required, and an
agent that skips the person is silently allowed to. The method is data (ADR
0030), so "who says done" cannot be one hard-coded rule in the engine either: a
method whose last stage is a formality should be able to say so.

## Decision

1. **The template declares the mode.** `WorkflowTemplate.mergeMode` is
   `confirm` (the default) or `auto`; a bot's YAML spells it `mergeMode:
   confirm|auto`, and a template — or a frozen run row — written before the field
   means `confirm`. The default is the cautious reading of the sentence the
   procedure already stated.

2. **`confirm` refuses the move into the terminal stage until the person's own
   verdict is recorded.** `advance` checks, before it counts anything, that an
   unspent `WorkflowVerdict` for the stage being left has `thread: None` — a
   verdict no agent chat wrote. A person's verdict is recorded through the app's
   connection with `RecordWorkflowVerdict` (`judge: "person"`, no calling chat,
   no thread); the reviewer's verdict does not satisfy this gate, and only the
   person's `advance` allows the move — a `loopBack` asks for another round and
   an `escalate` keeps the run where it is (issue #312 review). The refusal
   names the workflow, the terminal stage and the stage it wants the person's
   word for.

3. **`auto` is the behaviour every run had before.** The reviewer's `advance` on
   the last judged stage is the merge word, and `advance` moves into the terminal
   stage on it. Nothing else about the edge changes.

4. **The bundled `development` is `confirm`, and §6 says so.** The procedure's
   last section is now the person's step, not a parenthetical: the reviewer
   passing the proposal is the reviewer's verdict; the person's verdict is what
   the run waits for; then `merge-done` moves it. §5 no longer says "on
   `advance` move to `done`".

5. **The person's verdict is the terminal artifact, not the merge itself.** The
   ledger records the judgment that ended the run (`verdict`, `judge`, `at`) and
   the step that spent it, and the proposal artifact carries the PR or commit
   links. Recording the merge commit as a separate terminal artifact is not part
   of this decision: the app has no merge integration to record it from, and a
   field nobody writes is not evidence.

## Consequences

- The person's word is a `WorkflowVerdict`, and a verdict is recorded on a
  judged stage: a `confirm` template's stage before the terminal therefore has
  to be one (the bundled `merge-proposal` is), which is the same shape the
  reviewer's own verdict already needs.
- An agent walking the bundled procedure can no longer finish a task by itself:
  the last move is refused by name until a verdict the person recorded is on the
  run. That is the contract the skill already promised.
- A bot's own template from before this change becomes `confirm`; a method that
  genuinely ends on a reviewer's word has to say `mergeMode: auto`, which makes
  the choice visible in the file rather than implied by the procedure's prose.
- The guard is still shape, not judgement (ADR 0021 §4): the engine records that
  a person's verdict exists, not that the person read the proposal. The identity
  half is structural — no thread, no agent chat — in the same way the reviewer's
  is.
- The judgement card in the app (a person recording the verdict from the UI) is
  later work; the RPC path exists today and is what the verification uses.
