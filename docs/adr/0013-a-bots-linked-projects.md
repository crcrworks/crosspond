# ADR 0013: A bot's linked projects, and a thread's workspace

- Status: Accepted
- Date: 2026-11-29
- Issue: #20

## Context

ADR 0012 settled the default half of design §3.6's inheritance chain: a bot's
conversation works in its home, and a thread it starts without a project shares
that home. The other half is the override — "a thread with a repository → that
checkout", the same shape as Jaz's *linked project workspaces* (project folders
linked to a bot, chosen as a child thread's cwd).

Crosspond already has the project machinery: a `Space` is a (device, folder)
pair with a checkout, a branch, `git` stamps, and the worktree/branch/diff
plumbing every chat of a project gets. What was missing is only the link (which
projects a bot may work in) and the choice at spawn (which one this thread
runs in).

## Decision

1. **The link is a small list on the bot's row.** `Bot::projects` holds
   `BotProject { spaceId, role?, linkedAt }`: the project's **id**, not its path
   (a folder may move on its device without the link changing) and never a
   second checkout model — a linked project *is* the app's existing project.
   The list is written whole (`set_bot_projects`, LWW), so two devices editing
   it at once end on one of their lists rather than on a merge neither chose;
   `Bot::projects` is empty on every row written before the field existed, which
   reads as "this bot works in its home".

2. **`role` is the bot's own one-line answer to "what is this project to me"**,
   listed in the prompt so the bot can choose where a piece of work belongs.
   Trimmed, flattened to one line, bounded (120 bytes), and optional — a project
   whose name says enough needs none.

3. **`LinkBotProject` / `UnlinkBotProject` are the IPC**, named with the rest of
   the `Bot*` surface, taking a project by id, unique id prefix, or exact name
   (the three spellings the app's other project calls take). They are **not** on
   the agent allow-list: a link widens where a bot's threads run, so it is the
   person's (the app's) call. A bot reads the list in its prompt instead. The
   refusals are by name: an unknown bot, an archived one, a project that is not
   here, one that fits several. Linking is idempotent — an already-linked
   project's `role` is updated in place, so a retried call and a changed role
   need no unlink first. A project on another device
   *links* like any other (the link is a row fact, and the project may move
   here later); whether a thread can run there is decided at spawn.

4. **`SpawnBotThread` takes an optional `project`** — one of the bot's linked
   projects. With it, the child chat is created *as a chat of that project*
   (`spaceId` = the project, `cwd` = its path), so the worktree, branch and diff
   machinery apply unchanged, and the thread works in that checkout instead of
   inheriting the parent's. Without it, nothing changes from ADR 0012: the child
   inherits **everything** its parent works in — the parent's `spaceId`, and the
   parent's cwd — which is the bot's home for a bot's conversation as usual. A
   parent that is itself a chat of a project (ADR 0012's `attach_conversation`
   keeps one that already had a folder) therefore hands its children that
   project, as it did before this ADR; dropping the `spaceId` while copying the
   cwd would make the child a projectless chat pointed at a checkout, without
   its own worktree and with the wrong workspace on its row. A project the bot is
   not linked to — or one whose row is gone — is refused **by name**, with a
   pointer to `LinkBotProject`; silently falling back to the home would run the
   work in the wrong folder, which is the one failure the caller could not see.
   A project whose folder is on another device is refused too: a thread runs
   where the bot (its parent conversation) runs.

5. **The row records the workspace.** `BotThread::workspace` is
   `BotThreadWorkspace { spaceId, name, path? }` — a snapshot, not a pointer:
   the project may be renamed, moved or unlinked, and what the thread did still
   happened where this says. The `path` is the folder the child chat's row
   carries — the project's checkout, from which the host materializes the
   thread's own worktree at drain time — so the record names the project's
   workspace rather than the parent's folder. `None` means it
   inherited a parent with no project of its own — the bot's home — and is what
   every row written before the field reads as. `ListBotThreads` therefore
   carries which workspace each thread ran in, so the person reading the strip
   or the archive sees it.

6. **The prompt lists the links, in the bot's own conversation only.** One line
   per project — name, role, folder — under `## Your projects`, with one
   sentence on how to use them (`create_thread` with `project`; code work wants
   a checkout, not the home). A thread is not the place work is handed out of,
   and it never names a project; instead a thread that *was* started in one is
   told so, in its own voice: "you were started in the project … (`…`): this is
   that checkout, not the home", so it does not assume it is in the home. A
   linked project whose row has disappeared costs its line (and a warning), not
   the prompt.

7. **Nothing about the checkout is new.** Branch creation, worktree
   materialization, diff grouping and the sidebar's project presentation all key
   off the child chat's `spaceId`, exactly as for a chat a person made in that
   project.

## Consequences

- A bot's threads can now be spread across the projects it is linked to, while
  its own conversation keeps working in the home. The inheritance chain is one
  line: a thread with a project runs in its checkout, one without runs in the
  bot's home.
- Because the child is a real chat of the project, its work shows up where all
  of that project's work shows up (sidebar grouping, diffs, the change-request
  machinery) without a separate path.
- A link points at a project, and a project lives on one device. A bot pinned to
  another device would have links it cannot use; the spawn says so rather than
  starting the work somewhere else.
- `SpawnBotThread` stays a shape the engine accepts, not a chat config: the
  caller names a *linked* project, and nothing here lets it pick a folder the
  bot was not given.
- No UI in this issue (the issue asks for IPC only): the app's affordance for
  linking and for choosing a thread's project follows separately, over these
  two methods and the row's `projects` list which `WatchBots` already carries.
