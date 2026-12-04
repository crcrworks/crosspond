# 0060 — A task's run works in its thread's worktree

- Status: accepted
- Date: 2026-12-05
- Issue: #317
- Amends: 0057 (a run works where its turn did), 0013 (a bot's threads work in a home, or in a linked project)
- Builds on: 0021 (a task's stage), 0030 (a workflow is a file in the bot home)

## Context

Issue #317 is the dogfooding report that a bot handed a repository URL had no
procedure for turning it into work: nothing said where the clone goes, how it
becomes a project, or how the thread that implements the change gets a worktree
of its own rather than editing the clone. Two of those were documentation; the
third was a gap in the engine.

A bot's thread placed in a linked project is created with the project's folder
on its chat row, and the host cuts its worktree at the thread's first drain
(`WorktreeSpec`, `crates/engine/src/bot_threads.rs` → `materialize_worktree`,
`crates/engine/src/doc_host.rs`). `StartTask` writes the run right after the
thread row and recorded `cwd` from that row — the project's primary folder,
because the worktree did not exist yet (`crates/engine/src/rpc/tasks.rs`). The
drain then stamped the created worktree on the *chat* row and left the *run*
naming the clone.

The consequence is ADR 0057's failure in a new place: the reviewer thread and
every fan-out child that names no checkout are built in `run.cwd`, so a task
that worked in `~/.zeron/worktrees/<repo>/<name>` was reviewed in
`<bot home>/repos/<repo>` — the clone, not the work. A revived turn landed
there too. Nothing failed loudly; the reviewer simply read a checkout where the
change was not.

## Decision

- **The drain stamps the run, not only the chat.** When the host materializes a
  fresh worktree it already repoints the chat row at it
  (`set_chat_cwd`, `set_chat_branch`); it now also names that path on the chat's
  run (`WorkflowStore::set_cwd`, `crates/engine/src/workflows.rs`), in the same
  block and before dispatch. `sessions::dispatch`'s run-cwd resolution then
  reads the checkout the thread is about to run in, and so do the reviewer and
  a revived turn built later.
- **The other write order is closed too.** If the supervisor drains the thread
  before `StartTask` reads the row for `NewRun.cwd`, `start_task` reconciles
  once after the run exists: when the row is now a linked worktree
  (`linked_worktree_root`) and differs from what the run recorded, the run takes
  the row's path. The two orders — run first, then worktree; worktree first,
  then run — therefore end on the same `cwd`, with no polling and no new
  supervisor.
- **Intake is a procedure, not an engine mechanism.** No new tool, no new
  clone-location model. The bundled `development` workflow skill gains §0: clone
  once into `<bot home>/repos/<name>` (reuse it when it is already there and its
  `origin` is the same), register it with `add_project` (idempotent, and it
  links the project to the conversation that registered it, ADR 0057), then
  spawn naming that project so the engine cuts the worktree. The primary
  checkout is a source — read, diff, fetch, never edit or commit on its branch;
  every edit happens in the thread's worktree. A second task on the same
  repository reuses the clone and gets its own worktree.
- **Closing a task touches no checkout.** Nothing removes the worktree when a
  task or run ends; the tree, its `zeron/<name>` branch and the clone are the
  record of the work. Removal stays the app's guarded `DeleteWorktree` (the tree,
  and the branch only when it is `zeron/…`), which the skill points at.

## Why not teach the sender to wait

The bot could clone, call `git worktree add` itself and pass the path — that is
what the fan-out contract already allows for children (ADR 0031) — but then the
worktree's name, base branch, cleanup and the row's branch stamp would be the
bot's prose rather than the engine's, and the composer's worktree toggle would
not see it. The engine already owns that creation for a placed thread; the fix
is to record it, not to move it.

## Consequences

- A task started from a bot's conversation works, is reviewed and is revived in
  its thread's worktree; the clone stays clean and on its own branch.
- `workflow_state` reports where the run actually worked, so the intake — and a
  reviewer's reading — is auditable after the fact.
- The change is two small engine writes (`set_cwd` at drain, one reconcile in
  `start_task`) plus one method, chosen to stay out of `rpc/workflows.rs` while
  #301 works there.
- An existing run keeps the `cwd` it recorded; nothing rewrites history.
