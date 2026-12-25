# ADR 0020: A bot coordinates in its conversation and works in threads

- Status: Accepted
- Date: 2026-11-30
- Issue: #67

## Context

Every bot walks the same line twice per turn: speak to the person, or hand the
work to a thread. The prompt said only "for real work, acknowledge it in one
line, then hand it to a thread" (`bots::VOICE`), and `create_thread` described
threads with three narrow examples — a coding task, a long investigation, a
second opinion. "Real work" was nowhere defined, so ordinary investigation, a
verification run, or making an artifact stayed in the conversation, where they
mixed topics and spent the context the person is talking in. The narrow tool
description reinforced the same reading: a thread was for the unusual job.

Jaz's stricter bot policy is the reference behaviour, not its implementation: a
bot coordinates in its own conversation, and engineering, source investigation,
research beyond quick factual lookups, verification, and plan/visual/prototype
work go to implementation threads.

## Decision

1. **The boundary is named, in two lists.** `bots::WORK_BOUNDARY` is a new
   compiled-in constant, inserted by `assemble()` into the prompt of the bot's
   **own conversation only**, right after `VOICE`. It says what the conversation
   keeps — quick factual answers and clarifying questions, decisions and
   preference questions, thinking a choice through with the person, coordinating
   with the person and the other bots, auditing and synthesising what threads
   return before passing it on — and what a thread owns: code or file changes,
   repository/source/multi-file investigation and diagnosis even when brief,
   command execution and verification (tests, logs, builds), creating or
   changing an artifact, research beyond a quick factual lookup, and anything
   long-running or potentially long-running.

2. **One thread per independent task.** Splitting one task into a thread per
   step is refused by the instruction, as is moving the conversation itself into
   a thread: quick answers and collaborative judgment stay where the person is.
   The bot acknowledges work in one line, starts the thread, and ends its turn
   when it has nothing else to do; the returned result is audited against the
   brief before the person hears it.

3. **`create_thread` states the same boundary.** `CREATE_THREAD_DESCRIPTION`
   presents a thread as the default place for work rather than only for
   unusually large tasks, names both lists, states the one-independent-task-per-
   thread rule, and keeps the existing brief discipline (one paragraph, usually
   under 100 words, links over copied state, the approach belongs to the thread)
   and the `[result for …]` return (end the turn, do not poll).

4. **Worker threads are unchanged.** `WORK_BOUNDARY` and `VOICE` stay out of the
   thread prompt: a thread is a worker with no threads of its own, and its
   reader is another bot, a diff or a log. `thread_brief_note()` and the terse
   worker prompt are as they were.

5. **This is prompt and tool-contract text, not machinery.** No scheduling,
   task ledger, thread-control mechanism or telemetry is added. How often bots
   actually use threads is a possible follow-up, out of scope here.

## Errata (issue #437)

- **The call comes before the line.** Decision 2's "The bot acknowledges work in
  one line, starts the thread, and ends its turn" ordered the acknowledgement
  first, and a bot reading it could write a complete, satisfying line and end
  the turn with the thread never started (a live Antigravity run did, and the
  shape recurs in 3.1% of that bot's turns). The order is the other way round
  now: `create_thread`/`start_task` is the turn's first act, the line reports
  it afterwards, and a bot that cannot start the thread says so instead of
  implying it is running. `VOICE`, `WORK_BOUNDARY`,
  `CREATE_THREAD_DESCRIPTION` and its compact form say it. Nothing else about
  the decision moves: the acknowledgement stays, and the split is still
  guidance rather than machinery.

## Errata (issue #985)

- **A thread is for heavy work, not every conversation.** The blanket "start the
  thread before you speak" read as a rule for any request and competed with the
  conversation's clarifying questions, so light questions, consultation and
  clarifying questions explicitly stay in the main conversation. A thread or
  task is for heavy work: code or file changes, multi-file investigation,
  running commands, creating an artifact, and long-running research. When the
  work does need a thread, the #437 order still holds: start it first and report
  it afterwards.
- **Ambiguous development requests confirm their criteria first.** A request
  whose acceptance criteria cannot be restated without guessing, or that has
  more than one plausible reading, is settled in the conversation before a
  workflow starts. The same rule is in `WORK_BOUNDARY`, the `start_task` and
  `workflow_state` tool descriptions, and their compact declarations. The
  fresh-`BOTS.md` template and the Settings bot's bot-creation guidance keep
  those generic rules in the prompt and tools rather than copying them into
  every bot's `BOTS.md`, so the engine and seed/template sides do not drift.

## Consequences
- A bot reading its prompt sees the line as a rule it can act on, and the tool
  it calls restates the same rule at the moment of choosing.
- Ordinary small work moves out of the person's conversation by default, so the
  conversation keeps the judgment and the person keeps the context.
- The boundary is guidance, like the brief discipline: a bot that ignores it
  still runs. Nothing enforces the split.
- Retuning the boundary later is an engine change in `bots.rs` and
  `crates/mcp/src/tools.rs`, with the prompt tests covering the categories
  rather than a full-prompt snapshot.
