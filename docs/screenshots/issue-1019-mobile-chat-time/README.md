# Issue #1019 — remove time labels from mobile chat rows

Before/after captures from the branch (`02a1899c3`) and from the baseline commit
`4fb8bd4b2` built in a separate worktree. Demo fixtures on the iPhone 17 Pro
simulator (iOS 26.5, 1206×2622) and iPad Pro 13-inch (iOS 27, 2064×2752),
and on the `zeron-test-local` arm64 emulator (1080×2400 phone; 1600×2560 at
240 dpi tablet). Light/dark follows the simulator appearance / Android night mode.

Idle rows lose the trailing relative time; live status corners, unread/running
pills, and the asleep/woke state remain. Titles use the freed width and no
clipping or overlap appears in the after captures.

## Android — phone

| Surface | Before | After |
|---|---|---|
| Sessions light | ![before](before-android-sessions-light-phone.png) | ![after](after-android-sessions-light-phone.png) |
| Sessions dark | ![before](before-android-sessions-dark-phone.png) | ![after](after-android-sessions-dark-phone.png) |
| Archived light | ![before](before-android-archived-light-phone.png) | ![after](after-android-archived-light-phone.png) |
| Archived dark | ![before](before-android-archived-dark-phone.png) | ![after](after-android-archived-dark-phone.png) |
| Side chats light | ![before](before-android-sidechat-light-phone.png) | ![after](after-android-sidechat-light-phone.png) |
| Side chats dark | ![before](before-android-sidechat-dark-phone.png) | ![after](after-android-sidechat-dark-phone.png) |

## Android — tablet

| Surface | Before | After |
|---|---|---|
| Sessions light | ![before](before-android-sessions-light-tablet.png) | ![after](after-android-sessions-light-tablet.png) |
| Sessions dark | ![before](before-android-sessions-dark-tablet.png) | ![after](after-android-sessions-dark-tablet.png) |

## iOS — phone

| Surface | Before | After |
|---|---|---|
| Sessions (Bots + child rows) light | ![before](before-ios-sessions-light-phone.png) | ![after](after-ios-sessions-light-phone.png) |
| Sessions (Bots + child rows) dark | ![before](before-ios-sessions-dark-phone.png) | ![after](after-ios-sessions-dark-phone.png) |
| Activity light | ![before](before-ios-activity-light-phone.png) | ![after](after-ios-activity-light-phone.png) |
| Activity dark | ![before](before-ios-activity-dark-phone.png) | ![after](after-ios-activity-dark-phone.png) |
| Side chats light | ![before](before-ios-sidechat-light-phone.png) | ![after](after-ios-sidechat-light-phone.png) |
| Side chats dark | ![before](before-ios-sidechat-dark-phone.png) | ![after](after-ios-sidechat-dark-phone.png) |
| Bot Dashboard conversations light | ![before](before-ios-bot-dashboard-light-phone.png) | ![after](after-ios-bot-dashboard-light-phone.png) |
| Bot Dashboard conversations dark | ![before](before-ios-bot-dashboard-dark-phone.png) | ![after](after-ios-bot-dashboard-dark-phone.png) |

## iOS — tablet

| Surface | Before | After |
|---|---|---|
| Sessions (Bots + child rows) light | ![before](before-ios-sessions-light-tablet.png) | ![after](after-ios-sessions-light-tablet.png) |
| Sessions (Bots + child rows) dark | ![before](before-ios-sessions-dark-tablet.png) | ![after](after-ios-sessions-dark-tablet.png) |
| Activity light | ![before](before-ios-activity-light-tablet.png) | ![after](after-ios-activity-light-tablet.png) |
| Activity dark | ![before](before-ios-activity-dark-tablet.png) | ![after](after-ios-activity-dark-tablet.png) |
| Bot Dashboard conversations light | ![before](before-ios-bot-dashboard-light-tablet.png) | ![after](after-ios-bot-dashboard-light-tablet.png) |
| Bot Dashboard conversations dark | ![before](before-ios-bot-dashboard-dark-tablet.png) | ![after](after-ios-bot-dashboard-dark-tablet.png) |

