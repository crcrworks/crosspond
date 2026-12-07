# 0030 — A workflow is a file in the bot's home

- Status: accepted
- Date: 2026-12-01
- Issue: #145
- Builds on: 0021 (lightweight workflows), 0023 (a capped loop), 0025 (output
  contracts and a separated judgment), 0028 (one stage, several executions)
- Amended by: [0058](0058-a-workflow-says-who-says-done.md) — a workflow's YAML
  also declares `mergeMode` (`confirm` | `auto`), who says the last word (issue
  #298).
- Amended by: [0072](0072-the-default-workflow-is-a-seeded-file.md) — the
  default `development` is no longer the exception: the engine ships it as
  `workflows/development.yaml` and seeds it into the bot's home, so it is read
  from a file like every other template (issue #420).

## Context

ADR 0021 made the engine thin on purpose: the procedure lives in a skill's prose
and the engine keeps only the position — the stage, the loop counts, the frozen
criteria. But the *template* it validates that position against was a Rust
constant (`crates/engine/src/workflows.rs`): the stage set, the edges and their
limits, and each stage's contract were compiled in. One workflow could ever run.

The goal behind that thinness was never "one workflow": it was that a method a
person or a bot writes down should be able to run without the engine growing a
compiler. Pstack-style methods — an arena of competing drafts, a swarm, a
why-session — are data. Baking each into `workflows.rs` would put them out of
reach of the bots that need them, and every new one would be a Rust release.

ADR 0021 rejected a *compiler* — a transition graph the engine reasons about.
It did not ask for the template to be code.

## Decision

**A template is a YAML file in the bot's home: `<home>/workflows/<id>.yaml`.**

The engine interprets exactly the vocabulary it already interpreted — stage set,
entry, terminal, counted edges with optional limits, per-stage contracts — and
nothing more. There is still no graph: `advance` names a stage the template
declares, and the ledger checks shape. Loading is `serde` into the same
`WorkflowTemplate` the bundled `development` is built from, so the bundled
template and a bot's file pass through one validator.

**The data types moved to `zeron_proto::workflow`.** `WorkflowTemplate`,
`WorkflowLoop` (`edge, limit`) and `StageContract` (`stage, produces, judged,
fanout`) are owned serde types now, with the helper methods (`knows`,
`stage_name`, `loop_limit`, `knows_edge`, `edge_name`, `produces`,
`artifact_name`, `is_judged`, `fans_out`, `fanout_stages`, `is_finished`, `view`)
on them. The app can read a template without the engine, and the file format is
one definition rather than two.

**The run freezes its template at birth.** `WorkflowRun.template` is an
`Option<WorkflowTemplate>`: the parsed copy, written into `workflows.json` with
the run. `template_of(run)` reads that copy, and falls back to `development` for
a row written before templates were data (there are none in production; the
fallback is what such a row was). Editing the YAML afterwards changes the next
run, never one in flight — the same reason the criteria are frozen.

**A file that does not load is refused, named, and not offered.** The library
reads the directory, parses each file, validates it structurally, and keeps the
files that failed with their reasons (`TemplateLibrary::rejected()`), which
`ListWorkflowTemplates` returns beside what it offers. A refusal to start an id
that failed says which file and what is wrong with it. A bot's own file shadows
the bundled template with the same id — but only when it loads, so a typo can
never take `development` away.

Validation is shape only, in the spirit of ADR 0021: parseable YAML with its
keys spelled as declared (unknown keys are errors, not silently dropped fields —
a misspelled `produces` would otherwise be a contract that produces nothing), an
id (the file stem), an entry and a terminal stage that exist, edges whose two
halves name stages, contracts on declared stages, no duplicate stage, edge or
contract. No reachability, no dead-stage analysis, no opinion about whether the
procedure makes sense. An edge's halves may be the skill's short word for a
stage (`review-merge` is `review` → `merge-proposal`, `merge-done` the step
after it), so "the endpoints exist" does not cost the bundled template: a half
is a declared stage or a prefix of one at least three characters long, which is
how the bundled skill's short words pass while a typo (`review-nowhere`,
`implement-reveiw`) still names nothing. A counted edge's `limit` must be at
least one, so `limit: 0` is refused as a file that cannot be walked rather than
a loop that may never move.

**The procedure is a sibling document.** `skill:` names it; `<id>.md` is the
default. Only a file name is accepted (no path), so a template cannot read
anything; a missing sibling is reported by name when the procedure is asked for,
rather than served as an empty document. The engine still never parses the
markdown.

**Choosing is the bot's, and it is informed.** `workflow_templates` (MCP) and
`ListWorkflowTemplates` (IPC) answer with each template's stages, edges with
their limits, and contracts, plus the files that were refused and why. `StartTask`
and `StartWorkflow` resolve the id against the bot's own templates; an unknown
id is refused by name, listing what that bot offers.

## Consequences

- A bot can write a method and run it: no release, no engine code, and the file
  is the same text a person can edit.
- The ledger's validation is now a property of the *file*, so every new template
  is checked before it can be walked. A malformed file is a named refusal at
  selection time instead of a failure mid-run.
- A run's record carries its template. `workflows.json` grows by the size of the
  template per run — hundreds of bytes, and the alternative (a run whose rules
  can change under it) is worse.
- Two bots do not share templates; copying the file is the answer until a shared
  library exists. A template stays per-bot data, like a skill.
- The engine still decides nothing. Everything a caller can observe from a
  workflow file is the vocabulary ADR 0021, 0023, 0025 and 0028 already
  documented — now readable, writable and chosen per task.
