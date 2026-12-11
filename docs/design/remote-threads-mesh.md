# Remote threads across a mesh — v1 implementation plan

Status: plan for [#193](https://github.com/crcrworks/crosspond/issues/193), the
design in [ADR 0084](../adr/0084-a-remote-thread-is-a-spawn-intent-and-a-row-has-one-writer.md).
S0 (the two-engine rig), S1 (`/device/ws`, `/direct/self`, the peer book and
`PeerLinks`), S2 (read-only peer registries, one writer per row), S3 (chat2
follows the chat's host), S4 (the spawn intent and idempotent accept), S5
(the spawn bundle and the thread-scoped identity) and S6 (supervision across
the mesh) and S7 (the surfaces and refusals a person and a bot read) have
landed. The mesh implementation is complete for #193: the rig's assertions on
the messages, not a new test file, are the gate, and what remains is the
manual pass on two real machines this page names below.

This page is the implementation half: the slices in dependency order, the exact
seams each one touches, and the two-engine test that decides whether the design
holds. It deliberately does not restate the ADR's argument.

## 0. The shape, in one page

```
engine A (parent)                            engine B (target)
──────────────────                           ──────────────────
owns: bots, subbots, spaces,                 owns: chats on B, sessions of B,
      chats on A, sessions of A                   spaces on B, devices(B),
      spawn-intents.json (local file)             spawnReceipts (row)
reads: B's chats/sessions via replica        reads: A's rows via replica
runs: supervision, the result turn           runs: the child chat, the harness,
                                                    worktree, run journal

A ── peer link (A dialed B, bearer B minted) ──▶ B   registry read + chat2 + RPC
A ◀── peer link (B dialed A, bearer A minted) ── B   registry read only (optional)
```

- **Directed links.** Each direction is an ordinary direct-sync pairing
  (ADR 0077/0082). A link is a *read* client for the far registry and a chat2
  client for the far chats; the RPC surface rides the same socket as
  `/device/ws`. A → B is what a spawn needs; B → A is what lets B's own screen
  show A's chats and bots. The desktop sets up both; a test that proves spawn
  may set up one.
- **Rows have one writer.** The table is in ADR 0084 §2. Replicas are
  pull-only; a foreign write is forwarded (`ApplyRowWrite`) to the owner.
- **A remote spawn is intent + accept.** A writes `spawn-intents.json`, then
  one RPC `AcceptSpawnIntent {intent, bundle}`. B persists the intent **and
  the bundle payload**, claims the spawn id, applies the identity copy, makes
  the chat, **queues the one `Run`**, and only then writes the `spawnReceipts`
  row and answers: an accepted receipt always means the brief is durable in
  the child chat, with the bot's identity already on disk. A writes
  `BotThread` from the receipt.
- **The brief is B's.** A never sends it into the child chat; a mesh thread is
  marked so the supervisor only watches. Follow-ups (ADR 0071) are normal
  command-plane writes from A.
- **Identity is a bundle.** Files by allow-list, 4 MiB / 512 KiB / 256 files;
  over a limit is a refusal, never a truncation. The target materializes a
  thread-scoped home; there is no write-back. The intent also carries the bot
  row snapshot, so the accept and the first turn do not wait on a replica.
- **Offline refuses.** No intent, no queue, no retry. A lost accept reply is
  reconciled from the receipt row; a retry is a new spawn with a new id.

## 1. Slices

Each slice compiles and lands on its own. "Done when" names the tests that
prove it; a slice whose tests are not written is not done.

| Slice | Lands | Needs |
| --- | --- | --- |
| S0 | the two-engine rig (tests only) | — |
| S1 | `/device/ws`, `/direct/self`, the peer book, the peer dialer | S0 |
| S2 | pull-only peer registries, one writer per row, `ApplyRowWrite` | S1 |
| S3 | chat2 follows the chat's host | S1 |
| S4 | spawn intent, idempotent accept, `spawnReceipts`, supervisor marker | S1, S2, S3 |
| S5 | the spawn bundle and the thread-scoped identity | S4 |
| S6 | supervision across the mesh (settle, reopen, restarts) | S4, S5 |
| S7 | the refusals and the state a person and a bot read | S4 |

S2 and S3 are independent of each other; S4 needs both because a spawn with no
way to read the target's rows or transcript would have nothing to supervise.
The spike (§2) is written with S0 and completed as S1–S5 land: the happy path
turns green only when the last of them does, which is the point.

### S0 — the two-engine rig (test-only)

**Goal.** A test that starts two real engines with real direct listeners,
pairs A → B (and, in the tests that need B's screen, B → A), and makes one
peer call. No production change.

**Touches.** `crates/engine/tests/remote_threads_mesh.rs` (new), taking the
`host_config` / `assemble_host_on` shape from
`crates/engine/tests/direct_sync.rs`.

**Change.**
- `assemble(dir, device_id, port)` — a local profile, `edge_url` a dead port,
  `DirectServeConfig` loopback, mock harness, and the bot thread/turn timings
  tightened the way `crates/engine/tests/bot_threads_remote.rs` does.
- `pair(asker, host)` — `asker` asks `host` to pair, carrying `asker`'s device
  id (`DirectServer::file_pairing_ask` + `approve_pairing` on the test
  listener, or the real `POST /direct/pair-requests` + `ResolveDirectDevice`),
  and the resulting `crosspond-sync://` string (host, port, that device's
  bearer, pin) is written into `asker`'s `HostBook` for `host`'s device. The
  spawn tests need `pair(a, b)`; a test that reads B's screen adds
  `pair(b, a)`. Never pair a peer with `server.pairing()`: that is the host's
  own bearer and would attribute the caller to the host.
- A `call_peer(engine, target_device, method, params)` helper that will exist
  for the rest of the file; S0's version may dial by address if the production
  seam is not in yet.

**Done when.** `a_pinned_peer_call_reaches_the_other_engine` — A calls
`LocalDevice` on B over the pair, B answers with its own device id, and a
wrong pin or a revoked bearer fails. The rig is the reusable half; it can move
to `crates/engine/tests/common/mod.rs` when a second file needs it.

### S1 — peer links: `/device/ws`, the peer book, the dialer

**Goal.** Two hosting engines can call each other's RPC surface over pinned
direct links.

**Touches.**
- `crates/sync/src/direct/server.rs`: route `wss /device/ws`; authenticate the
  bearer (`authorized_device` already does), pass the peer's device id to a
  new `serve_device_ws`; add `GET /direct/self` (bearer) answering
  `{deviceId, name, platform}` — the *host's* identity, which is what the
  dialer needs to key a peer by device.
- `crates/rpc/src/device_room.rs`: split the connection-serving half of
  `HostRelay` out as `serve_peer_frames` (or make `RelayGuard` reusable), so
  the edge relay and the direct listener serve the same frames through the
  same guard, including the nudge handler (`on_nudge`, which calls
  `doc_host.enqueue_wakeup`). No second RPC surface.
- `crates/rpc/src/lib.rs`: the peer-allowed methods list beside
  `peer_refused` (`ACCEPT_SPAWN_INTENT`, `APPLY_ROW_WRITE`, `RELAY_COMMAND`
  stays), and `LOCAL_DEVICE` for discovery. A method not on the list is
  refused before it reaches the service, as today.
- `crates/engine/src/direct_hosts_book.rs`: `PairedHostRecord.device_id`
  (serde default) and `HostBook::peer_pairing(device) -> Option<String>`;
  `AddDirectHost`/the probe fills `device_id` from `/direct/self`. An entry
  whose id is the host's own (`host`, from a pasted string) is a viewer
  pairing, not a peer, and `peer_pairing` says so.
- `crates/engine/src/lib.rs`: a `PeerLinks` seam beside `EdgeConfig`:
  `dial(device)` opens the book's string with
  `EdgeConfig::paired_host(pairing, self_device)` and caches the resulting
  `RpcClient`; `dial_device` prefers a peer link and falls back to the edge
  relay only when one exists. The book is read even by an engine that serves
  its own listener — ADR 0081's "only a viewer dials the book" is about
  `EdgeConfig`, not about peers.
- Capability: `engine-host` in the device row's `capabilities` (a phone never
  has it) and `mesh-spawn-v1` on the target. The spawn refuses by name when
  the target lacks the latter.

**Done when.** `a_peer_call_crosses_pinned_direct_links` (S0's test, now over
the production seam), `a_wrong_token_or_pin_never_reaches_a_peer_method`,
`a_local_only_method_is_refused_to_a_peer`.

### S2 — read-only peer registries, and one writer per row

**Goal.** B can read A's rows (and A B's) without either writing the other's.

**Touches.**
- `crates/doc/src/registry.rs`: `RegistryDoc::replica()` — a mode that never
  seeds (`apply_state` full-reseed and the local-only seed path both stop
  enqueuing) and whose pending queue is always empty. Test: a replica applied
  to a full state enqueues nothing, and a replica that receives its own rows
  back stays identical.
- `crates/proto/src/authority.rs` (new): `row_authority(kind, row) ->
  Option<&str>` — `devices` → the row id, `bots`/`subbots`/`spaces`/`chats`/
  `sessions` → their `device_id`, presentation kinds → `None`. It lives beside
  the row types so the doc, the engine and the RPC all read one mapping.
- `crates/engine/src/peer_registries.rs` (new): one `(RegistryDoc::replica,
  RegistryClient)` per book entry, joined at assembly and on book change,
  persisted in `DocsStore` as `registry-peer-<deviceId>` snapshots. A peer
  whose row is offline keeps its last snapshot; nothing on the read path waits.
- `crates/engine/src/workspace_host.rs`: reads (`chat`, `bot`, `subbot`,
  `space`, `read_chats`, `read_bots`, `read_sessions`, `read_devices`) consult
  the local doc, then the replicas by id. Writes call `row_authority` first:
  their own kind writes locally; a foreign row is forwarded over the peer link
  via `ApplyRowWrite {kind, id, set}`; an unreachable owner is a refusal naming
  the machine. The guard is scoped to **paired peers**: a Cloud session
  device's chat row is still written by the creating engine, as today. The
  `RegistryDoc` setters also refuse a foreign write, so an internal caller
  cannot bypass the funnel.
- `crates/engine/src/rpc/rows.rs` (new, or beside the RPC): `ApplyRowWrite`
  handler — peer callers only, checks the row belongs to this device, applies,
  answers the applied fields.

**Done when.** `a_peer_bot_row_is_readable_and_never_written_here`,
`a_foreign_write_is_forwarded_to_its_owner`, `a_peer_that_is_offline_reads_as_
stale_not_as_an_error`, `a_peer_registry_replica_keeps_its_cursor_and_rows_
across_a_restart` (in `crates/doc` for the pure doc behaviour; the rest in the
mesh rig).

### S3 — chat2 follows the chat's host

**Goal.** A opens B's child chat, receives B's transcript, and its command
entries reach B's drain.

**Touches.**
- `crates/engine/src/doc_host.rs`: replace the single `inner.config.edge` read
  at the chat2 join sites (`activate_sync`, `spawn_chat2_join`,
  `serve_reopen`, the seed path) with `edge_for_chat(&chat)` — the active
  edge for a chat this device hosts, the peer's `EdgeConfig` for a chat
  hosted on a paired peer, `None` when neither exists. Cache per device id and
  invalidate when the book changes.
- The checkpoint fetcher already takes an `EdgeConfig`; nothing below it
  changes. The relay layer remains edge-only (a peer link has no `/heal`).
- `spawn_command_delivery` (the edge escort: rows grace, then `RELAY_COMMAND`)
  is not on this path. For a chat whose host is a peer, the chat2 socket A
  dialed to B *is* the road: `rows_flushed` is that socket's ack, and a
  re-push after a drop is the resync. The escort keeps serving edge-hosted
  chats; `relay_command` keeps serving peers that lack chat2.

**Done when.** `a_command_written_here_runs_once_on_the_peer_that_hosts_the_
chat` and `the_peer_transcript_arrives_after_a_forced_socket_drop_without_
duplicate_rows` (extend the shape of `direct_sync.rs`'s reconnect case).

### S4 — spawn intent and idempotent accept

**Goal.** A remote `SpawnBotThread` produces exactly one thread on the target,
or a refusal, with no row written in the target's name by the parent.

**Touches.**
- `crates/proto/src/spawn.rs` (new): `SpawnIntent`, `SpawnReceipt`,
  `SpawnBundle`, `BundleFile`, `SpawnRefusal`, and the constants
  (`SPAWN_BUNDLE_MAX_BYTES = 4 MiB`, `SPAWN_FILE_MAX_BYTES = 512 KiB`,
  `SPAWN_BUNDLE_MAX_FILES = 256`, `SPAWN_PROBE_TIMEOUT = 1500 ms`,
  `SPAWN_ACCEPT_TIMEOUT = 10 s`, `SPAWN_ACCEPT_DEADLINE = 30 s`).
- `crates/proto/src/bot_thread.rs`: `BotThread.spawn_id: Option<String>`
  (additive, skipped when absent). Its presence means "a mesh thread: the
  brief is the host's, never re-send it".
- `crates/engine/src/bot_thread_intents.rs` (new): the durable parent store
  (`spawn-intents.json`, the `BotThreads` pattern: lock, watch, write-rename),
  status `pending | accepted | refused | expired`, and the reconcile pass that
  adopts a receipt whose intent is pending — and, per ADR §3, a late accepted
  receipt even for an `expired` intent, so a run that was already durable is
  never orphaned by the parent's report. `admit_thread` counts pending intents
  as open threads, so the cap holds across the round trip.
- `crates/engine/src/rpc/bot_threads.rs`: `placement_device` gains the peer
  checks (paired, `engine-host`, `mesh-spawn-v1`, online + a `/healthz` probe
  within 1.5 s) and returns the answer it already returns; `start_thread`
  branches: same device → today's path unchanged; another device → intent,
  bundle (S5), one `AcceptSpawnIntent` call, `BotThread` from the receipt.
  The intent's `first_message` is `bot_threads::child_message` of a
  provisional row (refactor it to take the fields it reads, or build the row
  in memory before accept), so the target queues exactly what a local thread
  would have been sent. The target-mismatched project/subbot refusals keep
  their wording.
- `crates/engine/src/spawns.rs` (new): the target's durable accept state under
  `{store root}/spawns/<spawnId>/` — `intent.json`, `bundle.json` (the whole
  `SpawnBundle`, file bytes and hashes, not only its manifest; both atomic
  writes before the claim), `claim` (`create_new`) — and `recover()`: for
  every claim without a receipt row, replay the accept steps in the fixed
  order (**identity → chat → queue → receipt**), or write an `expired` refusal
  when the queue does not exist and the deadline has passed. `recover()` runs
  at assembly **before** the command drain. A bundle that is missing or fails
  its hashes is a `refused` receipt, never a replay that starts the run
  without the bot's identity. Every step is idempotent: applying the copy
  re-verifies and overwrites the same paths, `create_chat_hosted` returns OK
  for an existing row, the queue step skips an entry with the intent's
  `message_id` already in the chat doc, and the receipt row is keyed by
  `spawnId`. A claim whose receipt exists is complete and is never replayed; a
  duplicate RPC resumes a claim without one and returns the stored receipt
  when there is one. Recovery and the RPC handler serialize on one in-process
  lock per `spawnId`, so a duplicate arriving while recovery is replaying
  waits rather than racing it.
- `crates/engine/src/rpc/spawn.rs` (new): the target's
  `AcceptSpawnIntent` handler — persist the intent and the bundle payload,
  claim, derive `chat_id = thread-<spawnId>`, apply the identity copy (S5),
  create the chat row (target authority), queue the one `Run` with the
  intent's `message_id`, write the receipt row, answer the receipt. The order
  is the ADR's and recovery replays it; it is never reordered to write the
  receipt before the run, and identity is applied before the run exists. A
  `#[doc(hidden)]` test hook (e.g. `set_spawn_failpoint`) lets the mesh spike
  stop the handler after the claim, after the identity, or after the queue, so
  the crash windows are exercised rather than argued.
- `crates/engine/src/bot_threads.rs`: the supervisor's `send` path is skipped
  for a row with `spawn_id`; `sent_at` comes from the receipt; settle and
  report are unchanged (they already read the replicated session row and the
  child doc).
- Wire the rows: `spawnReceipts` is a registry row kind owned by the target;
  the intent is a parent-local file (it must not be a foreign row).

**Done when.** `a_spawn_on_a_paired_engine_makes_one_chat_and_runs_the_brief_
once`, `an_offline_target_refuses_within_two_seconds_and_starts_nothing_when_
it_returns`, `a_duplicate_intent_returns_the_same_receipt`, `a_refused_spawn_
starts_no_run_and_names_the_reason`, `a_lost_accept_reply_is_adopted_from_the_
receipt`, plus the two crash-window tests in §2 (`..._claim_and_the_run...`,
`..._run_and_the_receipt...`).

### S5 — the spawn bundle and the thread-scoped identity

**Goal.** The target runs the same bot, from a bounded copy, without syncing
the home.

**Touches.**
- `crates/engine/src/spawn_bundle.rs` (new): `compose(bot|subbot, home)` over
  the allow-list (`BOTS.md`, `MEMORY.md`, `memory/**/*.md`, the subbot home
  files, private `skills/`, attached shared skill definitions by content,
  `workflows/*.yaml|*.md`), regular files only, no symlink escaping the home,
  the explicit limits, and a manifest of `{path, sha256, bytes}`. Over-limit
  is a named refusal, not a truncation. `apply(spawn_dir, bundle)` verifies
  every hash before writing, and is the same function the RPC and
  `spawns::recover()` call — the target persists the payload before it claims
  (S4), so a replay applies the bytes it received, not a parent that may be
  gone. A payload that is missing or does not verify is a refusal receipt,
  never a run on a partial identity.
- `crates/engine/src/spawn_identity.rs` (new, or a small store beside it):
  `spawns/<spawnId>/identity.json` holding the intent's bot/subbot row
  snapshot (the absolute `home` on the parent is recorded but never used),
  and a `chat_id → identity` index the run reads.
- `crates/engine/src/doc_host.rs`: `run_bot`, `run_memory`, `bot_prompt` and
  the subbot-home resolution ask the spawn identity first for a chat with one,
  then the bot/home rows as today. `BotStore::prompt` takes the same
  home override (`MemorySource` already models a home other than the bot's).
- `crates/engine/src/bot_skills.rs` / the run's skill assembly: resolve the
  snapshot's `skills/` and the materialized shared-skill definitions, not
  this device's library.
- The thread's brief gets one appended note: it is running on `<device>`, its
  home is a copy taken at `<time>`, writes here do not reach the bot's home,
  and durable findings belong in its final reply. MCP servers the target does
  not have are named in the same note and in the receipt's `problems`.
- ADR 0046's subbot-placement refusal narrows: a subbot whose home is on this
  engine bundles like the bot's; one on a third device still refuses by name.

**Done when.** `a_bundle_over_the_limit_is_refused_by_name`,
`only_allow_listed_files_travel (a .env and a large binary stay behind)`,
`a_remote_thread_reads_its_copy_and_its_memory_write_never_reaches_the_bots_
home`, `a_missing_mcp_server_is_named_not_dropped_silently`.

### S6 — supervision across the mesh

**Goal.** The parent settles a remote thread once, from replicated rows, and
survives restarts on either side.

**Touches.** Mostly already right; the work is the seams S2/S3 open.
- `crates/engine/src/bot_threads.rs`: `status_of` accepts a session row read
  from a replica (no new rule); `chat_caught_up` reads the peer-hosted doc
  (already local-copy based); the 120 s catch-up bound stays.
- Reopen (ADR 0071): a follow-up from A into B's child chat is an ordinary
  command; assert it reopens the row and the result comes back once.
- Boot: A restarts mid-thread → its intents and thread rows are on disk; the
  reconcile pass adopts/continues. B restarts mid-accept → `spawns::recover()`
  runs before the drain and completes the claim (identity → chat → queue →
  receipt) from the persisted intent and bundle, or writes the expired
  refusal; B restarts mid-turn → its own boot recovery aborts the dead run and
  the session row says so; A settles from that row, or stays open while the
  row is stale (ADR 0030's rule).
- What S6 found: `merged_sessions` read only the local registry's rows, so a
  parent had no session row for a child hosted on a peer at all — the replica
  is now in that read. A direct registry room names its boot instance, and a
  pull-only replica asks for full state when that instance changes, so a
  target restart does not leave a receipt below the saved cursor (the S4
  review's "unaided replication"). A symlinked home is a named spawn refusal
  rather than an empty bundle with nothing in `problems`.

**Done when.** `a_parent_restart_mid_thread_still_reports_once`,
`a_follow_up_on_a_remote_thread_reopens_it_and_reports_once`,
`a_target_that_goes_quiet_leaves_the_thread_open_and_never_respawns_it`.

### S7 — surfaces and the refusals a person and a bot read

**Goal.** No new feature, but the state must be legible.

**Touches.**
- `ListBotThreads` already carries `deviceId`; the thread row gains nothing
  else. `SpawnBotThread`'s errors name the device and the reason ("build-
  machine is not paired with this engine — add it in Settings → Devices",
  "build-machine does not run `<harness>`", "the bundle is 6.2 MiB; the limit
  is 4 MiB").
- `ListDirectHosts` / Settings → Devices: a peer row says whether it runs an
  engine and whether the link is in both directions.
- `WatchChats` shows a peer's chats once S2's replicas are joined; the sidebar
  keeps its local presentation state (not replicated, ADR 0084 §2).

**Done when.** a manual pass on two real machines, or the mesh rig's
assertions on the messages, not a new test file.

**Landed (S7).** The rig asserts the messages: `SpawnBotThread`'s exact
refusals in the design's wording (`a_refused_spawn_starts_no_run_and_names_the_reason`
asserts "device-b does not run `<harness>`"; `a_bundle_over_the_limit_is_refused_by_name`
asserts "the bundle is 4.5 MiB; the limit is 4 MiB"), `ListBotThreads`' row
carrying `deviceId`, `ListDirectHosts`' peer row saying `runsEngine` and
`pairedBack` in both the one-way and both-ways pairings, and `WatchChats`
carrying a peer's child chat once S2's replica is joined (the publish loop
read this device's own doc alone before this, so the replica's rows never
reached the list; it now merges them and a replica's change wakes it). The
sidebar's presentation rows stay local (ADR 0084 §2).

## 2. The two-engine spike

One file, `crates/engine/tests/remote_threads_mesh.rs`, one rig, seven tests.
It is the gate for the design, not a sample: each test maps to a decision the
ADR makes, so a failure is a design failure, not a test to adjust.

**The rig.** Two `EngineRuntime`s in one process, two real listeners on
loopback, `WorkspaceScope::Local`, `edge_url = http://127.0.0.1:1` (nothing
may reach an edge), `HarnessId::Mock` with the `Recorder` mock from
`bot_threads_remote.rs`, bot `ada` and its conversation on A. A is paired to
B with real asks, approvals and per-device bearers (B to A where a test needs
B to read A's rows); `HostBook` entries are written through the production
API. Timing constants are short only through the existing `set_timing` seams.
No phone, no account, no tailnet.

**The gate tests.**

1. `a_thread_spawned_on_a_paired_engine_runs_there_and_reports_back_once`.
   A spawns with `device: "build-machine"`. Assert, in order: the returned
   thread's `deviceId` is B and its `spawnId` is set; B has exactly one chat
   whose `parentChatId` is A's conversation and whose `deviceId` is B; A ran
   nothing for the brief; B ran the brief once, with the home-copy note; B's
   session row appears in A's read; A's transcript is empty of B's words
   until the chat2 rows land; then A queues exactly one `[result for …]` turn
   carrying B's own words, the thread reads `completed` with a
   `resultTurnId`, and after 800 ms B has still run the brief once and A has
   queued one result. This proves §1 (links), §2 (row authority), §3
   (intent/accept), §4 (brief ownership), §5 (bundle) and the settle gate.
2. `an_offline_target_refuses_fast_and_never_starts_later`.
   Stop B's listener, call `SpawnBotThread {device: "build-machine"}`, and
   assert it fails in under 2.5 s naming the device; A has no intent and no
   thread row; restart B, wait, and assert nothing ran and no chat appeared on
   B. Proves the offline rule and the no-auto-retry rule (§3, §6).
3. `a_duplicate_intent_makes_one_chat_and_one_run`.
   Deliver the same `AcceptSpawnIntent` twice (and once more after reopening
   B's store) and assert one child chat, one receipt, one run, and that the
   second answer's `childChatId` equals the first's. Proves idempotent accept
   by `spawnId` (§3.5).
4. `a_refusal_receipt_says_why_and_starts_nothing`.
   Spawn with a binding whose harness B does not have (or a bot whose bundle
   is over the limit). Assert `SpawnBotThread` fails with the reason and the
   device; B wrote a `refused` receipt, made no chat and ran nothing; A
   wrote no `BotThread`. Proves refusals are receipts, not silence (§3).
5. `a_lost_accept_reply_is_adopted_from_the_receipt`.
   Let B accept and then drop the RPC reply (the rig can call the peer
   handler and discard the response, or cut the socket after B's receipt is
   written). Assert A's intent is still pending, A's reconcile adopts the
   replicated receipt within the deadline, one `BotThread` exists, and the
   result arrives once. Proves the durable-intent half of §3 and that
   recovery is adoption, not a second spawn.
6. `a_crash_between_the_claim_and_the_run_is_completed_by_boot_recovery`.
   Set the target failpoint after the claim (before the identity is applied),
   deliver the intent, then drop and re-assemble B's runtime on the same data
   dir. Assert before recovery: one claim, no identity copy, no chat, no run,
   no receipt, and A still pending. After recovery: the
   `{data}/bots/<botId>/spawns/<spawnId>/` copy exists with the allow-listed
   files and `BOTS.md`/`MEMORY.md`, the queued brief carries the home-copy
   note, one chat, the brief queued once, an accepted receipt replicated, A
   adopts a `BotThread`, and one result turn lands. Repeating the delivery
   returns the same receipt and runs nothing again. Proves §3.5's order and
   replay rule, including the identity half, for the window the review
   named.
7. `a_crash_between_the_run_and_the_receipt_does_not_run_the_brief_twice`.
   Set the failpoint after the queue, restart B the same way. Assert: one chat,
   the identity copy already present, one queued command, no receipt before
   recovery; after recovery one accepted receipt, the brief still runs exactly
   once, and A reports once. Proves the receipt is a completion marker written
   after the identity and the durable driver, not a promise.

**After the gate.** Two more cases belong to S6 and can land with it: a parent
restart mid-thread (row + intent on disk, B keeps running, A settles once) and
a target restart mid-turn (the thread stays open, then settles or reports the
aborted turn). Tests 6 and 7 need the test-only failpoint named in S4; it is
`#[doc(hidden)]` and compiled always so an integration test can set it, and it
does nothing unless set. A three-engine test is not needed: the design is pairwise and
the second pair is the same code as the first.

**What the spike cannot prove**, and is therefore a manual pass on real
machines before calling v1 done: tailnet discovery and a real tailnet address,
two different OSes, a phone staying a non-host, and a revoked peer whose
sockets are cut mid-run.

## 3. Data shapes

```rust
// crates/proto/src/spawn.rs
pub struct SpawnIntent {
    pub spawn_id: String,              // minted by the parent; the idempotency key
    pub parent_device: String,
    pub target_device: String,
    pub bot_id: String,
    pub subbot_id: Option<String>,     // None = the bot's `worker`
    pub parent_chat_id: String,
    pub brief: String,
    /// Exactly what a locally spawned thread would have been sent
    /// (`bot_threads::child_message`): the target queues this verbatim, so a
    /// remote thread reads the same note about how its result returns.
    pub first_message: String,
    pub message_id: String,            // the child's first turn, claimed in B's ledger
    pub title: String,
    pub space: Option<SpawnSpace>,     // {id, name, path}: the checkout on the target
    pub binding: BotBinding,           // effective: the subbot's or the bot's
    pub identity: Bot,                 // row snapshot; `home` is the parent's, ignored
    pub subbot: Option<Subbot>,
    pub bundle: BundleManifest,        // digest, bytes, file count, problems
    pub created_at: DateTime<Utc>,
    pub deadline: DateTime<Utc>,       // B refuses an intent past it
}

pub struct SpawnReceipt {
    pub spawn_id: String,
    pub parent_device: String,
    pub target_device: String,         // the receipt's authority
    pub accepted: bool,
    pub child_chat_id: Option<String>, // `thread-<spawnId>` when accepted
    pub thread_home: Option<String>,   // absolute, on the target
    pub refusal: Option<String>,       // by name, for the bot to read
    pub problems: Vec<String>,         // missing MCP servers, skipped files
    pub accepted_at: Option<DateTime<Utc>>,
}

pub struct SpawnBundle {
    pub manifest: BundleManifest,
    pub files: Vec<BundleFile>,        // path (home-relative), sha256, base64 bytes
}
```

`SpawnReceipt` is a `spawnReceipts` registry row (target authority) so it
replicates without a second call. `SpawnIntent` is the parent's
`spawn-intents.json` entry. `BotThread.spawn_id` is the marker that says "the
host queued the brief".

The target keeps, under its store root:

```
{store root}/spawns/<spawnId>/intent.json   the intent (atomic write)
{store root}/spawns/<spawnId>/bundle.json   the whole SpawnBundle: file bytes + hashes (atomic write)
{store root}/spawns/<spawnId>/claim         create_new; "this accept started"
{data}/bots/<botId>/spawns/<spawnId>/       the thread-scoped identity copy (S5)
```

There is no `done` file: the `spawnReceipts` row is the completion marker. A
claim without a receipt is an accept to replay at assembly (before the command
drain); a claim with one is complete. Replay order is identity → chat → queue
→ receipt, and each step checks its own pre-state, so the two crash windows in
§2 close. `bundle.json` is written before the claim precisely so the identity
replay never needs the parent.

## 4. Migration and compatibility

- **Remote placement stops writing the child's row.** This is a deliberate
  behavior change, not a flag: a `SpawnBotThread {device}` to a target that is
  not a paired `mesh-spawn-v1` engine is refused by name ("pair with
  build-machine first"). The old edge-based remote placement is removed with
  S4 rather than kept as a second path; a second path would keep the
  two-writer bug alive and double every test.
- **Old engines.** Unknown row kinds (`spawnReceipts`) are ignored by older
  peers, as `repositoryLooks` was; an older target refuses the unknown RPC by
  name, which surfaces as a clean spawn failure. The device capability gate
  makes that the normal case rather than a protocol surprise.
- **`direct-hosts.json`** gains one optional field (`deviceId`); an older
  book reads as "peer id unknown", and the next successful `/direct/self`
  fills it. Every existing viewer pairing still works.
- **A bot's `home`** keeps its meaning (the absolute path on the home's
  device). A remote thread's folder is `thread_home` on the receipt and in the
  spawn identity, never written into `Bot.home`.
- **Threads already placed remotely under the old path** are rows with a
  `device_id` and no `spawn_id`; the supervisor treats them as before. Nothing
  migrates them; a follow-up still works through the command plane.

## 5. Risks and open items

- **Registry replica lag at accept.** The intent carries the bot row snapshot
  precisely so B's accept and first turn do not depend on B's replica having
  caught up; the replica serves live reads and display. If a later slice
  removes the snapshot, this becomes a hard ordering dependency.
- **chat2 seeding when the parent is the first client.** B's direct chat room
  is memory-only and seeded from B's checkpoint; A joining a chat B has not
  opened yet must still converge. The existing `direct_sync.rs` proves the
  host side; the mesh test must prove the parent-as-first-client case, or S3
  needs a "host joins before a peer is told the chat exists" step.
- **Bundle privacy.** The allow-list is a whitelist of identity files, not a
  blacklist of secrets; a bot that has put a token inside `MEMORY.md` would
  still send it. The bundle is not encrypted beyond TLS. Worth saying in the
  UI when a bot is placed remotely, and worth revisiting if homes grow other
  engine-reserved files.
- **A remote thread's memory is lost** by design. If this turns out to be the
  common case rather than the exception, the next ADR should be a per-file
  authority for a shared home, not a merge of prose.
- **Pairing is per direction.** One link (A → B) is what a spawn needs; the
  desktop flow should offer the second so B's screen shows A's work. A
  one-directional link is a supported configuration, not a broken one.
- **Presentation rows do not replicate.** A person with two engines sees two
  sidebar layouts. Deliberate in v1; if it reads as a bug, replicate those
  rows with LWW as a separate, presentation-only slice.
- **No encryption at rest for intents/bundles** beyond the existing
  `0600` data dir; the bundle leaves the parent's machine, so the target's
  `spawns/` is as sensitive as a bot home.
- **Clock skew across machines.** The deadline is compared on the target's
  clock. Keep it generous (30 s) and treat an expired intent as a report the
  bot reads, not an error to retry — a machine whose clock is minutes ahead
  must not make every spawn fail silently. Because recovery writes an accepted
  receipt when the run is already queued, a late accept after expiry is
  adopted rather than dropped (ADR §3).
