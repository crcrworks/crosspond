# 0055 — A surface fits what the harness keeps

Status: accepted (issue #282). Supersedes the reading of ADR 0029 that a
per-declaration size is what Antigravity holds to. Amended by
[0083](0083-a-bots-prompt-is-paid-for-once-per-session.md): the per-declaration
budget now compacts oversized declarations for every named harness (issue
#509); the whole-surface fitting below remains Antigravity's.

## Context

Antigravity never refuses a tool declaration; it drops one it cannot carry, and
says nothing. ADR 0029 measured those losses one declaration at a time and set a
budget of 1536 bytes per declaration. Three live runs say the measure was the
wrong one:

- issue #107: 75 declarations offered, 67 in the function table, the eight
  largest gone (35,423 bytes shed; the largest kept was 2340).
- issue #174: five gone, the largest kept ~1975 (10,092 bytes shed).
- issue #282: 75 offered, 71 kept. The four missing were `request_mcp_change`
  (1532 bytes), `create_theme` (1531), `show_visual` (1519) and `update_theme`
  (1515); `automation` at 1512 stayed. The kept declarations totalled 54,803 of
  the 60,900 offered.

A per-declaration limit cannot be 2783, then 1975, then 1513. What explains all
three is a budget for the *sum*: the harness drops the largest declarations —
the order every run shows — until the total fits. The suite's per-declaration
guard was still satisfied in all three runs; it could not have caught any of
them.

## Decision

The surface is fitted before it is handed over, and the fitting is the harness's
own rule expressed in words instead of tools: from the largest declaration down,
property descriptions are taken away until the whole surface is under
`DROPPED_SURFACE_BUDGET` (`tools::declarations::fit_surface`). No tool, no field,
no type, no choice and no `required` membership is dropped, and every tool's own
description stays.

The budget is 52,528 bytes: the bot conversation's surface with every property
description gone — the smallest this server can make the 75-tool surface — and
2,275 bytes under the largest surface a harness was seen to keep (54,803), so a
measure that is not bytes is still given room. The per-declaration budget stays
where ADR 0029 put it and now only decides which declarations get the compact
text first.

A shape with more tools (the settings bot's, 81) cannot reach the budget with
words alone. `fit_surface` takes every description it can, logs the shortfall,
and `the_surface_antigravity_is_offered_fits_the_surface_budget` names the shape
— declarations to trim, not a loss to ship in silence.

## Consequences

- The whole surface is protected, not one declaration at a time; a bot keeps
  every tool it was offered, which is what the incident cost (`create_thread`
  and `update_task` were reported missing mid-session).
- Property prose is the currency. In the 75-tool shapes it is all spent; if the
  catalogue grows, this budget runs out before the harness's does, and the test
  fails with the shapes that need trimming.
- The settings bot's shapes stay over the budget until their declarations are
  trimmed. They are named in the test, so the gap is a recorded task.
- A run's bot identity — which decides the `own`-gated tools — is read from the
  chat row (`Inner::own_conversation_bot`) rather than the bot row, and a
  disagreement between the two is logged: an identity the doc has not caught up
  on must not shrink a surface mid-session.
