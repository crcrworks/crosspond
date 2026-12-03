# 0054 — A turn nothing is running is settled, not left loading

- Status: accepted
- Date: 2026-12-03
- Issue: #269
- Builds on: [ADR 0036](0036-a-collaboration-is-a-shared-thread-whose-runs-speak-as-a-member.md)
  (a collaboration is a chat whose turns are the shared thread's)

## Context

A chat reads as loading from one fact: its session row is `working`. Nothing
else in the app answers "is a turn running" — the row is the truth the person
sees, and every surface (sidebar, thread lists, composer) follows it.

The run that set that row is guarded by two things, and neither answers the
question the row asks. The liveness heartbeat answers "is the engine alive": it
beats while the run task holds the chat, including while the harness sits on a
socket that will never answer. The quiesce watchdog answers "did the agent go
quiet mid-stream", and it is retired for the drivers that end a turn
themselves (`deterministic_turn_end`), which is every native driver. So a
harness that hangs with its process alive, or a run whose status row outlived
it, leaves the row `working` with nothing behind it.

The production shape (issue #269): a collaboration turn was addressed, never
appeared again in the engine log, and the ledger stayed `status: open`,
`botTurns: 1`, `hostTold: false` for thirteen hours. The person pressed Stop —
and Stop reached nothing, because the Stop path asks
`sessions.turn_in_flight`, sees the row `working`, tears down a runtime that is
not there, gets `Ok(false)`, and leaves the row exactly as it was. The one
action a person has against a stuck turn made the surface agree with the lie.

## Decision

**The engine reconciles turns against what is actually running them.** A slow
backstop pass (`crates/engine/src/turn_reconcile.rs`, once as soon as the engine
is up — boot recovery has run by then — and once a minute after that) checks
every chat the engine thinks has a turn in flight:

- The run's agent process is known (`TurnControl::agent_pid`, where the driver
  reports one) and the process table says it is gone: the turn can never finish.
  Settled now.
- The run has shown no sign of life — no harness event — for 45 minutes, or for
  3 hours while it has work of its own open (a tool call, a pending question,
  background subagents). Settled.
- A status row still reads as in flight with no run behind it, past the same
  patience. Settled.

Settling is the harness's own end, delivered the way the harness would deliver
it: a `Done { Errored, error: reason }` into the run (so the entry is stamped,
the journal closes, the session settles) plus the runtime's cancellation token
(so a hung driver cannot keep its process). The reason is written where it is
read — the transcript, and the collaboration ledger's `lastTurnFailure` when
the chat is a thread — and the row settles to `errored` (`Idle` for a stop),
never back to `working`. It is not an auto-resume: a turn nothing was running
is the person's to continue, and reviving it silently would repeat whatever
hung it.

**A Stop always lands.** A Stop that finds no live run but a row still reading
as in flight settles that row there and then (`Interrupted`), rather than
returning `Ok(false)` into a UI that keeps spinning. The ledger records a stop
the moment it is issued, and only over a turn actually in flight — before a
settle that can itself hang — so a stopped thread never reads as running even
if the engine dies mid-stop, while a Stop pressed on an idle thread leaves it
as it was. That row-settle is not only a person's Stop's: a config restart, a
deleted space and a shutdown tear down too, so it settles the row and leaves
the thread's word to the person's Stop, in one place.

**The ledger carries the ending.** `Collaboration.lastTurnFailure` is
`{ kind: stopped | failed, botId, reason, at }`, cleared when the thread moves
again (a turn is addressed, a bot speaks, the person writes). The app draws
that as `cancelled` / `failed` instead of an open, running row. Boot recovery
writes it too (a journal cut off with no resume), so a thread the engine died
under settles the same way. A journal is not always proof of a cut-off turn: a
parked session's background subagents can journal on after its `Done`. A turn
that had already finished is left alone, in the ledger as in the transcript.

**A stop of a host's turn does not strand its threads.** A closed thread's
outcome is delivered as a turn in the host conversation. When the person stops
that conversation's turn, the reports it was waiting on are queued anyway
(deferred by the paused queue, not lost), so the host still learns how its
threads ended.

## Consequences

- The windows are generous on purpose: 45 minutes of complete silence from an
  agent that has nothing open is already broken, and the 3-hour window with
  open work is the hard ceiling for a hang. Both are constants, not settings: a
  person who needs a turn to run longer keeps it alive by work, not by a timer.
- A turn settled this way lands as `errored` — a visible failure, not a silent
  restart. Its transcript says why, in the same words everywhere.
- The backstop reads a process table once a minute per live turn. Cheap against
  the work it guards, and only on the tick that finds something.
- Forty-five minutes of nothing is a long time to look at a spinner. Making
  it shorter is a product decision about false positives (a slow first token on
  a cold CLI, a long tool whose events the driver does not stream); the shape
  of the fix does not change with the number.
