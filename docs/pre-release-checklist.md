# Pre-release behavior checklist (issue #1197)

Crosspond ships often. This checklist is the **manual / pre-release** pass over
the things an AI behavior check can observe in the packaged desktop app and
around it. It is deliberately **not part of PR CI**: it needs a real desktop
session, Accessibility permission, and 3 operating systems (macOS, Windows,
Linux). Its CI mirror is the dispatch-only `Pre-release behavior checks`
workflow (`.github/workflows/pre-release.yml`); nothing in this loop gates a
pull request.

Keep this file updated every release. At the end of each run leave one line:
what should be added to the next run (§5).

## 1. What is automated in this repository

| Layer | Command | Runs where |
| --- | --- | --- |
| AccessKit desktop specs (macOS 13+) | `cd apps/zgx/e2e && npm ci && npm run setup && npm run specs` | your Mac, with Accessibility + Screen Recording granted |
| Deterministic engine checks (lock, idle CPU, log panic, rotation unit tests) | `cd apps/zgx/e2e && npm run checks` | macOS / Linux / Windows |
| Windows single-instance Named Pipe | `powershell -File apps/zgx/e2e/checks/windows-named-pipe.ps1 -Expect Present` / `-Expect Absent` | Windows, around a manual app run |
| Update regression (issues #1211, #1213, #1045, #1046) | `cargo test --locked -p zeron-update --test update_transaction`; `cargo test --locked -p zeron-update --lib schedule_is_wall_clock_with_failure_backoff`; `cargo test --locked -p zeron-update --lib desktop_checker_reports_a_newer_release_on_demand`; `cargo test --locked -p zeron-zgx --bin zeron-zgx -- updates::tests` (and `engine_update::tests`, `engine::manager::tests`); `zgx test ui updates_card` / `updates_button` / `engine_update` / `lanes_in_place` / `new_project` | any OS (UI fixtures need the zgx CLI) |
| Release build | see `release.yml` / `scripts/package-zgx-macos.sh`; beta channel uses the `beta` feature | release pipeline |

The desktop specs live in `apps/zgx/e2e/tests/*.e2e.ts`. They drive the real
packaged `Crosspond.app` through `@e2e-dev/desktop` (AccessKit on macOS, UIA on
Windows). `@e2e-dev/desktop` is pinned to **exact** experimental versions in
`apps/zgx/e2e/package.json`.

### Isolated dummy profile

Nothing in this harness reads or writes the developer's `~/.zeron`, API keys,
Vault, or chat history. `npm run setup` builds
`apps/zgx/e2e/.work/Crosspond E2E.app` from `target/package-zgx/Crosspond.app`
(or `CROSSPOND_E2E_APP_SOURCE`) and writes an isolated profile:

- `HOME=apps/zgx/e2e/.work/home` (with a dummy project `e2e プロジェクト`, a
  small git repo, for space/Japanese path coverage)
- `ZERON_DATA_DIR=.../home/.zeron`, a free `ZERON_IPC_PORT` chosen at prepare time (never 27654/27871)
- offline dummy runtime: `ZERON_AUTO_UPDATE=0`, dead `ZERON_RELEASES_URL`,
  `ZERON_ZGX_MOCK=1`, no account/edge token
- seeded markers (`onboarded`, `welcomed`) so launch lands on the main shell
- `background.json` `keepRunningAfterQuit: false` so a quit leaves no engine
  behind by default (a settings test can turn it back on)

The app's launcher shim (`apps/zgx/e2e/launcher/launcher.c`) strips the desktop
engine's `-ApplePersistenceIgnoreState YES` pair (Crosspond's clap command line
rejects it), loads the allowlisted isolated environment plus optional per-test
`$HOME/e2e.env` overrides, and `execv`s `zeron.bin` so the launched pid is kept.
This is a **harness artifact only**; shipped code is unchanged. Windows needs an
analogous launcher design for its own single-instance/arguments differences.

`@e2e-dev/desktop` inherits only an allowlist of environment variables, so a
test that needs a mock knob calls `setLaunchEnv({ ZERON_MOCK_QUESTION: '1' })`
(`support/profile.mjs`) before `app.open()`.

### Permissions and doctor

