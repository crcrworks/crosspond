# Contributing to Zeron

Thanks for helping build Zeron. This guide covers how to set up, what a good
pull request looks like, and the handful of rules that keep a local-first,
multi-device app working across versions.

## Before you start

- For anything larger than a focused fix, open an issue or draft PR first so
  the approach can be agreed before you invest in it.
- Keep a pull request to one concern. A bug fix, a refactor, and a new feature
  are three PRs.
- Read [ARCHITECTURE.md](ARCHITECTURE.md) for the crate map and data model, and
  [CONTEXT.md](CONTEXT.md) for domain vocabulary. `docs/` holds design notes for
  most subsystems (sync, previews, performance, themes); check there before
  redesigning something.

## Setup

The toolchain is pinned by [`rust-toolchain.toml`](rust-toolchain.toml)
(stable, with `rustfmt` and `clippy`).

**Linux** needs the desktop system libraries CI installs:

```sh
sudo apt-get install -y libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libxcb1-dev libx11-xcb-dev libfontconfig1-dev libfreetype-dev \
  libasound2-dev libvulkan-dev pkg-config cmake libwebkit2gtk-4.1-dev libjson-glib-dev
```

(Add `mesa-vulkan-drivers` if you run GPU visual tests without a hardware GPU.)

**macOS** needs Xcode and **Zig 0.16** (`brew install zig@0.16`, used to build
Ghostty for the panel's terminals in `apps/zgx`; cached in
`~/Library/Caches/zgx-ghostty` after the first build). **Windows** is covered in
[docs/reference/windows-development.md](docs/reference/windows-development.md).

### Running the desktop app (`apps/zgx`)

The shipping desktop app lives in [`apps/zgx`](apps/zgx/README.md) (its own
Cargo workspace) and talks to `zeron-engine` built from the root workspace:

```sh
cargo build -p zeron --bin zeron-engine
cd apps/zgx
cargo run --release              # intro / onboarding / main window
cargo run --release -- main      # straight to the main window
cargo run --release -- gallery   # design-system workbench (light + dark)
```

Edits under `apps/zgx/ui/` hot-reload in place without rebuilding Rust.
Dev builds default to the staging engine (`~/.zeron-staging`, port `27871`) and
refuse the production data dir and port so they never touch your installed
Zeron. Override with `ZERON_ZGX_ENGINE_PORT`, `ZERON_ZGX_ENGINE_DATA`, and
`ZERON_ZGX_ENGINE_HOME` for a throwaway engine (see
[`apps/zgx/README.md`](apps/zgx/README.md)).

### Running the engine or headless CLI (`apps/zeron`)

An installed daemon holds the default data directory and IPC port. Give a
standalone engine or headless CLI run its own so the two never share state:

```sh
ZERON_DATA_DIR=~/.zeron-dev ZERON_IPC_PORT=27700 cargo run -p zeron --bin zeron-engine
# Or via the CLI binary (`apps/zeron` opens no window; use `apps/zgx` for desktop):
ZERON_DATA_DIR=~/.zeron-dev ZERON_IPC_PORT=27700 cargo run -p zeron -- headless
```

Useful knobs for exercising the UI without a real agent or account:

