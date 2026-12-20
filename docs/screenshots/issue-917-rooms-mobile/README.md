# Rooms mobile UI (issue #917, Unit 8)

Before/after captures of the mobile surfaces changed by Unit 8. The phone home
is room-centric: the Bots section/tree is gone, room rows carry overlapping
participant avatars, the room header opens a participant sheet (invite,
leave/kick, profile), and bots have a profile/home plus a directory. Android
uses the same room/participant model through the shared Rust FFI and layout
rules (`crates/mobile`, `RoomRules` on both platforms).

## Before / after

| Surface | Before (`origin/main` b1a704acf) | After (this branch) |
| --- | --- | --- |
| iOS home: Bots tree → rooms only | `ios-home-before.png` | `ios-home-after.png` |
| iOS bot: Conversations dashboard → profile + rooms + start room | `ios-bot-profile-before.png` | `ios-bot-profile-after.png` |
| iOS bot directory (new screen) | — | `ios-bots-directory-after.png` |
| iOS room header: plain title → title + participant avatars | `ios-room-header-before.png` | `ios-room-header-after.png` |
| iOS participant sheet (new screen: participants, invite, work) | — | `ios-room-participants-after.png` |
| iOS new room: invite picker entry | `ios-new-room-before.png` | `ios-new-room-after.png` |
| iOS invite picker sheet (new surface) | — (no picker before) | `ios-invite-picker-after.png` |
| iOS search with a bot match (`hermes`) | `ios-search-before.png` | `ios-search-after.png` |
| iOS @-mention picker (all bots → room participants) | `ios-mentions-before.png` | `ios-mentions-after.png` |
| iOS Archived shelf: harness mark → participant avatar | `ios-archived-before.png` | `ios-archived-after.png` |
| Android room list: harness tiles → participant avatars | `android-room-list-before.png` | `android-room-list-after.png` |
| Android home | `android-home-before.png` | `android-home-after.png` |
| Android room header: plain title → title + participant avatars | `android-room-header-before.png` | `android-room-header-after.png` |
| Android participant sheet (new screen: participants, invite/kick, work) | — | `android-room-participants-after.png` |
| Android bot directory (new screen) | — | `android-bots-directory-after.png` |
| Android bot profile (new screen: profile, rooms, start room, work) | — | `android-bot-profile-after.png` |
| Android new room: invite picker entry | `android-new-room-before.png` | `android-new-room-after.png` |
| Android invite picker sheet (new surface) | — (no picker before) | `android-invite-picker-after.png` |
| Android search with a bot match (`hermes`) | `android-search-before.png` | `android-search-after.png` |
| Android Archived shelf: harness tile → participant avatar | `android-archived-before.png` | `android-archived-after.png` |
| Android sessions options menu: Bots entry | `android-options-menu-before.png` | `android-options-menu-after.png` |

The iOS options-menu popover (the `Bots` entry added to the ellipsis menu)
could not be captured in this environment: the installed Xcode has no
Simulator GUI for input automation and the XCTest runner paired zero test
sessions, so the popover cannot be opened from `simctl`. The entry itself is
`UIAction(title: "Bots")` in `SessionsViewController.optionsMenu()`, opens the
captured Bots directory, and the equivalent Android options menu is captured
before/after above. Likewise, the invite picker sheets are new surfaces with no
baseline counterpart, so their before column is the new-room screen without the
invite entry.

The before captures come from a throwaway worktree of `origin/main`
(`b1a704acf`) with the same offline demo data and launch routes. iOS captures
are iPhone 17 Pro (iOS 27 simulator, light appearance, 1206×2622); Android
captures are the Pixel 6 Pro API 33 emulator (1080×2340).

What changed on each screen:

- **Home/room list**: the Bots section and its bot → chat tree are removed;
  every top-level chat (including legacy bot-owned chats and old
  collaborations) is one room row. Room rows show overlapping wash avatars of
  up to three active participants instead of a harness tile.
- **Room header**: a top-level room's header shows its title and participant
  avatars. Tapping it opens the participant sheet. A room's transcript renders
  each `speaker_bot_id` turn as its own speaker card and folds room wake
  labels backstage (mobile Rust layout).
