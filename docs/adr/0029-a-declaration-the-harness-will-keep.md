# 0029 — A declaration the harness will keep

Date: 2026-12-01
Status: accepted; amended by [0083](0083-a-bots-prompt-is-paid-for-once-per-session.md)
— the compact form is now the default for every named harness (issue #509),
not Antigravity's alone.

## Context

Antigravity drops a tool declaration it finds too large, silently: the tool is
simply absent from the model's function table, and nothing on the MCP side
reports it (issue #107). A live Settings bot conversation was handed 75 tools
and its model-facing table held 67; the eight missing ones were exactly the
largest declarations it was offered — `show_visual` (12016 bytes) down to
`update_theme` (2783) — while the largest it kept was `start_task` (2340). The
engine, the MCP server and the tools themselves were all fine: a live
`tools/list` plus `tools/call` for `automation` worked. What failed was the
step between: the declaration was too long to be kept.

So the tool the person asked for (an automation) did not exist for the model,
and the model said so. Nothing about the call was wrong — only how much prose
the call arrived with.

The compaction this decision introduced then lost a tool of its own: in issue
#174 a Settings bot, restarted rather than freshly started, was handed every
tool by the engine and still had no `create_bot` in the table it read — with
`show_visual` (2038), `create_bot` (2038), `workflow_fanout` (2027),
`automation` (2014) and `create_theme` (1975) gone with it. Those are the
declarations that had been sitting just under this decision's budget, so the
budget, not the compaction, was the thing to move.

## Decision

**A harness known to drop oversized declarations is handed the same tools in a
compact form, and only that harness.**

- The engine stamps the harness onto the run's own MCP server
  (`ZERON_HARNESS`, `McpServer::HARNESS_ENV`); `Origin` carries it, so the
  server knows which runtime reads its declarations. A server started by hand
  has no stamp and keeps the full text.
- `tools::declarations::adapt` runs after the surface is settled
  (`offered`, after the delegation adaptation) and only for Antigravity. Every
  declaration over `DROPPED_DECLARATION_BUDGET` (1536 bytes: name,
  description, serialized input schema) is compacted; everything under it is
  handed exactly as it is.
- Compaction takes **words and nothing else**. The tool's description keeps the
  behaviour a caller must know; each property keeps its name, type, enum,
  default and `required` membership. Only the prose moves out — into shorter
  descriptions, the tool's own error replies, and the tools that list what it
  acts on. Handlers, validation and dispatch are untouched.
- Compaction describes the schema it ships with. A delegating parent — every
  top-level chat, a bot's own conversation included — is offered `mode` and
  `wake` where the default shape has `wait` (`tools/delegation.rs`), and that
  adaptation also rewrites `create_chat` / `create_chats`' own text. The
  compact description is therefore keyed by delegation where the delegation
  adaptation touched the text, and `mode` / `wake` keep short descriptions of
  their own: a compact text that named `wait` to a shape without it would be a
  different declaration, not a shorter one. The guard reads the backticked
  identifiers out of the compact text and holds them against the property
  names the catalog knows for that tool in *every* shape: one it knows
  elsewhere but not here is a borrowed field, and the test fails. Comparing a
  compact declaration to its own full form could not catch that, since
  compaction neither adds nor removes a property; a negative test hands the
  default text to a parent's `create_chat` and requires the guard to name
  `wait`. Tests also hold that every property the full declaration described
  is still described (or named by hand in the tool's text).
- The last resort — reached only if words alone ever stop being enough —
  strips the `description` *keyword* and nothing else. The keys of a schema
  map are property names, not keywords: a property literally called
  `description` (`commitment` has one) stays in the call contract while its
  own prose goes, and a test pins that.
- The budget is conservative on purpose, and issue #174 showed 2048 was not
  conservative enough. The 2048 of this decision sat ~13% below the largest
  declaration Antigravity had been seen to *keep* (2340); a live Settings bot
  then lost `create_bot` (2038 bytes), `automation` (2014) and `create_theme`
  (1975) after a session restart, so the harness's real limit is at most 1975
  and the earlier reading was measuring the wrong end of the evidence. 1536
  sits 22% (439 bytes) below the smallest declaration seen *dropped*
  (`create_theme`, 1975), and 34% below the one seen kept. Nothing still
  says what the harness counts — bytes, characters, tokens or schema complexity
  — so the margin is sized to absorb a measure that is not bytes, and the
  budget is the number we can defend, not a guess at its limit.
- A test holds every declaration Antigravity is offered, over nine origin
  shapes, to the budget — including the settings bot's own conversation (and
  the same bot as a delegating parent), which is the only place `create_bot`
  and the other settings tools are offered, so the guard measures the shape
  issue #174 lost the tool in. That test finds the settings-only tools by
  difference rather than by list, so one added to the settings bot later is
  measured too. Another test fails if no shape offers those tools any more, and
  another holds that compaction by words alone is enough (the last-resort form,
  which drops property descriptions entirely, is never reached with the catalog
  as it stands — and strips only descriptions when it is).

## Alternatives

- **Fewer tools for Antigravity** — dropping the seven other oversized tools
  loses features the person asked for, and the issue's own evidence shows the
  harness keeps a large-enough declaration: the fix is the size, not the count.
- **Trimming the full descriptions for everyone** — rejected at the time
  because Claude Code and the rest read those descriptions and their examples
  well. ADR 0083 revisits it: every request pays for the words, so the compact
  form is now the default for every named harness, and only an unnamed server
  keeps the full text.
- **Shrinking the schemas themselves** (merging knobs, moving arguments into a
  blob) — that changes the call a model must make, which is a breaking change
  for every harness and every recipe, to fix a reader that only cares about
  length.
- **Splitting `show_visual`'s reference into a second tool** — the declaration
  is large because the visual DSL is, and a model that has to fetch the
  reference first will not call it in the same turn. Compact prose keeps the
  element list (which is the API) and drops the rest.

## Consequences

- Antigravity is offered every tool every other harness is, at 1.5 kB or less
  per declaration; a Settings bot's `create_bot` declaration goes from 2038
  bytes to 1279 and its `automation` from 3539 to 1465, each with its
  properties, types, enums, defaults and `required` unchanged.
- The compact texts are tuned to the budget, so the guard test fails when a
  later edit pushes a declaration over it: the fix is fewer words, not a larger
  budget.
- A new harness seen dropping declarations joins `drops_oversized_declarations`
  and inherits the whole adaptation; one that reads long declarations keeps
  them.
- The prose a caller loses lives on in the tool's replies and in the sibling
  tools that list what it acts on, which is where a model looks when the
  declaration does not answer it.
