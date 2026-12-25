# Crosspond

**Bots for Engineers.** Drive your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) locally, and pair the machines you already trust to work across them.

General-purpose bots hide the work behind a chat bubble. Crosspond is a bot interface built for engineering work: **Thinking** stays visible, tasks run in parallel, every job can pick the right agent, model and reasoning effort, and each conversation keeps its own context that you can see and manage.

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond desktop app](docs/media/readme/app-screenshot.jpg)

## Why engineers use Crosspond

- **Thinking is visible.** The agent's reasoning appears as its own row beside the tools in a reply's activity group — written as it streams and foldable afterwards — so you can read *why* it acted, not just its final answer.
- **Parallel work, not one queue.** Up to six chats can sit side by side in split panes in the default interface. Agents can launch up to 32 independent side chats in one call and collect the replies as they finish, delegate child threads that keep working in the background on other providers or paired devices, and fan workflow stages out into independent contexts. See [docs/mcp.md](docs/mcp.md#parallel-side-chats), [docs/delegation.md](docs/delegation.md) and [apps/zgx/docs/templates.md](apps/zgx/docs/templates.md).
- **The right model for each job.** Every chat has its own agent, model, reasoning-effort and model options in the composer, and a chat can switch provider between turns while carrying its recent conversation across. Bots, subbots and presets pin their own models, and workflow stages can run on a dedicated decision model. See [docs/mcp.md](docs/mcp.md#switching-a-chats-provider).
- **Context, split and in order.** Each chat, side chat and delegated child keeps its own transcript and context window. A context ring under every composer shows measured tokens and remaining capacity (amber at 75%, red at 90%); todo lists, folded thinking and tool calls, provider-native `/compact` where supported, and queue/steer keep long work organised. See [docs/context-usage.md](docs/context-usage.md), [docs/harness-skill-completion.md](docs/harness-skill-completion.md) and [docs/reference/message-queue.md](docs/reference/message-queue.md).

## Desktop app

Download the latest Crosspond release for your platform from [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (a portable `.zip` is also published)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` or `aarch64`), then run its `install.sh`

No account or network connection is needed; sessions stay on your device. The desktop app is built on [zgx](https://github.com/zeronsh/zgx) (native Rust with a hot-reloading Luau UI supporting plugins, templates, and themes) and updates itself.

## Headless (CLI)

For servers and other machines without a display, such as a VPS that keeps agents running after you close your laptop. Linux is the supported release path: unpack the Linux tarball above, run its `install.sh`, then use the bundled `zeron` CLI:

```bash
zeron headless    # run the engine without a window
zeron status      # workspace mode and engine status
zeron update      # update to the latest release
```

The tarball's `install.sh` installs Crosspond under `~/.zeron/app`. On Linux (systemd user units) and macOS (launchd), `zeron daemon install` registers the headless engine as a background service that survives reboots, and `zeron daemon start|stop|restart|status` manages it.

## Working across machines

Start an agent on one machine and follow or drive it from another by pairing
them: **Settings → Devices** on the desktop prints a pairing string (or the
other machine shows up on your tailnet, approved once at the host), and
**Connect to a computer** on a phone takes it. The link is that machine's own
certificate, pinned at pairing, and its own bearer — there is no account and
no server in between, so pair only machines you trust. Unpairing forgets the
link and this device's copy of that workspace; the host keeps its own data.

## Fork, sponsors and license

Crosspond is a **fork of [Zeron](https://github.com/zeronsh/zeron)** (MIT, © 2026 Wing), developed
in the open at [crcrworks/crosspond](https://github.com/crcrworks/crosspond). The engine, the
desktop shell and the mobile clients are Zeron's, renamed where a person sees them; Crosspond
has no accounts: a machine opens its own workspace, and another machine is reached by pairing
with it (ADR 0083). How the fork treats the hosted edge and accounts is written down in
[docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md).

Thank you to [The Context Company](https://www.thecontextcompany.com/) for sponsoring Zeron, which Crosspond is built on. You can help fund upstream Zeron's development by [becoming a sponsor on GitHub](https://github.com/sponsors/zeronsh).

---

Developing or curious how it works? Read [ARCHITECTURE.md](ARCHITECTURE.md), [docs/BUILD.md](docs/BUILD.md), [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md), [CONTRIBUTORS.md](CONTRIBUTORS.md) and [apps/zgx/README.md](apps/zgx/README.md).

Licensed under the [MIT License](LICENSE). Crosspond keeps Zeron's MIT copyright notice, and the
attribution of everything Zeron itself bundles, in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
