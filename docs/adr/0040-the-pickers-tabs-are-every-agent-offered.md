# 0040 — The picker's tabs are every agent offered, and say why one lists nothing

- Status: accepted
- Date: 2026-12-08
- Issue: #196
- Builds on: 0011 (a bot conversation's model picker reads its binding)

## Context

A packaged Crosspond on a fresh `~/.zeron` with two providers configured in
Settings (OpenCode among them) showed the model picker with Claude Code's
models alone: the search field read *Search Claude Code models…* and the chip
below *Agent default (Claude Code)*. Nothing said the other providers were
there at all, so a person who had just switched them on read the picker as
ignoring Settings.

Two conditions dropped them, and both were silent.

- `chat.catalog` (`apps/zgx/src/chat.rs::catalog_of`) listed an agent only
  with the models it had: `by.get(id).filter(|l| !l.is_empty())` skipped every
  agent whose `ListModels` answered with nothing. A provider that is installed
  and switched on but signed out, or whose command just failed, was therefore
  indistinguishable in the picker from one that was never set up. The reason
  the engine gave died in an `eprintln!`.
- Every harness the engine calls **offered** (installed, and not switched off)
  is a real tab already: `apps/zgx/ui/ds/model_picker.luau` renders its tab
  from `chat.catalog.harnesses` and says *No models* / *{agent} has none to
  offer* under it. It was only ever handed agents that had models.
- Provider configuration reached the picker only at launch: `agents.set_enabled`
  and `agents.install` republished `agents` but never `chat.catalog`, so a
  provider switched on in Settings needed a restart to appear (a sign-in did
  not: that went through `chat::accounts_changed`).

## Decision

**Every agent the device offers is a tab, and one with no models says why.**

- `catalog_of` lists all of `chat.catalog.harnesses`, with whatever models each
  has (possibly none). An agent whose listing failed carries `note`, one word:
  `missing` (its command isn't installed), `signed_out` (the account needs a
  sign-in), or `failed` (anything else). The engine's own sentence is long and
  in English; the tab has room for one line in the person's language.
- **The word is the host's, the sentence the design system's**: `models_note`
  classifies the engine's error (`missing_executable`, `auth_required`, …) and
  `ds/model_picker.luau` says it as `ds.model_picker.why_missing` /
  `why_signed_out` / `why_failed`, else the existing *has none to offer*.
  Locales carry the three, as every other picker string.
- **The notes are kept with the models**, per device: `Chats.model_notes` here,
  `Remote.notes` for another device's catalog (and the kept-ahead copies in
  `known_remotes`), cleared when a listing succeeds and set again by
  `accounts_changed` when a sign-in still doesn't list.
- **Configuration reaches the picker without a restart**: `chat::harnesses_changed`
  (the pattern `accounts_changed` set) lists the agents and their models again,
  and `agents.set_enabled` / `agents.install` call it when the engine's answer
  replaces the list. Asked for while a listing is already in flight, it is
  remembered (`catalog_again`) and looked at again as that one lands, so a
  switch flipped during the first look isn't lost.
- **Uninstalled agents stay out.** `installed: false` (and the dev rig's
  `mock`) are not the picker's: Settings → Providers is where an agent that
  isn't on this Mac is installed, and the picker would be offering a tab that
  can never run. Only the installed-and-offered set is tabbed.

## Consequences

- A provider configured but not usable is visible, with the next step in it
  (*Sign in to OpenCode to see its models*), instead of missing.
- The settings pages that read the same catalog (a bot's binding, the
  composer's switch row) also see the agents without models; they show the
  same *No models* under the tab, and a model list of none.
- The picker's tab strip no longer means "agents with models": a catalog whose
  every agent failed still shows every tab. `state` and `complete` are
  unchanged, so a chat's chip does not wait on an agent that has nothing.
