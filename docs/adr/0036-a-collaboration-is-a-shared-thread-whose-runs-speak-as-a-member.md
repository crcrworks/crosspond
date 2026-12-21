# ADR 0036 — A bot invites another bot into a collaboration thread, and identity follows the bot

- Status: accepted
- Superseded by: [0092](0092-a-room-is-the-chat-and-collaboration-and-bot-mail-are-retired.md) — every top-level chat is a room; the collaboration ledger is read-only migration input and old RPCs alias rooms.
- Date: 2026-12-02
- Issue: #159
- Builds on: 0005 (the turn queue), 0006 (a bot's threads), 0008 (bot-to-bot
  mail), 0027 (a question is a durable expectation), 0032 (a bot conversation
  reads as speakers)
- Revises: 0008 decision 1 (an agent only sends from a bot's *own*
  conversation): a collaboration thread is a second place a bot speaks with its
  own identity

## Context

ADR 0008 made loose mail first-class: `message_bot` writes one labelled turn
into the other bot's own conversation, so the sender's words land in the
recipient's transcript — a conversation only that bot and the person were in.
That is right for a heads-up or a one-off question. It is wrong for work the two
bots do **together**: the exchange is interleaved with everything else in the
recipient's conversation, the recipient answers into *its* conversation and the
sender's next answer comes back into *its*, and the person reading either side
sees half the conversation. The more turns a piece of joint work takes, the
less the transcript resembles it.

The person's decision (2026-12-02) was OpenBot's channels model applied here:
when bot A is told "ask B to do X", A should open a **dedicated thread, invite B
into it, and work there** — one shared transcript both bots and the person read
and write in, with each bot still running as itself. A person is a participant,
not a relay.

The pieces exist. A chat is a transcript with a row, its own device and project;
the turn queue is durable and chat-addressed (ADR 0005); a chat's run already
gets an identity through `ZERON_BOT_ID` and its prompt from `bot_prompt`; the
app already reads a bot's speech as a speaker card (ADR 0032). What was missing
was a chat that is nobody's *own* conversation but still has bots in it, and a
rule for whose identity a run in it takes.

## Decision

**A collaboration thread is a chat of the host's conversation, with members, and
each run in it speaks as the member whose turn it is.**

