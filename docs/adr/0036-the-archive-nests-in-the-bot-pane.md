# ADR 0036: The archive nests in the bot's pane

- Status: Accepted
- Date: 2026-12-01
- Issue: #164

## Context

ADR 0016 gave a bot's conversation a pane of its own, with its running
threads, its automations and an **All threads** row, and kept the archive as a
panel **tab** the row opened (`state.open(k, "bot_threads")`). In the pane
that reads as a dead end: the tab has no header of its own, so the only way
back to the bot at work is to close the tab or open another surface — while
the pane's **Settings** (behind the gear) and a task's detail are nested views
with a back row at their top. The archive is the same kind of thing: a view of
the same bot, entered from its pane and left for it.

The back rows of those nested views were also half a control: the chevron is
an `IconButton` and the name beside it a separate text node, so only the arrow
took a click. A row that says "back" with a name next to it should answer a
click on the name too.

## Decision

1. **The archive is one more view of the pane, not a tab.** `panel/bot_view`
   keeps `"archive"` beside `"ops"`, `"settings"` and `"task:<id>"`, per
   conversation as the others are. The **All threads** row turns the pane to
   it (`BotView.ARCHIVE`); nothing opens a `bot_threads` tab from the pane any
   more, and the tab kind keeps working for what still opens it directly (a
   fixture, a command), so no schema or kind is removed.

2. **It is the same archive, only nested.** The pane draws
   `screens/panel/bot_threads` inside itself, under a back row: every thread
   the conversation's bot started, settled ones too, newest first, each with
   its state, the bot's name and when it last moved; a row still opens the
   child's chat as a tab of that conversation. The threads are read at the
   same stamp the pane and the archive tab use (`account/bot_threads.follow`),
   so the pane asks once for the same change.

3. **A nested view's back row is one control.** The chevron and the view's
   name are a single `role = "button"` row (as the settings pages' back links
   are, `screens/settings/add_agent`), so a click on either goes back, and
   Enter or Space on the focused row does too. Its arrow keeps the glyph and
   the quiet ink of the `IconButton` it replaces. The same row is the
   Settings view's and a task detail's: `#panel-bot-info-back`,
   `#panel-bot-info-task-back` and the archive's
   `#panel-bot-info-archive-back`, each with `-icon` and `-label` halves named
   for the scene and the tests.

4. **The visual language does not move.** No modal, popup or new chrome: the
   back row is the same chevron and caption at the same inset over the same
   list; the pane's views still swap in place, and the header, the gear and
   the tools above them are unchanged.

## Consequences

- The archive has a way out that is part of it: the back row returns to the
  bot at work in the same pane, whatever the pane was showing before the row
  was pressed (the row is only on the pane's own surface; a tab in front still
  covers the pane, and closing it finds the pane as it was).
- `BotInfo.Pane` no longer takes an `archive` callback: the pane owns the
  navigation, so a caller cannot route it back to a tab by accident. The two
  panel implementations (`screens/panel/init` and the v2 template's copy) drop
  the prop together, and v2's `.base.json` is re-recorded as ADR 0016's
  consequence requires.
- The `bot_threads` tab kind stays in `screens/panel/state` and in the panel's
  tab rendering: fixtures, commands and any tab opened before this change keep
  working. It is simply no longer what the All threads row opens.
- The whole-row back control is the pane's, not a new shared component: the
  settings pages' back link has its own shape (a hover ink change, a link-like
  measure) and the pane's has the nested rows' inset. If a third surface needs
  it, it can move to `ds` then.
