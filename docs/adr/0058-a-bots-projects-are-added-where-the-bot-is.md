# 0058 — A bot's projects are added where the bot is

Status: accepted (issue #305).

## Context

ADR 0013 put a bot's projects on its row — `Bot::projects`, each
`BotProject {spaceId, role?, linkedAt}` — pointing at the app's existing
projects, with `LinkBotProject` / `UnlinkBotProject` as the app's calls. What
it did not say is where a person makes a link. The only surface was
Settings → Devices → Projects, which lists folders, not bots: to let a bot work
in a folder, a person added the folder there, came back to the bot, and hoped
the two met. The bot's own settings pane — the per-bot surface (ADR 0016) that
already edits its name and its binding — had nothing about projects at all.

The two facts a link joins are one each: the bot's row says *which* projects,
the projects' list says what a project *is* (name, folder, device). A second
list in the pane would be a second truth; a folder-adding flow of its own would
be a second New project.

## Decision

The bot's own settings in the right sidebar carry a **Projects** group, between
the profile and the model: the projects linked to this bot (name and folder,
each with a way to let it go), a pick of the app's projects that are not linked
yet, and **New project…**.

Its writes are the ADR 0013 calls, from the app
(`sessions.link_bot_project` / `sessions.unlink_bot_project` in
`apps/zgx/src/sessions.rs`), and what it reads is the bot's row as `WatchBots`
streams it, joined to `sessions.projects` for the name and folder. The pane
keeps no project list of its own.

**New project…** opens the one new-project palette
(`screens/shell/add_project.luau`) with the bot in hand: the folder picked is
added to the app, and the project — made there, or found there already — is
linked to that bot instead of the window landing in a new chat. That mode lives
in the palette's state, is taken by the pick and let go with the flow, so the
same ⌘⇧N is the ordinary one again.

Settings → Devices → Projects is unchanged except that a project's row now
names the bots linked to it, so the link reads on both sides.

## Consequences

- The common case is one pass in one place: pick a bot, pick or add a folder,
  done. Settings → Devices → Projects stays for the folder-first view and for
  removing a folder from the app.
- The bot's row remains the one truth: a link written anywhere shows
  everywhere it is read (the pane, the projects list, the bot's prompt),
  because nothing caches it.
- A role — what the project is to the bot, in its own words — is written by the
  IPC and kept on the link, but this group does not edit it yet: the pane says
  which projects, and the role stays for the surfaces that speak it (the bot's
  prompt lists it).
- Adding a project from a bot links it; it does not start a chat, so no
  conversation is opened on the person's behalf.
