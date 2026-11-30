# 0027 — A resumed session whose tool list moved is replaced

Date: 2026-11-30
Status: accepted

## Context

Crosspond stamps its own MCP server onto every run it drives, and each harness
lists that server's tools when it connects it. Two things made that list and
what the engine offers drift apart on Antigravity (issue #99):

- The engine decides the surface **per identity** — a bot's own conversation is
  offered `automation`, `create_thread`, a task's workflow and its ledger, while
  a plain chat gets none of them (`zeron_mcp::offered`). That surface is
  therefore tied to the chat, not to the harness.
- Antigravity connects a session's MCP servers **once**, when the session is
  created. A probe against 1.5.20 that grew a stub server's tool set between
  steps saw exactly one `tools/list`, at `session/new`, and none at
  `session/resume`; the resumed session kept serving the list it connected.

A Settings bot conversation started before its identity reached the session was
thus offered `automations` and `automation_runs` but not the `automation` that
creates one. Its `automations` call answered "use `automation` with action
`create`", its thinker concluded tool definitions lacked automation creation,
and it told the person the feature does not exist. Everything below the session
— the engine, the bot's identity, MCP authorization, the static catalog — was
already right.

## Decision

**The engine records the Crosspond tools a session was handed, and an
Antigravity session whose record differs from the surface offered now is
replaced by a fresh one.**

- `zeron_mcp::offered(&Origin)` is the one filter `Tools::list` applies, exported
  so the engine reads the same surface the session will (no second copy to
  drift).
- When a run starts a session, `AgentEvent::SessionStarted.tools` carries that
  surface into the journal. A driver that learned the tools from its own MCP
  connection keeps them — the engine only fills an empty list.
- Before resuming, a chat's journal is read for the session's recorded tools. If
  they differ — as a set, so a reordering is not a difference — the resume is
  dropped and the run starts a fresh Antigravity session with the prior
  transcript carried in the prompt, exactly as a lost session already is. The
  chat, its transcript and its person-visible continuity are untouched; only
  the provider session is new. A session from a build that recorded no tools is
  not judged, so upgrading does not restart every conversation once.
- The empty-automations note names this state: if the caller's tool list has
  `automations` but no `automation`, the session's tools are out of date, and
  the creating tool exists.

## Alternatives

- **`notifications/tools/list_changed`** — the ACP client lists tools at session
  creation and does not re-list on resume; the probe shows no subscription to
  re-run. Nothing to notify.
- **Naming the injected server per identity** (`zeron-ada`) — Antigravity caches
  tool definitions on disk per server name, so this would give each bot its own
  cache, but it renames every tool the agent sees (`mcp_zeron_ada_automation`),
  which breaks the prompts, the transcripts and the recipes that name
  `mcp_zeron_*`, and multiplies caches instead of keeping them true.
- **Restarting on every resume** — loses nothing but drops the value of resume
  entirely (context reuse, prompt caching) for a case that changes when a tool
  surface changes, which is rare per chat.

## Consequences

- A tool that becomes visible for a chat reaches it on the next turn, at the
  cost of one fresh session and one replayed transcript for that chat.
- Harnesses that do re-list on resume keep their sessions: the check is the
  recorded surface, not the harness's name, and only Antigravity is known to
  freeze it.
- The engine's tool surface has one definition (`zeron_mcp::offered`), which the
  session record, the MCP server and the regression tests all read.
