# 0091 — A bot decision model and a stage decision role

- Status: Accepted (implemented: `decisionRole` on `StageContract`, role
  resolution in `crates/engine/src/subbots.rs`, decision-thread opening in
  `crates/engine/src/rpc/workflows.rs`, the role listing in
  `crates/engine/src/rpc/subbots.rs`, the bundled procedure and template).
- Date: 2026-12-19
- Related: [#810](https://github.com/crcrworks/crosspond/issues/810) (triage
  gate; its open question about a fast decision model such as Jev),
  [0046](0046-subbots-are-bot-entities-that-act-in-threads.md),
  [0052](0052-a-review-is-the-reviewer-subbots-thread.md),
  [0079](0079-a-model-is-named-where-it-is-used.md)

## Context

Workflow judged stages — `triage`, `review`, `merge-proposal` and the route
certifiers — all resolve their judge through the hardcoded `reviewer` role.
That role carries a per-bot binding for both identity (a subbot, or the bot
itself) and model, and the fallback is already defined: the bot's own binding
for the role, then the bot's thread model, and the bot itself when no subbot is
bound (the legacy `worker` alias). There is no way to give a judged stage a
dedicated model — for example a Gemini model for triage routing, or a fast
typed-decision model such as TypeSafe AI's Jev — without swapping the reviewer
everywhere, and there is no per-stage choice of which role's binding decides.

## Decision

**A bot has a dedicated decision model setting.** `Bot.decisionModel`
(`SetBotDecisionModel {botId, model?, clearModel?}`) is a checked `BotBinding`
— harness, optional model and effort — that, when set, is the model every
judged stage's decision thread runs. Its identity is still resolved from the
stage's decision role (the reviewer role's subbot, else the bot itself), so the
model setting changes what decides, not who is allowed to decide.

**A stage contract may name `decisionRole`.** It is the role whose thread
judges that stage; omitted, it is `reviewer`. It resolves through the same
per-bot role binding as every other role (`set_role_binding`). Priority is:
an explicit stage `decisionRole` that this bot binds (its model and identity
win, as a stage-specific override); otherwise the bot's `decisionModel` model
with the decision role's/reviewer's identity; otherwise the existing reviewer
resolution — the bot's binding for `reviewer`, then its thread model, then the
bot itself (the legacy `worker` fallback). The bundled `development` template
declares `decisionRole: triage` on its entry gate, so binding the `triage` role
gives that stage a dedicated subbot and model independently of `reviewer`. The
template never names a model or a subbot directly; the model is chosen where it
is used (ADR 0079).

**An unbound decision role falls back to `reviewer`, and a broken binding does
not.** If the bot has no binding for the stage's declared decision role, the
reviewer role's binding answers; if the reviewer role is unbound too, the bot
itself answers with its thread model unless the bot's `decisionModel` supplies
the model. If a binding exists but names a subbot the bot cannot run or a model
this device cannot run, opening the decision thread is refused by name and the
run does not move; there is no silent substitution of another model.

**The decision thread is recorded under the stage's decision role.** A run keeps
one decision thread per role across rounds and across judged stages that name
the same role (the reviewer thread's memory of its findings is preserved); a
stage naming a different decision role gets its own thread, so its model and
identity can differ. Verdict identity validation accepts a verdict only from
the thread recorded under the current stage's decision role, and `reviewRunning`
reads that role's thread.

**The verdict contract is unchanged.** `workflow_verdict`, `outcome`, `scores`
and every engine refusal work identically whichever role decided: an undeclared
outcome, a malformed score row, a verdict from the work chat or a missing
verdict still leave the stage where it was, and a model that cannot be run is
reported rather than swallowed.

## Consequences

- A bot can set `decisionModel` once, per bot, to a dedicated model such as an
  Antigravity Gemini model; every judged stage uses it, and clearing it keeps
  today's reviewer behavior. A stage's `decisionRole` binding overrides it for
  that stage.
- `list_role_bindings` lists decision roles as well as stage roles, so the
  binding surface can discover and clear them. With bundled `development`, the
  `triage` role is listed beside `implementer` and `reviewer`.
- TypeSafe AI's Jev is not a harness in this repository or a model in the
  device's configured harnesses, so it cannot be selected as a model binding
  until a harness for its typed-decision API exists; the same mechanism accepts
  it without further workflow changes once such a harness is registered.
- Existing runs keep the template frozen at start; templates without
  `decisionRole` resolve exactly as before.
