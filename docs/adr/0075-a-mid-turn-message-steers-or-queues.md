# 0075 — A mid-turn message steers or queues, and the sender decides

- Status: Accepted (implemented: `SendMode`/`SendModeStatus` in
  `crates/proto/src/send_mode.rs`, `Bot::send_mode` in
  `crates/proto/src/entities.rs`, the device file in
  `crates/engine/src/send_mode.rs`, `GetSendMode`/`SetSendMode` and
  `SetBotSendMode`, and the `Steer` branch of `chat.send` in
  `apps/zgx/src/chat.rs`)
- Date: 2026-12-07
- Issue: [#428](https://github.com/crcrworks/crosspond/issues/428)

## Context

A message typed while an agent's turn runs always went through the chat's
queue, and the only way into the running turn was a second click on the queued
row (its Steer action). That is two hops for one intention, and the second one
looks inert for the whole 380 ms the transcript glides while it waits for the
engine's copy of the prompt to land.

The engine has taken steers directly for a long time: `SessionCommandPayload::Steer`
reaches `DocHost::deliver_prompt`, which already holds the whole per-harness
matrix — a live mailbox for an agent that reads input mid-turn, a hold to the
turn's end for one that reads it only between turns, a fresh turn when the run
has died. Mobile already sends a `Steer` command for a busy chat under
`BusyPolicy::Steer`; the desktop never did.

The old per-device `ActiveTurnSendBehavior { Steer, Queue }` was deleted with
the steering controls (PR #284). This record brings the choice back, in the two
tiers the bot thread limits use ([0022](0022-task-entity.md) / issue #406),
and says where the decision is made.

## Decision

1. **A mode is a name, in two tiers.** `SendMode` is `Queue` or `Steer`, and
   the built-in default is `Steer` (amended below, issue
   [#477](https://github.com/crcrworks/crosspond/issues/477); it was `Queue`
   when this record was written, which is what every send did before the
   setting existed). It resolves **bot's own row → this device's setting → the
   built-in default**. A field absent at both tiers is the default, so a bot
   that never chose anything steers the running turn, and choosing `Queue`
   anywhere keeps the old behaviour.

2. **The device's default is a file, the bot's is a row.** `send-mode.json`
   beside `bot-thread-limits.json`, written atomically, read and written through
   `GetSendMode`/`SetSendMode`; the bot's own rides its synced `Bot` row and is
   written with `SetBotSendMode` (a whole field, `null` handing it back to the
   device). Both are the person's: neither is on the agent allow-list, because
   how a person drives the running turn is not the running turn's decision. A
   word this build has no mode for is refused by name on a write and reads as
   *unset* on a row — never as a silently different mode.

3. **The sender decides, never the host.** The chat's queue stays exactly what
   it was: the host never promotes a queued row into the live turn on its own.
   ZGX's `chat.send` reads the resolved mode and writes one of two things: a
   `QueueMessage` row (as before), or a `Steer` command carrying the client's
   `messageId`.

4. **A steer still queues where it cannot mean "now", and says so.** Files (the
   queue is how they are staged), a pick that reconfigures the run (a steer
   carries no config, and switching agent mid-turn is refused), and an agent
   whose `steeringMode` is `turn-boundary` (Antigravity, Hermes, fx) all queue
   instead — the last one because "Steer" there would hold the words to the
   turn's end under a button claiming otherwise, which is the trap
   `chats.steers` already guards the queue's own action against.

5. **The prompt shows as a send, not as a dock row.** A steered message is
   written to the transcript by the host under the id the client minted, so the
   transcript's ordinary send path shows it at once — no queued row, and no
   380 ms glide gated on a prompt that was never going to appear.

## Consequences

- The setting is readable on every device and writable on the one whose
  composer sends (both methods are forwardable, the device file is the
  forwarded side's).
- ZGX reads the device mode with the agent catalog and the bot rows through its
  own `WatchBots`, so a chat's resolution needs no extra round trip at send
  time.
- A steer into a settled bot thread reopens it exactly as a queued row's Steer
  did — `reopen_thread_for_turn` is called where the `Steer` executes, not
  where it is written, so a remote host is covered too.
- Settings → General's row and the bot pane's row say which tier answered, with
  a reset on the bot's, so the tier is never a number (or mode) nobody can undo.
- The phone resolves the same tiers through `SessionHandle::send_mode`
  (`crates/client`): the chat's synced bot row, the setting on the device that
  runs it, then the default. Its composer starts on Steer and falls back to
  the queue for a harness that cannot steer
  (issue [#494](https://github.com/crcrworks/crosspond/issues/494)).

## Amendment (2026-12-08): the built-in default is Steer (issue #477, for #291)

A person typing while the agent works is usually correcting or adding to the
turn in flight; queueing that message makes the agent finish work the person
already knows is off-track, and the correction lands a turn late. So the tier
that answers when nobody chose — the built-in default — is now `Steer`, in
`crates/proto/src/send_mode.rs` (`SendMode::default`), and every tier under it
resolves the same way:

- **Nothing chosen**: a mid-turn send steers. `GetSendMode` answers
  `resolved: "steer"` with `settings: null`, and ZGX's `chat.send`, the plugin
  `zeron.send_message` (`mode` unset) and Settings → General's track all read
  that one default.
- **Choosing Queue still works, unchanged.** A bot's own row, or this device's
  setting, wins over the default exactly as before; `Queue` is what somebody
  asks for rather than what they get by saying nothing.
- **A row written by an older peer still reads as unset**, so it too follows
  the new default; nothing migrates, because absence never meant `Queue` at the
  storage layer — it meant "nobody chose here", and that reading is what
  changed.

Candidates the decision above already applies are untouched: files, a pick
that reconfigures the run, and a turn-boundary agent still queue, because a
steer there would not mean "now".
