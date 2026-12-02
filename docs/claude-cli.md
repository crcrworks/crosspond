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
  the minimum, `claude update` /
  `npm install -g @anthropic-ai/claude-code@latest`, and the
  `CLAUDE_CODE_EXECUTABLE` override — everything actionable is inline, with no
  repo-relative link a packaged app cannot open.
- **After a crash.** If a run (or the discovery probe) exits with
  `unknown option` / `unrecognized option` / `unknown flag` naming one of the
  flags Crosspond passes, the exit maps to the same guidance plus the CLI's own
  line (`crash_guidance`, shared by both crash paths). An unrelated crash keeps
  the ordinary status-and-stderr message.
- **An unreadable version is given the benefit of the doubt.** A wrapper
  script, a dev build, or a `--version` that times out is not refused; if it
  then rejects a flag, the crash mapping above still explains it. A
  pre-release counts as its release (`2.1.0-beta.2` is the 2.1.0 line).

## How the binary is resolved

`ClaudeHarness::resolve_executable` decides the binary, and availability
(`installed()` is `resolve_executable().is_ok()`) and every launch start from
that same resolution. Availability therefore means "a runnable binary was
found", not "it will run": the version floor above is enforced when a run
starts, so an installed-but-too-old CLI stays listed and is told to update
when it is used, rather than silently disappearing from the agent list.

1. **A fixed path**, when the harness was built with one
   (`ClaudeHarness::with_executable`, tests only).
2. **`CLAUDE_CODE_EXECUTABLE`**, if set and not empty. It must exist and be a
   launchable image (on Windows, `.exe`/`.com`/`.bat`/`.cmd`). It skips
   discovery entirely, so it is the way to pin an exact binary.
3. **Discovery** (`resolve_claude_executable` → `executable::find_on_paths`).
   Every runnable `claude` reachable from the places below is collected in the
   order listed, and then **the candidate reporting the highest `--version`
   wins** (`newest_candidate`). The order below is the tie-break, not the
   selector: it decides between equal versions, between candidates whose
   version cannot be read, and when only one candidate exists. A known version
   beats an unreadable one, and build metadata is ignored when comparing
   (`1.2.3+build.7` is `1.2.3`).
   1. the process `PATH` — with one twist: when that `PATH` is only the
      system's (a Dock/Finder launch or a service inherits `/usr/bin`,
      `/bin`, …), the **login shell's `PATH` snapshot** is collected first,
      because the person's Homebrew/nvm setup lives there and a GUI launch
      never sees it. A `PATH` the user or a unit deliberately set is collected
      before the snapshot — but its `claude` does not win against a newer one
      found elsewhere;
   2. the login shell's `PATH` (when it was not already first);
   3. known install locations: `~/.claude/local/claude`, `~/.local/bin/claude`,
      `/opt/homebrew/bin/claude`, `/usr/local/bin/claude`;
   4. node version-manager and global-install bins: Volta, bun, `Library/pnpm`,
      `~/.local/share/pnpm`, nvm's version bins (newest first), fnm's
      `aliases/default`. On Windows also `FNM_MULTISHELL_PATH`, `NVM_SYMLINK`,
      `VOLTA_HOME`, `PNPM_HOME`, npm's `%APPDATA%\npm`, scoop's shims, and the
      per-user `~/.local/bin` / `~/.bun/bin`.

   Picking the newest costs a `--version` read of each distinct candidate,
   cached per path and file identity, so repeated discovery in one process
   does not spawn them again.
4. On Windows, an npm `claude.cmd`/`claude.bat` shim resolves to the native
   `claude.exe` shipped beside it (`node_modules/@anthropic-ai/claude-code/bin/`),
   which skips a `cmd.exe` → node hop that mangles Crosspond's JSON arguments.

### Why `which claude` in a shell can disagree with the app

The two use different rules: `which claude` reports the **first** match on
`PATH`, while Crosspond runs the **newest of every candidate** (step 3 above).
They can name different binaries in both directions:

- **The MacBook behind issue #204: `which claude` found nothing, the app found
  one.** The login shell's init left the npm global directory off `PATH`, so
  the shell had no match at all; discovery still checks the known install
  locations and the node-manager bins above and found a (too old) CLI.
- **The reverse: the shell finds one, the app runs a different one.** With
  Homebrew's `claude` first on `PATH` at `2.1.228` and an npm global install
  at `2.1.300`, `which claude` prints the Homebrew path while Crosspond runs
  the newer npm one. Pinning `PATH` does not change that; only
  `CLAUDE_CODE_EXECUTABLE` does.

The version error prints the resolved absolute path, so the two can be
compared directly:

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
- `crates/harness/src/executable.rs`: `newest_binary_deduplicates_caches_and_invalidates`
  is the test of the highest-version rule (`0.99.0` then `0.110.0` picks the
  second; a later `1.200.0` on the first wins; an equal `1.200.0` keeps the
  earlier path).
