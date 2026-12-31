# GUI machines for agents

Issue [#412](https://github.com/crcrworks/crosspond/issues/412). The decision
and its reasoning are [ADR 0071](../adr/0071-a-gui-machine-is-a-tasks-operated-by-the-a11y-tree.md);
this page is what a person running it needs.

## What it is

> Since issue #1098 a **bot** defaults to its own persistent VM (headless by
> default, with `isolation: "isolated"` for the existing disposable task/chat
> machine), and `zeron vm exec` gives bots a headless CLI path. See
> [Bot VMs](bot-vms.md); the rest of this page describes the desktop machine
> and its floor, which both profiles still use.

One Linux GUI machine per **task** (or per **thread**, when it has no task),
started by the agent's first `desktop` call and used until the work is done: a
real desktop with a browser, for what a shell cannot do — a browser login or
OAuth flow, a desktop installer, checking a layout.

The agent operates it through the **accessibility tree**, not by looking at
screenshots: `tree`, `find`, `activate`, `set_value`, `set_text`, `focus`,
`scroll`. A screenshot is taken only when the look itself is the question, and
it comes from the **host's** framebuffer, so nothing has to be installed in the
guest to take one.

## Setup: nothing, on a clean install

The runtime is fetched by Crosspond itself (issue #474). The first `desktop`
call that needs a machine:

1. looks for an explicit `smolvm` in `{data dir}/desktop.json` — a path, or a
   word on `PATH`. Set, it is used as given, and nothing is downloaded;
2. otherwise uses the runtime already installed at
   `{data dir}/runtime/smolvm-1.40.4/` (what a previous first use left);
3. otherwise uses a `smolvm` on `PATH`, which is where a copy made by
   `scripts/desktop/install-smolvm.sh` lands (that script is now only for a
   person who wants their own copy, a machine whose network the app cannot
   reach, or CI);
4. otherwise **downloads** the pinned release from smolvm's own GitHub
   release, checks the archive's sha256 against the digest compiled into the
   desktop crate, unpacks it, and installs it — once, with no shell and no
   `desktop.json` edit.

The first use therefore needs the network, about 46 MB, and a few seconds. The
app says so while it does it: the machine's row is registered **before** the
runtime is resolved, so `DesktopStatus` answers a `provisioning` machine whose
runtime is `downloading` — with the download's own numbers — while `desktop
start` is still fetching, and the panel's desktop tab shows "getting its
runtime… 12 of 46 MB" instead of a blank screen. A start that **fails** keeps
its row and its reason, which `DesktopStatus` answers too, so the pane shows
the engine's sentence rather than "no machine yet". The pane follows that fetch itself — one status ask a second
until the runtime is there — and then mints its ticket as usual, so a first
start never has to be noticed by hand.

Then `{data dir}/desktop.json` — all fields optional; these are the defaults
(`smolvm` empty means "the runtime the engine fetched", so a clean install
never writes this file):

```json
{
  "image": "ghcr.io/crcrworks/crosspond-desktop:1",
  "cacheDir": "",
  "cacheMaxBytes": 21474836480,
  "recipe": "",
  "recipes": {},
  "mounts": [],
  "snapshotGenerations": 2,
  "smolvm": "",
  "display": "1280x800",
  "cpus": 2,
  "memoryMiB": 2048,
  "idleSecs": 1800,
  "maxRunning": 2,
  "keepAfterTask": false,
  "vncBasePort": 5900,
  "screenshotMaxSide": 1280
}
```

The base image is still a build step: it is ~640 MB of OS floor (a compositor,
the a11y bus, a browser) and the project publishes it as
`ghcr.io/crcrworks/crosspond-desktop:1`, which a machine pulls on its first
boot. `scripts/desktop/build-image.sh` rebuilds it for a change of the floor;
`scripts/desktop/build-helper.sh` builds the operation helper, which every
packaged build ships beside the engine instead (`scripts/package-linux.sh`,
`scripts/package-zgx-macos.sh`). Windows packages deliberately do not carry it:
Windows has no smolvm runtime for the Linux arm64 helper to run in, so
`desktop` on Windows refuses with the unsupported-host message before looking
for a helper.

`build-image.sh` needs no Docker on the machine that runs it: it installs the
floor with `apk` inside a throwaway smolvm machine, packs that machine's root
filesystem into one gzipped layer **there**, and downloads the layer to
assemble the `docker save` archive on the host (smolvm 1.40.4 has no `machine
files export`, and its own `machine files archive` fails on a whole rootfs). It
prints where the archive went and boots it once as a check. Interrupting it
with Ctrl-C or `SIGTERM` exits (130/143) and deletes the build machine on the
way out; the exit comes at the next point the script runs its own code, so it
is immediate while waiting for `apk` or after that, and waits for the
foreground `tar`/`gzip` in the guest to finish first (a few tens of seconds)
in the packing step. `DEBUG_KEEP=1` leaves that machine behind for inspection.

What the build run writes is not the image's: `/etc/hosts`, `/etc/resolv.conf`,
`/etc/hostname` and the package cache belong to the boot, not the floor, so
they are reset before the layer is packed — the guest agent *appends* its own
hostname to `/etc/hosts` rather than rewriting it, so a build machine's name
would otherwise survive into every machine booted from the image.

Publishing is the only step that wants Docker, and only a maintainer runs it:

```sh
docker load -i dist/crosspond-desktop.tar
docker push ghcr.io/crcrworks/crosspond-desktop:1   # write:packages token
```

Until the tag is on GHCR a person can point `image` at the archive itself
(`{"image": "/path/to/crosspond-desktop.tar"}`); it is a local source smolvm
boots by path, exactly as it boots a registry tag by name.

## What the runtime is, and why it is downloaded rather than bundled

`crates/desktop/src/runtime.rs` is the whole of it:

- **pinned**: `VERSION` is the smolvm release the supervisor's flags and the
  start script are tested against, and `PINNED` carries the archive's name and
  the sha256 upstream publishes for it. Moving it is a deliberate change with
  a new digest.
- **verified**: the archive is hashed as it downloads and compared with the
  pinned digest *before* anything is unpacked, so a truncated download, a
  proxy that rewrote the body, or a swapped archive is refused by name and
  nothing is installed. The digest is a constant in the code, not a file
  fetched beside the archive.
- **installed once**: `{data dir}/runtime/smolvm-<version>/`, with an
  `installed.json` marker naming the archive and its digest. A directory
  without the marker for *this* build is not run, so a half-unpacked or older
  install is never booted.
- **atomic**: the archive unpacks into a temporary directory beside it and is
  renamed into place, so a crash mid-install leaves the previous runtime or
  none.
- **supported hosts**: macOS arm64, Linux arm64, Linux x86_64 — exactly the
  archives upstream publishes. macOS Intel and Windows have no smolvm at all;
  there, `desktop` refuses with that sentence and the rest of Crosspond is
  unaffected.

Downloading it rather than putting it in the app bundle is a licensing and
signing decision, not a size one: smolvm's bundled `libkrunfw` carries a Linux
kernel under GPL-2.0, and its macOS dylibs would have to be signed, entitled
and notarized as part of Crosspond's own bundle on every release. Fetching
*upstream's* verified archive onto the person's disk keeps the redistribution
duty and the code-signing work with smolvm's own release, which is where they
already are. Nothing of smolvm is in a Crosspond artifact, and
`THIRD_PARTY_NOTICES.md` gains nothing.

## When it goes wrong

| what the pane says | what it means | what to do |
| --- | --- | --- |
| "Getting the machine's runtime" (with MB) | the first-use download, working | wait; it happens once, and the pane switches to the machine by itself when it is done |
| "couldn't download the GUI machine runtime …" (shown in the pane, from the failed machine's row) | no network, or it was refused | check the network or a proxy, then call `desktop` again (every start retries; a failure is not remembered) |
| "…is not the pinned release (sha256 …)" | the archive on the way in was not upstream's | nothing was installed; check the network or a proxy |
| "GUI machines have no smolvm 1.40.4 runtime for this host …" | macOS Intel or Windows | no GUI machine on that host |
| "couldn't run <your path> …" | the `smolvm` you configured is not a program | fix the path, or clear it to use the fetched runtime |
| "machine start did not finish within …" | the runtime accepted the machine but never returned from starting it (a wedged pull or a stale `smolvm` state) | the row keeps this reason; `desktop start` again retries, and the engine log names the stage it reached |
| "the machine started but no frame appeared … Its workload said: …" | the VM is up but its workload died before a compositor presented a frame (most often `/bin/sh: can't open '/run/crosspond/start.sh'` from an older partial helper mount) | the start repairs the mount's script and `VERSION` itself; if the log names something else, read `smolvm machine logs --name crosspond-…` |
| "the display refused a read / sent no frame" after a machine was ready | the guest's compositor stopped; the VM itself is still there | `desktop stop` and start it again; a screenshot says this within its own bound instead of hanging |

The runtime is also asked for on its own, without a machine:
`DesktopRuntime {fetch?: bool}` answers `{version, state, path?, reason?,
received, total}` for the app's pane, and with `fetch: true` performs the
download. Without `fetch` it never touches the network.

A `smolvm` that is already installed keeps working untouched: `PATH` is the
last lookup before the download, and an explicit `smolvm` beats everything.

For Linux verification, select the built-in `rust-dev` recipe (or pin its image
directly with `image`):

```json
{
  "recipe": "rust-dev"
}
```

Its tag carries the toolchain version, so updating the toolchain means building
and pinning a new tag; an old tag is never silently replaced. See *Named
environment recipes and mounts* below for the recipe fields and the per-start
selection.

## The shared cache (issue #572)

A machine is disposable; the **inputs** it needs are not. When
`cacheMaxBytes` is non-zero, a host directory is mounted read-write at
`/cache` and every command inside the machine gets:

| variable | host directory | what is shared |
| --- | --- | --- |
| `CARGO_HOME` | `cargo/` | registry index and crate sources, git checkouts |
| `RUSTUP_HOME` | `rustup/` | a toolchain installed by an agent in the base image |
| `npm_config_cache` | `npm/` | npm's package store |
| `YARN_CACHE_FOLDER` | `yarn/` | yarn's package store |
| `SCCACHE_DIR` | `sccache/` | sccache's content-addressed objects |
| `CARGO_TARGET_DIR` | *(guest-local)* `/tmp/crosspond-cargo-target` | compiled output; always set, cache or not, never `/workspace/target` |
| `CARGO_INCREMENTAL` | *(guest)* `0` | incremental output is not sccache-cacheable |
| `RUSTC_WRAPPER` | *(guest)* `/usr/local/bin/crosspond-rustc-wrapper` | shim the start script installs: starts the sccache server if absent, execs `sccache` when executable (dev image), else plain rustc |
| `PATH` | `cargo/bin` | a base image's rustup-installed tools stay reachable |
| (apk) | `apk/` | the start script links `/var/cache/apk` here |

`cacheDir` empty means the dedicated `{data dir}/desktop/cache`; a relative
path is taken from the data dir and `~` expands to the home folder. The home
folder, the data dir itself and any parent of either are **refused**, and a
path inside the home must be under the data dir: a cache holds public downloads
and compiler output, never `~/.zeron`, a key or a provider credential.

The machine's own disk, its process state, its logins and its windows are still
discarded with the task. `/workspace` is the legacy `worktree` mount (now one
named mount among others), and `target/` stays inside each machine at the fixed
guest path
`CARGO_TARGET_DIR=/tmp/crosspond-cargo-target`, whether or not a cache is
mounted: without the pin a guest `cargo build` in `/workspace` would write the
host worktree's `target/`, mixing host and guest artifacts. It is not under
`/cache` either — cargo's lock and fingerprints are per-machine state, so
sharing `target/` could corrupt two concurrent builds. sccache is the
deliberate exception — its objects are content-addressed and safe to write
concurrently — enabled through the start script's wrapper shim so a base image
without sccache still builds (plain rustc fallback), with
`CARGO_INCREMENTAL=0` because incremental compilations are not cacheable.
sccache's client would auto-start its server when `127.0.0.1:4226` refuses the
connection, but libkrun's TSI network answers a closed loopback port with
`EACCES` (`Permission denied (os error 13)`), so the start script starts the
server itself with `SCCACHE_IDLE_TIMEOUT=0` when `/cache` is mounted and
`sccache` is executable; the rustc shim repeats that start as a fallback if the
server is gone, keeping cargo off the EACCES auto-start path.

Garbage collection keeps the cache under `cacheMaxBytes` by deleting the least
recently modified files first. It runs only while no machine is live, so it
cannot remove a file from under a build. A cache hit or miss changes speed
only: tests are always executed, and a lock file change simply misses.

A recipe may declare extra cache directories and their environment variables
(see the next section). Those are created under `/cache` and exported beside
the common declarations above; when the cache is turned off, neither the
mount nor the variables are present.

## Named environment recipes and mounts (issue #572)

Issue #572's first slices added a shared cache, a dev image and the
machine-local `CARGO_TARGET_DIR`. This is generalized so desktop machines are
not tied to one image, one `/workspace` share or one hardcoded cache setup:

- **Named environment recipes** describe an image plus what a fresh machine
  must install, which shared cache directories it uses, and how to verify the
  result. Built-ins are `base` (the OS floor and the configured `image`, with
  no install/verify: the default and the backward-compatible behavior) and
  `rust-dev` (`ghcr.io/crcrworks/crosspond-desktop-dev:1-rust1.100.0-node22`,
  no install, verifies `rustc --version`, `cargo --version` and
  `node --version`). Additional recipes are declared in `desktop.json`:
- **Named mounts** replace the fixed single `/workspace` share with a list of
  `{name, host?, guest, mode}` entries. `mode` is `ro` or `rw`; omitting `host`
  makes a **machine-local scratch** mount — a directory created inside the
  disposable guest, never a host share, discarded with the machine. The legacy
  `worktree` argument remains an alias for `{name: "worktree", guest:
  "/workspace", mode: "rw"}`.

```json
{
  "recipe": "base",
  "recipes": {
    "python-dev": {
      "image": "ghcr.io/crcrworks/crosspond-desktop:1",
      "install": ["apk add --no-cache python3 py3-pip"],
      "cache": [{ "env": "PIP_CACHE_DIR", "dir": "pip" }],
      "verify": ["python3 --version"]
    }
  },
  "mounts": [
    { "name": "reference", "host": "/path/to/reference", "guest": "/reference", "mode": "ro" },
    { "name": "scratch", "guest": "/scratch" }
  ]
}
```

A recipe is selected per start: the `desktop` tool's `start` accepts `recipe`
(and named `mounts`), the `Desktop` RPC carries the same fields, and
`DesktopSettings.recipe` is the default when a start names none. Empty means
`base`. The resolved recipe name and mounts are recorded on the machine row
and in `DesktopStatus`; a running machine keeps its recipe (ask for another
and the start is refused rather than silently ignored), while a named mount
can still be added live with `smolvm machine mount add` (issue #572's
`share_mount`, and the existing `worktree` alias).

Recipe fields:

| field | meaning |
| --- | --- |
| `image` | image to boot; absent keeps `DesktopSettings.image` |
| `install` | commands run in the guest on every fresh machine, with the cache mounted; a non-zero exit fails the start |
| `cache` | extra shared cache declarations `{env, dir}`; `dir` is a relative path under `/cache` (no absolute paths or `..`), `env` is a valid environment variable name |
| `verify` | commands run after install; a non-zero exit fails the start and removes the machine, so a broken recipe never reaches the caller as ready |

Mount rules:

- names are unique, non-empty and made of letters, digits, `-`, `_`, `.`;
  guest paths are absolute, unique, and may not be `/`, `/run/crosspond` (the
  helper), `/cache` or `/tmp/crosspond-scratch` (the machine-local scratch
  root);
- an explicit `host` folder is the only way host files enter the machine;
  scratch mounts never become a smolvm `--volume`;
- every named mount gets its own scratch directory at
  `/tmp/crosspond-scratch/<name>` inside the guest, and `CARGO_TARGET_DIR` stays
  `/tmp/crosspond-cargo-target` — never the host worktree's `target/` and never
  the shared `/cache`, so concurrent machines and multiple workspaces in one
  machine do not mix build output. `CROSSPOND_SCRATCH_DIR` names the scratch
  root for a shell.

The invariants from #572 still hold: the cache and scratch hold only public
downloads, toolchains and disposable build output; no home folder, key or
provider credential is mounted by the engine; machines and their process state,
logins and windows are discarded with the task; and a cache hit changes speed
only, never a test result.

## Clean-environment snapshots (issue #572, second stage)

A recipe that does preparation (`install` or `verify` non-empty) is prepared
**once**, on a dedicated **clean builder machine**, and later machines restore
from the resulting `.smolcheckpoint` instead of running the recipe again.

- **Key**: the recipe's content (name, image, `install`, `cache`, `verify`) plus
  the base image's digest. A local archive file or unpacked rootfs is hashed by
  content (SHA-256); a digest-pinned reference (`@sha256:…`) uses its digest; a
  registry tag is resolved to its manifest digest through the registry HTTP API
  (short timeout, one-minute in-memory cache). If a registry cannot answer
  while offline, the reference itself is hashed as a deterministic fallback —
  the start still runs and never fails over digest lookup. A changed recipe
  command, cache declaration, or image digest addresses a different snapshot.
- **Builder**: `crosspond-builder-<key prefix>` is a smolvm machine with the
  recipe's image, the operation helper, the shared cache when enabled, and
  **no task source, named mounts, login or window**. The builder's `install`
  and `verify` run there; a recipe command failure fails the start (and removes
  the builder). One build runs at a time; a second owner wanting the same key
  waits and then reuses the promoted snapshot.
- **Promotion is the only way to become active**: smolvm checkpoints into
  `{data dir}/desktop/snapshots/.<key>.<id>.tmp.smolcheckpoint` (smolvm requires
  the `.smolcheckpoint` suffix); on success the file is renamed to
  `<key>.smolcheckpoint` and then `<key>.json` is renamed into place. Metadata
  last is the promotion point; `find` requires both files and a matching key
  and size. A failed or interrupted preparation removes the temporary file,
  deletes the builder, and leaves no active snapshot. If the recipe succeeded
  but the checkpoint command itself fails, the start **falls back** to a fresh
  direct machine (and logs why) rather than failing the user's start.
- **What is captured**: the builder runs the same desktop start script and
  `machine checkpoint --host-mounts` records only the helper (`/run/crosspond`,
  ro) and cache (`/cache`, rw) mounts **by logical name** in the snapshot
  metadata — no host path, task id, source or credential is in the metadata.
  smolvm's portable checkpoint refuses Vulkan GPU state, so the clean builder
  and every machine restored from it run on the software-GL floor (no
  `--gpu`); the virtio-gpu scanout the display reads is still there. Task
  source, `/workspace`, named mounts, logins and windows never enter the
  checkpoint.
- **Restore**: `machine create --name … --from <checkpoint>` (a live checkpoint
  fixes its resources, devices and workload command, so those flags are not
  passed). Captured mounts are **re-resolved by logical name** from the current
  settings: the helper from the engine's helper folder and `/cache` from the
  current cache directory — even when the cache was moved or temporarily
  disabled, the snapshot never points a restored machine at the builder's old
  host path. The task's named mounts (and scratch mounts, and `/cache` when the
  builder did not capture one) are attached live after the restored machine
  starts with `machine mount add` / `mkdir`. The restored machine row carries
  `snapshot: <key>` and `snapshotHit` (`true` when reused, `false` when this
  start built it).
