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
| Android room list: harness tiles → participant avatars | `android-room-list-before.png` | `android-room-list-after.png` |
| Android home | `android-home-before.png` | `android-home-after.png` |
| Android room header: plain title → title + participant avatars | `android-room-header-before.png` | `android-room-header-after.png` |
| Android participant sheet (new screen: participants, invite/kick, work) | — | `android-room-participants-after.png` |
| Android bot directory (new screen) | — | `android-bots-directory-after.png` |
| Android bot profile (new screen: profile, rooms, start room, work) | — | `android-bot-profile-after.png` |
| Android new room: invite picker entry | `android-new-room-before.png` | `android-new-room-after.png` |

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
  picks a bot from the directory and invites it after the room's first send.

## Capture routes

iOS simulator (`simctl launch ... -demo -fast`):

- home: no extra route
- bots: `-route bots`
- bot profile: `-route bot:bot-hermes`
- room header: `-route chat:chat-atlas-sweep`
- participant sheet: `-route chat:chat-atlas-sweep -room-participants`
- new room: `-route new`

Android emulator (`am start ... --ez demo true --ez fast true`):

- home: no extra route
- bots: `--es route bots`
- bot profile: `--es route bot:bot-hermes`
- room header: `--es route chat:chat-atlas-sweep` (tap the header for the sheet)
- new room: `--es route new`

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
- Android: `./gradlew :app:testDebugUnitTest` (including `RoomsTest`) and
  `:app:assembleDebug` with the arm64 core, installed and exercised on the
  emulator for the captures above.