- **Participant sheet**: active participants with status (Member/Invited),
  description and handle; Invite a bot from live non-participants; Leave/Kick
  actions; tapping a participant opens its profile; the room's open tasks and
  running threads are listed underneath.
- **Bot directory**: live bots with avatar, name, description, device and room
  count, reachable from the sessions options menu, search matches and the new
  room invite picker.
- **Bot profile**: avatar, handle/binding/device, editable description, the
  rooms it takes part in, a `Start a room` CTA that creates a room with the
  bot invited, and its open tasks/automations/running threads. The old
  Conversations list and implicit `NewBotChat` creation are gone.
- **New room**: an invite-a-bot entry (iOS top-right, Android top-right icon)
  picks a bot from the directory (captured open) and invites it after the
  room's first send.
- **Search**: a query matching a bot (`hermes`) now carries a Bots section
  above room results on both platforms (before: room result only).
- **@-mention picker (iOS)**: an explicit/legacy room's `@` suggestions show
  only its active participants (Atlas + Veil on `chat-atlas-sweep`) plus files,
  not every live bot (before: Atlas, Hermes, Kepler, Veil).
- **Archived shelf**: archived rooms keep the participant avatar tile on both
  platforms (demo `chat-oklch` has Veil as a member); before it showed the
  harness mark.
- **Options menu (Android)**: `Bots` sits between Group by project and
  Archived; before the menu had no Bots entry.

## Capture routes

iOS simulator (`simctl launch ... -demo -fast`):

- home: no extra route
- bots: `-route bots`
- bot profile: `-route bot:bot-hermes`
- room header: `-route chat:chat-atlas-sweep`
- participant sheet: `-route chat:chat-atlas-sweep -room-participants`
- new room: `-route new`
- invite picker: `-route new -invite-picker`
- search with bot match: `-route search -search-query hermes`
- @-mention picker: `-route chat:chat-atlas-sweep -mention-query "@"`
- archived shelf: `-route archived`

The `-search-query`, `-mention-query`, `-invite-picker` and `-room-participants`
flags are DEBUG screenshot hooks (the same pattern as existing `-model-picker`
/ `-bot-tray-large`); the baseline captures used a temporary local patch of the
same hooks in the throwaway `origin/main` worktree so both sides show the same
state.

Android emulator (`am start ... --ez demo true --ez fast true`):

- home: no extra route
- bots: `--es route bots`
- bot profile: `--es route bot:bot-hermes`
- room header: `--es route chat:chat-atlas-sweep` (tap the header for the sheet)
- new room: `--es route new` (tap the top-right bot icon for the sheet)
- search: `--es route search` then type `hermes`
- archived: `--es route archived`
- options menu: tap the search bar's leading menu button (captured open)

## Verification

- `cargo test -p zeron-mobile --lib` (layout + FFI tests, including
  `a_room_transcript_speaks_each_bot_in_its_own_speaker_card` and room
  participant mapping)
- `cargo test -p zeron-client --test demo` (including
  `room_participants_survive_invite_leave_kick_and_create_room_in_demo`)
- `cargo test -p zeron-engine --test rooms_unit3
  free_invite_leave_decline_join_kick_and_audit_events`
- iOS: `xcodebuild ... build-for-testing` succeeded (the app and the
  `ZeronTests` target, including `RoomModelTests`, compile); running the
  simulator test bundle on this machine's simulator paired zero test sessions,
  so the captures were driven through the built app on the simulator instead.
- Android: `ZERON_ANDROID_ABIS=arm64-v8a ./gradlew :app:testDebugUnitTest` —
  `BUILD SUCCESSFUL` (including `RoomsTest`). The bare Gradle invocation needs
  the `x86_64-linux-android` Rust target present (default `ZERON_ANDROID_ABIS`
  builds arm64-v8a + x86_64); on a machine with only
  `aarch64-linux-android`, set `ZERON_ANDROID_ABIS=arm64-v8a` or pass
  `-PzeronSkipCore` with the core already built.
- Android: `ZERON_ANDROID_ABIS=arm64-v8a ./gradlew :app:assembleDebug` —
  `BUILD SUCCESSFUL` with the arm64 core; installed and exercised on the Pixel
  6 Pro API 33 emulator for the captures above (participant sheet, options
  menu, search and invite picker included).
