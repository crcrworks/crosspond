# Workflow graph in the task detail (issue #1066)

Offscreen `audit_shots` captures of the task detail's Workflow graph, dark
scheme, 2x, cropped to `#panel-bot-info-task-graph` from a 460x1100 window.
The fixture is `bot_pane_fixture.luau`; the development task has the real
28-stage template (`!test.bot_pane_development_task`, then open the task).

- `before.png`: `origin/main` with the previous two-column layout: every stage
  squeezed into fixed columns, branch arrows tangled in the narrow middle gap,
  and return loops pushed out into the wide empty right side.
- `after-default.png`: this branch at 100%, centered on the run's current stage
  (`reproduce` on the development template). Stages are laid out left to right
  in layers; branch stages sit in their own lanes; the active path is the
  purple solid/dashed ink while inactive transitions stay quiet; return loops
  are compact dashed loops in the gaps (or below the graph for multi-column
  returns) and never cross nodes.
- `after-fit.png`: the Fit button on the same 28-stage template, fitting the
  whole layered graph into the pane instead of clipping or cramming it.
- `after-invoice.png`: the smaller 7-stage ship route at 100%, centered on
  `review`, showing the highlighted current/future transitions and a compact
  loop between `review` and `fix`. The canvas is as tall as its rows need
  (a single-stage fallback hides the toolbar, since there is nothing to pan
  or zoom).

The canvas supports drag/scroll panning, pinch or Cmd/Ctrl+scroll zooming,
node dragging in graph coordinates, and the zoom in/out, Fit and Reset toolbar
controls.

Captured with (from the repository root):

```sh
AUDIT_OUT=/tmp/graph-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bot_pane_fixture.luau@460x1100|!test.bot_pane_development_task|^role:button "Open task Fix the development workflow graph"|#panel-bot-info-task-graph|~dev-default' \
  cargo test --release --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=/tmp/graph-after AUDIT_SCALE=2 \
AUDIT_SHOTS='bot_pane_fixture.luau@460x1100|!test.bot_pane_development_task|^role:button "Open task Fix the development workflow graph"|^#panel-bot-info-task-graph-fit|#panel-bot-info-task-graph|~dev-fit' \
  cargo test --release --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```

`before.png` was captured from `origin/main`'s `task_graph.luau` in the same
fixture and steps (without the toolbar Fit click).
