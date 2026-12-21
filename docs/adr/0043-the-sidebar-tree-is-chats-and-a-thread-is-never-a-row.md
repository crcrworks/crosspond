# 0043 — The sidebar's tree is chats; a thread is never a row

- Status: accepted
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — the desktop sidebar lists rooms, and the bot tree is gone.
- Date: 2026-12-03
- Issue: #211
- Revises: [ADR 0037](0037-a-bot-is-an-identity-a-chat-is-a-conversation-work.md)
  decision 6 (the sidebar's tree)

## Context

ADR 0037 split a bot's chats from its threads and drew both in the sidebar: a
bot's row carried its user-facing chats, and each chat's threads nested under
that chat. The first part is what the person asked for — one bot, several
conversations of it, each with its own transcript. The second part is not.

A thread is an execution context: a workroom for one brief, started by a chat,
whose result lands back in that chat. The person never browses threads as a
place of their own — they read the chat, or the chat's own lists (the
composer's Subagents tray, the right pane's All threads archive, tasks and
notifications). Drawing them as rows of the tree also misreads the model: they
are not the chats' *children* in any user-facing sense, so nesting them
suggested a relationship the person does not act on. In practice the tree grew
rows titled after each task ("MeguriWM 動作要件の調査", "…容量内訳調査"), which
cluttered the list of the chats that do matter.

## Decision

1. **The sidebar's bot tree shows bots and their user-facing chats only.** A
   bot's row carries its main conversation and any chat made under it (ADR
   0037); no thread is a row of the tree, neither under a chat nor beside it.
   The person's own session list keeps leaving bot-owned chats and threads out,
   as it did.

2. **Nothing about thread execution changes.** `SpawnBotThread`, the
   supervisor, the durable result turn, the child chat's row, the Subagents
   tray and the pane's archive all stay as ADR 0006/0009/0037 left them. This
   is a visibility change in the desktop sidebar.

3. **A thread's work is read where it was asked for.** The chat that started it
   shows it — the composer's Subagents tray while it runs, the pane's All
   threads archive afterwards — and its `[result for …]` turn lands in that
   chat. `SessionRow.is_bot_child_thread` stays as the classification the views
   that do list threads read.

4. **Chats keep their own affordances.** `+` on a bot's row still makes one more
   chat with `NewBotChat` and opens it; each chat row still opens that chat,
   reads as chosen while it is open, and adds a new sibling as it arrives.

## Consequences

- `ds/bot_row`'s `BotBranch` renders the bot's row and its chats; the thread row,
  its branch geometry and the `threads` field of a chat are gone.
- The shell's sidebar no longer groups a chat's children for the tree, and the
  `+`/chat click callbacks are the only ones a bot's row takes.
- `fixture.bot_chats` still seeds threads (as the engine has them) so the
  sidebar test can assert that no version of them draws.
- Mobile and the pane are untouched: they read the same `SessionRow` fields and
  list threads where they already did.

## Alternatives

- **Keep threads nested but collapsed.** Still rows of the tree, still clutter,
  and the nesting still claims a parent/child relation the person doesn't use.
- **A separate "Threads" section in the sidebar.** Threads are not a place the
  person navigates; the chat, the tray, the archive and tasks are.

## Revision (2026-12-03, issue #259)

Decision 4 said a new sibling appears as it arrives, and the tree drew a bot's
chats in the order the engine listed them: the order they were made. That put
the newest chat at the bottom of the branch, under everything the person had
already read past, while the newest chat is what they reach for.

A bot's chats now sort **newest first — by `lastActivity` (the chat row's
`updated`: its last message, else when it was made), the id as the tiebreak**
— the rule the phone's bot rows already settled for the same branch (ADR
0033's #227 revision). It is the Chats list's own rule, so no second ordering
rule exists, and it applies to the chats already in the branch, not only to
one made now: a chat that moves takes the top, the rows around it moving down.
The tree's last row — where its branch line ends — is read from the ordered
list, so the line still ends at the chat drawn last.
