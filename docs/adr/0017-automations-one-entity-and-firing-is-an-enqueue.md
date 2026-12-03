# ADR 0017: An automation is one entity, and firing is only an enqueue

- Status: Accepted (implemented: the ledger, the tick, the boot settle, the away
  guard, the event intake, the IPC surface, the bot tools and the right
  sidebar's section). The commitment ledger stays post-MVP (ADR 0005).
- Date: 2026-11-29
- Issue: [#31](https://github.com/crcrworks/crosspond/issues/31)

## Context

A bot is woken by machinery, never by the person (ADR 0004), and until now
every wake was *something else happening*: another bot writing, a thread
finishing, a mention. What is missing is the bot's own standing wiring — "every
morning at 7, report yesterday's commits", "remind me tomorrow at 8", "when CI
fails, look at it". Three things a person thinks of as different features,
which are one mechanism with different lifecycle data:

- durability: the wiring has to survive the engine being down, and has to fire
  exactly once per slot across restarts;
- missed-slot recovery: a laptop that was asleep at 07:00 exists, and what to do
  about it is a *declared* policy, not a guess;
- delivery: the bot must be woken with what it needs to know, once, without
  duplicating a run.

Jaz's `backend/internal/loops` (~1700 lines) is the reference implementation and
was followed; OpenBot's routines are thinner (no `catch_up` declaration, no
event dedupe, no away guard) and were not.

Three mechanisms in this tree decide the shape:

- **The bot turn queue** (ADR 0005) is a durable, labelled, exactly-once line
  per chat, drained by one task, deferred (never dropped) while a chat is busy.
  Firing a turn is `BotTurns::enqueue`.
- **A bot's child threads** (ADR 0006) are ordinary chats carrying the bot, and
  their result comes back as a `[result for …]` turn — the whole "run work, then
  report in the bot's voice" loop already exists.
- **The registry is the index and files are the truth** (ADR 0011): a device's
  own durable rows live in a JSON store under the profile's store root, beside
  `bot-turns.json` and `bot-threads.json`.

## Decision

1. **One entity, `Automation`, and the trigger is data.**
   `zeron_proto::automation` holds the row: `id, botId, name, prompt, trigger,
   whenMissed, thread, keepRunning, model?, reasoning?, deviceId, paused,
   nextDueAt, lastFiredAt, lastSuccessAt, createdAt, updatedAt`. `Trigger` is a
   closed set — `Recurring { cron, timezone }`, `Once { at, timezone? }`,
   `Event { source?, filters }` — and nothing else in the engine branches on the
   kind except where the semantics genuinely differ (a one-shot has no next slot
   and deletes itself; an event's slot comes from an intake, not a clock).

2. **The ledger is one device-local file, and a run is written with the slot it
   moves.** `crates/engine/src/automations/` keeps `automations.json` (rows and
   runs in one file, one lock, one atomic write) under the profile's store root.
   Firing a slot and recording the run are **one write**: a restart between "the
   slot fired" and "the run started" therefore finds the run, not a slot that
   looks unfired. That is the whole of the duplicate-fire story for the common
   case, and it is structural rather than a check.

3. **Firing is an enqueue; execution is somebody else's.** `thread = child` (the
   default) starts a thread through the same helper `SpawnBotThread` uses, so the
   result comes back as `[result for …]` and the bot answers in its own voice;
   `thread = main` enqueues a turn labelled `[automation: <name>]`
   (`TurnLabel::Automation`) on the durable queue. Both are marked `startedAt`
   **before** the hand-over, so a crash in the window is decided from the chat's
   own transcript at the next boot — the rule ADR 0005 already sets out.

4. **The boot settle runs first, and blocks all scheduled firing until it
   returns.** `AutomationStore::settle` decides every open run from the chat
   itself: a run whose message **is in the transcript** was handed over and
   stands as running (never enqueued again); a run that was begun and is not
   there, with a claim older than `claim_grace`, is **closed** (its next slot is
   decided afresh, and a `catch_up` slot then covers what it never did); a run
   that was only pending waits for the tick, which starts it once. The store
   carries a `ready` flag that the tick checks, and `AutomationStatus::Blocked`
   is what the list says until it is set: no firing happens in an ambiguous
   state. (Retry-with-backoff rather than blocking forever is the same rule the
   rest of the queue applies: a boot that cannot read a chat retries, it does
   not silently proceed.)

5. **`when_missed` is declared per automation, and 15 minutes is on time.**
   `MISSED_GRACE_MINUTES = 15`. Past it, `Skip` records the slot as a `Skipped`
   run (visible, with its reason) and moves on; `CatchUp` fires once and its
   reason carries **facts**: the slot, how late it is, and when the last
   successful run finished — with the instruction to cover everything since (or,
   with no success yet, since the automation was created). The engine never
   guesses what happened while it was off. A one-shot defaults to `catchUp` (a
   reminder should not be silently lost); periodic reports default to `skip`.

6. **A cron expression and a timezone that cannot be armed are refused, never
   guessed.** `automations/schedule.rs` parses the five-field dialect everyone
   agrees on (`*`, numbers, lists, ranges, steps, month/weekday names; both day
   fields restricted means OR, as `cron(5)` says) and resolves it in an IANA zone
   (`chrono-tz`). An unreadable expression, an unknown zone, an expression that
   never matches within four years, and a one-shot in the past are all refused
   **by name** when the automation is created — an automation that silently
   never fires is worse than one that could not be made. The next slot is
   always computed from *now*, not from the missed one, so a machine that was
   off for a week fires once, not seven times.

7. **An event never fires twice, and an event arriving mid-run folds in.**
   `PostAutomationEvent` hands one event to the automations whose source and
   declarative filters match. Identity is the sender's `eventId`, or a hash of
   its fields: a retried delivery (webhooks are at-least-once) is one event, and
   the ids that fired or folded are kept (30 days, bounded). If the automation
   already has an open run, the event is folded into **that run's reason** — and,
   for a `thread = main` run whose turn has not been delivered yet, into the
   turn's body (`BotTurns::amend`) — so the one execution covers both. A
   thread's brief cannot be amended, so a child-thread run reads the reason it
   was started with; the fold is still recorded in the run.

8. **The away guard holds, it does not skip.** A person who has not written for
   `AWAY_AFTER` (72 h) has their automations held: the slot stays armed where it
   is, so the next message lets them go from where they were, and the list says
   `Held`. The stored marker (`automation-away.json`, the last moment the guard
   saw the person) is authoritative across restarts; the banner is best-effort
   and sent once per absence (the desktop notification preference decides
   whether it rings at all). The evidence for "present" is read from the chats
   the person owns on this device (the newest `lastMessageAt`), because a
   transcript they write in is the one record machinery cannot forge.
   `keepRunning` opts a row out. An engine that has never seen the person is
   *not* away: a fresh install's automation should fire.

9. **Creation is conversational, and the card is the row.** The bot tool
   `automation` (`create`/`list`/`pause`/`resume`/`delete`, plus `automations`
   and `automation_runs`) is offered only where the engine stamps
   `ZERON_BOT_ID`, and every IPC call behind it is pinned the way
   `SpawnBotThread` is: an agent works as the bot whose **own conversation** is
   calling, and anything else is refused by name. Creating posts a card into the
   conversation it was made from: a `system` row carrying one
   `MessagePart::Automation` (which automation, which bot, its name, what fires
   when, and which card — `automation`, `paused`, `ran`, `deleted`), never a
   bubble, because nobody in that conversation said it. The card is how the row
   reads in that conversation, and it ends the way the row does: a one-shot that
   came back is a card that says it ran, and a deleted row's last card says it
   went.
   Each change is a card of its own, with an entry id of its own (the
   automation, the card, and the row's `updated_at`), so two automations of one
   conversation each have their card and a retried post writes nothing twice;
   the transcript never drops one for sharing an id with another. Pause,
   resume and delete act on the id the card carries, so the card and the
   sidebar's row are one row — the card's buttons are the same two calls the
   section's row makes.

10. **The bot's pane lists them.** A bot's surface in the right sidebar
    (ADR 0016, `screens/panel/bot_info`) carries the section
    (`screens/panel/automations`): name, the trigger in words, the state, when
    it fires next or what came of the last run, with pause/resume and delete.
    A row opens onto the rest of its definition, read-only (issue #250): the
    prompt it is asked to do, the trigger in words, the moment it next fires,
    the thread its work happens in (`child` or `main`) and the slot a missed
    run does (`skip` / `catchUp`) — everything the entity carries, so a person
    can check what an automation does without asking the bot. Editing stays
    where it was (the bot's own tools).
    The pane reads them as it shows — once per chat stamp, as it reads the
    threads, never on a timer. The read lives where the section does, which is
    the whole point: an automations tab in the panel's strip could only be
    asked for once something was listed, so the list's own body could never be
    the first to fetch it, and a person with automations had no way in.

## Consequences

- The bot's prompt gains one paragraph (`automations::automation_discipline`):
  what an `[automation: …]` turn is, and to write an automation's prompt as a
  goal for one's future self rather than a recipe of tool calls — the run that
  reads it has none of the conversation that made it.
- A run outlives its row: a one-shot deletes itself once its run came back, and
  `ListAutomationRuns` still answers for it (the evidence is the runs).
- Rows and runs are bounded (50 settled runs per automation, 30 days; 2000 event
  ids, 30 days). An automation fires for years; its ledger does not grow forever.
- Deliberately not in this change: the commitment ledger (an automation fires;
  the *obligation to deliver* stays the bot's, ADR 0005), a workflow engine
  riding automations, cross-device firing (the file is the device's, and a row
  whose bot runs elsewhere is refused by name), and calendar-style expressions
  (`@daily`, `L`/`W`/`#`) — the tool writes the five fields.
