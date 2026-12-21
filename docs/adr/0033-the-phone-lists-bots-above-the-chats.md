# 0033 — The phone lists bots above the chats

- Status: accepted
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — the phone lists rooms (Unit 8), with bots as a directory/profile entry.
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

## Revision (2026-12-03, issue #227)

ADR 0037/0043/0045 settled the tree above the chats, so this ADR's flat
"one row per bot" is no longer the final mobile shape. The Bots section stays
above Chats, but a bot's row **is** its main conversation, and its additional
user-facing chats hang under it:

- A chat with `is_bot_user_chat == true` that is not the bot's
  `conversationChatId` is an indented child row under its bot: 28pt in, a
  1px hairline branch from the bot's monogram, two lines (title, then harness @
  device · running threads), and the same state word and count as a bot row.
  Tapping it opens that chat's transcript.
- The main conversation is never repeated as a child, and an
  `is_bot_child_thread` row is never a row at all (ADR 0043): it stays visible
  through the bot's row count and the bot's own surfaces.
- Children sort by `lastActivity` descending, id as the tiebreak — the same
  rule the Chats list uses. Six or more fold to the first five plus a
  "＋ N more" row, which opens that bot's branch for the process; fewer than
  six show whole.
- An offline host's child rows dim to 50%, say `Offline`, and carry no count:
  the phone does not claim live state it cannot verify.
- Every bot-owned chat (`is_bot_conversation`, `is_bot_user_chat`,
  `is_bot_child_thread`) stays out of the Chats lists — pinned, sections,
  recent, project groups and projectless — through one predicate,
  `BotRows.listsAmongChats`. Search still asks the engine, but a bot-owned
  result names its bot instead of reading as one of the person's own chats.
- An archived additional chat leaves the branch, as it leaves the desktop
  tree, and the Archived shelf keeps it (`BotRows.listsAmongArchived`): the
  shelf is where the person finds what they put away, so archiving a bot's
  chat does not lose its only phone surface. The bot's main conversation stays
  its bot's row, and a thread it started stays a count.

The rest of this ADR stands: the phone makes no bot, and a bot's row is drawn
from its registry row plus what this device already syncs.

## Revision (2026-12-13, issue #585)

The phone's bot tree is drawn the way the desktop sidebar's is, in the three
places where the two had drifted apart:

- **A count belongs to the chat, not to the bot's own row.** A bot row no
  longer draws the trailing count (failure / question / unseen / running); it
  ends at its state word. Its chats keep their counts, and the bot's row stops
  repeating the one under it. The row model does not work the count out for a
  bot either (issue #589): `BotRowVM` carries none, and `BotChildRowVM` — the
  only row that draws one — owns the `Badge` enum.
- **A bot's placeholder is a wash, not a monogram.** The row's avatar is the
  desktop's seed-drawn gradient (`ds/avatar`): three neighbouring palette hues
  in bending bands, drawn from an FNV-1a hash of the bot's id and the same
  generator, so a bot is the same face on both platforms. It is a circle, and
  the row no longer draws initials over it.
- **The branch bends.** The hairline hanging a bot's chats off its row turns
  with a rounded elbow (the desktop tree's 6-point bend, `ds/tree_line`)
  instead of a square corner, and the trunk and arm are inked once so the
  joint stays one even hairline.

Not in this revision, and deliberately left for later: tapping a bot's row to
open a Dashboard, and any widget surface.

## Revision (2026-12-18, issue #781)

The phone's Sessions rows follow the desktop sidebar's current one-line shape
for bot rows and bot chats, and both mobile apps read the engine's unread and
running-thread counts:

- **Bot rows are one line of identity.** The `@handle` and the
  `harness @ device` subtitle are gone from the bot row (desktop issues #349,
  #585, #591); the row is avatar, name and `+`, as on desktop.
- **Bot chat rows drop their subtitle and move unread to the lead.** A bot's
  chat row no longer draws `harness @ device · N threads`: its unread and
  running-subagent counts come from `SessionRow.unreadCount` and the
  freshness-gated `SessionRow.runningSubagents` (issue #692, ADR 0034),
  exposed through the mobile FFI. Unread messages take the leading slot in
  place of the chat icon while there are any (desktop issue #728); running
  subagents sit in a pill beside the corner state. The normal session rows
  draw both counts as trailing pills; Android's session rows carry the same
  counts (its Bots section remains future work per this ADR).


## Revision (2026-12-18, issue #798)

The phone's Bots section now follows the desktop sidebar's **shared manual bot
order** instead of always using registry/creation order. The desktop drags
persist `botIds` in the synced sidebar preferences (`sidebarBotOrder`), and the
shared client orders `WorkspaceSnapshot.bots` by that list first (ignoring ids
with no bot), then the remaining bots in registry order. `crates/mobile` and
iOS `BotRows.rows` preserve that order while dropping archived bots. Android
still has no Bots section, so it needs no UI change; it receives the same
ordered FFI list when that section is built.
