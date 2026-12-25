# Workflow graph trail: only the crossed edges (issue #1076)

Offscreen `audit_shots` captures of the task detail's Workflow graph, dark
scheme, 2x, cropped to `#panel-bot-info-task-graph`. The fixture is
`bot_pane_fixture.luau`; each pair is the same fixture, the same window size
and the same steps, differing only in `task_graph.luau`.

The bug: the accent ("active path") ink lit `run.nextStages` — the moves the
template *offers* from where the run stands — as well as the moves
`run.history` records. A run standing in `review` therefore painted its
`review → merge-proposal` (and `→ fix`, `→ merge`) arrows purple before any of
them happened.

## Pairs

- `before-invoice.png` / `after-invoice.png`: the 7-stage `ship` route at 900x1150,
  standing in `review`, whose `nextStages` is `{ "merge-proposal" }` and whose
  history is `triage → implement → review`. Before, `merge-proposal` glows like
  a walk already taken; after, only the two crossed arrows carry the accent.
- `before-development.png` / `after-development.png`: the real 28-stage
  `development` template at 460x1100, standing in `reproduce`, built by the
  fixture's `!test.bot_pane_development_task` command. Before, the offer
  `reproduce → root-cause` is lit; after, it is a quiet arrow while the crossed
  `triage → reproduce` stays accented.
- `before-review-closeup.png` / `after-review-closeup.png`: the same `review`
  case at 460x1100, cropped tight, where the lit `→ merge-proposal` arrow and
  the quiet `→ fix` arrow side by side make the difference plainest.

## Captured with

From the repository root. The `before` pairs were taken with
`apps/zgx/ui/screens/panel/task_graph.luau` replaced by its `origin/main`
version (and `task_graph_trail.luau` absent); everything else in the tree —
including the tests — was the branch's.

```sh
AUDIT_OUT=/tmp/shot-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bot_pane_fixture.luau@900x1150|^role:button "Open task Fix the invoice import"|#panel-bot-info-task-graph|~invoice-wide' \
  cargo test --release --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=/tmp/shot-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bot_pane_fixture.luau@460x1100|!test.bot_pane_development_task|^role:button "Open task Fix the development workflow graph"|#panel-bot-info-task-graph|~dev' \
  cargo test --release --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=/tmp/shot-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bot_pane_fixture.luau@460x1100|^role:button "Open task Fix the invoice import"|#panel-bot-info-task-graph|~invoice' \
  cargo test --release --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```
