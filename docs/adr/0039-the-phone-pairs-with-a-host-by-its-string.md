# ADR 0039 — The phone pairs with a host by its string, and needs no account

- Status: accepted (slice 2 of 3)
- Date: 2026-12-02
- Issue: #191, parent design #189
- Builds on: 0038 (the engine serves its own rooms; a paired client dials it)
- Scope: `apps/ios/` and the mobile FFI (`crates/mobile`); `crates/client` gains
  the parser/probe both platforms share. No engine or edge change.

## Context

ADR 0038 gave a client everything it needs to *dial* a host: a pairing string
(`crosspond-sync://host:port?token=…&pin=…`), `ClientConfig::from_pairing`, and
`Credentials::Direct`. What it did not give is a phone: the iOS app had exactly
one way in — WorkOS sign-in against the hosted edge — so a person running their
own host had no way to enter the pairing string, nowhere to keep it, and no
screen that would survive the sign-in gate. The mobile FFI did not even expose a
direct credential, and the app treated "signed in" as "has a client".

The questions this slice answers are the phone's, not the wire's:

1. Where does the pairing live, and what exactly is kept?
2. How does a wrong paste fail — before it is kept, or as a blank workspace?
3. How does the app open on a host with no account, when every path it has
   starts at the welcome page?
4. What does "unpair" delete, given the host is not this phone's to erase?

## Decision

### 1. The Keychain keeps the pieces, not the string

`DirectHost` is a five-field record — host, port, `https://host:port`, token,
pin — stored as one Keychain item (`com.crcrworks.crosspond` / `direct-host`, the same
service as the account credentials). The pairing string itself is not stored:
re-printing a credential the person already gave to another device is a
capability nobody asked for, and a five-field record is what the client config
and the credential actually take.

