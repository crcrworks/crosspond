# Crosspond rename — visual evidence (issue #1026)

Before/after captures for the user-visible Zeron → Crosspond surfaces changed in
this batch. `before` is base commit `4fb8bd4b2`; `after` is the change commit on
this branch. Each pair uses the same viewport, theme and fixture.

## Landing (dark theme, static build)

- Desktop full page, `1440×900`, dark: [`landing-desktop-before.png`](landing-desktop-before.png) / [`landing-desktop-after.png`](landing-desktop-after.png)
- Mobile full page, `390×844`, dark (mobile layout): [`landing-mobile-before.png`](landing-mobile-before.png) / [`landing-mobile-after.png`](landing-mobile-after.png)
- Nav brand icon + wordmark, desktop dark: [`landing-nav-before.png`](landing-nav-before.png) / [`landing-nav-after.png`](landing-nav-after.png)
- Footer brand icon + wordmark, desktop dark: [`landing-footer-before.png`](landing-footer-before.png) / [`landing-footer-after.png`](landing-footer-after.png)
- Social preview image, `1200×630`: [`og-before.png`](og-before.png) / [`og-after.png`](og-after.png)

Captured with Playwright/Chrome from the built `dist/` served locally at
`http://127.0.0.1:8191/` (before worktree) and `:8192/` (after).

## Desktop updates panel / button (dark, 900×700 @2x)

- Offscreen `audit_shots` captures in
  [`docs/screenshots/crosspond-icon/`](../crosspond-icon/README.md):
  [`before.png`](../crosspond-icon/before.png) / [`after.png`](../crosspond-icon/after.png).
- Before: old grid mark on the agents' white tile and the button circle.
  After: full Crosspond violet app icon in the row and in the button circle.

## Onboarding demo (dark, 900×820 @2x)

- [`onboarding-before.png`](onboarding-before.png) / [`onboarding-after.png`](onboarding-after.png)
- Offscreen `audit_shots` captures of `apps/zgx/ui/demos/onboarding.luau`
  mounted by `apps/zgx/ui/crosspond_onboarding_capture_fixture.luau`:

```sh
AUDIT_OUT=/tmp/crosspond-onboarding-before AUDIT_SCALE=2 \
AUDIT_SHOTS='crosspond_onboarding_capture_fixture.luau@900x820' \
  cargo test --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```

Before: old Zeron grid mark, "Welcome to Zeron", and "Zeron finds…".
After: full Crosspond icon, "Welcome to Crosspond", and "Crosspond finds…".

## iOS app icon (asset-catalog output)

- [`ios-app-icon-before.png`](ios-app-icon-before.png) / [`ios-app-icon-after.png`](ios-app-icon-after.png)
- 1024×1024 iOS app icon renditions: `after` was captured from the branch's
  then-current `AppIcon.appiconset`; after merging current `main`, the same
  Crosspond icon is carried by the standalone `apps/ios/Zeron/AppIcon.icon`
  (main's #880 promotion removed the flattened appiconset). Xcode `actool`
  exited 0 on the new icon.

## Not capturable in this environment

- **iOS SignIn / CloudUI and the iOS home-screen display name:** no booted iOS
  Simulator or built iOS app bundle on this macOS host; only asset-catalog
  compilation (`actool` exit 0) and source-diff checks were possible. The visual
  change there is the `crosspond-icon` image (`crosspondIcon` API) replacing the
  tinted `zeron-logo` template image, plus "Welcome to Crosspond".
- **Android app label / launcher / in-app copy:** no Android emulator or
  assembled APK in this host; changes are `strings.xml`/Kotlin string literals
  and adaptive-icon resources, checked by source diff and icon generation.
- **Windows taskbar / Alt-Tab VERSIONINFO display:** no Windows desktop on this
  macOS host; verified structurally via `windres` compiling `zeron.rc` with the
  generated `crosspond-version.h` (exit 0, resource contains `Crosspond`,
  `zeron.exe`, version and fork notice) and the installer test assertions.
- **iOS/Android full application builds:** not run here; the landing, desktop,
  CLI, updater, UI and icon/resource checks listed in the implementation and
  fix reports passed.