- **Generations and GC**: `snapshotGenerations` (default **2**, the recommended
  2–3) keeps the newest N snapshots per recipe name and removes older
  metadata/checkpoint pairs; `0` turns snapshots off and removes them all. The
  cap is enforced on every start (cache hit or miss), including orphaned
  metadata/checkpoint files and temporary files older than an hour. Changing
  the recipe or image digest makes a new key; the old generation is the first
  to be collected when the cap is exceeded.
- **Reaper safety**: a builder in progress is held in the supervisor's builder
  set, so the orphan reaper never takes it away from a live build; a builder
  left by a crashed engine is still a labeled `crosspond-…` machine and is
  reaped at the next boot.

### Verified on a real smolvm machine

`cargo run -p zeron-desktop --example snapshot -- <data dir>` (macOS arm64 host, smolvm 1.40.4, base image
`/tmp/crosspond-desktop-base.tar`, helper mounted, recipe `install` writing
`/opt/prepared/marker`, `verify` checking it, cache dir `cacheA` and named
mounts `/workspace` = `hostA`, `/reference` = `refA`; then cache dir `cacheB`
and `/workspace` = `hostB`, `/reference` = `refB` for a second owner):

- first start built the snapshot on the clean builder in **24.1 s** (including
  hashing the 634 MB image archive, booting the builder, install/verify,
  `machine checkpoint --host-mounts` writing **593,422,433 bytes**, deleting
  the builder, and restoring the target);
