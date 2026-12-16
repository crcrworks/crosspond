# 0089 — Workflow templates are Luau files that declare a verifiable graph, routed by pure guards over ledger facts

- Status: Proposed (issue #653; §10 step 1 — the evaluator and loader — is
  implemented by this change, and the bundled `development.yaml` is unchanged.)
- Date: 2026-12-15
- Issue: [#653](https://github.com/crcrworks/crosspond/issues/653)
  (YAML を廃止し Luau 統一する構想), related [#648](https://github.com/crcrworks/crosspond/issues/648)
  (tiny/small path)
- Amends: [0021](0021-lightweight-workflows.md) — §1 refused issue #43's
  "YAML compiler with guards"; this ADR re-admits guards in the narrow form
  §2 states (routing over already-recorded ledger facts only, never a
  judgement of the work). [0023](0023-a-capped-loop-edge-refuses-the-crossing-past-its-limit.md)
  §4 — `on_exhaust` was deliberately unmodelled; §5 models it.
  [0060](0060-the-engine-takes-the-declared-transition.md) — the four
  triggers (`deliverables` / `advance` / `loopBack` / `outcome`) cease to be
  authoring vocabulary. [0073](0073-a-template-declares-paths-and-outcomes.md)
  — §3's line ("a count of children is a predicate, and predicates stay out")
  is narrowed, not repealed: see §2. [0072](0072-the-default-workflow-is-a-seeded-file.md)
  — the seeded pair becomes `development.luau` + `development.md`; the
  seed-once, never-overwrite, bundled-fallback rules are unchanged.
- Appendix A evaluates [Pkl](https://pkl-lang.org/) as an alternative to
  Luau and rejects it for the prototype, with revisit triggers.
- Builds on: [0030](0030-a-workflow-is-a-file-in-the-bot-home.md) (a template
  is a file in the bot's home), [0061](0061-a-workflow-declares-its-forge-steps.md)
  (declared publish steps), [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)
  (roles, reviewer-thread verdicts — unchanged).

## Context

A template today is YAML (`crates/engine/workflows/development.yaml`,
415 lines, 28 transitions) parsed into `zeron_proto::WorkflowTemplate`.
Routing is by trigger: `on: deliverables | advance | loopBack | outcome`,
and validation allows **one** transition per (stage, trigger) — except
`outcome`, which routes names. That one-per-trigger rule is what blocks
#648's `tiny` path: `review` cannot both `advance → merge-proposal` (feature)
and `advance → done` (tiny) without a dedicated copy of the review stage.

Issue #653 proposes: templates become Luau; the Luau file returns a **data
table** declaring nodes, edges, caps and contracts, so the graph is still
statically extractable and validatable at load (a future node-view UI needs
exactly that); conditions become pure guard functions over ledger facts;
`loopBack` stops being a special trigger — loops are mutual edges with an
explicit cap and an explicit exhaustion destination; edges may carry a
`path` modifier so light routes (#648) are branches in one graph.

The tension to resolve is with ADR 0021/0073, which deliberately kept
predicates out: `check_move` validates names over facts, "never a predicate";
a join "still cannot say how many children succeeded, and that is a predicate
the vocabulary keeps out." #653 itself lists guard inputs including loop
counts and join state — i.e. it proposes crossing that line. This ADR decides
where the new line is, rather than pretending it is the old one.

## Decision

### 1. A template is a Luau file returning one data table

`<home>/workflows/<id>.luau` (and the bundled asset
`crates/engine/workflows/development.luau`) is executed **once per load** in
the §8 sandbox. Its chunk must return a single table. Everything in the
table is plain data (strings, integers, booleans, nested tables) **except**
the entries of the top-level `guards` table, which are functions (§2). The
engine converts the returned table into the existing canonical
`WorkflowTemplate` (`crates/proto/src/workflow.rs`) plus guard bindings;
from that point on the engine never re-reads the author's intent, only the
converted graph and the guard functions. A template that computes its graph
from the environment, the clock, or randomness cannot load: the sandbox has
no `io`/`os`, and `math.random` is removed (§8), so the table a file returns
is a function of its own source text alone.

Authoring shape (abridged `development`):

```luau
local outcomeIs = function(name)          -- chunk-local helper, not exported
  return function(f) return f.verdict ~= nil and f.verdict.outcome == name end
end

return {
  id = "development", title = "Development",
  entry = "implement", terminal = "done", mergeMode = "auto",
  stages = { "implement", "review", "fix", "merge-proposal", "done", ... },
  paths = {
    { name = "feature", entry = "implement",
      stages = { "implement", "review", "fix", "merge-proposal", "done" } },
    -- #648 would add: { name = "tiny", ... }  (separate change, §10)
  },
  guards = {
    always        = function(f) return true end,
    onAdvance     = function(f) return f.verdict ~= nil and f.verdict.verdict == "advance" end,
    onLoopBack    = function(f) return f.verdict ~= nil and f.verdict.verdict == "loopBack" end,
    noChange      = outcomeIs("no-change"),  -- concrete binding an edge references
  },
  edges = {
    { id = "implement-review", from = "implement", to = "review",
      guard = "always", label = "handover to review" },
    { id = "review-merge", from = "review", to = "merge-proposal",
      guard = "onAdvance", label = "review passed" },
    { id = "review-fix", from = "review", to = "fix",
      guard = "onLoopBack", loop = "review-fix", label = "review sent it back" },
    { id = "root-cause-done", from = "root-cause", to = "done",
      guard = "noChange", label = "no defect: report is the conclusion" },
    -- a #648 tiny edge would read:
    -- { id = "review-done-tiny", from = "review", to = "done",
    --   guard = "onAdvance", path = "tiny", label = "tiny: reviewed, done" },
  },
  loops = {
    { name = "review-fix", limit = 3, onExhaust = { edge = "review-merge" } },
  },
  contracts = {
    { stage = "implement", role = "implementer", judged = false, fanout = true,
      produces = { "implementation-report" },
      publishes = { "publish-issue", "publish-pr" } },
    { stage = "review", role = "reviewer", judged = true, fanout = true,
      publishes = { "post-review" } },
    { stage = "measure", role = "implementer", judged = true,
      produces = { "measurement-report" },
      outcomes = { "improved", "budget-met", "needs-more-work", "escalate" },
      publishes = { { step = "publish-pr", on_unavailable = "skip" } } },
    ...
  },
}
```

Notes on the shape:

- `stages` keeps the existing name (not `nodes`) in v1: it is the field the
  frozen-run JSON, `view()` and every test already use. Renaming to `nodes`
  is cosmetic churn with a migration cost and no functional gain; a UI can
  label them nodes.
- Edge ids are opaque identifiers (`[a-z0-9][a-z0-9-]*`), no longer required
  to encode `<from>-<to>`. The current `<from>-<to>` encoding is ambiguous
  for hyphenated stage names (`merge-proposal → fix` is counted under the
  literal name `review-fix` today) and exists only to be checkable in YAML.
  In Luau, `from`/`to` are data, so the id is free to be a stable key.
- Guards may be built by chunk-local helper factories
  (`local outcomeIs = …`, as in the example). That is still "building data":
  the factory runs at load, in the sandbox, closes over a string, and only
  its product enters the exported `guards` table; helpers themselves are
  not exported, so §9's referenced-guard check sees only real guards. What
  is forbidden is a guard *selection* made by top-level code (e.g. building
  different edges from the clock or environment) — the sandbox makes those
  inputs unavailable, and §9 rejects tables whose conversion is not plain
  data.
- Guard references in edges are **by id string** (`guard = "onAdvance"`).
  The author binds concrete names in `guards` (a factory's product becomes
  a named entry, `noChange = outcomeIs("no-change")`) and edges reference
  those names. The engine never interprets the id; it looks the function up
  in the same returned table.

### 2. Guards: per-edge predicates over an immutable facts snapshot

**Decision: a guard is a per-edge predicate `guard(facts) -> boolean`.**
The alternative — one guard per stage returning the chosen edge id — was
rejected: it moves the routing table out of the data and into code (the very
thing #653 forbids for the graph), it cannot be shown per-edge in a UI, and
a returned id must be re-validated against the declared edges anyway. With
per-edge predicates the *engine* performs selection (§3), and each edge's
`label` names the meaning of its guard for logs and the future graph view.

`facts` is a plain Luau table built by the engine per evaluation, containing
**only durable ledger facts, copied**:
the values below are the exact v1 surface. Anything not listed is absent,
deliberately.

```luau
facts = {
  stage    = "review",                 -- current stage, template spelling
  path     = "feature",                -- "" when the run named no path
  visit    = 2,                        -- visits to `stage` so far (entry = 1)
  judged   = true,                     -- current stage's contract.judged
  terminal = false,
  event = { kind = "verdict" },        -- "deliverables" | "verdict"
                                       -- what made the stage exitable (§3)
  verdict = nil,                       -- present iff event is a verdict:
    -- { verdict = "advance"|"loopBack"|"escalate",
    --   outcome = "no-change" | "",        -- "" when none named
    --   word    = "no-change",             -- outcome if named else verdict
    --   judgeKind = "reviewer" | "person" }
  deliverables = {
    complete = true,
    produced = { ["implementation-report"] = true },  -- current visit only
  },
  loops = {                            -- every declared counter
    ["review-fix"] = { count = 1, limit = 3, exhausted = false },
    -- limit is nil when the counter is uncapped
  },
  fanout = nil,                        -- present iff the current visit fanned out:
    -- { join = "all"|"any"|"quorum", quorum = 0,
    --   total = 3, succeeded = 2, failed = 0, cancelled = 0, running = 1,
    --   satisfied = false, joined = false, abandoned = false,
    --   succeededLabels = { "verifier-a" } }
}
```

Excluded on purpose, each with its reason:

- **Artifact bodies, summaries and verdict scores.** Reading them would let a
  guard re-judge the work — the decision ADR 0021 §1 reserves to the bot and
  the person, and ADR 0073 §3 restates ("it cannot read a score, an artifact,
  a finding or a count" of the *work*). Presence (`produced`) is shape; content
  is judgement. This is the new line replacing ADR 0073's: **a guard may read
  counts and names the ledger already recorded (loops, join tallies, verdict
  words), never the evidence those facts summarise.**
- **Criteria text, chat ids, timestamps, publication URLs.** Routing must be
  reproducible from the ledger row alone (§8 determinism); a clock or a chat
  id in `facts` would make the same row route differently on replay.
- **`facts.path` is present but is not the path mechanism.** See §4: rule is
  by edge modifier; the fact exists so a guard may *also* condition on it
  (e.g. a loop cap that differs per path cannot be expressed by the modifier
  alone), at the cost of the author owning that duplication.

A guard must be **total** over this shape: defined (no error) for every
combination the engine can present, including `verdict = nil` on a judged
stage's smoke call (§9). Returning a non-boolean is a runtime guard error
(§9), not a coercion.

### 3. Selection semantics: exactly one eligible edge, or no move

A stage becomes *exitable* at one event, fixed by its contract — this is
what replaces the trigger vocabulary:

- unjudged stage: its declared deliverables are all recorded
  (`event.kind = "deliverables"`; a fan-out that joined or was abandoned
  presents at this same event, with the join state in `facts.fanout`);
- judged stage: a verdict is recorded (`event.kind = "verdict"`), or a
  person verdict for a `confirm` finish.

There is no `on:` field anymore. `loopBack`, `advance` and `outcome` survive
only as **facts** (`facts.verdict.*`), which is the whole of #653 §(3):
review → fix → review is two ordinary edges whose guards read the verdict
word, forming a cycle in the graph data.

Selection, in order:

1. **Candidates** = declared edges with `from == facts.stage`, filtered by
   the path modifier (§4) and by the run's frozen path stage set (ADR 0073:
   an edge into a stage the path excludes is never a candidate).
2. **Eligibility**: evaluate each candidate's guard against the same facts
   snapshot. A guard error aborts selection entirely (§9) — a half-evaluated
   candidate set must not move a run.
3. **Exactly one** eligible edge → take it (§5 loop check, §6 publishes),
   count it, append history. **Zero** → no move, no count; record
   `WorkflowAttention` naming the stage, the event, the path and every
   candidate edge's id and label (labels only; why a guard returned false
   is the author's to say in the label). **More than one** → no move, no count; `WorkflowAttention`
   naming the conflicting edge ids/labels. The engine never picks "first
   declared": declaration order is not a routing rule a reader can see in a
   graph view, and silent precedence is how a template grows an ambiguity
   nobody notices.

Two preserved exceptions:

- **`escalate` never routes.** A verdict (or named outcome) of `escalate` is
  a durable wait for the person (ADR 0073 §2), evaluated before guards: no
  guard may route it, and a template may not declare an edge "for" escalate
  (§9 load-checks this only for the derived legacy form; for Luau the
  pre-guard wait *is* the semantics, stated here).
- **Hand moves.** ADR 0073 §5's compatibility path (a bot calling `advance`
  itself) is unchanged for templates with no edges. For a guard template, a
  hand move must land on the edge §3 would select under current facts; the
  engine evaluates guards for the check and refuses by name otherwise. What
  a hand move may no longer do is contradict the guard-selected route —
  the same tightening ADR 0073 §5 applied to paths and outcome routes.

### 4. `path` is an edge modifier, not (only) a guard input

Both mechanisms were candidates; the decision is **modifier primary**:

| | guard reads `facts.path` | edge `path = "tiny"` modifier |
|---|---|---|
| Load validation | none possible (any string logic) | name must be a declared path; `from`/`to` must be in it (§9) |
| #648 tiny edge | author re-tests path in every guard on `review` | one attribute on one edge |
| Graph UI | invisible (inside a function body) | edge attribute, filterable |
| Precedence vs unmodified edge | author-defined, per guard | one rule, engine-wide (below) |

Modifier rule: if the run froze a non-empty path `P` and at least one
candidate edge has `path == P`, candidates are exactly those edges; otherwise
candidates are the edges with **no** modifier. Edges modified for a different
path are never candidates. This is #653 §(4) verbatim, and it is what lifts
the one-transition-per-trigger limit behind #648: `review` gains
`review-done-tiny` (`path = "tiny"`) beside `review-merge` (unmodified)
without a copied `tiny-review` stage — provided the `tiny` path's stage set
declares both stages (§9). The path stage-set declaration itself (ADR 0073
§1) is unchanged and still load-checked; the modifier does not replace it.

`facts.path` remains in the snapshot (§2) for the cases a modifier cannot
express (a guard that behaves differently per path on a *shared* edge), but
a template that routes by string comparison in guards where a modifier
belongs is valid-but-unguided; the spec's stance is that the modifier is the
mechanism and the fact is the escape hatch.

### 5. Loops: counters on edges, explicit `onExhaust`

- A `loops` entry declares a **counter** (`{ name = "review-fix", limit = 3,
  onExhaust = … }`; `name` is the counter's key, spelled `edge` in the
  existing canonical `WorkflowLoop` it converts into). Edges reference it
  with `loop = "review-fix"`. Several
  edges may share one counter (today `review → fix` and
  `merge-proposal → fix` share `review-fix`'s cap of 3 rounds total); that
  sharing is preserved because it is a statement about rounds, not edges.
- A counter is incremented **when a traversing move commits**, never when an
  edge is merely selected or evaluated. `limit = N` admits exactly `N`
  traversals (ADR 0023 §1, unchanged). Uncapped counters have `limit = nil`
  and must not declare `onExhaust` (§9).
- **Exhaustion.** When the uniquely selected edge's counter is at its limit,
  the edge is *not* taken and *not* counted. Then:
  - `onExhaust` absent → today's behaviour (ADR 0023 §2/§4): refuse, raise
    `WorkflowAttention { for_person = true }`, the person decides. This is
    the default because most templates should not silently route around a cap.
  - `onExhaust = { edge = "<id>" }` → the named edge is the fallback: it must
    be a declared edge **from the same stage**, on a **different** counter
    (or none), and it is taken only if §3 selection over the fallback alone
    succeeds (modifier-filtered, guard true, its counter not exhausted).
    Its traversal is counted under its own counter and recorded in history
    under its own id; the exhaustion itself is recorded in the step's note.
    If the fallback cannot be taken, behaviour falls back to the absent case
    (attention, for the person), with the reason naming both.

This amends ADR 0023 §4 knowingly: an automatic destination *is* now modelled,
but only as a named declared edge — never as the engine inventing a stage —
and only when the template author writes it. For `development`, the prototype
declares `review-fix`'s exhaustion route to `review-merge` ("propose what is
there", ADR 0023 §2's own words), which is the one place the current skill
already sends an exhausted loop.

### 6. Verdict, outcome and publish steps migrate as facts and gates

- **Recording is unchanged.** `WorkflowVerdict { verdict, outcome? }`, the
  reviewer-thread separation (ADR 0046), person verdicts for `confirm`
  (ADR 0058/0068), and `escalate` as a wait all stay byte-for-byte. The bot
  tools that record verdicts do not change.
- **Routing changes.** `TransitionOn` (`deliverables/advance/loopBack/outcome`)
  leaves the authoring vocabulary. Internally it remains on the canonical
  transition type, for two reasons only: (a) frozen runs and YAML templates
  still carry it (§11), and (b) `publishes_on`'s legacy signature consumes
  it. For guard templates the engine derives an equivalent *decision word*
  at selection time from facts (`outcome` if named, else the verdict word,
  else `deliverables`) and the publish gate below uses facts directly; the
  stored transition for a guard edge carries the new additive value
  `on = "guard"` (serde-additive; old rows cannot contain it and never need
  to parse it — a row frozen from a guard template is only read by an engine
  that knows guards).
- **`publishes` stays on the contract** (`publish-issue`, `publish-pr`,
  `post-review`, `merge-pr`, with `on_unavailable`), spelled identically in
  Luau, including the mapping form `{ step = …, on_unavailable = … }`.
  Per-edge publish lists are **not** introduced: ADR 0073's orphan-PR fix
  (a conclusion outcome into `done` publishes nothing) is an engine rule,
  and re-stating it per edge in every template would be 28 chances to get
  it wrong. The gate for a selected edge `e` under facts `f` is:
  - `merge-pr` runs iff `e.to` is the terminal stage, a verdict is present,
    `f.verdict.word ~= "loopBack"` and the verdict allows a move. (Today's
    rule — `advance`/named-outcome into terminal — restated over facts.)
  - every other step runs on any selected-edge departure from the stage,
    **except** a *concluding* selection: verdict present, `f.verdict.outcome`
    named, `e.to` terminal → no non-merge step runs (ADR 0073 consequence,
    unchanged: `budget-met` opens no orphan PR).
  - `publish-issue` at run start (entry stage only, §9) is untouched.
- **`finishing_transitions` / `mergeMode`** keep working over the canonical
  graph, with one honest simplification: whether a guard *could* select a
  terminal edge under some verdict is undecidable in general, so
  `finishing_transitions` returns **every declared edge into the terminal
  stage** from the stage, regardless of its guard. `mergeMode`
  (`auto`/`confirm`) continues to gate the terminal move exactly as today
  (the gate reads the verdict's provenance, not the guard), so no behaviour
  changes for `confirm` templates; for `auto` templates the guard itself is
  what stands between a verdict and the terminal edge, visible in the graph.

### 7. Fan-out and join: contract defaults, facts for routing

- `contract.fanout` (bool) is unchanged. A new optional
  `contract.join = { rule = "all"|"any"|"quorum", quorum = <int> }` declares
  the **default** join for that stage; `start_workflow_fanout`'s explicit
  `join`/`quorum` arguments still win when given, and the current engine
  default (`all`) applies when neither is given. Today every caller passes
  the rule explicitly; the contract default exists so a template *can* say
  "this stage joins on any" once, where a reader of the graph sees it.
- The join itself is **not** a guard decision: `join_fanout`/`abandon_fanout`
  remain the acts that satisfy the stage (ADR 0073's swarm note stands —
  the engine counts outcomes, the stage's business is what they mean). What
  guards gain is read access to the tallies (`facts.fanout`, §2) at the
  exit event, so e.g. an `attempt`-stage exit can route on
  `satisfied` vs `abandoned`. Guards do not *cause* a join earlier than
  `join_fanout` is called; exitability (§3) still requires the join act.
- ADR 0073's un-solved swarm row ("the join cannot say how many children
  succeeded") is thereby *solved as a fact* (`succeeded` count) while staying
  unsolved as engine judgement — exactly the §2 line.

### 8. Where Luau runs: a new evaluator inside the engine crate

**Decision: a workflow evaluator module in `crates/engine`
(`crates/engine/src/workflow_luau.rs`), using the `mlua` (Luau) dependency
the engine already links for plugin services. No new crate; the plugin
service VM is not reused as a process, only its setup pattern is.**

Why not reuse the plugin VM (`crates/engine/src/plugins/service/vm.rs`):
it is a long-lived, per-plugin, stateful service (dispatch/describe/done,
an `Ops` trait reaching the host, permissioned natives). A guard evaluation
must be ephemeral and effect-free; borrowing that VM would import its
lifecycle and its `StdLib::OS` surface into a routing decision. Why not
depend on `crates/visual`: it is the app-side visual sandbox (256 KiB
scripts, 64 MiB, render budgets); the engine must not depend on the UI
runtime for ledger routing, and its limits are wrong for a 20 KiB data file
evaluated per transition.

Evaluator contract:

- **Fresh `Lua` per evaluation.** Load: execute the template chunk, extract
  the table and guard functions. Evaluate: execute the (frozen, §11) source
  again and call the one guard. Template execution is rare (library load;
  one per stage exit) and the top-level is pure data building, so
  re-execution per guard is acceptable for the prototype and buys the strong
  property that no guard can observe another guard's locals or a previous
  call's mutations. (A cache keyed by source hash is a later optimisation
  only if profiling demands it; it must not change semantics.)
- **Standard libraries:** `TABLE | STRING | MATH | UTF8 | BIT` only.
  `math.random` is removed (determinism, §2); `io`, `os`, `coroutine`,
  `debug`, `loadstring`/`load`, `require`, `getfenv`/`setfenv` are absent;
  `lua.sandbox(true)` is applied as in the visual/plugin VMs. No host
  functions are installed — not even `print` (a guard that prints is a guard
  that logs to nobody; the label field is the logging surface).
- **Limits (constants, tunable together):** template source ≤ 128 KiB;
  converted table depth ≤ 8, ≤ 256 stages, ≤ 1024 edges, ≤ 256 guards,
  ≤ 1 KiB per string; Lua memory limit 8 MiB; wall-clock budget 100 ms for
  the load execution, 10 ms per guard call, enforced with `set_interrupt`
  checked every 256 safepoints (the plugin VM's pattern, bounds tightened
  to workflow scale). Exceeding any limit is a load error (§9) or a guard
  error (§3), never a hang.
- **Conversion is strict.** The returned table is walked by the engine:
  functions are accepted only under `guards`; userdata, cycles, non-string
  keys where names are expected, non-integral numbers for integer fields,
  and unknown top-level or per-entry keys are load errors naming the key
  path (`edges[3].guard`). `facts` tables built by the engine are plain
  tables with no metatables.

### 9. Load-time validation and error surface

`validate_template` (extended, same "refuse by name, list the alternatives"
style — the refusal text is the interface, ADR 0073 §Consequences) plus the
Luau conversion checks. A template that fails is **rejected whole**: added
to `TemplateLibrary::rejected` with `{ id, file, error }`, the bundled
`development` answers in its place (ADR 0072 §3), exactly as a broken YAML
does today. No partial graph ever reaches a run. Checks, beyond the existing
stage/path/contract/publish shape checks (all retained):

1. Source size, table shape, unknown keys, key-path type errors (§8).
2. Stages: non-empty, unique case-insensitively, entry and terminal declared.
3. Edges: unique ids; `from`/`to` declared; `label` present (≤ 80 chars);
   `guard` id exists in `guards`; `path`, if present, is a declared path
   whose stage set contains both `from` and `to`; `loop`, if present, is a
   declared counter; no two edges share `(from, to, path, guard)`.
4. Guards: every declared guard is referenced by ≥ 1 edge (dead guards are
   rejected — a guard nobody can fire is a lie in the graph view); every
   guard is **smoke-called once at load** with a synthetic facts snapshot
   for its edge's `from` stage (verdict present iff that stage is judged,
   with `verdict = "advance"`). A smoke error or non-boolean return is a
   load error naming guard id and Luau line. (Guards must be total, §2;
   the smoke call is what makes "total" checkable for the common typo.)
5. Loops: unique counter names; `limit > 0` when present; `onExhaust`
   requires a limit, names a declared edge from the same stage on a
   different counter (§5).
6. Graph reachability (new, and only when `edges` is non-empty — an
   edge-less template is the ADR 0073 compatibility path and is exempt):
   every stage is reachable from `entry` over declared edges (ignoring
   guards, modifiers and path sets — a path may enter a stage another path
   cannot); the terminal stage is reachable from every stage. Violations
   name the stage. This is the minimum graph analysis a node-view UI needs
   to be honest, and it is deliberately only reachability, never
   guard-satisfiability (undecidable, and not the loader's judgement).
7. Contracts: existing checks retained (declared stage, known publish steps
   and policies, `publish-issue` only on an entry stage (template or any
   path's), outcomes only on judged stages); plus `join` present only when
   `fanout = true`, `quorum > 0` iff `rule = "quorum"`, rule in the closed
   set. A judged stage with edges but no edge into any other stage is caught
   by (6).

Runtime guard failures (error, non-boolean, budget) and zero/multiple
selection (§3) all take the **same** path: no move, no count, one
`WorkflowAttention` on the run (the existing once-per-stage-visit notice),
reason text carrying guard id + label + the Luau error with chunk line
(`<template-id>:<line>: …`), and the run's chat is woken as it is for an
exhausted loop today. Load errors are *not* attention rows: they reject the
template before any run exists.

### 10. Prototype: port `development` only, in four steps

No other template, no YAML removal, no `tiny` path in the prototype itself
(#648 lands on top of it as step 4's *first user*, under its own issue).

1. **Evaluator + loader (no bundled change).** `workflow_luau.rs` (§8),
   `.luau` files discovered beside `.yaml`/`.yml` in `load_dir`, dispatch
   by extension, canonical `WorkflowTemplate` conversion, guard bindings
   held as `{ source_hash, guards }` (§11). Fixture templates under test
   only. *Done when:* a fixture Luau template loads, routes a run through
   deliverables → verdict → loop, and every §9 rejection above has a test
   naming its error.
2. **Hand-port `development` beside the YAML.** Write
   `crates/engine/workflows/development.luau` by hand (28 transitions →
   28 edges; guards `always`, `onAdvance`, `onLoopBack`,
   `outcomeIs(<name>)` bindings), keeping every stage, contract, path,
   counter and cap. The YAML stays as a test asset. *Done when:* an
   equivalence test parses both files and asserts (a) static isomorphism —
   same stages, entry/terminal, mergeMode, paths (name/entry/stage-sets),
   contracts (role/produces/judged/fanout/outcomes/publishes), counters
   (name/limit), and edges (from/to/loop/path); and (b) behavioural
   equivalence — for every stage exit, drive both templates' selection
   over the same facts matrix (deliverables-complete; each verdict word;
   each declared outcome; each path) and assert the same destination (or
   the same no-move) — and the existing workflow test suite passes against
   the Luau-produced template (transition/contract counts updated in the
   one place that pins them).
3. **Cut over bundled + seed.** Bundled asset and the seeded pair switch
   to `development.luau` (seed marker/checksum machinery unchanged, ADR 0072);
   a home `development.yaml` still loads and still wins over the bundled
   copy by id (ADR 0072 §3 precedence is by id, not format); `view()` gains
   `format: "luau" | "yaml"` per entry (and `deprecated: true` for yaml).
   *Done when:* a fresh home seeds `.luau`, a home with the old `.yaml`
   seed walks unchanged and reports `format: "yaml"`, a home with a broken
   `.luau` falls back to bundled with a `rejected` row, and a run frozen
   from the YAML template completes under legacy routing (§11).
4. **First modifier user (#648, separate issue/PR).** Add the `tiny` path
   and its `path`-modified edges to `development.luau`; no engine change.
   *Done when:* a `tiny` run walks implement-equivalent → judged review →
   `done` without `merge-proposal`, and a `feature` run is unaffected.

Test command for the engine suite (the workflows tests need the stack
headroom): `RUST_MIN_STACK=33554432 cargo test -p zeron-engine --test workflows`
plus the `workflows.rs` unit tests. The prototype is complete when steps
1–3 are green; step 4 is explicitly #648's, listed here only to prove the
modifier (§4) carries it without new engine vocabulary.

### 11. Migration, frozen runs, and the YAML sunset question

- **Frozen runs are the compatibility boundary.** `WorkflowRun.template`
  already freezes the canonical template at birth. Guard templates add two
  frozen fields: `templateSource` (the exact `.luau` text) and its SHA-256.
  On resume, the engine re-executes that source to rebind guards and
  verifies the hash; a mismatch (a hand-edited ledger row) refuses moves
  with an attention row naming the mismatch — never a silent rebind to the
  home file, which may have been edited since the run started. The home file
  changing mid-run is, as today, irrelevant to the run in flight.
- **YAML templates keep loading** through the prototype and until the sunset
  criteria below are met. Their routing is the legacy trigger logic over the
  canonical graph (derived decision word = the stored `on`), so one engine
  walks both formats; `check_move`/`publishes_on` keep their current
  meanings for `on != "guard"` transitions.
- **Home seeds are never rewritten** (ADR 0072 §2): an existing
  `development.yaml` seed stays and wins; `staleSeeded` for a yaml-seeded
  home compares against the last YAML checksum the engine still ships as a
  test asset… — decision: once bundled switches to Luau, a yaml home seed
  reports `format: "yaml"` (the actionable fact) and `staleSeeded` compares
  its marker against the *Luau* bundled checksum, i.e. reads `true`. That is
  honest ("your copy is not what this engine would seed today") without the
  engine keeping a second checksum lineage alive. Taking the new default
  remains the documented manual act: delete the yaml (bundled answers), or
  copy the asset. No automatic conversion of home files in the prototype;
  a YAML→Luau converter for hand-written bot templates is follow-up work,
  motivated only if such templates exist beyond `development`.
- **Sunset criteria for the YAML loader** (a later ADR/issue decides the
  date; this spec fixes the conditions, not the calendar): (a) bundled and
  seeded defaults are Luau for at least one shipped release; (b) no in-repo
  YAML template remains except as a test asset; (c) a converter exists or
  every known bot-home YAML template has been hand-ported. Until all three
  hold, removing the loader would break bot homes for no gain.

## Appendix A — Alternative considered: Pkl (added 2026-12-15)

[Pkl](https://pkl-lang.org/) (Apple) was evaluated against Luau before the
prototype. Summary of the evidence, then the verdict. Claims marked
`[推測]` are inferences from the cited behaviour, not measured facts.

| dimension | Luau (chosen, §8) | Pkl |
| --- | --- | --- |
| Data validation | Strict conversion to the canonical `WorkflowTemplate` with named-key errors (§9); no author-side schema to keep in sync | **Typed classes are genuinely stronger for the data part**: a class fixes an object's structure (unknown/misspelled properties are errors), types and constraints (`String(length >= 3)`, union literal types like `"dev"\|"prod"`) are validated, and errors carry source spans. Two caveats: validation happens **at evaluation of forced properties** (Pkl is lazy — an unforced bad property may not error until read), and the class schema would duplicate `WorkflowTemplate`'s fields in a second schema the Rust side must still mirror. |
| Guard equivalent | Guard = Luau function in the `guards` table, called in-process with a facts table (§2) | Lambdas are first-class typed values (`Function1`, `(f: Facts) -> Boolean`), and lambda constraints exist — the *language* can express guards. The *embedding* cannot call one as a value: official Swift/Go bindings spawn `pkl server` and speak MessagePack message passing, so a guard call means an `Evaluate` request for an expression like `guard.apply(facts)` per selection `[推測: per-selection round-trips stay cheap enough; not measured]`. Java/Kotlin bind directly (no JVM in this engine). |
| Rust embedding (official) | `mlua` is already an engine dependency (plugin VMs); incremental cost ≈ 0 linkage `[推測: no new native dependency]`, no new crate | **No official Rust binding.** Options: (a) bundle the native `pkl` binary (≈84–90 MB per platform in 0.33.1 releases) and spawn `pkl server` — a subprocess protocol client (MessagePack + Pkl binary encoding) to write and maintain in Rust; (b) link `libpkl`, the C library new in Pkl 0.33 — still the same message-passing protocol behind a C interface, ≈100 MB statically linked or a user-installed shared library dynamically, per-OS/arch archives, no cross-compilation. Either way the engine ships or requires ~100 MB and a bespoke protocol client. |
| Rust embedding (third-party) | — | `pklr` (jdx, MIT, pure Rust, `eval_to_json` → `serde_json::Value`, an `eval-core` feature with host-supplied IO) is real and used as `hk`'s default backend since 2026-06. But it is an unofficial reimplementation: `hk`'s own docs say it may not support every Pkl feature, and its v6→v7 releases (2026) were breaking semantic-convergence changes. Its JSON-valued API also cannot return the guard functions themselves `[推測: guards would need wrapper-module expression evaluation per call; the crate's expression API was not verified]`. Betting the ledger's routing on a 9-month-old reimplementation's conformance is not justified when the official path costs 100 MB. |
| Sandbox | `mlua` memory cap + interrupt time budget, stdlib subset, no IO — patterns already running in-tree (visual: 64 MiB/250 ms; plugin VM: deadline ticks) | I/O sandboxing is well designed (module/resource allowlists, `rootDir`, timeout, trust levels) **but** Pkl's own threat model states it has **no CPU/memory sandbox flags** — resource exhaustion is explicitly out of scope and must be handled externally. A looping guard in-process would hang the engine thread; timeouts exist as a setting but do not bound memory. |
| Author burden | Bots and people in this product already write Luau (UI, plugins, visuals); a template is one file next to `development.md` | A new language and class-schema idiom for one file; excellent official tooling (LSP, `pkldoc`) exists but neither runs in a bot's home today. The schema duplication (Pkl classes vs `WorkflowTemplate`) is a permanent sync tax on every template change. |
| Sustainability （息切れ） | Luau is already a committed in-product dependency (engine plugins + visual crate) | Official Pkl is **not** dying: Apple-maintained, 0.33.1 (2026-11), and `libpkl` is active investment. The risk is not abandonment but fit (size, protocol, sandbox, Rust). `pklr`, by contrast, is young and churn-prone. |

**Verdict: Pkl is not adopted for the prototype; Luau (§8) stands.** The
decisive, evidence-backed reasons, in order: (1) no official Rust embedding
path exists whose cost is proportionate — ~100 MB native artifact plus a
hand-written MessagePack/binary-encoding client, or an unofficial
reimplementation with stated conformance gaps; (2) the official threat model
disclaims CPU/memory limits, which §1/§8 require of a guard that runs on
the ledger's hot path; (3) typed classes win only on data validation, which
§9's strict conversion already covers to the extent the graph needs, while
guard opacity (zero/multiple-match, reachability) is identical in both.

Revisit Pkl if any of: an official Rust binding (or a `libpkl` host-callable
function API at ≪100 MB) ships; `pklr` passes the official conformance
suite and holds stable semantics across a release cycle; or §9's conversion
errors prove insufficient for template authors in practice (measure first —
this is currently `[推測]` either way, as no Luau template has been
load-rejected in the wild yet).

## Consequences

- One graph vocabulary serves sequential, branching, looping and fan-out
  exits; `loopBack` as a trigger disappears, and the review/fix cycle is
  two edges and a counter a reader can draw. The future node-view UI reads
  the canonical graph; labels give every edge its sentence.
- The thin-machine line moves but holds: guards route on names and counts
  the ledger recorded; they cannot read evidence (§2). A guard is therefore
  still not a judgement — the reviewer still decides `advance`/`loopBack`/
  outcome, the person still owns `escalate`, `confirm` finishes and
  exhausted loops without a declared fallback.
- New failure modes are explicit and boring: zero/multiple eligible edges
  and guard errors stop the run *in place* with an attention row, rather
  than moving it somewhere arguable. The cost is template-author discipline
  (mutually exclusive guards), which §9's smoke call and §3's refusal text
  are designed to teach at load and at first fire.
- #648 becomes an additive template change (new path + modified edges),
  which is the test this design was chosen to pass (§10 step 4).
- Template authors gain a programming language and lose YAML's inability to
  say nothing wrong. The sandbox, size caps and strict conversion (§8) are
  the price: a `.luau` template is code-shaped data, reviewed like code.

## Undecided (noted, not blocking the prototype)

- Exact numeric limits in §8 (source/memory/budget/graph sizes) — starting
  values above; tune against the real bundled file and engine test times.
- Whether an unreferenced guard should reject (decided: reject, §9.4) or
  warn — revisit only if a real template needs a shared guard library idiom.
- The node-view UI's rendering of guards (label only, or last evaluation
  result per edge) — needs `facts` snapshots retained per decision if ever
  wanted; deliberately not stored in v1 (ledger growth vs debugging value).
- Per-edge `publishes` overrides (§6) — only if a template ever needs
  "publish on this exit but not that one" beyond the concluding rule.
- YAML sunset date — gated on §11's criteria, decided by a later ADR.
