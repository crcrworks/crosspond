# ADR 0082 — The phone's host book, and pairing by approval instead of a string

- Status: accepted (phase 3 of #436; iOS and Android)
- Date: 2026-12-09
- Issue: #436
- Builds on: 0038 (direct sync: the engine is the edge), 0039 (the phone pairs
  with a host by its string), 0077 (one name per machine, tailnet discovery,
  one bearer per device), 0081 (the desktop's host book and Devices page)

## Context

Phase 1 (#451) and phase 2 (#489) gave the engine discovery, one bearer per
device, an approval flow at the host, and the desktop its host book. Both
phones were left where ADR 0039 put them:

1. **iOS kept one host, and only one.** `DirectHostStore` wrote a single
   Keychain item (`com.crcrworks.crosspond` / `direct-host`) holding five fields. A person
   with a laptop and a studio re-paired to move between them, and the pairing
   they replaced was gone.
2. **Android had no direct connection at all.** `CredentialStore` refused to
   store `Credentials.Direct` ("a pairing is iOS's own item for now"), and
   nothing in the app could pair, list or switch. `ACCESS_LOCAL_NETWORK` was
   declared and asked for, but no screen led a person to a direct link.
3. **A phone could only pair by copying a string.** Discovery exists in the
   engine and on the desktop, and the host answers `/direct/pair-requests`,
   but a phone that found a host had no way to ask. Slice 2 of ADR 0077 named
   the transport; nothing on a phone used it.

## Decision

### 1. The phone keeps a host book, and one host is active

`DirectHostBook { hosts: [DirectHost], active: host:port }` is the phone's
copy of what the desktop keeps in `direct-hosts.json`: several registrations,
one authority at a time. ADR 0038's "one authority" is kept as *which host the
client dials* — not as "only one may be registered".

- **iOS** seals it in one Keychain item (`direct-hosts`). The single-host item
  is migrated on first read: its host becomes the list's first entry and the
  active one, and the old item is deleted only once the book is written — a
  failed write leaves the pairing where it was, so an existing pairing is
  never lost.
- **Android** seals it with a Keystore key, as `CredentialStore` seals the
  account's tokens (`DirectHostStore`, preferences file `direct`). There was
  nothing to migrate: no Android build could pair before this one.
- `Credentials.Direct` is now stored on Android too, **in its own slot**:
  an account's tokens (`sealed`) and a pairing's bearer (`direct`) are two
  ways in, so pairing never overwrites a signed-in account and a sign-out of
  one does not take the other with it. The address, pin and name live in the
  book, and **the book is the only place a direct client is opened from** — a
  bearer on its own has no address to dial, so a launch never starts one
  (`BootTarget`; a review of the first cut found a boot that did exactly that
  against the production edge). Removing the last host clears the pairing's
  slot with it. Both phones start on the active host before an account or the demo,
  as iOS already did (and the desktop's engine does through
  `ZERON_DIRECT_HOST` / the book).

A switch writes the book's active entry and restarts the client on that host —
the same path a launch takes, so what a person sees after a switch is what a
relaunch shows. Removing the host in use hands over to the next one; removing
the last is the old unpair (the welcome page, local docs gone).

### 2. A discovered host can be asked to pair

`zeron_client::request_pairing` is the device half of the phase-1 protocol:
`POST /direct/pair-requests` with this device's name and platform, then the
same request with the ask's `requestId` + `requestSecret` every few seconds
until a person at the host answers. It is pinned by the host's certificate
from the first request, so the poll cannot be answered by another listener
halfway through.

For that to work on a phone that only *found* a host, `/healthz` now also
publishes the host's **pin** (`fingerprint`, the SHA-256 its pairing strings
already carry). A pin is a client-side trust anchor, not a secret: every
pairing string prints it, and the host serves it unauthenticated to anyone who
can reach the port. What stays undiscoverable is the *bearer*, and that is
still minted only when a person clicks Approve — so discovery plus the pin
reaches "ask", never "pair".

- The finished ask becomes an ordinary `PairedHost` — the same struct a pasted
  string parses into — so storage, the book and dialing are one path below it.
- An older host that publishes no pin is told to be paired by string: the
  phone says so rather than guessing a certificate.
- The budget is the host's (`PAIR_APPROVAL_WAIT`, 120 s), shared through
  `zeron_client::PAIR_APPROVAL_WAIT`, and a device that gives up gets
  `TimedOut` — nothing was minted, so asking again is the whole recovery.
- A refusal is an answer, not a failure: `PairAsk::Refused`.

### 3. Android gets the screens iOS has

- **Settings → Hosts** lists the book (in use first), switches, removes, and
  offers both ways in: paste a string, or type a host's address and ask it to
  pair.
- Signed out, "Connect to a computer" opens the same page — a phone with no
  account is a first-class way in (ADR 0038, ADR 0042).
- A host's address can be typed and asked to pair (iOS: **Add by Address…**,
  Android: **Find a host**) — a phone has no tailnet sweep to find one with.
- The list itself deletes a host (iOS: swipe a row; Android: Remove), not only
  the one in use.
- Opening the page asks for `ACCESS_LOCAL_NETWORK` once on Android 17+
  (`RequestLocalNetworkOnce`), which already existed and had no route to it.
- The direct start path is `CoreConfig(directFingerprint = …)` +
  `Credentials.Direct`, the same pair the iOS client uses; nothing forks the
  transport.

iOS gets the same shape: Settings → Devices gains a **Hosts** row that pushes
`HostBookController` (the book, a tailnet sweep, a paste sheet), and the
in-use host's own row still carries its connection state.

### 4. A phone still has no discovery provider of its own

Neither iOS nor Android ships a Tailscale CLI (ADR 0077 §2), so `discover_hosts`
is empty on a shipped phone and the sweep row says so plainly. The phone's way
in is an address it is given — pasted as a string, or typed and asked. This is
deliberate: the mobile half of discovery would need the tailnet's peer list
from a host, which is a later slice.

## Consequences

- A phone keeps several computers, switches without re-pairing, and an iOS
  pairing made before this change survives the upgrade.
- A host on the same network can let a phone in by approving one row, with no
  string copied — and the pin is still the whole TLS trust decision.
- `/healthz` grows one field. It is a pin, and a pin is public; an older
  client ignores it, and an older host omits it.
- Android and iOS keep the same book semantics behind their own secure
  storage, so the two apps' Devices pages describe one model.
- Not in this phase: a phone discovering hosts by itself (no tailnet CLI), and
  the host-side screens on the phones (a phone is still never a host).
