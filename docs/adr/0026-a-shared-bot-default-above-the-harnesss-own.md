# 0026 — A shared bot default answers the bots that pin no model

Date: 2026-11-30
Status: accepted
Amended in part by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)
  — the bot half holds; a thread resolves the `worker` subbot, whose model
  configuration defaults to inherit-parent, so the shared thread default stops
  being the resolver and the registry stays a catalog (issue #239).
Amended in part by: [0079](0079-a-model-is-named-where-it-is-used.md) — the
  shared bot default itself is unchanged; it moves out of `model-registry.json`
  into `bot-model-default.json` with the catalog's removal (issue #475).
Amended in part by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md)
  — since issue #641 the shared bot default is a creation-time initial value
  copied into a new bot's own binding, not a live per-turn resolution layer;
  existing unpinned bots are snapshotted once at upgrade.

## Context

A newly created bot pins no model. Its conversation's picker says
`Agent default (<harness>)` and the turn runs whatever that harness decides —
which is a real state, but a silent one: it is opaque to the person reading the
picker and can change upstream without them doing anything. There was no place
to say what "no pinned model" means, so every bot made without a model was a
small act of faith (issue #85).

Issue #78 added the other half of the picture: a thread-model registry whose
shared `default` entry answers the spawns no purpose label does. That entry had
no obvious editing surface — one row among many in the **Thread models** table —
and, more to the point, it answers **threads**, not a bot's own turns.

The want is one card at the top of Settings → Bots holding both device-wide
fallbacks: what an unpinned bot runs, and what a thread with no purpose runs.

## Decision

**A bot's own turns resolve to: its pinned binding → the shared bot default →
the harness's own default.**

The shared bot default is one `BotBinding` (a harness, an optional model and an
optional effort) in the same device-local store as the registry —
`botDefault` in `model-registry.json` (`crates/engine/src/model_registry.rs`) —
written by **`SetBotModelDefault`** and read by **`GetBotModelDefault`**. It is
checked against this device's catalog exactly as a bot's own binding is
(`SetBotBinding`'s checks, shared through `check_binding`), so a model or
harness the device does not offer is refused by name and nothing is stored, and
writing it is gated like the rest of Settings → Bots (`settings_writer`): a
shared default is a settings change, not a per-bot one.

**It is resolved per turn, never written into a bot's binding.** The host gains
`harness_for_turn(chat_id, &mut request)`, which applies the default and then
resolves the harness the way `harness_for_request` already did; every dispatch
site (the run, the title, the wake and the resume paths, and the session
frame's) goes through it. Applying it means: the chat is the bot's own
`conversationChatId` — not a thread the bot spawned, which resolves through the
registry's labels and their own default (ADR 0025) — and the bot's binding pins
no model — a blank model counts as none, the same reading the catalog check
makes. Then the request's harness, model and effort are the default's.

Two consequences follow, and they are the point:

- a change reaches every unpinned bot's **next turn**, with no restart and
  nothing rewritten; and
- a bot that pinned a model is untouched, whatever the default says.

**Unsetting restores the old behavior.** `SetBotModelDefault` with no binding
clears it; unpinned bots go back to the harness's own default. There is no
migration and no state to unwind.

**One card, two doors, one storage for the thread half.** The **Defaults** card
is the first section of Settings → Bots, above the bots table, with **Bot
default model** (the bot default's picker, `Agent default` when unset) and
**Thread default model** (the registry's shared `default` entry, `Not set` when
absent). The card does not keep a copy of the thread default: its picker reads
and writes that entry through the registry's own calls (`SetModelRegistryEntry`
with the `default` label and no `botId`, `DeleteModelRegistryEntry` to clear
it). The per-bot thread defaults keep their rows in the section below the card,
and so does the shared one: the section's **Every bot** row writes the same
`default` entry the card does, so a person who looks for it there finds it, and
the two doors cannot disagree — one storage, and
`the_card_and_the_every_bot_row_show_the_one_shared_default` asserts it (what
one shows, the other shows, and a clear through either leaves both saying there
is none).

Both pickers offer the device catalog's models and both **revert on refusal**:
the engine's refusal is said in a toast, naming what it refused, and the picker
goes back to what is stored, so a picker never shows a default the engine did
not keep.

**What the composer shows does not change.** A bot's own model picker in its
conversation still reads and writes the bot's binding — what the bot *holds* —
not the resolution the turn runs on. That is deliberate: the picker's job is to
change the bot, and `Agent default` remains a truthful statement that nothing is
pinned. The Bots page is where the fallback above it is chosen, and the card's
own description says so.

## Consequences

- A person can say what "no pinned model" means once, for every bot, and see it
  in the picker's wording; the answer is no longer an upstream default that
  changes without notice.
- Changing it needs no restart: the resolution is per turn, from the bot row and
  the registry, so nothing has to be rewritten or re-synced.
- A bot that pinned a model is never re-pointed by a device-wide default — the
  specificity order is the bot's own choice first.
- The bot default and the thread default are separate settings in one card: the
  bot default writes no registry entry, and the thread default is not consulted
  for a bot's own turns (a thread's default is about threads, ADR 0025).
- A bot default whose model later leaves this device's catalog is refused at
  write time; what an existing default points at is the harness's problem at the
  next turn, exactly as a pinned binding's would be — the engine does not
  silently substitute another model.
- The shared bot default is one device's setting; another device (a bot that
  lives elsewhere) resolves on its own, as its device's catalog requires.
