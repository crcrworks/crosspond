# 0049 — An additional chat of a bot is named by its content, like any chat

- Status: accepted
- Date: 2026-12-03
- Issue: #225
- Builds on: [0037](0037-bots-are-identities-with-several-chats.md) (a bot's
  chats), [0045](0045-a-bots-main-conversation-is-its-row-not-a-row-under-it.md)
  (the bot's row is its main conversation)

## Context

`NewBotChat` (the `+` on a bot's row) named the chat it made `"{bot.name}
{nth}"` — "Settings 2" — when it made it. That name was written through the
same `RenameChat` a person uses, so every reader took it as settled: the chat
had a title, and the auto-titler only names a chat with no title. The
placeholder therefore stayed forever, while an ordinary chat made empty and
then used was named from its first turn's words. A bot's additional chat is an
ordinary chat in everything but its owner (ADR 0037), and its row in the
sidebar reads the chat's `title`; the difference was an accident of who wrote
the first name, not a decision.

Keeping the person's rename authoritative is the constraint: `RenameChat` is
also how a person names a chat, and the titler must never overwrite that. The
engine therefore has to tell "the engine made this name and may replace it"
apart from "a name is settled", without asking the UI to guess from the title's
shape each time.

## Decision

1. **`Chat.titleAuto` marks the engine's own placeholder.** It is an optional
   boolean on the chat row: `Some(true)` is a placeholder the titler may
   replace, `Some(false)` is a name that landed, and `None` is a row written
   before the flag existed (serde default, so the field is absent there). It is
   stored as `titleAuto` in the registry's schemaless chat row, so a rename and
   a placeholder write remain independent last writes.

2. **`NewBotChat` writes its placeholder through a marked call.**
   `RegistryDoc::rename_chat_auto` (and `WorkspaceHost::rename_chat_auto`) set
   `title` and `titleAuto: true`; `rename_chat`, which a person's
   `Mutate::RenameChat` and a landed title use, sets `title` and
   `titleAuto: false`. The placeholder is still the bot's name and the chat's
   number, so the tree reads as before until the first turn names it.

3. **The one titler decides, not a second naming path.**
   `crates/engine/src/titles.rs` treats a chat as waiting for a name when it
   has no title **or** `titleAuto` is `Some(true)`; the same `maybe_generate`
   that names ordinary chats then runs, with the same model choice, retries and
   fallback to the prompt's first words. A bot's additional chat takes exactly
   the ordinary path — there is no bot-specific titling copy.

4. **A placeholder from before the mark is still recognised.**
   Rows written by earlier versions carry no `titleAuto` (`None`). A bot's
   additional chat still wearing `"{bot.name} {digits}"` — and not the bot's
   main conversation — is read as waiting, so an existing "Settings 2" is
   named on its next turn without a migration. Once a name lands (the titler's
   or a person's) the row carries `Some(false)`, so even a rename that happens
   to look like the placeholder is settled from then on.

5. **A person's rename always wins.** `rename_chat` writes `Some(false)`, and
   the titler re-reads the row after its model call; a rename that lands while
   the generation is live leaves the chat named as the person chose.

## Consequences

- `Chat` gains `title_auto`; `RawChat`, the registry's chat seed and
  `upsert_chat` carry it; every `Chat` literal in the workspace sets it.
- `crates/engine/tests/bots.rs` pins the whole behaviour: the placeholder is
  marked, an empty chat keeps it, a first turn names the chat from the person's
  words (not the bot-identity preamble), a manual rename survives a later
  turn, and a pre-mark "Ada 7" is named too.
- A unit test in `titles.rs` pins the gating and the placeholder shape, and
  `apps/zgx/ui/tests/bot_tree.test.luau` pins that a bot chat's row reads the
  title the engine gave it (no UI-made "Umi 2").
- The first turn of every additional bot chat now spends one title generation
  (the cheapest model the harness offers, outside the project), as every
  ordinary chat's first turn already does. A title generation that fails falls
  back to the prompt's words after its retries, so the row still leaves the
  placeholder.

## Alternatives

- **Have the titler parse every title and rename anything shaped like a
  placeholder.** That would rename a person's deliberate "Settings 2", and a
  shape test alone cannot tell the bot's main conversation from an additional
  chat in every legacy row. The flag makes the intent explicit; the shape test
  is kept only for rows that predate it.
- **Name the chat in `NewBotChat` from the title argument, or make `+` ask for
  a name.** The issue's other requirement is that the first turn names it; a
  prompt on `+` is friction the ordinary chat does not have.
- **A second titler for bot chats.** Two copies of model choice, retries and
  the rename guard drift the first time one changes. The chat is the unit the
  titler names, and a bot's chat is a chat.
