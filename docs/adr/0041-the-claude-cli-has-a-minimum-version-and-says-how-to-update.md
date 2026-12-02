# 0041 — The Claude CLI has a minimum version, and a too-old one says how to update

- Status: accepted
- Date: 2026-12-08
- Issue: #204

## Context

A MacBook run failed every turn with

```
claude exited unexpectedly (exit code 1): error: unknown option '--include-partial-messages'
```

The Claude harness (`crates/harness/src/claude/`) spawns the installed `claude`
CLI and passes its stream-json flags unconditionally — `--include-partial-messages`
among them. A CLI old enough not to know a flag exits before running a turn, so
the person saw a raw usage error on every message and no hint that the fix was
on their machine, not in Crosspond.

The same report noted that `which claude` in a login shell found nothing while
the harness had still launched a binary: two different resolutions, no record
of what the harness actually resolved or what it needs.

## Decision

**Crosspond requires Claude Code 2.1.0 or newer, and an older CLI is told so —
with the binary it resolved, its version, the requirement, and how to update.**

- `MIN_CLAUDE_CLI` (`semver::Version::new(2, 1, 0)`) is the floor. The 2.1 line
  is what the live captures, the `initialize` handshake and the model catalog
  were validated against.
- A run resolves the CLI and reads `--version` once per binary (the existing
  `executable::binary_version` probe and cache). A version that is known and
  older is refused before the process is spawned (`check_cli_version`), as a
  `HarnessError::Protocol` sentence naming the absolute path, the version, the
  minimum, `claude update` / `npm install -g @anthropic-ai/claude-code@latest`,
  and `CLAUDE_CODE_EXECUTABLE`. It is deliberately **not**
  `HarnessError::NotInstalled`: the agent is installed and offered, it just
  cannot run.
- A run (or the discovery probe) that dies with `unknown option` /
  `unrecognized option` / `unknown flag` naming one of Crosspond's flags maps
  to the same guidance (`unknown_flag_guidance`), plus the CLI's own line. Any
  other crash keeps the existing status-and-stderr message.
- An unreadable version (a wrapper, a dev build, a timed-out probe) is not
  refused; the crash mapping still explains a rejected flag if it happens. A
  pre-release counts as its release, so `2.1.0-beta.2` is the 2.1.0 line.
- The resolution rule and the minimum are written down in
  [`docs/claude-cli.md`](../claude-cli.md), including why a shell's
  `which claude` can disagree with the app: the shell takes the first match on
  `PATH`, while discovery collects every candidate and `newest_candidate`
  picks the highest reported `--version` (path order is only the tie-break).
  The refusal message itself carries the version, the update commands and
  `CLAUDE_CODE_EXECUTABLE` inline, with no repo-relative doc link a packaged
  app cannot open.

## Consequences

- A person on an old CLI reads which binary failed and what to run, instead of
  a usage error repeated per turn. The path in the message also answers the
  "which claude did it find?" question directly.
- A working CLI older than 2.1.0 would now be refused up front. None is known
  to work (the flag set predates every live capture), and the refusal carries
  the update path, so the trade is a clear error over a broken turn.
- Version probing adds one `claude --version` spawn per binary identity,
  cached; other harnesses already pay the same cost for model discovery.
- Tests: the version check and the error mapping are covered in
  `crates/harness/src/claude/mod.rs`, and end to end against the fake CLI in
  `crates/harness/tests/claude.rs`.
