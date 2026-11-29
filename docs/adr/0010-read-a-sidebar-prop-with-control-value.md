# ADR 0010: A sidebar prop is read through `control.value`, never looped as the prop

- Status: Accepted (implemented: `ds/sidebar`'s bots' section, v2's copy too)
- Date: 2026-11-29

## Context

Issue #17: the sidebar showed the bots' **section header** but no bot rows,
even though the engine streams both bots and the shell's data was right. The
section's header appears only when the list is non-empty (`ui.show(#list > 0)`),
so the list `ds.Sidebar` was given was right in length — the rows themselves
never drew.

The cause was the prop's **shape**, not its data. `screens/shell/sidebar`
passes `bots` as a `ui.computed`, which zgx hands the scripts as a **state
userdata**, and `ds.Sidebar`'s bots' section read it three ways:

```lua
if type(bots) == "function" then …             -- a function: called
elseif type(bots) == "table" and … then …      -- a state *table*: :get()
else return bots end                           -- everything else: as it is
```

A state userdata falls to the third branch, so `listed_bots()` returned the
userdata itself. Two things then differ:

- `ui.computed(listed_bots)` still gave the right **length**: zgx's `convert`
  unwraps a state userdata to its value, so `#bot_list:get() > 0` was true and
  the header drew with its count.
- Each row's `cur()` did `for _, now in listed_bots() do` on the raw userdata,
  which Luau refuses (`attempt to iterate over a State value`). The error
  aborted the row's build, and `ui.each` drew nothing for it.

The issue's own note ("the header IS visible, so the list is non-empty, but the
rows render nothing") is exactly this split: length right, iteration wrong.

## Decision

1. **The bots' list is read once, through the design system's own reader.** A
   prop that may be a value, a state or a function is `control.Live<T>`
   (README, "Props take functions"), and `control.value(p)` is how every ds
   component reads one. `ds/sidebar`'s bots' section now does
   `local v = control.value(bots)` and keeps `if type(v) == "table" then v else {}`.
   The rows then `for … in bot_list:get()` — the **computed's plain table** —
   rather than the prop, so nothing below reads the prop's shape at all.

2. **A prop's shape is normalised where it enters, not in each reader.** The
   `ui.each` list (`bot_list`) and each row's `cur()` both read the same
   normalised table, so a row can never disagree with the count the section
   shows. Should the shell later hand in a plain list, a `ui.state` table or a
   function, the same code path takes it.

3. **Crosspond v2 keeps step.** `ds/sidebar` is a file v2 replaces, so its copy
   got the same change and `templates/zeron-v2/.base.json` was re-recorded
   (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`).

## Consequences

- `apps/zgx/tests/bot_rows.rs` pins the behaviour on the shell's fixture
  (`ui/shell_fixture.luau`, whose `fixture.bots` / `fixture.new_bot` /
  `fixture.sora_<state>` commands stand in for `WatchBots` and a bot created
  while the app runs): with the old reader every row errors out exactly as
  issue #17 reported, so the test fails on the regression.
- A related shape (a `ui.computed` handed to a ds prop that branches on
  `type`) is the class of bug this ADR rules out for the sidebar: read through
  `control.value` first, and keep the derived values (a computed's table) for
  everything inside.
