# ADR 0014: The bot voice is a built-in layer, not a home file

- Status: Accepted
- Date: 2026-11-29
- Issue: #41

## Context

A Crosspond bot's friendly, short, person-facing style should be a property of
the platform, not of each bot's `BOTS.md`. Two failures follow from making it a
file: a person can delete or overwrite it (and then wonder why the bot became a
status report), and a fresh home, a re-created row or a copied home loses it.

Jaz settled the same question the same way: its bots' style comes from a
hardcoded identity prompt in the backend, not from the agent-facing files that
happen to sit in a workspace.

Crosspond already has the right layer. `crates/engine/src/bots.rs` assembles the
bot prompt from compiled-in constants (`BRIEF_DISCIPLINE`, `OTHER_BOTS`,
`zeron_proto::label_discipline`) plus the bot's home files, and `assemble()`
already branches on `main_conversation` (ADR 0006, ADR 0013): the bot's own
conversation is the one where it talks to the person, while a thread it spawned
is a worker whose result goes back to the bot.

## Decision

1. **`bots::VOICE` is a `pub const` in the binary**, inserted into the assembled
   prompt only when `main_conversation` is true. It is common to every bot, it
   ships with the engine, and nothing in a home can remove it.

2. **It is the base of two layers.** The voice says how the platform's bots
   speak; `BOTS.md` (`## Your instructions`) refines the persona on top of it.
   The order in the prompt follows the layering — voice first, instructions
   after — so a bot reading its own prompt sees the shared style as given and
   its file as the refinement. `BOTS.md` is never the mechanism for the shared
   style: a bot with no instructions (or an empty file, or a deleted one) still
   speaks like a Crosspond bot.

3. **The voice is person-facing only.** Thread prompts get none of it. A
   thread's reader is another bot, a diff or a log, and the terse engineering
   style is what serves that reader; the bot is the one that turns the thread's
   result into something a person wants to read.

4. **The text** adapts Jaz's core line, and keeps its two discipline points
   because they are what stops the style from being cosmetic: answer a quick
   question at once, make the thread's creation the first act of a work turn
   and say in one line what was started (issue #437: the acknowledgement follows
   the call, and a bot that cannot start the thread says so);
   during longer work, update at meaningful steps only, never narrating tool
   mechanics or retries.

5. **The gap with Jaz's mechanism is recorded, not papered over.** Jaz separates
   speaking from thinking at the tool level (`send_message` versus a private
   scratchpad). Crosspond has the distinction only as prompt guidance, in
   `## Answering` (what the person reads is the message; the rest is the bot's
   working page, which now says the split in the voice's terms as well). That is
   enough for the voice to land as guidance, but not the same guarantee; a real
   speaking/thinking mechanism is a follow-up, and the voice is not weakened
   because of it.

## Consequences

- Every bot, including one created later (the settings bot of #39) and one whose
  home a person has emptied, speaks the same way to the person.
- Editing `BOTS.md` changes what a bot *is* (its role, its projects, its
  preferences) and can sharpen or narrow its tone, but cannot make the platform
  style disappear.
- The style is now an engine change: retuning it is a code change in `bots.rs`
  plus an ADR-shaped note, not a support answer telling people to edit a file.
- A thread prompt has no voice section, so nothing about the worker's terse
  style changed for existing bots and their threads.
