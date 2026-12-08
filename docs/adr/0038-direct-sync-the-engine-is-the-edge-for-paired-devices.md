# ADR 0038 — Direct sync: the engine is the edge for the devices paired with it

- Status: accepted (slice 1 of 3)
- Date: 2026-12-02
- Issue: #190, parent design #189
- Builds on: 0003 (keep the edge and account machinery, off by default)
- Number: 0037 was taken by `0037-a-bot-is-an-identity-a-chat-a-conversation-a-thread-work.md`
  while this slice was in review; this decision is 0038.
- Revises: `docs/EDGE-AND-ACCOUNTS.md`'s "we deliberately do not build
  self-hosting" — see [the reversal recorded there](../EDGE-AND-ACCOUNTS.md)

## Context

Crosspond's multi-device sync has always needed Zeron's hosted edge: the registry
room, each chat's `chat2` room, presence, checkpoints and row replay all live in
Durable Objects (`edge/`), and a second device reaches the first only through
them. A person who wants two of their own machines to share chats today has to
sign in to a hosted account and depend on that account's availability. Issue #2
(ADR 0003) kept that machinery but never gave a local alternative, because a
local alternative would have meant self-hosting a Worker runtime and a
persistent store for it.

The 2026-12-02 design (#189) drew the line differently: the *engine* is already a
trusted peer with durable stores of its own (`DocsStore`, the workspace doc, chat
documents and their checkpoints). The edge's rooms are, on the wire, a small and
already-specified protocol — `hello` / `relay` / `announce` / `syncReq` /
`syncData` frames over a WebSocket per room, plus a handful of HTTPS calls for
checkpoints and rows. Nothing in the protocol genuinely needs a Durable Object;
the DO was where availability and tenancy lived, not where the semantics did.

So the question this slice answers is narrow: **can the engine play the edge's
part for the devices that pair with it, over the exact same protocol, with TLS
and without an account?**

## Decision

### 1. A direct listener on its own port, serving the protocol's server role

The engine gains a listener (`zeron_sync::direct::DirectServer`) on a
configurable TCP port, separate from the IPC and preview ports. It terminates
TLS itself and serves, per connected device:

| Surface | What it is |
| --- | --- |
| `wss /registry/{org}/ws` | the workspace registry room (the DO's server role) |
| `GET /registry/{org}/rows`, `POST /registry/{org}/push` | registry pull/push |
| `wss /chat2/{chat}/ws` | one chat's room, binary `chat2` frames |
| `GET /chat2/{chat}/checkpoint` | checkpoint download (with `Range` resume) |
| `POST /chat2/{chat}/checkpoint`, `-part` | checkpoint upload, whole or sliced |
| `GET`/`POST /chat2/{chat}/rows` | row replay / row push |
| `GET /healthz` (and `/health`) | unauthenticated identity (`{product, name, port, pairing}` — ADR 0077; it answered bare `ok` before) |

Every frame is the room framing that already exists (`crates/sync/src/
chat_frames.rs`, `chat_relay.rs`, `registry.rs`) and every HTTP call is the same
route the edge worker answers. Sync semantics are untouched: Loro documents,
version vectors, idempotent imports, the durable outbox on the device side, and
the host's checkpoint discipline. The relay layer (mobile relay) is *not*
offered on a direct listener (`/heal` answers 404, relay frames answer a typed
error): it is an edge feature for devices that cannot hold rows, and a direct
listener exists precisely because they can.

Rooms are memory-resident. The durable copy of every chat is the host's
`DocsStore`; a restarted engine re-seeds each room from the checkpoints the host
uploads as it joins, exactly as an edge room would after eviction. Pruning is
bounded (4096 rows / 32 MiB per room) but **only rows a stored checkpoint
already covers** may be dropped: a device that pairs tomorrow imports the
checkpoint and then asks for the rows above it, so a room that dropped an
uncovered row would leave a hole nothing could fill. Rows above the last
checkpoint are kept even past the cap (with a warning) until the host posts the
next one — the listener never invents a `seqFloor` past its own checkpoint.

### 2. TLS everywhere, pinned at pairing

The listener has no plaintext mode. On first run the engine generates a
self-signed certificate (rcgen, `localhost`/`127.0.0.1`/`::1`/the host name) and
keeps it, and the bearer token, under `<data dir>/direct/` (mode 0600).

Trust is a **pin**, not a CA: a device pairs with the leaf certificate's
SHA-256. The client verifier checks the pin against the presented leaf and then
verifies the handshake signature against that leaf's key; name, expiry and chain
are deliberately not consulted, because there is no CA to consult and a
tailnet name can change. `tailscale serve`-issued certificates are a possible
future upgrade (they would give the same pin a valid chain); nothing in the
design depends on them.

### 3. One pairing string; no account

```
crosspond-sync://host:port?token=<bearer>&pin=<sha256-hex>
```

The engine writes it to `<data dir>/direct/pairing.txt` (mode 0600), which is
the only place it is published. The startup log names the host, the port, the
pin and that file: the bearer is a credential, so it does not go to a log that
may be shipped, pasted into an issue, or attached to a crash report.
It is the whole of pairing: URL, bearer, and pin. `ClientConfig::from_pairing`
turns it into a config and a `Credentials::Direct`, and nothing else about the
client changes.

There is no WorkOS, no org, no invite and no sign-in anywhere on this path. A
`WorkspaceScope::Local` profile — the default, offline, first-run state ADR 0003
established — serves the same rooms an edge would the moment direct sync is
enabled, and a device pairing with it needs no session of its own.

Direct mode is opt-in for slice 1 (`ZERON_DIRECT_SYNC=1`, or
`ZERON_DIRECT_SYNC_PORT` for an explicit port; `ZERON_DIRECT_SYNC_HOST` is the
address a pairing string advertises). A default-on port would have made every
developer's engine collide on one machine, and there is no UI to manage it yet.

### 4. The client dials it as it dials the edge

`zeron-client` gains one seam per transport, not a second code path:

- `UrlProvider::tls()` returns the pinned `rustls::ClientConfig` in direct mode
  and `None` (system roots) against the edge; `zeron_sync::dial` passes it to the
  WebSocket connector.
- `RegistryHttp` / `ChatHttp` take a `reqwest::Client` built with the same pin
  (`pinned_http_client`), or fall back to the process's shared edge client.

Everything above those two seams — the registry join loop, presence beats,
checkpoint fetch with `Range`, row replay, push batching, reconnect and resync —
is one implementation for both. A client cannot tell a direct host from the edge
past the address, which is the property that keeps this from becoming a fork.

## Consequences

- Multi-device sync between one person's own machines no longer requires an
  account, a hosted edge or network egress anywhere but the pair.
- The edge path is unmodified: `cargo test --workspace` passes with the edge
  code untouched, and `edge/` and `packages/chat-frames/` are reference only for
  this work.
- A direct host is reachable only when it is running and reachable: a paired
  device is read-only against its local cache while the host is asleep or off.
  There are no push notifications in v1 (the host's notifications are the
  host's).
- Authority is the one host in v1. A mesh where several hosts hold the registry
  is deferred; so is per-chat hosting beyond the device that runs that chat.
- The dir `<data dir>/direct/` now holds a private key. Losing that file is a
  lost pairing (a new fingerprint: every device pairs again), not a lost
  workspace.

## Alternatives considered

- **Compile the edge out.** ADR 0003 already rejected it; it also would not have
  given anybody multi-device sync.
- **Self-host the edge Worker** (miniflare/workerd + DO storage). It would serve
  the same protocol, but it puts a second runtime and a second durable store on
  the person's machine and makes "sync without an account" mean "run Node".
- **File-level sync (iCloud/Dropbox/Syncthing over the docs store).** It has no
  room, no presence, no checkpoint floor, no per-row idempotence — so no answer
  for two devices writing at once, which is exactly what chat2 already solves.
- **A new, simpler protocol for direct.** Tempting and wrong: it would double
  every sync bug and split the tests. The framing already exists, is specified,
  and is exercised by the edge suites.

## Verification

- `crates/sync` unit tests: self-signed identity persistence and pairing
  round-trip, registry fan-out (rows ordered before the pusher's ack), chat
  frames (hello/state, push/broadcast, rows replay), checkpoint upload with
  `Range` resume, rows kept past the room's cap when no checkpoint covers them,
  and rejection of a bad token and a foreign certificate.
- `crates/engine` unit tests: the registry's HTTPS pull/push half trusts a
  direct host's pin (and fails without it), which is the seam an engine serving
  itself would otherwise break.
- `crates/engine/tests/direct_sync.rs`: a local-profile engine with no account
  and a dead edge URL serves a real client: registry sync, a hosted chat opening
  with the host's turn, a send from the client landing in the host's doc and
  answering back, a forced socket drop followed by reconnect and resync with no
  duplicated row, the host posting its own checkpoint through the pinned client
  (a device that pairs afterwards still sees the whole transcript), a restart on
  the same data dir and port keeping the same pairing string and re-seeding the
  empty room from the host's checkpoint, and a wrong token or wrong pin never
  syncing.
