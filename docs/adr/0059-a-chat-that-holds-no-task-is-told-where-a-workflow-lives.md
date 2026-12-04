# ADR 0059: A chat that holds no task is told where a workflow lives

- Status: Accepted (implemented: `workflow_state` offered in every chat, its
  answer in one that walks no run, `start` refused there by the same words)
- Date: 2026-12-04
- Issue: [#299](https://github.com/crcrworks/crosspond/issues/299)
- Builds on: [0021](0021-lightweight-workflows.md) (the thin machine layer),
  [0054](0054-a-tool-of-another-context-says-where-it-appears.md) (a filtered
  tool says where it appears)

## Context

The workflow tools were offered where a bot's work happens and nowhere else: a
chat whose session carries `ZERON_BOT_WORKSPACE` — the bot's own conversation and
the thread it started (ADR 0020). A plain chat carries no bot row, so nothing
stamped the marker, and `offered` filtered every `workflow_*` tool out of its
surface. Not refused on call: absent, like a feature the engine does not have.

The #296 dogfood is what that costs. `chat-dogfood-4` was created as a plain chat
with `cwd` on the repository, and its prompt told the agent to walk the
development workflow run. It implemented the change, committed it — and then
asked itself, from its own tool list, what was missing. Nothing in the session
said why: there was no tool to ask, and `describe_tool` was never reached, since
nothing in the prompt said a tool might be somewhere else. The work was done and
recorded nowhere; from the person's side the task looked finished.

`describe_tool` and `appears_rule` (ADR 0054) already answer "where does this
tool appear" — but only for an agent that asks, and an agent with no reason to
suspect a missing workflow does not. The silence itself was the bug.

## Decision

1. **`workflow_state` is offered in every chat.** The read side a chat with no
   task can still use is the question "where do I stand", so it is asked
   everywhere Crosspond launched a chat, not only where a run can be walked. Its
   handler is boxed (`Tools::workflow_state`), like `workflow_templates`: the
   handler grew, and `Tools::call`'s frame is what a workflow walk's many calls
   sit on in a debug build.

2. **The answer in a chat that walks no run says where one is walked.** What
   that chat is told is not "start one" — it can start nothing — but the way to
   one: a run belongs to a bot's task, the bot's own conversation opens it with
   `start_task`, and the thread that task starts walks it (`advance`,
   `workflow_artifact`, `workflow_review`). It says what to do instead in so
   many words: say this to the person and end your turn before doing the work a
   workflow would record. The first live probe of this answer showed why the
   order has to be said: the model read it, agreed, and then did the work and
   reported it in the same turn. And if the person later wants the change in
   that chat anyway, it is plain work there — nothing records it, so no stage,
   artifact or verdict may be reported as if a run existed.

3. **`action: start` is refused there by the same words.** A run started from a
   chat that is handed no tool to move it would be a position nothing can
   advance, which is worse than the silence. The refusal is the MCP layer's, not
   the engine's: the engine does not know `ZERON_BOT_WORKSPACE`, and deriving
   "a bot's work happens here" a second time in the engine is exactly how the
   identity drifted in issue #282. The engine keeps its own refusals — the review
   thread and the fan-out child, which it reads from the ledger.

4. **The rest stays where a run can be walked.** `workflow_skill`,
   `workflow_templates`, and every write are for choosing and walking a run, so a
   chat that holds none is offered none of them; `describe_tool` keeps naming
   where each appears.

## Consequences

- An agent told to walk a procedure in a plain chat finds out before the work,
  not after it, and the person hears it as a question ("your bot has to start
  this task") instead of reading a transcript.
- The read side of a workflow is now answerable from a context that cannot use
  it. That is a call the engine already allows (reading is free, and the caller's
  own chat resolves to no run), so no ledger rule moved.
- The plain chat's surface grows by one declaration, and it is the compact one
  under a harness that sheds declarations (ADR 0029): `workflow_state`'s compact
  text is shorter than the full one every shape carried before, so the shapes
  the surface-budget guard reports as unfittable *narrow* with this change — a
  plain chat and a bot's conversation now fit where they did not, and the guard's
  stale expected list still names shapes it has not been updated for in this
  build. Fixing that list (or the declarations still over it) is not this
  decision's work.
- A collaboration thread is neither a bot's conversation nor its task's thread,
  and it is answered the same way: it holds no run of its own, and the bot whose
  task it is walks it from its own chat.
