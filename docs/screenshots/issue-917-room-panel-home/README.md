# Existing room with a saved home page: room panel returns (issue #917 follow-up)

Offscreen `audit_shots` captures (2×, dark scheme, synthetic fixtures, no
engine or account) at 1200×900. The fixture
(`apps/zgx/ui/room_panel_home_fixture.luau`) is `shell_fixture.luau` with
`panel_sessions["chat:room-design"] = { tabs = {}, visited = {}, active = nil,
home = true }` pre-seeded: a room whose saved panel state still carries the
old `+` (new-tab home) page from before the room panel existed. The steps load
`fixture.rooms`, click "Design review" and open its right panel with
`fixture.open_panel`.

| Surface | Before | After |
| --- | --- | --- |
| Existing room "Design review" opened with persisted `home = true` | `room_panel_home_fixture-before.png` | `room_panel_home_fixture-after.png` |

- **Before** (`origin/main` `b3c400d8d`, `0a85b9b46`'s room panel plus #929):
  opening the panel shows the old new-tab home (Browser, File viewer,
  Terminal, Desktop, Side chat, Fork chat); there is no Participants card and
  no Invite a bot entry.
- **After**: the same room opens the room panel: `Room`, `Participants 2`,
  `+ Invite a bot`, Sora and Umi as members, and the room work card.

```sh
# after (this branch)
AUDIT_OUT=$PWD/docs/screenshots/issue-917-room-panel-home \
AUDIT_SHOTS='room_panel_home_fixture.luau@1200x900|!fixture.rooms|^#shell-sidebar >> role:button "Design review"|!fixture.open_panel|+300|~after' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

# before (detached worktree at b3c400d8d with the same room_panel_home_fixture.luau file)
AUDIT_OUT=/path/to/worktree/docs/screenshots/issue-917-room-panel-home \
AUDIT_SHOTS='room_panel_home_fixture.luau@1200x900|!fixture.rooms|^#shell-sidebar >> role:button "Design review"|!fixture.open_panel|+300|~before' \
  cargo test --manifest-path /path/to/base/apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The regression itself is covered by
`apps/zgx/ui/tests/room_sidebar.test.luau`:
`room panel: a persisted home=true from the old home page does not replace the room panel`.
