# 0030 — A fan-out child and a judge run the model their role names

Date: 2026-12-01
Status: accepted
Issue: #142
Builds on: 0025 (a separated judgment), 0028 (one stage, several independent
executions), 0025/0026/0028 (the registry a spawn resolves through)

## Context

ADR 0025 made a judgment a different *context* by construction, and ADR 0028
made a fan-out several of them. Both were built on the parent's configuration
unchanged: the judging chat and every child copied `parent.config` and ran the
same harness and model as the chat that did the work. A stage could say "two
candidates" or "an independent judge", but the ledger could not say whether the
second model existed at all.

That is the gap a role-based workflow method closes first. Its skills pick a
model per role — arena runners vs. a cross-judge, swarm workers, explorer and
explainer, investigators and synthesizer, reviewers per model — and the device
already has the place to say what a role runs: the model registry, a purpose
label ("implementation", "review", "cross-judge") plus the harness, model and
effort it means, resolved for a spawn by `ModelRegistry::resolve_spawn` and
checked against the catalog the composer's picker reads. The workflow's two
construction sites simply did not go through it.

## Decision

`WorkflowChild` and `WorkflowJudgment` carry an optional `model` — the model id
the context was built on — and `modelLabel`, the registry entry it came from.
`StartWorkflowFanOut`'s `children[]` entries and `StartWorkflowJudgment` take an
optional `model`: a purpose label, or an entry id.

**A named model is resolved exactly as a spawn's is.** The engine calls
`resolve_spawn` for the bot the working chat belongs to (a chat with no bot
resolves the shared entries only), then the same catalog check a spawn makes, so
a label resolves, a default answers an unknown label, and a name that fits
several or belongs to another bot is refused by name — before any chat is
created. A refused name leaves no context behind: the fan-out resolves every
child's model first, then builds the chats.

**Naming nothing inherits, exactly as before.** `model: None` is not the
registry's default: a child or a judge that names no model keeps the parent's
configuration, which is what both did before this field existed. The registry's
default entry is what an unnamed *spawn* of a bot's thread falls back to, and a
stage's children are not spawns of the bot.

**What the construction decided is kept.** The entry supplies harness, model and
effort; sandbox, access and plan stay what the child or judge is built with — a
read-only child on another model is still read-only, and a judge on another
harness is still a judge.

**The row is the record.** `workflow_state` → `fanout.children[]` reports each
child's `model` and `modelLabel`, and the judgment row reports the judge's, so
"independently judged" and "three different candidates" are readable afterwards
rather than asserted in prose.

## Consequences

- A workflow written in the pstack shape can now route by role without new
  concepts: the labels are the person's, and the engine still does not interpret
  one.
- Diversity is auditable but not enforced: the engine does not refuse a fan-out
  whose children all name the same model. Whether a stage *needs* distinct models
  is the skill's judgment (ADR 0021), and the ledger lets a reader check it.
- The registry is the only way in, so a model that is not registered is refused
  by name rather than passed through as a harness model id — the same closed
  choice set a spawn has.
- A per-stage backend on the bot row (ARCHITECTURE-MAP §8.3) stays open: this
  decision is about the contexts a stage builds, not about the bot's own
  conversation.
