# 0034 — A row's ring carries its count, and a chat's row says what waits unread

- Status: accepted
- Date: 2026-12-02
- Issue: #161
- Superseded in part: the ring carrying its count, by
  [0053](0053-background-work-wears-its-own-mark.md) (background work's count
  reads beside its own layered mark, not inside the working ring)
- Builds on: 0009 (the bots' place in the sidebar), 0022 (a task holds the
  threads), 0033 (the phone lists bots above the chats)

## Context

A sidebar row said two counts and neither read as one thing: the working ring
at the row's corner said *at work* while a wash pill beside it said *three
threads run under it* — a dot, a number and a background, three marks for one
fact. And nothing on a row said *how much is waiting to be read*: the Done
badge said a turn had finished and the chat had not been looked at since, but a
chat that finished three replies ago looked exactly like one that finished one,
and a chat read halfway (the person opened it, then turned away) said nothing
at all.

The bot's corner had a bug of its own that the design question hid: it read its
state **once**, as the row was built (`local now = bot().status`), so a bot
first seen working wore a turning ring forever — its badge moved to Done beside
a ring that still turned.

## Decision

**The working ring carries its count, and a chat's unread count rides its row.**

- The ring is the row's state glyph *and* its count of running threads: a
  tabular numeral centred inside it, in the working hue, the ring growing a
  step per digit (16 / 21 / 26 points for one, two, three characters) so the
  numeral stays legible at 1×. Past 99 it says `99+`, the clamp every count pill
  in the system has. It replaces the dot-and-number wash pill everywhere a row
  said it: the sidebar's activity rows, the panel home's, the bot rows.
- The state a row draws is **read when it is drawn**, never captured as the row
  is built: the corner's glyph follows its state in place, as the badge already
  did (the bug above, with a regression test that fails on the capture).
- **Unread is the engine's count, and it rides the chat row.** `Chat::unread_count`
  is how many of the chat's own assistant replies it holds that were written
  after `last_seen_at` — a turn's reply, continuations joined (a continuation is
  the same reply streaming on), never the person's own messages, never the
  machinery's system entries. A chat nobody has read yet counts every reply it
  has. Only the engine that hosts the chat can count it (it holds the
  transcript), so it does, as a turn finishes; the count is a synced row field
  like `running_subagents`, so a device that has never opened the chat still
  says how much waits. Reading the chat anywhere moves `last_seen_at` and
  writes the count to 0 in the same op, so no device keeps a stale numeral.
- The row says it as a solid accent count pill beside its state (the same
  `badge.Count` the system already has, `99+` and all), before the running ring.
  The Done badge stays as it was: *finished* and *unread* are different facts,
  and a chat can be both.

## Consequences

- Two counts on a row now read as one mark and one pill, not three marks.
- The count is only as fresh as the last finished turn: a person's own send
  moves `lastMessageAt` (the Done badge's clock) but not the unread count, and
  a reply that finishes while the chat is open still counts until the chat is
  marked seen. Both are deliberate — the count is *what you have not read*, not
  *what arrived*, and marking seen is the reader's act.
- A peer that does not know the field writes rows without it; readers take a
  missing `unreadCount` as 0 (never as "unknown"), as they take a missing
  `runningSubagents` as none.
- iOS's home page keeps its own counts (ADR 0033's thread count); the field is
  there for it to read when its rows gain the numeral.

## Amendment (issue #709): a person can mark a chat unread from a message

A transcript message's right-click menu (with **Reply**, moved there from the
hover lane) also offers **Mark unread**. Choosing it records the message's
entry id on the chat row as `unreadFrom`, beside the host engine's
`unreadCount`, and counts the assistant replies from that entry onward. The
transcript draws its unread separator above that row; every device sees the
same marker and count. Marking the chat seen clears both `unreadFrom` and the
count even when `lastSeenAt` itself is already past the row's stamps, so
opening the chat (or any device reading it) puts the marker away.

`unreadFrom` is additive and absent on rows written before it existed; older
peers ignore it, and `unreadCount` keeps its existing meaning for them.
