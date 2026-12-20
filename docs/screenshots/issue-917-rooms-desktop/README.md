# Rooms desktop UI (issue #917, Unit 7)

Offscreen `audit_shots` captures (2×, dark scheme, synthetic fixtures, no
engine or account) of the desktop surfaces changed by Unit 7:

| Surface | Before | After |
| --- | --- | --- |
| Sidebar: rooms instead of the Bots tree | `shell-sidebar-before.png` | `shell-sidebar-after.png` |
| Bots listing / directory | `shell-bot-directory-before.png` | `shell-bot-directory-after.png` |
| Bot home: profile, rooms, Start a room | `shell-bot-home-before.png` | `shell-bot-home-after.png` |
| Room panel: participants, invite/leave/kick, room work | `bot_pane_fixture-room-panel-before.png` | `room_pane_fixture-room-panel-after.png` |
| Bot settings → Profile: editable description | `shell-bot-settings-before.png` | `shell-bot-settings-after.png` |

Before captures come from `origin/main` (`95655f72f`/`98211dc3b` with the
same fixtures); after captures come from this branch. The before bot panel is
the old bot-only pane (`ui/bot_pane_fixture.luau`); the after room panel is the
new room pane (`ui/room_pane_fixture.luau`), both at 900×800. The sidebar and
bot home captures use `ui/shell_fixture.luau` at 1200×900.

```sh
AUDIT_OUT=docs/screenshots/issue-917-rooms-desktop \
AUDIT_SHOTS='shell@1200x900|!fixture.bot_chats|~sidebar-after,shell@1200x900|!fixture.rooms|^#sidebar-bots-entry|~bot-directory-after,shell@1200x900|!fixture.rooms|!fixture.bot_work|^#sidebar-bots-entry|^#bot-directory-row-umi|~bot-home-after,room_pane_fixture.luau@900x800|~room-panel-after,shell@1200x1000|!fixture.rooms|^#sidebar-bots-entry|^#bot-directory-row-umi|^#bot-dashboard-gear|^#panel-bot-info-group-profile|~bot-settings-after' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The before captures use the old fixtures and routes (`fixture.bot_chats`,
clicking the old sidebar Umi row, and `bot_pane_fixture.luau`):

```sh
AUDIT_OUT=docs/screenshots/issue-917-rooms-desktop \
AUDIT_SHOTS='shell@1200x900|!fixture.bot_chats|~sidebar-before,shell@1200x900|!fixture.bot_chats|~bot-directory-before,shell@1200x900|!fixture.bot_chats|!fixture.bot_work|^#shell-sidebar >> role:button "Umi"|~bot-home-before,bot_pane_fixture.luau@900x800|~room-panel-before,shell@1200x1000|!fixture.bot_chats|^#shell-sidebar >> role:button "Umi"|^#bot-dashboard-gear|^#panel-bot-info-group-profile|~bot-settings-before' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

What changed on each screen:

- **Sidebar**: the Bots tab and the bot tree (bot rows with their chats hanging
  underneath) are gone. Top-level chats, bot-owned ones included, are the one
  room list; each room row carries its active participants' avatars. Bots moved
  to a `Bots` directory entry row at the top.
- **Bot directory**: the new `/bots` screen lists live bots with their avatar,
  name, description, where they run and how many rooms they take part in; a row
  opens that bot's home.
- **Bot home**: the old owned-conversations list is replaced by a profile card
  (description, model binding, instructions/memory locations), a Rooms card
  listing every room the bot is an active participant of, and a `Start a room`
  CTA; the KPI overview's chat cell now counts/labels rooms.
- **Bot settings → Profile**: the bot's description/specialty is now a stored
  row field (Bot proto, CreateBot/NewBot, SetBotDescription, WatchBots/ListBots)
  and editable from the Profile group; the directory, room invitations and bot
  home read it.
- **Room panel**: an explicit room's right panel is the new room panel:
  participants with Invited/Member badges, Invite a bot (candidates not already
  in the room), Leave and Kick actions, opening a bot's home, and the room's
  work (open tasks and threads, plus All threads), keeping the browser,
  terminal, files and desktop actions.
