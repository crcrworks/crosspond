# ADR 0003: Keep the edge and account machinery, off by default

- Status: Accepted
- Date: 2026-11-28

## Context

Crosspond is the forked shell of Zeron (upstream: `zeronsh/zeron`, MIT). The fork
must present itself as Crosspond while keeping upstream attribution, and the MVP is
local-only. The shell and engine however share one codebase with the optional
multi-device sync, the WorkOS sign-in, hosted plugin/template verification, and
Cloud sandboxes — all of which reach Zeron's edge worker.

Issue #2 asks for a decision, not a build: leave the edge functional, compile it
out, or feature-flag it off. The decision only has to prevent confusion about what
Crosspond is.

## Decision

Leave the edge and account machinery functional, and make local-only the default
path that needs no account at all:

- A fresh install captures `WorkspaceScope::Local`: chats, spaces, and settings live
  in `~/.zeron/profiles/local/`, and no online transport opens.
- Onboarding's *Skip for now* is a first-class path; no screen gates the main window
  behind sign-in.
- The product copy names Crosspond and leads with local use. Account-only surfaces
  (sync, organizations, invites, Cloud, Vault) keep their labels and keep working
  when someone signs in, but they are not the presented way to use Crosspond.
- Upstream endpoints (`edge.zeron.sh`, the WorkOS client id, the release feed, the
  install script) are kept as upstream attribution. No Crosspond-hosted service is
  implied or created.

No self-hosting contract is built. The development/deployment seams that already
exist (`ZERON_EDGE_URL`, `ZERON_WORKOS_CLIENT_ID`, `ZERON_EDGE_TOKEN`) stay as they
are and are not a promised compatibility surface, as `ARCHITECTURE.md` already says.

## Consequences

- Existing `AuthState` / `WorkspaceScope` semantics are untouched: signing in,
  refreshing, or revoking a session never swaps an open store or attaches transports
  to a runtime that started local-only.
- The fork stays mergeable against upstream: no cross-crate deletion of the auth,
  sync, or edge code.
- A user who wants multi-device sync, Cloud, or Vault still gets it, with the same
  behavior upstream documents; a user who wants none of it never meets it.
- The rebrand is name-deep for machine identity where compatibility matters
  (`zeron-*` crates, `ZERON_*` env vars, `~/.zeron`, wire ids, package extensions),
  and Crosspond-deep where a person looks (window titles, About, onboarding,
  template/theme display names, `sh.crosspond.app`, `crosspond://`, the packaged
  `Crosspond.app`). `docs/EDGE-AND-ACCOUNTS.md` records the full list and what an
  install that predates the rebrand keeps: the legacy engine-helper name in
  `crates/launch`, the `sh.zeron.app` launchd job as a fallback in `crates/cli`
  and `crates/update`, both URL schemes, and a one-time carry of the window's
  persisted settings into the new app id's folder.
