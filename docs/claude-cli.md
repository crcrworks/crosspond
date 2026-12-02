# The Claude Code CLI Crosspond runs

The Claude Code harness (`crates/harness/src/claude/`) does not bundle an SDK:
it spawns the `claude` CLI the person has installed and speaks its stream-json
protocol. This note records **which binary it runs** and **how old that binary
may be**, so a confusing failure can be traced to an install instead of read as
a Crosspond bug.

## Minimum version

**Claude Code 2.1.0 or newer.** The constant is `MIN_CLAUDE_CLI` in
`crates/harness/src/claude/mod.rs`; the 2.1 line is what every live capture,
the `initialize` handshake and the model catalog were validated against.

Every launch passes flags unconditionally (`launch_args`), among them
`--include-partial-messages`, `--replay-user-messages`,
`--thinking-display`, and `--permission-prompt-tool stdio`. A CLI older than
the flags exits on its first unknown one. Left alone, that surfaced as

```
claude exited unexpectedly (exit code 1): error: unknown option '--include-partial-messages'
```

on every turn, with nothing pointing at the install. Crosspond now says which
binary and what to do instead:

- **Before a turn.** A run resolves the CLI, reads its `--version` once per
  binary (`zeron_harness::executable::binary_version`, cached by path and
  modification), and refuses a version that is known and older than
  `MIN_CLAUDE_CLI`. The message names the absolute path, the version found,
  the minimum, `claude update` / `npm install -g @anthropic-ai/claude-code@latest`,
  and the `CLAUDE_CODE_EXECUTABLE` override.
- **After a crash.** If a run (or the discovery probe) exits with
  `unknown option` / `unrecognized option` / `unknown flag` naming one of the
  flags Crosspond passes, the exit maps to the same guidance plus the CLI's own
  line. An unrelated crash keeps the ordinary status-and-stderr message.
- **An unreadable version is given the benefit of the doubt.** A wrapper
  script, a dev build, or a `--version` that times out is not refused; if it
  then rejects a flag, the crash mapping above still explains it. A
  pre-release counts as its release (`2.1.0-beta.2` is the 2.1.0 line).

## How the binary is resolved

`ClaudeHarness::resolve_executable` decides the binary; availability
(`installed`) and every launch use that one resolution, so the app never
reports an agent as installed that cannot launch (or the reverse).

1. **A fixed path**, when the harness was built with one
   (`ClaudeHarness::with_executable`, tests only).
2. **`CLAUDE_CODE_EXECUTABLE`**, if set and not empty. It must exist and be a
   launchable image (on Windows, `.exe`/`.com`/`.bat`/`.cmd`).
3. **Discovery** (`resolve_claude_executable` → `executable::find_on_paths`),
   first match wins:
   1. the process `PATH` — with one twist: when that `PATH` is only the
      system's (a Dock/Finder launch or a service inherits `/usr/bin`,
      `/bin`, …), the **login shell's `PATH` snapshot** comes first, because
      the person's Homebrew/nvm setup lives there and a GUI launch never sees
      it. A `PATH` the user or a unit deliberately set keeps precedence.
   2. the login shell's `PATH` (when it was not already first);
   3. known install locations: `~/.claude/local/claude`, `~/.local/bin/claude`,
      `/opt/homebrew/bin/claude`, `/usr/local/bin/claude`;
   4. node version-manager and global-install bins: Volta, bun, `Library/pnpm`,
      `~/.local/share/pnpm`, nvm's version bins (newest first), fnm's
      `aliases/default`. On Windows also `FNM_MULTISHELL_PATH`, `NVM_SYMLINK`,
      `VOLTA_HOME`, `PNPM_HOME`, npm's `%APPDATA%\npm`, scoop's shims, and the
      per-user `~/.local/bin` / `~/.bun/bin`.
4. On Windows, an npm `claude.cmd`/`claude.bat` shim resolves to the native
   `claude.exe` shipped beside it (`node_modules/@anthropic-ai/claude-code/bin/`),
   which skips a `cmd.exe` → node hop that mangles Crosspond's JSON arguments.

### Why `which claude` in a shell can disagree with the app

An interactive shell and the app walk different paths. On the MacBook behind
issue #204, `which claude` in a login shell found nothing while the harness
still launched a (too old) binary: the login shell's own init did not put an
npm global directory on `PATH`, but discovery also checks the known locations
and the node-manager bins above. The reverse can also happen — the shell finds
a Homebrew `claude` while the app, launched from the Dock, found an npm one
earlier in a snapshot. The version error prints the resolved absolute path, so
the two can be compared directly:

```sh
<the path from the message> --version
which -a claude
```

If the wrong binary wins, either update it in place or point Crosspond at the
right one:

```sh
CLAUDE_CODE_EXECUTABLE=/opt/homebrew/bin/claude   # or wherever `claude --version` is current
```

Updating the CLI itself (`claude update`, or
`npm install -g @anthropic-ai/claude-code@latest`) is enough for most installs;
Crosspond re-reads the version of a replaced binary, so no restart is needed
for the *next* run once the file changes.

## Tests

- `crates/harness/src/claude/mod.rs` (unit): `check_cli_version` refuses only a
  known-old version, `unknown_flag_guidance` maps the live `unknown option`
  line and leaves other crashes alone.
- `crates/harness/tests/claude.rs` (integration, against
  `tests/fixtures/fake-claude.sh`): a wrapper reporting `2.0.9` is refused
  before a turn starts; a CLI exiting with the live usage error ends its turn
  with the update guidance.
