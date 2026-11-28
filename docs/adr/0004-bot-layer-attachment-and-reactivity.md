# ADR 0004: The bot layer attaches to the engine (registry row + command plane), and reactivity is a wake into that plane

- Status: Accepted (implemented for the bot entity; the wake scheduler is tracked separately)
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
  non-user turn into an idle chat). That path is chat-addressed and declines a
  busy chat (`false`), so it delivers but does not schedule or retry — see the
  consequences below.

## Decision

1. **`Bot` is a new engine state type**, a row of the workspace registry
   (`zeron_proto::Bot`, registry kind `bots` beside `spaces`/`chats`/`devices`),
   served over the existing localhost WebSocket IPC as an additive `WatchBots`
   stream plus `Bot*` calls (`CreateBot`, `RenameBot`, `SetBotArchived`,
   `DeleteBot`, `SetBotBinding`, `SetBotInstructions`, `SetBotMemory`,
   `OpenBotConversation`). Bot content stays plain files under
   `{data_dir}/bots/<id>/`; the row points at them. No new transport, no new
   port, no new auth surface, nothing added to the agent-scoped token's
   allow-list.

   *Implemented in this tree*: `crates/proto/src/entities.rs` (`Bot`,
   `BotBinding`), `crates/doc/src/registry.rs` (`KIND_BOTS` and the typed API),
   `crates/engine/src/bots.rs` (homes + prompt assembly),
   `crates/engine/src/rpc/bots.rs` (the IPC surface).

2. **A bot's conversation is an ordinary chat carrying `botId`** (additive on
   `Chat`, as `Chat::bot_id`). The bot acts through the command plane as its own
   principal (`bot:<id>`, `Bot::principal`), which the doc's rule 1 (each
   principal appends only its own entries) already permits. Bots reuse the chat
   row's existing `deviceId`/`config`/`cwd` — a bot's conversation runs on the
   device that holds its home, with the bot's binding as that chat's config.

3. **The engine assembles a bot's prompt, at the run, not in the transcript.**
   `SessionsEngine` prepends `BotStore::prompt` to the request it hands its
   driver (`crates/engine/src/sessions.rs`, beside `harness_prompt`). The
   sections are: identity ("You are <name>, a Crosspond bot"), the bot's own
   `BOTS.md` (its main conversation only), `MEMORY.md`, the memory discipline,
   and the output rule (anything outside the answer is a private scratchpad).
   Drivers translate protocol; they do not decide who the agent is — the same
   division `harness_prompt` already draws.

   The prompt is applied to the request, never written into the session doc:
   the transcript keeps what the person and the bot actually said, and a bot
   turn reads `MEMORY.md` as it is on disk at that moment, which is what makes
   an external edit reach the next turn.

4. **`BOTS.md` and `MEMORY.md` are separate files with separate inheritance.**
   A thread the bot spawns (a child chat carrying `botId`) inherits the
   knowledge — `MEMORY.md` — and the workspace, never the bot's coordination
   rules. The prompt states this per conversation, and the data model keeps them
   separate so the rule is structural rather than a convention.

5. **A bot's conversation is the bot's, on any creation order.** `CreateBot`
   may name a chat that does not exist yet; `createChat` (and
   `OpenBotConversation`) then apply the marker and the bot's binding, because
   nothing re-applies them later. A chat that is the bot's conversation must
   never run as an ordinary chat — that would silently drop the identity, the
   instructions and the memory. A retried `CreateBot` (idempotent by id) still
   finishes that repair, on **both** sides: the bot row records the chat as its
   conversation and the chat records the bot. One conversation is structural,
   not a convention — a retry naming a *different* chat is refused rather than
   leaving a bot whose rows disagree about which chat it talks in.

6. **Archiving a bot means it steps aside.** The row, the home directory and
   the conversation all stay (a conversation is not deleted or frozen because
   its bot was archived), but the bot's turns run without it: no identity, no
   `BOTS.md`, no `MEMORY.md`. This is enforced where the prompt is assembled —
   the one place every turn passes through — rather than in each caller that
   could start a turn.

7. **A bot id maps to exactly one home directory.** Ids are minted by clients,
   so the id-to-directory mapping is total, path-safe and one-to-one: two bots
   that shared a directory would read and write each other's `BOTS.md`. A home
   file that exists but cannot be read is an error rather than an empty
   section, so a bot never silently loses the instructions the person can see.

8. **Native parity is enforced where a bot binds a backend.** `SetBotBinding` /
   `CreateBot` consult the backend's declared catalog and its reasoning ladder.
   A model the backend does not offer, or an effort level the chosen model does
   not list, is **refused by name**; a value the backend does not declare stays
   unknown (`BotBinding::model`/`reasoning` are `Option` and are omitted from
   the wire when unset). Nothing is filled in, and nothing is swapped.

9. **Notification policy is not re-implemented.** A bot's turn ends as a normal
   turn, so the engine's existing `desktop_notify` decides whether it rings.

## Consequences

- Bots survive the app closing and are visible to every device without a new
  sync mechanism: the registry already syncs (per profile, when signed in) and
  is local-only otherwise. Their homes are device-local, like `repos.json`.
- No second execution model: a bot-driven turn is a `Run` command like any
  other, so journals, recovery, steering, worktrees and diffs apply unchanged.
- The bot layer does **not** depend on Zeron's hosted edge.
- A `BackendManifest` (the design draft's per-backend declarative description)
  is **not** introduced here. A bot's backend stays `HarnessId` + optional
  model/effort; making the per-backend knowledge declarative is a later,
  separate change against the hand-mirrored per-harness match arms documented in
  the map (§4).
- Deleting a bot tombstones its row only: the home directory and the
  conversation stay, because a chat is not deleted by deleting the bot that
  owned it.
- A bot's home is **device-local, like `repos.json`**: the row syncs, the files
  do not. `SetBotInstructions` / `SetBotMemory` write the home of the engine
  that received the call, so editing a bot whose `deviceId` is another machine
  is not defined yet (the design draft's "the bot lives where its home is"
  reading: the device holding the home is the one that can edit it).
- Not in this change, deliberately: the wake scheduler (`wakeAt`/`[routine]`
  timers, retry while busy, missed-wake recording) and routine/memory-dream
  processing. This ADR records where they attach; issue #3 implements the
  entity, its files, its prompt and its conversation.
- Open items: whether the bot row or a third document kind is the right home
  once workflow runs are modelled, and whether per-stage backends need a
  first-class field on the row.
