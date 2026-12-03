# ADR 0019: Memory is written as knowledge is created, and a thread's result turn is the extraction hook

- Status: Accepted (implemented: the write-timing discipline in the bot prompt and
  the `MEMORY.md` template, and the extraction nudge in the `[result for …]` turn's
  body)
- Date: 2026-11-30
- Issue: #34
- Builds on: ADR 0011 (memory files and the search index, #28)
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the extraction hook routes by owner: a `worker` result writes to the parent
  bot, a distinct subbot's to the subbot (issue #239).

## Context

ADR 0011 decided *where* memory lives (an index file plus topic files under
`memory/`) and how a bot reaches it, but not *when* it gets written. Both
reference systems (Jaz, OpenBot; investigated 2026-11-29) converged on the same
shape, and neither flushes memory at compaction time:

- The writing is the bot's own judgement, at the moment knowledge is created. A
  decision is written with its reason when it is made; a lesson when it is
  learned. Jaz's prompt says it plainly: when the person teaches you something,
  save it *before* saying it is saved.
- The one deterministic moment is a thread finishing: "extract these learnings
  when a thread is done". In Crosspond the engine already detects it — the child's
  turn ends, `bot_threads::report` queues a `[result for …]` turn — so it can be
  mechanized on that path, with no scheduler of its own.

Compaction is the wrong hook: it is harness-driven, no turn is guaranteed before
it happens, and a last-minute bulk dump is low quality. A fill-rate-triggered
"write memory now" turn was considered and rejected — neither reference system
has one, and it would make compaction a loss event, against the position that
compaction is inevitable and not fought. State recovery after compaction stays
the commitments layer's job (machine-readable state re-injection); memory never
holds progress, ids or hashes. `dream`-style consolidation is the safety net for
whatever a bot never writes, and is out of scope here.

## Decision

1. **The prompt states the timing.** `BotStore::assemble` adds the write-timing
   block to the `## Memory` section of every bot turn (`MEMORY_WRITE_TIMING`):
   write when the decision is made, with its reason, and when a lesson is
   learned; one small write into the topic file that owns the fact; write it
   before saying it is written. It also names what never goes to memory —
   progress, plans and next steps, task/thread/turn ids, commit hashes, status —
   because those live in threads, tasks and git. A fresh `MEMORY.md` carries the
   same line in its template.

2. **Thread completion is the deterministic hook.** The bot's own conversation
   additionally gets `RESULT_EXTRACTION_DUTY` in the prompt, and — the load-
   bearing half — `zeron_proto::bot_thread::result_body` appends the nudge to the
   `[result for …]` turn itself: before answering the person, bank what the
   thread taught into the topic file under `memory/` and list it in `MEMORY.md`.
   It rides the result-return path that already exists (ADR 0006); the engine
   gains no scheduler, no queue and no new event. Only the bot's conversation
   receives it: a thread starts no threads, so it owes no result turn.

3. **Compaction stays memory-free.** No engine mechanism ties memory to
   compaction, to context fill, or to idle time; nothing flushes memory at a
   context boundary. The bot's file tools remain the only write path (ADR 0011).

The prompt is guidance, not a mechanism: a bot that ignores it still runs. The
choice is the bot's because *what* is durable is a judgement no parser makes.

## Consequences

- The write happens when knowledge is ripe, which is when its reasons are still
  in context — the thing a later reconstruction cannot recover.
- One more instruction rides every result turn, so it is kept to two sentences:
  it is a token cost paid per completed thread, not per turn of work.
- Nothing has to be unlearned if a bot writes badly: the topic files are the
  truth, they are visible and editable, and `dream` can consolidate later.
- A bot woken by a person's own message, with no threads closing, is still
  trusted to write as it goes; a memory the prompt failed to prompt into
  existence survives in the transcript until `dream` reaches it.

Deliberately not in this change: `dream`/consolidation, any compaction-time or
fill-rate flush, and any engine-side write of memory.