One host per phone in v1 (ADR 0038's single authority). Pairing again replaces
the record; there is no list to manage.

### 2. Prove the pairing before keeping it

`PairedHost` (`crates/client/src/pairing.rs`) is the one parser, shared by the
probe and by `ClientConfig::from_pairing`, so a phone and the client cannot
disagree about what a string means. `PairedHost::probe` then dials the host
twice through the pinned client:

- `GET /healthz` — unauthenticated liveness. A pin that does not match fails the
  handshake here, and is reported as the pairing problem it is.
- `GET /registry/local/rows?since=0` with the bearer — the token check. `401`/
  `403` is "the host rejected this pairing".

Failures are typed for the sheet (`Auth` for either half of the pairing,
`Network` for "nothing answered"), so a mistyped pin or a revoked token is one
line on the paste sheet — never a workspace that stays empty. `Ok` means the
host answers *now*; the client dials on its own afterwards, and reconnects as
the path changes.

### 3. A paired host takes the welcome page's place, not a step inside it

The FFI exposes `Credentials::Direct`, `CoreConfig.directFingerprint` (`None` =
the edge), `parse_pairing`, `probe_paired_host`, and `CoreClient.is_direct`.
`CoreConfig` stays one record: a second config type for direct hosts would be a
second place for the transports to diverge.

In the app, a stored (or launch-argument) pairing starts the same client the
shell has always had — `edge_url` is the host's URL, the pin is the TLS pin, the
token is the credential — and `directHost` becomes the app's identity:

- The root is the shell (`isSignedIn` is true), so the welcome page, WorkOS,
  the organization picker and its "This account isn't in an organization yet"
  error are all off this path.
- Onboarding (`shouldShow`) and push registration are skipped: there is no
  account to connect GitHub for, and no edge for a push token to register with.
- Settings' Account row names the host, Devices gets the pairing row with its
  live state and **Remove Host** beside it, and the bottom row (Sign Out) is
  gone: a direct phone has no account to sign out of. The same Devices section
  keeps the sheet's entrance (§4), so a host that moved is still reachable.
- The local store is claimed as `direct` — a different host starts from an
  empty store, exactly like a different account (ADR 0035's rule, one owner per
  store). Pairing from a live shell (an account, the demo, or "Pair Again…")
  stops that client (and its voice/terminals/delivery) before the new one
  claims the store, as unpair does; the probe runs before any of that, so a
  wrong paste leaves the running workspace alone.

### 4. Entering it: the welcome page, the sign-in page, and Settings

`Connect to a Host` sits under the welcome tagline (above "Get started"), and
opens a sheet: paste the string, Pair. The sheet probes (§2), shows the typed
failure in place, and dismisses on success into the shell. Pasting was the
whole of it here; a QR scan of the same string is the camera's version of the
same entrance ([0085](0085-a-qr-code-carries-the-pairing-string.md)).

The sheet is not a first-run-only door: Settings' Devices section carries
`Pair a Host…` (unpaired) / `Pair Again…` (paired), which opens the same sheet
from the shell — an account, the demo, or a paired phone whose host moved — so
nobody has to reinstall or relaunch to pair again (#216). `Scan Pairing Code…`
sits beside it, and in the HostBook's "Another Way In" (ADR 0082), and opens
the camera scanner, which fills that sheet in.

### 5. Unpair deletes this phone's half

`Remove Host` deletes the Keychain item and the local core directory, shuts the
client down, and returns to the welcome page. The host keeps its own data: it
was never this phone's to delete. (Revoking the phone's bearer on the host is a
host-side action, deferred with the host's pairing management UI.)

### 6. State, not a new health model

The Devices row reads the client's existing `Connectivity` —
`connecting` (nothing dialed yet, or a graced redial), `connected`, and
`unreachable` with the failure said plainly ("This host's certificate doesn't
match its pin", "The host rejected this pairing. Pair again", "This phone is
offline", "Can't reach the host"). A second health model would compete with the
one the sessions list, the composer and the grace windows already use.

## Consequences

- A phone can be pointed at a host without an account, an invite, or any edge
  request; nothing about the account path changed for people who use it.
- The pairing is a credential in the Keychain: `-pairing` (a launch argument)
  exists for rigs and is never persisted; only an explicit Pair writes the item.
- Android compiles against the new enum (`Credentials.Direct` branches in
  `CredentialStore`/`AppModel`) but has no pairing UI yet — this slice is iOS.
  (Phase 3, ADR 0082: Android stores `Credentials.Direct` and has the same
  connect screens, and both phones keep several hosts — one active at a time.)
- A paired phone cannot sign in to an account without unpairing first; switching
  between an account and a host on one install is deferred with the multi-host
  question.
- Real-device verification (tailnet/LAN paths, unpair against a live host,
  revoked tokens) is slice 3, #192.

## Alternatives considered

- **Keep the string, parse at launch.** One Keychain field instead of five, but
  every launch re-parses a credential, and the parser's error handling becomes a
  startup path rather than a sheet.
- **A separate `DirectConfig` record in the FFI.** It would let the platform skip
  the `edge_url`/pin pairing, at the cost of two configs feeding one client.
- **Dial first and pair optimistically** (keep it, let the shell show a state).
  The acceptance for a wrong paste is a *clear* error: proving the pin and the
  token before keeping beats an empty workspace plus a red dot.
- **A host list (pair several, switch).** Deferred: one authority is ADR 0038's
  v1, and a list without per-host stores would be a UI over a single directory.

## Verification

- `crates/client/tests/direct_pairing.rs`: parse (host/port/URL/token/pin, and
  the three shapes a person can paste wrongly), a correct pairing probes clean
  against a real `DirectServer`, a wrong pin is `Auth` naming the certificate, a
  token the host did not mint is `Auth` naming the token, a host that is not
  there is `Network`.
- iOS, built against the regenerated bindings, on the simulator against a real
  engine (`ZERON_DIRECT_SYNC=1`): the shell opens with no sign-in, the host's
  bots load over the direct transport, Devices shows `Connected directly`; a
  closed port shows `Unreachable — Can't reach the host`; a wrong pin shows
  `This host's certificate doesn't match its pin`; a foreign token shows
  `The host rejected this pairing. Pair again`.
- Not exercised on this host: taps (Pair, Remove Host) and a real device — the
  simulator has no touch injection here and the host's Xcode 27.0 beta SDK predates
  `#if compiler(>=6.4)` APIs `main` already uses; see #192.