- second start (different owner) restored the same snapshot (`snapshotHit:
  true`) in **15.1 s**, with **no** second checkpoint and no recipe install;
- inside the restored machine: `/opt/prepared/marker` was **PREPARED** (the
  recipe state came from the snapshot), `/workspace/marker.txt` was
  **HOST_B_ONLY**, `/reference/marker.txt` was **REF_B_ONLY**,
  `/cache/marker.txt` was **CACHE_B_ONLY**, the file written through `hostA` in
  the first machine (`/workspace/from-guest-A.txt`) was **absent**, and a write
  to the new `/reference` (ro) was refused by the read-only mount while a write
  to the new `/workspace` landed on `hostB` (not `hostA`). A secrets scan of
  the decompressed `.smolcheckpoint` (`zstd -dc | grep`) found none of the
  host-only marker contents (`HOST_A_SECRET`, `REF_A_SECRET`,
  `CACHE_A_SECRET`) and no `/tmp/cp572-real/...` host path — the checkpoint
  carries the mount list, not the host contents.

Snapshots never include task source, secrets, login state, windows or running
task processes. A live checkpoint does carry the builder's own running
environment processes (the start script and desktop floor), but the builder is
dedicated and has none of the task's work to carry. The snapshot still needs
`machine checkpoint --host-mounts` (smolvm's default checkpoint refuses any
host mount), and restore requires naming every captured mount; the supervisor
does that from the metadata's logical names.

