# ADR 0021: A workflow is a stage the skill walks, and only the stage is state

- Status: Accepted (implemented: `zeron_proto::WorkflowRun`, the
  `workflows.json` ledger with its two bundled templates, the IPC surface, the
  four bot tools, and the bundled procedure skill).
- Date: 2026-12-05
- Issue: [#46](https://github.com/crcrworks/crosspond/issues/46)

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

2. **The procedure is bundled data, not code.** `crates/engine/skills/development.md`
   is `include_str!`ed and served by `GetWorkflowSkill`, and the templates beside
   it name the stages the markdown names (`development`: entry `implement`,
   `implement → review → fix → merge-proposal → done`, terminal `done`, the
   `review-fix` edge capped at 3). A unit test walks the markdown and fails if a
   template stage is not mentioned, so the two cannot drift silently. The skill
   teaches the bot to use `workflow_state`, `advance` and `workflow_criteria`;
   the engine never parses it.

3. **Acceptance criteria are frozen with the run.** `criteria` is written once,
   at start (or by `workflow_criteria` action `set` if the run started without
   them) and then refused by name ("read-only"). The point is not enforcement —
   the engine cannot check a criterion — but that the goal cannot quietly become
   easier halfway through, and that a restart, a compaction or a second bot reads
   the same words the person agreed to.

4. **The engine validates shape, not judgement.** `advance` refuses a stage the
   template does not declare, a stage the run is already in, and any move out of a
   terminal stage; it increments the named loop edge monotonically (counts never
   go down, an unnamed edge counts nothing) and appends to history, pruned to the
   last 100 steps and finished runs to the last 500. Nothing validates that
   `implement` is actually done — an agent that lies writes a history that says
   so, which is the same exposure it has over its own transcript.

5. **The ledger is one device-local file.** `crates/engine/src/workflows.rs`
   keeps `workflows.json` under the profile's store root, beside
   `commitments.json` (ADR 0011/0018): one `State` behind a mutex, atomic
   tmp-write/rename per change, a restart reopens it as it was. Start refuses a
   second unfinished run for the same task by name, so "which run is this task
   in?" has one answer and a boot cannot silently fork one.

6. **The tools go where the work is, and the caller is pinned.** The four tools
   (`workflow_state`, `advance`, `workflow_criteria`, `workflow_skill`) are
   offered only where a bot's `botId` is in scope — its own conversation and the
   threads it started — and every IPC call resolves the run from the *calling
   chat*, not from a parameter: a session cannot read or move another task's
   position. Naming `run` is allowed for the app's own connection only.
   `ListWorkflowRuns` is the sidepane read: the current stage per task, with its
   loop counts and whether it is finished.

## Consequences

- "Where is this task?" is a row, answerable in one call, and the answer survives
  a restart, a compaction and a new turn; the procedure itself is editable prose
  the person can amend without a release.
- The engine gains no graph, no compiler and no executor: a workflow that needs
  behaviour the template cannot express is a prompt problem, and the honest fix is
  to change the skill.
- Because the machine does not judge, a bot can walk implement → done in one
  move. The cost is bounded: the history records exactly that, and a missing
  `fix-review` count is visible to whoever reads the run.
- One run per task, one task per chat. Multi-chat review, per-edge guards and
  workflow authoring by the person are later work (issue #43), and adding them
  must not move the judgement into the engine.
