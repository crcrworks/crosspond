# ADR 0018: A commitment is a durable ledger row, and the watchdog only wakes

- Status: Accepted (implemented: the ledger, the boot-safe write, the watchdog,
  the IPC surface and the bot tools). The right sidebar's section is not part of
  this issue.
- Date: 2026-12-01
- Issue: [#63](https://github.com/crcrworks/crosspond/issues/63)

## Context

ADR 0005 gave bots a durable turn queue and left one thing open: a bot can be
woken by machinery to *do* work, but nothing keeps the promise it made in prose.
"Send that on Monday", "I am waiting on the vendor's reply" — once the turn
ends, the only place the obligation lived was the transcript, and a bot woken a
week later has none of it. Unattended operation makes this worse: nobody reads
the transcript back to notice what is still owed.

ADR 0017's next-step list carried this as the commitment ledger. `[owed]` already
exists as a turn label (`TurnLabel::Owed`), parsed and quoted, awaiting a writer.

The obvious bad shape is a second planner: a store of goals the engine reasons
about, retries, reschedules and eventually executes. That duplicates automations,
threads and tasks, and gives the engine opinions about work it cannot do. The
other bad shape is prose: a bot "remembers" by writing notes to itself, which is
LLM memory pretending to be state.

The objects that already carry future work are the shape, and the rule is
product-first: a future *run* is an `Automation`, work to do now is a
`create_thread`, and a pending decision or task is what it is. A commitment is
the thin safety net underneath them, for the obligation that has no other object
— and when one of those objects takes it over, the commitment closes as
`superseded`.

## Decision

1. **One entity, `Commitment`.** `zeron_proto::commitment` holds
   `id, botId, title, description, status, sourceChatId?, sourceThreadId?,
   checkAt, refs, closing?, wake, createdAt, updatedAt`. Status is a closed set of
   five — `Pending`, `InProgress`, `WaitingUser`, `Done`, `Cancelled` — and the
   distinction that matters is the middle one: `WaitingUser` is *the bot cannot
   move without the person*, which is not the same as a bot-owned row in
   progress. A closed row keeps how it ended (`Closing { resolution, note?, at }`
   with `Done | Cancelled | Superseded`) and never reopens: the audit trail is
   the close, not a later edit.

2. **The ledger is one device-local file.** `crates/engine/src/commitments.rs`
   keeps `commitments.json` under the profile's store root, beside
   `automations.json` — same shape as the other ledgers (ADR 0011): `State` behind
   one mutex, a watch channel to wake the tick, and one atomic tmp-write/rename
   per change, so a row is either the old one or the new one. Closed rows are
   pruned to the most recent 2000; open rows are never pruned.

3. **Refs are typed data, not prose.** A commitment names what it depends on as
   `CommitmentRef` — `Thread`, `Automation`, `Task`, `Chat`, `Turn`, `Message`,
   `External { source?, reference }` — so the wake can say what it rests on and
   the watchdog can read it mechanically. `External` covers what this engine does
   not hold (a vendor's answer, a package release) and is a reference the bot
   recorded, not something to poll.

4. **The engine owns the state machine and the clock; the bot owns the meaning.**
   An agent can only create, update an open row, or close it with a resolution —
   never set `done`/`cancelled` as a status, and a second close is refused by
   name. `Agent` connections are pinned to the bot whose conversation is calling:
   one bot cannot list, update or close another's rows. The app's own connection
   reads all rows (that is the sidepane's surface); there is no engine-side
   executor.

5. **The watchdog wakes once per window, and only when nobody is on it.** One
   tick looks at open rows whose `check_at` has passed, and *enqueues* — firing is
   only an enqueue (ADR 0017): `BotTurns::enqueue` writes one `[owed]` turn onto
   the owner's durable queue, whose body is facts (what is owed, status, how long
   overdue, refs, how many wakes so far, that a close needs a resolution).
   Nothing is executed by the watchdog. A wake moves `check_at` by `recheck`
   (30 min by default) and counts itself in `wake { count, last_wake_at,
   last_wake_turn_id }`, so a due row raises one turn per window rather than one
   per tick. No wake is raised while the owner's conversation or any chat the
   commitment references has live session activity
   (`workspace.merged_sessions` + `view::session_stale`), nor while the previous
   wake's turn has not been delivered — the engine does not interrupt a bot that
   is already working on it, and does not stack turns behind a busy chat.

6. **The boot is a settle, not a replay.** A due row found at startup raises its
   wake through the same path, once; `wake.count` and `check_at` are on disk, so
   a restart cannot duplicate a wake that already happened.

## Consequences

- A promise is a row with a status and a check time; a person can ask who is
  waiting on what and get an answer from data.
- The engine gains no planner: deciding what a due commitment means, and whether
  it is done, stays with the bot and the person. The worst failure is a wake that
  says nothing useful, which is bounded and visible.
- Failures are bounded by the clock: a bot that keeps moving `check_at` out can
  postpone indefinitely — that is the same discretion it has over its own turns,
  and the ledger still shows the row and its wake count.
- `WaitingUser` is a distinct status but not a silent one: the row still comes
  round on its `recheck` cadence, because the person may have answered without
  telling the bot. v1 has no away guard of its own (ADR 0017's marker holds
  automations, not ledger rows); a person away for a long stretch sees one wake
  per window, each saying how long it has waited — a bounded, visible cost, and
  the natural place to add the guard if it turns out to matter.
