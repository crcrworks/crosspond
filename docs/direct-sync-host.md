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
# the address a pairing string advertises (a tailnet name or LAN IP devices can reach)
export ZERON_DIRECT_SYNC_HOST=mac-studio.tail1234.ts.net
# optional, default 47821
export ZERON_DIRECT_SYNC_PORT=47821
```

| Variable | Meaning |
| --- | --- |
| `ZERON_DIRECT_SYNC=1` | Serve the sync rooms from this engine. `0` / `false` turns it off. |
| `ZERON_DIRECT_SYNC_PORT=<port>` | The listener's port (also enables direct sync on its own). Fixed across restarts so a pairing string stays valid. |
| `ZERON_DIRECT_SYNC_HOST=<name>` | The address a pairing string advertises: a tailnet name, LAN IP or DNS name the paired devices can reach. Unset, the engine advertises this machine's hostname (`gethostname`), which is often not a name another device can resolve — set it. |

There is no loopback-only mode through these variables: with direct sync on, the
listener binds every interface whether or not `ZERON_DIRECT_SYNC_HOST` is set
(only the advertised name changes). It serves TLS with its own pinned,
self-signed certificate and requires the pairing token, but it is reachable from
anything that can route to the host's port — enable it on a machine you mean to
be a sync host.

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
   and Copy. The app asks the engine for it (`GetDirectSync`, a read-only
   method answered over this device's own IPC only), so what it shows is built
   from the live listener and the host it advertises — not a second reading of
   the file, and not a host guessed later. A row that says the string names
   `127.0.0.1` is warning that the advertised host is loopback: set
   `ZERON_DIRECT_SYNC_HOST` and restart the engine before pairing a phone.
2. **`<data dir>/direct/pairing.txt`** is the fallback: the same string, for a
   host with no app window open, read in a terminal (`cat` it; it is mode 0600).
   The file records the host the string was built with only inside the string
   itself; the engine is the place that knows it.

## 2. Give the host a profile it can assemble

`WorkspaceScope` is captured once, at startup, from authentication state
([ARCHITECTURE.md §1](../ARCHITECTURE.md#local-first-workspace-profiles)):

| Startup condition | `WorkspaceScope` | Direct sync |
| --- | --- | --- |
| WorkOS enabled, no saved `session.json` | `Local` | Served |
| Saved `session.json`, chats kept on this device (`keep-chats-local`) | `Local` | Served |
| Saved `session.json` **and** an organization chosen | `Synced` | Served, beside the account's rooms |
| Saved `session.json` with **no organization chosen** | `Local` | Served |
| WorkOS disabled (development build) | `Development` | Served |

A local profile (the default for a host that never signs in) serves the same
rooms a signed-in one does: direct sync does not need an account. The stores it
serves are `{data dir}/profiles/local/`; the identity is
`{data dir}/local-profile.json`.

Signing in is optional for a host, and so is choosing a workspace: assembly
never waits for either ([ADR 0042](adr/0042-the-runtime-assembles-without-an-account.md)),
so a host serves the local profile whether it has no saved session at all or a
saved session whose account never picked an organization. The local profile is
the case unless the account has an organization chosen and the
`keep-chats-local` marker is absent — Settings → "Keep chats on this device"
writes `{data dir}/keep-chats-local` and restarts the engine.

When the account is signed in and an organization is chosen later, the app
restarts the engine into the synced workspace: its chats move to
`{data dir}/orgs/<org>/<user>/`, and chats made while it was local stay in the
local profile. A host that never signs in never sees that transition.

Do not hand-edit `session.json` on a production data directory to force a scope:
sign in / out (`zeron login`, `zeron logout`, with the engine stopped) or use the
setting.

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

`zeron headless` behaves the same: it serves the local profile even when
`session.json` names an account that has not chosen a workspace, instead of
prompting for sign-in and exiting (what it did before ADR 0042). Sign in
(`zeron login`, with the engine stopped) only when the host should serve the
account's synced workspace instead.

## 4. Checking a host

1. The startup log has `direct sync listening` (with the port, host, pin and the
   pairing-file path) and `engine core assembled`.
2. `ls <data dir>/direct/` has `pairing.txt` (0600).
3. `curl -k https://<host>:<port>/healthz` answers `ok` (TLS is mandatory and
   self-signed; `/healthz` is unauthenticated).
4. A device pairs with the string from Settings → Devices (or, with no app
   open, from `pairing.txt`). The host's own copy of the
   rooms lives in its `DocsStore`; a restarted host re-seeds rooms from its
   checkpoints, so pairing keeps working across restarts.

If (1) is missing, the log says why before anything else: look for
`engine profile resolved workspace_scope=…` (which profile it opened), then
`engine assembly failed error=…` (a runtime that could not open).
