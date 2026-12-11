# ADR 0084 — A remote thread is a spawn intent, and a registry row has one writer

- Status: accepted (design; implementation not started — the slices are in
  [`docs/design/remote-threads-mesh.md`](../design/remote-threads-mesh.md))
- Date: 2026-12-11
- Issue: [#193](https://github.com/crcrworks/crosspond/issues/193), which
  supersedes the edge-required assumption of [#90](https://github.com/crcrworks/crosspond/issues/90)
  and answers the registry-authority question [#189](https://github.com/crcrworks/crosspond/issues/189)
  deferred
- Builds on: [0038](0038-direct-sync-the-engine-is-the-edge-for-paired-devices.md)
  (direct sync), [0030](0030-a-thread-runs-where-it-was-placed.md) (placement),
  [0006](0006-bot-child-threads.md) (child threads),
  [0012](0012-a-bot-works-in-its-home.md) (the home),
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) (identity follows
  the bot), [0077](0077-one-name-per-machine-tailscale-discovery-and-per-device-bearers.md)
  and [0082](0082-the-phones-host-book-and-pairing-by-approval.md) (pairing,
  discovery, one bearer per device), [0071](0071-a-follow-up-reopens-a-bot-thread.md)
  (follow-ups)
- Amends in part: [0030](0030-a-thread-runs-where-it-was-placed.md) — the
  parent no longer writes the child's row, and the return path no longer needs
  an edge; [0038](0038-direct-sync-the-engine-is-the-edge-for-paired-devices.md) —
  "one authority" means one writer per row, not one host for the whole
  registry

## Context

Three decisions already exist and are load-bearing:

1. **Direct sync (ADR 0038).** An engine serves the edge's own room protocols
   from its own TLS listener: a registry room, per-chat `chat2` rooms, pinned
   certificates, one bearer per paired device. A device pairs by a string or by
   a discovered host plus one approval (ADR 0077, 0082), and the desktop keeps
   a host book (`<data dir>/direct-hosts.json`) of the hosts it works with.
   That book is a **viewer's** edge: "only a viewer dials the book" (ADR 0081
   §2). Nothing today lets two *hosting* engines reach each other.
2. **Placement (ADR 0030).** `SpawnBotThread {device}` writes the thread row
   and the child chat on another of the account's devices, refuses an offline
   device within the 70 s online window, and keeps supervision with the parent.
   Exactly-once is the client-minted command id claimed in the host's processed
   ledger. Placement is birth-only; there is no automatic retry.
3. **Identity follows the bot (ADR 0046, #239).** A run's prompt, `BOTS.md`,
   `MEMORY.md`/`memory/`, skills, MCP servers and binding come from the bot (or
   the subbot) whose home the working device holds. The home is **not synced**
   (ADR 0012): it is files on one machine.

ADR 0030 was written when an edge was required. Its return path is chat2 rows
and a session row on the shared registry; its delivery escort is the peer link
through a device room. In an edgeless pair none of those rooms exist for a
child chat the target hosts, and two engines have no shared registry to carry
the child's row, its session status or the brief. #193 asks for the missing
middle layer, and it asks two questions the earlier work left open:

- **How do registry rows converge across several hosting engines?** The
  existing registry is per-field last-write-wins over one authority (the
  Durable Object, or a direct host standing in for it). That is right for a set
  of devices behind one host. It is wrong for two engines that each *own* rows:
  two writers on one chat row means two answers to "which device runs this
  chat", and the losing answer can still start work.
- **What travels with a spawn so the target can run the bot?** The home cannot
  (ADR 0012), and the run cannot start without it.

This ADR answers both for v1, deliberately narrow: two or three of the
person's own computers, each running an engine, paired directly. Federation
with other people's devices stays out, as #90 said.

## Decision

### 1. A mesh link is the direct listener plus a peer RPC, not a new transport

**Pairing is unchanged, and it is per direction.** An engine peer is paired
exactly like a phone: discovery plus one approval, TLS pinned, a bearer minted
for that device and revocable at once (ADR 0077). A directed link A → B is A
holding a bearer B minted; the pairing ask carries the asking engine's real
device id, so B attributes a peer call to the device it actually is rather
than to a relayed name (a phone's ask may omit it). An engine peer must pair by
**approval**, never with the host's own pairing string: a string carries the
host's own bearer, so every caller using it would be attributed to the host
itself. A single direction is
enough for everything A needs from B, including spawn: A can read B's rooms,
call its methods and run a thread there, because the intent carries the
identity the thread runs as. The reverse direction is what lets B show A's
chats and bots on its own screen, so the desktop's add-a-computer flow sets up
both while both engines are online; a one-directional link is a supported, if
one-sided, configuration. A peer is distinguishable because its device row
says it runs an engine (`platform` is a computer, capability `engine-host`); a
phone is never a peer and never hosts, and Cloud session devices remain out of
scope.

**A peer link is two additions to the direct listener:**

- `wss /device/ws` — the device-frame RPC relay the edge's `DeviceRoom` and
  `HostRelay` already speak (`crates/rpc/src/device_room.rs`), with the caller
  derived from the bearer instead of from a relayed `fromDevice`. The listener
  already knows which device a bearer names, so no caller proof is needed: the
  edge needed one because the edge, not the peer, named the caller.
- A peer-allowed method list beside the existing `peer_refused` /
  `agent_allowed` lists. A peer reaches exactly the methods named there and
  nothing local-only. The relay guard already exists (`RelayGuard`); this
  reuses it rather than growing a second RPC surface.

**The dialer is the host book.** `direct_hosts.json` already holds a pairing
string per host with its pin. A peer record gains the host's device id
(learned once over the pinned link from a new authenticated
`GET /direct/self`, which answers the host's own id, name and platform), so
`dial(device)` can pick the peer's pinned client config and cache the link.
This is *not* `EdgeConfig::paired_host`: an engine whose own listener is up
keeps serving its own rooms. Peers are additional links, not a re-pointing of
this engine's edge, and a hosting engine must read the book even though ADR
0081's "only a viewer dials the book" keeps `EdgeConfig` untouched.

**Discovery is unchanged, and the book is the rendezvous.** The tailnet
provider finds candidate hosts; a device row says which are computers. A spawn
names a device, the book says where that device answers and which pin and
bearer to use, and a target not in the book is refused with the way to add it
("pair with build-machine first"). Nothing dials a peer on its own behalf
until one is in the book, and nothing resolves a device by asking a peer where
another peer is.

### 2. Registry rows: one writer, read-only replicas

**Every row has one authority: the device the entity says it is on.**

| Row kind | Authority | Why |
| --- | --- | --- |
| `devices` | the device the row names | a machine is the only writer of its name, platform, version and heartbeat |
| `bots`, `subbots` | `device_id` on the row (the home's device) | the home, the prompt and the model binding are files and facts of one machine (ADR 0012, 0046) |
| `spaces` (projects) | `device_id` on the row | the checkout and its path are that folder's machine |
| `chats` | `Chat.device_id` | the host drains its commands, makes its worktree and runs its harness |
| `sessions` | `Session.device_id` | a run's status is its host's observation |
| `preferences`, `sidebarPins`, `sidebarSections`, `sidebarLocations`, `repositoryLooks` | **none** | presentation state, not an execution fact; each engine keeps the copy its attached UI writes |

Presentation rows are the named exception: they are user preferences, any
device may author them, and no work is routed by them. They stay per-host in
v1 and are **not** replicated between engines, which is why this ADR does not
need a read-time merge across replicas.

The authority check is scoped to **paired peers**. A Cloud session device is a
destination, not a peer: the creating engine still writes its chat row, and
the Cloud engine takes the row over when it assembles. Extending single
authority to Cloud is a separate decision with its own transport.

**Replication is per peer, not a converged shared doc.** For each peer in the
host book, the engine keeps a separate **pull-only** `RegistryDoc` replica and
one `RegistryClient` dialing that peer's registry room with its own cursor. The
replica never originates a row: a flag on `RegistryDoc` stops it from re-seeding
a server that looks behind, so it cannot write into a room it only reads. The
durable snapshots are per peer (`registry-peer-<deviceId>` beside `registry1`).
The existing room and merge code does not change: it is already idempotent,
cursor-based and offline-tolerant.

- **Reads** consult the local authority doc first, then the replicas. A read
  never waits for a peer; an offline peer means its rows are as stale as the
  last push, which is the local-first rule ADR 0038 already states.
- **Writes** go only to rows this device is authority of. A write that names a
  replica row is forwarded to the authority over the peer link
  (`ApplyRowWrite`) and refused by name if that engine cannot be reached. v1
  does not queue a foreign write: a setting for a bot that lives elsewhere is
  accepted where the bot lives, or not at all.
- **A row is only ever written by its authority**, so a peer never writes into
  another peer's room: what a room holds is its own engine's rows plus the
  presentation rows its attached clients write. The typed write guard is the
  enforcement; the room keeps its per-field LWW merge for those attached
  clients, as it had before.
- **Deletes** stay tombstoned LWW: only the authority may write the tombstone,
  and a replica never revives it.

This answers #189's open question: neither a single registry authority nor full
LWW convergence over the mesh. Authority is per row, so a writer is unique per
fact; convergence is a pull-with-cursor per pair, so ordering is the existing
registry's.

### 3. Remote spawn: the parent writes intent, the target writes acceptance

The parent never writes a row it does not own. A remote spawn is therefore a
durable intent, one call, and a receipt the target authors — never a row
written in someone else's name:

1. **Admission, unchanged.** The bot's open-thread cap is checked on the parent
   (issue #406), and a pending intent counts against it until it settles or
   fails — otherwise a burst of remote spawns could exceed the cap while their
   receipts were in flight. Placement is named at birth, defaulted to the
   parent's device, and never inherited or moved (ADR 0030).
2. **The target is checked before anything is written.** The named device must
   be one of the account's computers, must run an engine, must be **paired**
   with this engine in the dialing direction (A holds a bearer for the target),
   and must be **online**: the
   70 s heartbeat window plus a direct `/healthz` probe with a short timeout.
   Any failure is a refusal by name — unknown, Cloud, a phone, not paired,
   offline — and no intent, chat or thread row is written. A spawn that cannot
   start tells the bot while it can still choose another device.
3. **The parent writes a durable spawn intent.** `spawn-intents.json` beside
   `bot-threads.json` (the parent's own file, not a replicated row): `spawnId`,
   `parentDevice`, `targetDevice`, `botId`, `subbotId?`, `parentChatId`, the
   brief and its `messageId`, title, project/space and cwd, the effective
   binding, subbot identity, thread limits, a snapshot of the bot (and subbot)
   row the thread will run as, the bundle digest and byte count, a deadline,
   and status `pending`. It is durable before the network is touched, which is
   what makes a crash or a lost reply recoverable. The row snapshot is there so
   the target's accept and first turn do not depend on its replica having
   caught up, and so a thread runs the identity it was born with.
4. **The parent composes the bundle** (§5) and calls one peer RPC,
   `AcceptSpawnIntent {intent, bundle}`. One call, bounded by the bundle's own
   size, so a lost reply is the only partial-failure shape.
5. **The target accepts idempotently, and queues the brief before it says so.**
   The order is fixed, and every step is idempotent so a crash anywhere can be
   replayed:
   a. **Persist the intent and the bundle payload** (`spawns/<spawnId>/intent.json`
      and `spawns/<spawnId>/bundle.json`, each an atomic write, before the
      claim). The payload is the whole `SpawnBundle`, file bytes and hashes
      included — not only its manifest — because recovery has to be able to
      apply the same identity the RPC carried. A rebuild from the parent is not
      an option: the target may be replaying while the parent is gone, and the
      thread must run the identity it was born with.
   b. **Claim the spawn** (`spawns/<spawnId>/claim`, created with
      `create_new`), and derive the child chat's id from it
      (`thread-<spawnId>`), so a duplicate cannot make a second chat, session
      or run. An existing claim is resumed, never re-created.
   c. **Apply the identity copy** from the persisted bundle into the thread home
      (`{data}/bots/<botId>/spawns/<spawnId>/`), verifying every file's hash
      and the manifest's limits before anything runs. A bundle that does not
      verify is a refusal (a `refused` receipt naming the bad file), never a
      run with a partial identity.
   d. **Create the child chat row** (target authority: `device_id` = target,
      `parentChatId` = the bot's conversation, `botId`, `subbotId`,
      space/cwd; `create_chat_hosted` already returns OK for an existing row).
   e. **Queue the one `Run`** (the intent's `messageId`) into the child chat's
      doc. This is the durable driver of the work: the command entry is in the
      doc's store and is re-drained on the next open, as any pending command
      is. Queueing checks for an existing entry with that id first, so a replay
      does not append a second one; the processed ledger then makes execution
      of a duplicate a no-op.
   f. **Write the `spawnReceipts` row** (target authority) — `accepted` with
      the child's id and the home path, or `refused`/`expired` with the reason.
      The receipt is written only after the identity is applied and the run is
      durable, so an accepted receipt is a statement that the brief will run
      as that bot, not a promise to queue it later.
   g. The claim is complete once its receipt exists; there is no separate
      "done" state to lose.

   **Recovery is replay, and it runs before the command drain.** At assembly,
   every `spawns/*/claim` without a receipt row is completed in the order
   above — identity, chat, queue, receipt — from the persisted intent and
   bundle. An unreadable or unverifiable bundle is a refusal receipt, not a
   run without its identity. If the queued command is already in the child
   chat's doc, the replay writes the accepted receipt and does not queue
   again — even if the intent's deadline has passed, because the run is
   already durable and a refusal at that point would be a lie. If it is not queued and the deadline
   has passed, the replay writes an `expired` refusal (no run) instead. A
   duplicate delivery of a claim whose receipt exists returns the stored
   receipt unchanged; a duplicate whose receipt does not exist resumes the
   same replay. So the receipt is the completion marker, the queued command is
   the durable driver, and the deadline decides only the window before the
   queue exists.
6. **The parent records the thread from the receipt.** `BotThread` is written
   only after an accepted receipt (or adopted from one, below), with
   `childChatId` and `deviceId` from the receipt. `sentAt` is the receipt's
   acceptance, because the target queues the brief from the intent.

**Refusals are receipts, not silence.** A target without the binding's harness,
without a model the harness offers, without the project's folder, or with a
bundle over its limits returns `refused` with the reason. The bot reads that
reason in the spawn's error, and nothing is left running.

**A lost reply is not a second spawn.** If the call fails after the intent was
written, the parent does not re-send and does not declare success: the receipt
replicates from the target's registry like any other target row. A receipt for
an existing intent is **adopted** — the parent writes the `BotThread` row from
the intent plus receipt and begins supervising. An intent with no receipt by
its `ACCEPT_DEADLINE` is marked `expired` and reported to the bot; that is a
report, not a discard. The target's replay rule means an accepted receipt can
still arrive after the deadline when the run was already durable, so the
parent **adopts a late accepted receipt even for an expired intent** and lets
the result land, with the thread's report saying the spawn had been reported
failed earlier. A retry is a new spawn with a new `spawnId`, chosen by the
bot, never by the engine.

**No automatic retry anywhere.** A target that went offline after the check, a
turn that never finishes, a target that restarts mid-turn: none of these starts
another thread or moves one. A silent target leaves its session row stale,
which `status_of` already reads as "nothing to go by", so the thread stays open
(ADR 0030). A target that comes back catches up from its own journal; the
parent's transcript and status catch up with it.

### 4. What the parent still owns, and what the target owns

| Fact | Owner |
| --- | --- |
| the `BotThread` row, its brief, its open/closed state, the result turn | parent |
| admission (per-bot open threads, per-task threads) | parent |
| settlement and the `[result for …]` turn | parent |
| the child chat row, its session row, transcript, worktree, run journal, processed ledger | target |
| the thread's identity copy and its working folder | target (a copy, §5) |
| the trace of the attempt (`spawn-intents.json`, the refusal reason) | parent |

Supervision keeps its shape: the parent watches the child's session row
(replicated) and the child's transcript (a peer-hosted `chat2` room), and
settles only once the chat has caught up, bounded so a transcript that never
arrives cannot hold the thread forever. **The first brief is the target's to
send**, from the intent, so a mesh thread's `BotThread` carries its `spawnId`
and the supervisor never replays the brief into the chat — replaying it would
run the work twice. A follow-up is an ordinary command-plane write from the
parent (ADR 0071). Steering and stopping are the existing command plane: the
parent appends a command to the child chat's doc, the doc
replicates to the chat's host, and the host's drain executes it once — the
command plane was already an append-only, idempotent inbox, so single-authority
rows do not touch it.

### 5. Identity and home: a spawn bundle with explicit limits, not synced homes

A remote thread runs as the same bot without carrying the bot's desk. v1 sends
a **read-only identity bundle**:

- **Contents, by allow-list** — `BOTS.md`, `MEMORY.md`, `memory/**/*.md`, the
  subbot's own home files when it runs as one (ADR 0046), the private `skills/`
  under that home, the attached shared skills' definitions **by content** (the
  library is per device), and the `workflows/` files a thread of that bot may
  read. Everything else in the home stays: a bundle is identity files, not a
  home directory.
- **Explicit limits** — 4 MiB total, 512 KiB per file, 256 files, 2 s to
  compose. Over a limit the spawn is **refused by name with the number**
  ("the bundle is 6.2 MiB; the limit is 4 MiB"), never truncated. The limits
  are constants in `crates/proto`, so the refusal and the check cannot drift.
- **Never carried** — secrets of any kind (MCP OAuth tokens, vault contents,
  `.env*`, agent credentials), the shared skill library's un-attached entries,
  other bots' homes, project checkouts (a project thread requires the project
  to be on the target, which the placement check already enforces), and symlinks
  that leave the home.
- **Materialized as a thread-scoped copy** —
  `{data}/bots/<botId>/spawns/<spawnId>/` (or the subbot's), never the bot's
  canonical home on the target, applied from the bundle the target persisted
  before it claimed the spawn (so recovery applies the same bytes, not a
  parent that may be gone). The intent's row snapshot and this copy are what
  the run reads; the target's replica of the bot row is for display and live
  reads, not for starting the work. The prompt says what that is: this
  thread is on `<device name>`, its home is a copy taken at spawn, and what it
  writes here does not reach the bot's home — durable findings belong in the
  final report.
- **MCP servers are resolved target-side by id.** A server the target does not
  have is left out and named in the receipt (`bundleProblems`) and in the
  thread's own note, never silently dropped. Harness credentials are the
  target's own; a binding whose harness is missing is a receipt refusal, not a
  thread that fails at its first token.
- **A subbot's home travels the same way** when it is on the parent's device.
  ADR 0046's placement check narrows rather than disappears: a subbot whose
  home is on a third device is still refused by name, because this engine has
  no files to bundle.
- **No write-back in v1.** A remote thread's `MEMORY.md` edits stay in its copy.
  That is a real loss, stated to the agent and here, and it is the price of not
  building bidirectional home sync for a feature whose work is usually a
  bounded task. A later ADR can add an explicit harvest or a per-file authority
  for a shared home; neither is in this one.

Why not sync the home: two writers on one `MEMORY.md` have no conflict story
(the registry's per-field LWW is not a merge for prose), a home can hold large
files and secrets, and the target's engine already has its own copy of anything
that is device infrastructure.

### 6. What is deferred

- Federation with other people's devices, shared workspaces across accounts.
- More than one writer per row: no collaborative editing of a bot's row from a
  device that does not hold it. v1 forwards a write; it does not merge one.
- Home sync, in either direction; a "harvest what the thread learned" step.
- Thread migration, automatic retry, failover, and starting a queued spawn
  when a target comes back. All remain out, as #90 decided.
- Cloud: a sandbox is a different trust and credential model; placement there
  already has its own ADR (Cloud device, out of scope for #193).
- Phones as hosts, and a registry hub engine. Pairwise links are O(n²) and v1
  targets two or three computers; a hub would reintroduce the second authority
  this ADR removes.
- Cross-engine terminals, file browsing and remote folders: the link can carry
  them later, but they are not needed to prove a thread.

## Consequences

- Two paired engines can run a bot's thread across machines with no account,
  no edge and no shared Durable Object. This is the second consumer of the
  direct wire, as #193 intended.
- `SpawnBotThread` becomes a network operation on a remote placement: it can
  refuse, time out (bounded), or be adopted from a late receipt. A bot that
  places work remotely must handle a refusal it did not get before, and the
  refusal says which device and why.
- A remote placement no longer writes the child's chat row on the parent. Any
  path that assumed "the parent made the row" — the child's device, its title
  backfill, its worktree — moves to the target's acceptance. A spawn that used
  to be one local write is now intent + accept.
- The desktop and phone UIs now read rows owned elsewhere. Reads work offline
  from the replica; a write to a peer's row needs that peer reachable (v1), and
  the error says which machine to reach. Presentation state stays per host,
  which is visible: sidebar pins and sections do not follow a bot to another
  engine's screen in v1.
- A remote thread's memory writes are lost unless the result carries them.
  That is stated in the thread's prompt, not just in this ADR.
- The bundle is a bounded snapshot, so a bot that has grown a large home may
  be refused remote placement with the size named. That is preferable to a
  spawn that silently runs with half its identity.
- `Bot.home` keeps meaning "the absolute path on the home's device". A remote
  thread's folder is a new, receipt-recorded fact, not a second meaning of
  `Bot.home`.
- Rows that decide work have one writer; the registry's LWW merge remains for
  presentation rows and for the devices behind one host, which is what it was
  built for.

## Alternatives considered

- **Full LWW/CRDT convergence of every registry row over pairwise links.**
  Rejected: two engines can then write the same chat's `device_id`, and the
  losing write still leaves a host that believes it is the host. Convergence
  without authority is right for prose, not for placement.
- **One registry hub engine that every other engine syncs from.** Rejected for
  v1: it is a second authority (contradicting per-row ownership), a single
  point of failure for a person's two computers, and it needs a host election
  this scope does not justify. It also would not answer "who may write this
  bot's row" — only "who is asked first".
- **Sync the bot home** (ADR 0012's non-goal). Rejected: two writers, secrets,
  size, no conflict story. The bundle is the smallest thing that lets the
  thread be the same bot.
- **Let the target pull the bot's identity over the link on demand.** Rejected:
  every run start would block on the parent, and a thread whose parent is
  asleep could not read its own instructions.
- **Keep the parent writing the child's chat row** (today's path). Rejected:
  the row's authority is the host that runs it; two writers is the bug.
- **Re-deliver an intent until accepted** (a queued spawn). Rejected: ADR
  0030's rule, and "a thread that may start someday" is exactly what a bot
  cannot reason about.
- **A separate spawn HTTP route instead of an RPC.** Not rejected on
  correctness; deferred because the RPC frame cap (512 MiB) is far above the
  bundle limit, and one call keeps the accept atomic. A separate upload is the
  natural change when a bundle outgrows a single RPC.
- **Caller proofs on peer links.** Unnecessary here: the bearer names the
  device, and the edge's proof exists because the edge relay, not the peer,
  vouches for the caller.

## Verification

The design is proved by one two-engine integration test, not by a matrix; the
slices and the exact assertions are in
[`docs/design/remote-threads-mesh.md`](../design/remote-threads-mesh.md). In
short: two real engines, two real listeners, paired by an approved ask in the
direction a spawn needs (real pins, per-device bearers), no edge and no
account; A spawns a thread on B and B runs it once; B's chat and session rows replicate back; A settles
the thread from B's transcript exactly once; and the boundary cases — a target
offline before the intent, a duplicate intent, a refusal receipt, a crash
between the claim and the queued run (and between the run and the receipt),
and a lost reply — end in the states this ADR names.
