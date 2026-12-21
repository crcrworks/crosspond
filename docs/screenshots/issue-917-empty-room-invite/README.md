# Bot-less New chat room: participants panel and Invite (issue #917 follow-up)

Offscreen `audit_shots` captures (2×, dark scheme, synthetic fixtures, no
engine or account) at 1200×900 on `ui/shell_fixture.luau`, whose
`fixture.empty_room` puts a room made by New chat (zero bot participants, no
participant rows) on screen with its right panel open. Before comes from
`origin/main` (`0a85b9b46`) with the same fixture file; after comes from this
branch.

| Surface | Before | After |
| --- | --- | --- |
| Bot-less New chat room with its panel open | `shell-empty-room-before.png` | `shell-empty-room-after.png` |
| Invite a bot list in that room | — | `shell-invite-list-after.png` |
| After inviting Sora and talking in the room | — | `shell-invited-conversation-after.png` |

- **Before**: the panel falls back to its new-tab home (Browser, File viewer,
  Terminal, Desktop, Side chat, Fork chat). There is no Participants card and
  no Invite entry, so the room has no way to invite a bot.
- **After**: the same room shows the room panel: `Participants 0`, the
  `+ Invite a bot` row, the empty-participants line, and the room work card.
- **Invite list**: pressing `+ Invite a bot` lists the available bots (Sora,
  Umi, Wiki) with their descriptions.
- **After invite**: Sora appears as a `Member` participant of the room; the
  room's single transcript shows the person's `@Sora …` message and Sora's
  reply in the room, and the sidebar room row carries Sora's avatar.

```sh
# after (this branch)
AUDIT_OUT=$PWD/docs/screenshots/issue-917-empty-room-invite \
AUDIT_SHOTS='shell@1200x900|!fixture.empty_room|+300|~empty-room-after,shell@1200x900|!fixture.empty_room|+300|^#panel-room-invite|~invite-list-after,shell@1200x900|!fixture.empty_room_conversation|+300|~invited-conversation-after' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

# before (origin/main worktree with the same shell_fixture.luau)
AUDIT_OUT=/path/to/worktree/docs/screenshots/issue-917-empty-room-invite \
AUDIT_SHOTS='shell@1200x900|!fixture.empty_room|+300|~empty-room-before' \
  cargo test --manifest-path /path/to/base/apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The room panel's Invite candidates, invite-to-participant update and the
engine's invite-then-converse path are also covered by
`apps/zgx/ui/tests/room_sidebar.test.luau` and `crates/engine/tests/rooms.rs`
(`a_botless_room_takes_an_invite_and_converses_in_that_room`).
