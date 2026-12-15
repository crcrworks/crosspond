# 0018 — The settings bot seeds onto a harness the device has

Date: 2026-11-29
Status: accepted

## Context

A fresh profile is seeded with one bot, Settings, and Settings is the only way a
person makes another one (ADR 0015). Its binding was the engine's default
harness — `ZERON_HARNESS`, else `claude-code` — used unconditionally.

That default is a *fallback for chats with no config row*, not a statement that
the agent is installed. On a machine with no `claude` binary, the seeded bot's
first turn failed before the harness started (`harness binary not found:
claude`), so the one conversation a first launch has could not answer, and the
person had no bot to ask for a second one. Production data showed exactly that
shape: bot `settings.backend = {"harness":"claude-code"}`, its conversation on
the same harness with no model pinned, no `claude` anywhere on PATH or in the
documented fallback locations, and Pi installed and working. Repointing the
binding by hand to Pi fixed the turn (issue 51).

The companion bug that made the manual repair awkward — the bot model picker
writing `SetBotBinding` without its harness — is fixed separately (#52).

## Decision

**The seeded binding is chosen from what this device offers.** `ensure` passes
the app-resolved default harness through `settings_bot::seed_harness`, which
takes, in order:

1. the default, when the device offers it — an explicit `ZERON_HARNESS`, an
   embedder's choice, `mock` (the dev/test seam, never "installed" and never
   needing to be), or Claude Code on a machine that has it;
2. otherwise Claude Code if it is installed — the historical default keeps its
   precedence, but only where it actually exists;
3. otherwise the first harness the device offers, in catalog order (the
   registry's, so it is deterministic, not whichever probe finished first);
4. otherwise the default after all: a bot naming the missing agent is better
   than an empty sidebar, and the engine logs a warning when this is what
   happened.

"Offers" is `HarnessRegistry::enabled_set()` — installed, and not switched off
in Settings → Providers. It is asked for lazily, only when the answer is needed
(a profile with no bots, or a seeded row still on its untouched binding),
because each entry's presence is a CLI probe and the first one can wait on the
login-shell snapshot the boot warms in the background.

**Sign-in readiness is not part of the order.** The engine learns it from the
account snapshot, which is detected asynchronously and later than seeding; a
signed-out agent is one Settings → Providers visit away from working, while an
absent binary is a dead bot, so the order is installed-and-enabled. Where the
engine *can* know readiness (an agent choosing a delegate, `crates/mcp`), the
existing connected-first preference stays as it is.

**The failure with nothing installed says what to do.** `HarnessError::NotInstalled`
now reads `harness binary not found: … — install the agent in Settings →
Providers, or pick another one for this bot (its model picker)`. The driver's
own parenthetical (everywhere it looked, how to override) is unchanged, and the
catalog failure classification still keys on the same phrase.

**A seeded row that is still the seed's shape is repaired once.** On an upgrade,
a Settings row is repointed (row and conversation) when all of these hold:

- nothing has written the row since it was seeded (`updated_at` is None — every
  write, the person's model pick in the composer included, stamps it);
- no model and no effort level are pinned, so no catalog entry the person chose
  is dropped;
- its conversation has no model or effort pinned either. Its harness may
  differ from the row's: an older harness left on a reused conversation (issue
  #615) is stale and is repaired with the row rather than read as a person's
  composer choice. A reused Settings conversation's config is likewise brought
  to the new binding when the row is seeded again;

and the chosen harness differs from the row's. A binding the person wrote is
never repointed, including a deliberate `claude-code` with nothing pinned: the
engine cannot tell that from the seed's default, and the row's own history can.
The repair is a normal write, so it does not repeat.

## Consequences

- A first launch on a device without Claude Code starts on an agent it has, and
  Settings can be asked for a bot straight away.
- `ZERON_HARNESS` still picks the harness for everything it picked before —
  chats with no config row, and the seed — and `mock` keeps powering the e2e
  smoke, because a named harness the device offers wins.
- An explicit override naming an agent that is *not* installed (or is switched
  off) does not seed a dead bot: the seed falls to an agent that works, and the
  default still governs chats with no config row. The dev flows that care about
  this one (`mock`, and tests' explicit harnesses) argue for the override to be
  honoured, and are: they are either not real harnesses or are installed.
- A profile whose seeded harness disappeared (uninstalled, renamed, moved) is
  recovered by the same rule the next time an agent it does have is enabled.
- Boot pays the installed probes only when seeding or repairing; the common
  start of a profile with a written Settings binding does not probe at all.
