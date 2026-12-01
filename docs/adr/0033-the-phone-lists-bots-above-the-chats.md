# 0033 — The phone lists bots above the chats

- Status: accepted
- Date: 2026-12-01
- Issue: #137
- Builds on: 0030 (bots from the registry, ledgers from the host), 0009 (the
  bots' place in the sidebar), 0022 (a task holds the threads)

## Context

ADR 0030 made a phone able to read who a bot is: `WorkspaceSnapshot::bots`, and
`SessionRow::bot_id` / `is_bot_conversation` / `is_bot_child_thread`, plus the
host's thread ledger through `list_bot_threads` / `open_bot_conversation`. The
iOS app still listed everything as one column of chats: a bot's conversation
looked like any other chat, the threads it started looked like the person's own
work, and nothing on the home page said which of them was waiting on them.

The desktop answers that with rows at the top of the left sidebar (ADR 0009).
The phone's home page is the same question at a smaller size, and the approved
mock (`134-mobile-bots-first`) puts the same shape there: a **Bots** section
above **Chats**, one row per bot.

## Decision

**The home page lists bots above the chats, and a bot's work is not the
person's chat list.**

- One row per bot, in registry order (creation order, as the desktop lists
  them): monogram, name and `@handle`, a second line naming its harness and
  device (with its running thread count), and at the trailing edge what it is
  doing — `Working` / `Input` / `Failed` / `Idle`, or `Offline` for a bot whose
  device cannot be reached — with one count: a failure beats a question, a
  question beats unseen, unseen beats threads under way. An offline host's row
  keeps its last words, dims, and claims nothing it cannot act on.
- A bot's conversation (`is_bot_conversation`) and a thread it started
  (`is_bot_child_thread`) are **not** listed under Chats: they are that bot's
  row and that row's count. Pinned, sections, recent and the project groups all
  drop them the same way, and search is left as the engine answers it.
- The row's facts are the ones this device already syncs: the bot's row, its
  conversation's state, and its child chats' states. The **thread ledger**
  (`list_bot_threads` on the bot's own device) fills the gaps — a thread whose
  chat has not synced, a host whose ledger knows more than the row — and is
  pulled, never streamed: when the app comes forward, and when what it would
  answer about changes (which bots exist, their conversations, those chats'
  revisions). A ledger pull and a registry frame are not made to agree on a
  clock; a row is drawn from whatever arrived last.
- Tapping a bot opens its conversation: the one it has, or the one its host
  makes now with `OpenBotConversation`, whose new chat is waited for briefly
  (the registry frame that carries it) before the open either way. A bot whose
  device is offline says so instead of opening an empty page.
- **The phone makes no bot**: there is no create action, no host configuration,
  no ledger editing. The empty state says where bots come from (a host), the
  same way the desktop creates them (ADR 0015). A phone is a peer device; bots
  are made where they run.

## Consequences

- The home page answers "who needs me" before it answers "what did I work on",
  in the same list, with the same cells and glyphs as the chats below.
- A phone with no bots is a phone with no Bots section content, not an error
  state: the chats stand alone.
- Bot rows can be slightly ahead of or behind the chats on the same screen (a
  ledger pull is a separate read). That is deliberate: the alternative is
  copying device-local host state into synced rows, which ADR 0030 refuses.
- Android has the FFI and no Bots section yet; the layout rule lives in the
  mock and in this ADR so it can be built there without re-deciding it.
