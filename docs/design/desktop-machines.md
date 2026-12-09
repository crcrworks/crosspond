# GUI machines for agents

Issue [#412](https://github.com/crcrworks/crosspond/issues/412). The decision
and its reasoning are [ADR 0071](../adr/0071-a-gui-machine-is-a-tasks-operated-by-the-a11y-tree.md);
this page is what a person running it needs.

## What it is

One Linux GUI machine per **task** (or per **thread**, when it has no task),
started by the agent's first `desktop` call and used until the work is done: a
real desktop with a browser, for what a shell cannot do — a browser login or
OAuth flow, a desktop installer, checking a layout.

The agent operates it through the **accessibility tree**, not by looking at
screenshots: `tree`, `find`, `activate`, `set_value`, `set_text`, `focus`,
`scroll`. A screenshot is taken only when the look itself is the question, and
it comes from the **host's** framebuffer, so nothing has to be installed in the
guest to take one.

## Setup, once

```sh
scripts/desktop/install-smolvm.sh      # the runtime, pinned and checksum-verified
scripts/desktop/build-image.sh         # the OS floor, as an OCI image
scripts/desktop/build-helper.sh        # Crosspond's static a11y helper
```

`build-image.sh` needs no Docker: it installs the floor with `apk` inside a
throwaway smolvm machine, packs that machine's root filesystem into one gzipped
layer **there**, and downloads the layer to assemble the `docker save` archive
on the host (smolvm 1.40.4 has no `machine files export`, and its own
`machine files archive` fails on a whole rootfs). It prints where the archive
went and boots it once as a check. Publishing it is the only step that wants
Docker, and only a maintainer runs it:

```sh
docker load -i dist/crosspond-desktop.tar
docker push ghcr.io/crcrworks/crosspond-desktop:1   # write:packages token
```

Until it is pushed there, point `image` at the archive itself
(`{"image": "/path/to/crosspond-desktop.tar"}`); it is a local source smolvm
boots by path, exactly as it boots a registry tag by name.

Then `{data dir}/desktop.json` (all fields optional; these are the defaults):

```json
{
  "image": "ghcr.io/crcrworks/crosspond-desktop:1",
  "smolvm": "~/.zeron/runtime/smolvm-1.40.4/smolvm",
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

A device without smolvm boots exactly as before: `desktop` is the only thing
that says what is missing, and it says which script builds it.

## The pieces

| where | what |
| --- | --- |
| `crates/desktop` | the lifecycle (`supervisor`), the launch shape and start script (`environment`), the host's RFB reader (`rfb`), key/pointer input (`input`), the screenshot's crop and PNG (`image`) |
| `crates/desktop/helper` | the AT-SPI2 operation helper: a static musl arm64 binary, **not** in the image |
| `crates/engine/src/rpc/desktop.rs` | `Desktop*` RPCs, ownership, the reaper, display tickets |
| `crates/mcp/src/tools/desktop.rs` | the `desktop` tool (one tool, `action`) |

## What is guaranteed

- **Ownership**: the engine resolves the task (or thread) from the calling chat;
  an agent cannot reach another task's machine by naming it.
- **Isolation**: a micro VM. Nothing of `~/.zeron`, no key, no credential, no
  home folder; the only shares are the helper (read-only) and an explicitly
  named `worktree` (read-write, `/workspace`).
- **Display**: `SMOLVM_VNC` binds `127.0.0.1`; the port has no authentication
  (smolvm's own documentation says so), so a viewer and a screenshot go through
  a two-minute ticket the engine mints for a caller it has already
  authenticated (`DesktopTicket`).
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
- **The only folder inside**: a `worktree` a caller names is mounted at
  `/workspace` read-write — on the first start if it was named before one, and
  live (`smolvm machine mount add`) if the machine was already running.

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

## Not in this slice

- The app's live viewer pane (the WebSocket proxy in front of the loopback RFB
  port); the engine's half — tickets and `DesktopTicket` — is here.
- macOS guests (Apple's two-per-host quota makes "one per task" impossible; a
  pool-and-queue design, a later issue).
- Windows guests, GPU passthrough, audio, Cloud sandboxes.
