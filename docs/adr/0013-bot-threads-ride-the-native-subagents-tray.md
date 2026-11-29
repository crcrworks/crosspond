# ADR 0013: A bot's threads are shown by zeron's native subagents tray, not a strip of their own

- Status: Accepted (implemented: the composer's child-thread strip is gone)
- Date: 2026-11-29
- Supersedes part of [ADR 0009](0009-mvp-bot-ui.md) (§3, and the strip's half
  of §7)

## Context

ADR 0009 §3 put a bot conversation's open child threads in a strip of
Crosspond's own over the composer (`ui/screens/chat/child_strip.luau`): a
chip per open thread, folded to one line, opening the child's chat.

The engine, meanwhile, makes every thread an **ordinary child chat** of the
bot's conversation with `child_kind = subagent`
(`crates/engine/src/rpc/bot_threads.rs`, ADR 0006). That is the same shape
zeron's native **Subagents** machinery counts: the composer's Running tray
takes the conversation's children the shell lists, the ones a chat started
through its tools (`lanes.tasks`), and draws the pill, the rows behind it,
what a child asks, and Stop. So a bot's running thread showed **twice** in
the same conversation, the custom strip and the native pill overlapping
(issue #23, with a screenshot).

The native display is the grown infrastructure — count badge, expandable
list, a row opening the child, approvals and questions propagated to the
parent, stop — while the strip showed titles and nothing else.

## Decision

1. **The strip is removed.** `ui/screens/chat/child_strip.luau` is gone, with
   its fixtures, its locale keys (`chat.child_strip.open_all`, `.fold`,
   `.threads`), its layout state (`child_strip_h`, `child_strip_folds`), and
   its room in the transcript (`Dock.room`'s `strip` argument). Its keys the
   archive still uses (`open`, `queued`, `cancelled`, `archive_empty_*`)
   stay. `#chat-composer-block` stays as the pill's own column, the block the
   page's foot is measured from.

2. **The native tray is the one display, in every case the strip covered.**
   A thread's child chat carries `childKind` (`apps/zgx/src/sessions.rs`
   exposes it as `child_kind`), which is what `lanes.tasks` selects on
   besides the person's own side chats, and a child that is `working`,
   `waiting` or `input` is a running row of the tray. A bot's main
   conversation is the parent by construction (the engine refuses a thread
   started anywhere else), so the pill is up for bot threads alone, in the
   bot's own conversation — no path only the strip covered is left. The
   lanes details card stays off (`lanes.enabled`, false): it is a separate,
   unshipped surface, and the tray does not depend on it.

3. **The tray says *Threads* in a bot's conversation.** Crosspond's
   vocabulary for the work a bot hands out is *thread*, not *subagent*, so
   `ds.ComposerDock` takes `tasks_word` and the composer answers `"threads"`
   when the open chat's row carries a bot id (`bot_of`): the tab's title,
   its open button and its finished fold read *Threads*, *1 thread*.; an
   ordinary chat's agents tab is unchanged (*Subagents*). This is cosmetic:
   the rows, their glyphs, their actions and the pill's count are the
   native ones.

## Consequences

- One display per entity, structurally: there is no list of open threads
  outside the tray, so a thread cannot be counted twice or drawn twice.
- What came with the native display is now the only behaviour: a row opens
  the child's chat as a side chat's tab (`lanes.open_task`), a child's
  approval or question is answered on its row, and Stop is there where the
  host can stop it. The strip's brief preview is not replaced — the brief is
  `ListBotThreads`' and is shown where it already was, in the archive.
- The transcript's foot no longer accounts for a strip: `Dock.room` takes
  the docked composer's height alone.
- `chat_fixture`'s `bot_threads` now seeds the threads' child chats (with
  `child_kind`, `bot`, and a status) as the engine's spawn leaves them, so
  the tests check the native pill rather than a strip.
- Crosspond v2's copy of the composer keeps step
  (`ZERON_V2_BLESS=1 cargo test --bin zeron-zgx zeron_v2_is_in_step`).
