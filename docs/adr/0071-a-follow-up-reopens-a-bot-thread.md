# ADR 0071: A follow-up sent to a bot thread reopens it

- Status: Accepted (implemented: `BotThreads::reopen`, called from
  `DocHost::queue_command_with_transfers`, `DocHost::execute`, a held send's
  release and `DocHost::dispatch_queued`; `read_reply` reads from the latest
  person's row)
- Date: 2026-12-07
- Issue: [#409](https://github.com/crcrworks/crosspond/issues/409)
- Builds on: [0006](0006-bot-child-threads.md) (a bot's child threads),
  [0063](0063-a-thread-can-continue-in-an-existing-worktree.md) (a follow-up on
  the same thread), [0067](0067-a-thread-briefed-again-goes-back-to-queued.md)
  (a briefed-again row goes back to queued)

## Context

The instructions tell a bot that a follow-up on work a thread already did is a
`send_message` to that same thread, not a new thread, and that its result comes
back as a `[result for …]` turn. Nothing enforced it: `send_message` queues an
ordinary `Run` (or `Steer`) command, and a thread's row stayed `completed` once
its first turn settled. The supervisor watches open rows only, so the child ran
a second full turn that nobody read, the row kept saying Done, and the bot was
never woken — it had already told the person to wait. With async delegation on
the same chat was also registered as a delegated task, so one chat was tracked
by two ledgers that disagreed.

Two smaller holes sat in the same place. `read_reply` read from the thread's
first message to the *next* person's row, so a steer that landed inside a
working turn cut the answer off before the words it asked for. And a person
typing into a thread's chat after it finished was as silent as a bot's own
follow-up.

## Decision

**A turn that starts in a bot thread's child chat reopens its row.**
`BotThreads::reopen` puts a settled row back to `running` under the new turn's
message id, clears `settled_at` and `result_turn_id`, marks it sent and
`continued`, and moves `created_at` so `status_of` judges the new turn's
outcome. It reads `running`, never `queued`: a started thread is never Queued
([0067](0067-a-thread-briefed-again-goes-back-to-queued.md), issue #408), and
the follow-up has been handed to the child's chat. An open row is left alone —
it is already being watched — and a chat that is no thread has no row to move.

`continued` is the other half of #408's rule. A started thread with no outcome
of its own may fall back to its last completed turn as Done, but a continued
row's last completed turn is the one from *before* the follow-up: only an
outcome newer than the reopen (`created_at`) settles it. The same flag keeps the
supervisor from replaying its original brief in the follow-up's place — the
crash-recovery `send` writes `child_message`, which would run the wrong work
under `message_id` once that id is the follow-up's.

The engine calls it where a `Run`/`Steer` is written (the command funnel every
`send_message`, `send_messages` and `workflow` brief goes through), again where
the command executes, where a held send is released, and where a queued row
becomes a turn (the composer's path, so a person typing into a finished thread
is covered too). A send that runs on another device is covered because the row
is reopened where the sender writes it. Reopening is idempotent, so the second
call is free. A command an earlier Stop will cancel is not a turn and reopens
nothing.

**The result is read from the latest person's row.** `read_reply` still needs
the thread's message in the transcript (without it the thread never went out),
but it starts after the last `User` entry rather than stopping at the next one.
A steer is a person's row inside the same turn, so the answer is what followed
it; a reopened thread's new turn is read whole.

**A bot's thread is not a delegated task.** `Tools::is_delegate` excludes a
chat whose `botChatKind` is `thread`, even when async delegation is on. Its
result is a turn in the bot's conversation queued by the thread supervisor, and
registering it in the delegation ledger too would wake the bot twice and leave
the two supervisors disagreeing about one chat.

The `create_thread` receipt no longer says "don't message the thread to ask":
a follow-up is exactly that message, and it now comes back.

## Consequences

- A follow-up sent to a finished thread reopens its row (running from the
  moment it reopens, then working), and when its turn ends the bot is woken
  with a `[result for …]` quoting the new answer. The chip stays where the work
  was handed out and turns back to working, as #408 wants.
- A `Steer` sent to a settled thread has no live turn to join: it reopens the
  row under its own message id and `deliver_prompt`'s NotSteerable fallback
  starts the new turn. A `Steer` into a working thread leaves the row open and
  the result reads the post-steer words.
- A continued row whose follow-up command never lands is left open rather than
  sent its original brief again; a later send reopens/continues it.
- A steer into a working thread reports the words after it, not the words
  before the bot's own message.
- With async delegation on, a bot thread has one supervisor and one wake. A
  plain subagent chat still delegates as before.
- A held send (Cloud attachments) reopens the row only when its bytes are safe
  and the command is queued, so the supervisor never sends a second brief while
  the message is still waiting.
