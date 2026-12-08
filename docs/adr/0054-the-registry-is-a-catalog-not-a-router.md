# 0054 — The registry is a catalog, not a router: no thread default, no purpose labels

Date: 2026-12-03
Status: accepted

Supersedes: [0025](0025-a-default-thread-model-is-the-fallback-for-unnamed-spawns.md)
  — the `default` entry, its per-bot overrides and the resolution that picked it
  are gone; a spawn does not name a model at all.
Superseded in part by: [0079](0079-a-model-is-named-where-it-is-used.md) — the
  catalog this ADR keeps as a choice set is removed; a model is named where it
  is used (issue #475).
Supersedes in part: [0021](0021-a-thread-runs-a-registered-model-entry.md) — the
  entry stays, the label-as-a-spawn's-model does not; the registry is the device
  catalog a subbot's model configuration picks from
  ([0046](0046-subbots-are-bot-entities-that-act-in-threads.md)) — and
  [0030](0030-a-child-runs-the-model-its-role-names.md) — a fan-out child names
  no model either, and the row no longer records one.
Related: issue #243.

## Context

ADR 0021 made a thread run a **registered model entry**: `SpawnBotThread` took a
`model` naming a free-form purpose label (`implementation`, `review`,
`japanese`), and ADR 0025 gave the labels a fallback — a reserved `default`
entry, held once for every bot and overridable per bot — for a spawn that named
nothing or named something nothing answered. The Bots page, the bot pane and the
fan-out each grew a thread-model half: a default picker per scope, a list of
labels with a picker each, an editor to add and rename them, and a value line
saying what answered when nothing was pinned.

ADR 0046 then made a thread run the **subbot it was started as**, whose own
model configuration decides the model (`inherit_parent`, or a harness, model and
effort of its own). Role → subbot bindings decide *who acts*; the subbot's
configuration decides *what it runs*. That left two answers to one question:

- a spawn naming a `model` label beside a `subbot` would have to pick which one
  wins, and the person reading the pane would see both a role picker and a
  label list, with no way to tell which one the thread actually runs;
- the `default` entry was a routing slot — "whatever a thread that names
  nothing runs" — with no meaning once the subbot, not the spawn, carries the
  model.

The registry itself is still wanted, and is not the problem: a device's models
need names ("the cheap classifier", "the reviewer's model") that a subbot's
configuration can pick from, and that a person can add, rename and delete in one
place.

## Decision

**A spawn, a task and a fan-out child name no model.** The `model` parameter is
refused by name — with a pointer to where the choice now lives — rather than
accepted and ignored: a call that still names one is told that a thread runs the
subbot it was started as, that the subbot's model is its own configuration, and
which call sets it (`ConfigureSubbot`). A refusal that says where the setting
went is what keeps a caller that has not been updated from believing its label
took effect.

**The reserved `default` label is gone**, and so is the resolution that walked
label → this bot's default → the shared default → the bot's binding. A spawn
that names no subbot runs the bot's `worker`, whose configuration inherits the
bot's — which is the behaviour an unnamed spawn already had, without a fallback
entry to reach it through.

**The registry stays, as the device's model catalog.** Entries keep their label,
scope (shared, or one bot's own), harness, model and effort; they are still
written by `SetModelRegistryEntry`, read by `ListModelRegistry` and deleted by
`DeleteModelRegistryEntry`, still checked against what the harnesses offer, and
still reachable from the settings bot's `register_model` / `model_entries`. What
they no longer do is decide anything: an entry is a name a configuration may
pick, and nothing resolves a thread through one.

**A `default` entry already on disk is dropped when the store opens**, not
migrated into the catalog. It was never a model called "default" — it was the
thread fallback this decision removes — so reading it back as a catalog entry
would keep the routing slot alive under the entry's own name, and leave a row in
the Bots page that nothing routes to. The row is dropped (case- and
whitespace-insensitive, as the label was normalized), the open says so in the
log, and nothing else in the store is touched: the bot default (`botDefault`,
ADR 0026) is a different setting and stays.

**The surfaces lose their thread half.** The Bots page keeps a **Model catalog**
section listing every entry with the way to add, retune and delete one; the bot
pane's Model group holds the bot's binding and its **Roles** rows; `bot_thread`'s
`label`, `model_entry_id` and `model_requested` and `WorkflowChild`'s model
fields are removed from the protocol, so nothing records a label that no longer
decides anything. The bot default (`GetBotModelDefault` / `SetBotModelDefault`)
is unchanged: it is what a bot's *own* conversation falls back to, not a
thread's.

## Consequences

- One answer per question: who acts is the role binding, what it runs is that
  subbot's model configuration. The pane says what the bot and its `worker` run,
  and Settings → Bots says which subbot fills a role — neither in the other's
  words (0046's 2026-12-05 amendment, issue #365).
- A caller that still passes `model` is refused by name — an error rather than a
  silent change of behaviour, which is the point: the same call, run before and
  after this upgrade, must not mean two different models without saying so.
- A workspace that had a `default` entry loses it on the next open, and its
  threads run their subbot's configuration (the worker's, inheriting the bot's,
  unless configured). That is a model change for threads that were relying on
  the default, and it is recorded here rather than papered over by copying the
  entry into every subbot.
- The catalog is a catalog: deleting an entry a subbot's configuration still
  names makes that configuration refuse by name when it is written, which is the
  check entries already had.
- The MCP tools' descriptions say so (`create_thread`, `spawn_bot_thread`,
  `start_task`, `workflow_fanout`, `register_model`, `model_entries`): the
  catalog is what a subbot picks from, and no model is named on a spawn.
