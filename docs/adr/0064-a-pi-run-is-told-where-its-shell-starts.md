# ADR 0064: A Pi run is told its shell already starts in the chat's folder

- Status: Accepted (implemented: `BASH_CWD_NOTE` and the
  `--append-system-prompt` pair in `PiHarness::run`,
  `crates/harness/src/pi/mod.rs`)
- Date: 2026-12-07
- Issue: [#337](https://github.com/crcrworks/crosspond/issues/337)
- Builds on: [0003](0003-a-chat-runs-where-its-device-does.md) (a chat's run
  works in the chat's folder), [0012](0012-a-bot-works-in-its-home.md) (a bot's
  working folder is its home)

## Context

Pi-backed bots wrote shell commands as `cd <chat-or-bot-cwd> && …` — often for
runs that only read files there:

```sh
cd /Users/…/.zeron/bots/<bot>/tools && sed -n '1,80p' README.md
```

That was not a missing working-directory propagation. The engine starts Pi in
the chat's folder, and Pi's `bash` tool hands that same folder to `spawn`, so
every command already began there. The prefix was prompt behaviour: nothing in
the prompt said the shell starts where the chat stands, so the model kept
walking into the directory it was already in — burying the command the person
came to read and spending tokens on the way.

The bot prompt (`BotStore::assemble`) is the wrong place for this. It is the
same prompt for every harness, and only a harness knows what its shell tool
does; the Claude driver already answers a tool-shaped nudge this way, with
`--append-system-prompt` (the `wait_on_background` note). A statement about
shells therefore belongs to the run's harness, next to the launch.

## Decision

Every Pi run appends one note to its system prompt through
`--append-system-prompt` — the flag Pi's own prompt builder keeps as the
`addendum` section, present for every model — saying that shell commands
already start in the chat's working directory, to read and write with the path
alone (`cat src/main.rs`), and to use `cd` only when a command genuinely has to
work in another directory.

The note states a fact and forbids nothing. A command that means to work
elsewhere still changes into that directory; what the note removes is the
`cd` that repeats where the command already runs. It rides the system prompt
rather than the first message, so it holds for every turn of a session —
including a resumed one — and never appears in the transcript the person reads.

## Alternatives

- **In the bot prompt (`assemble`) as a constant.** Refuted above: it is
  harness-blind, and a harness that does not spawn from the chat's folder
  (an ACP driver that runs its own shell) would then be told something untrue.
- **In the `bash` tool's own description (a Pi extension).** The tool's
  guidance is per-call text the model reads anyway, but a Pi extension is code
  Crosspond would have to ship, version and load beside the MCP bridge for one
  sentence; the system prompt note costs one argument.
- **Rewriting the transcript's commands afterwards.** Would hide what the bot
  wrote and still pay the tokens; the goal is not to clean up the prefix but
  to stop it being produced.

## Consequences

- A Pi run's transcript shows the command itself, so the person reads what
  they meant to inspect (#337's example).
- A model that ignores the note costs what it did before; nothing depends on
  the note being obeyed.
- The note is Pi-only. Other harnesses get their own statement when their
  shell behaviour needs one — the Claude driver's note is the same pattern.
