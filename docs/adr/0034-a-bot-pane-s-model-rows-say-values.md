# 0034 — A bot pane's model rows say values, not the rule

- Status: accepted
- Date: 2026-12-01
- Issue: #158
- Amends: [0028](0028-a-bot-s-pane-edits-its-own-thread-models.md)
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  when 0028's rows become role assignment, this ADR's rule transfers to them:
  each row says the value it holds (which subbot fills the role) — child #241.
- Amended again by 0046's
  [2026-12-05 amendment](0046-subbots-are-bot-entities-that-act-in-threads.md#amendment-2026-12-05-a-role-binding-is-the-accounts-and-the-bots-pane-sets-two-models-issue-365):
  the pane's two rows are the bot's model and its `worker`'s, and a role's row
  in Settings → Bots says the subbot bound to it (issue #365). The rule — a row
  says the value it holds — is unchanged.

## Context

ADR 0028 gave the bot's pane its thread models and, with them, a precedence
line on each row: purpose label, then this bot's default, then the shared
default, then this bot's model. It read as the engine's resolution order set in
a settings pane, above the controls it explains, in every state — a sentence
where a value belonged. The pane's other rows (Bot's model, a purpose label's
model) said only their values, so the Model section read as one list of
controls with a paragraph wedged between them.

The rule itself has not changed and has no other home to want: the engine
resolves a spawn by that order (ADR 0025, 0026), and the docs say so. What a
person reading the pane needs is the answer, not the order that produced it.

## Decision

**A row is a label and its value.** The Model group's rows say what is set and
nothing about how a model is resolved: the Bot row's model and effort, the
Default row's, each purpose label's, the effort beside the model's name. The
**Overridden** badge stays — it is a value of the row's entry (whose entry
answers), not an explanation of the order.

**What answers is a value of the Default row.** While this bot pins no default
of its own, the row's control says **Not set** in a word and the line under it
says what a thread with no purpose runs then, in the picker's spelling: the
shared default it inherits (`opencode-go/deepseek-v4.1-flash · high`), or, with
no default anywhere, the model the bot's conversation runs. An entry that pins
an agent and no model is a value too (`claude-code · Agent default`): that
agent's own default is a choice the engine honours, so the row says it instead
of standing blank. With nothing to answer the line is absent and the control
keeps its word.

**The line, not the chip, because the chip has a width.** The picker's chip
caps its label and fades the tail, so a long agent/model id (`opencode-go/
deepseek-v4.1-flash · high`) is cut there — the value has to be a line of its
own, wrapping, where the panel's width is.

## Consequences

- The pane shows values in every state: a set model, a clear action's word, an
  inherited default, a badge. No sentence about resolution stands in the Model
  group; `ui.bot_info.threads.*` keeps the scopes' words, not the rule's.
- ADR 0028's "The rows carry a precedence line instead" and its consequence
  that the pane's copy *is* the precedence rule are withdrawn. Its decision on
  the editing surfaces stands.
- Clearing this bot's own default never deletes the shared one: the row falls
  back to the word and the inherited value, as before.
- A person who wants the order reads the docs; a person reading the pane reads
  what their threads will run.
