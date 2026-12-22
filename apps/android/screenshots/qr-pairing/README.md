# Android QR pairing screenshots (issue #978)

Captured on the API 33 emulator (`Pixel_6_Pro_API_33_2`, 1080×2400 at 420 dpi,
downscaled to 445×1000) with the debug APK:

- `before-welcome.png` / `after-welcome.png`: the signed-out welcome page,
  before and after adding "Scan pairing code".
- `before-hosts.png` / `after-hosts.png`: the host book, before and after
  adding "Scan pairing code" alongside paste and LAN discovery.
- `before-settings.png` / `after-settings.png`: Settings at the same scroll
  position, before and after the Hosts row copy mentions QR pairing.
- `scan-live.png`: the scanner with camera permission granted, showing the
  live preview and corner marks, with "Enter the Code Instead" always present.
- `scan-denied.png`: camera permission denied — the panel offers Open Settings
  and the manual paste fallback remains one tap away.
- `scan-prefilled.png`: a simulated valid scan (`--es route scan --es
  scan-code <pairing>`) handing the pairing string to the same paste sheet,
  prefilled for the person to confirm. Captured after the sheet was confirmed
  on screen via UI dump, so the image shows the filled "Pair with a string"
  dialog and its Pair button.
