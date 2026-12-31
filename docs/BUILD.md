# Building Zeron (Crosspond fork) from source

This is the procedure the Crosspond fork is verified against: engine, headless
CLI, and the desktop shell (zgx + Luau UI), built from a clean clone on
**macOS arm64 (Apple silicon)**. Linux/Windows notes are at the end; they are the
upstream project's own packaging paths and were not re-verified here.

Everything below is derived from the repository itself — `README.md`,
`apps/zgx/README.md`, `Cargo.toml`, `apps/zgx/Cargo.toml`,
`apps/zgx/.cargo/config.toml`, `.cargo/config.toml` (root),
`rust-toolchain.toml`, `scripts/staging-app.sh`, `scripts/package-zgx-macos.sh`
(the script that *refuses* an engine built with Luau's asserts),
`apps/zeron/src/lib.rs` (`ZERON_HARNESS`, `ZERON_DATA_DIR`), `.github/workflows/`
(`zgx-build.yml` for the platform packaging steps; `ci.yml` is the suite router
and runs no `cargo check` itself), and `crates/harness/README.md` for the agent
CLIs. The Zig 0.16 → Ghostty requirement and the `~/Library/Caches/zgx-ghostty`
cache come from the `zgx-ghostty-sys` build script in the pinned `zeronsh/zgx`
checkout (Git dependency; `apps/zgx/Cargo.toml` only names the `ghostty`
feature). Everything here was then executed on this machine (see
[Verified run](#verified-run)). Outside this repository, the two verification
commands this fork's pipeline gates on are in
`config/repos/crosspond.json` (`cargo check --workspace --locked` and
`cd apps/zgx && cargo check --locked`).

## 1. What is built

The repository holds **two Cargo workspaces**:

| Workspace | Root | Produces | Notes |
| --- | --- | --- | --- |
| root | `./Cargo.toml` | `zeron-engine` (engine daemon), `zeron` (CLI + in-process headless), all shared `crates/*` | engine, harnesses, CRDT docs, sync, edge clients |
| desktop | `apps/zgx/Cargo.toml` | `zeron-zgx` (the desktop shell: Rust host + hot-reloading Luau `ui/`) | carries its own `[patch.crates-io]` for `winit`/`wgpu-hal`/`accesskit_*` |

The two are separate so zgx's upstream crate patches never reach the engine's
dependency graph (`ARCHITECTURE.md` §3, "Two Cargo workspaces"). Build them
separately; `cargo build` from the root does **not** build the desktop shell.

Binaries in practice:

- `target/release/zeron-engine` — the long-lived engine the shell talks to.
- `target/release/zeron` — the CLI (`headless`, `status`, `login`, `daemon`, …).
- `apps/zgx/target/release/zeron-zgx` — the desktop window.

## 2. Prerequisites (macOS arm64)

Verified versions are those on the machine that produced
[Verified run](#verified-run); "any recent" rows are not pinned by the repo.

| Need | Version used | Why | Install |
| --- | --- | --- | --- |
| Xcode Command Line Tools (or full Xcode) | Xcode 27.0 / CLT | C/C++/ObjC toolchain, `codesign`, `sips`, Metal | `xcode-select --install` |
| Rust, stable | `rustc 1.100.0`, `cargo 1.101.0` | `rust-toolchain.toml` pins channel `stable` + `rustfmt`/`clippy`; edition 2024 needs ≥ 1.85 | `rustup toolchain install stable --component rustfmt,clippy` |
| CMake | 4.5.0 | `transcribe-cpp` (dictation, `crates/voice`) builds its ggml/whisper sources with CMake; also used by other `-sys` crates | `brew install cmake` |
| Zig | 0.16.0 | the shell's macOS terminals are Ghostty (`zgx-desktop` `ghostty` feature), which zgx compiles from source; without Zig 0.16 the **desktop** build stops and says so | `brew install zig@0.16` (`keg-only`: not on `PATH` by default) |
| pkg-config | 3.0.11 | ordinary `-sys` probing | `brew install pkg-config` (usually already present) |
| Node.js | 22.x | only for agent CLIs you want to run, not to build | optional |

Notes:

- `brew install zig@0.16` is keg-only, so either
  `export PATH="$(brew --prefix zig@0.16)/bin:$PATH"` (what the verification run
  used) or set `ZIG=/opt/homebrew/opt/zig@0.16/bin/zig` for the build. Ghostty is
  compiled once and cached in `~/Library/Caches/zgx-ghostty`, shared by every
  checkout on the machine.
- The engine alone does **not** need Zig. Only `apps/zgx` does (and only on
  macOS, where the Ghostty renderer is on).
- Nothing here needs an account, a network share, or a `.env`. Sessions stay
  local; another machine is reached by pairing with it (ADR 0083).
- `block v0.1.6`'s future-incompat warning is known noise upstream.

## 3. Build the engine (root workspace)

```sh
cd <repo>
cargo build --release --locked -p zeron --bin zeron-engine
```

`--release` matters for real use: the dev profile runs this at a fraction of the
speed (and the shell managers expect `target/release`). For a quick
"does it compile" pass, `cargo check --workspace --locked` takes a fraction of
the time; it is this fork's pipeline gate (`config/repos/crosspond.json`), not a
step the repository's own `ci.yml` runs — that file is a suite router.

Release builds of the engine are normally made with Luau's asserts compiled out
(`LUAU_CXXFLAGS=-DNDEBUG`, a fifth of script time) — that flag lives in
`apps/zgx/.cargo/config.toml` for the desktop workspace; `scripts/staging-app.sh`
and the release workflow pass it explicitly for the root workspace:

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeron --bin zeron-engine
```

The packaging scripts *check* for it (`scripts/package-zgx-macos.sh` refuses an
engine built with asserts), so use it whenever the engine will sit inside an app
bundle. A plain build works fine for local development and tests.

Sanity check:

```sh
./target/release/zeron-engine --version
```

### Optional: the CLI

`apps/zeron` builds two binaries from the same crate:

```sh
cargo build --release --locked -p zeron --bin zeron    # the `zeron` CLI
```

`zeron headless` runs the engine only (a server/VPS), `zeron status`,
`zeron daemon start|stop|restart|status` manage it. (`zeron login` says there is
nothing to sign in to; `zeron logout` removes a `session.json` an older build
left behind.) The CLI is what the release bundles ship beside the shell.

### Data directories (first run)

The engine creates its data directory on first start. Release and development
builds are deliberately separated:

| Build | Data dir | IPC port |
| --- | --- | --- |
| release / packaged app | `~/.zeron` | `27654` |
| development shell (`cargo run`) | `~/.zeron-staging` | `27871` |

Overrides: `ZERON_DATA_DIR`, `ZERON_IPC_PORT` (engine/CLI),
`ZERON_ZGX_ENGINE_DATA` / `ZERON_ZGX_ENGINE_PORT` / `ZERON_ZGX_ENGINE_BIN`
(development shell, see `apps/zgx/src/engine/manager.rs`).

Inside the data dir, device-scoped state sits at the top
(`ipc-token` and `ipc-token-agent`, `device-id`, `repos.json`,
`worktree-settings.json`, `harness-prefs.json`, `ui-settings.json`, `plugins/`,
`templates/`, `model-catalogs/`, `adapters/`) and **workspace state is
profile-scoped** under `profiles/local/` (local-only) or `orgs/<org>/<user>/`
(signed in). A profile root holds `docs.sqlite3` (doc snapshots + the
processed-command ledger), `journals/<chatId>.jsonl` (run journals),
`delegated-tasks.json` and `uploads/`. Managed git worktrees live at
`~/.zeron/worktrees/<repo>/<name>` (user-facing checkouts, not the data dir).

## 4. Build the desktop shell (`apps/zgx`)

The shell is its own workspace and its own build directory
(`apps/zgx/target`):

```sh
cd apps/zgx
cargo build --release --locked
```

- The first build fetches zgx from GitHub (`zeronsh/zgx`, pinned by `rev` in
  `apps/zgx/Cargo.toml`) and compiles Ghostty, so it is much longer than later
  ones; `~/Library/Caches/zgx-ghostty` makes Ghostty a one-time cost per machine.
- `apps/zgx/.cargo/config.toml` sets `LUAU_CXXFLAGS=-DNDEBUG` for this workspace,
  and mimalloc page sizes — do not "clean up" that file.
- `cargo check --locked` in the same directory is the fast compile check
  (`cargo check -p zeron-zgx --locked` from inside `apps/zgx`).

## 5. Run it

Two supported ways, both from the repository root:

```sh
# A: development pair (staging edge, ~/.zeron-staging, port 27871).
#    Builds the engine as releases do, then runs the shell which starts/attaches
#    to that engine itself. `scripts/staging-app.sh gallery` opens the component
#    workbench instead of the app.
scripts/staging-app.sh

# B: by hand, release binaries.
LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p zeron --bin zeron-engine
cd apps/zgx && cargo run --release
```

The shell never talks to the engine's port directly: it dials
`ws://127.0.0.1:<port>` with the bearer token from `{data_dir}/ipc-token`, and
starts the engine detached if nothing answers (`crates/launch`,
`apps/zgx/src/engine/manager.rs`). Closing the window leaves the engine and its
sessions running; reopening reattaches. A development shell refuses the
production data dir/port unless `ZERON_ZGX_ENGINE_PRODUCTION=1`.

Running a session needs one agent backend the shell can find on `PATH` or in the
usual install locations (Claude Code, Codex, Cursor, OpenCode, Pi, Grok, Hermes,
Devin, Antigravity, Muse, fx — see `crates/harness/README.md`). Signing an agent
in is a separate, explicit step (Settings → Providers, or the CLI). For a
smoke test without any vendor CLI, the built-in mock harness works: start the
engine with `ZERON_HARNESS=mock` (`apps/zeron/src/lib.rs` `harness_from_env` — the
same variable `scripts/e2e-smoke.sh` sets). It becomes the default harness for
every chat created without its own config row, so a new chat runs the scripted
mock turn with nothing else to set up. Note the doc comment on `auto_enabled` in
`crates/engine/src/registry.rs` still says `COMET_HARNESS=mock`; nothing reads that
name, so it is stale upstream noise, left alone here (this change is
documentation only).

## 6. Verified run

Machine: macOS 27.2.1 (arm64), Xcode 27.0, rustc 1.100.0, cargo 1.101.0
(the `cargo` fork on `PATH`), CMake 4.5.0, Zig 0.16.0, pkg-config 3.0.11.

| Step | Command | Result |
| --- | --- | --- |
| workspace check | `cargo check --workspace --locked` | exit 0, `Finished dev profile in 6m 01s`, 24 warnings (all pre-existing: workspace-manifest unused deps, `zeron-sync`/`zeron-rpc` unused deps, one `unnecessary unsafe` in `crates/sync/src/net_path.rs`) |
| engine, release | `cargo build --release --locked -p zeron --bin zeron-engine` | exit 0 — see `Shared/crosspond-1/verification.md` |
| desktop check | `cd apps/zgx && cargo check --locked` | exit 0 — see `Shared/crosspond-1/verification.md` |
| desktop launch + session | `scripts/staging-app.sh`, engine on 27871 | see `Shared/crosspond-1/scenario.sh` and `verification.md` |

The full command log, exit codes and any deviations are recorded in
`Shared/crosspond-1/verification.md` (kept with the PR, not in the repository).

## 7. Linux and Windows (upstream paths, not re-verified here)

- **Linux**: system deps from `.github/workflows/zgx-build.yml` —
  `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libxcb1-dev
  libx11-xcb-dev libfontconfig1-dev libfreetype-dev libasound2-dev libvulkan-dev
  pkg-config cmake libwebkit2gtk-4.1-dev libjson-glib-dev`. Then the same two
  builds, and `scripts/package-linux.sh` for a tarball. Terminals use zgx's
  built-in renderer (no Ghostty/Zig).
- **Windows**: `scripts/package-windows.ps1`; WebView2 for the embedded browser;
  no Ghostty. Toasts are not implemented (the app's chimes cover it).
- Headless servers (`zeron headless`) need no desktop deps at all: engine only,
  Linux is the supported install path (`install.sh`, systemd user unit via
  `zeron daemon install`).

## 8. Known noise / troubleshooting

- `warning: unused dependency …` / `unused workspace dependency …` — pre-existing
  in the fork's snapshot; the workspace check reports them, nothing to fix here.
- `cargo clippy --workspace` stops on pre-existing errors outside the engine's
  core crates; scope lint to the crate you touched (`-p zeron-engine`,
  `-p zeron-doc`, …).
- Zig missing/too old on macOS: the desktop build stops with a message naming
  Zig 0.16. Point `ZIG` at another executable or put `zig@0.16` on `PATH`.
- Ghostty rebuild loop: `~/Library/Caches/zgx-ghostty` must be writable; CI caches
  it keyed by `apps/zgx/Cargo.lock`.
- Wrong `cargo`: a Homebrew `rustc`/`cargo` earlier on `PATH` can pick a different
  toolchain than `rust-toolchain.toml` intends. `rustup show active-toolchain`
  should say `stable-<arch>-apple-darwin`. A stray `RUSTUP_TOOLCHAIN` in the
  environment overrides the file — unset it to use the pinned one.
- The engine refuses to start twice on one data dir (`engine.lock`); a stale lock
  after a crash is repaired on the next start, a live one means it is already
  running (`zeron status`).
- `COMET_HARNESS=mock` (a comment in `crates/engine/src/registry.rs:72`, and
  `COMET_`-prefixed passthroughs in the dev rig) is **not** an engine variable;
  the one that selects a harness is `ZERON_HARNESS`. Don't copy the comment.
- `cargo check --workspace --locked` is this fork's pipeline gate
  (`config/repos/crosspond.json`), not a step of the repository's own CI —
  `.github/workflows/ci.yml` is a suite router and runs no `cargo check`.

## 9. Build disk usage

A fresh debug build (`cargo build --locked -p zeron`) plus a release engine
build (`cargo build --release --locked -p zeron --bin zeron-engine`) measured
7.02 GiB of `target/` with stock Cargo (rustc/cargo 1.100):

| Category | Size | Share |
| --- | ---: | ---: |
| `target/debug/incremental` | 2.26 GiB | 32.2% |
| `target/debug` excluding incremental | 2.76 GiB | 39.3% |
| `target/release` | 2.00 GiB | 28.5% |
| other target profiles/targets | 0 GiB | 0% |

The single largest category was the dev profile's incremental tree. It is now
off by default (`incremental = false` in the root `Cargo.toml`'s
`[profile.dev]`), which removes it from builds and from the `test` profile that
inherits `dev`. For a session that wants fast edit-rebuild cycles, opt back in
explicitly with `CARGO_INCREMENTAL=1`; its cache is then under
`target/debug/incremental`, and `rm -rf target/debug/incremental` reclaims it
without rebuilding the rest of `target/`.

Check a checkout's categories at any time:

```sh
scripts/disk-usage.sh
```

Run it after a clean build when comparing numbers. `cargo clean` removes this
checkout's `target/` only; generated web bundles (`edge/dist`, `edge/public`,
`apps/*/dist`) and `node_modules` are reported separately and can be removed by
diagnosing what created them rather than by blanket cleanup outside the
checkout.
