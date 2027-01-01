# Bot VMs: persistent per-bot machines, isolated disposable machines, and headless CLI access

Issue [#1098](https://github.com/crcrworks/crosspond/issues/1098). Builds on
[GUI machines for agents](desktop-machines.md) and
[ADR 0071](../adr/0071-a-gui-machine-is-a-tasks-operated-by-the-a11y-tree.md),
and keeps their guarantees where they apply.

## Problem and intent

A GUI machine today is **one disposable micro VM per task (or thread)**. Its
disk is discarded on `stop` or when the task closes, and its only host shares
are the read-only helper, explicitly named mounts and the public `/cache`
(issue #572).

Two needs do not fit that model:

1. **A stable per-bot environment that survives use.** The main case is a
   university WireGuard VPN the host Mac cannot join: connect from inside a
   Linux guest, then read and operate mail servers and other resources that are
   only reachable through that VPN. The bot must start the VM only when it goes
   to look, and stopping the VM must keep its data and VPN configuration (keys,
   peer configs, installed packages, mail caches, browser logins) for the next
   visit. Recreating a clean VM every task would throw that away.
2. **A headless way in.** That work needs no compositor, VNC or accessibility
   tree: a bot needs to start a VM without a display and run commands in it from
   a CLI. A GUI is optional when the look or a browser login is the question.

The old disposable machine stays necessary as an **explicit opt-in** for work
that wants a clean cut: an isolated, disposable VM (the current task/chat
machine) with no access to the bot's persistent data or secrets.

**Premise.** A named smolvm machine stopped with `machine stop` keeps its disk
(and therefore its filesystem, installed packages and settings) across `machine
start`, while processes do not survive the stop; and smolvm's guest has a
usable `/dev/net/tun` but no kernel WireGuard module, so `wireguard-go` is the
working implementation. Both were checked on a real smolvm 1.40.4 machine below.

## Decisions in one page

- **Default for a bot: one persistent VM per bot.** It is a named smolvm
  machine (`crosspond-bot-<slug>`) whose disk lives across stops. Delete is an
  explicit reset/delete action, never an idle timeout, task close, eviction,
  engine shutdown or boot reaper side effect.
- **Isolated mode is explicit.** `isolation: "isolated"` (CLI `--isolated`)
  creates the existing task/chat-scoped disposable VM, unchanged in isolation
  and lifetime: its own fresh disk, deleted at stop/task end, never mounting
  the bot's persistent disk.
- **Two boot profiles on one machine model.** `headless` starts without
  `--gpu`, VNC, compositor, AT-SPI helper or display probe; readiness is an
  `exec` health check. `desktop` is the existing GUI room. A bot's persistent
  VM can be booted in either profile (same disk) but not both at once.
- **Bots reach their VM through the engine, not smolvm directly.** The
  existing `desktop` tool/RPC gain `isolation`, `profile` and `exec`/`reset`
  on the same `Desktop` surface; a bot-scoped CLI (`zeron vm exec|status|stop`)
  dials the engine with its run token and resolves its own bot. Human
  interactive terminal access is out of scope and is refused.
- **`/cache` stays public-only.** It remains the shared, garbage-collected
  cache of public downloads and compiler caches. WireGuard keys, VPN configs,
  credentials, cookies and any other bot secret live only on the bot's
  persistent VM disk (host user-only smolvm state), never in `/cache`, a
  recipe, snapshot metadata or an isolated VM.
- **WireGuard runs as `wireguard-go` + `/dev/net/tun` in the guest, over a
  real virtio-net interface.** Kernel WireGuard is absent in the smolvm guest
  kernel and cannot be loaded; the userspace daemon works end-to-end and its
  configuration persists across stop/start. Host WireGuard keys are never
  read, mounted or copied; each guest generates its own keys.

## The machine model

Two axes, both additive to the existing `crates/desktop` supervisor:

| axis | values | meaning |
| --- | --- | --- |
| lifetime / owner | `bot` (persistent) | one machine per bot, shared by its conversations, tasks and threads; disk survives stop and engine restarts |
| | `isolated` (disposable) | one fresh machine per task (or thread without a task), exactly today's behavior; deleted on stop/task end |
| boot profile | `headless` | no display/VNC/GPU/compositor/AT-SPI; commands via `exec` |
| | `desktop` | existing GUI floor, display ticket, AT-SPI tree, screenshot, input |

A request selects them explicitly:

```json
{ "action": "start", "isolation": "bot", "profile": "headless" }
{ "action": "start", "isolation": "isolated", "profile": "desktop" }
```

Defaults keep every existing caller sensible:

- In a **bot context** (a chat/task whose identity resolves to a bot), a start
  that names no `isolation` is `isolation: "bot"` (persistent).
- In a **non-bot context** (a plain person chat or a task with no bot), the
  default is still `isolation: "isolated"` (the current disposable machine);
  `isolation: "bot"` is refused because there is no bot to own it.
- `profile` defaults to `"desktop"` for the existing `desktop` tool's GUI
  actions and `Desktop` RPC `start` (backward compatible), and `"headless"` for
  the bot CLI / `exec` entry point. If a stopped bot VM is started by a
  command that needs no display, headless is chosen; a GUI action on a stopped
  bot VM starts it in `desktop` profile. A running machine keeps its profile:
  asking for the other profile while it runs is refused with "stop it first",
  never a silent reboot. (Its disk, and therefore VPN configuration and data,
  is unchanged across the restart.)

Identity and naming:

- Bot identity is the engine's existing origin identity: a bot's own
  conversation's bot, a task's `bot_id`, a bot thread's bot, or a
  collaboration speaker. A caller cannot name another bot's machine; the engine
  resolves the bot from the calling chat and checks any `owner`/`botId` against
  it exactly as `desktop_owner` does for tasks today.
- Persistent machine name: `crosspond-bot-<slug(bot_id)>`.
  Labels: `crosspond.vm=bot`, `crosspond.bot=<bot_id>`,
  `crosspond.persistent=1`, `crosspond.engine=<device_id>`.
  `crosspond.engine` still keeps two engines on one device from touching each
  other's machines.
- Isolated machine name stays `crosspond-<slug(task-or-chat-owner)>` with
  `crosspond.desktop=1` / `crosspond.vm=isolated`, exactly as today.

The engine rediscovers persistent machines from `smolvm machine ls --json`
(labels + name) after an engine restart, because rows in `Supervisor.machines`
are in memory. `ensure` looks up the name: running -> use; stopped -> start
with the requested profile; absent -> create from the resolved recipe/image
then start. A persistent VM's image/recipe is chosen when it is **created**.
Changing `image`/`recipe` in settings does not mutate an existing disk; a start
that explicitly asks for a different recipe on an existing persistent VM is
refused and says to `reset` it.

## Lifecycle: what persists and what is released

| event | persistent bot VM | isolated disposable VM |
| --- | --- | --- |
| `stop` / `DesktopStop` / `zeron vm stop` | `smolvm machine stop`; row becomes `stopped`; disk, data and `/etc/wireguard` kept | `smolvm machine stop` + `machine delete --force`; row deleted (today's behavior) |
| idle past `idleSecs` | stop only; disk kept; next use starts it again | stop + delete |
| task closes | no action; VM stays available to the bot, stopped when idle | stop + delete |
| past `maxRunning` (LRU) | stop only; disk kept | stop + delete |
| engine shutdown (`stop_all`) | stop only | stop + delete |
| boot/reaper finds an orphan of this engine | stop if running; **never delete**; rediscoverable | stop + delete |
| bot archived | stop, keep disk | n/a |
| bot deleted, or explicit `reset` | `machine stop` + `machine delete --force`; next use creates a fresh disk | explicit stop already deletes |

What persists on the disk: the whole guest filesystem — installed packages,
`/etc/wireguard/*`, `/root` files, mail client state, cookies and browser
profiles, `/workspace` on the machine's storage disk. What does not persist:
processes, open sockets, the live WireGuard tunnel, memory. The headless boot
script therefore runs idempotent start hooks on every boot (for example
`wg-quick up wg0` when `/etc/wireguard/wg0.conf` exists) so a stopped VPN is
re-established when the bot next starts the VM. Stopping the VM tears the
tunnel down; the configuration remains.

`keepAfterTask` keeps its existing meaning for isolated/desktop debugging and
is not involved in persistent bot VMs.

### Rediscovery, reset and version skew

- The engine derives machine existence from smolvm's own store; no separate
  host metadata file is authoritative. A small row (owner, name, kind, profile,
  recipe, started/failed reason) is still kept in memory for status and UI, and
  a `status` on a stopped bot VM reads it back as `state: "stopped"`.
- The AT-SPI operation helper stays mounted read-only from the engine, so
  engine updates do not require rebuilding a persistent VM. The headless boot
  script is mounted the same way (`/run/crosspond` read-only).
- Switching `headless` <-> `desktop` on a stopped persistent machine uses
  `smolvm machine update --name <name> -- <boot command>` (verified available in
  smolvm 1.40.4) and then `machine start`; the disk is untouched. Persistent
  VMs are created without `--gpu` (software-GL scanout is enough for the GUI
  profile, as the clean-snapshot builder already relies on), so both profiles
  can use the same machine.
- A persistent VM whose guest could not be reached or whose disk was removed
  externally is recreated by the next start only after an explicit reset or
  when no machine of that name exists; an unreadable existing disk is an error
  naming the reset action, never a silent wipe.

## Isolated (cut-out) mode and its invariants

`isolation: "isolated"` is the old contract, kept verbatim:

1. **Own disk, fresh.** It creates `crosspond-<owner>` from the current recipe
   (snapshot restore allowed as today), runs its recipe install/verify, and
   **deletes the machine and disk** on stop, idle expiration, task close,
   eviction, engine shutdown or orphan reaping.
2. **Never mounts the persistent disk.** The bot VM's disk is smolvm's own
   machine storage, never mounted through `-v` into any other machine. An
   isolated VM cannot reach the bot's files, WireGuard keys, mail credentials or
   cookies.
3. **Never inherits the bot's persistent name or labels.** It is addressed by
   the task/chat owner as today, so `desktop` calls that select isolated cannot
   accidentally target the persistent VM, and vice versa.
4. **Explicit host shares only.** As today: helper/start-script mount read-only,
   explicitly named host mounts with their `ro`/`rw` mode, and `/cache` when
   enabled. Nothing of `~/.zeron`, the home folder or a host key is mounted.
5. **Secrets are not carried over.** A recipe or mount that would transfer the
   bot's VPN config into an isolated VM is not automatic; the bot may copy
   public inputs itself, but nothing in the engine's isolated path imports the
   persistent disk.

## `/cache` boundary and secret separation

`/cache` is unchanged from issue #572 in what it is: a host directory mounted
read-write at `/cache` into machines when enabled, holding **public package
downloads and compiler caches only** (cargo, rustup, npm, yarn, sccache, apk,
and recipe-declared public cache directories), garbage-collected by `cacheMaxBytes`
when no machine is live. It is shared by every machine on the device, including
disposable VMs of other tasks and bots, and its files may disappear at any GC.
It is therefore treated as **public and ephemeral**:

- **Not secret, ever.** WireGuard private keys and configs (`/etc/wireguard`),
  VPN credentials, mail passwords, session cookies, OAuth/browser profiles, SSH
  keys and bot memory/settings do not belong in `/cache`, and the engine never
  writes or mounts them there. Recipes/start scripts place only public package
  manager directories under `/cache` (existing `CACHE_ENV` and `CACHE_MOUNT`).
- **Not persistent state.** Persistent state lives on the bot VM disk. A file
  left in `/cache` may be collected, or seen by an isolated VM; nothing that
  must survive or stay confidential goes there.
- **Not in snapshots or metadata.** Clean snapshots capture the helper and
  `/cache` mounts by logical name only, never host contents (existing issue
  #572 guarantee); persistent bot disks are never checkpointed into snapshots,
  and labels/metadata carry bot and machine ids only, no secret material.
- **Boundary test to keep it true.** A secret marker written inside the
  persistent VM (e.g. `/etc/wireguard/marker`) must be absent from `/cache`, from
  any `.smolcheckpoint`/metadata, and from an isolated VM's filesystem; a marker
  written under `/cache` is visible to another machine but must never be
  produced by the engine for a secret.

## Headless profile and CLI contract

### Starting headless

`LaunchSpec` grows a profile. For `headless`:

- `smolvm machine create` omits `--gpu` and uses the resolved bot recipe/image
  (new built-in `bot-headless`, an Alpine floor with `wireguard-go`,
  `wireguard-tools`, `iproute2` and `ca-certificates`, or a configured recipe).
  It still carries the identity labels and the read-only start-script mount.
  No AT-SPI helper binary is required.
- `smolvm machine start` sets neither `SMOLVM_DISPLAY` nor `SMOLVM_VNC`; no
  display port is allocated or probed (`vnc_port = 0`, `viewer` omitted/null),
  and there is no RFB ticket.
- The workload is `/run/crosspond/headless.sh`: create `/run/crosspond` if
  needed, ensure `/dev/net/tun` exists (`mknod /dev/net/tun c 10 200` +
  `chmod 600` when the guest image did not provide it), run executable
  `/etc/crosspond/start.d/*.sh` in name order if present (the bot's persisted
  VPN hook lives there or is a single hook that brings `wg-quick` up when a
  config exists), print one readiness line and then sleep. It exits promptly on
  `SIGTERM` so `machine stop` is fast.
- Readiness for `headless` is **not** a frame: after `machine start` returns,
  the supervisor runs a bounded `smolvm machine exec -- /bin/true` probe within
  `start_timeout` (or checks the readiness marker with exec). A failure reports
  the workload log tail, as the desktop start reports its display failure.
  The `display_wait` stage and first-frame probe are skipped entirely.
- Guest environment for exec is split from desktop: headless commands get
  `HOME`, `PATH`, `TERM`-less basics, `CROSSPOND_SCRATCH_DIR`, and cache
  variables only when `/cache` is mounted; they do **not** get
  `WAYLAND_DISPLAY`, `DISPLAY`, `DBUS_SESSION_BUS_ADDRESS` or AT-SPI bridge
  variables. `CARGO_TARGET_DIR`/`CARGO_INCREMENTAL` can stay shared with the
  existing rules if a bot builds inside its VM.

### Exec contract

One operation, used by the existing `desktop` tool's `run`, the new `exec`
action and the CLI:

- Input: command (shell string or argument vector), optional `cwd`, optional
  environment additions restricted to non-display variables, optional
  `stdin` (CLI passthrough), `timeoutSecs` default 60 / cap 600.
- Runs `smolvm machine exec --name <machine> --timeout <bounded> -- ...` in the
  guest as the machine's user. The command's stdout, stderr and exit code are
  returned (`{stdout, stderr, exitCode, truncated?}`); a non-zero exit is a
  result, not an engine error. Timeout kills that exec only; the VM keeps
  running.
- Long-lived background work (a mail sync, a browser for a desktop login) can
  be started detached by the command; the VM's lifetime, not the exec call,
  bounds it.
- No PTY, no interactive terminal and no shell session are opened on the host.

### CLI for bots

`zeron vm exec|status|stop|reset` is a thin engine IPC client, available **to
bots only**:

- The engine already mints per-run, chat-bound tokens (`RunTokens`) and revokes
  them when a run ends. It also writes the token to an owner-only file for the
  agent's MCP server. The engine adds that run token file path and the IPC port
  to the harness run's environment (`RunRequest.env`, applied by
  `apply_run_env`) as `ZERON_IPC_TOKEN_FILE` / `ZERON_IPC_PORT` (plus the
  existing `ZERON_CHAT_ID`/`ZERON_BOT_ID` where the run has them). The CLI dials
  with `connect_ipc_as_agent` — never the full local IPC token — so the server
  sees `Caller::Agent { chat }` and resolves the bot from that chat.
- `zeron vm exec [--isolated] [--timeout N] [--cwd DIR] -- <command...>`:
  calls the existing `Desktop` RPC `action: "exec"` (or `run`) with the bot's
  own owner resolved by the engine. `--isolated` selects the task/chat
  disposable VM instead of the bot persistent VM (the task owner is resolved
  from the same run chat). Exit code is passed through; stdout/stderr stay
  separate.
- `zeron vm status|stop|reset` map to the same `Desktop`/`DesktopStatus`/
  `DesktopStop` surface; `reset` deletes the bot's persistent disk and is
  explicit, not implied by `stop`.
- **Human terminal access is out of scope.** Running the CLI from a person's
  shell (full IPC token, no bot run token) is refused with the reason; there is
  no interactive `shell`, SSH server, or PTY passthrough in this slice. A
  person still administers via the app's existing desktop pane/RPC if needed.

### Compatibility with the existing `desktop` tool and RPC

The method names stay (`Desktop`, `DesktopStatus`, `DesktopMachines`,
`DesktopStop`, `DesktopTicket`, `WatchDesktop`, `DesktopFrames`,
`DesktopTakeover`, `DesktopInput`, `DesktopSettings`, `DesktopRuntime`), and
`Desktop` remains in `agent_allowed` / the bot-scoped gate. Changes:

- `Desktop` summary gains `kind: "bot"|"isolated"`, `persistent: bool`,
  `profile: "headless"|"desktop"`, `botId?: string`; `viewer`/`size`/display
  fields are omitted or null for headless; `vncPort` may be 0/absent.
  `DesktopMachines` includes persistent bot rows with their `title`/`chat`
  context and stopped/running state; reading it never starts a machine.
- `Desktop` start accepts `isolation` and `profile` (and keeps `recipe`,
  `mounts`, `worktree`). `Desktop` actions add `exec` (structured result) and
  `reset` (delete persistent disk; explicit). Existing `run` keeps returning
  combined output for callers that rely on it, and works on headless VMs.
- Display-only operations (`tree`, `find`, `activate`, `set_value`, `set_text`,
  `focus`, `scroll`, `key`, `click`, `screenshot`, `ticket`, `WatchDesktop`,
  `DesktopFrames`, `DesktopTakeover`, `DesktopInput`) on a headless VM refuse
  with a clear sentence naming `exec` and the desktop profile. Stopping and
  restarting the same bot VM with `profile: "desktop"` is the way to get a
  screen; its disk and VPN configuration carry over.
- Non-bot callers keep today's task/chat disposable desktop behavior; existing
  desktop lifecycle tests continue to pass unchanged.

## WireGuard in the smolvm guest: verification on a real machine

Verified on 2026-12-24 on the host (`Darwin 27.2.0 arm64`, macOS 27.2.1) with
smolvm 1.40.4, guest Alpine 3.25.1, kernel `Linux 6.18.60 aarch64` (smolvm's
bundled `libkrunfw`). **No host WireGuard key or host WireGuard configuration
was read**; every key below was generated ephemerally inside the guest with
`wg genkey` / `wg pubkey`, and the host UDP echo test used only a throwaway
socket.

### Kernel WireGuard is unavailable; `/dev/net/tun` works

```
$ smolvm machine run --image alpine --net --net-backend virtio-net -- sh -c '...'
GUEST: Linux 6.18.60 aarch64 / Alpine Linux v3.25
ls: /lib/modules: No such file or directory
ls: /sys/module/wireguard: No such file or directory
Error: Unknown device type.
ip-link-wireguard-rc=2
crw-------    1 root     root       10, 200 Jan  1  1970 /dev/net/tun
4: tap0: <BROADCAST,MULTICAST> mtu 1500 qdisc noop state DOWN ... qlen 1000
```

- The guest has **no kernel modules directory and no `/sys/module/wireguard`**;
  `ip link add wg0 type wireguard` fails with `Unknown device type` (rc 2).
  Kernel WireGuard cannot be used or modprobed in this smolvm kernel.
- `/dev/net/tun` is present (`c 10 200`), and `ip tuntap add` succeeds. The
  headless start script should still `mknod` it if a future image lacks it.

### `wireguard-go` creates a working tunnel

After `apk add iproute2 wireguard-tools wireguard-go` (wireguard-go
`0.0.20250522-r11`, wireguard-tools `v1.0.20260223`):

```
[userspace wireguard tunnel: ephemeral guest-local keys]
--- 10.99.0.2 ping statistics ---
2 packets transmitted, 2 packets received, 0% packet loss
round-trip min/avg/max = 0.039/0.040/0.041 ms
```

Two `wireguard-go` interfaces (`wg1` on 51820, `wg2` on 51821) were configured
with ephemeral peer keys, addresses `10.99.0.1/24` and `10.99.0.2/24`, and
`ping -c 2 10.99.0.2` succeeded (2/2, 0% loss). This proves TUN creation,
userspace handshake, encryption and packet flow inside the guest. Measured
`machine exec` startup of `wireguard-go` plus tunnel ping took well under a
second once packages were installed.

Note: the Alpine `wireguard-go` binary prints a banner saying kernel WireGuard
is available and need not be run, even when it is not; it still runs and creates
the TUN interface. Probe by attempting `ip link add ... type wireguard` or
`ls /sys/module/wireguard`, never by that banner.

### Configuration and packages persist across stop/start

```
Starting machine 'wgfinal'...
AFTER RESTART: persisted-config / key-mode 600
interface: wg0
  public key: o5y0lrUhh4jjvp+grSJOL3anEvSamxqAvzPIrOw43V4=
  private key: (hidden)
  listening port: 51820
PERSIST_OK
```

A named smolvm machine had `/etc/wireguard/private.key` (mode 0600) and a
marker written before `machine stop`; after `machine start`, both files were
still present and `wireguard-go wg0` + `wg set` brought the interface up using
the persisted key. This confirms the persistent-disk mechanism that the bot VM
lifecycle relies on: files and package state survive stop/start; the running
daemon does not, so a boot hook re-creates the interface.

### Network: UDP works on both backends; virtio-net is the bot VM choice

On the same host (host LAN IP `192.168.0.100`), a throwaway UDP echo server
received and replied from the guest through both backends:

- default TSI (`--net`): `tsi 192.168.0.100 (b'ECHO:hello-tsi', ...)`; the TSI
  guest has no `eth0`, only `dummy0` at `203.0.113.1/24`; UDP egress and DNS
  still work through libkrun TSI.
- virtio-net (`--net --net-backend virtio-net`): `virtio 192.168.0.100
  (b'ECHO:hello-virtio', ...)`; guest has `eth0 100.96.0.2/30`, gateway/DNS
  `100.96.0.1`, and DNS resolved `example.com`.

WireGuard needs outbound UDP to its peer endpoint. Both backends carried it
empirically. **Bot VMs use `--net-backend virtio-net`** because it provides a
real `eth0`, named inter-VM networks, and the only backend that enforces
smolvm's egress allow/deny lists (`--allow-cidr`, `--allow-udp`, `--block-private`,
`--guest-subnet`, etc.); a VPN deployment that restricts egress must allow UDP
to the peer's resolved endpoint, and the guest-subnet flag avoids collisions
with VPN ranges. TSI's `dummy0` and lack of allow-list enforcement make it the
wrong default for a persistently configured VPN.

### Reproduce

All state goes in a throwaway `--state-dir`; no host key is referenced:

```sh
S=~/.zeron/runtime/smolvm-1.40.4/smolvm
ST=$(mktemp -d)
$S --state-dir "$ST" machine create --name wgprobe --image alpine \
  --net --net-backend virtio-net
$S --state-dir "$ST" machine start --name wgprobe
$S --state-dir "$ST" machine exec --name wgprobe -- sh -c '
  apk add --no-cache iproute2 wireguard-tools wireguard-go >/dev/null
  ls -l /dev/net/tun
  ip link add wg0 type wireguard || true          # expect: Unknown device type
  cd /tmp; umask 077
  k1=$(wg genkey); p1=$(printf %s "$k1" | wg pubkey)
  k2=$(wg genkey); p2=$(printf %s "$k2" | wg pubkey)
  wireguard-go wg1 >/dev/null 2>&1 & wireguard-go wg2 >/dev/null 2>&1 &
  sleep 0.4
  ip addr add 10.99.0.1/24 dev wg1; ip addr add 10.99.0.2/24 dev wg2
  wg set wg1 private-key <(printf %s "$k1") listen-port 51820 peer "$p2" \
    allowed-ips 10.99.0.2/32 endpoint 127.0.0.1:51821
  wg set wg2 private-key <(printf %s "$k2") listen-port 51821 peer "$p1" \
    allowed-ips 10.99.0.1/32 endpoint 127.0.0.1:51820
  ip link set wg1 up; ip link set wg2 up; sleep 0.4
  ping -c 2 -W 2 10.99.0.2
  mkdir -p /etc/wireguard; printf %s "$k1" > /etc/wireguard/private.key
'
$S --state-dir "$ST" machine stop --name wgprobe
$S --state-dir "$ST" machine start --name wgprobe
$S --state-dir "$ST" machine exec --name wgprobe -- sh -c '
  cat /etc/wireguard/private.key >/dev/null && echo key-persisted
  wireguard-go wg0 >/dev/null 2>&1 & sleep 0.4
  ip addr add 10.97.0.1/24 dev wg0
  wg set wg0 private-key /etc/wireguard/private.key listen-port 51820
  ip link set wg0 up; wg show wg0
'
$S --state-dir "$ST" machine delete --force --name wgprobe; rm -rf "$ST"
```

A live handshake to a particular external VPN server was not attempted: the
requirement was feasibility inside smolvm without reading host VPN material.
The tunnel test above exercises the WireGuard handshake/data path inside the
guest, and the UDP egress test exercises the path from the guest to the host
network on both backends.

### Consequences for the implementation

- The bot headless recipe/image ships `wireguard-go`, `wireguard-tools`,
  `iproute2` (and `ca-certificates`); no kernel module is packaged or expected.
  If a future smolvm kernel ships built-in WireGuard, the start hook may probe
  and prefer it, but the verified path is `wireguard-go`.
- `wireguard-go` must be started on each boot after `machine start` (hook under
  `/etc/crosspond/start.d` that checks `/etc/wireguard/*.conf` and runs
  `wg-quick up` or `wg set` + `ip link set up`). The config and keys live on the
  persistent disk with 0600/0700 root permissions.
- Keys are generated inside the guest. The engine never reads the host's
  WireGuard keys, never mounts `/etc/wireguard` or `~/.config` from the host,
  and never uses smolvm `--secret-file` for them. A bot that is given a VPN
  config pastes/writes it inside the VM itself (or through an explicit,
  separately designed secret channel, not this slice).

## Alternatives considered

1. **Persistent volume mounted into a fresh disposable base VM** (host folder
   or smolvm named volume) instead of a persistent named machine.
   Not chosen. A host folder would put WireGuard keys and mail/session secrets
   on a host path that is easy to confuse with mounts, and a fresh base would
   lose packages and system configuration installed outside that volume unless
   every path is redirected. smolvm named volumes (`-v NAME:...`,
   `--storage-volume`) are Linux-host-only and need the separate `mighty`
   engine, so they do not work on the macOS host used here. A named smolvm
   machine stopped with `machine stop` keeps its whole disk on macOS, needed no
   extra runtime, and was verified above. Tradeoff: image/recipe upgrades do not
   auto-apply; an explicit reset recreates the disk.
2. **Kernel WireGuard module.** Not available in the smolvm guest kernel (no
   module tree, no `/sys/module/wireguard`, link creation fails), so it cannot
   be loaded. `wireguard-go` is verified end-to-end with the present
   `/dev/net/tun`.
3. **Using TSI as the default network backend.** TSI carried UDP in the test,
   but has no real netdev and does not enforce egress allow lists or join named
   networks. `virtio-net` gives the controls a VPN deployment needs; the choice
   is explicit and testable.
4. **Giving bots direct `smolvm` CLI access.** Rejected: it would bypass
   engine ownership (bot A could name bot B's machine), leak machine names and
   state layout into the bot contract, and make human/local token handling the
   authority. The engine brokers through the existing `Desktop` RPC with the
   run token; the CLI is a thin client.
5. **Keeping the old task-disposable VM as the default.** Rejected for bot
   contexts: it cannot preserve VPN configuration or mail state between tasks.
   It remains as explicit `isolation: "isolated"`, and is still the default for
   non-bot callers where no bot persistent VM exists.

## Implementation phases and completion conditions

1. **Spec and runtime verification** (this stage). Design doc plus the WireGuard
   evidence above. Completion: criteria are answered in this document; the
   verification commands/outputs are recorded.
2. **Persistent bot VM lifecycle in `crates/desktop`.** Add lifetime/profile to
   the supervisor model; persistent naming/labels; `stop` keeps the disk for
   persistent and deletes for isolated; rediscovery from `smolvm machine ls`;
   `reset`; boot reaper stops but never deletes persistent machines; idle,
   `maxRunning`, `stop_all` and task-close paths respect both lifetimes. Tests
   with the fake smolvm must assert `machine stop` without `machine delete` for
   persistent, both for isolated, reaper stop-only, and same-name restart.
   Completion: `cargo test -p zeron-desktop` passes plus a real smolvm smoke
   showing file persistence across stop/start.
3. **Headless profile and exec RPC.** Split `LaunchSpec` profile: no
   `--gpu`/VNC/display env/display probe for headless; headless boot script with
   `/dev/net/tun` ensure and `/etc/crosspond/start.d` hook runner; readiness by
   exec probe; structured `exec` result with exit code/stdout/stderr and bounded
   timeout; display actions refused on headless; `Desktop` summary fields and
   stopped persistent rows in status. Completion: unit/fake tests plus a real
   smolvm run that creates a headless VM, executes a command, confirms no VNC
   port is listening, stops and restarts it, and reads back a persisted file.
4. **Bot ownership, isolation switch, and bot CLI.** Resolve bot identity from
   chat/task/collaboration origin; default persistent for bots, `isolation:
   "isolated"` creates the legacy task/chat disposable VM; non-bot callers keep
   old behavior; inject the per-run CLI token file/port into the harness run
   env; add `zeron vm exec|status|stop|reset` using `connect_ipc_as_agent` and
   `Desktop` RPC; refuse humans/non-bot/foreign bot; update the `desktop` tool
   schema/description for `isolation`, `profile`, `exec`, `reset`. Completion:
   engine tests for ownership and refusal (bot A cannot reach bot B; non-bot
   cannot create a persistent bot VM; isolated machine uses `crosspond-<task>`
   and does not reference the bot disk), CLI integration test with a real or
   in-memory engine, and existing desktop tests green.
5. **Bot headless image and WireGuard hook.** Build/pin the `bot-headless`
   image (Alpine + wireguard-go/wireguard-tools/iproute2/ca-certificates) and
   the `/etc/crosspond/start.d` VPN hook example; verify on real smolvm with a
   persisted WireGuard config that restart brings the tunnel back. Add the
   secret-boundary checks: a secret marker in the persistent VM is absent from
   `/cache`, snapshot metadata and an isolated VM; `/cache` contains only
   public cache dirs. Completion: one real run reproducing tunnel ping across a
   stop/start plus boundary test assertions.
6. **Optional follow-up: GUI on the persistent disk and app surfacing.** Stopped
   persistent VM restarts with `profile: "desktop"` (software-GL scanout, no
   `--gpu`) and shows a frame via the existing ticket path; `DesktopMachines`
   and the panel list bot persistent VMs with bot/id/state and an explicit
   Reset action. Completion: real frame from a persistent bot VM and a stop ->
   headless restart that keeps its VPN config.

## What proves the implementation

- Fake-smolvm lifecycle tests for stop/delete/reaper/restart/idle/limits.
- Engine ownership and CLI tests: bot resolution, foreign-owner refusal,
  isolated selection, run-token authentication, non-zero exit propagation, and
  refusal of human terminal use.
- Real smolvm checks (commands recorded in the PR/report): headless start with
  no VNC/display, exec and persisted file after stop/start; WireGuard tunnel
  ping in the guest with ephemeral keys; persisted `/etc/wireguard` config
  surviving stop/start and `wireguard-go` re-created by the boot hook; UDP
  egress on `virtio-net`; secret markers absent from `/cache`, snapshots and
  isolated VMs.

## Out of scope for this slice

- Human interactive terminal/SSH/PTY access to machines.
- Sharing or reading the host's WireGuard keys or host VPN configuration.
- Windows/macOS guests, GPU passthrough (Vulkan/`--gpu`) for the persistent
  profile, audio, Cloud sandbox integration.
- Automatic image/recipe migration of existing persistent disks (explicit
  `reset` is the migration path).
