# 0053 — Background work wears its own mark, not the working ring

- Status: accepted
- Date: 2026-12-03
- Issue: #233
- Builds on: [0051](0051-a-bot-rows-state-is-its-corner-glyph-alone.md) (the
  corner is the row's one state surface)
- Supersedes: [0034](0034-a-rows-ring-carries-its-count-and-a-chats-row-says-what-waits-unread.md)'s
  "the working ring carries its count"; amends the "waiting ring" in
  [0051](0051-a-bot-rows-state-is-its-corner-glyph-alone.md)

## Context

The sidebar said two different kinds of work with one mark. A chat's own turn
— the bot composing in the conversation with the person — drew the working
ring at its corner. Work cut out and running underneath it drew a second mark
of the same family: the count of running threads as a numeral inside another
working ring. And a chat whose turn had ended into *waiting* on those threads
drew working's ring in working's hue as well, so the state that means "the
work is out of my hands now" looked exactly like the state that means "I am
working", except in its tooltip.

A reader could not tell foreground work from background work by looking, and
a chat with three threads running showed two working rings side by side.

## Decision

1. **The working ring is foreground work's mark, and only that.** A chat's own
   turn keeps the ring, its hue and its run (unchanged). Connecting shares it:
   both are the conversation itself working.

2. **Background work has its own mark: a layered glyph, in the background's
   own hue.** `ds/status`' `waiting` kind now draws `status-underway` — a stack
   of layers, the "running underneath" mark — in `$zeron.status.background`
   (a cyan step: dark's 400, light's 600, its dot a step lighter as every
   status dot is), not working's ring and not working's hue. It is the mark
   wherever waiting is drawn: a chat row's corner, a bot row's corner, a bot
   child chat's, the conversation's header and composer, and a thread chip.

3. **The running-thread count is kept, beside that mark.** `ds/status`'s
   `RingCount` becomes `BackgroundCount`: the layered glyph with a tabular
   numeral after it, both in the background hue, one labelled indicator
   (`3 subagents running`). Past 99 it still says `99+`. It is no longer a
   ring, so a row that is waiting and running threads shows the one background
   mark and its count, never two working rings.

4. **The other states are untouched.** Input, approval, plan, done, failed,
   queued and woke keep their glyphs and hues; a queued job stays still in
   waiting's old grey (it has not begun). This issue is the
   working/waiting/background trio.

## Consequences

- `ds/status.luau` maps `waiting`'s hue to `background` and removes it from
  the ring branch; `SessionRow.state` reads `status.hue` so a state's box is
  the same hue as the glyph inside it (it had read the kind as a token name).
- A new icon (`ui/assets/icons/ui/status-underway.svg`, generated into
  `ds/icon_svgs.luau`) and two new theme tokens
  (`zeron.status.background`, `zeron.status.dot.background`) in both themes
  and `ds/tokens.luau`.
- The sidebar's thread count is a glyph plus numeral rather than a 16-point
  ring; a one-digit count is about 22 points wide, and the rows' trailing
  cluster already gives way before their identity.
- Tests: `apps/zgx/tests/bot_rows.rs` pins the count mark as an SVG with no
  shader under it and the numeral after the glyph, and pins a waiting bot's
  corner as a glyph with no ring; `apps/zgx/ui/tests/bot_tree.test.luau` pins
  the same in the sidebar's tree (working has no picture in its corner,
  waiting does, and the thread count is a picture plus its numeral).

## Alternatives

- **Keep the ring for background work and change only its hue.** A ring is
  the foreground's mark; two rings in two hues still read as two of one thing,
  and the count inside a ring is the shape this issue set out to separate.
- **Draw the count in a pill after a dot.** The dot-and-number pill was what
  ADR 0034 replaced: two marks for one fact. The layered mark carries both.
- **Give tasks a third mark.** A task's work is its threads, so the background
  count already covers it (the issue's note).
