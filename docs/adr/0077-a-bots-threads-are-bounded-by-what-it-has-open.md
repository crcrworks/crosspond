# 0077 — A bot's threads are bounded by what it has open, not by what one turn started

- Status: Accepted (implemented: `ResolvedThreadLimits` and `BotThreadLimits` in
  `crates/proto/src/bot_thread.rs`, `admit_thread` in
  `crates/engine/src/bot_thread_spawn.rs`, `SetThreadLimits` / `SetBotThreadLimits`
  and the Settings → Bots, bot-pane and `ui/tests/bot_pane_limits.test.luau`
  surfaces)
- Date: 2026-12-08
- Issue: [#453](https://github.com/crcrworks/crosspond/issues/453)
- Amends: [0006](0006-bot-child-threads.md) (§8, the bounded fan-out), and
  [0022](0022-task-entity.md)'s "same fan-out and open-thread limits"

## Context

A bot's thread creation was bounded by three constants. Two of them were caps on
the bot's threads, and one of those was a cap on a single turn:

- `FANOUT_PER_TURN = 3`, counted against the turn's `parentTurnId`;
- `OPEN_PER_BOT = 6`, counted across turns;
- `MAX_THREADS = 12`, counted per task.

Issue #406 made the second and third configurable, per device and per bot over
that, and wired every spawning path through one admission check. The per-turn cap
came along for the ride, and it was the one that bit:

- it refused ordinary interaction — stop a thread, restart it as another subbot,
  then `start_task`, and the third thread of the turn was refused;
- its evidence (`parentTurnId`) is the last user message of the bot's
  conversation, so a turn whose id never advanced counted every later thread
  against the same cohort and blocked the bot for the rest of the session;
- a bot had no way to act on the refusal: the work it wanted done this turn is
  work it wanted done this turn.

## Decision

1. **The per-turn cap is gone.** `FANOUT_PER_TURN`, `PER_TURN_RANGE` and
   `BotThreadLimits::per_turn` are removed from `crates/proto`, from
   `ResolvedThreadLimits`, from the engine's admission check and settings store,
   from `SetThreadLimits` / `SetBotThreadLimits`, and from every surface that
   showed it (Settings → Bots, the bot's pane, the locales, the zgx host). A
   `perTurn` a caller or a `thread-limits.json` still carries is an unknown
   field: not read, not refused, not stored. There is no silent translation of a
   number the person chose, because the cap it named no longer exists.

2. **The open cap is the one guard, and it is configurable.**
   `OPEN_PER_BOT = 6` (range 1..=24) stays the built-in default, resolved bot's
   own row → this device's setting → the default. It bounds a runaway loop
   without refusing work a bot has room for: a thread that settles gives its slot
   back, so a bot that reads its results is never blocked by what it finished.

3. **One admission check, every path.** `bot_thread_spawn::admit_thread` is what
   `SpawnBotThread`, `StartTask`, the automation tick and a workflow review
   thread call — the review thread used to repeat the rule by hand and now calls
   the same function, so the number a refusal interpolates cannot drift between
   them. Workflow fan-out children are deliberately **not** counted: a fan-out
   child is a chat the engine builds for a stage, bounded by the ledger's own
   `FANOUT_CHILDREN = 8`, and it is not a thread the bot started. The scoping is
   stated where the bound is (`crates/engine/src/workflows.rs`) rather than left
   to be inferred.

4. **`MAX_THREADS` per task is unchanged.** A task is one unit of work, and a bot
   that wants to fan out wider than 12 threads on one task is describing several
   tasks. It keeps its own range (1..=48) and its own tier.

## Consequences

- The failure modes above stop existing rather than becoming rarer: nothing
  counts a turn, so nothing can fail to advance one.
- A bot that loops — starting threads that start threads, or a spawn in a retry
  loop — is still stopped, by the open cap, with a refusal that names the count
  and the number actually enforced.
- A person who wants more concurrency raises the open cap, on the device or for
  one bot, which is a number the engine will honour rather than a cap that
  refuses the next turn.
