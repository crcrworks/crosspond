# 0089 — A chat without a bot is a plain workspace session

- Status: Accepted (implemented: `zeron_proto::Chat::is_plain_session`,
- Amended by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — a plain chat is a zero-bot room, and all top-level chats share the room model.
  `zeron_proto::projectless::ChatCwd`, `repos::resolve_chat_cwd`, workspace
  view `SessionRow::is_plain_session`)
- Date: 2026-12-17
- Issue: [#747](https://github.com/crcrworks/crosspond/issues/747)
- Related: #19, #299, #305, #742, #743, #748

## Context

Crosspond grew bots on top of chats. A chat row with no `botId` already
existed — every row from before bots, and every chat a person starts without
picking a bot — but the code described it mainly by negation ("nobody's bot",
"the person's own"). That left two readings wrong:

- It could look like an unfinished or failed bot chat, especially when a bot
  feature (memory, threads, workflow writes) was quietly absent.
- The workspace foundation looked split between plain chats and bot chats,
  although both use the same `Space` rows, project grouping, folder resolution
  and chat-row projection.

The word "project" also names two layers: the sidebar's project grouping
(`Space`, a device + folder pair, clones/worktrees grouped by repository
identity) and `BotProject`, a bot row's link to one of those `Space` rows.
Neither is a separate checkout model.

## Decision

1. **`bot_id = None` is a plain workspace session, positively defined.** It
   uses only its workspace — a project `Space` folder, its own projectless
   scratch folder, or a legacy `~` — and its `ChatConfig` (harness, model,
   effort, options, sandbox, access, plan). It inherits **no** bot home,
   `BOTS.md`, `MEMORY.md` / `memory/`, identity, subbot or role, thread/task /
   automation / workflow ledger, bot MCP attachment, or bot mail/mention
   authority. A plain session is never implicitly attached to an existing bot,
   and does not read a bot's memory. Promoting a plain chat into a bot
   conversation is not implicit; a future path would copy or start a bot
   conversation rather than rewrite the row's owner.

2. **The workspace layer is shared; the bot is an overlay.** Plain sessions and
   bot chats share:
   - `Space` (device + folder), `spaceId` / `checkoutId`, repository identity
     grouping and the sidebar's project grouping;
   - folder selection, cwd classification and resolution
     (`projectless::ChatCwd` + `repos::resolve_chat_cwd`), and checkout
     resolution;
   - the basic chat-row projection: title, preview, unread/seen, status,
     sleep, archive, pins/sections (places), device and workspace metadata.

   The bot overlay owns only: `bot_id` / `bot_chat_kind` / `subbot_id`, the
   bot home and its cwd resolution (`~/.zeron/bots/<botId>`), bot prompt and
   memory/instructions loading and recovery, subbot/role resolution, the bot
   ledgers (threads, tasks, automations, workflows), bot mail/mentions, and
   `BotProject` links.

3. **`Space` vs `BotProject` is a layer distinction, not two project models.**
   "Project" in the sidebar and workspace views is a `Space` (or a group of
   `Space` rows sharing a repository identity). `BotProject` is only a link
   `{spaceId, role?, linkedAt}` on a `Bot` row pointing at one of those
   `Space` rows; it carries no path, branch, worktree or checkout of its own.
   A bot's home is not a project. A plain session's workspace is chosen through
   the same `Space` / projectless selection as before; it never becomes a
   `BotProject` link.

4. **Features a plain session does not have are stated, not silently absent.**
   Tools that belong to a bot are not offered in a plain session, and the
   surface says why and where they appear: `workflow_state` is offered in
   every chat and answers a plain chat with where a workflow lives instead of
   failing silently (issue #299), and `describe_tool` / the MCP instructions
   name each tool's context. Crosspond MCP delegation tools (`create_chat`,
   etc.) keep their ordinary behaviour there and never attach the chat to a
   bot.

5. **Compatibility is read-without-rewrite.** Rows with no `botId` (including
   pre-bot rows and rows with no `botChatKind`) decode as plain sessions with
   no migration. Deleting a project still cascades its chats; a dangling
   `spaceId` is still hidden by views and swept by the owning host only once
   the registry has synced, and older peers keep syncing the same fields
   (unknown bot fields are skipped on decode). Nothing changes for bot chats
   or for `BotProject` links whose target is gone: those still refuse by name
   rather than silently falling back to the home.

## Alternatives

- **Make every chat belong to a bot (bots-only)** — rejected: using a folder
  with just a model, without creating a bot, stays a first-class workflow.
- **Store bot chats in a separate workspace model** — rejected: it duplicates
  `Space`, project grouping, folder resolution, worktrees, diffs and the chat
  row projection that already work for both.
- **Silently attach a plain chat to a nearby bot** — rejected: it would change
  the chat's identity and memory behind the person's back.

## Consequences

- Classification reads one explicit predicate (`Chat::is_plain_session`, and
  `SessionRow::is_plain_session` for viewports) instead of re-deriving "no bot"
  from several fields; UI splits such as #748 can build on it.
- Plain sessions and bot chats resolve cwds through one shared classification
  (`ChatCwd`), keeping bot-home handling an explicit overlay case.
- The docs and row comments state the shared workspace contract and the two
  meanings of "project", so future bot features extend the overlay rather than
  forking the workspace base.
