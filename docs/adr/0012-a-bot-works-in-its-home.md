# ADR 0012: A bot works in its home, and its threads share it

- Status: Accepted
- Date: 2026-11-29
- Issue: #19
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  a thread runs the subbot's home and skills; the `worker`'s home is the parent
  bot's, so an unconfigured bot behaves as it does now (issue #239).

## Context

ADR 0004 gave a bot a home directory of plain markdown on the device that runs
it (`{data}/bots/<botId>`, holding `BOTS.md` and `MEMORY.md`), and every
projectless chat — a bot's own conversation included — ran in its own dated
scratch folder (`~/.zeron/scratch/<date>-<id>`, `zeron_proto::projectless`).
Its child threads (ADR 0006) inherited that scratch cwd from the parent, so
each thread got a folder of its own too.

The v2 design (§3.6, 2026-11-29) collapses the desk/workspace distinction: the
home **is** the default working folder. A scratch cwd means what the bot makes
in a direct conversation lands in a dated folder nobody opens again — socially
invisible and, from the bot's side, forgotten, which contradicts the one
principle the home exists for ("anything not saved there is forgotten").

## Decision

1. **A bot's conversation runs in its home.** The chat row stores the cwd
   home-relative — `~/.zeron/bots/<botId>` — for the same reason a scratch
   folder is stored that way: the creating device cannot know the host's home.
   The host resolves it under **its own data dir** (`repos::resolve_chat_cwd`
   with the scratch root's parent, so a staging or isolated profile gets
   `{data}/bots/…`, never literally `~/.zeron`) and creates it when the run
   spawns, exactly like a scratch folder.

2. **Both creation paths carry it, and they agree.** `create_chat_hosted`
   (a client's `createChat`, `OpenBotConversation`'s chat, a child thread's
   chat) and `claim_chat` (a run that outran its `createChat`) check whether a
   bot row names the chat as its `conversationChatId` and, if so, use the home.
   The check is on the **conversation**, not on `botId` on the chat: a child
   thread carries the same `botId` (that is how it runs as the bot) and must not
   become a second creator of homes.

3. **A half-created pair is repaired, an old conversation is not migrated.**
   `CreateBot` may name a chat that already exists, or a chat may be made before
   the bot's row: `attach_conversation` moves such a chat to the home when it is
   still in a throwaway folder (a scratch folder, `~`, or no cwd) and has no
   turn in flight. A conversation that already has a folder of its own keeps it
   — no migration of staging-era data, no moving a checkout.

4. **Threads share the home; there is no `home/threads`.** A spawned thread
   without a project inherits the parent conversation's cwd (`SpawnBotThread`
   passes `parent.cwd`), which is now the home. Continuity — the next thread
   finding what the last one left — is worth more than collision risk, and repo
   work happens in a checkout anyway. A thread that *does* name a project keeps
   that project's checkout: the inheritance order is repo checkout > bot home.

5. **The home's structure is a convention, not a schema.** The engine owns only
   reserved names (`BOTS.md`, `MEMORY.md`, and later `skills/`, `mcp.json`); the
   rest of the home is the bot's own. To keep it from drifting across contexts,
   `MEMORY_TEMPLATE` gains a fixed first topic — `## This home` — where the bot
   writes how it has laid the home out and what each part is for, phrased as a
   convention (rewrite when the layout changes) rather than a schema. The prompt
   says the same thing in one line: the home is the folder it works in.

6. **Ordinary (non-bot) chats keep their scratch folder.** Nothing else about
   projectless chats changes: `~/.zeron/scratch/<date>-<id>`, created by the
   run, with `~` for hosts that do not create folders.

7. **The engine has to resolve the home everywhere a scratch folder is
   resolved.** `resolve_chat_cwd` (every run, warm start, terminal cwd, file
   search, workspace files) and `chat_image_folder` both took a
   home-relative cwd to mean "a scratch folder, else expand `~`". A bot home is
   home-relative too, but it belongs to the **host's data dir**, not to `~`:
   `expand_home` would point a staging bot at `~/.zeron/bots/…` (wrong tree,
   usually absent). So both resolve `~/.zeron/bots/<name>[/…]` under
   `{data}/bots`, and the image jail admits it by the rule it already had for a
   folder inside the data dir (it refuses a folder that *contains* the data dir
   or the home, not one below them) — with the exemption applied to the
   **canonical** folder and only strictly below `{data}/bots`. A cwd text test
   (`is_in_bot_home`) would be unsound there: `~/.zeron/bots/ada/../..` reads as
   a home and canonicalizes to the whole data dir, which would serve images from
   `orgs/…/uploads`.

## Consequences

- A bot's work survives by construction: its transcript, its memory and its
  files are all in the same place on the same device.
- The home is not synced; a bot that moves devices does not carry its files
  (unchanged from ADR 0004 — "the home lives on one machine").
- Two concurrent threads can write the same file in the home. Accepted: threads
  that need isolation name a project and get a checkout.
- `project_label`/`group_chats` read a bot home as a project ("No project" is
  only for scratch and `~`). That is the visible consequence of "the home is
  the working folder"; the sidebar shows the bot's home as its location. The
  shell's own presentation is not changed by this ADR.
