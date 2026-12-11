# ADR 0077 — One name per machine, a tailnet provider for discovery, and one bearer per device

- Status: accepted (phase 1 of #436; Rust engine / sync / client core)
- Date: 2026-12-08
- Issue: #436
- Builds on: 0038 (direct sync: the engine is the edge), 0039 (the phone pairs with a host by its string), 0042 (the runtime assembles without an account)

## Context

Direct sync works, but it arrived with three rough edges that only show up when
a person actually runs two of their own machines:

1. **The same machine has three names.** The pairing string advertised
   `ZERON_DIRECT_SYNC_HOST`, defaulting to `gethostname` (`crcrstudio.local`,
   which a phone cannot resolve); the device list showed
   `local_device_name` (`scutil --get ComputerName` → `CRCRのMac Studio`);
   the sidebar showed `"Local"`. A person pairing a phone cannot tell these are
   the same computer.
2. **There is no discovery.** Nothing on the tailnet says "I am a Crosspond
   host", so every device needs a string pasted by hand even when both
   machines are already on the same tailnet. `/healthz` answered `ok`, which
   any listener can copy, so a sweep could not even identify a host.
3. **A host name opened every interface.** `DirectServeConfig::bind_addr()`
   returned `0.0.0.0` whenever `host.is_some()`, and the env path always set a
   host — so the listener was reachable from anything that could route to the
   port, while its pairing string claimed a tailnet name.
4. **One bearer for every device.** `direct/token` was minted once at boot and
   handed to every paired device, so taking one device away meant re-pairing
   all of them.

## Decision

### 1. `local_device_name` is the only name

`zeron_sync::device_name::local_device_name` (moved out of the engine, so the
sync crate can name a device without depending on the engine) is the single
source for a machine's name: `ZERON_DEVICE_NAME`, then the OS's friendly name,
then the hostname, then `/etc/hostname`. Its fallback is
`<Platform> device <first 8 of the device id>`, never `"Local"`: `"Local"` is
a *connection scope* (`WorkspaceScope::Local`), not a machine.

That name now feeds:

- the device row and the sidebar's "this host" row (as before),
- the direct listener's `/healthz` identity,
- the pairing string's `name=` parameter (a new, optional, informational
  query parameter — the pin is still the whole trust decision),
- the host's own entry in its device-token store.

The *address* in a pairing string is a separate thing and may differ: the
display name is the machine name, the address is what a device dials. It is
the tailnet's MagicDNS name (`<ascii ComputerName>.<tailnet>.ts.net`) when
discovery is on and the daemon is running, and `127.0.0.1` otherwise — never
the machine name, which no name resolver knows. (A review of this change
caught the first cut doing exactly that: it advertised `CRCRのMac Studio` as
a host, which no device can dial.)

### 2. Tailscale is a discovery provider, not a transport

`zeron_sync::tailscale` reads `tailscale status --json` and nothing else:

