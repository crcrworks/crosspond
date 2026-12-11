# ADR 0083 — There is no account: Auth is deleted, and the direct link is the only way in

- Status: accepted (phase 4 of #436)
- Date: 2026-12-10
- Issue: #436
- Reverses: EDGE-AND-ACCOUNTS.md's "keep the WorkOS machinery compiled and
  functional" (for Auth only; the edge itself is untouched)
- Builds on: 0038 (direct sync: the engine is the edge), 0039 (the phone pairs
  with a host), 0042 (the engine assembles without an account), 0077 (one
  name per machine, discovery, one bearer per device), 0081 (the desktop's
  host book), 0082 (the phone's host book and pairing by approval)

## Context

The connection model was already two ways: the local profile (default since
ADR 0003) and, since #189/#436 phases 1–3, a direct link to a host this device
paired with — discovered on the tailnet or pasted as `crosspond-sync://…`.
Every platform boots and works on that link with no account, and phase 2 and 3
taught all three interfaces to list hosts, pair and switch.

What remained was the account itself: a WorkOS session the engine owned
(`crates/engine/src/auth.rs`, `/auth/*` RPCs), the client's rotating
`Credentials::WorkOs`, and the org/vault/cloud/sign-in UI that only made
sense signed in. The 2026-11-28 decision kept all of it "compiled and
functional" because compiling it out looked like a large, cross-crate
refactor with no MVP benefit, and because the sign-in path doubled as the
multi-device sync path.

Phase 4 removes the prerequisite that made that reasoning hold. A host this
person pairs with *is* the multi-device path now, with its own bearer, its own
pinned certificate and its own approval flow; the account's sync was the same
rooms over somebody else's server.

## Decision

**Crosspond has no accounts.** Removed:

1. **The engine's WorkOS machinery.** `crates/engine/src/auth.rs` no longer
   holds a session, a sign-in, an organization, a step-up ticket or an
   account deletion. `Auth` is what is left: a Cloud runner's enrolled key
   (its `/runner/token`, still the one hosted path, and provisoned rather
   than signed in to) and a development bearer (`ZERON_EDGE_TOKEN`). A local
   engine answers `SignedOut` and has no bearer at all.
2. **`/auth/*`.** `AuthStatus` stays (clients ask it, and a local engine
   answers honestly that nothing is signed in). `SignIn`, `SignInHeadless`,
   `CompleteSignIn`, `SignOut`, `AccessToken`, `StepUp`, `DeleteAccount`,
   `ListOrgs`, `CreateOrg` and `SelectOrg` are gone, along with the loopback
   callback server and `session.json`. `ZERON_WORKOS_CLIENT_ID` and
   `ZERON_WORKOS_API_BASE` are no longer read anywhere.
3. **The client's WorkOS credentials.** `Credentials::WorkOs`, `AuthTokens`,
   the code exchange, the organization listing, the rotating refresh and
   `ClientEvent::{AuthRefreshed, AuthExpired}` are gone. A client presents a
   paired host's bearer or a dev bearer, both fixed for their lifetime.
4. **The account UI.** The desktop's Account page (name, title, photo,
   username, card, organization, members, invitations, signing keys, account
   deletion, sign out), the onboarding steps that asked for an account
   (sign in, username, card, organize, invite), iOS's WorkOS web-auth sheet
   and its sign-in/sync steps, and Android's sign-in screen, organization
   picker and account credential slot.
5. **Plugin and template verification against edge account keys.** The key
   *directory* (`/plugin-keys`) is wired only for a Cloud runner, which
   enrolls. A local engine has no directory and no account to register with:
   a package's signature is checked against the manifest's own key, and
   "whose key is this" answers `You` for this device's key and `Unknown`
   for any other. Integrity is unchanged (every file's hash is signed);
   only hosted identity attribution is gone, and the interface says so
   rather than pretending it checked.

**Kept:** the edge worker source (`edge/`), the Cloud runner path, the vault
and Cloud client code (reachable only where an engine has a Cloud identity),
and the whole direct-sync stack. `WorkspaceScope` keeps its three values on
the wire; a local engine is `Local`, an engine started with `ZERON_EDGE_TOKEN`
is `Development`, and a Cloud runner is `Synced`.

## Consequences

- **One way in, on every platform.** A fresh install opens this computer's
  workspace. Another machine is reached by pairing with it (a string, a
  discovered host approved at the host, or a typed address), and every
  platform can list, switch and forget its hosts.
- **`zeron login` has nothing to do.** The command stays and says so; `zeron
  logout` removes a `session.json` an older build left behind; `zeron status`
  reports the local/development/synced scope and the direct listener.
- **The interfaces lose a page, not a feature.** The desktop's Devices page
  and the phones' host books are where connections live; the sidebar foot and
  Settings name this machine, never "you" as an account.
- **A Cloud machine is unaffected**: it still enrolls with its key and mints
  its own bearer. It just cannot be signed in or out from a laptop.
- **Upgrades do not lose data.** A `session.json`, a Keychain WorkOS item or
  a Keystore account slot left by an older build is ignored, never migrated
  into a profile or deleted.
- **Fork mergeability** takes the hit the 2026-11-28 decision was protecting:
  the account code is gone, not dormant. The edge stays, so the server half
  still merges; the client half of upstream's account work does not.

## Alternatives considered

- **Feature-flag the account off.** The flag is already "no WorkOS client
  id", and it leaves every sign-in RPC, every account page and the rotating
  credential in the tree, reachable again by a bug or an environment
  variable. The point of the phase is that nothing can ask for an account.
- **Keep the account as an optional sync relay.** The direct link is the same
  transport with a better trust model (this machine's certificate, this
  device's bearer, a person's approval) and no hosted dependency; keeping
  both is two sync products to explain.
- **Replace hosted plugin verification with a local keyring** (a device's
  keys trusted by fingerprint out of band). Deferred: with no account the
  signature still proves the package was not altered, and a local trust
  store is a feature of its own rather than a rename of the edge's.
