# ADR 0003: The bot layer attaches to the engine (registry row + command plane), and reactivity is a wake into that plane

- Status: Proposed (bootstrap issue #1; decision record for the follow-up bot-layer work)
- Date: 2026-11-28

## Context

Crosspond forks Zeron to add a **bot layer** above its sessions: persistent bots
with instructions, memory, skills, MCP servers and a backend, owning threads and
(depending on the bot) one workflow. The bootstrap issue asked where that layer
attaches — a new engine state type and IPC surface — and what the smallest change
is that makes a session *reactive* (wakeable without user input).

Two facts from the code constrain the answer (see
[`../ARCHITECTURE-MAP.md`](../ARCHITECTURE-MAP.md) for the full reading):

- Canonical state lives in the **engine**, not the shell: the shell is a thin
  viewport that drops and re-subscribes on reconnect
  (`apps/zgx/src/engine/rpc.rs`), and the engine keeps running with the app
  closed (`crates/launch`, `crates/engine/src/keep_running.rs`).
- The engine already has exactly two mechanisms the bot layer needs: a durable
  **command plane** (`QueueCommand` → session-doc entry → host drain, with a
  mark-before-execute ledger) and a **wake delivery path**
  (`DocHost::deliver_wake`, used by delegation, which dispatches a synthetic
  non-user turn into an idle chat).

## Decision

1. **`Bot` is a new engine state type**, a row in the workspace registry doc
   (`bots` map beside `spaces`/`chats`/`devices` in `crates/doc/src/workspace.rs`),
   served over the existing localhost WebSocket IPC as an additive `WatchBots`
   stream plus the existing `Mutate` pattern (`createBot`, `renameBot`,
   `setBotArchived`, `deleteBot`) and two file setters for instructions/memory.
   Bot content stays plain files under `{data_dir}/bots/<id>/`; the row points at
   them. No new transport, no new port, no new auth surface, nothing added to the
   agent-scoped token's allow-list.
2. **Bots act through the command plane.** A bot's threads are ordinary chats
   carrying `botId` (additive on `Chat`/`ChatConfig`); a bot touching a thread is
   `QueueCommand {chatId, Run|Steer}` issued as the bot's own principal
   (`bot:<id>`), which the doc's rule 1 (each principal appends only its own
   entries) already permits.
3. **Reactivity is one timer row plus one engine task.** A `wakeAt`/`reason`/
   `label` group (on the bot row, or a `BotWake` row) is armed in an in-memory
   timer registry; when it fires, the engine calls the existing wake path with a
   turn-label prefix (`[routine] …`, `[owed] …`) and re-arms. A manual
   `WakeBot` unary call is the same code with `dueAt = now`.
4. **Notification policy is not re-implemented.** A wake ends as a normal turn, so
   the engine's existing `desktop_notify` decides whether it rings — routines are
   silent unless they produce a question or a failure.

## Consequences

- Bots survive the app closing, and are visible to every device, without a new
  sync mechanism: the registry doc already syncs (per profile, when signed in)
  and is local-only otherwise.
- No second execution model: a bot-driven turn is a `Run` command like any other,
  so journals, recovery, steering, worktrees and diffs all apply unchanged.
- The bot layer does **not** depend on Zeron's hosted edge. Only multi-device
  visibility of bot rows would use a room, and that comes free with the registry.
- A `BackendManifest` (the design draft's per-backend declarative description) is
  **not** introduced here. The pinning of a bot to a backend stays on the
  existing per-command `RunRequest.harness`/`model`, which already rides every
  command; making it declarative is a later, separate change against the
  hand-mirrored per-harness match arms documented in the map (§4).
- Open items, deliberately left to the follow-up issues: whether the bot row or a
  third doc kind is the right home once workflow runs are modelled, and whether
  per-stage backends need a first-class field on the row.
