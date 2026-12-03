# 0048 — Every row of the bots tree opens a menu, and a chat's is the Chat section's

- Status: accepted
- Date: 2026-12-03
- Issue: #224
- Builds on: [0044](0044-the-sidebars-tree-sits-on-one-grid-and-plus-opens-the-empty-chat.md)
  (the tree's rows), [0045](0045-a-bots-main-conversation-is-its-row-not-a-row-under-it.md)
  (a bot's row is its main conversation), [0047](0047-a-bot-trees-chat-row-archives-from-its-corner.md)
  (the chat row's corner)

## Context

The Chat section's rows have opened their menu on a secondary click since the
sidebar did (`ds/session_row` in `ds/sidebar`): Rename, Pin, Copy ▸, Move to ▸,
Archive and Delete…, made by `screens/shell/sidebar.luau`'s `menu_of` by the
session's id, so the row, the panel's side-chat rows and the tabs are one menu.
The bots tree below it (`ds/bot_row`'s `BotBranch`) had no menu at all: a chat
under a bot was archived from its corner (ADR 0047) or by opening it and using
⌘⇧A, and the bot's own row offered nothing but its click, its `+` and its
settings' fields. A person who right-clicked a row in the tree got no answer,
though the rows beside it in the Chat section did.

A copy of the Chat section's menu for the tree was the obvious-looking way and
the wrong one: the entries act through `M.rename`, `M.archive`, `M.pin` and the
delete dialog, and a copy drifts the first time one of those changes.

## Decision

1. **A chat's row in the bots tree opens the Chat section's own menu, by its
   id.** `ds/bot_row`'s `BranchProps` gains `menu`, which `ds/sidebar` fills
   with the `props.menu` the shell already gives its session rows, and the chat
   row wraps its body in `ds/context_menu` with that menu — the same code path
   as the Chat section's row, not a second menu that looks like it. Every entry
   is the session's: Rename (its row's inline rename where the list shows it,
   the dialog otherwise), Pin, Copy ▸, Move to ▸, Archive and Delete…, plus the
   plugins' items. An archived chat leaves the tree because the engine's chat
   list drops it, exactly as from its corner (ADR 0047).

2. **The bot's own row opens the subset of that menu that means something for
   a bot.** `BranchProps` gains `menu_bot`, filled by the shell's `bot_menu`:
   - **Rename…**, the bot's own name — the same `RenameBot` its settings'
     name field calls, in a dialog of its own (`shell.sidebar.bot.rename_title`),
     because a bot's row is not a chat the list's inline rename can hold.
   - **Copy ▸**, of the bot's main conversation — the row is that conversation
     (ADR 0045), so it takes the session menu's `copies_menu` for it.
   - **Stop waiting** and **Stop delegated**, when the main conversation is
     waiting on a process or on a subagent — the same entries, for the
     conversation the row stands for.
   - **Omitted, not disabled:** Pin, Move to and the sections (a bot's row has
     no place in the person's list or its sections), Archive and Delete (the
     app surfaces no archive or delete of a bot — the engine has
     `SetBotArchived`/`DeleteBot`, but archiving a bot takes its mail and
     conversation with it, and no UI path asks it). Copy's submenu is the session
     menu's own, so it names what that conversation offers and nothing else.

3. **The menus are `ds/context_menu`'s, on the row they are about.** They open
   at the pointer over the row that was right-clicked, close on Escape or a
   click away, and take nothing from the row's own states: the corner keeps its
   spinner and its unread count at rest and its archive under the pointer (ADRs
   0046, 0047), and a right click on a chat's row does not press its corner's
   button.

## Consequences

- `ds/bot_row` requires `ds/context_menu`; `BranchProps` gains `menu` and
  `menu_bot`; `ds/sidebar`'s `Props` gains `bot_menu` and passes `menu` and
  `menu_bot` down. `screens/shell/sidebar.luau` gains `bot_menu(b)` and
  `M.rename_bot(id, name)` with the bot rename dialog; the fixture's host
  answers `RenameBot` (`stub.rename_bot`), noting the call as the other stubs
  do.
- Locales gain `ds.bot_row.actions` ("Bot actions", the bot row menu's label)
  and `shell.sidebar.bot.rename_title` ("Rename bot"); the chat row reuses
  `ds.sidebar.session_actions`. A rename's failure uses the existing
  `panel.bot_info.name.failed` toast.
- `ui/tests/bot_context_menu.test.luau` pins: a tree chat's menu item for item
  (Rename, Pin, Copy, Move to, Archive, Delete…, and Copy's session marks), the
  menu opening at the pointer's row, Archive and Rename acting through the
  shell's own calls (`archive:…`, `rename:…`), the bot row's menu (Rename… and
  Copy, none of Pin/Move to/Archive/Delete), RenameBot's call and the row's new
  name, and Escape closing the menu with the row's corner archive still its
  own.

## Alternatives

- **A menu built in `ds/bot_row` for the tree.** Two menus with the same labels
  and different wiring: the tree's would miss a later entry (a plugin's item, a
  new archive guard) or act on a stale id. The tree's chat rows are the same
  session rows, so they take the same function.
- **The full session menu on the bot's row, with the inapplicable entries
  disabled.** Disabled entries explain themselves, but a bot row is not a
  session and has no list place, no sections and no archive/delete in the app:
  a menu of mostly dead entries reads as a bug rather than an explanation.
- **Pin the bot in the tree.** It could mean "keep this bot's row up", but the
  tree's order is the bots' own and the person's pin is a list state; inventing
  a second meaning for the same word in one sidebar invites confusion.
