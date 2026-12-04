# 0057 — An agent may register a project, and the row says which chat did

Status: accepted (issue #304).
Relates to: [0004](0004-bots-live-in-folders-not-threads.md) (a bot's home),
[0012](0012-a-bot-conversation-runs-in-its-home.md) and
[0013](0013-a-bot-thread-runs-in-a-linked-project.md) (where work runs), the
agent gate in `crates/engine/src/rpc/agent_gate.rs`.

## Context

A person can ask a bot to set up their workspace — "make a bot for the pond
site, it lives in ~/Development/pond" — and the settings conversation can do
every part of that except the first: the folder is not a project yet, and
`createSpace` was not an op an agent could send. The bot had to answer "add it
in Crosspond first", which is exactly the click the conversation was supposed
to save. Issue #304 asks for that path to close end to end, and for the project
row to say where it came from.

The gate's rule (ADR-less, stated in `agent_gate.rs`) is that an agent changes
what its tools do — create, rename and archive chats — and never what a person
owns: `setChatConfig` (which raises a chat's access) and deletion are refused
because they change what exists or what an agent may reach, and a person
reading the sidebar cannot see that they happened.

Project registration is different in the three ways the rule cares about:

- **It adds one visible row and nothing else.** A project is a device+folder
  pair with no authority attached: it grants no folder, raises no access, moves
  no chat. Its only effect on agents is the link made in the same call, and
  that link is one project on one bot — the bot that was being set up.
- **It is reversible with the existing rows.** `deleteSpace` removes it (the
  person's call, unchanged); nothing else refers to it while it is new.
- **It can be attributed on the row itself.** The person's project list is
  where the doubt would appear ("who added ~/Development/pond?"), so the answer
  belongs there: `createdByChatId`, stamped by the engine from the calling
  chat, shown beside the project. Not a log line the person has to go looking
  for.

Refusing `deleteSpace`, `renameSpace`, `setSpaceIcon` and the Cloud
(`githubRepo`) form keeps the line where it was: an agent may add a folder this
machine already has, and may not remove, rename, re-picture, or reach GitHub.

## Decision

1. **`Mutate createSpace` is the one project op an agent may send.** The gate
   checks it and refuses, by name, what would reach past a folder: no calling
   chat (nothing to attribute the row to), a Cloud project (`githubRepo` set —
   it clones a repository, a reach the person makes), a `deviceId` that is not
   this engine (the folder must be checked where it lives, so the check is real
   on exactly this device), an empty or relative path, a path that is not an
   existing directory, a `spaceId` already used, and a folder that is already a
   project on that device. `deleteSpace` and the other space ops stay refused.
2. **Provenance is the engine's, never the caller's.** The gate writes
   `createdByChatId` from the calling chat into the params it forwards; a
   caller's own claim for that field is overwritten. The field rides the
   `Space` row (`crates/proto`, `crates/doc`, upserted whole like `name`), so
   every device reads it from the same row, and the person's own adds carry
   nothing — "no chat" is what "I added it" reads as.
3. **A bot's own conversation that registers a project is linked to it, and to
   nothing else.** `link_registered_project` adds that one `BotProject` to the
   registering bot's row, only when the calling chat is that bot's
   `conversationChatId`, only when the bot is not archived, and only when the
   link is not already there. `LinkBotProject`/`UnlinkBotProject` remain app
   calls: an agent still cannot link a bot to a project it did not just
   register, cannot link another bot, and cannot unlink.
4. **Making a bot takes a folder as well as a project.** `NewBot.projects`
   entries resolve as before (id, unique id prefix, exact name) and now also as
   an absolute path: the folder that is no project yet is registered with the
   settings conversation as provenance, then linked; a folder that is already a
   project is linked; a path that is no folder either is refused with the link
   call's words. This is what makes "make me a bot for ~/Development/pond" one
   request and no clicks.
5. **One tool says it:** `add_project {path}` (`crates/mcp`). It answers a
   folder that is already a project with that project (`alreadyRegistered:
   true`) rather than failing, so asking twice is harmless, and it offers the
   project's id back for `create_bot` or `create_chat`. `list_projects` now
   carries `createdByChatId` for rows an agent added.

## Consequences

- The settings conversation can complete a zero-click setup: register the
  folder, make the bot, link the project, greet the person — one conversation,
  no visit to Settings.
- The project list explains its own rows: a person reading `~/Development/pond`
  sees the chat that added it, and a bot added by mistake is deleted by the
  person, not the agent.
- The gate's rule now reads "add a folder, create/rename/archive chats" — a
  list that grows only where an addition is visible, reversible and
  attributable. Deletion, reconfiguration and Cloud remain out.
- **Not exercised here**: drawing `createdByChatId` as a label in the app's
  project header. The row carries it and `list_projects` returns it; the
  sidebar's provenance rendering is app work that #304's acceptance list does
  not ask for, and is noted in the PR rather than assumed done.
