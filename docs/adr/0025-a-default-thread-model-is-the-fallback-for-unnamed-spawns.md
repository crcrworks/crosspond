# 0025 — A default thread model answers the spawns no purpose label does

Date: 2026-11-30
Status: accepted

Amended by: [0026](0026-a-shared-bot-default-above-the-harnesss-own.md) — the
  shared default's picker is also on the **Defaults** card at the top of the
  page (issue #85); the section below keeps the every-bot row and the per-bot
  rows, unchanged.

Superseded by: [0054](0054-the-registry-is-a-catalog-not-a-router.md) — a thread
  runs the subbot it was started as, whose model configuration decides what it
  runs, so nothing resolves a spawn through a `default` entry; the reserved
  label and its rows are removed, and a `default` entry already on disk is
  dropped when the store opens (issue #243).

## Context

ADR 0021 made a thread run a **registered model entry**, named by its free-form
purpose label on the spawn (`implementation`, `review`, `japanese`). That left
two spawns without a thread model of their own:

- a spawn that names nothing inherits the bot's conversation binding, however
  unlike the bot's own work its threads are;
- a spawn that names a label nothing answers is refused by name — right, but it
  leaves an agent that was told "start it on `review`" with no way to fall
  back, and no place for a person to say what threads normally run.

The want (issue #78) is one sentence: *threads should normally use this model,
even though the bot itself uses another one* — configured once for every bot
and overridable for one bot, without turning the default into a second catalog
and without quietly re-pointing a spawn that named a purpose.

## Decision

**`default` is a reserved purpose label.** It is normalized (case and
whitespace) like every other label and stored as an ordinary registry entry —
same IPC (`SetModelRegistryEntry`, `ListModelRegistry`,
`DeleteModelRegistryEntry`), same scope rules (shared, or one bot's own), same
catalog checks at registration and at spawn. Nothing about it is a second
store: a default *is* an entry, and everything the registry does (listing,
deleting, a model leaving the catalog) applies to it.

What makes it the default is only how a spawn **resolves**:

1. a named purpose label that resolves in this bot's scope — the thread runs it;
2. else the default in this bot's scope (the bot's own first, then the shared
   one) — the thread runs it, and `BotThread.model_requested` records the label
   that was asked for and answered;
3. else nothing resolves: an unnamed spawn inherits the bot's binding as before,
   and a spawn that named an unknown label is **refused by name** as before —
   with the registry's own words, which name what is registered (or say to
   register one first), not the bare label the spawn happened to use.

The order is what keeps the default honest. It never answers a spawn that a
purpose label legitimately answers, and it never papers over a *refusal* that
says what the caller should have named — an entry that belongs to another bot,
or a name that fits several — because that refusal is the answer. It only
answers what nothing else did.

**The thread records what answered it.** `BotThread` gained
`model_entry_id` and `model_requested`: which entry the thread actually runs
(the default's, when the default answered) and, when the default answered an
unknown or absent label, what was asked for. A thread's row can then say "you
asked for `review`, this ran `default`" rather than looking like a spawn that
named the default.

**Both spawn doors use it.** `SpawnBotThread` and `StartTask` resolve through
the same `ModelRegistry::resolve_spawn`, so an agent starting a task and an app
starting a thread cannot disagree about precedence.

**Both management surfaces show it.** Settings → Bots has a **Default thread
model** section before the purpose labels — one picker for every bot (the shared
default) and one per bot (its own, which wins) — and it stands even with no
purpose labels at all, because it is the thing a person sets first. The shared
default also has a picker on the **Defaults** card above the bots (amended by
[0026](0026-a-shared-bot-default-above-the-harnesss-own.md)): both doors write
the registry's one `default` entry, so what one shows the other shows. The bot's
own sidepane shows the default it would run and says which scope answered: its
own override, or the shared one it inherits (and, with neither, that its
threads run the bot's model).

## Consequences

- A person sets "threads normally run this" once, or per bot, and it is what
  they claim it is: anonymous and unmatched spawns run it; named purposes still
  win; nothing about the bot's own conversation changes.
- An unknown label is no longer a dead end when a default exists, but it is
  never disguised: the thread carries the label that was asked for.
- `default` is not a purpose label anyone can also use for a purpose: naming it
  in a spawn runs it like any entry, which is the same model, and a purpose
  cannot be called `default`.
- A default whose model has left this device's catalog is refused by name
  rather than skipped: falling through to the bot's binding would hide that the
  configured fallback is no longer runnable.
- Deleting the default returns the spawns it answered to the old behavior —
  inheritance for unnamed spawns, refusal for unknown labels — without a
  migration.
- The automation door is not one of the two: `automations::start_child` spawns
  its thread with no model entry (`None`, which means inherit), so it runs its
  bot's binding however the default is set. Whether an automation's thread
  should take the default is a decision for that door, not a silent side effect
  of this one.
