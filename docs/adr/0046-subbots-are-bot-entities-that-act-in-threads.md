# 0046 — A subbot is a bot entity that acts in threads, and the person never talks to it

- Status: accepted (the model; the mechanism lands in #239–#244, which revise the
  ADRs mapped below)
- Date: 2026-12-03
- Issue: [#238](https://github.com/crcrworks/crosspond/issues/238)
- Amends: [0006](0006-bot-child-threads.md), [0009](0009-mvp-bot-ui.md),
  [0011](0011-bot-memory-files-and-search-index.md),
  [0012](0012-a-bot-works-in-its-home.md),
  [0016](0016-a-bot-conversation-owns-the-right-sidebar.md),
  [0019](0019-memory-write-timing.md),
  [0021](0021-lightweight-workflows.md) (workflows),
  [0022](0022-one-bot-s-settings-and-every-bot-s.md) (settings),
  [0022](0022-task-entity.md) (tasks), [0023](0023-per-bot-capability.md),
  [0028](0028-one-stage-several-independent-executions.md) (one stage, several
  executions), [0028](0028-a-bot-s-pane-edits-its-own-thread-models.md),
  [0029](0029-tasks-are-shown-where-the-work-is.md),
  [0030](0030-a-thread-runs-where-it-was-placed.md) (placement),
  [0030](0030-a-child-runs-the-model-its-role-names.md) (role-named model),
  [0030](0030-a-verdict-scores-its-rubric-and-a-child-reports-findings.md)
  (verdict), [0034](0034-a-bot-pane-s-model-rows-say-values.md) (the pane's
  model rows), [0037](0037-a-bot-is-an-identity-a-chat-a-conversation-a-thread-work.md)
- Supersedes in part:
  [0021](0021-a-thread-runs-a-registered-model-entry.md) — a purpose label stops
  being how a role is routed (the registry stays as the model catalog a subbot's
  configuration picks from) — and
  [0025](0025-output-contracts-and-a-separated-judgment.md) — the engine-built
  judging chat gives way to the reviewer subbot's own thread.
- Children: [#239](https://github.com/crcrworks/crosspond/issues/239) entity +
  lifecycle, [#240](https://github.com/crcrworks/crosspond/issues/240) workflow
  execution, [#241](https://github.com/crcrworks/crosspond/issues/241)
  management UI, [#242](https://github.com/crcrworks/crosspond/issues/242) woven
  timeline, [#243](https://github.com/crcrworks/crosspond/issues/243) purpose
  label removal, [#244](https://github.com/crcrworks/crosspond/issues/244)
  read-only viewer.

## Context

Crosspond already has the three pieces the design needs, but they are pinned to
the wrong noun.

**The actor is always "the bot".** A thread is an ordinary chat carrying the
bot's `botId`, and everything a run needs — prompt, memory, skills, MCP servers,
instructions, binding — is read from the bot's row
([ADR 0006](0006-bot-child-threads.md) §2–3,
[ADR 0023](0023-per-bot-capability.md) §5,
[ADR 0037](0037-a-bot-is-an-identity-a-chat-a-conversation-a-thread-work.md) §1).
So a thread can be many things, but never a *different* actor: every thread of a
bot is the same voice with the same capability, whichever job it was started
for. The only per-thread difference the ledger can express is the model, through
a purpose label ([ADR 0021](0021-a-thread-runs-a-registered-model-entry.md)),
and a label routes a model and nothing else — not instructions, not skills, not
capability, not memory.

**Review is a chat the engine invents.** [ADR 0025](0025-output-contracts-and-a-separated-judgment.md)
§4 builds a judging chat when a stage asks for a judgment: same harness and
model as the work, `read-only`, `supervised`, no bot, stamped with
`ZERON_WORKFLOW_JUDGE`. Its separation is real but thin — identity is a marker
the engine writes and a comparison of chat ids (§5) — and it is deliberately
ephemeral: it remembers nothing between stages, it cannot accumulate review
expertise, and the person never sees who the reviewer is. ADR 0020 already calls
a thread "a worker with no threads of its own"; the word was right before the
entity existed.

**A role is a preset, not an actor.** The purpose-label registry
([ADR 0021](0021-a-thread-runs-a-registered-model-entry.md),
[ADR 0022](0022-one-bot-s-settings-and-every-bot-s.md),
[ADR 0026](0026-a-shared-bot-default-above-the-harnesss-own.md),
[ADR 0028](0028-a-bot-s-pane-edits-its-own-thread-models.md)) models a role as
"a model preset with a name" — a starved predecessor of what a role actually is:
an identity that does a kind of work, over and over, across tasks.

Issue #238 settled the reframing with the person on 2026-12-03. This ADR records
the model and, because the affected decisions are spread over a dozen ADRs, the
revision map the children (#239–#244) execute.

## Decision

1. **A subbot is a bot entity that never speaks to the person.** It has the same
   kind of identity a bot does — a name and handle, model configuration,
   instructions, memory, skills, capabilities — and it acts only inside threads
   it is given, speaking to other bots. It owns no user-facing chat, is never a
   row of the sidebar, and nothing it says is delivered to the person directly;
   what the person reads is the bot's account of the work, plus the threads it
   weaves.

   It is **not a new executor**. The engine keeps its two executors — a bot and a
   chat — and a subbot adds no scheduler, queue or state machine of its own. It
   is identity and configuration, resolved into a run the same way a bot's
   identity already is.

2. **Every bot has a `worker` subbot, and today's thread execution is that
   case.** A thread with no more specific subbot named runs the bot's `worker`,
   which by default inherits the parent bot's model configuration. So the
   migration is a reframing, not a breakage: an existing thread reads as a
   `worker` run, no transcript moves, and a bot that never configures a subbot
   behaves as it does now. "Inherit the parent bot's model" is an explicit
   option on a subbot's model configuration, not an absence of one.

3. **The subbot carries the identity a thread runs.** Model configuration
   (including the inherit-parent option), instructions, memory, skills, MCP
   servers and capabilities are the subbot's, and a run in a thread resolves them
   from the subbot rather than from the bot whose `botId` the chat carries. A
   capability may be narrower than the parent's — a reviewer that is
   `read-only` is the first case — and never wider. The parent bot remains the
   ceiling: nothing a subbot is configured with can reach past what the bot's
   own configuration and access allow.

4. **A subbot is owned by one bot or shared by many.** Ownership is scope, like
   the registry's shared/own entries: a bot's own subbot answers only for that
   bot, a shared one (one `implementer` serving every dev bot) answers for every
   bot that binds it. A shared subbot is account-level, with one identity across
   the bots that use it; whether it has one memory, one per bot it acts for, or
   none is its memory policy ([amendment 2026-12-03](#amendment-2026-12-03-memory-policy-is-part-of-the-definition)).

5. **Role binding is the account's, and a workflow names only roles.** The
   account's settings map roles (`implementer`, `reviewer`, …) to subbots; an
   unassigned role falls back to the acting bot's `worker`. A workflow template
   declares the roles its stages need and never names a subbot, so the same
   template runs under whatever binding the account has. This is what replaces
   purpose-label routing: a role is filled by a subbot, and the subbot's model
   configuration — not a label — decides the model. (The map lived on each bot,
   then per workflow as well; [the 2026-12-05 amendment](#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365)
   is where it moved to the account and the extra levels went.)

6. **Threads stay, and they are venues, not actors.** A thread is the instance
   of one piece of work: one thread per task, closed when the task's work
   completes, kept afterward as reference. A task holds its threads
   ([ADR 0022](0022-task-entity.md)); closing a task still ends the container,
   not the record. What changes is who acts inside: subbots do.

7. **Implement and review are separate threads, never one thread doing both.**
   A task's implementation and its review happen in two threads of the same task,
   driven by two subbots through role binding. The review thread is
   **context-clean**: it never contains the implementer's working context, and it
   never carries another task's. It receives the evidence — the diff, the test
   results, the implementation report — as its brief and its inputs, not the
   implementer's transcript. Within one task the review thread persists across
   review rounds, because a reviewer must remember its own findings to verify a
   fix; across tasks it is fresh.

8. **Verdict identity is structural.** A verdict counts only when it comes from
   the reviewer subbot's thread: the run's ledger records the thread and the
   subbot, and the engine refuses a verdict from the thread that did the work —
   the same guarantee ADR 0025 §5 gave, now carried by identity rather than by a
   chat id comparison against an engine-created chat. The implementer's thread is
   not offered the verdict tools at all, so "the worker cannot judge its own
   work" stops being a check that has to be right and becomes a capability the
   implementer does not hold. The engine still validates shape, not quality
   ([ADR 0021](0021-lightweight-workflows.md) §4): whether the work is any good
   stays with the reviewer and the skill, and the ledger keeps the reason, the
   inputs and the scores ([ADR 0030](0030-a-verdict-scores-its-rubric-and-a-child-reports-findings.md)).

9. **Execution is bot-to-bot turn passing over the machinery that exists.** The
   implementer's result, the review request, the reviewer's verdict and the fix
   round are turns on the existing queue and mail paths
   ([ADR 0005](0005-bot-turn-queue-and-wake-labels.md),
   [ADR 0008](0008-bot-to-bot-mail.md),
   [ADR 0027](0027-a-question-between-bots-is-a-durable-expectation.md)), not a
   new protocol. The engine stays the thin machine — ledger, state transitions,
   gates — and there is no hidden context: every context a task runs in is a
   thread a person can open and read.

10. **Memory has three layers, and a write goes to the one that owns it.**
    (a) A subbot's memory is cross-task expertise and persists on the subbot, when
    it keeps one at all — the policy is part of its definition, and a
    reviewer-type subbot deliberately keeps none
    ([amendment 2026-12-03](#amendment-2026-12-03-memory-policy-is-part-of-the-definition));
    (b) a task's thread context lives for the task and dies with it; (c) the
    default `worker` writes to the parent bot, because that is whose knowledge it
    is. A shared subbot's memory holds what it learned as a subbot — not a task's
    transcript and not a bot's private files — so sharing it does not become a
    channel between bots.

11. **Presentation is a separate concern.** The task detail weaves the implement
    and review threads into one timeline, so the person reads one flow while
    execution stays cleanly separated ([ADR 0029](0029-tasks-are-shown-where-the-work-is.md),
    child #242). Separation is an execution fact, not a reading burden.

12. **Management is account-level, and visibly never-user-facing.** Subbots are
    managed in Settings, near Bots, and each bot's sidepane assigns the subbots
    that fill its roles; a role with no binding falls back to `worker`. There is
    no subbot row in the sidebar and no subbot conversation anywhere. A read-only
    workflow viewer — roles, the mapping, and run state in-app — is a later,
    separate slice (#244).

## The revision map

The map is the point of this ADR: it says, for every thread-centric decision,
whether subbots re-read it, replace it, or leave it alone, and which child does
the work. "Holds" means nothing in that ADR changes; "amended" means the decision
stands but its subject becomes a subbot (or its surface gains the binding);
"superseded in part" means the stated mechanism is replaced while its guarantee
is kept.

| ADR | What it says today | What the subbot model does to it | Child |
| --- | --- | --- | --- |
| [0006](0006-bot-child-threads.md) | A child thread is a chat carrying the bot's `botId`, and inherits the bot's identity and binding | Holds in shape — a thread is still an ordinary chat, a brief still goes out once, a result still returns as a turn. Its §2–3 read "the subbot": the run resolves the subbot's identity and configuration, whose default (`worker`) inherits the bot's | #239 |
| [0009](0009-mvp-bot-ui.md) | Bots are a sidebar section; threads ride the tray and the archive | Holds. Subbots are never a row and never a bot row; the archive still lists threads, now with the subbot that ran each | #241 |
| [0011](0011-bot-memory-files-and-search-index.md) | A bot's memory is files plus a search index | Amended: a third owner of memory exists (the subbot), with the same file-and-index shape; the bot's own memory is untouched. Which of the two a run reads is the subbot's memory policy, and a reviewer-type subbot reads neither ([amendment 2026-12-03](#amendment-2026-12-03-memory-policy-is-part-of-the-definition)) | #239 |
| [0012](0012-a-bot-works-in-its-home.md) | A bot works in its home, and its threads share it | Amended: a thread runs the subbot's home and skills; the `worker`'s home is the parent bot's, so an unconfigured bot is unchanged | #239 |
| [0016](0016-a-bot-conversation-owns-the-right-sidebar.md) | The bot's pane holds identity, running threads, automations, the archive, and its settings | Amended: the pane's ops/settings views gain the bot's role → subbot assignment; running threads name the subbot that ran them | #241 |
| [0019](0019-memory-write-timing.md) | Memory is written when knowledge is created; a thread's result turn is the extraction hook | Amended: the hook routes by owner — a `worker` result writes to the parent bot, a distinct subbot's to the subbot | #239 |
| [0020](0020-thread-first-bot-coordination.md) | A bot coordinates in its conversation and works in threads; a thread is "a worker with no threads of its own" | Holds, and gains its noun: that worker is the `worker` subbot. The work boundary and the brief discipline are unchanged | — |
| [0021 workflows](0021-lightweight-workflows.md) | A workflow is stages a skill walks; the stage is the only state; a judged stage gets a verdict | Amended: the template declares the roles a stage needs; `implement` and `review` run in separate subbot threads, and the judgment arrives as the reviewer's verdict rather than an engine-built chat | #240 |
| [0021 model entry](0021-a-thread-runs-a-registered-model-entry.md) | A spawn names a purpose label; the label routes a model preset | Superseded in part: role → subbot binding replaces label routing, and the subbot's model configuration (with inherit-parent) decides the model. The registry survives as the device model **catalog** a subbot's configuration picks from, and its own/shared scope is the shape subbot sharing reuses | #239, #243 |
| [0022 settings](0022-one-bot-s-settings-and-every-bot-s.md) | One bot's settings in its pane, every bot's on the Bots page, with purpose labels edited there | Amended: Settings gains a Subbots section beside Bots; the per-bot surface gains role assignment — which the [2026-12-05 amendment](#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365) then moved to the account's, on the Bots page (issue #365). One editor per entry holds, for bindings | #241, #365 |
| [0022 tasks](0022-task-entity.md) | A task holds threads; `start_task` starts exactly one thread and records the task | Amended: a task holds the implement thread and the review thread; the ledger's status vocabulary and its "data, not an executor" rule are unchanged | #240 |
| [0023](0023-per-bot-capability.md) | Skills and MCP servers are attached per bot, and a bot's threads inherit them | Amended: the attachment and its ceiling stay on the bot, and the subbot holds the narrower set a run is stamped with. A read-only reviewer is least capability by construction, not by a check | #239 |
| [0025](0025-output-contracts-and-a-separated-judgment.md) | A stage hands over a deliverable; a judgment comes from another context, built by the engine as a read-only chat | Superseded in part: the reviewer subbot's thread replaces the constructed judging chat; the deliverable contracts, the verdict-as-a-row and "the context that did the work cannot judge it" are kept and strengthened (decision 8 above) | #240 |
| [0026](0026-a-shared-bot-default-above-the-harnesss-own.md) | A bot's own turns resolve pinned binding → shared bot default → harness default; a thread resolves the registry's `default` | Amended in part: the bot half holds; the thread half resolves the `worker` subbot, whose model configuration defaults to inherit-parent — so the shared thread default stops being the resolver and the registry stays a catalog | #239 |
| [0028](0028-a-bot-s-pane-edits-its-own-thread-models.md) | The pane's Model group edits the bot's thread models (its own `default` and purpose labels) | Amended: the pane's rows become the bot's two models (its own and its `worker`'s) — role assignment moved to Settings → Bots when the binding became the account's ([amendment 2026-12-05](#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365)); each subbot's model is edited where the subbot is managed | #241, #365 |
| [0028 one stage](0028-one-stage-several-independent-executions.md) | A stage fans out into engine-built child chats, and the machine joins them | Amended in part: the judging context this ADR describes gives way to the reviewer subbot's thread; the fan-out, each child's own report and the join hold | #240 |
| [0029](0029-tasks-are-shown-where-the-work-is.md) | A task's chip strip over the composer (already superseded by 0034's deck) and the pane's Tasks card; the task detail is a read | Holds; what 0046 changes is the task detail's read, which becomes the woven timeline of the implement and review threads | #242 |
| [0030 placed](0030-a-thread-runs-where-it-was-placed.md) | A thread is hosted on the device named at birth, is never moved, and a projectless thread finds the bot's home there | Amended in part: placement still decides where the run happens, but the host must also find the subbot's identity — its home, memory and skills — there; the cross-device answer belongs to #239 | #239 |
| [0030 role model](0030-a-child-runs-the-model-its-role-names.md) | A fan-out child or judge runs the model its purpose label names, resolved through the registry | Amended: a role is filled by a subbot and the subbot configures its model; the registry is the catalog that configuration picks from. Fan-out children keep their per-child naming until #243 migrates it | #239, #243 |
| [0030 verdict](0030-a-verdict-scores-its-rubric-and-a-child-reports-findings.md) | A verdict scores its rubric and a child reports findings; the verdict row is the record | Amended: the row also records the thread and the reviewer subbot that wrote it, which is what makes the identity structural | #240 |
| [0052](0052-a-review-is-the-reviewer-subbots-thread.md) | A review is the reviewer subbot's thread; `workflow_review` resolves the `reviewer` role through the bot's own row, else its `worker` | Amended: the binding it resolves is the **account's** (one per role), not a bot's row's ([amendment 2026-12-05](#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365)). The thread, its persistence and the verdict's identity stand | #365 |
| [0034 pane rows](0034-a-bot-pane-s-model-rows-say-values.md) | The pane's Model rows say values, not the resolution rule | Amended via 0028: each of the pane's two model rows says the value it holds (the bot's model, the worker's), and a role's row in Settings → Bots says the subbot bound to it ([amendment 2026-12-05](#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365)) | #241, #365 |
| [0037](0037-a-bot-is-an-identity-a-chat-a-conversation-a-thread-work.md) | A bot owns identity; a chat is a conversation; a thread is work, and a bot's threads run the bot's identity | Amended: a bot owns chats and identity as before, but a thread's actor is a subbot; a subbot never owns a user-facing chat. The bot's own conversations keep running the bot's identity | #239 |

**Hold unchanged, deliberately.** [0004](0004-bot-layer-attachment-and-reactivity.md)
(a bot's identity is assembled from its layer), [0005](0005-bot-turn-queue-and-wake-labels.md)
(the durable turn queue — the subbot's passing rides it), [0007](0007-bot-mentions.md),
[0008](0008-bot-to-bot-mail.md) (loose mail between bots),
[0011](0011-a-bot-conversations-model-picker-reads-its-binding.md) (a bot's own
conversation picker still reads and writes the bot's binding; what a thread's
picker edits under a subbot is #239/#241's to say),
[0015](0015-bot-threads-ride-the-native-subagents-tray.md) (a thread is a child chat
in the native tray), [0021 speakers](0021-a-bots-conversation-is-speakers-drawn-as-cards.md)
(two voices in one chat are speaker cards — the woven timeline reuses it),
[0024](0024-cards-keep-a-rhythm-and-mail-cards-no-note.md), [0027](0027-a-question-between-bots-is-a-durable-expectation.md)
(a question between bots is a durable expectation),
[0031](0031-a-fan-out-child-runs-where-the-caller-says.md) (a fan-out child is
still an engine-built chat whose `cwd` the caller names; #240 changes the
implement/review path, not fan-out, and #243 revisits label-named children),
[0032](0032-a-bot-conversation-reads-as-speakers-and-its-machinery-folds-backstage.md),
[0034](0034-the-composers-deck-lists-tasks-beside-the-threads.md),
[0036](0036-a-collaboration-is-a-shared-thread-whose-runs-speak-as-a-member.md)
(a collaboration's runs speak as a bot member; whether a subbot may be a member
is not decided here), and [0043](0043-the-sidebar-tree-is-chats-and-a-thread-is-never-a-row.md)/[0044](0044-the-sidebars-tree-sits-on-one-grid-and-plus-opens-the-empty-chat.md)/[0045](0045-a-bots-main-conversation-is-its-row-not-a-row-under-it.md)
(the sidebar tree; subbots add no row).

## Consequences

- A role becomes an actor with a past. A reviewer that has reviewed twenty tasks
  is a different reviewer from one built fresh per stage, and the person can say
  which reviewer a bot uses. That is the main gain over the ephemeral judging
  chat, and it is why the review thread, not only the reviewer, persists within a
  task.
- The strongest guarantee gets cheaper: "the context that did the work cannot
  judge it" no longer depends on the engine constructing a chat and comparing
  ids. The implementer's subbot does not hold the verdict tools, so there is no
  call for an honest model to make and no forgery for a dishonest one to attempt.
- The engine gains no third executor, no scheduler and no hidden context. What it
  gains is a resolved identity per run (which subbot, which thread) and a gate
  that reads it. A subbot that is misconfigured is a refused run with a name in
  it, not a silent fallback to `worker`.
- Backward compatibility is by construction: `worker` with inherit-parent is what
  an unconfigured bot's threads already are. Existing threads, judge chats
  written under ADR 0025 and purpose-label entries are read as they are; nothing
  is rewritten on upgrade.
- Purpose labels stop being the router but not the catalog: the device's model
  list, its shared/own scopes and the pickers that write them stay, and subbot
  configuration picks from them. #243 removes the *routing* surface, not the
  catalog.
- A shared subbot is a real trust boundary. Its memory must not become a channel
  between the bots that share it (decision 10), and its capability must not be
  wider than the narrowest bot that binds it. Both are #239's to specify; this
  ADR only refuses the alternative where sharing means inheriting whichever
  parent asked last. #239 spelled the memory half as the per-bot site scope of an
  `own` memory ([amendment 2026-12-03](#amendment-2026-12-03-memory-policy-is-part-of-the-definition)).
- Cost: a task now spends two threads where it spent one, and its review thread
  lives as long as the task. The implementer's transcript is no longer carried
  into review, which is the point — the evidence is the diff, the test results
  and the report.

## Deferred to the children

These are mechanism questions this ADR deliberately does not answer, and each has
an owner:

- **#239**: the subbot row (id, name, handle, scope, model configuration with the
  inherit-parent option, instructions, memory root, skills, capabilities), where
  its home and memory live on a device, how a shared subbot's home works when the
  bots that bind it live on different devices — and when a thread is placed on
  another device (ADR 0030), which must find the subbot's home there — the done
  state, and the "refused by name" rules.
- **#240**: which chat starts the review thread and how the evidence and the
  verdict travel as turns, the exact tool set each role's thread is offered, how
  the review thread persists across rounds, and how a task's two threads are
  recorded against it.
- **#241**: the Settings section and the pane's role-assignment surface; the
  one-editor-per-entry rule for bindings.
- **#242**: the woven timeline's read and its rows (speaker cards, evidence,
  verdict, rounds).
- **#243**: the migration order and what happens to existing purpose-label entries
  and to fan-out children named by label.
- **#244**: the read-only viewer.

## Alternatives

- **Extend purpose labels to carry instructions, skills and capability.** A label
  is a row in a model registry: no memory, no threads, no identity, no owner. It
  would become a subbot with a worse name and no lifecycle, and the registry
  would stop being a catalog.
- **Keep the engine-built judging chat and only give it a model label.** That is
  what exists; it cannot accumulate review expertise, its identity is a marker the
  engine writes, and the person cannot name or configure the reviewer.
- **Make each role its own bot.** Bots are user-facing: every role would need a
  conversation, a sidebar row and a mail address, and a shared reviewer would be
  one bot many bots talk to — a bot-to-bot org chart where the person expected one
  bot's workflow.
- **Let the implementer's own thread review on a second model.** The separation is
  the guarantee; a different model in the same context still sees the reasoning it
  is asked to check.

## Amendment (2026-12-03): memory policy is part of the definition

Decision 3 gives a subbot memory without saying what it is. It is not one thing.
A subbot that does the work and a subbot that judges it want opposite defaults,
and the difference is structural, not a preference — so the policy is a field of
the definition, chosen when the subbot is made (`memory`: `inherit` | `own` |
`off`, default `inherit`), not a device-wide setting and not something the run
decides.

**`inherit` — the `worker`, and every subbot nobody configured.** The run reads
and writes the parent bot's `MEMORY.md` and `memory/`, which is exactly what a
thread of that bot always did. This is the migration: an existing bot, an
existing thread, an existing memory folder, unchanged. Naming the `worker` is
naming the bot, so `ConfigureSubbot` refuses a memory policy on it by name; its
memory is edited as the bot's files.

**`own` — an implementer-type subbot.** Its own `MEMORY.md` and `memory/` in its
own home, kept across the tasks it does. Craft knowledge is a good fit: doing the
work repeatedly makes a subbot better at it, and there is no fairness to protect
— an implementer that has seen this repository is more useful, not more biased.

Its knowledge is then two kinds, and they live apart:

- **Craft** — how to do this sort of work well — is the subbot's, at the top of
  its `memory/`, and travels with it to every bot it works for.
- **Site knowledge** — how one bot's sites, repositories and people work — is
  scoped to (**subbot × parent bot**), filed under `memory/<botId>/`. A shared
  `implementer` serving three dev bots learns three different sets of local
  truths; letting one leak into another's work is the failure this prevents.

An `own` subbot that is *not* shared has one bot, so its knowledge has nowhere
else to travel and the split collapses into one folder — the prompt says nothing
about per-bot scoping. The scope is a property of the pair, so it appears only
where the pair is ambiguous.

**`off` — a reviewer-type subbot.** No memory at all: no `MEMORY.md` to read, no
`memory/` to write, and its home is made without either. Each task is judged from
the evidence in front of it, and the asymmetry is the reason:

- **The marginal value is low.** A review is bounded by an evidence contract —
  the deliverable, the brief, the rubric, the diff. What a previous task taught
  does not enter the verdict, which is why the reviewer's confidence does not
  depend on remembering.
- **The risk is real.** A reviewer is where task-specific facts would do the most
  damage if they leaked across tasks: a known-bad pattern from task A becomes an
  unearned suspicion in task B, and a verdict is exactly the output nobody else
  checks. Memory would not make the reviewer see more; it would make it see the
  last task.
- **Restrictive first is cheap, the other way round is not.** Turning memory on
  later is a field on a row; turning it off after a reviewer has accumulated
  associations means arguing with what it already believes.

Within one task the reviewer is not amnesiac: the review thread is task-lifetime
and its transcript is the round's history, so continuity across rounds is the
thread's, which is where a task's state belongs anyway.

If reviewer memory is ever turned on, two things are the floor rather than
polish: a write discipline that admits only generalised lessons and never a
task, repository or person identifier, and a citation requirement that every
finding names its evidence. Under those, contamination degrades the reviewer
into one that raises an extra doubt — a fix round — rather than one that misses
a defect. Without them, `off` is the honest default.

**What the run reads follows the policy, not the folder.** A run's working folder
is still its identity's home — the `worker`'s is the bot's, a subbot's is its own
(home cwd, decision 3) — while its memory may be another folder's. So memory is
resolved separately from `cwd`, and `memory_search` answers for the policy:

- a `worker` (or an inheriting subbot) searches the parent bot's memory;
- an `own` subbot searches its own;
- a subbot with `off` is refused **by name**, saying it keeps none — an empty
  listing would read as "knows nothing yet", which is a different claim;
- a shared subbot that inherits has no single answer (its memory is whichever bot
  it acts for), so a query by its bare id is refused and the acting bot's id is
  what to ask for. A run always knows its own, and searches that.

A row written before this amendment, or one whose `memory` value this device does
not recognise, reads as the narrowest reading (`off` when the value is present but
unreadable, `inherit` when the field is absent): an old row behaves as it did,
and a newer peer's unknown policy never silently hands a subbot its parent's
whole knowledge.

**Assignment of policies to roles is not this ADR's.** A role's policy comes with
the management surface that lets a person choose it (#241); the entity and its
enforcement are here. Nothing in the engine reads a role name to decide memory —
only the row.

## Amendment (2026-12-04): the `worker` is a row a person can see, and a role says where it comes from

Decision 1 makes every bot's `worker` implicit — an identity that exists whether
or not a row does. Surfaces took "implicit" to mean "absent": Settings → Subbots
listed the rows with definitions and left the worker out, so the page that claims
to list the account's subbots listed everything except the one every thread
actually runs, and the pane's role rows named a subbot without saying which
workflow asked for that role. Both are the same mistake — the truth kept in the
engine and not spoken where the person decides — and this amendment corrects the
surfaces, not the model.

**The worker is listed, and listed as the default.** `ListSubbots {workers}`
answers every live bot's `subs::worker` row first, then the rows with definitions;
a bot's worker is where its identities begin. Asking for workers only adds rows:
a worker whose bot is no longer live (archived, or a row this device cannot
read) stays in the tail as it did before, so archiving a bot never loses the one
place its worker's model was set. The page says the two things the
worker is: **Default** ("a thread that names no subbot runs it"), and, in place of
each control the engine refuses by name, the reason — no retire (the default
would go missing), no name field (the name is reserved, and renaming is refused by
name rather than leaving a phantom under the worker's id), no memory pick (the
worker's memory is its bot's). Its model and read-only capability, which
`ConfigureSubbot` does allow, stay editable: the page offers what the engine
allows and says what it does not, because a control that fails on click teaches
the person nothing about the rule.

**A role row names the templates that ask for it.** `bots.roles` answers, per
role, the ids of the workflow templates that name it (`development` and any the
account wrote), deduplicated and in library order; the pane's row says `from
development`. A binding whose role no template names any more says so instead of
naming a workflow that no longer asks for it, and stays listed so it can be
cleared — the same "refused by name, never silently replaced" rule decision 5
gives a retired subbot. The templates are read once per pane and handed to the
rows; no row asks the engine for its own.

Nothing here widens what a subbot may do: the worker's capability is still its
bot's, and a role binding still decides only *who acts*. A role's binding
becoming per-workflow — the same role name in two templates filling two subbots —
is not this amendment; it changes `SetBotRole`'s data model and needs its own.

## Amendment (2026-12-04): the settings conversation is a surface too (issue #306)

`CreateSubbot`, `ConfigureSubbot` and `SetBotRole` were the app's: a person
clicked the rows in, and #241's pane was the only place to do it. A bot that
develops needs a subbot per role, which made "make a bot that develops" an app
errand in the middle of a conversation — and until #304's `add_project` the
project was an app errand too, so the last click was the folder. So the surface
a conversation already
has for bots — the settings bot's own conversation, gated exactly as `CreateBot`
is (`settings_caller`) — carries the subbot lifecycle now, as `create_subbot`,
`configure_subbot`, `set_bot_role` and `list_subbots`.

Two consequences are worth stating because the code enforces them:

- **The settings surface edits any subbot**, not only its own. It is the
  surface that makes rows for other bots, which the app's caller always could;
  another surface would still be held to what it may act for, and no other
  surface passes the gate at all. The capability ceiling does not move: a
  subbot is still clamped to the bot it answers for, so configuring one from
  Settings cannot widen an identity past its owner.
- **Retiring stays the app's.** `SetSubbotDone` is not exposed as a tool: a
  done row is the person's decision, and old threads keep resolving it. A tool
  that could retire an identity would be a delete with a softer name.

The names are the surface's, not the engine's: the tools resolve a bot or a
subbot by id or by the name a person used, and mint a fresh subbot id, while
every refusal — a taken id, another bot's own, the reserved `worker`, a skill
outside the parent's ceiling — remains the RPC's, in its words.

One field has to be asked for rather than omitted: a model left out of
`configure_subbot` is the model the subbot keeps, so handing it back to its
bot's is `inheritModel` (`{ "inheritParent": true }`), not silence. A rename
follows `create_subbot`'s rule — a name another row answers to is refused with
that row, its own name in any case excepted — and the reserved `worker` is a row
every listing shows (the amendment above), so the tools say that instead of
claiming it never appears.

## Amendment (2026-12-05): a role binding is per workflow, and the settings follow the bot's templates

> **Superseded in part by the 2026-12-05 amendment below (issue #365).** The
> binding is the account's again, keyed by role alone: the per-template level and
> the **Every workflow** fallback this section introduced are removed. What still
> holds: the template never names a subbot, and a role nobody bound runs the
> acting bot's worker.

Decision 5 said the bot's settings map roles to subbots, one binding per role
name. That holds while a bot carries one workflow and breaks as soon as it
carries two: a `reviewer` in a development template and a `reviewer` in a
template the bot wrote are the same word for two different jobs, and the flat map
had one row for both — so binding one silently rebound the other, and the pane's
list was a union of role names with no way to say which workflow asked for what.
The amendment the 2026-12-04 section deferred is this one.

**The binding's key is `(template, role)`.** `RoleBinding` gains
`template: Option<String>`, the workflow's id, and a binding naming none is the
bot-wide fallback for the role name. Resolution is `(template, role)` →
`(role)` → the bot's `worker`: a template's own binding answers first, a
template with none still runs what the bot said for that role, and a role nobody
bound is the worker, exactly as before. `SetBotRole {botId, template?, role,
subbot?}` writes one level and leaves the other; naming no subbot clears that
level rather than the role everywhere. A template this bot's library does not
offer is refused by name — the same "refused by name, never silently replaced"
rule decision 5 gives a retired subbot — because a binding against a workflow
nobody runs is a write that never answers. A *clear* is not a write and is not
held to it: it names the level the row already holds, so a binding whose workflow
was renamed or dropped stays removable, which is the only reason the leftover row
is kept. Rows written before this amendment
have no template, which reads as the fallback: an upgraded workspace keeps
running what it ran.

**The surface groups by template, and never hardcodes one.** `bots.roles` answers
`sections`: one entry per template the bot's library offers — the bundled
`development` first, then its own `workflows/*.yaml` — each `{id, title,
bundled, roles}`. The pane renders a section per entry, so a YAML added tomorrow
is a section with no code change, and a role a person wrote into a template is
assignable without the pane knowing its name. The flat per-role fold the
2026-12-04 amendment added beside it (every template that names a role) goes with
the change: the pane reads sections now, nothing else read the fold, and two
answers to one question are two answers that can disagree. Two sections are
the pane's own, not a template's: **Every workflow**, the bot-wide fallback,
offered for every role the templates name (a level nobody can reach would be a
fallback that cannot be set), and the leftover bindings a workflow no longer
names, kept so they can be cleared. A template row that binds nothing of its own
says which level answers instead (`Every workflow: <subbot>`), so the picker never
reads `Worker` while a run would use somebody else.

**What this does not change.** The role is still the only thing a template names
and the subbot is still the only thing that acts: a workflow never names an
identity, a subbot's model configuration still decides its model, and a shared
subbot is still clamped to the bot it runs for. The binding lives with the bot
and syncs with its row, so the pane and the run read one fact.

## Amendment (2026-12-04): the account's subbot list is the subbots people made, and the worker lives in its bot's pane (issue #316)

The 2026-12-04 amendment above put every bot's `worker` in Settings → Subbots,
reasoning that a page claiming to list the account's subbots left out the
identity every thread runs. Read in use, that made the page say the wrong thing:
the list exists to show the subbots a person made, and a row per bot named
`worker` — distinguishable only by a small "Follows X's model" note — reads as
"there are many workers" and drowns them. The rows were never wrong; the surface
was. **The account-wide list shows the subbots people made and no `worker`.**

`ListSubbots` loses `workers`: a listing with no bot answers the stored rows
that are identities of their own, and a `worker` row — the one a configuration
writes — is never among them. A bot's own listing (`ListSubbots {botId}`) is
unchanged: its `worker` is first, then its own subbots, then the shared ones, and
that is the one place a worker is read and configured. Its card says what the
engine refuses — no retire, no name field, no memory pick — while its model and
read-only capability stay editable; it stands in the bot's own settings, after
the Model group whose roles may name other subbots, rather than among the
account's rows. An archived bot's worker row stays in storage — `ListSubbots
{botId}` still names it first, and that listing is an RPC/MCP surface, since the
app draws no pane for an archived bot — and the account's list shows neither.

> **Superseded on its surface by the 2026-12-05 amendment below (issue #365):**
> a card of its own after the Model group became the Model card's second half —
> **Worker**, after **Bot** — and the role rows that group named are gone. What
> still holds: a worker is read in its own bot's settings, its model and
> read-only capability are editable, and the account's list shows none.

Nothing about the worker itself changes: it is still the implicit identity every
bot has, still the fallback a role resolves to, still the bot's name and memory.

## Amendment (2026-12-05): a role binding is the account's, and the bot's pane sets two models (issue #365)

Decision 5 put the role→subbot map on the bot, and the 2026-12-05 amendment above
made it per workflow as well, so a role could mean one subbot in `development`
and another in a template the bot wrote. Both were the wrong owner, and the
second was a level too many. Read in use, a bot carrying one template showed its
`implementer` and `reviewer` twice — once under `Development · bundled`, once
under **Every workflow** — and the three-step resolution (`(template, role)` →
`(role)` → the worker) had to be held in a person's head to know which row
answered. The roles a workflow names are the same jobs whichever bot runs them,
so binding them per bot made every bot repeat the account's answer, and the
bot-wide fallback was a second place to say it.

**The binding is the account's, keyed by role alone.** `RoleBinding` loses
`template`, `Bot` loses `roles`, and resolution is `role` → the bound subbot,
else the acting bot's `worker`. There is no per-template level and no bot-wide
one: one role, one answer, in Settings → Bots (`SetRoleBinding {role, subbot?}`,
`ListRoleBindings`), beside the bots whose workflows run it. A role a template
names but nobody bound runs each bot's own worker, exactly as decision 5 said.
The subbot is still only what *acts*, and a shared one is still clamped to the
bot it runs for: `SetRoleBinding` resolves a name against a bot that may run it
(the shared bindings answer any bot; a bot's own answers only its own) and
refuses the rest by name.

**The bot's pane is two models.** The Model card holds `Bot` — what the bot's own
conversation runs — and `Worker` — what a thread that names no subbot runs, the
identity every role falls back to — and nothing else. The separate Worker card
goes with its unchangeable rows: the memory line, the reserved name and "cannot
be retired" were three rows saying what the engine would refuse anyway. What a
person can change stays: the worker's model and its read-only switch, beside the
one note that says which identity this is and that its memory and name are the
bot's. Which subbot fills a workflow role is no longer the pane's to show; the
pane says where it is.

**Saved bindings are lifted, once, and nothing is silently rebound.**
`RegistryDoc::migrate_legacy_role_bindings` runs as the workspace opens: when the
account has no role rows yet, it reads the `roles` a bot's row still carries,
takes the ones with **no** template (the layer that actually answered a role
before anyone bound one per workflow), in bot-id order, first writer wins, and
writes them as the account's. Per-template rows have no level to land on and are
dropped with a log line naming how many; their roles revert to the bot-wide
answer the same fold lifted, or to the worker. Any account that has ever had a
role row keeps what it has — **a tombstone counts** — so a person who clears
every binding in Settings → Bots gets an empty account and stays empty: the bot
rows still carry their old `roles` (nothing writes that field any more, so
nothing clears it), and a guard reading only live rows would read the empty
account as a fresh workspace and lift the legacy bindings back on every launch.
The guard is "has this account written a role row", not "is one here now", and a
second open does nothing. The old fields stay on peers' rows and are ignored, so
an upgraded device neither rewrites another's rows nor resurrects what it
dropped.

**The spec of record follows the code.** `ARCHITECTURE.md` is this repository's
description of what the engine does, so the same change was made there: the
section that had the binding on the bot's row (`Bot.roles`), the three-step
resolution and the pane's per-template sections with an **Every workflow**
fallback now describes one account-wide binding per role, `SetRoleBinding` /
`ListRoleBindings`, the Workflow-roles section in Settings → Bots, the pane's two
models, and the lift-once migration. A spec that still prescribed a removed
layer would be the one place a contributor is told to rebuild it.

## Amendment (2026-12-06): one inheritance chain for a role's model, and a bot's override of it (issue #387)

Decision 5 made the role binding the account's and resolution `role → the bound
subbot, else the bot's worker`. Read in use, that answered *who acts* and left
*what it runs* to the subbot, so the one thing a person wanted — "this bot's
`implementer` on another model, that one only" — had no expression. The escapes
were a template copy under another bot's home, a per-run `subbot`, or changing
every role at once. This amendment adds the missing axis and states the chain in
one place.

**A role carries two facts, inherited separately.** A binding row holds the subbot
that fills the role and a model the role runs, and each is resolved down the same
kind of chain on its own:

| what | chain |
| --- | --- |
| who acts | the bot's override → the account's `subbotId` → the acting bot's `worker` |
| what it runs | the bot's override `model` → the account's `model` → the bot's **thread model** → the acting subbot's own configuration |

The bot's **thread model** is what a thread that names no role runs — the setting
a person now reads as **Threads** in a bot's pane, which is the row the `worker`
holds, resolved through the bot's binding → the device's shared bot default → the
harness's own. So a role with nothing set anywhere runs exactly what every role
ran before bindings existed, with no migration and no change in what runs.

**The key is `(bot, role)` again, but as one scope narrower, never a second
level.** The account's row is `<role>`, a bot's override is `<botId>/<role>`. This
is not the per-bot default and per-template level the 2026-12-05 amendments tried
and #365 removed: there is still one answer per role per scope, the template
still names roles and never identities, and the account's answer is a single row
every bot inherits. It is the axis #365's simplification left out.

**The two settings surfaces are the same items.** Settings → Bots holds the
account's answer per role — the subbot and the model — and a bot's pane holds the
same two items per role for that bot, showing what a run of it resolves to, with
the layer named when the bot did not override (`the overall setting → …`, `the
threads model → …`). Changing a bot's row writes only that bot; clearing it hands
the role back to the layer below. `ListRoleBindings {bot}` answers both the
account's fields and the bot's overrides plus `resolved` — `{layer, subbotId,
harness, model, reasoning, explanation}` — so a page and a run read one answer,
and `explanation` is the one line a ledger or a person can quote
(`implementer: bot override → mock/ada-model`).

**What the run does.** A task's entry-stage role and the `reviewer` role resolve
through `subbots::resolve_role` (the chain above) and the thread's row takes the
resolved model, so its ledger says what it runs; the acting subbot is still what
the thread runs as. A caller that names a subbot in `StartWorkflowReview` keeps
it, and that subbot's configuration decides its model, as before.

**A subbot is a specialist, not a default actor.** Issue #387's other half is
naming, not mechanism: the implicit `worker` stays for data compatibility
(`<botId>:worker` rows, role bindings naming `worker`, and `workflow_review` all
still resolve), but the settings surfaces present it as a model rather than an
identity: the pane's row is **Threads** — a setting, not a subbot — and the
account's Subbots page lists only the identities people made, saying the model a
bot's threads run is set in that bot's pane, never that the worker is an identity. The rules that made
the `worker` an exception (no retire, no rename, the bot's memory) stay enforced
and stay absent from the surfaces, because nothing there can change them. A
subbot acts when a role names it, a thread names it, or a review names it; nothing
else runs one implicitly. That is the "explicitly nominated specialist" of the
issue, reached without rewriting a single stored row.

**What this amends elsewhere.** [0026](0026-a-shared-bot-default-above-the-harnesss-own.md)
holds: the shared bot default is still the last layer before the harness, now
reached through the thread model. [0030](0030-a-child-runs-the-model-its-role-names.md)
holds in its [#243](0054-the-registry-is-a-catalog-not-a-router.md) reading and
gains this: a role's model is the role's, not the subbot's alone, when a layer
above the subbot sets one. [0028](0028-a-bot-s-pane-edits-its-own-thread-models.md)
and [0034](0034-a-bot-pane-s-model-rows-say-values.md) hold with the pane's third
part: the pane's rows say values, and a role row says the value a run resolves to
plus the layer that answered. ADRs 0025 and 0054 are untouched: no purpose label
and no thread-default entry come back — a role is not a label, and the chain's
third step is the bot's own thread model, which ADR 0054 already made the spawn's
answer.

**Migration.** None is needed: `worker` rows keep meaning the thread model, the
account's role rows keep meaning the account's answer, and a bot has no override
until somebody writes one. A workspace that opens after this reads exactly what it
ran, and a role's `resolved` line says which layer that was.

## Amendment (2026-12-15): no synthetic worker; the bot holds its threads setting (issue #639)

Phase 1 of #634 removes the synthetic `worker` subbot identity and makes a
thread's actor either **the bot itself** or a **named subbot**.

- **`Subbot::worker` and `subbots::worker` are gone.** `Bot` gains a `threads`
  setting (`BotThreads { model: Option<BotBinding>, read_only: bool }`): the
  model binding its threads run when they run as the bot itself (`None` follows
  `bot.backend`, then the shared bot default), and the read-only clamp for
  those runs. `SetBotThreads` writes it; `ListSubbots` never synthesizes or
  lists a worker row.
- **Fallbacks are the bot itself.** A spawn with no `subbot`, an unbound
  workflow role, and a review with no reviewer binding resolve to `None` (the
  bot itself). `Chat.subbotId` is written only for a named subbot; its absence
  means the bot. Role resolution, capability clamping and model binding all
  branch on the optional named subbot.
- **`subbot: "worker"` is a legacy alias for the bot itself.** Bare `worker`
  (any case) and this bot's `<botId>:worker` id resolve to no subbot: a spawn
  runs as the bot, a role binding naming it clears the role's identity, an old
  chat id renders as the bot's own words, and a search for `<botId>:worker`
  still reads the bot's memory. The name stays reserved so no backed row can
  shadow the alias; another bot's `<other>:worker` is not an alias. A stored
  legacy worker row is ignored as an identity.
- **Migration is one-way and idempotent.** At workspace open,
  `RegistryDoc::migrate_worker_subbots` reads every live stored worker row,
  copies its `model` (an explicit binding becomes `threads.model`; inheriting
  becomes `None`) and `read_only` onto its bot's `threads` setting when the bot
  row does not already carry one, then tombstones the row. A bot row that
  already has `threads` keeps it (a newer peer may have written it). Resolution
  of identity, model and read-only flag before and after the migration is
  equivalent and covered by tests (`subbots::tests`, `registry::tests`).
- **Later phases are separate.** #640 introduces the preset entity, #641
  removes live inheritance, and #642 reorganizes Settings into four sections.


## Amendment (2026-12-16): presets are synced recipes (issue #640)

Phase 2 of #634 introduces **presets**: reusable recipes for how a bot is
configured, stored as synced registry rows (`presets`) with no single-device
authority.

- **What a preset declares.** A `Preset` can declare any subset of: the bot's
  main model (`backend`, a `BotBinding`), its Threads setting (`threads`, a
  `BotThreads` with model and `readOnly`), and workflow role bindings (`roles`:
  `{role, subbotId?, model?}` per role). Absent fields are *not declared* —
  they are not defaults to write over a bot.
- **Apply rule.** Applying a preset to a bot overwrites exactly the declared
  items and touches nothing else. Roles the preset does not name keep their
  existing binding; an omitted role model inside a declared role hands that
  role's model back to the layer below. Role subbots are resolved against the
  target bot (canonicalized to the row's id); a named subbot that does not
  exist yet is kept as written so a recipe such as Development can wire the
  conventional `implementer`/`reviewer` names before those subbots are made. A
  subbot that belongs to another bot, is retired, or is ambiguous is refused by
  name before any write.
- **Preview before apply.** `PreviewPresetApply {presetId, botId}` returns the
  structured difference — one entry per declared item with `changed`, `status`,
  `before` and `after` — without writing anything. `ApplyPreset` recomputes and
  returns the same difference with the updated bot; every check and resolution
  happens before its first write. Creating a new bot may name a `preset`
  (`CreateBot`/`NewBot`), and all declared items apply because there is nothing
  to collide with.
- **Bundled Development preset.** The engine ships `development` as a bundled
  preset (`bundled: true`) seeded into a workspace at open. It declares the
  Development recipe's role bindings (`implementer` → `implementer`,
  `reviewer` → `reviewer`) and no backend/threads, so applying it does not
  overwrite a bot's models. A bundled preset cannot be edited or deleted;
  `DuplicatePreset` makes an editable copy (`CreatePreset` / `UpdatePreset` /
  `DeletePreset` work on copies). Plugin-contributed presets are later work.
- **Surfaces and gates.** The IPC methods are `ListPresets`, `CreatePreset`,
  `UpdatePreset`, `DuplicatePreset`, `DeletePreset`, `PreviewPresetApply` and
  `ApplyPreset`; writing/apply are gated like the other settings surfaces (the
  person's app or the settings bot's own conversation). The settings bot gets
  matching MCP tools (`list_presets`, `create_preset`, `configure_preset`,
  `duplicate_preset`, `delete_preset`, `preview_preset_apply`, `apply_preset`),
  and `create_bot` accepts `preset` instead of `harness` when the preset
  declares a backend. Settings' four-section reorganization remains #642.

## Amendment (2026-12-16): no live account binding or shared default; bots carry their own resolution (issue #641)

Phase 3 of #634 removes the two always-live shared layers from resolution.

- **Workflow-role resolution reads only the bot's own row.** Account-level role
  rows (`roles/<role>`) are kept as shared **seeds**, copied onto a new bot at
  birth (backend creation, `NewBot`, `CreateBot`) and never read by
  `resolve_role` / `role` for an existing bot. `RoleResolution.layer` is
  therefore `bot override`, `thread model`, or `its subbot` — never `account
  default`.
- **Equivalent snapshot migration.** At workspace open,
  `RegistryDoc::migrate_account_role_bindings_to_bots` copies each account seed
  onto every existing bot, filling only the facts that bot had not already
  overridden, and records a synced one-shot marker. Before/after
  `resolve_role` resolves every role of every bot to the same actor and model.
  The marker prevents a later clear from being re-seeded on the next launch; an
  account-seed write through `SetRoleBinding` records it as settled for fresh
  workspaces.
- **The device shared bot default is a creation-time initial value.** A new bot
  whose binding pins no model receives it at creation, copied into its own
  binding and chat rows; `SetBotModelDefault` no longer re-resolves existing
  bots and turns never read the store. At upgrade, existing unpinned bots on
  the device are snapshotted once with the default they were resolving through
  (recorded locally in `bot-model-default.json`), so their resolved model is
  unchanged without a live layer.
- **Applies at creation, not as live inheritance.** Applying a preset still
  writes only its declared items (phase 2); a new bot also copies account role
  seeds for roles the preset does not declare. Settings' four-section
  reorganization remains #642.

## Amendment (2026-12-16): Settings is four concept sections (issue #642)

Phase 4 of #634 reorganizes Settings into four sections with one owner per
concept:

- **Bot** — who each bot is and its final settings. Its rows expand to the same
  detail component the bot pane and Dashboard draw (`BotInfo.Detail`); the
  account-wide Workflow roles section on the old Bots page is gone. A checkbox
  selection remains an explicit “Apply to N selected” bulk model action.
- **Subbot** — the tool identities (model, memory, skills, MCP, read-only).
- **Workflow** — only templates and the role names their stages ask for; it
  owns neither subbot nor model.
- **Preset** — the combination recipes: preview and apply a recipe onto a bot,
  or duplicate the bundled Development preset.

## Amendment (2026-12-17): bot-level read-only removed

The bot-level read-only setting was removed from the Threads section of Bot
settings and from `BotThreads`; the earlier amendments' `BotThreads.read_only`
and preset `threads.readOnly` are gone. Read-only remains a capability of a
named subbot (`Subbot.read_only`), enforced by the same dispatch clamp. Legacy
rows carrying the removed bot-level field still decode and are ignored on load
(an old preset declaring only `readOnly` reads as undeclared); a legacy worker
row migrates only its model, and a bot's own threads are always write-capable.
