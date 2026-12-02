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

## 2. Give the host a profile it can assemble

`WorkspaceScope` is captured once, at startup, from authentication state
([ARCHITECTURE.md §1](../ARCHITECTURE.md#local-first-workspace-profiles)):

| Startup condition | `WorkspaceScope` | Direct sync |
| --- | --- | --- |
| WorkOS enabled, no saved `session.json` | `Local` | Served |
| Saved `session.json`, chats kept on this device (`keep-chats-local`) | `Local` | Served |
| Saved `session.json` **and** an organization chosen | `Synced` | Served, beside the account's rooms |
| Saved `session.json` with **no organization chosen** | none — assembly waits | **Not served** (see §3) |
| WorkOS disabled (development build) | `Development` | Served |

A local profile (the default for a host that never signs in) serves the same
rooms a signed-in one does: direct sync does not need an account. The stores it
serves are `{data dir}/profiles/local/`; the identity is
`{data dir}/local-profile.json`.

So a host whose data is the local profile has to be in `Local` scope. That is
the case when it has no saved WorkOS session (signed out), **or** when the
`keep-chats-local` marker is present — Settings → "Keep chats on this device",
which writes `{data dir}/keep-chats-local` and restarts the engine. Do not
hand-edit `session.json` on a production data directory to force a scope: sign
in / out (`zeron login`, `zeron logout`, with the engine stopped) or use the
setting.

## 3. "The port answers, but nothing assembles"

The deferred engine (the app's background engine) serves identity and auth at
once and holds every other call until a profile is open. With a saved session
and no organization chosen there is no profile to open: `AuthState` is
`NeedsOrganization`, `resolve_profile` returns nothing, and assembly waits for
the app's workspace onboarding — which a headless host never completes. The
engine used to look healthy in that state: the IPC port answered, plugin calls
answered "setup incomplete" (the app's "Finish setting up your account"), and
the log stopped at `IPC server listening` — no listener, no `direct/` directory,
no `pairing.txt`, nothing to explain it (issue #206).

It now names the state and its way out: once at startup, again whenever the
account's state changes while it waits, and once every five minutes for as long
as it stays parked (nobody can see the log of a host that has been waiting since
yesterday otherwise):

```
WARN zeron_engine::deferred: engine assembly deferred: nothing is served until a workspace is chosen data_dir=/Users/you/.zeron workspace_scope=Synced reason=signed in as you@example.com but no workspace is selected: run `zeron login` on this machine to pick one, or turn on “Keep chats on this device” to run the local profile instead
WARN zeron_engine::deferred: direct sync is configured but not served until the engine assembles: no listener, no port, and no <data dir>/direct/pairing.txt until then
```

If the session is revoked while assembly waits, assembly fails with
`signed out while waiting for workspace onboarding, so nothing will be assembled`
instead of parking for good, and a workspace finally chosen is followed by
`workspace chosen: assembling now` and the usual `direct sync listening`.

`zeron headless` has no app to finish onboarding for it, so it does not park: it
exits with `signed in as <user> but no workspace is selected — run zeron login on
this machine to pick one`.

## 4. Checking a host

1. The startup log has `direct sync listening` (with the port, host, pin and the
   pairing-file path) and `engine core assembled`.
2. `ls <data dir>/direct/` has `pairing.txt` (0600).
3. `curl -k https://<host>:<port>/healthz` answers `ok` (TLS is mandatory and
   self-signed; `/healthz` is unauthenticated).
4. A device pairs with the string from `pairing.txt`. The host's own copy of the
   rooms lives in its `DocsStore`; a restarted host re-seeds rooms from its
   checkpoints, so pairing keeps working across restarts.

If (1) is missing, the log now says why: look for
`engine assembly deferred` before anything else.
