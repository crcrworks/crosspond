# 0056 — A runtime's own subagent tools are not threads

Status: accepted (issue #283).
Relates to: [0015](0015-bot-threads-ride-the-native-subagents-tray.md) (a bot's
threads are ordinary child chats), [0046](0046-subbots-are-bot-entities-that-act-in-threads.md).

## Context

On 2026-12-04 the production bot "Crosspond Dev" (Antigravity harness) ran its
investigation in the harness's own `invoke_subagent` tool. The journal has the
call (`"kind":"unknown","name":"Run invoke_subagent"`) and nothing else: no
child transcript, no ledger row, no thread. The work was real and the person
never saw it. The bot had written itself a note to prefer `invoke_subagent`
when `create_thread` failed.

The mitigation in place did not apply. `side_chats_only()` is
`!registry.native_subagents(harness)`, and that is false for every harness
except Claude Code, the only one `zeron_harness::switches_native_subagents`
returns true for. So `ZERON_SIDE_CHATS_ONLY` — and the `initialize` rule that
says to delegate through chats — was never set for an Antigravity run. The run
also has no Crosspond instruction that names the runtime's own tool; the
runtime's system prompt recommends it.

What each harness actually offers, as far as this repository establishes:

| harness | its own delegation tools | can the launch remove them? |
| --- | --- | --- |
| Antigravity | `invoke_subagent`, `manage_subagents`, `define_subagent` | no: `antigravity acp --help` (1.5.20) has no such flag; the launch is `acp --disable-telemetry` (`crates/harness/src/acp/mod.rs`, `antigravity_launch_args`) |
| Devin | `run_subagent` (`crates/harness/src/acp/subagent_devin.rs`) | no switch known on `devin acp` |
| Claude Code | `Agent`, `Task`, `Workflow` | yes: `--disallowedTools=Agent,Task,Workflow` when the person turned native subagents off (`crates/harness/src/claude/mod.rs`) |
| Codex | its agent tools | at thread start (`features.multi_agent*`, `agents.enabled`, `docs/research/codex-subagents.md`), but the engine does not toggle them: turning them back on does not reach a thread that ran off |
| Opencode | `task` / `subagent` (`crates/harness/src/opencode/mod.rs`) | not attempted |
| Pi | none installed (`docs/pi.md`) | — |

Antigravity's tool is also the one Crosspond cannot render: the ACP normalizer
understands Devin's `run_subagent` metadata, so that call gets a child
transcript, while `invoke_subagent` stays an unknown tool part.

## Decision

1. **Where the runtime keeps its tools, `initialize` names them.** For
   Antigravity (`invoke_subagent`, `manage_subagents`) and Devin
   (`run_subagent`) the server's instructions say those tools are not
   Crosspond's, that work started there never becomes a thread, reaches no
   ledger and is never seen by the person, and that the way out is the tool
   that run is offered: `create_thread` (or `start_task`) in a bot's own
   conversation, `create_chat` in a thread or a collaboration run. Where the
   host did remove the tools (`SIDE_CHATS_ONLY`), the existing text stands
   instead — a run is never told to avoid a tool it does not have.
2. **The bot prompt carries the same rule.** `## Where work happens` in a
   bot's own conversation names the two harness tools as examples and says the
   same thing. The prompt is what the model reads before it reaches for a
   tool, and it reaches every harness, including those whose tool names the
   server does not know yet.
3. **The table is in `crates/mcp` next to the instructions, and grows with
   evidence.** A harness is named there only when the repository establishes
   its tool names; guessing a name in a prohibition reads as noise.

The instructions text is not a tool declaration: ADR 0055's surface budget is
untouched.

## Consequences

- The incident's harness gets a rule aimed at the exact tool its own prompt
  recommends, on every run, without a launch switch Antigravity does not have.
- A harness with a switch keeps the existing behaviour: the person's choice
  decides, and the removed tools are not named as forbidden.
- Codex and Opencode keep their own agent tools (they are rendered with child
  transcripts where they are understood); the bot prompt's rule still tells a
  bot not to hand work product to them. If those become a problem, the same
  table is where they are named and a switch is where they are removed.
- **Not verified**: that a live Antigravity bot, asked to investigate, now
  reaches `create_thread`/`start_task` rather than `invoke_subagent`. This
  worktree has no bot conversation to drive a real model from, so the check
  stops at the payload the model actually reads: `initialize`'s response for an
  Antigravity origin (`jsonrpc::tests::initialize_names_the_harness_tools_a_bot_conversation_must_not_use`)
  and the assembled bot prompt (`bots.rs`). A production bot run, with its
  journal line, is the remaining evidence; the window decides whether that
  substitutes for the live bullet. That Antigravity forwards MCP `initialize`
  instructions into the model's context is likewise unestablished, and the
  prompt rule does not depend on it.
