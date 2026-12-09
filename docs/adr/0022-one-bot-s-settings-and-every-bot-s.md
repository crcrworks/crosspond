# 0022 — One bot's settings in its pane, every bot's in Settings → Bots

Date: 2026-11-30
Status: accepted

Amended by: [0079](0079-a-model-is-named-where-it-is-used.md) — the Model
  catalog the page and the settings bot's tools shared is removed; both edit a
  bot's binding, a subbot's model and a role's model directly (issue #475).

Amended by: [0028](0028-a-bot-s-pane-edits-its-own-thread-models.md) — the
  pane's Model group also edits the bot's thread models (its own `default`, and
  the purpose labels in any scope its rows show), not only its binding
  (issue #106).

Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  Settings gains a Subbots section beside Bots and the per-bot surface gains
  role assignment; one editor per entry still holds, for bindings instead of
  purpose labels (issue #241). The per-bot half is **superseded** by 0046's
  [2026-12-05 amendment](0046-subbots-are-bot-entities-that-act-in-threads.md#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365):
  role assignment is the account's, on the Bots page, and the bot's pane keeps
  its two models (issue #365). One editor per entry still holds.

## Context

A bot's settings had no surface of their own. Its binding could be changed from
the composer of its conversation (ADR 0011, #18), its purpose labels could be
registered by the bot itself or by a tool call, and a rename existed only as an
IPC method the app did not offer at all. Everything was reachable, nothing was
laid out: reading what a bot runs, what its threads may be started on, and
which bot was which meant opening its conversation and looking at a picker.

The person asked for two surfaces (issue #37): one **per bot**, in the right
sidepane, arranged like OpenBot's agent settings — profile, model, MCP servers,
skills, memory, automations — and one **across bots**, a Bots page in the
settings screen: each bot's model and the models available to its threads, for
bulk changes and for seeing the whole arrangement at a glance.

The settings bot already treats these as settings work it does for the person
(ADR 0015): `create_bot`, `configure_bot_model`, `delete_bot`, and the model
registry's `register_model` / `model_entries`. The hard requirement that follows
from that is that the new UI may not be the only way to do anything it does.

## Decision

**Two surfaces, one store, and no new state of their own.** Both read the rows
the app already watches (`WatchBots` → `sessions.now.bots`, `SetBotBinding` →
`bot.backend`, `ListModelRegistry` → `models.registry`, the device catalog →
`chat.catalog`) and write through the same engine calls the settings bot's
tools use. The panes are views; nothing is remembered between them.

**The Bots page is the cross-bot editor.** `Settings → Bots`
(`ui/screens/settings/bots.luau`) lists every bot with the model its own turns
run (a picker, a pick written through `SetBotBinding`) and the purpose labels
its threads may be started on (`of_bot`: shared entries plus its own). A box on
each row selects bots, and the section's trail sets one model on all of them at
once — the bulk change the settings bot performs by calling
`configure_bot_model` per bot. The registry is edited here: a label is added
with the model it means and its scope (shared, or one bot's), and deleted from
the row that lists it. A pick of another agent's model takes that agent with
it, and an effort the picked model does not declare is let go rather than
refused (the composer's rule); the engine checks the model against the device.

**The settings bot may name any bot's scope, as the app does.** A label added to
or deleted from another bot's scope is a tool call, not a page-only act: the
settings bot names `botId` in `register_model` (with `remove` to delete), and
the engine admits it to every scope the page offers while every other agent
stays inside its own (ADR 0021's rule, its settings-bot exception spelled there).

**The pane edits only what is that bot's.** In a bot's settings pane
(ADR 0016, `screens/panel/bot_info.luau`), the profile group's name is a field
writing `RenameBot`, and the model group's picker and effort write
`SetBotBinding`. The purpose labels are shown there but not edited: a label is
shared or a bot's own, so editing it belongs where its scope is visible — the
Bots page. The pane says so on the group. That keeps one editor per field.
(ADR 0028 amends this: the pane's Model group edits its thread models too.)

**Lists arrive and leave while the page is open.** Settings pages are built
once, so both surfaces read through live state rather than a snapshot: rows
keyed by id in `Settings.Each`/`ui.each`, descriptions as functions, and the
pane's thread models in a component over `models.registry`. A bot made while
the app runs, a registry entry set by a tool call or by another window, and a
binding written elsewhere show without a reopen.

**Renaming a bot is machine-operable too.** The pane's name field needed a
write that no tool offered, so the settings bot gets `rename_bot` (a bot by
name or id, the new name), backed by the existing `RenameBot` call — now opened
to the settings bot's conversation and only it, exactly as `SetBotBinding` is.
The engine keeps its person-only refusal for every other agent.

## Consequences

- Every operation either surface performs is reachable over IPC/MCP:
  `configure_bot_model` (its read is the same call without a harness),
  `rename_bot`, `register_model` with `remove` and `botId` (any bot's scope for
  the settings bot, as the app), `model_entries`, and `list_models` for the
  catalog. There is no UI-only setting.
- The reference's 権限 (permissions) group has no crosspond counterpart: there
  is no per-bot permission model, so the pane does not invent one. The group
  list follows the model where one exists.
- A bulk change is N calls, one per selected bot, in the page — the same
  sequence a settings bot makes; the page does not invent a batch RPC.
- Two editors never own one field: the pane renames and repins, the page picks
  and edits the registry. A future field is given to one of them.
- `RenameBot` is in `agent_allowed` and gated by `settings_writer` in the
  engine, like `SetBotBinding`; a bot still cannot rename itself or another.
- The settings bot ships a `rename-bot` skill beside `create-bot`,
  `configure-model` and `delete-bot`, so the tool is used in the person's words
  and the old name is not kept.
