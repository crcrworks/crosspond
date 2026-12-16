# ADR 0071: A long command is started in the background and watched

- Status: Accepted (implemented: `LONG_RUNNING_COMMANDS` in the bot prompt,
  `crates/engine/src/bots.rs`; `BACKGROUND_COMMAND_NOTE` beside `BASH_CWD_NOTE`
  in `PiHarness::run`, `crates/harness/src/pi/mod.rs`)
- Date: 2026-12-06
- Issue: [#392](https://github.com/crcrworks/crosspond/issues/392)
- Builds on: [0064](0064-a-pi-run-is-told-where-its-shell-starts.md) (a Pi
  run's shell behaviour is the harness's note), [0020](0020-thread-first-bot-coordination.md)
  (a thread owns the running of commands)

## Context

A Pi-backed bot calling `bash` has no background mode: the tool blocks until
its command ends. `cargo test`, a `zgx test ui` run, a `brew install` or a dev
server therefore spends the turn waiting, and the only way the bot knows to
wait on something is to sleep. Across 32 Crosspond bot threads that came to 31
`sleep` calls and **77 minutes** of wall clock, the longest a single 600 s
sleep.

Crosspond's own MCP server already has the shape (`crates/mcp/src/tools/commands.rs`):
`run_command` with `background: true` returns an id at once, and
`command_output` / `stop_command` / `list_commands` read, stop and list what it
started — with the engine bounding the command's output, its time, and the
whole process group when the chat goes away. Those tools were advertised in
every one of those runs (`sessionStarted` in the engine journals lists all 57),
so the capability was there and the guidance was not: the one sentence that
would have made it obvious sits in `run_command`'s own description, which a
model already reaching for `bash` does not read. Pi's `bash` description has
nothing about a background mode to suggest either.

There is a second cost. A blocking `bash` call past the agent's tool timeout
is killed or abandoned rather than watched, so the build is lost along with
the turn.

## Decision

Two notes, at the two layers that own them.

1. **The bot prompt says the shape, once, for every harness.** A new
   `LONG_RUNNING_COMMANDS` section is appended by `BotStore::assemble` in every
   situation — the bot's own conversation, a thread, a collaboration, a subbot
   — because a thread is where commands are actually run. It names
   `run_command {background: true}` and `command_output {id}`, says `sleep` is
   not how to wait and that a `sleep` long enough to cover a build is a turn
   spent doing nothing, and keeps `bash` for the short commands whose end the
   turn has to see.
2. **The Pi system-prompt note says what its own shell does.** A second
   `--append-system-prompt` beside `BASH_CWD_NOTE` (`BACKGROUND_COMMAND_NOTE`)
   says `bash` blocks and has no background mode, names
   `zeron_run_command` with `background: true` and `zeron_command_output` as
   the tools that return at once, and says the same about `sleep`.

Both were guidance only when accepted: a blocking `bash` still blocks and a
`sleep` still sleeps. Steering a `bash` call into `run_command` automatically is
a separate design question.

## Amendment (issue #661)

`command_output` gained an optional `wait_secs` (0–600, omitted = immediate),
so the guidance now waits for a command to end instead of telling the bot to ask
again every few seconds. `Commands::read_wait` waits on the existing
`Background.end` watch and returns the unread output and exit status as soon as
the command ends or the wait runs out; `ReadCommandOutput` takes `waitMs` and
its remote forwarding deadline allows the full wait.

## Alternatives

- **Only in `run_command`'s description.** Refuted by the measurement: the
  description already said it, and the model reached for `bash` first.
- **Only in the Pi note.** A harness-blind bot prompt would then teach a
  Claude or Codex bot nothing, though they too can reach for a blocking shell.
  Conversely, only in the bot prompt would leave a Pi run's own `bash`
  described as it is, with no note saying it has no background mode.
- **A Pi extension that rewrites `bash` into `run_command`.** That is the
  steering question the issue explicitly leaves out, and it would change what
  a call does rather than what the model reaches for.
- **Removing `bash`.** It is Pi's, the harness's own shell, and a short
  command whose end the turn needs is exactly what it is for.

## Consequences

- A Pi bot reads, before it chooses a tool, that a long command belongs in the
  background and that `sleep` is not a wait.
- A test pins both texts (`crates/engine/src/bots.rs`'s prompt tests,
  `crates/harness/tests/pi_rpc.rs` and `pi_live.rs`'s note tests).
- The wording is agent guidance: a model that ignores it costs what it did
  before, and nothing depends on it being obeyed.
