# Edge and accounts in the Crosspond MVP

Status: decided 2026-11-28 (issue #2, rebrand). Spec of record: `ARCHITECTURE.md`.

## Decision

The hosted edge (`edge/`, Cloudflare Worker + Durable Objects), the WorkOS account
machinery (`crates/engine/src/auth.rs`, `/auth/*`, `edge/vault/`), and Cloud sandboxes
stay **compiled and functional** (option (a) in issue #2), with two qualifications:

1. **Nothing is required to use Crosspond.** A fresh install starts on the local
   profile (`WorkspaceScope::Local`), keeps every chat, space, and setting on this
   device, and never opens an online transport. Onboarding offers *Skip for now*;
   there is no login wall and no network call on the path to a working window.
2. **Nothing is presented as a Crosspond service.** The account UI, the org/invite
   steps, Cloud, Vault, and the verification of hosted plugins/templates keep
   working and keep saying what they are — but the app no longer advertises an
   account as the way to use Crosspond. The About page names Crosspond, and the
   local-only story is what the README and onboarding lead with.

We deliberately do **not** build self-hosting, and we do not delete the edge. The
point of the decision is to remove confusion about what Crosspond is, not to ship a
backend for it.

### Reversal, 2026-12-02 (issue #190): direct sync between paired devices

The paragraph above still holds for the *edge*: no Worker runtime is shipped, no
Durable Object is hosted, no Crosspond-operated service is created, and nothing
here becomes a compatibility surface. But "no self-hosting" is no longer the whole
answer to *"how do two of my machines sync without an account?"*.

ADR 0038 has the engine itself serve the rooms the edge would — the same `hello` /
`relay` / `announce` / `syncReq` / `syncData` framing, the same checkpoint and rows
calls — on its own TLS port, to devices paired by a string (`crosspond-sync://
host:port?token=…&pin=…`). It works on the local profile with no sign-in and with
no edge URL, which is what ADR 0003's local default was missing. The pinning model
is a self-signed certificate whose SHA-256 the pairing string carries; there is no
CA and no hosted trust root.

Limits, stated plainly: one host (a mesh is deferred), reachable only while that
host runs, no push notifications, and no relay layer (that stays an edge feature).
The hosted edge keeps working unchanged for anybody who signs in.

Slice 2 (#191, ADR 0039) is the phone's half: the welcome page offers *Connect to a
Host*, the pairing string is proved (pin, then token) before it is kept, the Keychain
holds the five fields, and a paired phone opens the shell with no account, no
organization and no onboarding. Unpairing deletes this phone's copy of the pairing
and its local store; the host's data is the host's.

## Why not (b) compile out, or (c) feature-flag off

- The sign-in path is also the multi-device sync path and the credential path for
  hosted plugin/template verification. Compiling it out is a large, cross-crate
  refactor of `crates/engine`, `crates/cli`, `apps/zgx`, and `edge/` with no user-
  visible MVP benefit, and it would strand the iOS/Android clients and the headless
  installer that share those transports.
- A runtime feature flag already exists in substance: an empty
  `ZERON_WORKOS_CLIENT_ID` (or a dev bearer) selects `WorkspaceScope::Development`
  with no edge transports, and the local profile is the default whenever no
  WorkOS session is saved. Adding a second flag would duplicate that state machine
  (the `AuthState` / `WorkspaceScope` split documented in `ARCHITECTURE.md` §1).
- Crosspond is a fork. Keeping the edge buildable keeps the fork mergeable against
  upstream, which matters more than a smaller binary for the MVP era.

## What an account can still do, and what it cannot

| Area | Local profile (default) | Signed in (optional) |
| --- | --- | --- |
| Chats, spaces, workspaces, diffs | On this device (SQLite + Loro) | Sync through the edge Durable Objects |
| Agent runs, terminals, providers | Local engine | Local engine (`keep-chats-local` keeps chats on device while signed in) |
| Plugins / templates | Local install, local verification | Verified against account keys registered on the edge |
| Cloud sandboxes | Not offered | Offered when the edge can reach the repository |
| Vault (MCP sign-ins) | On this device | Synced through the edge |

Signed-out remains a first-class, fully functional state: `AuthState::SignedOut`
plus `WorkspaceScope::Local` is the configuration every new install lands in, and
`zeron login` / `zeron logout` only change which profile the *next* engine start
captures.

## Fork and attribution

Crosspond is a fork of Zeron (MIT, © 2026 Wing). The edge, the WorkOS client id, and
the release feed still point at Zeron's hosted infrastructure, and those URLs are
kept as upstream attribution rather than repointed at a Crosspond service that does
not exist. Every MIT notice in `LICENSE`, `THIRD_PARTY_NOTICES.md`, and crate
headers stays in place; the shell rebrand (issue #2) changes names the user sees,
not the licenses.

## What stays named `zeron` (and why)

Renaming these would break compatibility or add untestable risk without changing
what a user sees:

- Rust crate and binary names (`zeron-engine`, `zeron-zgx`, `zeron`), and the
  `ZERON_*` environment variables that select the data dir, IPC port, edge, and
  WorkOS client.
- The data directory `~/.zeron` and its profile layout, so an existing install
  keeps its chats.
- Wire and document identifiers (`zeron-proto`, `zeron-doc`, Loro room ids).
- `.zeron-plugin` / `.zeron-template` package extensions and the plugin/template
  format the engine verifies.
- Upstream URLs (`edge.zeron.sh`, GitHub releases, `zeron.sh` install script).
- The accent preset the scripts persist: `crates/theme`'s `AccentPreset::Crosspond`
  keeps the serialised value `"zeron"` (`ui.persist("accent")` in
  `apps/zgx/ui/ds/look.luau` asks for `zeron.accents.zeron`), so an accent chosen
  before the rebrand reads back as the same value.

The user-facing names — window titles, About, onboarding copy, template and theme
display names, bundle identifier `sh.crosspond.app`, the `crosspond://` link
scheme, the packaged `Crosspond.app` and its `Crosspond Engine` helper — are
Crosspond's.

## Upgrading an install that predates the rebrand

An install made before the rebrand keeps working; each of these is a fallback,
not a migration, except where noted:

- **The engine helper.** `crates/launch` looks for `Crosspond Engine`, then
  `crosspond-engine`, then the names it had as Zeron (`Zeron Engine`,
  `zeron-engine`), so a bundle whose helper kept the old name still starts.
  `crates/engine`'s managed helper reads the same list to tell the engine apart
  from the app, so a legacy engine process is recognised too.
- **The headless daemon (launchd, macOS).** `crates/cli` installs its job under
  `sh.crosspond.app` now. `start`, `stop`, `restart`, `status` and `uninstall`
  address whichever plist is on this Mac — the new label's, else `sh.zeron.app`,
  the label this app's service had before — and `daemon install` boots the old
  job out and removes its plist. `crates/update`'s restart tries
  `sh.crosspond.app` first and then `sh.zeron.app`, so a running service still
  restarts into the new binary instead of reporting a failed update.
- **Desktop links.** macOS registers `crosspond://` and `zeron://`
  (`dist/macos/Info.plist`), Windows registers both scheme keys
  (`dist/windows/zeron.iss`), and Linux lists both MIME handlers, so a link
  copied before the rebrand still opens the app; the parsers in `crates/notify`
  read either scheme.
- **The window's persisted settings.** `apps/zgx` now uses the app id
  `crosspond` (a development build `crosspond-zgx`), which moves the
  `ui.persist` folder out of `~/Library/Application Support/zeron`. The first
  time the beta window opens after the upgrade, `carried_settings` copies the
  old folder's files over where the new one has nothing, once (a
  `carried-from` marker beside it), so accent, text size, motion, code font and
  the rest come across; later launches keep this app's own values.
- **Not migrated:** the data directory (`~/.zeron`), the wire ids, the package
  extensions and the upstream URLs above. They did not move, so nothing needs
to.

