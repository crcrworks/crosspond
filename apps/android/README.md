# Zeron for Android

A Jetpack Compose viewport onto the zeron mesh, built on the same Rust mobile
core as the iOS app (`crates/mobile`). **Rust decides what to paint and
where; Kotlin paints, scrolls and handles gestures.** The transcript's text
measurement, markdown layout, prefix-sum virtualization and display lists are
the exact code iOS runs — see [`docs/mobile-rewrite.md`](../../docs/mobile-rewrite.md).

The UI is Material 3 Expressive (`MaterialExpressiveTheme`, expressive motion,
flexible app bars, shape-morphing loading indicators, connected button groups,
segmented lists) themed with Zeron's own palette and Geist type.

## Build & run

Requires JDK 21, the Android SDK (platform 37, NDK 29.0.14206865), and Rust
with `cargo install cargo-ndk` and
`rustup target add aarch64-linux-android x86_64-linux-android`.

```sh
cd apps/android
./gradlew :app:installDebug
```

The `buildCore` task runs `scripts/android/build-core.sh`, which builds
`crates/mobile` for Android (`jniLibs`) and generates its Kotlin bindings into
`target/android-core/`. `-PzeronSkipCore` reuses the last build while
iterating on Kotlin; `ZERON_ANDROID_ABIS=arm64-v8a` builds one ABI.
`scripts/android/gen-icons.sh` rasterizes the shared tool/file SVG icons
(needs `rsvg-convert`). The Geist fonts are read straight from the iOS app's
`Fonts/` folder, so both platforms measure and draw the same bytes.

## Tests

JVM unit tests (`app/src/test`) run in CI as `:app:testDebugUnitTest` on every
Android workflow run:

```sh
cd apps/android
./gradlew :app:testDebugUnitTest
```

Instrumented Compose tests (`app/src/androidTest`) launch the app on an
emulator and smoke-test the home screen. Start an emulator (the AVD's ABI must
be in `ZERON_ANDROID_ABIS`; CI uses an `x86_64` image) and run:

```sh
cd apps/android
./gradlew :app:connectedDebugAndroidTest
```

The `android.yml` workflow runs both: unit tests in the `apk` job, and the
instrumented suite in the `instrumented` job on an `x86_64` emulator.

## Push notifications

Session notifications use Firebase Cloud Messaging on Android, through the
same edge rule and `/push-target` endpoint as iOS (`edge/src/push-notify.ts`,
`edge/src/registry-room.ts`). The categories are the same three as iOS:
**Run finished** (`done`), **Waiting on your input** (`input`), and **Run
failed** (`failed`). Tapping a notification opens its chat; the app stays
quiet while it is in front.

### Android build (optional Firebase config)

Push is dormant unless the build has Firebase configuration. Local and CI
builds without it still compile, install, and pass tests; Settings and
onboarding say notifications aren't set up in that build instead of asking
for permission.

To enable it:

1. In Firebase Console, create (or pick) a project and add an Android app with
   package name `sh.zeron.android` (use the package of the build variant you
   install; debug builds share it unless you add a suffix).
2. Download the app's `google-services.json` and put it at
   `apps/android/app/google-services.json` (gitignored), or point
   `ZERON_GOOGLE_SERVICES_JSON=/path/to/google-services.json` at it for CI.
3. Rebuild. Gradle bundles the file as `assets/firebase/google-services.json`
   and the app initializes Firebase from it at startup; no
   `com.google.gms.google-services` plugin is applied. Without the file the
   asset is absent and the push manager stays idle.

No service-account key goes into the app. The edge sends the notifications.

### Edge

Enable **Firebase Cloud Messaging API (V1)** in the Firebase project, create a
service account (Firebase Console → Project settings → Service accounts →
Generate new private key), and store its JSON as a Worker secret:

```sh
cd edge
npx wrangler secret put FCM_SERVICE_ACCOUNT_JSON   # paste the whole JSON key
```

The existing APNs secrets (`APNS_KEY_P8`, `APNS_KEY_ID`) stay for iOS. With
neither configured, notifications are decided and logged on
`/registry/:org/stats` (`pushTargets` carries each phone's `platform`, and
`pushLog` shows delivery results) rather than sent.

