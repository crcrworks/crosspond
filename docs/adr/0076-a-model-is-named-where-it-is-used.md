# 0076 — A model is named where it is used, not in a catalog

- Status: Accepted (implemented: the Model catalog removed from
  `apps/zgx/ui/screens/settings/bots.luau`, `apps/zgx/ui/account/models.luau`
  and `apps/zgx/src/models.rs`; `crates/engine/src/model_registry.rs`,
  `crates/engine/src/rpc/model_registry.rs`, `crates/proto/src/model_registry.rs`
  and the `ListModelRegistry` / `SetModelRegistryEntry` /
  `DeleteModelRegistryEntry` methods deleted; the shared bot default moved to
  `crates/engine/src/bot_model_default.rs`)
- Date: 2026-12-08
- Issue: [#475](https://github.com/crcrworks/crosspond/issues/475)
- Supersedes in full:
  [0021](0021-a-thread-runs-a-registered-model-entry.md)
- Supersedes in part:
  [0026](0026-a-shared-bot-default-above-the-harnesss-own.md) — the default
  itself stays, the file it shared with the catalog does not —
  [0054](0054-the-registry-is-a-catalog-not-a-router.md) — the catalog it kept
  as a choice set is gone too
- Related: [#387](https://github.com/crcrworks/crosspond/issues/387) (a role's
  model, account-wide and per bot)

## Context

ADR 0021 made a thread run a registered model entry, and ADR 0054 turned the
registry into a catalog when ADR 0046 gave threads a subbot identity that
carries the model. That left the catalog as a *choice set*: a named entry
(`implementation`, `review`, `japanese`) holding a harness, a model and an
effort, which a subbot's model configuration picked from.

Two things then made it redundant. Workflow roles learned to name their own
model directly, account-wide and per bot (issue #387): a role's binding is a
`BotBinding` — harness, optional model, optional effort — and it is what the
bot's pane and Settings → Bots show. And subbots became reusable specialists
whose model configuration already holds exactly the same three fields.

So the device had two ways to say "the reviewer runs Opus, high effort": a role
binding, and a catalog entry the subbot behind that role picked from. Nothing
resolved a thread through an entry any more, no row referred to one by id, and
the only thing the catalog could still do was be a nickname for what those rows
already held — while the page that edited it sat beside the role rows that did
the same job, and the settings bot had a separate pair of tools for it.

## Decision

**The Model catalog is removed.** `ModelRegistryEntry`, `ModelRegistry`,
`ListModelRegistry`, `SetModelRegistryEntry` and `DeleteModelRegistryEntry` are
gone, and so are the `model_entries` and `register_model` MCP tools. A subbot,
a workflow role and a bot each name their harness, an optional model and an
optional effort directly. Those names are still checked against what this
device's harnesses offer — when the row is written, and again when a run is
made — so nothing is guessed and nothing is silently substituted.

**Settings → Bots loses the catalog section and its add form.** What stays on
the page is the bots table with its bulk picker, the **Defaults** card, the
thread limits and the workflow roles. A role's model is the picker it already
had, and a subbot's is in Settings → Subbots or the bot's pane, each the same
`ds.ModelSetting` over the device's catalog.

**The shared bot default stays, on its own file.** It was never the catalog: it
is the binding an unpinned bot's own conversation runs, above the harness's own
default (ADR 0026). It moves from `model-registry.json` to
`bot-model-default.json` (`crates/engine/src/bot_model_default.rs`), and a
profile that still has the old file has its `botDefault` carried over once, on
the first open, so an upgrade keeps the default the person chose.

**The old file's `entries` are dropped, not migrated.** Nothing reads an entry,
and no persisted subbot, role or bot row refers to one by id — each stored its
own binding, never a catalog id — so there is nothing to rewrite and no thread
whose model changes when the rows go. The open logs how many entries went, and
leaves the old file in place rather than deleting a person's file behind their
back.

## Consequences

- One way to say what a role runs, and one place to read it. The role rows and
  the bot pane no longer have a catalog to disagree with, and the settings bot
  configures a model where it is used (`configure_subbot`, `set_role_binding`,
  `configure_bot_model`) instead of naming an entry that another row picks up.
- An agent that still calls `register_model` or `model_entries` gets
  `unknown tool`, not a deprecation: the tools were the app's door to a set that
  no longer exists, and the model a bot's work runs is set with the subbot and
  role tools that replaced them.
- A profile upgraded from a build with the catalog keeps its shared bot default
  and loses nothing else. Its `model-registry.json` remains on disk, unread,
  with its `entries` intact — a copy, not a setting.
- The Antigravity surface budget (issue #282) gains room: removing the two
  declarations took the review, child and delegating-parent shapes under it.
