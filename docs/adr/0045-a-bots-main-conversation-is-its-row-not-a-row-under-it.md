# 0045 — A bot's main conversation is the bot's row, not a row under it

- Status: superseded by [ADR 0074](0074-a-bots-row-opens-its-dashboard.md)'s
  Phase 3 (issue #425): the bot's row is the bot, its Dashboard is what a click
  opens, and every chat the person has with it — the old main conversation
  included — is a row under it. What survives from this decision is the grid
  and the row shapes, not the "main conversation is the row" rule.
- Date: 2026-12-03
- Issue: #220
- Revises: [ADR 0043](0043-the-sidebar-tree-is-chats-and-a-thread-is-never-a-row.md)
  decision 1 (the main conversation is a row of the tree), and
  [ADR 0044](0044-the-sidebars-tree-sits-on-one-grid-and-plus-opens-the-empty-chat.md)
  decision 3 (which empty chat `+` opens)

## Context

ADR 0043 gave a bot's tree its user-facing chats: rows under the bot for its
main conversation and for each chat made under it. The first of those is
redundant. The main conversation is what the bot's row opens when the person
clicks it (`OpenBotConversation`), so every bot drew its main chat twice — once
as the row they press and again as a child row carrying the same title, and
every bot therefore carried at least one row under it.

The person reads the tree as "this bot, and the extra conversations I started
with it": a bot they have not made a second chat with should be a row like a
project, not a row plus its default chat.

## Decision

1. **The main conversation is the bot's row.** Clicking the bot's row opens
   `Bot.conversationChatId`, as it did. The main conversation is never a row
   under any row of the tree.

2. **Only the additional chats hang under it.** The chats a `+` made (the rows
   whose `botChatKind` is `"chat"` and whose id is not the bot's conversation)
   are child rows, with everything they had: their own title, state, unread
   count, running-thread pill, click and wash while open.

3. **A bot with no additional chat is its row alone.** No branch, no line and
   no empty state under it — the same drawing ADR 0044 gave a bot with no chat
   this device knows, now also for a bot whose main conversation is here.

4. **`+` still opens an empty chat instead of making another, among the
   additional chats.** The main conversation is unaffected: an empty main chat
   is not what `+` opens, because `+` makes one more conversation under the row
   rather than reopening the row itself. A chat with a message counts as used,
   and the `making` guard from ADR 0044 is unchanged.

## Consequences

- `screens/shell/sidebar`'s `bots` computation reads the main conversation once
  for the row's own state, unread count and thread count, and puts only the
  other `"chat"` rows in `chats`; `ds/bot_row`'s `BotBranch` needed no layout
  change (the main chat was only ever the first child).
- `fixture.bot_chats` marks Umi's main conversation as having nothing said in
  it, so `+` is shown making an additional chat rather than opening it;
  `fixture.bot_tree_shapes` now has a bot whose only chat is its main
  conversation.
- `ui/tests/bot_tree.test` and `src/sidebar_selection_tests` read the bot's row
  where they read `#bot-chat-bot-umi` before.

## Alternatives

- **Keep the main chat as a child row and drop the row's click.** The bot's row
  is where the bot stands in the tree; making its own conversation reachable
  only through a child row loses the one-click open and leaves two rows for one
  conversation.
- **Draw the main chat as a child only when it has a message.** Which rows a
  bot has would then move with the conversation's history, and the row the
  person presses would still open the same chat the child does.
- **Make main chats openable from `+`.** `+` means "one more conversation"; the
  row already opens the main one, and ADR 0044's dedup is about the chats `+`
  can add.
