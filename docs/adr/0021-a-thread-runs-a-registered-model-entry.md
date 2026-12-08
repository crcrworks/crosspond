# 0021 — A thread runs a registered model entry, and the picker stays the chat's

Date: 2026-12-06
Status: accepted
Superseded in part by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)
  — role → subbot binding replaces label routing, and the subbot's model
  configuration decides the model; the registry stays as the device model
  catalog that configuration picks from (issues #239, #243).
Superseded by: [0076](0076-a-model-is-named-where-it-is-used.md) — the catalog
  itself is gone; a subbot, a role and a bot name their harness, model and
  effort directly (issue #475).

## Context

A bot's conversation runs its **binding** (`Bot.backend`): the model the person
picked for the bot (ADR 0011). A thread the bot starts inherited that binding at
birth, and there was no way to say anything else — every thread of a bot ran the
bot's model, however different the work (a review is not an implementation, and a
cheap classifier is not a reviewer).

Issue #18 put the bot's model picker in the host's session frame (`bot` in
`session_value`) so the composer could read and write the *binding* rather than
the conversation chat's copy of its config. That was right for the conversation
and wrong for a thread: a thread's chat also carries `botId` (identity and
memory come from the bot's home), so the same frame made a thread's picker write
`SetBotBinding` — picking a model *inside* a thread silently re-pointed the bot,
and every other thread, and the conversation.

## Decision

**The harness owns a model registry**, as a closed choice set over what the
device's harnesses offer. An entry is a free-form **purpose label** the engine
never interprets (`implementation`, `review`, `japanese`), plus a harness, an
optional model and an optional effort. Entries are either **shared** (no
`botId`: defined once, named by every bot) or **one bot's own** (which wins over
a shared entry of the same label). It is not a second catalog: registration goes
through the same check a bot's binding does (harness resolved, model discovered,
effort level on that model's ladder), and a spawn checks again, because a model
can leave a catalog after it was written.

**`SpawnBotThread` may name an entry (`model`)** — by label, id, or a unique id
prefix. The thread then runs *that* binding, and the bot's binding is not
touched: a thread's model is the thread's. Naming nothing inherits the bot's
binding, which stays the birth-time default. Naming something the registry does
not hold is **refused by name**, never read as a model id, and an entry whose
model this device no longer offers is refused rather than substituted — a thread
silently running on another model is a lie about where the work went. An entry
another bot registered for itself is not this bot's to name, and an agent can
only register, retune or delete within its own scope (its own bot, or shared).
The **settings bot is the exception**: it arranges every bot's entries, shared
or one bot's own, as the person's app does — settings work is delegated to it
and applied in bulk (ADR 0022), so the scopes the Bots page offers are scopes
its `register_model` can name.
That scope is read from the stored entry, not just from the request: naming
another bot's `id` is refused rather than taken over, and an entry never moves
between shared and a bot's own by being rewritten.

**The picker stays the chat's, per chat kind.** The session frame now says
whether a chat is a bot's *conversation* or a *thread* it started
(`bot_thread`); the composer's binding path applies only to the conversation. In
a thread the picker reads and writes that thread's chat config like any other
chat, and the bot's binding is never written from it.

Registration is machine-operable: `ListModelRegistry` / `SetModelRegistryEntry` /
`DeleteModelRegistryEntry` over IPC, and the `model_entries` / `register_model`
tools for a bot's own conversation. The app writes through the same calls.

## Consequences

- A bot delegates to the model the work deserves, one spawn at a time, and its
  own conversation keeps answering on the model the person chose for it.
- The choice set is verifiable: an unregistered label, an unavailable model, or
  another bot's entry is an error with a name in it, not a silent fallback.
- A pick made in a thread is a pick of that thread; the bot's binding changes
  only from its own conversation (or `SetBotBinding` directly).
- Threads already started keep what they were started on; deleting an entry
  only makes a later spawn naming it fail.
- `BotThread` carries the entry's `label` (and its `reasoning`) so the row says
  why the thread runs what it runs.
