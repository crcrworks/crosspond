# 0030 — A fan-out child and a judge run the model their role names

Date: 2026-12-01
Status: accepted
Issue: #142
Builds on: 0025 (a separated judgment), 0026 (the model registry a spawn
resolves through), 0028 (one stage, several independent executions)
Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) — a
  role is filled by a subbot and the subbot configures its model; the registry
  is the catalog that configuration picks from (issues #239, #243).
Superseded in part by: [0054](0054-the-registry-is-a-catalog-not-a-router.md) —
  a fan-out child names no `model` at all (the row's `model` / `modelLabel` /
  `modelRequested` and the resolution below are gone); a child runs the work
  chat's configuration, and naming a model is refused by name (issue #243).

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

`WorkflowChild` and `WorkflowJudgment` carry an optional `model` (the model id
the context was built on), `modelLabel` (the registry entry it came from), and
`modelRequested` (the name the caller asked for when the registry's `default`
answered it instead). `StartWorkflowFanOut`'s `children[]` entries and
`StartWorkflowJudgment` take an optional `model`: a purpose label, or an entry
id.

**A named model is resolved exactly as a spawn's is.** The engine calls
`resolve_spawn` for the bot the working chat belongs to (a chat with no bot
resolves the shared entries only), then the same catalog check a spawn makes, so
a label resolves, the registry's `default` answers a label nothing does (a spawn
has that fallback, and a stage's routing should not quietly differ), and a name
that fits several or belongs to another bot is refused by name — before any chat
is created. A refused name leaves no context behind: the fan-out resolves every
child's model first, then builds the chats. When a default answers, the row
keeps the name that did not resolve in `modelRequested`, as a spawn does, so a
typo is a visible fact rather than an inference from a label a person did not
write.

**Model options do not ride along.** An entry supplies harness, model and
effort; the parent's `model_options` are cleared, because options are harness-
and model-scoped and belong to the model that was replaced — the same start a
spawn makes.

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
child's `model`, `modelLabel` and `modelRequested`, and the judgment row reports
the judge's, so "independently judged" and "three different candidates" are
readable afterwards rather than asserted in prose.

## Consequences

- A workflow written in the pstack shape can now route by role without new
  concepts: the labels are the person's, and the engine still does not interpret
  one.
- Diversity is auditable but not enforced: the engine does not refuse a fan-out
  whose children all name the same model. Whether a stage *needs* distinct models
  is the skill's judgment (ADR 0021), and the ledger lets a reader check it.
- A name that does not resolve is not a refusal while a `default` entry exists —
  it runs the default, as a spawn would, and `modelRequested` says what was
  asked. Refusing a stage child instead would be a different rule from the spawn
  path and a different row, so it is left out until a stage needs it.
- The registry is the only way in, so a model that is not registered is refused
  by name rather than passed through as a harness model id — the same closed
  choice set a spawn has.
- A per-stage backend on the bot row (ARCHITECTURE-MAP §8.3) stays open: this
  decision is about the contexts a stage builds, not about the bot's own
  conversation.
