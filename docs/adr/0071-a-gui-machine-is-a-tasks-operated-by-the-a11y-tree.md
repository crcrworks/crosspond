# 0071 — A GUI machine is a task's, operated by the a11y tree, seen through the host

- Status: Proposed (implemented: `crates/desktop` for the lifecycle, the helper
  and the host's RFB reader; `zeron-engine`'s `Desktop*` RPC methods and reaper;
  Crosspond MCP's `desktop` tool; `scripts/desktop/` for the one-time setup)
- Date: 2026-12-07
- Issue: [#412](https://github.com/crcrworks/crosspond/issues/412)
- Builds on: [0022](0022-a-task-is-the-container-and-a-thread-does-the-work.md)
  (the task as the durable container), [0006](0006-bots-delegate-to-threads.md)
  (threads do the work), `docs/design/cloud-device.md` (the provider lifecycle
  vocabulary the state names borrow)

## Context

An agent's reach is `run_command` and files. Everything a person does through a
screen — a real browser login or OAuth flow, a desktop installer, "does this
layout look right" — is out of reach, and the Cloud sandbox is headless by
construction. The issue asked for one disposable GUI environment per unit of
work, a human able to watch and take over, and a decision on how an agent
operates it. The bolder question in it is the second: whether an agent should
look at screenshots at all.

## Decision

**One GUI machine per task, or per thread when it has no task.** The owner is
resolved by the engine from the calling chat (`TaskStore::of_chat`), never by
the model naming someone else's. A machine therefore outlives one turn and one
thread: a login made while implementing is still there in the review thread.
No task has no machine until the first `desktop` call, and a closed task, an
idle machine (`idle_secs`), engine shutdown, and a boot-time reaper all stop
one — the last of those because a crash must not leave a micro VM holding
memory.

**The operation surface is AT-SPI2, not pixels.** The helper
(`crates/desktop/helper`) is a static musl arm64 binary that speaks the guest's
accessibility bus: `tree`, `find`, `activate`, `set_value`, `set_text`,
`focus`, `scroll`. Acting by element identity means a re-layout does not move
the next click, and the reply after an action is the element as it now is, so
"did it work" is a difference in the tree rather than an image to compare. The
keyboard and coordinate clicks exist as the third and fourth resorts; a
screenshot is for when the look itself is the question.

Why not screenshots per step: one image is orders of magnitude more context
than a tree line, and coordinates go stale under the re-layouts a browser makes
routine. The issue says this, and it is the difference between a tool an agent
can afford to use all day and one it cannot.

**The helper is injected, not baked in.** It arrives at start on a read-only
virtiofs mount (`-v <dir>:/run/crosspond:ro`); the image holds the OS floor
(compositor, dbus, AT-SPI2, browser, fonts). Baking the helper in would mean
rebuilding and redistributing the image on every engine update. The cost is a
version skew the engine must police, so the first `start` reads the helper's
`VERSION` from the mount and **stops the machine** rather than use a build that
is not this engine's. The engine installs the mount's contents from **the copy
beside its own executable** at boot: the helper is a guest binary for another
OS and architecture, so it is never linked in, and a person must not have to
copy it by hand for the first `start` to work.

**A caller names an owner; it does not grant one.** An agent runs as the chat
its MCP server names, and that chat reaches its own task's machine (or its own)
and nothing else: a name for another owner is refused in words, and an agent
whose token names no chat has no machine at all. The app and another of the
person's devices are the person acting, as with every other tool, and may name
any machine. The chat comes from the transport — an engine-launched run is
`agent_service`, pinned to the chat the engine minted its token for; a WS agent
claims `x-zeron-chat`, which the engine already treats as a claim for bot
identity and message attribution.

**The display is the host's.** `SMOLVM_DISPLAY` adds a virtio-gpu scanout and
`SMOLVM_VNC=127.0.0.1:<port>` serves RFB **from the host**; the guest runs no
VNC server and has no `/dev/fb0`. That is why a screenshot still works when the
compositor's client is wedged, and why nothing has to be installed in the guest
to take one. It also means the port is unauthenticated (smolvm says so), so it
binds loopback and a viewer or a screenshot goes through a **short-lived ticket**
minted by the engine for a caller it has already authenticated
(`DesktopTicket`, two minutes).

**smolvm is an external runtime.** Apache-2.0 itself, but its `libkrunfw`
carries a GPL-2.0 kernel: Crosspond (MIT) fetches and verifies smolvm's own
release (pinned version, their checksums) instead of redistributing it, so the
licensing duty stays where it belongs. Signing follows: no `.dylib` in the app
bundle to notarise.

> Amended by issue #474: the fetch is the engine's own now
> (`crates/desktop/src/runtime.rs`), on the first `desktop` call that needs a
> machine, into `{data dir}/runtime/smolvm-<version>` with the digest compiled
> in — so a clean install needs no script and no `desktop.json` edit. The
> decision above (external, pinned, verified, not redistributed) is unchanged,
> and the script remains for a person who wants their own copy. See
> [desktop-machines.md](../design/desktop-machines.md).
>
> Amended by issue #819: the live viewer may sit on another of the person's
> devices. The desktop methods are device-addressed (`targetDeviceId`, taken
> from the chat row's device), so the call reaches the host that owns the
> supervisor; the ticket is still minted, spent and streamed on that host, and
> a direct-paired viewer passes the relay's viewer guard. The display is not
> re-exposed and the viewer still never starts a machine.

**macOS guests are out of scope.** Apple's quota is two per host, which makes
"one per task" impossible; that is a pool-and-queue design, and a later issue.

## Consequences

- A machine is a micro VM, so process, file and network state are separated by
  hardware virtualisation, and nothing of `~/.zeron`, a key or a credential is
  visible: only an explicitly named `worktree` is shared.
- The display's port is per machine, assigned under the cap; two machines never
  share one, and the cap (`max_running`) stops the least recently used.
- Two pieces have to be built once (`scripts/desktop/build-image.sh`,
  `build-helper.sh`) and pinned; that is the "manual setup" the acceptance
  criterion allows.
- The helper and the engine are deployed as one. A machine left running across
  an engine update is stopped on its next `start`, which is a visible cost and
  the honest one.
- The base image is a real OS floor and therefore large; it is pulled once and
  every boot is copy-on-write, so the per-task cost is seconds, not packages.
- The live viewer is the app's own half (issue #442): it follows the engine's
  incremental stream (`WatchDesktop`) on a display ticket, and the ticket is
  spent by its first use. Nothing serves a WebSocket in front of the loopback
  RFB port, because that port speaks no HTTP — the engine's own RPC is the
  door, and its ticket is what the door opens.
