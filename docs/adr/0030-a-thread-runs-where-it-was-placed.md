# ADR 0030: A bot's thread runs where it was placed at birth

- Status: Accepted (implemented for user devices; Cloud placement deferred)
- Date: 2026-12-01
- Issue: [#90](https://github.com/crcrworks/crosspond/issues/90)
- Amended in part by:
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) — placement still
  decides where the run happens and a thread is still never moved, but the host
  must also find the subbot's identity (home, memory, skills) there; the
  cross-device answer is #239's.

## Context

A bot's child thread is an ordinary chat, and a chat is already hosted on one
device: `Chat.device_id` fixes the engine that drains its commands, makes its
worktree and runs its harness. Nothing in the thread layer needed a new
execution model — only a way to say *which* device, and two places where the
code assumed "the bot's own":

1. `SpawnBotThread` wrote `device_id: parent.device_id`, with no placement
   choice at birth.
2. The thread supervisor refused to send when the child chat's device was not
   this engine ("its chat runs on … — this engine can't start it").

The relay layer already knows how to follow a chat hosted elsewhere: the
command plane's writes are local and durable on the sender, the host's drain is
gated on the chat row's device, chat2 carries the rows, and the peer escort
(`RELAY_COMMAND`) carries the command entry itself, opening chats that were
never opened. Exactly-once is the client-minted command id claimed in the
host's processed ledger — no new protocol. The verification spike (2026-12-01,
`Shared/crosspond-90-spike/report.md`) proved both paths and found one real gap
on the way back.

## Decision

**Placement is a birth-time property of the thread, named on the spawn.**

- `SpawnBotThread {…, device?}` takes one of the account's computers by id, a
  unique id prefix, or its name. Omitted, the thread is hosted by the parent
  conversation's device: nothing changes for a spawn that names no device.
  `StartTask` names none, so a task's thread is local unless its spawn says
  otherwise. Placement is not inherited from a workflow: parallel
  decomposition and review sessions stay local unless their own call names a
  device.
- **A thread is never moved.** Moving one would drag its worktree, its harness
  session and its supervision along. If another machine is wanted, the thread
  is stopped and another started there.
- **The child chat's row carries the placement**, not a new field: `device_id`
  is already "the device this chat runs on", so the host's drain, the worktree
  materialization and the diff machinery apply unchanged and no migration is
  needed. `BotThread::device_id` records the same answer for the list.
- **The worktree is placement-local** (issue #90 decision 6): a project thread
  runs in that project's checkout *on the device it runs on*, so a project
  whose folder lives on another device than the placement is refused. A
  projectless thread inherits the parent's cwd, which for a bot's conversation
  is the bot's home — a home-relative path, so the host expands it into its own
  bot home rather than a path that does not exist there.
- **Validation refuses fast, by name, before anything is written** (decision 3):
  the device must be one this workspace knows, must not be Cloud (deferred:
  its sandbox and credentials are a separate investigation), must not be a
  phone (phones steer threads and run no engine), and must be online — seen
  within the same 70 s window `list_devices` reports as `online`, so a bot is
  refused by the fact it was shown. An offline device is not queued for "a
  thread that may start someday": the bot learns the failure while it can still
  choose another device or another plan.
- **The supervisor stops refusing remote children.** The send is the same
  durable local write (`queue_command`) it always was: the command row lands in
  this device's doc, chat2's rows or the peer escort carry it to the host, and
  the host's drain executes it once. The supervisor's "has the brief gone out"
  test now also reads this device's own command ledger, because a remote
  child's user message only appears in the local transcript once the host's rows
  have synced back — the transcript alone would look like "never sent" and send
  the brief a second time.
- **The settle waits for the transcript.** A remote child's turn-ended signal
  arrives on the registry's session row; its words arrive on chat2. The two
  channels have no ordering, so settling on the first alone reads an empty
  reply and reports "(The thread wrote no final reply…)". The supervisor now
  settles a remote child only once the chat has caught up (`chat_caught_up`,
  the same reading `settle_rolled_back_turn` already used) and the brief is in
  the transcript, bounded at 120 s so a transcript that never arrives cannot
  hold the thread — and its place among the bot's open threads — forever. A
  locally hosted child is settled exactly as before, in the same tick.

## Consequences

- The supervision authority stays single: the bot's engine owns the row's state
  machine, reading replicated rows. The hosting device only runs the chat.
  Nothing about the bot turn queue changes, because the result turn is enqueued
  where the bot's conversation is.
- Remote placement is dead without an edge for the return path (the peer link
  carries no chat2 rows) and needs either an edge or a live peer link for the
  send. That is a deployment fact, not a code path: the spike's verdict is that
  no wire-protocol, migration or edge change is needed for v1.
- A hosting device that goes quiet mid-turn leaves its session row stale, which
  `status_of` already treats as "nothing to go by", so the thread stays open
  rather than settling on a guess. Turning that silence into a failed turn the
  bot hears about is the remaining slice (decision 8) and is not in this ADR's
  scope.
- Cloud placement, thread migration and automatic cross-device retry remain out
  of scope (decisions 1, 2, 8).
