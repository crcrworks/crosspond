# 0029 — Tasks are shown where the work is, and the pane is where they are read

- Status: accepted
- Date: 2026-11-30
- Issue: #117
- Superseded in part: the composer's strip of chips, by
  [ADR 0034](0034-the-composers-deck-lists-tasks-beside-the-threads.md) (issue
  #162)
- Builds on: 0022 (a task holds the threads), 0021 (a task's stage), 0016 (the
  bot's own pane), 0015 (a bot's threads are child chats)
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  what it touches is the task detail's read, which becomes the woven timeline of
  the implement and review threads (issue #242). The composer's chip strip this
  ADR recorded was already superseded by
  [0034](0034-the-composers-deck-lists-tasks-beside-the-threads.md).

## Context

ADR 0022 made a task a durable row: `ListTasks` answers with the units of work a
conversation holds, their status, their threads and — for a workflow task — the
stage it walks. Nothing in the app drew one. The composer could say what a
conversation *runs* (its Subagents tray, its background processes) and the bot's
pane could say what a bot *did* (its running threads, its archive), but not what
any of it was **for**. A person reading "Audit the parser's fuzz targets —
running" had to remember which request that thread belonged to, and a workflow
task's stage was visible only through the bot's own `workflow_state`.

Three temptations had to be refused. A **task store of the app's own** would be a
second ledger to keep true beside the engine's, which is exactly what ADR 0022
refused at the engine. A **task modal** would cover the conversation the task is
about, and this app reads in panes, not popups (ADR 0016). And a **task strip
that replaces the thread rows** would hide what is executing, which is the thing
people watch.

## Decision

**The task is a chip over the composer, and the threads doing it are chips beside
it.** The chips sit inside the composer's frame, above the deck and the pill
(`screens/chat/task_strip`), so the composer grows by their height and the
transcript's foot follows them — never a floating layer over what it would hide.
The task's chip is the filled one, with the pane's own state glyph, the title and
where it stands: the workflow's stage when it walks one, else its status word.
Its threads' chips are quiet ones — a dot, a name, and the word only when the
state is not simply working. Folded trays still float their own pill above the
composer, and `Jump to latest` still comes from the transcript: the three
coexist, and the width coordination that moves the tray pill aside for `Jump to
latest` is untouched.

**Only open work is a chip.** `done` and `cancelled` leave the strip (the chip is
an offer to look at what is owed, not a history) and stay in the ledger, the
pane's archive and the task's own detail.

**The bot's pane lists tasks above its threads.** In the `ops` view, a Tasks card
comes first: the active tasks newest first, each with its member threads nested
under it as the rows the Running card draws. A thread no task holds stays a row
of the Running card, so nothing that is executing disappears from the pane; the
Running card is the loose threads, the Tasks card is the grouped ones.

**The detail is a view of the pane, not a window.** A click on a chip or a task
row turns the bot's pane to `task:<id>`: the same surface, the same scroll, with
the same back arrow the settings view has. Which view a pane shows lives in
`screens/panel/bot_view`, keyed per conversation, **outside** the pane — so a
reload, a template swapped in, or the pane rebuilt finds it where it was, and so
the composer's chips can turn a pane to a task without the pane asking. A chip
clicked in a thread's lane sets it for that lane's chat as well as for the
conversation, because the pane is keyed by the chat it is beside.

**Reads are the engine's, and only on a change.** `sessions.tasks` is one
`ListTasks` call for a chat (`{ chatId }`, the app's connection naming no bot);
`ui/account/tasks` keeps the answer per conversation and reads it again when the
conversation's stamp moves — the stamp `ListBotThreads` is read at
(`account/bot_threads`), so a thread starting, working or settling reads both
once, and the conversation's last finished turn with it, so a task a bot moves at
a turn's end is read again with no row moving (errata, #124). There is no timer,
no second ledger, and no change to what a task or a thread does: the UI draws
rows the engine already keeps.

## Consequences

- "What is this for?" is answered above the input, at the moment the question is
  asked, without opening anything.
- A finished task is not noise on the composer, but it is not lost either: the
  pane's Tasks card keeps it out of the way and the ledger keeps it for 90 days.
- The pane's Tasks card and the composer's chips show the same rows from the same
  store, so they cannot disagree.
- A conversation whose host has no `sessions.tasks` (an older engine, a fixture)
  draws no chips rather than failing: the store swallows the refusal.
- The task detail is a read: it has no control of its own, because moving a task
  is the bot's call (`update_task`) or the person's through what the bot is told —
  not a switch in a pane.

## Errata (issue #124)

Three things this ADR said, or left unsaid, that the interface did not do:

- **A lane tab in front of the pane.** "A chip clicked in a thread's lane sets it
  for that lane's chat as well as for the conversation" is true of the view, and
  not enough: the panel draws a tab *over* the pane, so a chip clicked while a
  thread's lane is the active tab set a view nobody saw. The click now steps the
  panel off that tab (`screens/panel/state`: `activate(key, nil)`) for both keys
  the view is set on, as a click in the pane's own chat does; the bot's pane
  behind it is what shows.
- **A chip in a thread's lane is the conversation's.** A child chat answers
  `conversation_of` with its parent's conversation (from `sessions.now.children`
  when the child has no row of its own in `chats`), so a lane tab's composer
  carries the chips of the work it belongs to, as the conversation does.
- **An open task is not working.** `open` is a task written down and not begun:
  its chip draws the `queued` glyph (`ds/status`, `checklist`), still, rather
  than the working ring it had borrowed by falling through to `waiting`.
- **A task that moves alone.** A bot's `update_task` lands at a turn's end, and
  nothing else in the interface need move: the stamp the list is read at now
  carries the conversation's last finished turn as well as its row and its
  children's, so the chips follow a task that ends with no row moving.

## Errata (issue #130)

- **Any tab in front of the pane, not only a lane's.** The step-aside above was
  scoped to `side_chat`/`subagent` lane tabs, so a chip clicked while a browser's,
  a terminal's, the archive's or a plugin's tab was in front still set a view
  behind it and appeared to do nothing. A chip click now stands aside whatever
  tab is in front (`screens/panel/state`: `activate(key, nil)`, for both keys the
  view is set on) — one rule for every kind. The tab is stepped aside, not
  closed: it keeps its place and its state in the strip, a click away, and the
  pane the task is read in is what shows.
- **What makes the list read again is the stamp, not the store.** `task_ui`'s
  regression test for the turn half seeded the store directly, so it passed
  without the turn in the stamp. A test now moves only the conversation's last
  finished turn — no row's second, no thread's — and counts the `sessions.tasks`
  read the store makes: one with the turn in the stamp, none without it. The
  store's rows to the chips stay a test of their own.

## Errata (issue #162)

- **The chips are a tab of the composer's deck now, not a row of its frame.**
  The strip inside the composer's frame grew the input with every task and
  thread, competed with the trays' pill and `Jump to latest` at three depths,
  and could not nest a task's threads under it. The task rows, their nesting and
  the pane's Tasks card are unchanged; where the rows live is ADR 0034.
