# 0052 — A collaboration thread stands in the bot pane's thread lists

- Status: accepted
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — the bot-only pane and collaboration thread rows are removed.
- Date: 2026-12-03
- Issue: #253
- Builds on: [ADR 0016](0016-a-bot-conversation-owns-the-right-sidebar.md)
  (the pane's Running list and its All threads archive),
  [ADR 0036](0036-a-collaboration-is-a-shared-thread-whose-runs-speak-as-a-member.md)
  (a collaboration is a chat of the host's conversation),
  [ADR 0043](0043-the-sidebar-tree-is-chats-and-a-thread-is-never-a-row.md)
  (a thread is execution, never a row of the sidebar's tree)

## Context

A collaboration thread (ADR 0036) is a chat of the host bot's conversation with
`ChildKind::Collaboration`, and a row in its own ledger (`ListCollaborations`)
beside the bot-thread ledger (`ListBotThreads`) the pane reads. The person who
started a collaboration therefore could not find it: the pane's Running card
and its All threads archive listed `ListBotThreads` alone, and the shell's
sessions list does not read the collaboration ledger either. The sidebar's tree
correctly keeps chats only (ADR 0043), so the pane is where a thread of either
kind belongs — and it showed one kind.

A closed collaboration is worse than unlisted: `CloseCollaboration` archives
its chat, and an archived child of a parent is `Place::Hidden` in the shell, so
the chat disappears from `children` too. Only the ledger still names it.

## Decision

1. **The pane reads both ledgers.** `account/bot_threads` keeps the
   collaboration rows of a conversation beside the bot-thread rows, each as the
   same row shape with `kind = "collaboration"` and `members` its bot count, and
   `of` merges the two by creation. The Running card, the All threads archive
   and the "All threads" count therefore show a collaboration without a second
   list of its own.

2. **The engine's list is read through the shell.** `sessions.collaborations
   {chat}` calls `ListCollaborations` once per chat and keeps the rows whose
   `hostChatId` is that chat (the method filters by the collaboration's own
   chat, not the host's), as unix seconds and the members' names — the shape the
   thread rows already have. It is read on the same stamp the thread read uses
   (`follow`), so a chat that does not move asks neither.

3. **A collaboration says what it is.** Its row carries the members' glyph and
   "N bots" where a thread names the bot that started it; its state is the
   chat's while it is open (`Working`, `Awaiting Input`), the breaker's when it
   is paused, `Open` at rest, and `Done` once closed. A closed one stays in the
   archive, and its row still opens the chat's lane: the chat is archived, not
   gone, and the transcript is the record of what the two bots did.

4. **The sidebar's tree is untouched.** A collaboration is still not a row
   there (ADR 0043); nothing outside the pane's thread lists changes.

## Consequences

- `ui/account/bot_threads.luau` gains `collaborations`, the merged `of`,
  `follow`'s second read and `seed_collaborations` (a fixture's rows);
  `ui/screens/panel/bot_info.luau` and `ui/screens/panel/bot_threads.luau` draw
  the marker and the `open` state; `src/sessions.rs` gains
  `sessions.collaborations`.
- `ui/locales/en.json` gains `ds.status.open` and
  `ds.chat.collaboration_members` (zh-Hans translated);
  `ui/tools/i18n.py` carries them into `ds/locale_en.luau`.
- `ui/bot_pane_fixture.luau` and `ui/panel_bot_threads_fixture.luau` seed an
  open three-bot collaboration and a closed one, so
  `ui/tests/collaboration_threads.test.luau` reads the marker, the Running
  card, the archive, and both ways into the chat.
- `ARCHITECTURE.md`'s collaboration section says where the thread is shown.

## Alternatives

- **Have `ListBotThreads` return collaborations.** Its rows are the
  bot-thread ledger's (`SpawnBotThread`, `ChildKind::Subagent`) with turn,
  harness and model, which a collaboration does not have; teaching one method
  two shapes would blur the ledgers the engine keeps apart.
- **Make the shell list collaboration chats as children.** They already are
  while open, but a closed one is archived and the pane would lose it; and the
  sidebar's tree would then have to decide about a row it must not have
  (ADR 0043).
- **A section of the pane for collaborations.** The pane's lists answer "what
  did this conversation start", and the person asking it does not care which
  ledger the row came from; a marker on the row says what it is.
