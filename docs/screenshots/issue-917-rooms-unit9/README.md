# Rooms Unit 9: old bot-only pane removed (issue #917)

Unit 9 removes the desktop's legacy bot-only right pane fallback (the old
`panel/bot_info.luau` `Pane`, its fixtures and tests). The visual replacement is
the room panel already introduced in Unit 7: every explicit room, including a
bot's own chat after boot migration, opens the same participant/work panel;
bot configuration stays on the bot home (Settings view) and Settings → Bots.

No new visual layout was designed in Unit 9, so the before/after captures of
the surface change are the Unit 7 pair, kept under
`docs/screenshots/issue-917-rooms-desktop/`:

- Before — old bot-only pane: `bot_pane_fixture-room-panel-before.png`
- After — room panel (participants, invite/leave/kick, room work):
  `room_pane_fixture-room-panel-after.png`

The UI checks for the retained/removed surfaces were run with:

```sh
ZGX_UI_JOBS=6 scripts/ci/test-zgx.sh ui
# and the room panel tests:
cd apps/zgx && zgx test ui "room panel: invite, leave and kick work"
cd apps/zgx && zgx test ui "a room row opens the room and the room panel"
```
