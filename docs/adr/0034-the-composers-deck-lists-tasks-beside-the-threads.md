# 0034 — The composer's deck lists tasks, in the pill beside the threads

- Status: accepted
- Date: 2026-12-02
- Issue: #162
- Revises: 0029 (tasks are shown where the work is)
- Builds on: 0015 (the composer's trays), 0022 (a task holds the threads), 0021
  (a task's stage), 0016 (the bot's own pane)

## Context

ADR 0029 put a conversation's tasks in the composer's **frame**: a row of chips
above the trays' pill, the task's chip first and one chip per thread after it
(`screens/chat/task_strip`, the composer's `work_strip`). It answered "what is
this for?" where the question is asked, and it did it by giving the composer's
own surface a second job — one that the composer is worse at than the thing it
was standing beside.

Four consequences showed up in use:

- **The frame grew with the conversation, not with the composer.** A chip row is
  laid out inside the composer's measure, so every task, and every thread under
  it, pushed the composer's frame taller and the transcript's foot with it: the
  input moved under the pointer because a bot started a thread.
- **It competed for the top it was in.** The trays' pill already floats over the
  composer, the folded one saying what waits, and `Jump to latest` already comes
  from the transcript to sit beside it; a third layer inside the frame made three
  places to look for "what is going on" at three different depths.
- **It could not say `Task → its threads`.** A row of chips is flat — the
  threads of a task read as siblings of the task, not as what is doing it — while
  the pane's own Tasks card (ADR 0029) nests them, so the same rows read two
  ways depending on where the person looked.
- **At 300 pixels it wrapped.** Two rows of chips in a narrow window is a frame
  twice as tall as the input it holds.

The composer's deck had already solved exactly this shape of problem for what a
conversation *runs*: one folded capsule per kind, a count while folded, rows in
a tray when opened, one open at a time (ADR 0015). Tasks are the other half of
the same sentence — the work being done, and what it is being done for — and
they belong in the same row.

## Decision

**A conversation's tasks are a tab of the composer's deck, and their row is the
pill over the composer.** `ui/ds/composer_dock` takes a `work` state of
`{ Work }` (`{ task, kind, where, threads }`, `ui/screens/chat/task_strip`
publishes it) and draws a **Tasks** tab: `work` in `Tray`, a pill of its own in
the row over the composer beside the threads' pill, saying its glyph, its name
and the tasks still owed, and behind
it one row per task with its state's glyph, its title and where it stands — its
workflow's stage when it walks one, else its status word — and, under each task,
one quiet indented row per open thread of it, which opens the child's chat as
the trays' rows do. The composer's frame is the deck and the pill again, as it
was before #117: `work_strip` is gone, and the deck's column is the trays.

**The tab is a tray, so it follows the trays' rules.** One tab open at a time,
a capsule that folds it, the count while folded, the same enter and exit motion,
and the same close-when-nothing-is-left effect: a task that ends with no row
moving folds the tab when it empties rather than leaving an empty deck open.

**Only open work is listed.** `done` and `cancelled` are not rows (0029,
unchanged): the tab is an offer to look at what is owed, not a history.

**What 0029 decided about the detail is unchanged.** A task's row opens the
bot's pane at `task:<id>`, keyed per conversation, behind the pane's back arrow;
a click stands aside whatever panel tab is in front (#130), and a click from a
thread's lane sets the view for that lane's chat too. The task's threads are
rows of the same tray as well as of the capture's, so nothing that runs
disappears from the deck: the threads' tray lists what executes, the Tasks tab
lists what it is for, and a thread under a task is in both.

**`Jump to latest` is still its own pill.** It comes from the transcript, not
from the composer, and the width coordination that moves the deck's pill aside
for it is untouched: the Tasks pill is one of the row's pills, so it moves with
them and never overlaps the jump.

**Folded, the row is pills — one surface a thing.** Each thing waiting floats as
its own glass pill with its glyph, its name and its count, and the name always
shows, even beside another: the row reads `Tasks` before `Threads`, the work and
then the threads carrying it out, and a tap opens that one. (One capsule holding
both glyphs read as shapes only, once two things waited: neither said what it
was until it was opened. The decision of 2026-12-01 put them apart, by name.)
The open deck keeps the order it had — `Threads`, then `Tasks`: folded is a list
of what waits, opened is the conversation's tabs.

**The reads are the ones 0029 chose.** `ui/account/tasks` and
`ui/account/bot_threads`, read once per change of the conversation's stamp (its
row, its children, its last finished turn), published as one computed the tab
follows: no timer, no second ledger, nothing added to what a task or a thread
does.

## Consequences

- The composer's height no longer depends on how many tasks a conversation
  holds: a bot starting a thread moves nothing under the pointer, and at 300
  pixels the pills are their names and counts, their rows inside the measure
  when opened.
- "What is this for?" and "what is running?" are answered in one row, one click
  apart, at the same depth over the composer.
- The Tasks tab and the pane's Tasks card show the same rows from the same
  store, nested the same way, so they cannot disagree about what a task holds.
- A host that lends the dock without a `work` state (an older fixture, a plugin's
  own composer) draws no Tasks capsule rather than an empty one; a conversation
  whose engine has no `sessions.tasks` publishes no rows and the capsule is not
  there.
- The catalog gains `ds.composer_dock.tasks` and loses `ds.task_chip.strip`, the
  word of the strip that no longer exists; the rest of `ds.task_chip` stays the
  rows' words.

## Errata

- The composer's task row is the dock's `work_row` (`#composer-task-<id>`) and a
  thread's the dock's `work_thread_row` (`#composer-task-thread-<chat>`), the ids
  the chips carried, so the tests that read a task's glyph read the row's.
- The folded row was one glass of capsules in this ADR's first version, the
  names dropped as soon as two things waited; the decision of 2026-12-01 made it
  a pill a thing, each saying its name and count (`#composer-pill-<tray>`), and
  put `Tasks` ahead of `Threads` there. The header's tabs keep their order.