- The CLI is looked for in `PATH` first, then — on macOS only — at
  `/usr/local/bin/tailscale` (Standalone's CLI integration) and
  `/Applications/Tailscale.app/Contents/MacOS/Tailscale` (App Store). Every
  invocation sets `TAILSCALE_BE_CLI=1`, because the App Store binary starts
  the GUI and never answers without it.
- iOS and Android have no CLI, which is exactly why a phone is never a host.
- `BackendState != "Running"` (logged out, daemon starting, not installed) is
  "no provider", not an error: no other dial path is affected.
- Peer DNS names lose their trailing dot, IPv4 addresses sort first (so a
  listener can bind `addresses[0]`), and only online peers on a host-capable
  OS are candidates. `Self.DNSName` is what a host advertises.

`/healthz` (and `/health`) now answers a JSON identity —
`{product: "crosspond", name, port, pairing}` — unauthenticated, because a
sweep has no bearer yet and a bare `200` proves nothing. It names the product
and the machine and carries no secret. A peer that answers otherwise (another
product, an old Crosspond's bare `ok`, no TLS) is not a host.

Discovery lists; it does not pair. `PairedHost::probe` and
`ClientConfig::from_pairing` are unchanged as the one transport path: a
discovered host is an address a person can approve, and approval mints the
bearer.

### 3. Bind where the tailnet is, not where the internet is

`DirectServeConfig` gains an explicit `bind: DirectBind` and
`discover_tailscale: bool`; `host` no longer decides where the listener binds.

| `bind` | Listens on |
| --- | --- |
| `Loopback` (default) | `127.0.0.1` only |
| `Tailnet` | this machine's `tailscale status` addresses **plus** `127.0.0.1` (so the engine's self-client still reaches it); falls back to loopback when no tailnet address exists |
| `Address(ip)` | that address, plus loopback when it is not already loopback |

`0.0.0.0` is reachable only by naming it (`Address(0.0.0.0)`, or
`ZERON_DIRECT_SYNC_BIND=all`) — an operator's deliberate choice for a machine
behind a tunnel, never a default. `DirectServer::start_many` binds several
addresses on one port with one accept loop per address, so a tailnet peer and
a local client reach the same rooms.

The env path (`ZERON_DIRECT_SYNC_*`) defaults to `Tailnet` when discovery is
on and the daemon reports `Running`, loopback otherwise.

### 4. One bearer per device

`<data dir>/direct/devices.json` (0600) replaces `direct/token`:

- `DeviceTokens` holds one `PairedDevice { id, name, token, platform,
  paired_at }` per device, plus a permanent `host` entry. The host entry is
  what `pairing.txt` prints and what the engine's self-client dials with; it
  cannot be revoked (the self-client would lose the rooms with no way back).
- The first boot after an upgrade imports `direct/token` as one **`legacy`**
  row and deletes the file. Devices still holding that shared token keep
  working, but they hold a row a person can revoke — which the single shared
  bearer never could be. Revoking it retires the old credential; those devices
  then pair again, each getting its own bearer. (An earlier cut of this ADR put
  the old token into the `host` row, where it could never be revoked; that
  shape is migrated aside too.)
- Auth compares a presented bearer against every entry in a single fold, so a
  miss does not say which device was tried.
- Pairing is a request, not a token: an unpaired device POSTs
  `/direct/pair-requests {name, platform}`, which waits (up to two minutes)
  while a person approves it in Settings → Devices, then answers with its own
  bearer once, to that connection.
  - Every ask is its own (`requestId` + a `requestSecret` only the asking
    connection receives). A peer that learns a device's name — from the list,
    or otherwise — cannot join its ask or collect its token; the name is a
    label, the secret is the identity of the ask.
  - **Asking does not block.** `POST /direct/pair-requests` answers `202` at
    once with the ask's `requestSecret`; the device polls with it until a
    person answers or its own budget (`PAIR_APPROVAL_WAIT`) runs out. This is
    what makes the click safe. A blocking request cannot distinguish a live
    device from one that gave up: a client's HTTP timeout leaves the host's
    request future parked with the socket still open, so neither a deadline
    nor a socket close sees it. A device that keeps polling is provably there.
  - The approved bearer is adopted into `devices.json` only when the device
    collects it, and a click mints only while the ask is **fresh**
    (`PAIR_ASK_FRESH`). A row whose device stopped polling stays on the list
    for the TTL (so a person sees who asked and left) but cannot become a
    device; a panel that shows it can say so.
  - The list is bounded twice, because a single global cap is itself a denial
    of service: a client with no credential can fill every slot, and a
    legitimate device's first ask is then refused (verified in review).
    - **Per source** (`MAX_PENDING_ASKS_PER_SOURCE`, 4): one address holds at
      most its own share of fresh asks, so taking every slot from one address
      is impossible however many it sends. A device pairs from one address.
    - **In total** (`MAX_PENDING_ASKS`, 32), with a row retired after
      `PAIR_ASK_TTL` (ten minutes) unpolled. When the list is full a slot is
      reused by dropping a row whose device has gone — which can only grow
      back by polling, so a flooder's own stale rows are its own cost — and a
      fresh ask is never evicted.
- `GET /direct/pair-requests` (who is asking) is served to **this host's own
  bearer** alone, not to a peer: the list of askers is the person's at this
  machine, and handing it to a paired phone would be the first step of the
  copy-the-name attack above. `POST /direct/pair-requests` is the only
  unauthenticated write, and it can only create an ask.
- `DELETE`/revoke by device id removes exactly that entry: its next request is
  a `401`, every other device (including the host's) keeps working, and **the
  sockets it already holds are cut with the click**. A WebSocket is one long
  request, so a bearer checked only at the handshake would leave a revoked
  device streaming until it happened to reconnect; the listener registers a
  cutter with the token store and every live connection records the device its
  bearer named.

The app surface is two RPC methods answered by the host:
`ListDirectDevices {targetDeviceId?}` → `{listening, name, port, devices,
requests}` (never a token: the list says who is in, not what they hold) and
`ResolveDirectDevice {requestId, approve}` / `{deviceId}`.

## Consequences

- A second machine on the same tailnet is a candidate a phone can see; it
  still takes one approval, because the bearer is not discoverable.
- A host advertising a tailnet name now listens only where that name routes,
  and its self-client still uses loopback.
- Revoking a lost device is one click and affects one device. The pre-#436
  shared bearer is retired by revoking the `legacy` row.
- A pairing string may carry `name=`; readers that ignore it still verify the
  pin and token, so old and new clients interoperate.
- Not in this phase (per #436's scope): the mobile device list and switching,
  the multi-host list in the desktop Devices screen, and removing Auth. The
  provider seam (`host:port` in, `from_pairing` out) is what those build on.
- Phase 2 (the desktop interface) is [ADR 0081](0081-direct-sync-in-the-interface-a-host-book-a-tailnet-scan-and-one-machine-name.md):
  the host's asks and devices in Settings → Devices, this device's host book
  (`direct-hosts.json`) with a switch, the tailnet scan, and the machine name
  in the sidebar's foot.
