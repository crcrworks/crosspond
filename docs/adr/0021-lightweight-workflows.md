# ADR 0021: A workflow is a stage the skill walks, and only the stage is state

- Status: Accepted (implemented: `zeron_proto::WorkflowRun`, the
  `workflows.json` ledger with its one bundled template (`development`), the IPC
  surface, the four tools where a bot works, and the bundled procedure skill).
- Date: 2026-12-05
- Issue: [#46](https://github.com/crcrworks/crosspond/issues/46)
- Amended by: [0023](0023-a-capped-loop-edge-refuses-the-crossing-past-its-limit.md)
  (a declared `limit` on a loop edge is now enforced, not only reported)
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  a template declares the roles a stage needs; `implement` and `review` run in
  separate subbot threads, and the judgment arrives as the reviewer's verdict
  (issue #240).
- Amended by: [0058](0058-a-workflow-says-who-says-done.md) — a template
  declares whether the last move waits for the person (`confirm`) or the
  reviewer's verdict is enough (`auto`), and `advance` keeps it (issue #298).
- Amended by: [0068](0068-auto-is-the-default-merge-mode.md) — `auto` is the
  default and the bundled `development`'s mode (issue #379); a template that
  wants the person's word declares `confirm`.
- Amended by: [0060](0060-the-engine-takes-the-declared-transition.md) — the
  template declares its transitions and the engine takes them, so the bot does
  its stage and not the walk (issue #301).
- Amended by: [0073](0073-a-template-declares-paths-and-outcomes.md) — a
  template declares named `paths` (a run freezes the route it started on and
  never enters a stage the route excludes) and named `outcomes` (a judged
  stage's verdict may name one, routed by its own transition). Both are still
  names over the ledger's own facts — the compiler §1 refused stays refused
  (issue #419).
- Amended by: [0072](0072-the-default-workflow-is-a-seeded-file.md) — §2's
  "bundled data" is now **shipped files seeded into the bot's home**: the
  default `development` is `workflows/development.yaml` with `development.md`
  beside it, the engine keeps no Rust copy of its stages, and the engine's own
  copy is only the fallback a home with no usable file is answered from (issue
  #420).

## Context

A bot asked to build something already walks a procedure in prose: implement,
review, fix what the review found, then hand over a merge proposal. The
procedure lives in the prompt and the transcript, so what "review round two" means
is re-derived every turn, a compaction can lose it, and nobody — the person, a
second bot, the engine — can answer "which stage is this task in?" without
reading the whole conversation.

Issue #43 imagined the heavy answer: a YAML workflow compiler, a transition
graph, guards, per-edge conditions, an engine that authors and executes the
pipeline. That is a second planner in the shape ADR 0018 warned about, and it
fails the product-first test: the parts that are decision-making (is the code
good? is the review satisfied? should we merge?) are exactly the parts that must
stay with the bot and the person, and the parts that are machinery (a stage name,
a count, an immutable goal) are tiny.

So v1 splits the two the other way round from the heavy design: behavior is a
**skill** — markdown the bot reads, edits conversationally, and is free to
ignore — and the engine keeps a **thin machine layer** that records where the
task is and how many times a loop has run. Nothing in the engine decides a move.

## Decision

1. **One run, one entity.** `zeron_proto::WorkflowRun`
   (`crates/proto/src/workflow.rs`) holds `id, taskId, chatId, workflow, stage,
   criteria, criteriaFrozenAt?, loops, history, createdAt, updatedAt`.
   `WorkflowStep` is one recorded move (`from, to, edge?, note?, at`) — the entry
   into `implement` is the first step, so the history is the whole walk. The task
   is the chat walking the run (`task_of` → `chat:<id>`): a task's workroom is
   where its workflow lives, and v1 has no cross-chat review stage (that is
   issue #43's later work).

2. **The procedure is shipped data, seeded into the bot's home, not code.**
   `crates/engine/workflows/development.yaml` is the one copy of the default
   method — entry `implement`, `implement → review → fix → merge-proposal →
   done`, terminal `done`, the edges the machine counts (`implement-review`,
   `review-fix` capped at 3, `fix-review`, `review-merge`, `merge-done`) and
   the transitions the engine takes — and `development.md` beside it is the
   procedure served by `GetWorkflowSkill`. Both are `include_str!` assets the
   engine *parses* as a template, and both are seeded under `<home>/workflows/`
   so a bot (and the person) can read and edit them (issue #420, ADR 0072).
   The engine's own copy is the fallback for a home with no usable file, and
   `workflow_templates` says which copy answered. A unit test parses the
   shipped pair and fails if a template stage or deliverable is not named in
   the markdown, so the two cannot drift silently. The skill teaches the bot to
   use `workflow_state`, `advance` and `workflow_criteria`; the engine never
   parses it.

3. **Acceptance criteria are frozen with the run.** `criteria` is written once,
   at start (or by `workflow_criteria` action `set` if the run started without
   them) and then refused by name ("read-only"). The point is not enforcement —
   the engine cannot check a criterion — but that the goal cannot quietly become
   easier halfway through, and that a restart, a compaction or a second bot reads
   the same words the person agreed to.

4. **The engine validates shape, not judgement.** `advance` refuses a stage the
   template does not declare, a stage the run is already in, any move out of a
   terminal stage, and an edge the template does not count (a typo like
   `review-fx` would otherwise invent a key no limit watches); it increments the
   named edge monotonically (counts never go down, an unnamed move counts
   nothing) and appends to history, pruned to the last 100 steps and finished
   runs to the last 500. Validation and the move happen under the ledger's one
   lock, so two concurrent calls cannot both move the run out of the same stage.
   Nothing validates that `implement` is actually done — an agent that lies
   writes a history that says so, which is the same exposure it has over its own
   transcript.

5. **The ledger is one device-local file.** `crates/engine/src/workflows.rs`
   keeps `workflows.json` under the profile's store root, beside
   `commitments.json` (ADR 0011/0018): one `State` behind a mutex, atomic
   tmp-write/rename per change, a restart reopens it as it was. A successful
   write is on disk before the method returns; a failed one is an error and
   leaves memory as the file has it. Start refuses a second unfinished run for
   the same task **or the same chat** by name, so "which run is this task in?"
   and "which run is this chat walking?" have one answer each and a boot cannot
   silently fork one.

6. **The tools go where the work is, and the caller is pinned.** Threads own the
   work (ADR 0020), so a task's run belongs to the chat that walks it and that
   chat is usually a bot's thread. The four tools (`workflow_state`, `advance`,
   `workflow_criteria`, `workflow_skill`) are therefore offered in a bot's own
   conversation **and in a thread it started**, marked for the session by
   `ZERON_BOT_WORKSPACE` — a separate marker from `ZERON_BOT_ID`, because the
   thread gets the workflow without the bot's own authority (`create_thread`,
   `message_bot` still need the conversation, ADR 0006/0008). Every IPC call
   resolves the run from the *calling chat*, not from a parameter: a thread
   cannot read or move its conversation's position, nor another task's, and the
   conversation starts a run only for work it does itself. Naming `run` is
   allowed for the app's own connection only. `ListWorkflowRuns` is the sidepane
   read: the current stage per task, with its loop counts and whether it is
   finished.

## Consequences

- "Where is this task?" is a row, answerable in one call, and the answer survives
  a restart, a compaction and a new turn; the procedure itself is editable prose
  the person can amend without a release.
- The engine gains no graph, no compiler and no executor: a workflow that needs
  behaviour the template cannot express is a prompt problem, and the honest fix is
  to change the skill.
- Because the machine does not judge, a bot can walk implement → done in one
  move. The cost is bounded: the history records exactly that, and a missing
  `fix-review` count is visible to whoever reads the run. What the machine does
  refuse is a write it cannot place — an unknown stage, an unknown edge, a
  finished run — so the counts it reports are the ones the skill names.
- One run per task, one task per chat. Multi-chat review, per-edge guards and
  workflow authoring by the person are later work (issue #43), and adding them
  must not move the judgement into the engine.