## The pieces

| where | what |
| --- | --- |
| `crates/desktop` | the lifecycle (`supervisor`), the launch shape, environment recipes, named mounts and start script (`environment`), the shared cache and its GC (`cache`), clean-environment snapshot keys/metadata/promotion/GC (`snapshot`), the host's RFB reader (`rfb`), key/pointer input (`input`), the screenshot's crop and PNG (`image`) |
| `crates/desktop/helper` | the AT-SPI2 operation helper: a static musl arm64 binary, **not** in the image |
| `crates/engine/src/rpc/desktop.rs` | `Desktop*` RPCs, the live stream, the takeover, ownership, the reaper, display tickets |
| `apps/zgx/src/desktop_viewer.rs` | the app's half: the stream drawn into a `host:desktop:<tab>` picture, the state the pane shows, the person's input mapped to the guest's pixels |
| `apps/zgx/ui/screens/panel/desktop.luau` | the panel's desktop tab: the list of running environments (issue #518), the states, the takeover switch, Stop, the reconnect |
| `crates/mcp/src/tools/desktop.rs` | the `desktop` tool (one tool, `action`) |

## What is guaranteed

- **Ownership**: the engine resolves the task (or thread) from the calling chat;
  an agent cannot reach another task's machine by naming it.
- **Isolation**: a micro VM. Nothing of `~/.zeron`, no key, no credential, no
  home folder; the only shares are the helper (read-only), explicitly named
  host mounts (each with its declared `ro`/`rw` mode — the legacy `worktree`
  is one named `worktree` at `/workspace`, read-write), and the dedicated cache
  directory (read-write, `/cache`, public downloads only). Scratch mounts and
  the per-mount scratch directories live only inside the disposable guest.
