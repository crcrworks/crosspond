# 0063 — A thread can continue in an existing worktree

- Status: accepted
- Date: 2026-12-05
- Issue: #357
- Builds on: 0013 (a bot's threads work in a home, or in a linked project),
  0060 (a task's run works in its thread's worktree)

## Context

A bot's thread placed in a linked project is created with the project's folder
on its chat row, and the host cuts a fresh `zeron/<name>` worktree at the
thread's first drain (`WorktreeSpec`, ADR 0060). Every spawn therefore has a
checkout of its own, which is what independent work wants.

What it is not is what a follow-up wants. When a reviewer asks for a tweak, a
check, or one more test, the work has to land on the branch already under
review. A thread started for that purpose gets a **new** worktree cut from the
clone's current branch, so it cannot see the change; a bot that knows this
reaches for `send_message` on the original thread, or — when it wants a fresh
thread — works around the engine by writing `cd <earlier worktree> && …` in
front of every command it runs. The second is the measured failure: the
worktree is real, the thread is simply not started in it, and nothing in the
prompt said so.

Two prompt defects made it worse:

- The thread's prompt printed the **project's** folder (the clone), not the
  worktree its run actually started in. A bot reading `` `~/dev/pond` `` and
  running commands in `~/.zeron/worktrees/pond/quiet-cedar` concludes it is in
  the wrong place.
- Every prompt carried "your home is your working folder", including a thread
  standing in a checkout, where it is false — the thread's commands start in
  the checkout.

## Decision

- **`create_thread` and `start_task` take `worktree`.** The absolute path of an
  existing checkout of the project the thread names: the earlier thread's
  `cwd` (`get_chat`). The thread's chat row and its run start there instead of
  the project's folder, so no fresh worktree is cut and the `cd` disappears.
- **The engine verifies it; the caller's word is not enough.** The path must
  exist, be a linked git worktree (`.git` is a worktree link), and resolve
  through the repository's own `git worktree list` (`Repos::workspace_checkout`)
  — the same gate `FileSearch` and the checkout picker use. The project's own
  folder is refused by name: it is the source, not a desk. A thread with no
  project has nothing to attach to and says so; a project on another device is
  refused like any other placement mismatch.
- **The prompt reports the folder the run starts in.** `doc_host::bot_prompt`
  passes the chat's own `cwd` as the project's checkout when it is a linked
  worktree of that project, and `BotStore` prints it, says the project's folder
  is a source, and says there is no need to `cd`. The home paragraph is not
  printed for a thread that stands in a checkout.
- **The instructions name the cheaper path first.** The brief discipline, the
  `create_thread` / `start_task` descriptions and the `development` skill's §0
  say: a small follow-up is `send_message` on the thread that did the work;
  a fresh thread that must continue the branch names `worktree`.

## Consequences

- PR follow-ups land on the branch under review instead of a second checkout of
  the clone's base.
- Bots stop prefixing every command with `cd`; the folder a thread stands in is
  the folder its prompt prints.
- The rule "one task, one worktree" still holds for independent work: naming
  no `worktree` cuts a fresh one, exactly as before.