The Mac that runs the specs needs **Accessibility** (required) and **Screen
Recording** (warn-only, for screenshots) for the terminal/IDE that runs e2e:

```sh
cd apps/zgx/e2e
E2E_TELEMETRY_DISABLED=1 npx e2e doctor --json
```

`ok` must be true before `npm run specs` can read a tree. Without Accessibility
the engine fails with `ENGINE_FAILURE` naming the permission. Screen Recording
is a warning; grant it for screenshots (`screen.screenshot('...')`).

## 2. Running the desktop specs (per OS)

1. Build the engine and package the app:
   ```sh
   LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p zeron --bin zeron-engine
   ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')-beta.1" \
     ZGX_ENGINE=target/release/zeron-engine scripts/package-zgx-macos.sh
   ```
   On Windows use the equivalent Windows package output (direct `.exe`, not
   the installer) and `CROSSPOND_E2E_APP_SOURCE` pointing at it.
2. `cd apps/zgx/e2e && npm ci && npm run setup`
3. `E2E_TELEMETRY_DISABLED=1 npm run specs`
4. Save screenshots from suspicious/NG items only (the specs already capture
   the main screens under the e2e results directory), plus per-OS/arch/version
   lines and the report below.

Fast debug loop while authoring a spec:
`npx --no-install e2e run tests/<file>.e2e.ts:<line> --action-timeout 5000 --retries 0`;
read `.e2e/results/<test>/trace.md` first; never edit `.e2e/`.

### AccessKit gaps (elements that cannot be driven this way)

The specs record these explicitly (some as skipped tests) so the manual pass
covers them:

- **Native file chooser / attachments**: `@e2e-dev/desktop` has no
  `setInputFiles` and its desktop action set cannot drive `NSOpenPanel`/Windows
  picker. The Attach menu is driven; picking a file, drag-drop and paste-image
  are covered by `apps/zgx/src/composer_atoms_tests.rs`, `apps/zgx/tests/chat_drop.rs`,
  `chat_paste.rs` and `ui/tests/{chat_drop,attachment_mentions,queue_attachments}.test.luau`.
- **Clipboard image paste from the OS clipboard**: e2e has no clipboard-write
  API; its desktop clipboard holder only holds text copied inside the app/session.
- **Quit shortcuts** (⌘Q, Ctrl+Q, Alt+F4): the desktop engine refuses quit,
  logout and force-quit shortcuts with `UNSUPPORTED_CAPABILITY`. Use
  `screen.close()` for the graceful window-close path and `app.close()` for the
  forced path; a real keyboard quit is a manual check.
- **`getByTestId` / `getByPlaceholder`**: zgx sets no AXIdentifier and the
  desktop engine refuses placeholder lookup; use role + accessible name / label
  or shown text. Accessible names of dropdown/option rows concatenate label +
  hint/description; whole-text matching applies (`{ exact: false }` for
  substrings).
- **Test-only UI state (update feed/popover, engine-update card, Vault /
  privileged approval records)**: a release build's update feed must be HTTPS
  (`zeron-update::validate_release_override`), and update fixtures are minted
  by RPC. Covered by `zgx test ui updates_card updates_button engine_update` and
  `crates/update`/`apps/zgx/src/engine_update.rs` tests, not by driving a real
  update download here.
- **Non-UI screens** (onboarding/intro markers, Windows 125%/150% scaling,
  black console flash, IME newline, developer-mode/shared skills, minimize/
  restore on macOS/Linux, multi-tab drag): manual checklist items below.

## 3. Checklist per release (§0–§4)

Mark every line for each OS (macOS arm64/x64, Windows x64 10/11, Linux x64) and
attach a screenshot only for a suspicious/NG item.

### §0 Clean environment and observation commands

- Use a clean machine/VM/snapshot (Windows: real machine or snapshot or Windows
  Sandbox). No real API keys, account, Vault, shared skills or history.
