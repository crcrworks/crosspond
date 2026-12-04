# 0057 — A run works where its turn did

- Status: accepted
- Date: 2026-12-04
- Issue: #297
- Builds on: 0021 (a task's stage), 0031 (a fan-out child runs where the caller says)

## Context

A workflow run's working directory is what the turn's `RunRequest` carried. The
subbot threads the run builds did not read it: `StartWorkflowReview` and
`StartWorkflowFanOut` built their chats from `parent.cwd` — the *chat row* — and
a turn revived after an engine restart fell back to `request_from_chat_row`,
which is `chat.cwd.unwrap_or_default()`.

For a bot's conversation with no space that row is the bot's home
(`~/.zeron/bots/<botId>`, ADR 0012). The #296 dogfood saw all three faces of it
in one session:

- fan-out children of a run that worked in `/tmp/dogfood296/work/toy2` were
  recorded with `cwd: "~/.zeron/bots/dogfood"`;
- `workflow_review` re-briefed the reviewer subbot thread, which recorded the
  bot's home for the same run (an earlier run whose chat row said
  `/tmp/dogfood296/work/toy` recorded the repo instead — it was the row, not the
  run, that decided). Its harness session stood in `data/bots/reviewer` either
  way (ADR 0046's subbot home), so the reviewer never started in the work under
  review at all;
- after `kill -9` mid-`implement`, `auto-resumed interrupted run
  chat=chat-dogfood-3 attempt=1` revived the turn in the bot's home: its first
  command, `cat package.json`, failed with `No such file or directory`, and it
  only recovered because the bot had written the repo path into its own
  `MEMORY.md`.

Both are silent. A reviewer can only read the work when the brief happens to
spell absolute paths, and a resumed turn does not start where it was working
unless the agent itself remembered.

## Decision

- **The run records where it works.** `WorkflowRun` gains `cwd?`
  (`crates/proto/src/workflow.rs`), written once at birth from the starting
  turn's `RunRequest.cwd` (`NewRun.cwd`, `crates/engine/src/workflows.rs`).
  `StartWorkflow` takes it from the calling chat's live turn
  (`SessionsEngine::last_request`), falling back to the chat row for a caller
  with no turn of its own (the app, a peer device) — the row is the only truth
  such a caller has. `StartTask` records the thread row's folder, since the task
  thread is placed where its spawn says (ADR 0020/0031).
- **The ledger decides, not the chat row.** The reviewer thread and every
  fan-out child that names no checkout of its own are built in the run's `cwd`,
  falling back to the work chat's row for a row written before this field
  (`crates/engine/src/rpc/workflows.rs`). A child that names a `cwd` still wins
  (ADR 0031).
- **A revived turn lands there too.** `revival_request`
  (`crates/engine/src/sessions.rs`) takes the row's configuration but the run's
  place: when the chat is a run's chat or one of its threads and there is no
  live request, that `cwd` replaces the row's. The live request still wins (a turn
  that is still in memory knows better), and the journal's draft `cwd` remains
  the last resort.
- **A run's thread stands where the run works, ahead of the subbot's home.**
  ADR 0046 puts a thread that runs as a subbot in the subbot's home, because its
  file tools read its identity, memory and work. For a thread of a run the work
  is the checkout under review, so the run's `cwd` outranks the subbot's home at
  dispatch (`crates/engine/src/sessions.rs`). Nothing else moves: the thread's
  identity, instructions, skills and memory are still resolved from its home by
  path, so a reviewer reads the work where it was done and keeps its own
  identity.
- **The ledger is wired before boot recovery.** `WorkflowStore` is opened ahead
  of `recover_stale()` in `EngineCore::assemble`, because that is where the
  revived turn asks the run where it works (`crates/engine/src/lib.rs`).

## Why the ledger, not the chat row

Making `chat.cwd` authoritative (writing the turn's folder onto the row when a
run starts) would have been one field instead of two, but it makes the sidebar's
"working folder" move whenever a run works somewhere else — a worktree the agent
made, a sibling checkout — and it loses the answer again the moment a later turn
in that chat runs elsewhere. The run is the thing that knows where its work
lives, and it outlives the process that started it.

## Consequences

- A reviewer reads the work in the checkout the work happened in — its session
  starts there, not in its home — and a fan-out child inherits it without the
  caller repeating an absolute path.
- A revived turn resumes where it was working, whether it is the run's own chat
  or one of its threads; the bot's own memory is no longer the fallback that
  keeps it on course.
- `workflow_state` reports `cwd`, so "where did this run work" is a fact in the
  ledger a person or a test can read after the fact.
- A row written before this field keeps the old behavior (the chat row), so an
  in-flight run from an older engine is not moved.