| Variable | Effect |
| --- | --- |
| `ZERON_ZGX_MOCK=1` | Offers the engine's mock agent in `apps/zgx`'s model picker |
| `ZERON_HARNESS=mock` | Offers the mock harness on the engine, streaming canned turns |
| `ZERON_MOCK_SUBAGENT=1` | Mock turns spawn subagents |
| `ZERON_MOCK_THINKING=1` | Mock turns include markdown-heavy thinking |
| `ZERON_MOCK_TODO=1` | Mock turns work through an 8-item checklist (pair with `ZERON_MOCK_DELAY_MS=900` to watch the todo panel) |
| `ZERON_MOCK_BACKGROUND=1` | Mock turns leave three background processes running (printing output, stoppable from the composer's background tray) |

## Tests

Run the suites for the areas you touched before opening a PR. These mirror CI:

```sh
# ZGX desktop app (Rust host unit tests, integration tests, and Luau UI tests):
scripts/ci/test-zgx.sh rust
scripts/ci/test-zgx.sh tests

# The Luau UI suite, filtered by test name — the inner loop (run in apps/zgx).
# The filter is a substring of test names only, never a file name or path, and
# one that matches no test prints `0 passed, 0 failed` and exits 0:
cd apps/zgx && zgx test ui "Cloud machine: the rate"

# Every Luau UI test: what CI runs, and what a PR needs. About 1,600 tests and
# tens of minutes, so leave it to CI rather than the loop you work in:
scripts/ci/test-zgx.sh ui        # requires `zgx` CLI; see apps/zgx/README.md

# Root workspace crates:
cargo test --locked -p zeron-engine --lib
cargo test --locked -p zeron-harness            # includes tests/ fixtures, not just --lib
cargo test --locked -p zeron-sync --lib
cargo test --locked -p zeron-preview
```

- While working, run the Luau UI tests whose names match what you touched:
  `zgx test ui <name filter>` in `apps/zgx` runs only the tests whose names
  contain the phrase, the one test you changed in under a second instead of the
  whole suite's tens of minutes. It matches test names only, never file names,
  and a filter naming no test exits 0 with `0 passed` — a silent green, not a
  run. The unfiltered run is CI's, and the one a PR should carry.
- CI does not cover every crate on every platform. For engine, harness, and sync
  changes, the local suite is the gate, so say in the PR what you ran.
- The Luau UI suite is the slow one: its ~1,670 tests run one file after another
  on one thread, and each test mounts the app again, so a whole run costs about
  6 minutes of CPU (8-13 minutes on a busy machine). While iterating, run the
  tests you touched by name -- `zgx test ui "sidebar"`, from `apps/zgx`, is the
  54 of them that name a sidebar, in 20 seconds -- and run the whole suite once
  before the PR. `scripts/ci/zgx-ui-parallel.py apps/zgx/ui --zgx
  ~/zgx-cli/bin/zgx -j 8` runs one file per worker instead: about 2 minutes,
  the same tests and the same `ok`/`FAIL` lines.
- Run the suite with the release CLI, built at the rev `apps/zgx/Cargo.toml`
  pins (`~/zgx-cli/bin/zgx`, as CI builds it, with `LUAU_CXXFLAGS=-DNDEBUG`): a
  `target/debug/zgx` takes four times as long, and a build without that flag
  says so on every run and is about a fifth slower than it should be.
- Every bug fix comes with a test that fails without the fix. Every behavior
  change updates or adds the tests that pin it.
- Tests must be deterministic and offline: no real network, no real agent
  CLIs, no reliance on your home directory. Use the in-memory RPC client,
  fixtures under `tests/`, and temp dirs.
- A catalog or protocol change often touches both `--lib` tests and
  integration fixtures under `crates/*/tests/`. Run the whole crate.
- **Build in your own worktree, not in the project's clone.** `target/` is
  per-checkout: a build in the shared clone (the folder Crosspond cuts
  worktrees from) locks the targets every other chat building there also
  wants, and neither run reuses the other's output. Each worktree builds from
  cold, and that is deliberate — `CARGO_TARGET_DIR` is left alone, so no
  `~/.cargo`-wide or shared target directory is configured. One target
  directory across worktrees would save the cold build but serialize every
  thread on its lock, which is the wait this rule exists to remove. Reading
  history or diffing branches in the clone costs nothing; `cargo`, `zgx` and
  `scripts/ci` belong where your change is.
- **A baseline build is a throwaway worktree.** To see whether a failure is
  yours, `git worktree add --detach /tmp/base origin/main`, run the named check
  there, then `git worktree remove --force /tmp/base` — never in the project's
  clone (which another thread may be building in) and never by moving the tree
  under review.

## Code

- Match the surrounding code: its naming, its idioms, and its comment density.
  Comments explain *why*, not what.
- `cargo clippy --all-targets` should introduce no new warnings in code you
  touched.
- Format only your own changes. Parts of the tree are not rustfmt-clean, and
  whole-file reformatting buries the real diff. Drop formatting-only hunks in
  code you didn't otherwise change.
- Don't add a dependency without saying why in the PR. Dependencies ship to
  every user's machine.
- Don't bump the version. Releases are cut by maintainers; the version lives
  only in `[workspace.package]` in `Cargo.toml`.

### Compatibility across versions

Zeron runs on several devices at once, and they update independently. A UI may
talk to an older local daemon, and a chat may be hosted on a remote device
running an older engine. So:

- New fields on wire and document types (`zeron-proto`, `zeron-doc`) must be
  optional or `#[serde(default)]`. Older peers must still parse newer frames,
  and newer code must accept frames without the field.
- New behavior that needs the other side's cooperation is gated on a
  capability (`zeron_proto::capabilities`) or a device version check. Features
  degrade when a peer lacks them; they don't fail.
- Never rename or repurpose persisted keys, RPC method names, or document
  fields. Add new ones instead.
- Some infrastructure (Cloudflare worker, R2 buckets) keeps its old `comet`
  name on purpose. Don't rename it.

### Agent harnesses

- New harness integrations follow the existing drivers in `crates/harness`.
  Installs are explicit user actions and are documented in
  [crates/harness/README.md](crates/harness/README.md).
- Only drive agent CLIs in ways their terms of service allow.

## UI changes

- Desktop UI work lives in `apps/zgx/ui/` (Luau) and `apps/zgx/src/` (Rust
  host). Follow the design system rules and patterns in
  [`apps/zgx/README.md`](apps/zgx/README.md): theme tokens only (no hard-coded
  colors/spacing/radii), concentric corners, even container insets, and
  in-place state updates (`ui.each`, live functions/states — never rebuild
  subtrees on data change).
- Reuse the app's existing `@ds` components and idioms exactly: rows, menus,
  seams, hover treatments, empty states. Prototype new shared components in
  `gallery` first. Run `zgx lint ui` and `zgx check ui` on Luau changes.
- Do what the change calls for and nothing more. Unrequested restyling of
  nearby UI gets reverted in review.
- Check light and dark mode, frosted and opaque surfaces. Hover and selection
  on glass lift toward white, never a dark wash.
- Menus mark the selected row with a wash, not a check glyph. Dropdowns open
  below their trigger.
- The bundled Geist font lacks most exotic whitespace (em space, thin space,
  and so on). Reserve space with characters it actually has.
- Keep user-visible strings localized via `ui.t(...)` (`apps/zgx/docs/i18n.md`).

## Pull requests

**Title:** a short imperative summary, for example
`Explorer: newest subagents first`.

**Description:** two sections.

- **Summary:** what changed and why, in a few bullets. Call out anything
  reviewers should look at closely, such as compatibility, migrations, or
  behavior that changed on purpose.
- **Test plan:** the tests you added and the suites you ran, as a checklist.
  List manual checks you did, and any you didn't do.

**Screenshots are required for every visible change.**

- Show the new state, and a before/after for changes to existing UI. Include
  light and dark mode when colors or surfaces are involved. Use a short
  recording for animation, drag, or scrolling changes.
- Drag the images into the PR description so GitHub hosts them as attachments.
  **Never commit screenshots to the repository** for a PR.
- Redact personal data before uploading: email addresses, account names,
  tokens, private repo names, and home-directory paths. Pixelate them; don't
  just crop around them.

**Keep it reviewable:**

- Keep the branch mergeable with `main`. PRs are squash-merged, so the PR
  title and description become the commit.
- Respond to review by pushing new commits rather than force-pushing over
  history the reviewer already read.
- CI must pass, or the failure must be a known flake that you name in the PR.

## Security

- Never commit secrets, tokens, or real account data, including in fixtures,
  screenshots, and logs.
- Code that spawns processes, handles credentials, or opens network listeners
  gets extra scrutiny in review. Explain in the PR why it needs to exist.
- To report a vulnerability, contact a maintainer privately. Please don't open
  a public issue.

## License

Zeron is [MIT licensed](LICENSE). By contributing, you agree that your
contributions are licensed under the same terms.
