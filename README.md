# Crosspond

**Bots for Engineers.** Run your coding agents locally (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) and pair trusted machines to work across them. No accounts, no middleman server.

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond desktop app](docs/media/readme/app-screenshot.jpg)

## Why engineers use Crosspond

- **Visible thinking.** Reasoning streams alongside tool calls in each reply and folds away afterward, so you can follow *why* an agent acted, not just its answer.
- **Parallel by default.** Run chats side by side in split panes, launch side chats in batches, delegate background threads across providers or paired devices, and fan out workflow stages.
- **The right model for every job.** Pick the agent, model, and reasoning effort per chat. Switch providers between turns, pin models on bots and presets, or route workflow steps to a dedicated decision model.
- **Split, tidy context.** Every chat, side chat, and delegated thread keeps its own context window. A live context ring, foldable activity, todo lists, `/compact`, and message queueing keep long sessions manageable.

## Desktop app

Download the latest release from [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (or portable `.zip`)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` / `aarch64`), then run `install.sh`

Everything stays local on your device. Built with [zgx](https://github.com/zeronsh/zgx) (native Rust + hot-reloading Luau UI) and auto-updates in place.

## Headless (CLI)

Run agents on a server or VPS without a display. Unpack the Linux release tarball, run its `install.sh` (installs to `~/.zeron/app`), and use the bundled `zeron` CLI:

```bash
zeron headless    # run the engine without a window
zeron status      # check workspace and engine status
zeron update      # update to the latest release
```

To keep it running across reboots (Linux systemd / macOS launchd):

```bash
zeron daemon install
zeron daemon start|stop|restart|status
```

## Working across machines

Start an agent on one machine and drive it from another by pairing them directly:

- **Desktop:** open **Settings → Devices** to get a pairing string (or approve a peer on your tailnet).
- **Mobile:** choose **Connect to a computer** and paste it.

Connections are peer-to-peer with a pinned device certificate and bearer token. Unpairing removes the link and local copy while leaving the host intact.

## Fork, sponsors & license

Crosspond is a fork of [Zeron](https://github.com/zeronsh/zeron) (MIT, © 2026 Wing), developed at [crcrworks/crosspond](https://github.com/crcrworks/crosspond).

Thanks to [The Context Company](https://www.thecontextcompany.com/) for sponsoring Zeron. You can support upstream Zeron on [GitHub Sponsors](https://github.com/sponsors/zeronsh).

Licensed under the [MIT License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for upstream copyright and third-party attributions.

---

[Architecture](ARCHITECTURE.md) · [Build guide](docs/BUILD.md) · [Edge & accounts](docs/EDGE-AND-ACCOUNTS.md) · [Contributing](CONTRIBUTORS.md) · [zgx UI](apps/zgx/README.md)
