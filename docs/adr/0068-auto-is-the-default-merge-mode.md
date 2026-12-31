# ADR 0068: `auto` is the default merge mode, and the bundled workflow says so

- Status: Accepted (implemented: `MergeMode::default`, `development_template`,
  `RawTemplate::merge_mode`, the bundled procedure §5–§6)
- Amended by: [0090](0090-the-agent-merges-and-the-engine-verifies-the-receipt.md)
  (issue #844) — the reviewer's `advance` now enters the agent-run `merge`
  stage; the run reaches `done` on the verified receipt
- Date: 2026-12-06
- Issue: [#379](https://github.com/crcrworks/crosspond/issues/379)
- Amends: [0058](0058-a-workflow-says-who-says-done.md) §1 and §4 (the default
  and the bundled template's mode), [0021](0021-lightweight-workflows.md)
  (the parenthetical that named `confirm` the default)

## Context

ADR 0058 made `confirm` the default and made the bundled `development`
workflow `confirm`: the move into `done` waits for a verdict the person
recorded, and the reviewer's `advance` on `merge-proposal` is a certification
rather than the finish. ADRs 0063, 0065 and 0066 then built the machinery a
person-facing wait needs — the wake that reaches the conversation, the merge
read off the forge, the decision section in the app — because a wait nobody is
told about is a run that stops.

That machinery is still right, and a template that declares `confirm` still
gets all of it. What changed is the reading of the ordinary case. A run that
reaches `merge-proposal` has been reviewed twice by a separate context against
frozen criteria, and the proposal the reviewer passed already carries the
links and the verification. Asking the person to say "done" once more is a
second question about work they have already read, and in practice it is the
step that leaves runs standing: the dogfooding that led to 0063/0065/0066 all
started from a `confirm` run waiting with nobody told.

The field was introduced so a method could say who says done. The cautious
reading being the silent one makes every template that says nothing opt into
the extra question, including the bot-written templates that never asked for
it.

## Decision

1. **`MergeMode::default` is `Auto`.** A `WorkflowTemplate` that omits
   `mergeMode` — a bot's YAML, or a serialized row — is `auto`: the reviewer's
   `advance` on the last judged stage walks the run into its terminal stage.

2. **The bundled `development` is `mergeMode: auto`.** Its last stage's
   certification is the last word; §6 of the procedure says so, and says what a
   `confirm` template still does.

3. **`confirm` is unchanged and still supported.** A template that declares
   `mergeMode: confirm` keeps the whole ADR 0058 gate: the move into the
   terminal stage needs an unspent person verdict (`thread: None`) for the stage
   being left, only the person's `advance` allows it, the merge read off the
   forge settles it (ADR 0065), and the app's decision section takes it
   (ADR 0066). Nothing in the engine treats the declared mode differently from
   before.

4. **Tests that exercise the gate declare it.** A test about the person's wait
   writes a template with `mergeMode: confirm` rather than relying on a silent
   default, so the gate it asserts is the one its own data says.

## Consequences

- A run of the bundled workflow finishes on the reviewer's verdict, with no
  person verdict on the ledger. The `done` stage is reached by the declared
  `merge-done` step, exactly as `auto` always did.
- A template written before this change, which said nothing, now finishes on
  the reviewer's verdict rather than waiting for the person. That is the
  change; a method that wants the person's word has to say `mergeMode: confirm`
  in its file, which is the same visibility ADR 0058 asked for in the other
  direction.
- The person-facing machinery (ADR 0063, 0065, 0066) is not dead code: it is
  what a `confirm` template gets, and the decision section is drawn from the
  run's declared mode rather than from an assumption about the bundled one.
