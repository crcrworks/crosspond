# 0058 — A collaboration's outcome says what it is for

Status: accepted (issue #303).
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — rooms are one shared transcript and close is archive; nothing is copied to a host conversation.
Relates to: [0036](0036-a-collaboration-is-a-shared-thread-whose-runs-speak-as-a-member.md) (the host's four duties and
the integrate step), issue #185 (the close wakes the host's own conversation),
issue #159 (collab content does not leak into DMs).

## Context

ADR 0036 gave the host four duties — create, invite, integrate, close — and
issue #185 gave the last a surface: a closed thread wakes the host's own
conversation with `[collaboration closed: <title>]`, the reason, where the
record is and the thread's last words, and the host tells the person.

For one kind of thread that turn is pure overhead. Observed in production
(2026-12-04): the person asked the dev bot whether the `settings` bot could
register a project; the dev bot opened a collaboration with `settings`;
`settings` investigated and concluded in the thread (project registration is
person-only by design); the thread closed and the dev bot then spent a whole
model turn re-telling exactly what was already written where the person had
watched it. The relay adds no information, costs latency and a turn, and the
person reads the same conclusion twice.

But this is not a property of closing, and the guest cannot judge it: whether
the outcome was the answer or material for further work depends on why the
thread was opened, which only the host knows. Deciding at close time would have
the guest guess the host's intent.

## Decision

1. **The host declares the outcome's role when it opens the thread.**
   `StartCollaboration {outcomeMode}` takes `input` (the default, today's
   behaviour) or `passthrough`; the row carries it (`outcomeMode`) so a restart,
   a reconcile or a later close reads the same declaration. An unknown mode is
   refused rather than read as the default — reading it as `input` would give
   the host a turn it did not ask for, and reading it as `passthrough` would
   swallow an outcome it wanted. Nothing changes it after the open.
2. **`passthrough` makes the close the answer.** On close the engine does not
   enqueue a host turn. It reads the thread's last words (the same
   `closing_excerpt`/`collaboration_closing_words` rule the wake uses — the
   closing run's synthesis, host-only when the host spoke last) and writes one
   assistant entry into the host's *own* conversation: "The collaboration with
   …, closed.", the words quoted under their speaker's name, the reason, and
   the thread's chat. The entry's id is derived from the collaboration
   (`collab-outcome-<id>`), so one close produces one message; `hostTold` is
   set as for any close. It is written as the chat's own assistant entry — no
   `speakerBotId`, exactly as a run in that conversation writes — because it is
   the host's close, not a member speaking in a DM (issue #159).
3. **Anything less than an outcome wakes the host instead.** The pass-through
   declines and the ordinary `[collaboration closed: …]` wake runs when there is
   no outcome to quote: the person archived or deleted the chat (`closedBy`
   absent), the thread's last turn was stopped or failed
   (`lastTurnFailure`), no assistant entry exists to quote, or the host's
   conversation cannot be opened. A declined invitation already wakes the host
   inside the thread (`[invite declined by <bot>]`) and is untouched. Silence is
   not an acceptable end in either mode.
4. **The deferral is the one ADR 0036 already has.** A close made by the host's
   own turn in the thread still waits for that turn's end, because the words to
   carry are the ones it is writing; no new waiting state, timer or retry is
   introduced.
5. **Both modes are documented where a model chooses and where it closes.** The
   `start_collaboration` tool description and the bot identity prompt say which
   mode fits which reason (pure delegation → `passthrough`, result the host goes
   on to use → `input`), and the collaboration prompt says what closing does in
   *this* thread, so a host in a `passthrough` thread writes the answer there
   instead of planning a second telling.

## Consequences

- The production scenario ends without a relay turn: the person sees the
  closer's words with attribution, and the host spends no model time on it.
- The person can still answer in the host's conversation; that message wakes the
  host as usual, with the posted outcome above it as context.
- A host that declares `passthrough` and then closes without having said the
  answer in the thread gets its own earlier words (or the guest's) quoted. The
  mode is a promise about the thread, not a guarantee about the model; the
  prompt says the answer has to be complete before the close.
- Free-text `[collaboration closed: …]` turns and the mechanical post never
  both happen for one close: either the outcome is posted or the host is woken.