- **Display**: `SMOLVM_VNC` binds `127.0.0.1`; the port has no authentication
  (smolvm's own documentation says so), so a viewer and a screenshot go through
  a two-minute ticket the engine mints for a caller it has already
  authenticated (`DesktopTicket`). A ticket is **spent by its first use**
  (`WatchDesktop`, `DesktopFrames`, a screenshot), so the string that opened
  one connection cannot open a second. Both `DesktopTicket` and the `desktop`
  tool's `ticket` action answer with the ticket and the machine's size, **not a
  URL**: the RFB port speaks no HTTP, so the engine — not the machine — is what
  a viewer talks to.
- **Live**: `WatchDesktop {ticket}` is the incremental stream — a whole frame
  first, then the rectangles that changed (`{width, height, x, y, w, h, rgba}`,
  RGBA in base64). `DesktopFrames` is the still-image fallback.
- **Takeover**: `DesktopTakeover {on}` marks the machine's pointer and keyboard
  as the person's, in memory; while it holds, every agent input (`key`,
  `type`, `click`, `pointer`, `wheel`) is refused with a reason, and
  `DesktopStatus` says `taken`. `DesktopInput` is the person's own input and is
  not refused — it is the takeover.
- **Lifetime**: a closed task, `idleSecs`, engine shutdown, and a boot-time
  reaper all stop a machine; past `maxRunning` the least recently used is
  stopped.