1. **Opening one is a bot's own act.** `StartCollaboration {title, brief?,
   members}` is called from the host's own conversation, like `create_thread`.
   It creates a chat on that conversation's device and project, with
   `parentChatId` = the host's conversation and the new
   `ChildKind::Collaboration`, and records a row in the collaboration ledger
   beside the turn queue: host, members (status `invited` / `member` /
   `declined`), whose turn it is, the bot turns spent, and the budget. The chat
   is titled with the thread's name, so the person's thread list reads what it
   is and where it came from. Nothing is copied into any bot's conversation: the
   shared chat *is* the transcript.

2. **Identity follows the bot, not the chat.** A run in a collaboration chat
   takes its `ZERON_BOT_ID` from the ledger's speaker — the member the turn in
   flight is for — and `bot_prompt` builds that bot's prompt (its identity, its
   memory) plus the collaboration section (the thread, the host, the members,
   how to address one). The chat's own `bot_id` stays the host, so the app draws
   the thread as the host's child and the existing label/speaker rendering
   applies. That identity is the whole run, not only the prompt: the run's
   binding (harness, model, effort, model options, sandbox, access) is the
   speaker's, resolved exactly as its own conversation resolves it — its pinned
   binding, else the device's shared bot default; the folder the run stands in
   is the speaker's home (the chat row's project folder is the host's), so its
   file tools, memory and instructions are its own; and capability — the skills
   attached to it and its MCP servers — resolves from the speaker too. A guest
   that ran on the host's harness, model or folder would be the host answering
   under another name, which is the failure this decision exists to prevent.
   `bot_of_conversation` is unchanged: `message_bot` and
   `create_thread` still need a bot's *own* conversation. A collaboration run
   is marked `ZERON_COLLABORATION`, and the tools that need a bot's own
   authority (mail, threads, tasks, automations, commitments, the model
   registry, the settings surface) are not offered there: the thread grants a
   **voice**, not that authority.

   Because the chat's `botId` is the host and cannot say who answered, the
   engine **stamps each assistant entry a collaboration run writes with
   `speakerBotId`** — the member whose turn it was (`SessionMessageEntry`,
   written by the segment writer the run already uses). It is additive and
   absent elsewhere: a bot's own conversation is one bot, and its chat row
   already says which. The app reads the entry's speaker first and the chat's
   bot second, so desktop and mobile attribute A's and B's speech by name from
   the transcript alone (ADR 0032's speaker model, extended by a field rather
   than by parsing text).

3. **Inviting is one addressed turn per member.** Each invited bot gets one
   `[invitation from <host>]` turn in the shared chat, carrying the brief. It
   becomes a `member` when it first *sends* a turn (`collaboration_say`), not by
   reading the invitation; if it will not join it calls `collaboration_decline`
   and the host reads `[invite declined by <bot>]` with the reason — silence is
   not a decline.

4. **Addressing is structural, and that is the loop prevention.** A turn in the
   thread is written by `collaboration_say {to, text}` and wakes exactly the one
   member it names, as `[collaboration from <sender>]`. Only the chat that *is*
   the collaboration may call it, and the speaker comes from the ledger, never
   from the call: a bot cannot speak with another member's voice, cannot address
   itself, and cannot address a member that declined. There is no broadcast and
   no unaddressed turn, so "two bots talking past each other" has no shape to
   take. ADR 0027's reply expectation still works *inside* a collaboration: the
   addressed turn takes `expectsReply` and the wait is a row whose two sides
   are the pair of bots in this same chat; the recipient's run carries
   `[reply requested: …]` naming `collaboration_say` (`reply: true`,
   `expectationId`) as its answer, and `reply_expectations`, `decline_reply`
   and `cancel_reply` are offered in the thread for the same reason. Answering
   and declining stay in the thread — `message_bot` would write into a member's
   own conversation, the crossing the thread exists to avoid. Both bots call
   from one chat, so every check names the *bot* as well as the chat, and the
   row still closes once. A wait that goes quiet is raised where it was asked:
   the watchdog queues its `[owed]` turn into `sender_chat_id`, so a thread wait
   wakes the asking member *in the thread* (whose body names
   `collaboration_say` to press it) and a mail wait still wakes it in its own
   conversation, because that is where mail was asked. Raising a thread wait in
   the asker's conversation would copy the thread's words out of the shared
   transcript, and neither the thread's answer tool nor its transcript would be
   there. A wait whose thread has closed is not raised anywhere: its words are
   history, not a reason to open the bot's conversation.

5. **The person is a participant.** A message the person sends in the shared
   chat is a normal `QueueMessage`: the engine reads the handle they typed
   (`@Bo`), gives that member the turn, and otherwise the host. Their message
   also restarts the breaker's count, because the thread is a conversation with
   them again.

6. **Turn and session keys stay chat-addressed.** The issue's design direction
   named `(chat, bot)` keying as the general shape. Here a collaboration thread
   wakes **exactly one member per turn** — the addressee — and a bot's own
   conversation is a different chat, so two runs can never share a chat and the
   existing chat-keyed turn queue, session record and run lock already give
   each run its own lane; the bot identity is carried in the run's origin
   (`ZERON_BOT_ID` from the ledger) and on the entries it writes. Splitting the
   keys would add a second address to every queue row, session row and wake
   without a second run per chat to distinguish. If a future change lets a
   thread wake several members at once (a broadcast turn), the key must become
   `(chat, bot)` at the same time: that invariant is what keeps this decision
   safe, and it is the thread's addressing rule, not an assumption about
   politeness.

7. **A circuit breaker, concretely.** `turn_budget` is 12 **consecutive bot
   turns without a person's message**. At the budget the next
   `collaboration_say` is refused, the thread pauses (one pause, recorded on the
   row), and one `[collaboration over budget: <title>]` turn is queued into the
   host's *own* conversation with what to tell the person. A paused thread
   refuses every further turn until the person writes in it. The refusal is a
   tool error the model reads inside its turn, so the escalation is not silent.
   A question and its answer are turns like any other — the expectation path
   adds no side channel — so an interrogation loop is bounded by the same
   budget, and the breaker is what makes the structural addressing safe rather
   than merely tidy.

8. **Mail stays, as the loose channel; work defaults here.** ADR 0008's
   `message_bot` is unchanged — a heads-up, a pointer, one question that closes
   in its answer — but it is no longer where work with another bot travels.
   **The default for a piece of work is a collaboration thread**: handing a bot
   work, being handed work, and everything that takes more than one exchange.
   Both tools' descriptions and the identity prompt say it in those words, so a
   bot reaching for `message_bot` for a back-and-forth is steered to
   `start_collaboration` instead of learning it from the person's impatience.

9. **A person's mention is not a collaboration.** Naming a bot in a chat
   (`@Bo`) keeps exactly the semantics issue #7 gave it: a `[mention]` turn
   handed to that bot, whose answer comes back into the same conversation. A
   mention never opens a collaboration thread and never needs one. The thread is
   how *bots* bundle work between themselves; the person's lightweight reach for
   a bot stays a mention, because a person who wanted a room would make a chat.

10. **Closing is the host's, and keeps the history.** `CloseCollaboration` marks
   the row closed, records when, and archives the chat so no further turn is
   delivered there. Members stay on record: a closed thread is history, not a
   deletion. Other members say what they found and let the host close it.

The app reads the thread by the same rules as any bot conversation: a
collaboration turn is that member's **speaker card** (labelled as the
collaboration's), an invitation is the inviter's, and a decline or a pause is a
backstage notice row, not speech (ADR 0032).

## Consequences

- Joint work has a home the person can open, read whole, and write in, instead
  of two half-conversations. Mail is not removed, only demoted: `message_bot`
  stays the loose one-shot channel, and both tools' words and the identity
  prompt say that work belongs in a thread. A bot that mails a back-and-forth
  instead of opening one is doing the thing this ADR names as wrong — the
  prompt's etiquette is what makes the default reachable before the person has
  to ask.
- A bot's memory, model and skills still apply inside the thread, because the
  run is still that bot's. Its *authority* (threads, tasks, automations, mail)
  does not: work that needs those is done in its own conversation, which the
  collaboration prompt says.
- The breaker is a budget, not a semantic judge: it bounds a runaway thread and
  hands the decision to the person. What a thread is *for* remains the host's
  judgement.
- The ledger is device-local, like the turn queue: a collaboration's turns are
  delivered where its chat is hosted, and the engine refuses to invite a bot
  whose turns run on another device rather than pretending the thread spans
  devices.
- Known gap, named rather than assumed away: the run's identity is read twice —
  once at dispatch, for the binding, folder and capability, and once when
  `drive_run` starts, for the entries' `speakerBotId` — so a person writing in
  the thread in that window could in principle have one read describe another
  member than the other. Closing it means carrying the speaker on the queued
  turn (where `bot_id` already is) and reading it from there instead of the
  ledger; nothing else needs to move, which is why it is deferred rather than
  designed around.
- Trade-off accepted: the shared chat's `bot_id` is the host, so the *chat
  row's* bot is not whose turn it is. The app learns the current speaker from
  the label on each turn; a session record read from the row alone cannot say
  who is speaking without the ledger, which is why the tools that act as a bot
  are filtered by `ZERON_COLLABORATION` rather than by `bot_id`.

## Errata (issue #184)

- **The stamp is an id, so every surface that draws the entry has to name it.**
  Decision 2 settled the attribution and left the naming to the app: the entry
  carries the member's id, and the name comes from the bot rows. One surface
  did that (`screens/chat/session`, the chat page) and the rule was written
  down as if it were the whole job — but a transcript is also drawn in a lane
  tab (`screens/chat/lane_tab`: a side chat, a subagent, and the composer's
  Threads tray, which is where a collaboration thread is opened from), and a
  lane passed no speaker lookup at all. Every answer a member wrote there fell
  back to the speaker card's unnamed "A bot", which is the symptom issue #184
  was filed for. The lookup is now part of the transcript's props in every
  lane (`sessions.speaker_by_id`), and the "the chat's own bot, else nothing"
  fallback is one helper (`sessions.bot_speaker`) rather than a copy per
  screen, so a new surface that draws a transcript inherits both.
- **Turn output is the member's speech; the failure note is turn output.** The
  rows a collaboration run writes are that member speaking — not backstage, so
  no `notice`/`system` row — including the note `DocHost::note_turn_failure`
  writes when a run was interrupted or lost. That note is an assistant entry,
  and it was the one such entry written with no `speakerBotId`: after an engine
  restart inside a thread, the person read an unattributed card while the
  ledger still said whose turn it was. It is stamped with the collaboration's
  speaker like the run's own entries.
- **The id outlives the thread.** Attribution is read when the entry is
  written, not when it is read, so a closed thread's history keeps each
  member's name: the app resolves the stored id from the bot rows it holds and
  never needs the ledger (which is device-local and gatekept by `is_open`) to
  draw a transcript.

## Errata (issue #185)

- **Integrate needs machinery on both sides of the close.** Decision 3 gives the
  host four duties — create, invite, integrate, close — and the close was built
  as the end of the thread rather than the end of the *work*: `close_collaboration`
  archived the chat, and the synthesis lived where the thread lived. The person
  reads their bot's conversation, not the thread it spawned, so the integrate
  step was a duty with nothing to carry it out, and a settled thread could end
  with no result ever reaching anyone. Closing now wakes the host's own
  conversation with one turn labelled `[collaboration closed: <thread>]`,
  carrying who ended it, the closer's reason, where the record is, and the
  thread's last words — the host's own closing speech, which *is* the
  synthesis. The turn is a `bot_turns` row like any other, so a busy host
  conversation defers it rather than losing it.
- **The words are read at the turn's end, not at the tool call.** The host
  normally closes the thread from *inside* it, and its synthesis is written
  after `collaboration_close` returns; a report assembled at the call would
  carry only what had been said before it. The tell is therefore keyed to the
  thread's turn ending (`hostTold` on the row, so it happens once), and a close
  from elsewhere in the same breath reports at once.
- **An ending no bot chose is still an ending.** A person archiving or removing
  a collaboration's chat ends the thread — archiving a shared chat already made
  it undeliverable — so it is recorded as closed, with no `closedBy` and the
  engine's reason, and the host is told the same way. A ledger row left open on
  a chat nobody can read would wait for a thread that is not there.
- **One report, and it survives a restart.** `hostTold` is written with the
  row, and a boot reconcile re-offers the rows still owing one, so a crash
  between the close and the wake does not lose the outcome. A host conversation
  that is no longer on this device (moved, archived, removed) is marked told
  and logged: the outcome is owed once, and this engine cannot wake a
  conversation it does not host.
- **Recall is bounded.** The report carries the host's last two turns in the
  thread, truncated to 2000 characters each, not the transcript: the person has
  the thread, one click away under the conversation, and what they are owed
  here is the outcome.

## Errata (issue #254)

- **The turn's final text is the utterance; `collaboration_say` is the
  hand-off.** Decision 4 read as if the addressed turn *carried* what the member
  said (`collaboration_say {to, text}`), while decision 2's stamp already made
  the run's own entries that member's speech. Both were drawn, so one
  research-and-report turn became two bubbles in a row from the same bot: the
  content under the tool call, then the closing line a bot habitually writes
  ("報告しました") — which in every other chat *is* the utterance, and here was
  meta-narration. A collaboration now follows the ordinary-chat model. The
  turn's final assistant text is the member's utterance in the shared
  transcript, exactly as in any other chat, and `collaboration_say` is the
  addressing and hand-off instrument: `to` plus `expectsReply` / `reply` /
  `expectationId`, with `text` optional and normally absent — a short addressed
  note for the case that genuinely needs one mid-turn. A report is therefore
  written once, in the words the run ends with.
- **A label with no words under it is a hand-off.** An addressed turn is
  `[collaboration from <sender>]`, and since the sender's words are its own
  turn just above, the turn the addressee is woken with normally has an empty
  body. The collaboration section of every run's prompt says how to read that,
  so the instruction lives in the prompt and not as machinery prose in the
  person's transcript; an addressee takes the turn, does the work, and answers
  in its own final message. The app draws such a turn as nothing at all (the
  desktop transcript drops it once the expectation note is stripped): an empty
  speaker card under the real speech would be the second row this change exists
  to remove. A sender that needs words to travel *as addressed words* passes
  `text`, and then it is drawn as that member's card as before.
- **Asking and answering are unchanged in shape.** ADR 0027's wait still
  travels with the hand-off (`expectsReply` opens the row, `reply` +
  `expectationId` close it, `decline_reply` refuses), and the answer is now the
  answerer's final text with the tool call handing the turn back. A wait asked
  with no `text` has no subject of its own: the row names the two bots and the
  thread, and the answer is read where it was written.
- **Joining is what decision 3 made it.** The first turn a guest *sends* joins
  it, and the hand-off is still the act that sends one (`collaboration_say`
  accepts the member, as a delivered non-invitation turn already did); the
  utterance itself is written by the run, not by a tool call, so a guest that
  only writes and hands over is no less a member. Nothing about `bot_turns`,
  the budget, or the identity stamp moves.

## Errata (issue #273)

- **Decision 8's threshold moves: a single question the person is involved in
  is enough.** Decision 8 defaulted work to a collaboration thread at "more
  than one exchange" and left "one question that closes in its answer" to
  mail. The person directed (2026-12-03) that questions to another bot
  basically prefer a collaboration thread, because they read the question and
  the answer in one thread instead of a DM relay split across two
  conversations. The default is therefore a collaboration thread for anything
  with another bot the person is involved in, including one question with one
  answer — the worked case: the person tells a bot "ask @q-a what model Gemini
  4 Neon is", and the bot opens a thread with Q&A rather than sending
  `message_bot`. `message_bot` is now only the loose note the person does not
  need to follow — a heads-up, a pointer, a fact the other bot picks up on its
  own. The bot's identity prompt (`## Other bots`), the collaboration section
  every collaboration run gets, and both tools' descriptions say it in those
  words; the answering path (`reply: true`, ADR 0027's waits) is unchanged.

  **Superseded for one-to-one work by ADR 0078 (issue #470).** The default it
  names is narrowed: one bot handing work to one bot is a chat of the target
  bot's, reached with `message_bot` (`chat`, `createChat` on the first message)
  and continued there, and a collaboration thread is the shared surface for what
  genuinely involves several bots or the person following along — not a single
  question. The thread's own rules, identity and tools are unchanged; only what
  it is the default *for* changed.
