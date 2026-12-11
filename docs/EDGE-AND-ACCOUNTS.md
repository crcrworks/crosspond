# Edge and accounts in the Crosspond MVP

Status: decided 2026-11-28 (issue #2, rebrand); Auth reversed 2026-12-10 (issue
#436 phase 4, ADR 0083). Spec of record: `ARCHITECTURE.md`.

## Decision

The hosted edge (`edge/`, Cloudflare Worker + Durable Objects), `edge/vault/`,
and Cloud sandboxes stay **compiled and functional** (option (a) in issue #2),
with two qualifications:

1. **Nothing is required to use Crosspond.** A fresh install starts on the local
   profile (`WorkspaceScope::Local`), keeps every chat, space, and setting on this
   device, and never opens an online transport. There is no login wall and no
   network call on the path to a working window.
2. **Nothing is presented as a Crosspond service.** Cloud, Vault and hosted
   plugin/template verification keep working where an engine has a Cloud
   identity, and keep saying what they are — but no app advertises an account as
   the way to use Crosspond. The About page names Crosspond, and the local-only
   story is what the README and setup lead with.

The WorkOS account is gone (the reversal below); the edge is not.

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

## Reversal, 2026-12-10 (issue #436 phase 4): Auth is deleted

The reasoning above held while the account was also the only multi-device
path. ADR 0038 (the engine is the edge) and #436 phases 1–3 (discovery, one
bearer per device, a host book on the desktop and both phones) removed that
premise: a host this person paired with carries the same rooms over its own
certificate and its own bearer, and every platform already pairs, lists and
switches without an account.

So **Auth is deleted** (ADR 0083), and this document's "compile it out is not
worth it" is reversed for the account only:

- `crates/engine/src/auth.rs` keeps no session, no sign-in, no organization
  and no account deletion. What is left is a Cloud runner's enrolled key (its
  `/runner/token` — a provisioned machine, not a person signing in) and a
  development bearer (`ZERON_EDGE_TOKEN`). A local engine answers `SignedOut`
  and has no bearer.
- `AuthStatus` stays; `SignIn`, `SignInHeadless`, `CompleteSignIn`,
  `SignOut`, `AccessToken`, `StepUp`, `DeleteAccount`, `ListOrgs`,
  `CreateOrg` and `SelectOrg` are gone, with the loopback callback server and
  `session.json`. `ZERON_WORKOS_CLIENT_ID` and `ZERON_WORKOS_API_BASE` are no
  longer read.
- The client's `Credentials::WorkOs`, rotating token pair, code exchange and
  organization listing are gone; `ClientEvent::{AuthRefreshed, AuthExpired}`
  with them.
- The account UI is gone from the desktop, iOS and Android: profile, card,
  username, organizations, members, invitations, photos, account deletion and
  sign out. Settings → Devices and the phones' host books are where
  connections live.
- Hosted plugin/template verification is wired only to a Cloud runner. A
  local engine verifies a package against the key in its own manifest: the
  signature still proves the files were not altered, this device's key reads
  as `You`, and anyone else's is `Unknown` rather than looked up on an edge.

**The edge itself is untouched.** `edge/`, the vault, the Cloud runner and
Cloud's laptop client stay compiled, and a Cloud machine still enrolls with
its key. What is gone is the person's account on top of them.

## What is left, and what it can do

| Area | A local machine (every install) | A Cloud machine (enrolled key) |
| --- | --- | --- |
| Chats, spaces, workspaces, diffs | On this device (SQLite + Loro) | Its own store, synced for its enrolled org |
| Another machine's workspace | A host paired in Settings → Devices | — |
| Agent runs, terminals, providers | Local engine | Local engine |
| Plugins / templates | Local install, verified by the package's key | Same, with the edge key directory |
| Cloud sandboxes | Not offered (no account to authorize them) | The sandbox itself |
| Vault (MCP sign-ins) | On this device | Through the edge |

`AuthState::SignedOut` plus `WorkspaceScope::Local` is every install's state,
and nothing can move it: `zeron login` says there is nothing to sign in to,
and `zeron logout` removes a `session.json` an older build left behind.
`ZERON_EDGE_TOKEN` selects `WorkspaceScope::Development` for a rig or an
operator who wants this engine in the hosted edge's rooms — a credential, not
an account.

## Fork and attribution

Crosspond is a fork of Zeron (MIT, © 2026 Wing). The edge and the release feed
still point at Zeron's hosted infrastructure, and those URLs are kept as upstream
attribution rather than repointed at a Crosspond service that does not exist.
(The WorkOS client id went with the account; its URLs are not read anywhere now.) Every MIT notice in `LICENSE`, `THIRD_PARTY_NOTICES.md`, and crate
headers stays in place; the shell rebrand (issue #2) changes names the user sees,
not the licenses.

## What stays named `zeron` (and why)

Renaming these would break compatibility or add untestable risk without changing
what a user sees:

- Rust crate and binary names (`zeron-engine`, `zeron-zgx`, `zeron`), and the
  `ZERON_*` environment variables that select the data dir, IPC port and edge.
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

