# 0073 — A template declares paths and outcomes, and the run takes the one its work needs

- Status: Accepted (implemented: `WorkflowPath` and `StageContract.outcomes` in
  `crates/proto/src/workflow.rs`, `paths`/`outcomes` in
  `crates/engine/workflows/development.yaml`, path and outcome validation in
  `crates/engine/src/workflows.rs`, outcome routing in
  `crates/engine/src/rpc/workflows.rs`)
- Date: 2026-12-07
- Issue: [#419](https://github.com/crcrworks/crosspond/issues/419)
- Amends: [0021](0021-lightweight-workflows.md) — §1's "one run, one stage list"
  is now "one run, one **path** through the template's stages": a run freezes a
  named route beside its criteria, and a stage the route excludes is never
  entered, offered or recorded. The thin-machine argument is unchanged: a path
  and an outcome are still names, not decisions.
- Amends: [0060](0060-the-engine-takes-the-declared-transition.md) — §1's three
  triggers become four: `deliverables`, `advance`, `loopBack`, and `outcome`,
  which routes one of a judged stage's declared names. §2's "one trigger from one
  stage has one next stage" now holds per name, so a binary judgment can still
  branch to two different terminal outcomes by **saying which**.
- Settles: `check_move` vs `next_stages` (below, §5).
- Builds on: [0023](0023-a-capped-loop-edge-refuses-the-crossing-past-its-limit.md)
  (a cap is enforced, and a routed edge is counted and capped the same way),
  [0072](0072-the-default-workflow-is-a-seeded-file.md) (the template is a
  seeded file), [0061](0061-a-workflow-declares-its-forge-steps.md),
  [#248](https://github.com/crcrworks/crosspond/issues/248) (the no-change
  outcome this generalises), [#145](https://github.com/crcrworks/crosspond/issues/145)
  (templates as data)

## Context

A template could branch in exactly three ways: a stage's deliverables were
complete, a judged stage's verdict said `advance`, or it said `loopBack`. Each
fired one fixed destination per stage. So every specialised method was a whole
separate file — `why`, `bug-fix`, `perf-issue`, `refactoring`, `swarm`, each a
copy of `development`'s stages with a different middle — and the bot had to pick
one **before** it knew what the work would turn out to be. A person asking for
"the sync is slow" got a `perf` workflow or a `bug-fix` workflow, and finding out
an hour in that the number was already inside the budget meant the run was the
wrong shape.

Their stages overlapped `development`'s almost completely. What forced five more
files was not a different kind of stage but a route or a stage presence the
vocabulary could not express:

| method | the branch it needed | why the three triggers could not say it |
| --- | --- | --- |
| `perf` | after `measure`: budget already met → `done` with a measurement | the verdict answered `advance` (one fixed destination) or `loopBack`; neither ended the run |
| `bug-fix` | after `root-cause`: not a defect → `done`; defect → `fix` | two fixed destinations off one binary word, and `advance` cannot also mean "and stop" |
| `why` | after `decide`: no change needed → `done` with a conclusion | the same `done` off a judgment that was not an `advance` |
| `refactoring` | `characterize` only when the code has no coverage | a stage is either in the template or not; nothing can enter it conditionally |
| `swarm` | `synthesize` only when more than one attempt ran | the same, and the join cannot tell "one succeeded" from "three did" in a way a route reads |

The last row is the one this ADR does **not** solve as stated, and says so: a
join still cannot say how many children succeeded, and `swarm-race` therefore
enters `synthesize` on every run, which is a stage that says "one attempt, kept
as it is" honestly rather than a conditional it cannot express. That is the
line: a route the ledger's facts can name is in the vocabulary; a count of
children is a predicate, and predicates stay out.

## Decision

1. **A template declares named `paths`.** `paths: [{name, entry, stages}]`,
   where `name` is the route (`feature`, `bug-fix`, `perf`, `why`,
   `refactoring`, `swarm-race`), `entry` is where a run on it starts, and
   `stages` is the set the run may occupy. `start_task` and `workflow_state`
   name one; the run freezes it beside the criteria (`WorkflowRun.path`), and a
   stage outside the chosen path is **not entered, not offered by
   `next_stages`, and not recorded in history**. Naming none is the template's
   own default route (`entry` and every stage), which is what `development`
   walked before paths existed; a run whose row has no `path` walks every stage,
   so a ledger written by an older engine reads as it always did.

2. **A judged stage declares named `outcomes`.** `outcomes: [defect,
   no-change, escalate]` on `bug-fix`'s `root-cause`; a verdict names one
   (`WorkflowVerdict.outcome`) instead of resting on `advance`/`loopBack`, and
   each declared name has its own transition (`on: outcome`, `outcome: <name>`,
   `to: <stage>`). The vocabulary's one addition to `TransitionOn` is
   `Outcome`. A name the stage does not declare is refused by name, **with
   nothing moved or counted** — the refusal lists the names it may use. A
   declared outcome with no route is a load error unless it is `escalate`
   (the person's word, a durable wait rather than a move). A stage that declares
   none is judged with the three words it always had.

3. **A path is a name over stages that already exist, never a condition.** It
   cannot read a score, an artifact, a finding or a count; it does not nest; it
   does not add a stage the file does not declare (that is a load error). Its
   whole job is to say where a run starts and what it may occupy. This is the
   line ADR 0021 drew when it refused issue #43's compiler: the closed set of
   names is the smallest thing that expresses "this run is a bug fix" and "this
   verdict found no defect", and it keeps the judgement — is there a defect, is
   the budget met — where it was, with the reviewer and the person.

4. **The routes are frozen per run, and the markdown is per route.** `path` is
   copied into the run at start like the template and the criteria, so a later
   edit to the YAML never changes a run in flight. The five method procedures
   are **folded into `development.md` as sections selected by path** (§7–§11),
   not kept as `workflow_skill` sub-procedures: a sub-procedure would be a second
   document the engine has to resolve by the same name, and the markdown is the
   one place the engine deliberately does not parse. A `bug-fix` run reads §7 and
   then §3–§6, which it shares with every other route; the sections say which.

5. **`check_move` now checks the route, as `next_stages` always did.** This was
   the issue's open question: `check_move` never consulted
   `template.transitions`, so a hand `advance` could jump anywhere, while
   `next_stages` (what the bot reads) offered only declared targets. With paths
   and outcomes that asymmetry gets more expensive — a hand move could enter a
   stage the path excludes, or take a stage the verdict's outcome did not route
   to, and the run would then be in a stage its own record says it never
   occupies. So:

   - `check_move` refuses a destination the run's path excludes, by name, and
     lists the stages it may occupy;
   - a move out of a judged stage whose verdict named an outcome is refused
     unless it lands where that name routes — the engine takes that step itself
     in the happy path, and the hand move may only follow it;
   - every other hand move stays free, exactly as before: a template that
     declares transitions is still walked by the engine, and a bot that moves a
     stage the template does not declare a step for is doing what the
     compatibility path always allowed. What the hand move may no longer do is
     contradict the two facts the run froze — its route and its verdict's word.

   The compatibility path is unchanged: a template with **no** transitions
   has no `next_stages` filter beyond the path, and its bot still walks it.

6. **`start_task` takes the path too.** `NewTask`/`NewRun` carry it
   (`prepared.path`), `prepare` refuses a name the template does not declare
   before any thread exists, and `publish-issue` is accepted on a path's entry
   stage as well as the template's (`bug-fix` files its issue at `reproduce`).

## Consequences

- One `development` template carries the five methods, and `workflow_templates`
  offers one entry with six `paths` instead of six files. A bot writing its own
  YAML can declare paths and outcomes with the same rule; a template that
  declares neither is walked exactly as before.
- The run's `no-change`/`budget-met`/`conclusion` outcomes end it with their
  artifact as the answer: no pull request is opened for a change nobody made,
  and `merge-proposal` is not entered. `history` shows the run reaching `done`
  through the routed edge (`root-cause-done`, `cause-done`, `measure-done`,
  `decide-done`), which is what a reader checks the conclusion against.
  **The engine enforces that, not the stage's `publishes` list** (review round
  1): `publishes_on` refuses every non-merging step on a named outcome that lands
  on the terminal stage, because a conclusion is not a proposal to publish. The
  first draft had the rule only for `merge-pr`, so `perf`'s `measure` — which
  declares `publish-pr` for its `improved` route — opened an orphan pull request
  on `budget-met`. A stage cannot express "publish only on one of my outcomes"
  without per-edge conditions, so the engine says it once, for every template.
- `perf` carries `review` and `fix` in its stage set even though its route starts
  at `baseline` and ends on a measurement: the proposal's own rounds use them,
  and a path that excluded them would have a declared `loopBack` the run cannot
  take. The route is where a run starts and what it may occupy, not only the
  happy path's shortest road.
- A verdict names a word its stage declared, and an undeclared word is refused
  before anything is written — so `no-change` cannot be typed on `review`, and
  `fixed` cannot be invented halfway through.
- `swarm-race` enters `synthesize` on every run, including one with a single
  attempt: the join still cannot say how many children succeeded, and that is a
  predicate the vocabulary keeps out. The section says so rather than pretending
  the stage is conditional.
- The binary words are still there: `review` on every path is judged with
  `advance`/`loopBack`/`escalate`, so a template that wants no new vocabulary
  loses nothing. `escalate` survives as the exception path on a stage that
  declares its own outcomes by naming it among them.
- An `outcome` verdict still carries a `verdict` (`advance` or `loopBack`): the
  name says **where** the run goes, the verdict says whether the work stood.
  `allows_a_move` reads both, and `escalate` — bare or named — is always a wait.
- The refusal text is the interface: "`measure` is not on the `feature` path
  this run walks" and "`good-enough` is not an outcome of stage `measure`: it
  declares …" are the two errors a bot sees, and each names the fix.
