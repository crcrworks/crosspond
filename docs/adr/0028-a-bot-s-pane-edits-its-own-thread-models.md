# 0028 — A bot's pane edits its own thread models

Date: 2026-11-30
Status: accepted
Amends: [0022](0022-one-bot-s-settings-and-every-bot-s.md)

Amended by: [0034](0034-a-bot-pane-s-model-rows-say-values.md) — the rows say
  values, not the precedence line this ADR put on each of them (issue #158).

Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the pane's thread-model rows become role assignment (which subbot fills which
  role), and each subbot's model is edited where the subbot is managed (issue
  #241). **Superseded on that point** by 0046's
  [2026-12-05 amendment](0046-subbots-are-bot-entities-that-act-in-threads.md#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365):
  role assignment is the account's and lives in Settings → Bots, and the pane's
  Model group is the bot's two models (Bot, Worker) with no role rows (issue
  #365).

## Context

ADR 0022 gave the bot's sidepane its settings and kept the model registry's
editing on the Bots page: "the purpose labels are shown there but not edited",
because a label is either shared or a bot's own and the pane was thought to be
the wrong place to see a scope. In use that split read badly. The pane had two
sections, **Model** and **Thread models**, saying overlapping things about the
same bot: an `Agent` line, the harness's name as a row of its own, a model
picker, then a read-only list of the default thread model and the purpose
labels. What a person could change stood in one section and the arrangement
those changes feed stood in the next, and the read-only one was the harder to
read of the two.

The registry already supports everything the pane needs: shared entries, a
bot's own entries (which win over a shared one of the same label), and a bot's
own `default` override above the shared one (ADR 0025, 0026). The missing
piece was not a mechanism but a surface: the bot's own settings could show its
thread models without being able to set them.

## Decision

**One Model section, in two parts.** The pane's Model group holds, in order,
what the bot's own conversation runs (**Bot**: its binding, `SetBotBinding`),
then what its threads fall back to and may be named (**Thread**): the default
and the purpose labels. Each row is a label and the composer's shared model
picker; the picker names the agent, so the standalone `Agent` line and the
harness name as a row of its own are gone. The rows carry a precedence line
instead — purpose label, then this bot's default, then the shared default, then
this bot's model — which is the order the engine already resolves a spawn in.

**The pane edits the entries its rows show.** A pick on a purpose label
rewrites that entry with `SetModelRegistryEntry`, keeping its id, label and
scope; a pick on the default writes this bot's own `default` entry; the default
picker's **Not set** deletes that entry with `DeleteModelRegistryEntry`, so the
shared default answers again. A new label is added with the model it means and
its scope — every bot's, or this bot's own — and deleted from its row. A shared
label that this bot's own entry of the same name answers says so on the row: it
is not what the bot's threads run.

**Nothing resolves differently.** The pane adds no rule: it reads the same
`models.registry` every other surface reads (`ListModelRegistry`, watched) and
writes through the same two engine calls the Bots page and the settings bot's
`register_model` make. Precedence stays the engine's — a bot's own entry first,
then the shared one, then the bot's binding — and a label nothing answers is
still refused at spawn. ADR 0022's "one editor per field" becomes "one editor
per entry": each surface writes the entries it shows. The pane writes every
entry it lists — this bot's `default` and purpose labels, and the shared
purpose labels its rows carry, which it adds, renames, retunes and deletes as
the Bots page does — while the Bots page writes any scope, the shared `default`
included. The shared `default` has no row in the pane (the pane's row is this
bot's own override of it), so it stays the page's.

**No UI-only state.** What stands open — the add form, the label being
renamed — is a UI state; the entries are the store's. A refusal from the engine
(the agent this device does not run, a model or effort the agent does not
declare, a scope mismatch) is shown where it was written and the picker goes
back to what is stored.

## Consequences

- The pane's Model defaults read as: Bot → Thread, each row a picker named for
  what it configures. The `ui.bot_info.threads.*` copy is the precedence rule
  and the scopes, not a second explanation of the registry.
- A person can fix a bot's thread models where they notice them wrong, without
  going to Settings → Bots. A shared label is editable from either surface; the
  page (or the settings bot) is still where its effect across bots is visible,
  and where the shared `default` is edited.
- Clearing a bot's own default never deletes the shared one; the shared default
  has no clear action in the pane, since it is not the pane's entry.
- Every write is the registry's, so a change made in the pane shows on the Bots
  page and to a bot's own `model_entries` without a reopen
  (`the_pane_sets_the_bot_s_own_thread_default`,
  `the_pane_adds_purpose_labels_every_bot_s_and_its_own`).
- The pane keeps reading through live state: each preset row follows its entry
  by id, so a rename or a retune lands where it stands.