- Commands kept at hand:
  - processes: `ps` / Task Manager (macOS: `ps -eo pid=,ppid=,command= | grep -i crosspond`);
    the harness probes `appProcesses()` / `profileProcesses()`.
  - CPU: Activity Monitor / Task Manager, or the harness `npm run checks`
    (CPU-time delta over 5 s; idle engine must stay far below 15%).
  - logs: `{data dir}/logs/zeron-engine.log`, `zeron-headless.log`,
    `zeron-ui.log`, rotations `.old`, `.old.2` … `.old.10`.
  - lock: `{data dir}/engine.lock` (+ `engine.lock.pid` on Windows) and the
    engine's "stop it or use a different data dir (ZERON_DATA_DIR)" refusal.
  - Windows pipe: `\\.\pipe\sh.crosspond.app.<session>` while the app runs,
    gone after quit (`checks/windows-named-pipe.ps1`).

### §1 Launch, quit, relaunch

- First launch reaches the main window; no crash/panic; setup markers land
  correctly.
- Quit with the window close (`×`) and verify **no residual process** (app or
  background engine) when "Keep Crosspond running after you quit" is off.
- Direct relaunch after quit opens the app (Windows: the `.exe`, not the
  installer).
- **Second launch while running** brings the existing window to the front and
  does not start a second instance (Windows pipe / macOS reopen; manual or
  process observation).
- macOS/Linux minimize/restore works (manual).

### §2 Main happy paths

- Add a project (including a path with a space and Japanese characters) and
  start a new chat; send a message; streaming completes to `Done`; no freeze,
  resend loop or CPU pin; a registered **dummy** secret is never leaked.
- Scripted mock cases: `/stream 30`, `/error <message>` (rendered as a quoted
  block, not a chip), `/longthread 200` ends with `LONGTHREAD-END`, `/fanout 5`.
- Tool approval: switch Access to Supervised, expect `Run this command?`,
  `Deny` / `Always allow` / `Allow`; allow runs the tool (`mock-approved-tool`),
  deny replies `Understood, I won't run it.`; `Always allow` only when
  `can_always`.
- Input cards (`ZERON_MOCK_QUESTION=1`): two pages, single-select radio then
  multi-select checkboxes, `Next` → `Submit`, and `Close without answering`
  resolves defaults; question text/options accessible via `role:radio` /
  `role:checkbox` + `radiogroup`/`group` label.
- Attachments: Attach menu opens; file-pick/drop/paste covered by the Rust/Luau
  tests (AccessKit gap above).
- Built-in browser: open panel → Browser, address field `combobox "Address"`,
  reject non-http(s) with `Only http and https addresses are supported.`, load a
  local page and see its title in the tab, open Terminal in a second tab,
  close tabs via context menu; **quit with no residual process after
  browser/terminal open-close**.
- Settings persist across restart: Compact mode switch (`role:switch`), send
  mode, keep-running status line; verify after quit+relaunch.
- Update UI / engine update states: run the updated UI fixtures and Rust
  update tests below; manual update install/restart on each OS.

### §3 Visual / platform items (manual unless noted)

- Screenshots of main screens (the specs capture first launch, chat done,
  chat error, approval card, panel home, browser page, terminal, settings,
  attach menu).
- Windows 125% / 150% scaling; no black console window flash.
- Windows developer mode OFF / non-admin shared skills.
- Japanese & space-containing paths; worktree-category session start
  (`lanes_in_place.test.luau` and manual).
- macOS/Linux minimize-restore; multiple tabs; Japanese IME newline.

### §4 Deterministic health

- Idle CPU not pinned (no > 10 s high load).
- No `application panic` / unhandled error / log-rotation failure in
  `zeron-engine.log`, `zeron-headless.log`, `zeron-ui.log` or their `.old*`
  rotations; rotation bounded (64 MB limit, 10 `.old` generations; unit test
  `rotating_log` including failed shift).
- No residual process after quit; data-dir lock released; Windows Named Pipe
  gone after quit.
- Run `npm run checks` and attach its output (it covers lock, clean stop, idle
  CPU, log panic scan and rotation unit tests; on Windows also run the pipe
  script before/after the manual app run).

## 4. Update issues already fixed / local regression seams

- **#1211** (`7045d54a1`) and **#1213** (`3fdc32daf`) are already in `main`;
  keep them regression-verified locally. #1211: `apps/zgx/src/updates.rs` tests
  `an_already_up_to_date_refusal_is_not_an_error` and
  `an_already_current_crosspond_clears_a_stale_error_and_has_no_row`, plus UI
  tests `updates_button` / `updates_card` (an already-current failure is not
  listed or skipped). It must not close #1212. #1213:
  `apps/zgx/src/engine/manager.rs`
  `an_explicit_restart_takes_the_binary_on_disk_and_says_why_when_there_is_none`,
  `apps/zgx/src/engine_update.rs` tests and `zgx test ui engine_update`; the
  ours == true auto-restart, busy chip and beta `old` path stay covered there.
