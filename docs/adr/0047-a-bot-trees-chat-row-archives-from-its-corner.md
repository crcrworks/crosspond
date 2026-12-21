# 0047 — A bot tree's chat row archives from its corner, as any chat row does

- Status: accepted
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — bot tree chat rows no longer exist; room rows archive from their corner.
- Date: 2026-12-03
- Issue: #223
- Builds on: [ADR 0044](0044-the-sidebars-tree-sits-on-one-grid-and-plus-opens-the-empty-chat.md)
  (the tree's rows), [ADR 0046](0046-a-rows-marks-end-at-its-trailing-inset-and-the-corner-is-held.md)
  (the held corner slot)

## Context

`ds/session_row`'s session rows — the person's chats in the sidebar, and a
side chat in the panel — keep their state in a 16-point corner at the line's
trailing inset, and under the pointer that corner becomes the row's archive
(`SessionRow.Corner`). A bot's additional chats, drawn under the bot's row by
`ds/bot_row`'s `BotBranch`, wore the same 16-point slot for their state (ADR
0046) but offered nothing under the pointer: archiving one of them meant
opening the sidebar's context menu, or opening the chat and using ⌘⇧A. The
Chat section's rows have offered their archive at the row's end since the
sidebar did, and a bot's chats read as the same kind of row beside them.

## Decision

1. **A bot tree's chat row offers its archive in its corner, under the
   pointer.** It is the same corner `SessionRow.Corner` builds for a session
   row: the row's state at rest, the archive's icon under the pointer, its
   slot held at 16 points either way, so the spinner and the unread count
   beside it move for neither (ADR 0046). The button is
   `SessionRow.corner_button("ds.sidebar.archive", "archive-minimalistic")` —
   the Chat section's own: one key, one icon, one tooltip.

2. **It archives through the shell's own path, told the chat's id.** The bot's
   branch hands the row `on_archive`, which the sidebar passes the function it
   already gives its session rows (`screens/shell/sidebar.luau` `M.archive`).
   That path moves the person off the chat first when it is the one open
   (`route.new_chat()`), then writes the archive; the row leaves the bot's tree
   as the engine's chat list drops it, and the chat is found on the Archived
   shelf and in Settings → Archived, where archived plain chats are.

3. **Only a chat row archives, not the bot's own row.** The bot's row is its
   main conversation (ADR 0045) — an identity, not a row of a chat that can be
   put away from the tree; its corner stays its state's ring, and archiving the
   bot's mail or conversation remains the bot's own concern.

## Consequences

- `ds/bot_row`'s `BranchProps` gains `on_archive`, passed through
  `ds/sidebar`'s bot section from the props the shell already gives the
  sidebar. A bot's chat row now carries `SessionRow.Corner` instead of a bare
  state presence, so its state's name is heard in the row as on a session row.
- `ui/tests/bot_tree.test.luau` pins the corner's trailing inset against a
  Chat-section row's, the held 16-point state slot and the unmoved unread count
  as the archive comes, the archive's call and the row's disappearance, the
  selection moving off a chat archived while it is open, and the chat being
  listed in Settings → Archived afterwards. `ui/shell_fixture.luau` needs no
  new command: `fixture.bot_chats` and `fixture.umi_chat_working` already give
  the tree a chat at rest and at work, and its `archive` stub moves the chat to
  the archived list as the host does.

## Alternatives

- **A menu-only archive, as before.** It works, but a person who has used the
  Chat section hunts for a button that is not there, and the bot tree's rows
  read as a different kind of row from the ones beside them.
- **A second button beside the corner.** The row is already dense — a bot's
  name, handle, state, unread count and `+`; the corner is the established
  place for a row's one action, and a second control would move the state as
  the pointer came and went.
- **Archive the bot's own row too, on hover.** Archiving a bot is a different
  act from archiving one of its chats (it takes its mail and conversation with
  it), and the row is already the bot's conversation opened: it keeps ADR
  0046's corner.
