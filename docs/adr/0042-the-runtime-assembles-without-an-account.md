# 0042 — The runtime assembles without an account: the local profile is the host

- Status: accepted
- Date: 2026-12-02
- Issue: #206
- Number: 0041 was taken twice (antigravity sign-in, Claude CLI minimum
  version) while this was in review; this decision is 0042.
- Builds on: 0038 (direct sync: the engine is the edge for paired devices),
  0039 (the phone pairs with a host by its string)
- Revises: the `WorkspaceScope` capture table and the "nothing is assembled
  without a resolved profile" paragraph in
  [ARCHITECTURE.md §1](../../ARCHITECTURE.md#local-first-workspace-profiles)

## Context

Crosspond v2 has no cloud server of its own: two devices share chats by pairing
with a host engine directly (ADR 0038, 0039). A host is therefore the primary
deployment, and the most common one never signs in.

The engine still coupled runtime assembly to the account: `WorkspaceScope` was
captured as `Synced` for any parseable `session.json`, and a synced scope without
a chosen organization resolved no profile — so the deferred engine parked,
serving its IPC port and nothing else. That is issue #206: a production engine at
`/Users/crcr/.zeron` had a saved WorkOS session that had never picked an
organization, so it never assembled a runtime, never opened the local store the
operator's chats were in, and never started the direct-sync listener. Nothing in
the log said why.

WorkOS sign-in is not deprecated, but it moved down: it is needed when a person
invites other people to a server, not to run the runtime. A profile that has not
finished organization selection, and a purely local install, are both ordinary
ways to run Crosspond.

## Decision

1. **The local profile is a first-class host, not a fallback.** Assembly opens a
   profile in every captured scope. The direct-sync listener is part of assembly,
   so a host that sets `ZERON_DIRECT_SYNC` serves paired devices whether or not
   an account exists, is signed in, or has chosen a workspace.
2. **`WorkspaceScope::Synced` is captured only when the account has chosen a
   workspace** (a parseable session, chats not kept local, and an organization in
   it). A saved session without one is captured as `Local`, and assembles the
   local profile.
3. **No engine path waits for sign-in or organization onboarding.** The deferred
   state machine keeps its one real job — identity and auth answer while the
   stores open — and loses the "park until the account is set up" state
   (`DeferredState::Onboarding`) and the `setup_incomplete` answer that went with
   it. `zeron headless` no longer blocks on a terminal sign-in when a saved
   session has no organization: it serves the local profile, as a daemon must.
4. **Choosing an organization later is the existing restart, not a live swap.**
   When onboarding completes, the app sees the account become set up and restarts
   the managed engine (`needs_restart`: local workspace + set up + chats not kept
   local); the next start captures `Synced`. Stores are still never swapped
   inside a running engine. The app's restart rule follows this capture rule: it
   asks whether the session is **set up** (an organization chosen), not merely
   signed in. A sign-in that is still choosing an organization leaves the local
   engine running — restarting it would capture `Local` again and stop it in a
   loop — and the restart happens on the session that has an organization.
5. **The synced store still requires a workspace.** Resolving a synced profile
   without an organization is a caller error that names the local profile, not a
   silent deferral.

## Consequences

- An engine with a saved session that never chose a workspace now opens
  `{data dir}/profiles/local/`, serves direct sync, and logs
  `engine profile resolved workspace_scope=Local`. Chats made in that state stay
  local; they do not appear in the account's synced rooms after onboarding, which
  is the same boundary a signed-out local runtime already has.
- The operator no longer has to resolve the account (or set `keep-chats-local`)
  to run a host: not signing in at all is the recommended deployment, documented
  in [docs/direct-sync-host.md](../../direct-sync-host.md).
- The app no longer needs the engine to refuse workspace calls while the account
  is being set up: this engine assembles the local profile and lists its plugins
  instead of answering `setup_incomplete`. It keeps that answer and its "Finish
  setting up your account" state only for an older engine it may still start
  (mixed versions during an update), and reaches settings through live
  `AuthStatus` otherwise. Its restart rule asks whether the session is set up, so
  signing in without choosing an organization does not stop the engine it just
  started.
- `update_trial::commit_without_a_profile` is gone: every start can migrate a
  trial, because every start has a profile.

## Alternatives

- **Keep parking and log it** (what the first pass at #206 did): satisfies "no
  silent dead end", but leaves a host that cannot host until a person completes
  an account step it does not need. Rejected by the product decision that local
  profiles are the primary host path.
- **Capture `Synced` and open the local store under it**: would attach the edge
  transports for a workspace that has no organization and write local chats into
  a synced identity. Rejected; the scope is the storage boundary.
- **Assemble local, then hot-swap to synced when the organization is chosen**:
  swaps an open store and its transports under a running UI. Rejected in favour
  of the restart the app already does for every scope transition.
