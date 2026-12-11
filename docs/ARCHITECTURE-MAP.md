# Crosspond engine architecture map

A reading map of the Zeron v0.3.21 engine as the Crosspond fork inherits it, and
the attachment points the bot layer will use. It is descriptive: no code in this
map changes upstream behaviour. Build steps live in [`BUILD.md`](BUILD.md);
[`../ARCHITECTURE.md`](../ARCHITECTURE.md) stays the specification of record.

Everything below names the crate and file it comes from, so a claim can be
checked against the tree rather than taken on trust.

Contents:

1. [Process topology](#1-process-topology)
2. [Engine IPC protocol](#2-engine-ipc-protocol)
3. [Session / chat data model](#3-session--chat-data-model)
4. [Backend spawn layer (harnesses)](#4-backend-spawn-layer-harnesses)
5. [Notification ownership](#5-notification-ownership)
6. [Worktrees (and where "0ndb" attaches)](#6-worktrees-and-where-0ndb-attaches)
7. [Device / edge fabric: local vs hosted](#7-device--edge-fabric-local-vs-hosted)
8. [Decision: where the bot layer attaches](#8-decision-where-the-bot-layer-attaches)

---

## 1. Process topology

```
zgx shell (apps/zgx, Rust host + Luau ui/)  ── localhost WS IPC ──▶  zeron-engine
        │  (thin viewport: paints engine state)                     (crates/engine,
        │                                                            binary apps/zeron)
        └─ optional: other devices (iOS/Android/another desktop) via edge DOs ◀──┘
```

- **`zeron-engine`** — the daemon. Owns auth, the Loro doc host, the sessions
  engine and agent runtimes, terminals, repos/worktrees, previews, plugin
  verification, MCP servers, notifications. Fully functional headless
  (`zeron headless`). Built from `apps/zeron` (`[[bin]] zeron-engine`), which
  links `crates/engine` in-process.
- **`zeron`** — CLI + headless entry (`crates/cli` dispatch, `apps/zeron`
  `Engines::InProcess`); the packaged app ships the same CLI as the helper
  binary beside the shell (`Engines::Helper`).
- **`zeron-zgx`** — the desktop shell (`apps/zgx`, its own Cargo workspace). It
  creates the window, renders engine state as Luau UI, and speaks IPC. It **does
  not link the engine**.
- Launch/lifecycle: `crates/launch` spawns the engine detached (own process
  group, no inherited pipes) so closing the app leaves sessions alive;
  `apps/zgx/src/engine/manager.rs` decides "attach or start", and restarts the
  engine only for a runtime-mode switch (local ↔ synced) or a superseded update
  (`crates/update`, `engine/src/update_trial.rs`). `crates/engine/src/instance_lock.rs`
  plus `keep_running.rs` guarantee one engine per data dir and exit when the app
  is uninstalled/Trashed.

Ports and data dirs are deliberately split between release and dev builds
(`apps/zgx/src/engine/manager.rs`, `crates/cli/src/env.rs`):

| Build | Data dir | IPC port |
| --- | --- | --- |
| release / packaged | `~/.zeron` | 27654 |
| development shell | `~/.zeron-staging` | 27871 |

Overrides: `ZERON_DATA_DIR` / `ZERON_IPC_PORT` (engine, CLI),
`ZERON_ZGX_ENGINE_DATA` / `_PORT` / `_BIN` (dev shell). A dev shell refuses the
production dir/port unless `ZERON_ZGX_ENGINE_PRODUCTION=1`.

Two engines serve the same IPC: the detached background engine
(`Engine::run_managed`) and, when the app cannot spawn one, an in-process
fallback. Both go through `crates/engine/src/deferred.rs` so identity/auth answer
immediately while the rest waits for the profile to open.

---

## 2. Engine IPC protocol

Implementation: `crates/rpc` (server `server.rs`, client `client.rs`, framing
`ws.rs`, auth `ipc_auth.rs`, relay transport `device_room.rs`).

### Transport

- A single WebSocket listener on `127.0.0.1:<port>`
  (`crates/engine/src/lib.rs::serve_ipc` → `zeron_rpc::serve_ws_listener_scoped`).
  HTTP-upgrade only; there is no HTTP REST surface on this port (previews,
  uploads and blob reads are separate features inside the same service).
- **Two gates at the handshake** (`server.rs::serve_ws_socket`):
  1. any handshake carrying an `Origin` header is refused — browsers always send
     one and cannot forge its absence, so this keeps web pages out;
  2. an `Authorization: Bearer <token>` is required, compared in constant time.
- **Three bearers** (`crates/rpc/src/ipc_auth.rs`), minted on every engine start.
  The two engine tokens are written atomically owner-only; a run token is held in
  memory and, for the stdio path only, published as a per-run file (see below):
  - `{data_dir}/ipc-token` — the full token (app, CLI), served as `Caller::Local`;
  - `{data_dir}/ipc-token-agent` — the **shared** agent-scoped token. It reaches
    only the methods in `zeron_rpc::agent_allowed` and **names no chat**:
    `x-zeron-chat` is a claim the engine records and never trusts, so a method
    that needs a calling chat refuses a connection that presented only this;
  - a **run token** (`ipc_auth::RunTokens`, one per run, in memory) that names
    exactly one chat. The server pins the connection to it, so the calling
    chat is the engine's own answer however the client sets the header. A run
    the engine launches over stdio also gets this token as a file
    (`{data_dir}/ipc-token-run-<id>`, owner-only, removed when the run's token
    drops), because `zeron mcp` reads its bearer from `$ZERON_IPC_TOKEN_FILE`
    and some harnesses put that on a command line.
  Client resolution: `$ZERON_IPC_TOKEN_FILE` alone when set (what the engine
  hands each injected `zeron mcp`: that run's token file), else
  `$ZERON_IPC_TOKEN`, else `{data_dir}/ipc-token`.
  The in-process transport (`memory_client`) and the full-token socket set
  `Caller::Local` themselves; a task that lost its caller is `Caller::Unknown`,
  which holds the least and is not the person (`rpc::caller`).
- In-process transports (`memory_client`) exercise the exact same code path, so
  tests never need a socket.

### Message shapes

Newline-free: one JSON object per WebSocket **text** message. Wire types are
`ClientFrame` / `ServerFrame` in `crates/rpc/src/lib.rs`.

```jsonc
// client → server
{"id": 7, "method": "WatchSessions", "params": {"changes": true}}
{"id": 7, "cancel": true}                       // stop a stream

// server → client (unary)
{"id": 7, "ok": <value>}
{"id": 7, "err": "message"}

// server → client (stream)
{"id": 7, "item": <value>}                      // 1..n times
{"id": 7, "done": true}                         // or {"id": 7, "err": "..."}
```

- `id` is client-chosen, unique per connection; streams and unary calls share
  the space.
- Frames are fragmented at 1 MiB on write and reassembled up to a 512 MiB message
  cap (`ws.rs`); this exists because a single `Watch*` reply can carry a whole
  transcript.
- Method names live in one place, `zeron_rpc::methods` (`crates/rpc/src/lib.rs`),
  so both ends agree; the service side is `RpcService::call` implemented by
  `crates/engine/src/rpc.rs::EngineRpc` (plus `AuthRpc`, plugin/template/theme
  services, `crates/engine/src/rpc/*`).
- A reply may be "answered elsewhere": many methods are addressed to a chat's
  **host** device and are relay-forwardable (`crates/engine/src/rpc.rs` dispatch,
  `crates/rpc/src/device_room.rs` transport). Capabilities
  (`zeron_proto::capabilities`, `crates/proto/src/workspace.rs`) are how a client
  learns whether a peer answers an additive method/field.

### Subscribing to session state

There is no pub/sub bus to join: **a subscription is a stream call**. The engine
serves `watch` channels, and each `Watch*` method forwards the current value
immediately and then every change:

| Method | Payload | Source |
| --- | --- | --- |
| `WatchChats`, `WatchSpaces`, `WatchDevices` | workspace registry rows | `WorkspaceHost::watch_*` → `crates/doc/src/workspace.rs` |
| `WatchSessions` | `Session[]` — this engine's live rows merged with other devices' synced rows | `sessions.watch_sessions()` + `workspace.merged_sessions_watch` |
| `WatchDocMessages {chatId}` | the chat's transcript projection, re-emitted on each doc change (`changes: true` gives keyed deltas) | `DocHost::watch_messages` |
| `WatchQueue {chatId}` | the chat's queued (pending) messages | `ChatDocHandle::queue_tx` |
| `WatchWaitingMessages {chatId}` | what a turn asks/waits on | doc change counter |
| `WatchConnectivity`, `WatchTransfers`, `WatchHeldSends` | transport state, attachment transfers, undelivered sends | `crates/sync` |
| `WatchBackgroundCommands`, `WatchCheckoutDiffs {chatId?}`, `WatchWorkspaceGitStatus` | agent background processes, diff sidecars, git status | `crates/engine` |
| `WatchPlugins`, `WatchPluginTools`, `WatchMcpServers`, `WatchThemes`, `WatchHarnessUpdates`, `WatchPreviews` | the rest of the surface | respective modules |

The shell therefore holds no canonical state: it drops its columns on reconnect
and re-subscribes (`apps/zgx/src/engine/rpc.rs`), and the engine re-sends a full
snapshot as the stream's first item.

### The command plane (how a client causes a run)

Client prompts are **not** RPC calls that block on the agent. The single write
path is `QueueCommand {chatId, command}` (`crates/rpc/src/lib.rs` methods;
`EngineRpc` in `crates/engine/src/rpc.rs`), which appends an immutable
`SessionCommandEntry` to the chat's Loro doc
(`crates/engine/src/doc_host.rs::queue_command_with_transfers`):

- payload kinds: `Run { request, messageId }`, `Steer { prompt, messageId? }`,
  `Interrupt {}`, `RespondInput { requestId, answers }`
  (`crates/doc/src/commands.rs`);
- ledger rules: each device appends only its own entries; the chat's **host** is
  the sole writer of outcomes; evaluation is pure
  (`evaluate_command`: processed-dedupe → TTL expiry → interrupt supersedes →
  `basedOn` turn already past → Execute);
- the transporting doc is also the outbox: an offline send is a durable pending
  entry that runs when the chat's host next drains.

The host drains in `DocHost::drain_commands` (`doc_host.rs`): it marks the id in
a SQLite processed ledger **before** executing (crash ⇒ at-most-once side
effects), executes, and writes the outcome. The crash window between mark and
outcome is swept on the next drain (a pending entry that is already processed but
not in flight is rejected with "interrupted before completion").

---

## 3. Session / chat data model

### Two Loro documents, both persisted locally

`crates/doc` defines the schemas; `crates/sync` persists and synchronises them.

**1. Session doc — one per chat** (`crates/doc/src/schema.rs`):

| container | shape |
| --- | --- |
| `meta` | `{chatId, schemaVersion}` — host-only writer |
| `messages` | list of maps: `id, role, parts, createdAt, deviceId, status?, continuationOf?, durationMs?, replyTo?, answers?` (`replyTo`: what a message answers, with the snapshot it showed then — ADR 0025; `answers`: the user message an assistant entry's turn came from) |
| `commands` | list of maps: `id, kind, payload(json), issuedBy, issuedAt, basedOn?, expiresAt?, status, resolution?` |
| `queue` | movable list: `{id, text, attachments?, issuedBy, issuedAt, editedAt?}` — any device may write |

Part maps (`crates/doc/src/parts.rs`) carry text bodies in **`LoroText`**, never
as rewritten values: streaming appends RLE-merge at ≈1.03× oplog overhead versus
≈125× for whole-value rewrites (the numbers come from zeron's
`packages/session-doc` test of that name; the invariant itself is restated at
`crates/doc/src/lib.rs:7`). Part kinds (`MessagePart`,
`crates/doc/src/parts.rs`): `text`, `reasoning`, `tool`, `input`, `error`,
`image`, plus the host-written `visual` (an agent's `show_visual` Luau script at
`path`, `parts.rs:244`), `fork` (the seam where a chat was forked from another,
`parts.rs:359`) and `switch` (the seam where a chat changed provider,
`parts.rs:376`). All three are real, rendered parts, and old clients fall back to
an invisible empty text part for the ones they predate. Tool parts are
**render-only**: full inputs and outputs stay in the host's run journal, and the
doc keeps a bounded summary/tail (`crates/doc` `command_output_end`, see
`docs/chat2-sync.md`).

Constants that matter for sizing (`crates/doc/src/constants.rs`):
`STREAM_COMMIT_MS=120` (assistant writes coalesce into the doc at 120 ms),
`MSG_INLINE_MAX=256 KiB` (continuation split), `COMPACT_LOG_BYTES=8 MiB`,
`RETAIN_DAYS=3`, `TAIL_MESSAGE_COUNT=64`, `COMMAND_DEFAULT_TTL_MS=24 h`
(7× on Cloud hosts).

**2. Workspace registry doc — one per profile**
(`crates/doc/src/workspace.rs`, containers `devices` / `spaces` / `chats` /
`sessions` / pins and sidebar-sections sub-docs):
spaces (device+folder pairs, git checkout/repository identity), the chat index
(`title, archived, cwd, branch, checkoutId, spaceId, lastSeenAt, lastMessage…`,
`config`), device rows and session-status rows (the `Session` struct in
`crates/proto/src/entities.rs`), plus checkout-diff summary pointers.

### What state lives where

| State | Owner | Where |
| --- | --- | --- |
| transcript, commands, queue | the chat's host engine | session doc + `docs.sqlite3` snapshot |
| live run status (working/idle/waiting), subagent count, background tasks | the host engine's sessions engine | `sessions` rows in the registry doc, heartbeat `SESSION_HEARTBEAT_MS` = 25 s (`crates/proto/src/view.rs`), checked every 5 s |
| chat index, spaces, devices, presence | one writer per row: the device the row says it is on (ADR 0084); LWW only for presentation rows | registry doc, plus pull-only `registry-peer-<device>` replicas in a mesh |
| run journal (every `AgentEvent`, resumable by `seq`) | the host | `<store root>/journals/<chatId>.jsonl` — profile-scoped, i.e. `profiles/local/journals/` or `orgs/<org>/<user>/journals/` (`crates/engine/src/lib.rs:310`) |
| full tool inputs/outputs | the host | run journal (never synced) |
| processed-command ledger | the host | `docs.sqlite3` (`DocsStore::mark_processed`) |
| harness session ids (for resume) | the host | session row / sessions engine (`HarnessSessionRef`, cwd-scoped) |
| local drafts, UI settings, theme choice | each device | `ui-settings.json`, `theme-choice.json` |
| delegated tasks (parent↔child) | the parent's host | `<store root>/delegated-tasks.json` + `crates/engine/src/delegation.rs` |

Profile scoping (`crates/engine/src/profile.rs`): `WorkspaceScope` is fixed at
startup — `Local` (no online transport ever, `profiles/local/`), `Synced` or
`Development` (`orgs/{orgId}/{userId}/`). Nothing re-points an open store at
runtime: a different scope is a different engine start (ADR 0083 — there is no
account to sign in or out of). Device-scoped state (device id,
repos, worktrees, agent credentials, plugins/templates) lives above both.

### Restart and recovery

- **Doc durability**: every doc change is written to SQLite snapshots
  (`DocsStore`, `crates/sync/src/store.rs`); a boot opens the snapshot and applies
  the room's rows. Exports are checked (`store_recovery.rs`) and a corrupt store
  is quarantined, not silently reused.
- **Run recovery** (`crates/engine/src/run_journal.rs`, `sessions.rs`): replays
  the journal by `seq` for a reconnecting subscriber. A journal whose last event
  is not `Done` belonged to a run that died mid-stream; boot recovery stamps the
  doc entry `aborted` and synthesises a closing `Done`. A graceful shutdown
  writes `{chatId}.shutdown` so the next boot can tell "we stopped it" from "it
  crashed".
- **Commands survive**: a `Run` that was pending when the engine died is still
  pending in the doc and is re-drained by the host on the next open; the
  processed-ledger sweep prevents double execution of one the host had already
  claimed.
- **Runtime resume**: `RunRequest::resume` carries the harness-native session id;
  the engine only injects it for runs from the same `cwd` (harness stores are
  cwd-scoped). Drivers with `stops_when_idle()` may let an idle runtime exit and
  be resumed by the next message; others keep it warm.
- **Delegation survives**: `delegated-tasks.json` keeps parent↔child tasks across
  restarts; a parent's completion stays held back until its children settle, and
  the wake arrives as a `[result for …]` turn (`crates/engine/src/delegation.rs`,
  `docs/delegation.md`).
- **Sleep/wake**: `crates/sync/src/wake.rs` turns OS suspend into an event (wall
  vs monotonic clock) so room actors and relays reconnect at once instead of
  after a silence lease.

### Sync path (when signed in)

`crates/sync` is the client; `edge/` is the server. The session doc rides the
**chat2 row protocol** (`docs/chat2-sync.md`): append-only Loro update rows plus
Range-resumable checkpoints in a per-chat `ChatRoom` Durable Object that never
parses Loro bytes. The registry rides a per-user `RegistryRoom`
(`docs/registry-sync.md`). A local-only profile opens no online transport at all.

---

## 4. Backend spawn layer (harnesses)

`crates/harness` is the whole layer; `crates/engine/src/registry.rs` is the
catalog the engine serves as `ListHarnesses`.

### One trait, six native wires, one shared ACP wire

`Harness` (`crates/harness/src/lib.rs`) — `id`, `display_name`, models and model
catalog, `installed`, `executable_path`, capability predicates (`supports_steering`,
`steering_mode`, `reasoning_levels`, `access_modes`, `supports_plan`,
`deterministic_turn_end`, `stops_turn_in_place`, `wakes_on_background`,
`stops_when_idle`, `reconfigures_in_place`, `same_runtime`), and the run itself:
`run(RunRequest, &mut RunControls, TurnControl) -> stream of AgentEvent`.

Drivers:

| Harness | Wire | Crate module |
| --- | --- | --- |
| Claude Code | `claude` stream-json over stdio | `crates/harness/src/claude/` |
| Codex | `codex app-server`, JSON-RPC | `crates/harness/src/codex/` |
| Cursor | pinned `@cursor/sdk` shim (Node) | `crates/harness/src/cursor/` |
| OpenCode | `opencode serve` HTTP + SSE | `crates/harness/src/opencode/` |
| Pi | native JSONL RPC (`pi --mode rpc`) | `crates/harness/src/pi/` (see `docs/research/pi-rpc.md`) |
| Muse Code | `muse serve`, MSP JSON-RPC | `crates/harness/src/muse/` |
| Devin, Grok, Hermes, fx, Antigravity, ACP-registry agents | Agent Client Protocol (`AcpHarness`) | `crates/harness/src/acp/` (10k lines: the largest driver) |
| Mock | in-process scripted event list | `crates/harness/src/mock.rs` |

Process plumbing shared by all: `crates/harness/src/process.rs` (spawn, tree
kill, descendant inspection), `shell_env.rs` (the user's login-shell PATH is
snapshotted once and warmed in the background), `agent_ports.rs` (loopback ports
an agent serves, so they are never mistaken for previews), `background.rs`
(background work a runtime still owns), `scratch.rs`, `bounded_file.rs`,
`jsonl_tail.rs`, `lossy_lines.rs`.

### Launch and control (engine side)

1. A `Run` command drains on the host (`doc_host.rs::drain_commands`) and becomes
   a `RunRequest` (`crates/proto/src/agent.rs`): prompt, `harness`, `model`,
   `reasoning`, `model_options`, `cwd`, `sandbox`, `access`, `plan`, `code_mode`,
   `zeron_mcp_only`, `resume`, `attachments`, `worktree`, `mcp`/`extra_mcp`, and
   `env` (`serde(skip)` both ways — secrets never ride the doc, journal or logs).
2. `crates/engine/src/sessions.rs::SessionsEngine` owns **one live run per
   chat**: it resolves the harness through `HarnessRegistry` (a lazy slot, so
   `ListHarnesses` never spawns), spawns/attaches the runtime, appends every
   `AgentEvent` to the journal, broadcasts it, and folds it into the doc on the
   120 ms cadence.
3. Steering goes into the run's mailbox at the driver's boundary kind
   (`steering_mode`); `Interrupt` cancels the turn or tears the runtime down
   depending on `stops_turn_in_place`; `RespondInput` answers an `Input` part's
   `requestId` that the driver published.
4. Credentials are per harness: `crates/engine/src/agent_accounts.rs` has a match
   arm per `HarnessId` for activate / write / remove / detect / sign-in
   (`~/.zeron/agent-accounts`), and `harness-prefs.json` stores per-device
   enablement (opt-outs only; detection turns things on).

### Where per-backend differences live, and is there a "manifest"?

- The differences are **in code, per driver**: spawn command and args, wire,
  model catalog and context window, reasoning ladder, access modes, steering
  semantics, auth files, install command (`crates/harness/README.md`), update
  channel, and whether the runtime resumes.
- `HarnessRegistry` keeps a **static `HarnessDescriptor`** per harness
  (`id, name, supports_steering, steering_mode, reasoning_levels, installed,
  can_install, enabled, access_modes, supports_plan, icon`) purely so
  `ListHarnesses` is spawn-free. It is a *catalog row*, not a manifest: it
  carries no spawn/auth/model/cost knowledge, and the comments say the static row
  "must mirror `<X>Harness` exactly" — including tests that assert it does not
  drift (`registry.rs`).
- Consequence, and the reason the Crosspond design draft wants a
  **BackendManifest**: adding a backend today means a new driver module, a match
  arm in `registry.rs`, arms in `agent_accounts.rs` (activate/write/remove/detect/
  sign-in), arms in the install table, and the reasoning/access tables — several
  hand-synchronised switch statements. `HarnessId::Registry(RegistryAgent)` shows
  the ACP path already generalises *one* of these axes (any ACP agent is data),
  which is a useful precedent: a manifest can be introduced driver-by-driver
  without changing the trait.

---

## 5. Notification ownership

Notifications belong to the **engine**, not the shell
(`crates/engine/src/desktop_notify.rs`, formatting and link payloads in
`crates/notify`):

- Posted by a desktop engine only (`desktop_notify::enable` from the managed
  background engine / in-process fallback); a server or Cloud machine never posts.
- Events: run finished, agent waiting on input, run failed, connection lost,
  agent updates ready.
- Baselines: one per session, seeded silently on first appearance, so a boot or
  a replay never rings; side chats keep baselines but never ring; a finish waits
  `DONE_SETTLE` (2 s) because a steer often carries the turn on.
- Preferences are read from the app's `ui-settings.json` at post time
  (`notificationsEnabled`, `notificationsBackgroundOnly`,
  `agentUpdateNotifications`); "background only" uses the focus the shell reports
  through `SetViewportFocus`.
- Capability `desktop-notifications-v1` (`crates/proto/src/workspace.rs`) tells a
  shell that this engine owns banners, so the shell posts none of its own and
  only plays chimes, driven by the same `SessionNotificationState` /
  `ConnectivityNotificationState`.
- Clicking a banner opens the chat through `zeron://notification/…`
  (`crates/notify/src/links.rs`, `apps/zgx/src/links.rs`).
- Platform: macOS `NSUserNotification` via the ObjC runtime (the engine adopts
  the app's bundle id so banners carry the app's name/icon), Linux
  `notify-send`, Windows none yet (installer concern; the chime covers it),
  `ZERON_DISABLE_NOTIFICATIONS` kill-switch.

For Crosspond this is the natural home for the bot layer's "only notify at the
user's decision point" gate: the engine already decides *whether* to ping, and
the decision point is a run/finish/question event it already sees.

---

## 6. Worktrees (and where "0ndb" attaches)

**There is no `0ndb` in this repository.** `grep -rni '0ndb'` over `crates/`,
`apps/`, `edge/`, `scripts/`, `docs/` and `.github/` returns nothing outside this
file (`grep -ri ndb` is *not* the check: `ndb` is inside `sandbox`, so it returns
1922 lines of noise). Worktree management is implemented in-process, in Rust,
under `crates/engine/src/`:

- `repos.rs` — the whole git surface via subprocess (`tokio::process`, never
  libgit2): known repos in `{data_dir}/repos.json`, branches, `CreateWorktree` /
  `DeleteWorktree` / rename, clone/create, folder browser, git history. Worktrees
  land in `~/.zeron/worktrees/<repoName>/<worktreeName>` with an auto-generated
  name and a matching `zeron/<name>` branch; creation is two-step
  (`add_worktree_in_two_steps`) so a configured setup hook runs after checkout and
  a partial checkout is removed if reset fails.
- `worktree_settings.rs` — device-local destination preferences
  (`{data_dir}/worktree-settings.json`, custom directory), with
  `ZERON_WORKTREES_DIR` taking precedence.
- `fs_watch.rs` + `diff_sync.rs` — worktrees are watched and their checkout diffs
  summarised (3 MiB cap, sha256) into the registry's diff pointers.
- Request side: `RunRequest::worktree: Option<WorktreeSpec>` (`repoPath`, `base`,
  optional `spaceId`) tells the *host* to materialise a worktree at command-drain
  time and run there (`crates/proto/src/agent.rs`). The composer's "isolated
  worktree" toggle is exactly this.
- Deletion is guarded (`delete_worktree`), and `docs/performance-macos.md` /
  `docs/regressions/` record the historical worktree bugs.

So "worktree management (0ndb) integration points" resolves to four seams:

1. **Create/delete** — `Repos::create_worktree` / `delete_worktree`
   (`crates/engine/src/repos.rs`), reached from `CreateWorktree` /
   `DeleteWorktree` RPC and from `WorktreeSpec` at drain time.
2. **Naming and destination** — `worktree_branch_from_title`, `ADJECTIVES`-based
   auto naming, and `WorktreePreferences` (custom root / env override).
3. **Lifecycle hooks** — the two-step create (configured setup hook after
   checkout; `git-hooks` in the data dir).
4. **Observation** — `fs_watch` + `diff_sync` publish branch/diff state into the
   registry so every device sees a worktree the same way.

An external worktree manager (0ndb or a Crosspond equivalent) replaces or wraps
(1)–(2) and must keep (3)–(4): the engine's diff/status surface keys off the
checkout it created.

---

## 7. Device / edge fabric: local vs hosted

| Capability | Local-only (no account) | Needs the edge (`edge/`, Cloudflare) |
| --- | --- | --- |
| agent runs, journals, doc snapshots, command ledger | ✅ engine + SQLite | — |
| desktop notifications | ✅ engine | — |
| terminals (local PTY) | ✅ | — |
| previews discovery (localhost dev servers) | ✅ `crates/preview` | tunnelled sharing → `PreviewRoom` DO |
| plugins/templates/themes (verify, load) | ✅ local Ed25519 verify against cached keys | signature keys are registered on the edge; snapshots publish through it |
| ACP registry (list/add agents) | cached | fetched from the edge |
| cross-device transcript/registry sync | ❌ | `ChatRoom` / `RegistryRoom` DOs, R2 checkpoints & attachments |
| remote control / relay RPC, terminal fallback | ❌ | `DeviceRoom` DO |
| sign-in, organizations, member cards | ❌ (`Local` scope) | WorkOS `/auth/*` |
| Cloud sandboxes (one machine per session) | ❌ | `CloudAccount` DO + Workflows + `zeron-vault` |
| direct P2P terminals | same-LAN peers | falls back to `DeviceRoom` relay |

Scope rules (`ARCHITECTURE.md` §1, `crates/engine/src/profile.rs`): `Local` opens
no online transport, ever; `Synced`/`Development` join rooms when a bearer is
available. Synced peers are trusted for workspace file access — ignored-file
visibility is explicitly **not** an authorization boundary.

Important for the Crosspond decision: the fork may keep or remove the cloud
account/edge code later (the rebrand issue owns that call), but **nothing in the
bot layer needs the edge**. Bot state, bot-driven turn injection and notifications
all sit on the local engine; only multi-device sync of bot state would need a room
later.

---

## 8. Decision: where the bot layer attaches

Two questions, one decision each. Both are chosen to be the *smallest* change that
keeps the engine as the owner of canonical state — the shell "Does not link the
engine" and closing the app "leaves the engine and all running sessions alive"
(`ARCHITECTURE.md` §1, the desktop-UI and windowed-launch bullets) — and to avoid
new transports.

### 8.1 Where the bot layer attaches

**A new engine state type, `Bot`, persisted in the workspace registry doc, served
by a new `WatchBots` stream plus a small `Bot*` method set — not a shell-side
concept and not a new process.**

Concretely:

- **Type**: `zeron_proto::Bot` in `crates/proto/src/entities.rs` (beside `Chat`
  and `Space`), with additive `#[serde(default)]` fields per
  `ARCHITECTURE.md` §8: `id, name, instructions (path or inline), memoryPath,
  backend/harness+model defaults, skills/mcp refs, workflow id?, homeSpaceId?,
  archived, updatedAt`. It is a *row*, like a chat, so it inherits the registry's
  existing writer discipline (each device writes its own rows; LWW for renames)
  and syncs for free when the profile is synced.
- **Storage**: a `bots` map in the workspace registry doc
  (`crates/doc/src/workspace.rs`, alongside `spaces`/`chats`/`devices`) — the
  registry already exists for exactly this shape of data (small, list-viewed,
  one subscription), and `ARCHITECTURE.md` §2 makes the registry the home for
  index rows. Bot *content* (BOTS.md / MEMORY.md semantics from
  `jaz-design-extraction.md` §3) stays plain files under a bot home directory
  (`{data_dir}/bots/<id>/`), which is device-local like `repos.json`; the row
  points at them.
- **IPC surface** (`crates/rpc/src/lib.rs` `methods`, `EngineRpc` in
  `crates/engine/src/rpc.rs`): `WatchBots` (stream, same shape as `WatchChats`),
  and unary `Mutate` ops (`createBot`, `renameBot`, `setBotArchived`,
  `deleteBot`) following the existing `Mutate` pattern, plus
  `SetBotInstructions` / `SetBotMemory` for the two files. **No new transport**,
  no new port, no new auth: bots are served by the same localhost WS IPC under
  the same bearer, and an agent token does not reach them (they stay off
  `agent_allowed` until a bot tool is designed).
- **Bot → thread control**: a bot acts through the paths that already exist.
  Its threads are ordinary chats with `Bot` metadata (add
  `botId: Option<String>` to `Chat`/`ChatConfig`, additive): a bot "touching a
  thread" is `QueueCommand {chatId, Run|Steer}` with the bot's `issuedBy`, which
  the doc's rule 1 already allows (each principal writes only its own entries —
  the bot is its own principal, e.g. `bot:<id>`). This is the same mechanism
  delegation and the mock harness use, so no new execution path is introduced.
- **Why the engine and not the shell**: bots must outlive the window (the engine
  keeps running with the app closed), must be visible from every device (the
  registry syncs), and must be able to *wake* threads — which only the engine can
  do (§8.2). A shell-side bot would die with the window and could not wake
  anything while the app is closed, which is precisely the requirement.

### 8.2 Smallest change that makes a session reactive

**A timer-driven "wake" that appends a `Run` command into the chat's doc and kicks
the existing drain — reusing the command plane, the run journal and the delivery
path the delegation layer already uses. No new IPC verb, no new doc kind.**

The pieces already in place:

- `DocHost::deliver_wake` (`doc_host.rs:5324`, called by `delegation.rs:844`)
  already does the hard part: it takes the chat's drain lock, refuses while a turn
  is in flight, and dispatches a synthetic turn as a queued message
  (`QueueSend::NextTurn`) — a wake that is *not* a user prompt but goes through the
  same path. Two of its properties matter for a scheduler and are easy to miss:
  it is keyed by **`chatId`** (there is no `botId` in it), and it **returns
  `false` when the chat has a live turn** rather than queueing — so a wake that
  fires while the previous turn still runs is *dropped*, not deferred.
- The command plane is durable and host-executed, so a wake that sleeps through a
  restart still lands when the host next drains.
- `self_schedule.rs` already models "a wake-up is due at time T" with
  `WAKE_GRACE`/`WAKE_EARLY` tolerance for an agent that schedules itself.

The change is therefore:

1. **State**: a `BotWake` row (or a `wakeAt` field group on the bot row) in the
   registry doc — `botId, chatId?, dueAt, reason, label` — plus an in-memory
   `tokio` timer registry in the engine keyed by `(botId, chatId)`.
2. **Trigger**: one engine task (`crates/engine/src/`, alongside
   `self_schedule.rs`/`delegation.rs`) that sleeps until the earliest `dueAt`
   and, on firing, delivers a turn carrying the wake label (`[routine] …`,
   `[owed] …` — the turn-label convention from `jaz-design-extraction.md` §1),
   then updates `lastWokeAt` on the bot row and re-arms. Deliberately reusing
   `deliver_wake` brings the two properties above with it, so the task — not that
   function — owns them: **(a)** a bot may own several threads, so `BotWake`
   must name the `chatId` it wakes (the row's `chatId`, resolved when the wake is
   armed; a wake with no thread wakes a fresh one); **(b)** a wake that finds the
   chat busy is *retried* with a short backoff while `dueAt` is within its grace
   window, then recorded as missed on the bot row — the one thing
   `deliver_wake` itself does not do.
3. **Surface**: `WatchBots` already carries `wakeAt`/`lastWokeAt`, so the shell can
   show "next wake at …" without a new method. A manual `WakeBot {botId, chatId?}`
   unary call is the only addition a person needs (and it is the same code path
   with `dueAt = now`).
4. **Notification gate**: because the wake ends in a normal turn, the existing
   `desktop_notify` decides whether it rings — a routine wake ends silently unless
   it produces a question or failure, which matches "notify only at the user's
   decision point" without new policy code.

What this deliberately does **not** add: a scheduler process, a cron subsystem in
the shell, a new document kind, or a new RPC transport. The smallest reactive
session is: *one timer row naming its chat + one engine task (which owns the busy
retry) + reuse of `deliver_wake` and the command plane.*

### 8.3 Open questions for the following issues (not decided here)

- Whether the bot row lives in the registry doc or a third Loro doc kind: the
  registry is right for the index, but BOTS.md/MEMORY.md content is files, so the
  row/document split has to be stated once before implementation.
- Whether `Bot` needs a first-class notion of *workflow* on the row, or whether
  workflow runs are chats tagged with a workflow id (the design draft allows
  either shape; the engine must not grow a second execution model).
- Whether a bot may hold a *different backend* per stage (壁打ち vs implement vs
  review). `RunRequest.harness`/`model` already ride every command, so the
  capability exists; the manifest work (§4) is what makes it declarative instead
  of a switch statement. The contexts a stage *builds* are decided: a fan-out
  child and a judge may name a registry entry (ADR 0030). What is still open is
  the bot's own conversation per stage.
