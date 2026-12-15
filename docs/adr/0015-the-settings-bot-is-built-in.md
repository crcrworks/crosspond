# 0015 — The settings bot is built in

Date: 2026-11-29
Status: accepted

## Context

A person had no way to make a second bot. `CreateBot` exists, but it is an app
call: a client mints the id, and the UI never offered a form (design 3.9 —
issue 39 — and the OpenBot precedent it comes from, where only the first bot was
made by hand and every later one was asked for in conversation).

Two things follow from abandoning the form:

- Something has to exist on the first launch that can be asked. A person with
  no bots has no conversation to type in.
- Making a bot cannot be a client's private arrangement: it needs an identity
  (who made it), a home directory and a conversation on the right device, and
  it has to be refusable when it cannot work (a model the backend does not
  declare, a project that does not exist here).

## Decision

**One bot is the engine's: `settings` ("Settings").** When a profile has no bots
at all, the engine seeds it — row, home directory (`BOTS.md` with a seeded
persona, `MEMORY.md`, `memory/`), its conversation (an ordinary chat carrying
the bot's id, its binding and its home as the cwd) and its bundled skills —
before anything else can ask. A profile that already has bots is left alone, so
an upgraded engine never adds a second Settings to someone's sidebar.

**It is a normal bot.** Nothing special-cases how its turns run: same prompt
assembly, same voice (ADR 0014), same memory, same threads. Only its creation,
its skills, and the two rules below are the engine's.

**Making bots is its tool surface, not a client's.** `NewBot`, `BotSettings`,
`SetBotBinding` and `DeleteBot` are on the agent allow-list, and the engine
accepts **all four** from an agent only when the calling chat is the settings
bot's own conversation (`Caller::Agent`, `bot_conversation()`); any other bot,
an ordinary chat, and a child thread are refused by name. `NewBot` and
`BotSettings` have no non-agent caller at all; `SetBotBinding` and `DeleteBot`
keep the app's: `Caller::Local` and `Caller::Peer` pass `settings_writer`, so the
composer's model picker still writes a binding, and a client may still delete a
bot. That asymmetry is the point — the person may do what they always could, an
agent only where the work is the settings bot's job. `CreateBot` stays the app's
(id minting) but no UI offers it, and the settings path is the one with a person
in the loop.

**Deletion is refused for the settings bot, whoever asks.** Not a sentence in
its prompt: `DeleteBot` refuses `settings` for the app, a peer device and the
bot itself. A prompt-only rule would be one misread turn away from removing the
only way a person has to make a bot.

**Its skills are the existing format.** `create-bot`, `configure-model` and
`delete-bot` are written to `<home>/.agents/skills/<name>/SKILL.md` — the shared
cross-agent convention the harness discovery already scans from a turn's cwd,
which is the bot's home. No second format, no new lookup path, and no MCP-level
skill registry: a bot that moves home takes its skills with it, and a harness
that reads `.agents/skills` finds them like any other. The text is compiled into
the engine and rewritten only when it differs, so a new build's guidance reaches
a bot seeded by an older one; a skill directory the engine does not ship is left
alone (those are the person's, or the bot's own).

**`configure-model` is scoped to a bot's binding.** Issue 39 asked for the
per-purpose model registry (#33) when it lands; until then the skill reads and
writes the one binding a bot has — harness, model id, effort level — through
`BotSettings` and `SetBotBinding`, and the engine still refuses a model the
backend does not declare (native parity).

## Amendment (2026-12-14): the row is per device, under a device-scoped key

A workspace can be synced across devices (direct sync, ADR 0038), and every
profile seeds its own `settings`. One row keyed by the id alone therefore had
two writers for one row: the later device's seed replaced the other's
`deviceId`, `home` and `conversationChatId`, so the host showed the paired
device's Settings and its turns were routed there.

The row is still **one per profile and still id `settings`** — the id is what
the MCP tools, the settings surface, deletion refusal and the bot inbox are
gated on — but it is stored under a **device-scoped row key** (`settings@<device>`).
`read_bots`/`bot` show a device only its own row; a legacy plain `settings` row
is migrated to its owner's key on boot. A row another device's sync replaced is
seeded again from this device's home and its existing Settings conversation,
but only when this profile actually had Settings before: a device-local marker
(or the Settings home/conversation still being here) proves it. A foreign
Settings row alone is not evidence of replacement — a profile that has bots of
its own and never had a Settings row stays without one even when another
device's Settings row is in its registry (issue #619). Ordinary (UUID) bots are
unchanged: they sync as before and are not scoped, and a peer replica's
Settings row is never merged into or used as a fallback for this device's
(issue #616).

The Settings bot's **background inbox chat id** is device-scoped too
(`bot-inbox-settings@<device>`, issue #603). The legacy unscoped
`bot-inbox-settings` chat on the device whose Settings row owns it is migrated
to that id with its transcript; another device's legacy row is left for its
owner. `bot_of_inbox_chat` understands the device suffix, so the chat still
classifies as the one `settings` bot's background chat.

A thin phone viewer (the engine-free client) solves the device id from
`/direct/self`'s `hostDeviceId` over its pinned link, caches it with its
per-host store, and reads that host's `settings@<device>` row, so a phone shows
the Settings bot of the host it is paired with. Desktop engines have their own
profile and keep their own Settings row.

## Consequences

- The first launch has a conversation, not an empty sidebar, and a person who
  wants a bot asks for one. A "+" that opens that conversation is a client
  choice; no creation form is added (issue 39, criterion 4).
- The settings bot's instructions are seeded once and belong to the person
  afterwards: editing `BOTS.md` retunes it, and a re-seed never overwrites an
  edited file (only an untouched template is replaced).
- Its binding starts as the harness this device actually offers, with no model
  pinned, so a fresh profile never claims a model the device does not have and
  never names an agent that is not installed (ADR 0018).
- Tests that count bots in a fresh profile see one row (`settings`); those that
  assert a person-made bot's survival now look it up by id.
- What the bot *is* (its persona, its instructions, these skills) lives in
  `crates/engine/src/settings_bot.rs`; how a bot is made stays in `bots.rs` and
  the RPC surface, unchanged, so the app's `CreateBot` and `NewBot` cannot
  drift into two kinds of bot.
