# ADR 0083 — A bot's prompt is paid for once per session

- Status: accepted (issue #509)
- Date: 2026-12-10
- Amends: 0011 (memory files), 0055 (a surface fits what the harness keeps)

## Context

A bot's turn was assembled every time and put in front of the user's words:
`doc_host::bot_prompt` into `sessions::drive_run`, then the harness's prompt.
The prompt is not small — identity, the person-facing voice, thread rules, the
bot's instructions, `MEMORY.md`, memory guidance, the home and projects, the
brief discipline, labels, automations and mail etiquette. On the first turn
that is the context the model needs. On every later turn the provider session
already holds it, and a second copy was sent inside the user message: Pi keeps
its native JSONL session and ACP agents restore their session with
`session/load`/`session/resume`, so both were being handed the whole prompt
again for no new information. The copies accumulate in the conversation, so the
cost grows with each turn rather than being paid once.

Two more copies rode along. `BotStore::assemble` read `MEMORY.md` into
`## Your memory` and then walked `memory/` to list every topic under
`## Memory`; a bot that keeps its index current, as its prompt asks, had the
same names in both sections every turn. And every harness was handed the full
tool text: the compact declarations existed, but only Antigravity used them.

## Decision

1. **A fresh provider session gets the bot prompt; a resumed one gets it only
   when it changed.** `sessions::drive_run` fingerprints the assembled prompt
   per chat and harness. A new session is sent it; a resumed one is sent it only
   when the fingerprint differs from the last prompt that harness's session was
   given. The harness is part of the key because a chat can switch provider and
   switch back: the session resumed then froze an older prompt, and the other
   provider's run must not mask the change. Pi's resumed JSONL and ACP's
   restored session already contain the unchanged prompt, while a memory edit
   or a new instruction set is a changed prompt and still reaches the next
   turn. An archived bot sends no prompt and forgets its fingerprint, so
   unarchiving reaches a session created while it stepped aside. The
   fingerprint is in memory, so a restart sends the prompt once more rather
   than risking a session without it. The prompt never enters the transcript,
   so the doc keeps only what was said.

2. **A fallback to a fresh session gets it back.** When a resumed session is
   lost or corrupt, the engine's recovery prompt now carries the bot prompt
   ahead of the prior transcript (and ACP had no recovery prompt when the
   history was already wrapped; it now gets the wrapped prompt itself). Pi
   consumes that recovery prompt on an unrestorable resume, as ACP already did,
   so a fresh fallback starts with identity and history instead of neither.

3. **`MEMORY.md` is the only topic index in the prompt.** The `## Memory`
   section names the folder, says where the bodies live and how to search them,
   and stops there; it no longer walks `memory/` for a second listing. A bot
   that adds a topic and updates its index has it in the prompt through the
   index it wrote.

4. **Every eager named harness gets the compact form of an oversized declaration.**
   The `1536`-byte line that Antigravity's per-declaration budget established
   now decides compaction for every eager harness the engine launches, because
   every request pays for the words. Antigravity keeps its second pass that fits
   the whole surface to what the harness will hold (ADR 0055). A server launched
   with no harness name (a person running `zeron mcp`) still gets the full
   reference. Pi is amended by
   [0087](0087-a-pi-surface-is-core-tools-plus-search.md): its bridge keeps
   only core tools eager, so only those are compacted and deferred declarations
   stay full for `tool_search`.

## Consequences

- The prompt's token cost is one per conversation (plus one per actual change)
  rather than one per turn, so the per-turn input no longer grows by a
  prompt-sized block.
- A bot conversation's tool surface pays the compact descriptions on every
  harness; the full text remains available to an unnamed server and in the
  source for the tools that need it.
- A topic file's name reaches the prompt only because `MEMORY.md` names it. A
  bot that writes a body without updating its index can still find it with
  `memory_search`; it is not listed for it.
- A session that cannot be resumed starts fresh with the same context a new
  session would have had, rather than a blank conversation missing the bot.