- **Version**: the helper's `VERSION` is read from the mount on the first
  `start`; a machine running another build is **stopped**, not used.
- **Where the helper comes from**: the engine installs it at boot from beside
  its own executable (or `Contents/Resources` in a bundle; `ZERON_DESKTOP_HELPER`
  overrides; a development build finds `crates/desktop/helper/dist`). Nothing is
  copied by hand, so a clean install can start a machine on the first call. A
  build with no helper says so and names `scripts/desktop/build-helper.sh`.
  Every start also rewrites the mount's `start.sh` and `VERSION`: an older or
  interrupted install can leave the binary without them, and without that
  repair the machine boots to a workload that immediately cannot open its
  start script (issue #512).
- **Bounded stages**: `machine create`, `machine start` and the wait for a first
  frame each have their own deadline, and a failed display wait reports what
  the workload last said instead of leaving the row `provisioning` until the
  MCP bridge gives up.
- **Where the runtime comes from** (issue #474): an explicit `smolvm`, else
  `{data dir}/runtime/smolvm-<version>` (fetched, pinned, checksum-verified,
  installed once), else a `smolvm` on `PATH`, else a first-use download. The
  download is what a start does; a status call only reads the disk.
- **Named mounts**: settings may declare named mounts, a start may add them
  per call, and the legacy `worktree` is the named `worktree` mount at
  `/workspace` read-write. A mount is present on the first start if named
  before one, and can be added live (`smolvm machine mount add` for a host
  mount; a guest `mkdir` for a scratch mount) if the machine is already
  running. Unknown recipes and invalid/duplicate/reserved mounts are refused
  by name.
- **Clean snapshots**: a recipe with install/verify is prepared once on a clean
  builder (no task source or named mounts) and later starts restore the
  promoted `.smolcheckpoint`; failed preparations never become active, and at
  most `snapshotGenerations` (default 2) snapshots are kept per recipe. Restore
  re-resolves the helper and `/cache` by logical name, attaches named mounts
  live, and never uses the builder's old host paths; host-mount contents are
  not baked into the checkpoint.

## Measurements (this Mac, M1 Max, macOS 27.2, smolvm 1.40.4)

Taken while building this, against a real machine:

| what | measured |
| --- | --- |
| smolvm archive | 46 MB (darwin-arm64), `libkrun.dylib` 7.9 MB, `libkrunfw` 15 MB |
| machine create + start to a listening display | **~1.4 s** after the image was pulled (alpine floor: 4.6 s cold with the pull) |
| a frame from the host's framebuffer (1280×800, Raw) | **~0.33 s**, 88 KB PNG |
| `machine exec` round trip | **50–70 ms** |
| `machine exec` + helper + AT-SPI2 tree (one `find`) | **~0.2 s** |
| VM memory at rest with a compositor | 0.58 GiB of 1.94 GiB (30 %) |
| image with the OS floor (weston, dbus, at-spi2, firefox, fonts) | ~640 MB installed; 228 MB as a gzipped layer, 239 MB `docker save` archive |
| `scripts/desktop/build-image.sh` end to end (apk, pack, download, verify boot) | ~1 min on this Mac |

The first frame is the slow one: the compositor presents on its first damage.

## What a spike cost, and is now fixed in the start script

- **`/dev/input` is empty** in a container guest: the kernel registers evdev
  devices, nothing populates the nodes. `mknod` from `/sys/class/input/*/dev`.
- **libinput ignores what udev never classified**: write `c:` entries with
  `E:ID_INPUT=1` and a type into `/run/udev/data`.
- **`seatd` must be `SEATD_VTBOUND=0`**: a container has no `/dev/tty0`, and a
  VT-bound seat fails much later, in the client, as "Failed to open a session".
- **D-Bus needs a machine id** (`dbus-uuidgen --ensure`) and must listen at
  `$XDG_RUNTIME_DIR/bus`, because an `exec` is a fresh process that inherits
  nothing of the start script's environment.
- **Xwayland needs `/tmp/.X11-unix`** to exist.
- **A browser only builds an a11y tree when something is watching.** Firefox
  needs `accessibility.force_disabled = -1` in its pref defaults; the image
  bakes that in (`/usr/lib/firefox/defaults/pref/`). Without it the tree is
  empty and the whole design has nothing to act on.
- **GTK's bridge is opt-in**: `NO_AT_BRIDGE=0`, `GTK_MODULES=gail:atk-bridge`.

## The app's live viewer (issue #442)

The panel's `desktop` tab shows the machine a conversation's task owns —
never one it names, so "one machine per task" is true of the UI as it is of
the agent — and lets the person take the pointer and keyboard. A thread's
lane (issue #515) has a **Desktop** action in its read-only footer: it opens
the same tab for the thread's chat, so the engine resolves that thread's task
(or the thread itself) rather than the conversation the panel belongs to.
The tab is reused per chat and never starts a machine.

Since issue #518 the lane's action exists **only while that thread (or its
task) has a running machine**: the footer asks `DesktopStatus` for its chat as
it mounts and again while it shows, so a machine that starts or stops under
the lane adds or removes the action, and no action leads to an empty page.
The panel's ordinary Desktop entry has no owner of its own, so it opens the
tab as a **list of the running environments** instead of a context-less
viewer: `DesktopMachines` now carries each machine's owning task or thread
`title` and a `chat` that resolves back to that owner (one of the task's own
thread chats — not its parent conversation, which a second task could share —
or the thread itself), and a row makes the tab that machine's viewer. Neither
the list nor a row starts a machine; with nothing running the list is its own
empty state, and a read that did not answer says so rather than claiming
nothing runs.

The lane's gate reads a machine, not just a state: `DesktopStatus` answers a
machine-less chat with a `provisioning` placeholder while the pinned runtime is
being fetched for somebody (issue #474), so the host's `desktop.machine` passes
only a row that names a machine, and the lane checks the same thing.

- **The stream**: the app asks `DesktopTicket` for the chat (the engine
  resolves the task), then follows `WatchDesktop` on that ticket. Each item is
  a rectangle of RGBA that changed, blitted into one picture the script shows
  as `host:desktop:<tab>`; a quiet guest sends nothing, so an idle desktop
  costs nothing. The fallback for a stream that cannot open is
  `DesktopFrames` (one PNG).
- **A chat hosted on another device**: the viewer resolves the host from the
  chat row's `deviceId` (this device's own id means local) and sends every
  desktop call there with `targetDeviceId` — `DesktopStatus`, `DesktopMachines`,
  `DesktopTicket`, `DesktopFrames`, `WatchDesktop`, `DesktopRuntime`,
  `DesktopTakeover`, `DesktopInput`, `DesktopStop` and the agent-facing
  `Desktop`. The host engine owns the supervisor, so the ticket is minted,
  spent and watched there; the frames stream back through the same relay. A
  desktop paired as a `viewer` (issue #817) reaches this surface through the
  relay's viewer guard; an agent's token still cannot route these calls to
  another device. The panel's no-chat `DesktopMachines` list remains this
  device's machines.
- **The states**: `none` (the task has started no machine — the viewer never
  starts one), `connecting`, `connected`, `expired` (the ticket aged out: the
  pane offers "get the screen again"), `error`, `stopped`, `idle` (the engine
  connection went), and `provisioning` — a machine is being made and there is
  no display yet. That one word covers two different things, and the pane says
  which by reading the runtime's own state: the **runtime is being fetched**
  (first use, once — the pane shows how far the download has come), or an
  ordinary VM start (a boot, a restart) whose runtime is already there, which
  says "starting the machine". They are a shared state the host publishes; the
  pane follows a `provisioning` row with one status ask a second until the
  machine is ready, so a boot and a fetch both end on the desktop without the
  person pressing anything.
- **Hide and Stop** are different: closing the tab drops the stream and the
  machine keeps running (the agent's work is not the viewer's to end); Stop is
  the one verb the person has over the machine's lifetime.
- **Operate** sends the person's pointer (move, press, release, wheel) and
  keys; the drawn box's points are mapped to the machine's pixels by the app.
  While it is on, the agent's input is refused with a reason. Turning it off
  gives the machine back and returns the keyboard to where it was.
- **Not yet**: IME and dead keys (the key vocabulary is a keysym chord), and
  the person's clipboard.

## Not in this slice
- macOS guests (Apple's two-per-host quota makes "one per task" impossible; a
  pool-and-queue design, a later issue).
- Windows guests, GPU passthrough, audio, Cloud sandboxes.
