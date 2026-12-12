# 0085 — A QR code carries the pairing string, so the camera is the way in

- Status: Accepted (implemented: `settings.direct_sync_qr` and the QR
  canvas in `apps/zgx/ui/screens/settings/devices.luau`; the camera sheet in
  `apps/ios/Zeron/Shell/PairingScannerController.swift`)
- Date: 2026-12-08
- Issue: [#531](https://github.com/crcrworks/crosspond/issues/531)
- Builds on: 0038 (the engine serves its own rooms), 0039 (a phone pairs with
  a host by its string), 0081 and 0082 (the host book on both sides)
- Replaces: the abandoned Tailscale OAuth discovery of
  [#525](https://github.com/crcrworks/crosspond/issues/525) (closed PR #532) —
  not the engine's tailnet discovery, which the host book keeps

## Context

The pairing string from 0039 is already transport-agnostic: `crosspond-sync://host:port?token=…&pin=…`
names whatever address reaches the host — a tailnet name, a LAN IP, a
Cloudflare Tunnel hostname — and carries the only two things pairing needs, the
bearer and the certificate pin. The way it was entered was not: a person had to
read a 160-odd character credential off one screen and type or paste it into
another.

Discovery looked like the way around that (#525): ask Tailscale's API which
machines are on the tailnet, probe them, and skip the string. It needs a
tailnet OAuth client, a per-user setup outside Crosspond, and it only helps
people who already run Tailscale. It was closed in favour of a carrier that
works with every transport the string already supports.

A QR code is that carrier. It encodes exactly the string, adds no protocol and
no account, and one scan covers Tailscale, LAN and Tunnel hosts alike.

## Decision

1. **The payload does not change.** The QR encodes the same
   `crosspond-sync://…` string `GetDirectSync` already answers and
   `<data dir>/direct/pairing.txt` already holds. Both sides keep using
   `zeron_sync::direct::Pairing` and `parse_pairing`, so a scanned code, a
   pasted string and a CLI argument cannot disagree.

2. **The host shows it on demand, from the same live state.** Settings →
   Devices gains **Show pairing QR code** under Direct sync. The code is
   built by the host process (`settings.direct_sync_qr`, `qrcode` with error
   correction M) from the engine's own `GetDirectSync` answer, not from the
   page's copy of the string: the page never re-derives the host, and the
   string is never written to a file or a log to make a code. It is drawn by
   the window's canvas (black on white, whatever the theme) and dropped when
   it is hidden or the visit ends.

3. **The secret is the string's secret.** A QR is a bearer credential in
   pictures: anyone who photographs the screen can pair. The existing
   mitigations stay the whole defence — display only when asked, the host's
   approval, and the pin check on pairing. A short-lived or single-use token
   is a separate question that applies equally to the string, and is not
   decided here.

4. **The phone scans with the camera, then uses the paste path.** The welcome
   page, Settings → Devices and the HostBook (Devices → Hosts) offer **Scan
   Pairing Code**, which opens `AVCaptureSession` with QR metadata output. A code is validated with the
   same `parse_pairing` before anything else happens; a `crosspond-sync://`
   code then opens the existing `DirectHostPairingController` filled in —
   probe, host approval and pin check happen exactly as a paste — while
   anything else is refused with the camera still up.

5. **Camera permission follows the platform's norms.** Access is requested
   with the scanner on screen (never at launch), the session runs only while
   the scanner is visible, denied or restricted access says what to change
   and offers Settings, a device with no camera says so, and the manual
   string stays one tap away in every one of those states.

## Consequences

- Pairing is one scan for every transport. No account, OAuth client or
  tailnet setup is a prerequisite.
- The desktop side is read-only: the QR is another way to show the string
  the engine already publishes, and no new pairing protocol exists.
- The camera usage string in `Info.plist` names scanning as well as photos,
  because the app now asks for the same permission for both.
- Headless hosts still have `direct/pairing.txt`; a QR in the CLI is not part
  of this change.

## Verification

- `apps/zgx/src/settings.rs` unit test: a real pairing string becomes a
  square, uniformly wide module matrix with its three finder patterns.
- `apps/zgx/ui/tests/settings_direct_sync.test.luau`: no QR is asked for or
  drawn until **Show pairing QR code** is clicked; hiding removes it.
- `apps/ios/ZeronTests/DirectHostTests.swift`: only a parseable
  `crosspond-sync://` code is accepted.
- `apps/ios/ZeronUITests/SessionFlowTests.swift`: Settings → Devices reaches
  the scanner, and its manual-entry fallback reaches the paste sheet.
