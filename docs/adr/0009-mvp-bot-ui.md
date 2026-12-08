# ADR 0009: The bots and their threads live in the sidebar the person already has

- Status: Accepted (implemented: the bots' section and the right sidebar's
  archive; its strip above the composer is superseded by
  [ADR 0015](0015-bot-threads-ride-the-native-subagents-tray.md))
- Date: 2026-11-29
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  subbots are never a row here; role assignment lives in Settings (→ Bots, from
  its [2026-12-05 amendment](0046-subbots-are-bot-entities-that-act-in-threads.md#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365),
  issue #365), and the archive's rows name the subbot that ran each thread
  (issue #241).

## Context

Issue #8 asks for the MVP's interface on top of the bot layer: **one** left
sidebar holding both the bots and the person's sessions, a strip of a bot's
running children above its composer, and an archive of every child thread in
the right sidebar. It says two things that shape the answer:

> One sidebar contains both bots and threads; no separate bots surface exists.

> UI framework is zgx/Luau as forked. Do not redesign visuals — reuse
> zeron's design system components wherever possible.

The machinery was already there and deliberately split: a bot's child thread
is an ordinary chat carrying `botId` (ADR 0006), its history and state are
`BotThread` rows (`bot-threads.json`) read by `ListBotThreads`, and a bot's
conversation is an ordinary chat the sidebar's list already shows. Nothing
in the engine needed a new type for this issue.

Three questions had no answer in the code:

1. where the bots themselves are listed (nothing in the shell draws them
   beyond the `@` launcher, ADR 0007);
2. where a conversation's running children show, and where the settled ones
   go;
3. how the interface learns a thread's state — the engine publishes `chats`
   and `sessions` as watches, but `ListBotThreads` is a call, not a stream,
   and this UI does not poll (README, "Patterns": *No polling. Wait on the
   event*).

## Decision

1. **The bots are a section at the top of the one sidebar.** `ds.Sidebar`
   takes `bots` (a list, a state or a function) and draws it above its own
   rows: a heading (`Bots`, foldable, kept by the DS like its other folds)
   and one row per bot (`ds/bot_row`). A row is a session row's frame —
   the same leading slot, the same title, the same corner — with the bot's
   avatar placeholder in the slot (a wash from its id, as a person's), its
   name, its `@handle`, a badge of the state of its **conversation**, and,
   where the conversation has reported one, the context ring
   (`ds/context_usage`). A click opens that conversation: a bot is where its
   work is talked about, so its row *is* its way in — there is no second
   surface, no bots page, no dock. The rail (the collapsed island) shows
   none: a bot's row is its name, its state and its context, and an icon
   says none of the three.

   *(Amended, issue #22: a row is one line tall, as an activity row is, and
   its `@handle` rides beside the name rather than on a second line under
   it — the handle is usually the name lowercased, so the second line
   repeated what the first said and cost the row the height the person
   asked it not to take. `ds.SessionRow.Frame` takes `center`, so a bot's
   slot and words sit across its middle; a session's row keeps theirs at
   the top, where its second line grows.)*

   *(Amended, issue #59: the row carries no context ring. It stood in the
   row's corner, where a session's time stands, and read as noise there:
   the row is already its avatar, name, handle, state and running threads.
   Context shows on the surfaces built for it — the composer's ring and its
   card — and nowhere else in a bot's row.)*

   *(Amended, issue #104: the row lays its name and its `@handle` as one
   unit — the handle a small gap after the name, where the name ends — and
   only then does the row's free width open toward what trails it: the
   monitor glyph, the state badge, the running-thread pill and the corner.
   Before, the name's slot grew to the row's width and pushed the handle out
   against those indicators, so `• 1` or a badge moved the handle away from
   the name it belongs to. What trails the row keeps its own width; the
   identity gives way first, and its rule is explicit: the **name fades** as
   it overflows (its title, as a session row's does), the **handle keeps
   its whole text** (`shrink = 0`), and when even that no longer fits beside
   the trailing indicators the identity's box clips at its edge rather than
   drawing under them. A compact row is unchanged: its name alone, one
   line, no handle.)*

   *(Amended, issue #249: the state badge is gone. The row's corner draws the
   state as its glyph alone — the working ring, the done check, an asking
   dot — and the `+` is the row's last box in every state, so what trails
   the identity no longer changes the row's width with the turn: the
   running-thread pill, the unread count and the corner, in that order, the
   corner just inside the `+`. See ADR 0051.)*

2. **A bot's state is its conversation's, from the engine's own reading.**
   The row reads the chat row the sidebar already has (`status`,
   `context_tokens`, `context_window` of the open chat): working, waiting on
   what will wake it, asking, failed, or finished-and-unseen — never a
   timer's guess. A bot with no conversation yet, or one whose device is not
   this one, shows nothing it cannot know (its name and handle, and a
   monitor glyph saying it runs elsewhere), and its row does not offer a
   conversation it cannot open.

3. ~~**The strip above the composer shows only what is open, and it is the
   conversation's, not the bot's.**~~ **Superseded by
   [ADR 0015](0015-bot-threads-ride-the-native-subagents-tray.md):** a bot
   thread is an ordinary child chat of the conversation with
   `child_kind = subagent`, so zeron's native Subagents tray (the composer's
   pill and its rows) counts and lists it by construction, and the strip of
   Crosspond's own drew the same entity a second time. The strip is gone;
   what it showed — only open threads, a settled one leaving at once — is
   the native tray's own rule.

4. **The right sidebar keeps the archive.** A panel tab of its own kind
   (`bot_threads`, `screens/panel/bot_threads`) lists every thread the
   conversation's bot started — open ones and what came back, newest first,
   each with its state, the bot's name and when it last moved; a row opens
   the child's chat. It is offered by the panel's home once the conversation
   has threads at all (an archive with nothing in it is not a place), so the
   history stays one click from the conversation without a new window.

   *(Amended, issue #164: a bot's conversation shows the archive as its
   pane's own nested view, behind its All threads row, not as a tab —
   [ADR 0036](0036-the-archive-nests-in-the-bot-pane.md). The `bot_threads`
   tab kind itself stays.)*

5. **Threads are read on a change, not on a clock.** The engine has no
   `WatchBotThreads`; adding one is a separate change. Until then
   `apps/zgx/src/sessions.rs` answers a `sessions.bot_threads {chat}` action
   by calling `ListBotThreads`, and `ui/account/bot_threads` reads it once
   per **stamp** — a value built from the conversation's own row and its
   children's (a turn moving, a child starting to work or finishing). A
   stamp that has not moved asks nothing; the same stamp is not asked twice.
   So the archive (and the native tray's rows, ADR 0015) follow the engine's
   events through rows the shell already watches, and no timer exists for
   threads.

6. **The shell's own vocabulary is unchanged.** No new IPC surface: the one
   host action is the app's (`sessions.bot_threads`), and opening a bot's
   conversation reuses `OpenBotConversation` through
   `sessions.open_bot`. Both are the app's, not an agent's: nothing here is
   added to the agent token's allow-list.

   *(Amended, issue #24: a row also carries how many of its conversation's
   threads run now — its subagents and its working side chats, the same
   count an activity row's pill shows (`SessionRow.subagents`), fed from the
   conversation's chat row the shell already has. And a bot's conversation
   is **not** listed as a chat of its own: the bots' section is where a bot
   is, so the lists of chats (the grouped view, the Activity view, the
   pinned list's source) leave the conversations of the bots in
   `sessions.bots` out. A thread a bot started stays an ordinary chat — the
   composer's native subagents tray (ADR 0015) and the right sidebar's
   archive are what it appears in, and a person's own chats are untouched.)*

7. **Crosspond v2 keeps step.** `ds/sidebar`, `screens/chat/composer` and
   `screens/panel/init` are files v2 replaces, so v2's copies got the same
   change (the section, and the archive's tab) and
   `templates/zeron-v2/.base.json` was re-recorded
   (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`).

## Consequences

- The acceptance conditions are structural rather than checked twice: there
  is one sidebar (the bots' rows are inside `ds.Sidebar`). The archive lists
  **every** thread of the conversation (`BotThreads.all`, settled or not) —
  what came back is the point of it — and the tray lists the open ones, so
  the two surfaces answer different questions and a thread in the tray is
  also in the archive (the tray's own rows are the shell's children list,
  ADR 0015).
- A bot's badge is as fresh as the chat list, which the shell already
  watches and the engine heartbeats — no polling artifact can show: a row
  reads nothing of its own.
- Context shows where it has a surface of its own: the composer's ring and
  its card, for the conversation **open in this window** (its row carries
  the numbers). *(Amended, issue #59: the bot's row wore the ring at first
  and no longer does — a call per row was never the point, and the ring
  read as noise in a row already dense with the bot's own facts.)*
- Reading threads costs one `ListBotThreads` per change of the conversation
  or its children — bounded by how often those rows move, not by a tick.
  A `WatchBotThreads` stream would be the natural follow-up, and the store
  is shaped so that swapping the read for a stream changes one module.
- Not in this change, deliberately: the visual design of the bots' section
  beyond reusing session rows (icons, colours, per-bot settings screens),
  creating/renaming/archiving a bot from the shell, follow-ups on an
  existing thread (the tray opens it; nothing continues it), and the workflow
  engine's surfaces.