- **#1045** (OPEN, not fixed in `main` at `7c5ee0401`): desktop (zgx) must
  trigger an update check on foreground return and OS sleep/wake, keep the
  hourly poll, throttle foreground/wake triggers to 15 minutes from the
  previous check start, add no push mechanism, and add unit tests. In `main`,
  `crates/update` already has a wall-clock `Schedule`, engine `follow_wakes`,
  and a local-`serve_forever` mock test
  (`desktop_checker_reports_a_newer_release_on_demand`), but
  `apps/zgx/src/about.rs` only calls `check_now` on channel change and engine
  reconnect — it does not subscribe `zeron_sync::wake::subscribe()` or observe
  window-active transitions, and there is no 15-minute trigger throttle. The
  seam is testable with a local HTTP feed (`Updater::spawn_desktop(base)` /
  `serve_counted`) plus a `tokio::sync::broadcast` wake channel and the
  `FocusReturn` inactive→active state machine; a fix commit (`f4e1a2a95`) exists
  on an unmerged branch with those tests.
- **#1046** (OPEN, not fixed in `main` at `7c5ee0401`): long update errors in
  the top-right popover must wrap in full without overlapping `Skip`/`Retry
  update` or clipping; normal popover and sidebar card layouts must stay
  intact; name-filtered UI tests pass with before/after screenshots. Testable
  entirely with the existing UI fixtures (`updates_fixture.luau` rows with
  `phase = "failed"` + a long `message`, and `about` with `flow = "failed"` +
  `flow_error`), asserting text/button boxes don't overlap via `app:tree` and
  `app:frames`; UI tests `updates_button` / `updates_card` carry the layout
  assertions and screenshot capture fixtures. A fix commit (`02c64a33d`) exists
  on an unmerged branch with those tests and `docs/screenshots/update-error-wrap/`.
- Local mocked update rig: `scripts/provider-update-rig/` (`rig_test.py`,
  README rules — never `RIG_DIR=~/.zeron`, never port 27654, never restart
  `Zeron.app` or a rig-foreign engine).

## 5. Report format (from issue #1197)

Include in every run's report:

- `実行 OS / arch / バージョン / スクショを報告に含める`
- `NG 項目ごとに再現手順・ログ・CPU / プロセス状態を添付する`
- `「次回追加すべき項目」を1行で残す`

Also state which elements above could not be driven through AccessKit and
which deterministic checks passed/failed.

### Current findings to carry into the report

- This machine currently fails `npx e2e doctor`: **Accessibility permission is
  not granted**, so specs are authored but cannot execute until granted
  (System Settings → Privacy & Security → Accessibility, then restart the
  terminal/IDE and re-run doctor).
- The engine direct SIGTERM shutdown probe intermittently logged
  `application panic` at `crates/preview/src/mux.rs:439` ("local preview socket
  pair: … A Tokio 1.x context was found, but it is being shutdown.") after
  "background engine shutting down"; `run-deterministic.mjs` catches this as a
  log-health NG. Reproduce with `npm run checks`; compare with the app's own
  quit path (`StopEngine` / `APP_QUITTING`). Under heavy host load the stop can
  take longer than the normal grace; `CROSSPOND_E2E_STOP_TIMEOUT_MS` (default
  90000) controls the SIGKILL fallback.
- Update issues confirmed in code: #1211/#1213 are fixed in `main` with tests;
  #1045/#1046 are OPEN and not in `main` (both fixes exist on unmerged branches
  and are locally testable with the seams above).
- The launcher shim is needed on macOS because the desktop engine passes
  `-ApplePersistenceIgnoreState YES` to a clap CLI that rejects it; no shipped
  code was changed.

## 6. Next item to add

- Add a manual 3-OS row to the next run: verify the in-app `×` quit leaves no
  background engine on Windows/macOS/Linux with keep-running toggled on, and
  capture the Windows Named Pipe output before/after.
