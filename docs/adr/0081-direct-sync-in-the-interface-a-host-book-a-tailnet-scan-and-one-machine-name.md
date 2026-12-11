# ADR 0081 — Direct sync in the interface: a host book, a tailnet scan, and one machine name in the foot

- Status: accepted (phase 2 of #436; the desktop interface, zgx)
- Date: 2026-12-08
- Issue: #436
- Builds on: 0038 (direct sync: the engine is the edge), 0039 (the phone pairs
  with a host by its string), 0077 (one name per machine, tailnet discovery,
  one bearer per device)

## Context

ADR 0077 gave the engine the pieces of a multi-machine setup: one name per
machine, a tailnet discovery provider, a bearer per paired device, and two RPC
methods a host answers about its own devices (`ListDirectDevices`,
`ResolveDirectDevice`). None of it had a surface a person could use.

Three gaps were left visible in the desktop app:

1. **The host's side was a string and nothing else.** Settings → Devices showed
   this machine's pairing string and stopped there. A device that pasted it
   asked to be paired, and nothing showed the ask, so a person could not
   approve one; nor could they see who was already in, or take one away.
2. **A device could reach one machine.** The engine could be told where one
   host was (`ClientConfig::from_pairing`, used by the phone) and dialed the
   edge otherwise. The desktop app had no way to keep a second host, switch to
   it, or see what was on the tailnet.
3. **The same computer had two names.** Its device row said the machine name;
   the sidebar's foot said `"Local"`.

## Decision

### 1. The host's devices are a page, over `ListDirectDevices`

Settings → Devices gains a **Pairing** section: the asks waiting for a person
(approve, or refuse), the devices already paired, and a Revoke behind a
confirm. Everything is the engine's answer — the app calls the two methods
and draws what they say, so the live-ask rule (only a device still polling can
be approved) and the socket-cutting revoke stay where ADR 0077 put them. The
page says when an ask has stopped waiting rather than hiding it, and disables
its Approve: the engine would mint nothing for it.

A row never carries a bearer. Revoking is per device and confirmed, because
the device's open sockets go with the click.

### 2. The hosts a device works with are the engine's book

`<data dir>/direct-hosts.json` (mode 0600) is the list of hosts this device
paired with and which one is active. It is the engine's, not the interface's,
for three reasons: the string is a credential (it belongs in the engine's own
files, never in `ui.persist`); the engine is what dials it
(`EdgeConfig::paired_host`, the same pinned certificate and bearer the edge
path uses); and a switch has to survive a window closing.

Four methods, all `local_only` (a peer that could read the book could dial
every host in it):

| method | answer |
| --- | --- |
| `ListDirectHosts` | `{hosts: [{id, name, address, platform?, active, seenAt?}], active?, applies}` |
| `AddDirectHost {pairing, name?, platform?}` | the row, parsed and probe-checked first |
| `ActivateDirectHost {id}` | `{ok, active}` |
| `RemoveDirectHost {id}` | `{ok}` |

A row's id is its `host:port`, so adding the same address again replaces its
row rather than growing the list, and a re-pairing (a new bearer) is the same
row with a new string.

**Switching is a restart.** The engine dials its active host at assembly, so
`ActivateDirectHost` writes the book and the app restarts the engine
(`engine.restart`). That is deliberate: a host is the engine's edge, and
re-pointing a live edge mid-session would have to re-home every open room,
journal and relay. One restart is the smaller, explainable change.

**Only a viewer dials the book.** An engine that serves its own listener, or
one signed in to an account, dials *that* — the host book is a viewer's own
edge. `ListDirectHosts` answers `applies: false` for such an engine, so the
page says a switch waits instead of a button that changed nothing.

`seenAt` is written by `AddDirectHost`'s probe (the moment a host answered) and
by `mark_seen` when a row is reached later; nothing else dials a host on this
device's behalf, so those are the only two places it can come from.

### 3. Discovery and a paste both end in the same field

`ScanDirectHosts` sweeps the tailnet in the engine (which owns a Tokio runtime
and already reads `tailscale status --json`), not in the app; a sweep's
failures are "no provider", never an error, and a device with no tailnet still
works by pasting a string.

`ValidateDirectPairing {pairing}` parses a pasted string and reads the host's
`/healthz` **through the string's own pin**, so a mistyped pin or an address
that has moved is said before anything is stored. A string with no `name=`
takes the machine name the host answers with — which is what makes a manual
pairing name the computer too (ADR 0077 §1, §4).

Discovery lists only. Pairing still takes one approval at the host, because
the bearer is not discoverable (ADR 0077 §2).

### 4. The foot says the machine's name

The sidebar's foot, signed out, says this computer's name from its own device
row (`sessions.devices`, the one with `here`) — the same
`local_device_name` the device row, the pairing string and `/healthz` carry.
`"Local"` is gone from the interface: it was a connection scope, not a
computer. Before the engine answers there is no row, and the foot says
"This computer" rather than guessing one.

## Consequences

- A person can approve a device, see who is in, and revoke one, all where the
  pairing string already is.
- A device keeps several hosts, switches with one click and a restart, and
  forgets one without touching the host's own list.
- Two machines on one tailnet are visible to each other before either is
  paired, and pairing one is a paste at most.
- The book is a credential store: it is 0600, its rows are local-only, and no
  listing says a string back.
- Not in this phase: the phone's own multi-host list (ADR 0039's single-host
  store is unchanged), Android's connect UI, and the removal of Auth.
  (Phase 3, ADR 0082, is the phones' half: a host book on both, pairing by
  approval over the pin `/healthz` publishes, and Android's connect screens.)
