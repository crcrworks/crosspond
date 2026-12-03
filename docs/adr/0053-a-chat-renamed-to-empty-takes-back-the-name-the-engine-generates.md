# 0053 — A chat renamed to empty takes back the name the engine generates

- Status: accepted
- Date: 2026-12-03
- Issue: #267
- Builds on: [0049](0049-an-additional-chat-of-a-bot-is-named-by-its-content.md)
  (a bot's additional chat is named by its content)

## Context

A chat's title is display metadata — the row's words, not its identity — and
it has been renameable for a while: a double click on a row in the sidebar
edits it in place, and the row's menu opens the same name in a field (the
dialog, for a chat that is not one of the list's rows, such as a chat under a
bot). The engine keeps it as one LWW field on the chat row (`title`), so a
rename lands on every device and survives restarts; bots, automations and
messages refer to the chat by id and are untouched by it.

What was missing is the way back. Both places that rename dropped an emptied
field on the floor (`if title ~= ""`), so a chat that had been named could not
be returned to no name at all. Chats a bot makes are auto-numbered ("Q&A 7",
"Tester 2"), and once a person has named one there was no way to see that
name again — the smallest case being a rename typed by mistake.

The empty name still has to mean something on the row. Two things can stand
behind a chat with no title of its own: the placeholder a bot's additional
chat is made with (its bot's name and its number, ADR 0049), and the app's own
word for an untitled chat ("New chat"), which the auto-titler then replaces
from the chat's content.

## Decision

1. **An emptied name is no name, not a name of nothing.** `RenameChat` with a
   blank title clears the person's name instead of writing an empty string
   onto the row. Whitespace alone is blank, so a field left with spaces is
   the same as one emptied.

2. **A bot's additional chat takes its generated placeholder back.** The
   engine writes the number that chat was made with — its own place among the
   bot's chats, counted from the bot's conversation as 1 — through
   `rename_chat_auto`, the same call `NewBotChat` names a chat with, so the
   formula lives in one helper rather than two. That number is recorded on the
   chat's row when the chat is made (`Chat.botChatNumber`: one past the highest
   number the bot's chats carry), because the place a chat has in a list cannot
   be recovered later: `createdAt` keeps milliseconds and a chat's id is a
   random UUID, so two rows made in the same instant have no order of their
   own, and a chat deleted since moves everyone after it. Taking the count the
   bot has now would put the newest chat's number on an older one, leaving two
   chats called "Ada 3"; numbering afresh from creation time would have the
   same defect at the millisecond tie. The recorded number is not the chat's
   identity — it is the words of a placeholder — but it is fixed, unique among
   the bot's chats, and what the chat was made with; a row written before
   numbers were recorded falls back to its place, conversation first, and that
   place is recorded as its number. The placeholder carries `titleAuto: true`,
   so the auto-titler may replace it once the chat has content, exactly as it
   may for a chat just made (ADR 0049).

3. **Every other chat is left with no title at all.** `clear_chat_title`
   writes `title` and `titleAuto` away as absent fields (a clocked LWW write
   of null, as a delete is). The row then reads as an untitled chat — the
   host's own word for one — and the auto-titler names it from its content on
   its next turn by the rule it applies to new chats. A bot's main
   conversation is that bot's row, never a row under it, so it is cleared
   like any other chat rather than named after its bot.

4. **The title stays display metadata.** A rename writes one field of the chat
   row and nothing else: the chat's id, its bot and its parent, its messages,
   its mentions and every bot or automation pointing at it are as they were.

5. **Both ways in send the empty name.** The row's field (↩ or leaving it)
   and the dialog send the trimmed value even when it is empty; the engine
   decides what no name means, so the two cannot drift.

## Consequences

- `RegistryDoc::clear_chat_title` (and `WorkspaceHost::clear_chat_title`) are
  new, as is `RegistryDoc::set_chat_bot_number` (the field `botChatNumber` on a
  bot's chat row); `Mutate::RenameChat` with a blank title no longer reaches
  `rename_chat`.
- A chat made before numbers were recorded has no number to take back: it
  keeps its place among the bot's chats (conversation first, then creation
  time), and that place is recorded as its number the first time it is needed.
- A plain chat renamed to empty reads "New chat" until its next turn names it
  from its content — the name the content titler generates for it, not the
  name it happened to have before the person's rename, which is gone with the
  rename that replaced it. Keeping both names would mean a second field and
  every display site (desktop, iOS, Android, mentions, agent-facing lists)
  resolving two of them; a title is one thing.
- Clients that refuse an empty name in their own UI keep doing so (the iOS and
  Android rename prompts); the engine's rule only applies to a blank title
  that reaches it.
- Tests: `crates/engine/tests/bots.rs` (a bot's chat takes its placeholder
  back — the number it was made with, even when the chats are made in the same
  instant, while a newer chat keeps its own — marked as one; a person's own
  chat ends untitled; the bot and the chat id stay put),
  `apps/zgx/ui/tests/bot_context_menu.test.luau` (the dialog's emptied field
  sends no name and the tree's row reads its bot and number), and
  `apps/zgx/src/shell_tests.rs` (the row's emptied field, in place).

## Alternatives

- **Ignore the empty name and keep the dialog's title.** Today's behaviour;
  it leaves no way back to the generated name, which is what the person
  clearing the field is asking for.
- **Store the person's name beside the engine's** (`title` always the
  engine's, a second field for the person's), so emptying the second restores
  the first. It is the most literal reading of "falls back to the
  auto-generated name", but it makes every reader of a chat's name resolve two
  fields — the desktop host, both mobile apps, chat mentions and the lists
  agents read — and a sync merge of two names has one more way to disagree
  with itself than one name does.
- **Re-derive the title from the first turn's prompt** when the person clears
  it. That is a title run (or a transcript read) inside a title mutation, and
  it still would not be the name that was on the row before.