The app registers its FCM token with `POST /registry/:org/push-target` with
`platform: "android"` (the Rust client stamps its configured platform) and
removes it with `DELETE` when notifications are turned off or the client
signs out. Paired direct hosts and the offline demo don't register with an
edge (ADR 0039).

### On-device behaviour and testing

- On Android 13+ the first enable asks for `POST_NOTIFICATIONS`; Settings →
  Notifications has the master switch and the three per-kind switches, and
  reflects the system permission ("Turned off in Android Settings" opens the
  app's system settings).
- Onboarding's notifications step asks for permission only when the build is
  configured; otherwise it says push isn't set up in this build.
- Unit tests cover the FCM config parser, the token registration rule, and
  notification-intent routing:
  `./gradlew :app:testDebugUnitTest` (add `-PzeronSkipCore` once the core is
  built).
- Debug rig without Firebase: grant `POST_NOTIFICATIONS` on the emulator
  (`adb shell pm grant sh.zeron.android android.permission.POST_NOTIFICATIONS`),
  then launch with `--ez demo true --es push-demo chat-veil` (optionally
  `--es push-category input|failed`) to post a real session notification and
  check that tapping it opens that chat.

## Releases

`.github/workflows/android.yml` (run by `ci.yml`) builds a release APK and
Google Play App Bundle (`.aab`, arm64, the core at the `mobile-dist` profile)
whenever the app or the Rust core changes: pull requests that touch the app or
the mobile core (or carry the `ci:full` label) get it as workflow artifacts,
and pushes to `main` publish the APK to
`zeron.sh/releases/zeron-android-arm64.apk` — the website's Android download —
with a copy per build (`zeron-<version>-<build>-android-arm64.apk`) and `.sha256`s.

The version is the workspace's (`Cargo.toml`); the build number grows with each
run. Publishing needs the upload key in repository secrets
(`ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`,
`ANDROID_KEY_PASSWORD`) so each build installs over the last; without them the
APK is debug-signed and not published. Locally, `ZERON_ANDROID_KEYSTORE` (and
the three variables beside it) signs `assembleRelease` the same way.

### Google Play testing

Every Android workflow run also saves an `android-aab` artifact (bundle and
SHA-256 checksum, retained for 90 days). Builds from `main` or a manual run use
the release key; pull requests use a debug key and cannot upload to Play.
The APK and bundle share the same version code, `1000 + GITHUB_RUN_NUMBER`.
Start a **new run**, rather than rerunning an uploaded build, to get a new code.

For the first release, download `android-aab` from Actions and upload the `.aab`
in Play Console → Test and release → Testing → Open testing. Complete the app's
required declarations, signing setup, and review before opening the test.

To enable subsequent automatic uploads:

1. Enable the Google Play Android Developer API in a Google Cloud project.
2. Create a service account and grant it access to **Zeron only** in Play Console
   → Users and permissions, with app read access and permission to release to
   testing tracks (and, only when you intend to release to production, the
   production track). It does not need financial or account admin access.
3. Store its JSON key in the repository secret `GOOGLE_PLAY_SERVICE_ACCOUNT_JSON`.
4. Set repository variable `PLAY_UPLOAD_ENABLED=true`. Pushes to `main` that
   trigger the Android workflow will then upload the signed bundle to open testing
   (`beta`). `PLAY_TRACK=internal` selects internal testing instead.
5. The default `PLAY_RELEASE_STATUS=draft` leaves the uploaded release ready in
   Console. Once the app's initial setup/review is complete, set it to `completed`
   to roll future uploads out to testers, subject to Google's review.

For a manual build/upload, run **Android** on `main`, check `upload_play`, and
choose `beta` (open testing), `internal`, or `production`, plus `draft` or
`completed`. Manual runs leave the website download unchanged.

Production is opt-in and never the default: choose `production` in the manual
`play_track` input, or set the repository variable `PLAY_TRACK=production` for
pushes to `main` (the testing default stays `beta` when unset). The service
account still needs permission to release to production in Play Console. No
Play credentials or keystore material live in the repository; both come from
the `google-play` and `android-release` GitHub environments.

The Play upload job is serialized. Avoid editing a release in Console during
an upload. If Play rejects a release, the signed artifact remains downloadable
and the workflow reports the error. Missing credentials never fall back to a
debug-signed Play upload.

## Layout

```
core/        AppModel (owns CoreClient, republishes snapshots as flows),
             CredentialStore, Fonts + AndroidMeasurer (Minikin fallback
             measurement for glyphs Geist lacks)
design/      ZeronTheme (Material 3 Expressive), transcript palette
transcript/  TranscriptState (layout engine + viewport: anchoring, follow the
             tail), Transcript (virtualized rows over LayoutFrame), RowModel
             (canvas painter for Rust display lists, streaming veil, fades),
             Widgets (copy, disclosures, tool rail, shimmer, images…)
terminal/    TerminalView (a shell on the chat's host: paints the Rust
             emulator's frames, IME and hardware keys, scrollback fling,
             pinch to resize, selection), TerminalGlyphs (box drawing, blocks)
ui/          Sign-in and the welcome pages, sessions (a Material 3 bottom
             app bar with the New session FAB), session + composer,
             companions (subagents, side chats, terminals: chips above the
             composer and a sheet), subagent transcripts, terminal + key bar,
             new session (Cloud too), search, settings, and Cloud: Providers,
             an agent's accounts, Cloud, Billing, GitHub, Cloud projects.
             TabletShell: large screens (≥ 700dp wide) put the sessions
             sidebar beside the open session and its companions in an
             inspector column (iPad's split); Settings is a dialog there.
```

The core links C++ (`libc++_shared.so` ships beside it: `build-core.sh` passes
`--link-libcxx-shared` to cargo-ndk).

## Launch extras

Mirrors the iOS launch arguments:

```sh
adb shell am start -n sh.zeron.android/.MainActivity \
  --ez demo true --es route chat:chat-veil
```

| Extra | Effect |
| --- | --- |
| `--ez demo true` | Offline demo workspace (Rust `DemoHost`) |
| `--ez fast true` / `--ez longreply true` | Demo stream speed / reply length |
| `--ez big true` / `--ez huge true` | Demo transcripts with 120 / 600 turns |
| `--es route chat:<id>` / `new` / `search` / `settings` (`more`) / `archived` | Open a screen at launch (with nobody signed in, on the demo) |
| `--es route bot:<bot id>` / `bot-info:<bot id>:<chat id>` | Open a bot's Dashboard or Info screen (on the demo) |
| `--es route cloud` / `cloud:billing` / `cloud:repos` / `billing` / `providers[:cloud\|:<device id>]` / `accounts:cloud:<harness>` / `accounts:device:<id>:<harness>` / `new:cloud` / `welcome[:<step>]` | Cloud pages, a new session set to Cloud, the welcome pages |
| `--es route scan` / `pair` | The QR pairing scanner or the prefilled pairing sheet over the signed-out welcome page (debuggable builds, screenshots) |
| `--es scan-code <pairing>` | Behave as a QR code just read: validate the pairing string and hand it to the pairing sheet (debuggable builds) |
| `--ez cloud true` | Offer Cloud in the demo (its pages read the demo's Cloud) |
| `--es companion companions` / `terminal` / `side-chat:<id>` / `subagent:<tool id>` / `model-picker` | With `route chat:<id>`, open the companions sheet, a terminal, a side chat, a subagent or the model picker over it (`model-picker` also works with `route new`) |
| `--es companion tasks-tray` / `threads-tray` / `bot-info` | With `route chat:<bot chat id>`, open the bot chat's Tasks/Threads tray or its Bot Info sheet |
| `--ez terminal-demo true` | The opened terminal types a short script (screenshots) |
| `--ez signedout true` | Clear stored credentials |
| `--es wallpaper <path>` / `none` | Set (or clear) the wallpaper from a file the app can read, e.g. `adb push art.jpg /data/local/tmp/ && adb shell run-as sh.zeron.android cp /data/local/tmp/art.jpg files/` then `--es wallpaper /data/user/0/sh.zeron.android/files/art.jpg` |
| `--es wallpaper-effect <none\|dither\|ascii\|halftone\|scanlines>` | Wallpaper effect |
| `--es push-demo <chatId>` / `--es push-category done\|input\|failed` | Debug builds: post a session notification for that chat without FCM (screenshots / tap tests; needs notification permission) |
