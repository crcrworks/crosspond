# Running a direct-sync host

A direct-sync host is an engine that serves the sync rooms itself, so the
devices paired with it need no account and no hosted edge. The design is
[ADR 0038](adr/0038-direct-sync-the-engine-is-the-edge-for-paired-devices.md);
pairing is one string ([ADR 0039](adr/0039-the-phone-pairs-with-a-host-by-its-string.md)).
This page is the operator's part: what to set, which profile the host must have,
and what the engine says when it is not assembling.

## 1. Turn the listener on

```sh
export ZERON_DIRECT_SYNC=1
# optional: the port a pairing string keeps across restarts
export ZERON_DIRECT_SYNC_PORT=47821
```

| Variable | Meaning |
| --- | --- |
| `ZERON_DIRECT_SYNC=1` | Serve the sync rooms from this engine. `0` / `false` turns it off. |
| `ZERON_DIRECT_SYNC_PORT=<port>` | The listener's port (also enables direct sync on its own). Fixed across restarts so a pairing string stays valid. |
| `ZERON_DIRECT_SYNC_HOST=<name>` | The address a pairing string advertises: a tailnet name, LAN IP or DNS name the paired devices can reach. Unset, the host advertises its Tailscale MagicDNS name when Tailscale is running and discovery is on, else `127.0.0.1` — the machine's *name* is a display name, and rides in the string's `name=` and in `/healthz`, never as the address. It does **not** decide what the listener binds. |
| `ZERON_DIRECT_SYNC_BIND=<where>` | Where it listens: `loopback` (default), `tailnet` (the tailnet address plus `127.0.0.1`), `all`/`any` (`0.0.0.0`), or an explicit IP. |
| `ZERON_DIRECT_SYNC_TAILSCALE=0` | Do not read `tailscale status` (no MagicDNS advertisement, no tailnet default bind). |

### Where it listens (ADR 0077)

The advertised name and the bound address are two decisions, and the default
is the narrow one:

- **No setting** — loopback only (`127.0.0.1`). Only this machine can pair.
- **Tailscale running** (and `ZERON_DIRECT_SYNC_TAILSCALE` not `0`) — the
  tailnet address *and* `127.0.0.1`, so a tailnet peer and this machine's own
  client both reach the rooms. Nothing else can.
- **Explicit `ZERON_DIRECT_SYNC_BIND`** — exactly that address (plus loopback
  when it is not already loopback). `all` is the old behaviour, and it is now
  something an operator asks for.

Before ADR 0077, setting `ZERON_DIRECT_SYNC_HOST` (which the env path always
did) bound `0.0.0.0`, so the listener was reachable from anything that could
route to the port. It now binds the tailnet address or loopback, and a host
name in a pairing string no longer widens it.

The listener serves TLS with its own pinned, self-signed certificate and
requires a per-device bearer; enable it on a machine you mean to be a sync
host.

