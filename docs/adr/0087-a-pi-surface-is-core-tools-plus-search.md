# 0087 — A Pi surface is core tools plus search

- Status: accepted (issue #691)
- Date: 2026-12-16
- Amends: 0083 (a bot's prompt is paid for once per session), 0029 (a
  declaration the harness will keep), 0055 (a surface fits what the harness
  keeps)

## Context

Issue #509 made declarations compact for every named harness, and #659 made
the 21 plugin/template/theme authoring tools opt-in per bot. Pi's MCP bridge
still registered every offered tool with `pi.registerTool`, however, so Pi paid
for all of their declarations on every model request. OpenBot, Pi's own newer
MCP exposure and other agents converged on a different shape: keep a small set
of core tools directly available, defer the rest behind discovery, and let a
call route reach the deferred tool.

The MCP server's `tools/list` is also the contract every harness driver shares
and the engine records its surface from. Filtering it per harness would make
the listing disagree with the offered surface, and paging it would add a
protocol state to every client. Lazy loading therefore belongs in the Pi
bridge that consumes the list.

## Decision

1. **`tools/list` stays complete, single-page and deterministic.** The server
   returns every offered tool in catalog order (then plugin tools), with no
   cursor, regardless of how Pi registers them. The engine's recorded surface
   and every other harness are untouched.

2. **Pi registers a curated core directly, and the rest through two meta
   tools.** `crates/harness/src/pi/mcp.mjs` holds `CORE_TOOL_NAMES` (identity,
   device/project/chat discovery, reading/messaging, chat/thread/task
   creation, bot mail/memory and command tools). Those tools keep their
   `zeron_<tool>` names. Every other tool from `tools/list` is deferred behind
   `zeron_tool_search` and `zeron_tool_call`:
   - `tool_search` is a deterministic keyword ranker over deferred names,
     descriptions and schema fields (exact names first, then query coverage,
     score, and catalog order), returning up to `limit` (default 5, max 10).
     Up to three strong matches carry their input schema so the model can call
     them in one step.
   - `tool_call` accepts `{name, arguments}` (with `tool` as a `name` alias and
     either bare or prefixed names), resolves only the server's offered tools,
     and runs through the same `tools/call` path as a direct tool, preserving
     timeout bounds, cancellation, error text, `structuredContent` and
     reconnect behavior.

3. **Pi's compaction follows the same split.** In
   `crates/mcp/src/tools/declarations.rs`, `PI_DIRECT_TOOLS` is the Rust copy
   of the bridge's core list (a test keeps the two lists equal). For
   `HarnessId::Pi`, oversized direct declarations are compacted because they
   are paid for every request, while deferred declarations keep their full
   text so the search result carries the original schema. Eager harnesses keep
   #509's compact-over-budget rule; Antigravity keeps its whole-surface fit.

## Alternatives

- **Filter or paginate `tools/list` in the server** — rejected: it changes the
  shared protocol surface, breaks the engine's surface agreement, and leaves
  every other harness to decode cursors.
- **Compact deferred declarations too** — rejected: the full schema is read
  once through search, and losing property descriptions there turns one call
  into a search + describe + call sequence. Core declarations stay compact
  because those are the ones paid on every request.
- **Rely on Pi's built-in `tool_search` / exposure modes** — rejected as the
  contract: Crosspond targets Pi >= 0.85.1, and its MCP bridge drives its own
  single-server children; owning the bridge keeps timeout, cancel, reconnect
  and error semantics identical across Pi versions.

## Consequences

- Pi's per-request direct surface drops from the whole offered catalog to the
  core tools plus two small discovery schemas; the full list remains available
  through search.
- Core tools stay visible without a search step, so discoverability of the
  common paths does not regress.
- The core list lives in both the JS bridge and the Rust declaration module;
  `pi_direct_tools_match_the_bridge_list` fails when they drift.
- Other harnesses are unchanged; Antigravity's declaration-fit guard still
  applies to its own eager surface.