Settings → Devices also has a **Direct sync** ON/OFF switch (issue #626). Its
explicit choice is kept in `<data dir>/direct-sync.json` and applies on the next
start; an explicit environment setting (`ZERON_DIRECT_SYNC` or
`ZERON_DIRECT_SYNC_PORT`) still wins over it, and with neither set the default
stays OFF (the default question is #625). A persisted ON does not turn a device
that already works with a paired host (a viewer) or an edge profile into a host.
If the configured port is already in use, assembly still succeeds with the
listener OFF and Settings → Devices says the port is taken (and which port)
rather than failing the engine; existing `direct/` pairing material is left
untouched.

Beside that switch, Settings → Devices chooses the direct-sync **connection
type** (issue #650, stage 1: `local` or `tailscale`). `local` does not use
Tailscale — it advertises `127.0.0.1` and binds loopback; `tailscale`
advertises this machine's MagicDNS name and binds the tailnet address (plus
loopback), falling back to loopback when no tailnet is up. The choice is kept as
`"kind": "local" | "tailscale"` next to `"enabled"` in
`<data dir>/direct-sync.json` and applies on the next start. With no kind saved,
the automatic decision above is unchanged (Tailscale when it is running, else
loopback). Explicit environment settings still win over the saved kind:
`ZERON_DIRECT_SYNC_HOST` and `ZERON_DIRECT_SYNC_TAILSCALE=0`/`false` pin local
addressing, `ZERON_DIRECT_SYNC_TAILSCALE=1`/`true` pins Tailscale (overriding a
saved local kind), and `ZERON_DIRECT_SYNC_BIND` decides the bind while the kind
still decides advertise/discovery. `ZERON_DIRECT_SYNC=1` alone still allows a
saved kind to apply.

The variables are read by the **engine process** at startup. Packaged builds run
the engine as a separate process (`zeron-engine`, started detached by the app, or
`zeron headless`), so for a permanent host prefer `zeron headless` run with these
variables in its environment. (An engine the desktop app started carries the
app's environment, not a shell's: set them where the app gets its environment, or
start that engine yourself, and restart it — setting them in a shell whose engine
is already running changes nothing.)

The listener starts as part of runtime assembly, beside the stores, plugins and
rooms — not before it. When it starts, the log says so:

```
INFO zeron_engine: direct sync listening (the pairing string is in the file named here) port=47821 host=mac-studio.tail1234.ts.net pin=… pairing_file=/Users/you/.zeron/direct/pairing.txt
```

`<data dir>/direct/pairing.txt` (mode 0600) holds the whole pairing string
(`crosspond-sync://host:port?token=…&pin=…`). The bearer is a credential, so it
is never written to the log.

The string is published in two places, and the copy is where it is meant to be
read first:

1. **Settings → Devices** in the Crosspond app (zgx), under "Direct sync": the
   state line (the address it advertises), the string masked until Revealed,
   Copy, and a QR code of the same string on demand (issue #531). The app asks
   the engine for it (`GetDirectSync`, a read-only method answered over this
   device's own IPC only), so what it shows is built from the live listener and
   the host it advertises — not a second reading of the file, and not a host
   guessed later. A row that says the string names `127.0.0.1` is warning that
   the advertised host is loopback: set `ZERON_DIRECT_SYNC_HOST` and restart the
   engine before pairing a phone.
2. **`<data dir>/direct/pairing.txt`** is the fallback: the same string, for a
   host with no app window open, read in a terminal (`cat` it; it is mode 0600).
   The file records the host the string was built with only inside the string
   itself; the engine is the place that knows it.

## 2. Give the host a profile it can assemble

`WorkspaceScope` is captured once, at startup, from authentication state
([ARCHITECTURE.md §1](../ARCHITECTURE.md#local-first-workspace-profiles)):

| Startup condition | `WorkspaceScope` | Direct sync |
| --- | --- | --- |
| No account, no dev bearer (every install) | `Local` | Served |
| Enrolled Cloud machine (`runner.json`) | `Synced` | Served, beside its own rooms |
| Explicit dev bearer (`ZERON_EDGE_TOKEN`) | `Development` | Served |

There is no account to sign into and no organization to choose (ADR 0083): a
host serves its local profile, `{data dir}/profiles/local/` (its identity is
`{data dir}/local-profile.json`), and that is the whole story. `ZERON_EDGE_TOKEN`
still selects `Development` for a rig, and an enrolled Cloud machine is `Synced`
for its own org.

A `session.json` left by a build that had accounts is ignored, never hand-edited
into a scope: `zeron logout` (with the engine stopped) removes one.

## 3. "The port answers, but nothing assembles"

That state is gone (issue #206): assembly has no account step to wait for
([ADR 0042](adr/0042-the-runtime-assembles-without-an-account.md)). The deferred
engine still answers identity and auth before the stores open, but the profile is
resolved at startup, so the runtime — and with it the direct-sync listener —
follows within seconds. The log says which profile it opened first:

```
INFO zeron_engine::deferred: engine profile resolved workspace_scope=Local store=/Users/you/.zeron/profiles/local
```

An engine that really cannot assemble says so, and its calls answer the reason
instead of waiting:

```
ERROR zeron_engine: engine assembly failed error=…
```

`zeron headless` behaves the same: it serves the local profile, and never
prompts for sign-in (which no longer exists; what it did before ADR 0042).

## 4. Checking a host

1. The startup log has `direct sync listening` (with the port, host, **bind**
   addresses, machine name, pin and the pairing-file path) and
   `engine core assembled`.
2. `ls <data dir>/direct/` has `pairing.txt` (0600) and `devices.json` (0600).
3. `curl -k https://<host>:<port>/healthz` answers
   `{"product":"crosspond","name":"CRCRのMac Studio","port":47821,"pairing":true}`
   (TLS is mandatory and self-signed; `/healthz` is unauthenticated — it names
   the product and the machine, never a secret, which is what Tailscale
   discovery reads).
4. A device pairs with the string from Settings → Devices (or, with no app
   open, from `pairing.txt`), which now carries the machine name too:
   `crosspond-sync://host:port?token=…&pin=…&name=CRCR%20Mac%20Studio`. The
   host's own copy of the rooms lives in its `DocsStore`; a restarted host
   re-seeds rooms from its checkpoints, so pairing keeps working across
   restarts.

## 5. Pairing another device without copying a string

A host on a tailnet can be found: another Crosspond device reads
`tailscale status --json`, asks each online peer's `/healthz` who it is, and
lists the ones that answer `product: "crosspond"`. Finding is not pairing —
the bearer is not discoverable — so the first connection still takes one
approval:

1. The device asks the host to be paired (`POST /direct/pair-requests` with
   its name). The answer is `202` plus that ask's own `requestId` +
   `requestSecret`; only that device holds the secret, so no other peer can
   join the ask, and a peer that copies the name from a list gets its own ask.
2. The device polls with its secret (a few seconds apart) until there is an
   answer, so the host can see it is still there.
3. The host's person approves it in **Settings → Devices**, which mints that
   device's own bearer, and the next poll collects it.
4. If the device stopped polling before the click, nothing is created: the row
   stays visible for a little while so you can see who asked and left, but
   approving it mints nothing. Asking does not block a connection open, which
   is what makes this checkable — a blocking request cannot tell a live device
   from one whose own timeout fired.

The list of waiting asks is served to the host's own bearer alone
(`GET /direct/pair-requests`), never to a peer — the pin is public, so an
unauthenticated list would hand any listener the names to copy. It is also
bounded twice: one address may hold at most four fresh asks, and at most 32
rows are kept overall (a row nobody has polled for ten minutes is retired).
One peer cannot fill the list and lock your other devices out; when the list is
full a slot is reused by dropping a row whose device has gone, never a device
that is still polling.

The same screen lists the devices a host has let in (`ListDirectDevices`) and
revokes one (`ResolveDirectDevice`). A revocation is per device and takes
effect at once: the device's next request is a `401` *and* the sockets it
already holds are closed, since a WebSocket is one long request. The others
keep working, which was not possible with the old single `direct/token`
(ADR 0077). The host's own entry cannot be revoked — it is what `pairing.txt`
prints and what the engine's self-client dials with. A host upgraded from
before per-device tokens also shows one `legacy` row: the old shared bearer.
Revoking it retires that token; the devices that used it pair again and get
their own.

If (1) is missing, the log says why before anything else: look for
`engine profile resolved workspace_scope=…` (which profile it opened), then
`engine assembly failed error=…` (a runtime that could not open).

## 6. A device that works through a host

The other end of the same seam: an engine with no listener and no account
dials a host instead of the edge — the same pinned certificate, the same
bearer, the same rooms (`EdgeConfig::paired_host`). The string comes from
`ZERON_DIRECT_HOST`, or from the host book the app keeps for that device
(`<data dir>/direct-hosts.json`, mode 0600): a list of the hosts it paired
with and which one is active.

| Setting | Meaning |
| --- | --- |
| `ZERON_DIRECT_HOST=<string>` | Dial this `crosspond-sync://…` host. Unset, the book's active host is dialed, and with no book the engine is offline. |
| `ZERON_DIRECT_HOSTS_FILE=<path>` | Keep the book here instead of `<data dir>/direct-hosts.json`. |

The app writes that book; nothing else should. Its RPC surface, all answered
over this device's own IPC only (a row can dial a host, so a peer never reads
one, and no row carries a pairing string back):

- `ListDirectHosts` → `{hosts: [{id, name, address, platform?, active, seenAt?}], active?, local, applies}`
  — `local` is true when no remote host is active (this machine is); `applies`
  is false when this engine dials an edge instead (an account, or its own
  listener), so a screen can say a switch waits rather than looking done
- `AddDirectHost {pairing, name?, platform?}` — parsed first, then read once
  through its own pin: a host that answers gets `seenAt` now; one that is
  asleep is still stored
- `ActivateDirectHost {id}` — the one the next start dials
- `DeactivateDirectHost {}` — work on this machine again, without forgetting
  the paired hosts (issue #826); the next start runs locally
- `RemoveDirectHost {id}`
- `ValidateDirectPairing {pairing}` → `{host, port, name, url, reachable, problem?}`,
  read through the string's own pin, so a certificate that is not the one the
  string names is `reachable: false`
- `ScanDirectHosts` → `{hosts: [{name, host, port, platform, url}], provider}`,
  the tailnet's Crosspond hosts (`provider: "none"` when there is no tailnet)

Switching hosts restarts the engine: it dials the active host as it starts, so
a switch is one `engine.restart` after `ActivateDirectHost` (or
`DeactivateDirectHost` for local mode).

The app side of both ends lives in Settings → Devices: **Pairing** (the host's
asks, its devices, and a Revoke behind a confirm), **Direct sync** (the
pairing string, as before), and **Computers you work with** (the paired hosts
with Switch and Forget, a tailnet Scan, and the paste sheet). The sidebar's
foot names this computer by the same machine name its device row does, never
`"Local"` (issue #436 §4).

## 7. Phones: the same book, and pairing by approval

Both phone apps keep the book ADR 0081 gave the desktop, each in its own
secure storage (ADR 0082):

| | iOS | Android |
| --- | --- | --- |
| The book | Keychain item `com.crcrworks.crosspond` / `direct-hosts` (the one host before this lived in `/ direct-host`, migrated on first read) | `DirectHostStore`, sealed with a Keystore key (preferences file `direct`) |
| Several hosts | `DirectHostBook {hosts, active}` | `DirectHostBook(hosts, active)` |
| Where | Settings → Devices → **Hosts** | Settings → **Hosts** (also on the welcome page, signed out) |

One host is active (ADR 0038's one authority is the client, not the list):
switching writes the book's active entry and restarts the client on that host,
so what a person sees after a switch is what a relaunch shows. Removing the
host in use hands over to the next one; removing the last is the old unpair.
`Credentials.Direct` is persisted on both (the bearer only — the address, pin
and name are the book's), so a launch with no account opens the active host.

### Pairing without a string

A phone that can reach a host but has no string asks it to pair (ADR 0077 §2,
ADR 0082):

1. It reads the host's `/healthz` (unauthenticated) for the machine name, the
   port and the host's **pin**. A pin is public — every pairing string prints
   it — so this is not a secret being handed out.
2. It posts `/direct/pair-requests` with its own name and platform, pinned to
   that certificate, and polls every 3 s with the ask's `requestId` +
   `requestSecret` for up to the host's own `PAIR_APPROVAL_WAIT` (120 s).
3. A person at the host approves the row in its Settings → Devices, and the
   next poll collects the bearer minted for that device.

A phone has no Tailscale CLI, so the sweep is empty on a device and the way in
is an address someone tells you:

- **iOS**: Settings → Devices → Hosts → **Add by Address…**, or **Find a
  Host…** (the sweep, for a build that can see a tailnet).
- **Android**: Settings → Hosts → **Find a host**.

The address is typed (a LAN or tailnet one), the phone asks who is there
(`identify_direct_host` / `identifyDirectHost`), and a host that publishes a
pin is asked to pair. Both apps fall back to the paste sheet for a host older
than this.

The host list deletes any row, not only the one in use (iOS: swipe it;
Android: Remove), and removing the last one clears the pairing's bearer as
well — an account's tokens are a separate slot and stay. A removed host's
local store (`core/direct/<host:port>`) goes with it whether or not it was
the one in use, so re-pairing the same address starts clean.

An address is typed strictly, because a misread one fails as "nothing
answered" and reads as a network fault: IPv6 is written the way a URL writes
it (`[::1]:47821`), a bare `::1` is refused rather than read as host `""` and
port `1`, and `host:notaport` is refused rather than taken as the default
port.

Android 17 keeps an app off the local network until it is allowed there, so
opening the Hosts page asks for `ACCESS_LOCAL_NETWORK` once
(`ui/LocalNetworkAccess.kt`); a denial leaves the direct link on the relay.

## 5. Pairing another engine (mesh v1)

A second machine that runs its own engine (a desktop, `zeron headless`) can be
paired with this one exactly like a phone: discovery plus one approval at each
listener, with a bearer per device and the same pinned certificate. What
differs is what the pairing is for. A phone pairs to *view* one host; an engine
pairs to *peer* with it, so each machine keeps serving its own rooms and the
pairing is a link between them, not a switch of this engine's edge.

- **One direction is what a remote thread needs.** Pair this engine → the
  other (this engine asks, the person approves at the other): the spawn call,
  the target's rows and its chat rooms all ride that link, and the spawn
  intent carries the identity the thread runs as, so the target needs nothing
  from this engine's registry. Pair the other way as well only when that
  machine's own screen should show this one's chats and bots — without it, its
  lists hold only its own work.
- A peer is a directed link of the same wire: the registry room and chat2
  rooms are read, and `/device/ws` carries the peer RPCs. Nothing here needs a
  second listener or a second port.
- Rows are not shared for writing. Each row has one writer — the machine it
  says it is on — and the other engine holds a read-only replica (`registry-
  peer-<deviceId>`), so a bot that lives here is read there and edited here.
- Remote threads are placed by `SpawnBotThread {device}` as before, but the
  target must have the pairing above and be online; an offline or unpaired
  target is refused rather than queued, and nothing is retried later. See
  [ADR 0084](adr/0084-a-remote-thread-is-a-spawn-intent-and-a-row-has-one-writer.md).

A mesh is v1 for two or three of the person's own computers: there is no
registry hub, no federation with someone else's devices, and phones stay
non-hosts.
