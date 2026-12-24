# Crosspond

Control your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) locally, and pair the machines you already trust to work across them.

Crosspond is a **fork of [Zeron](https://github.com/zeronsh/zeron)** (MIT, © 2026 Wing), developed
in the open at [crcrworks/crosspond](https://github.com/crcrworks/crosspond). The engine, the
desktop shell and the mobile clients are Zeron's, renamed where a person sees them; the
hosted edge and the release feed stay upstream's. Crosspond has no accounts: a machine
opens its own workspace, and another machine is reached by pairing with it (ADR 0083).
How the fork treats all of that is written down in
[docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md) (decision: [ADR 0003](docs/adr/0003-keep-edge-and-accounts-optional.md), reversed for Auth by [ADR 0083](docs/adr/0083-there-is-no-account.md)).

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond desktop app](docs/media/readme/app-screenshot.jpg)

## Desktop app

Download the latest release for your platform from [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`, then run its `install.sh`

No account or network connection is needed; sessions stay on your device. The desktop app is built on [zgx](https://zgx.zeron.sh) (native Rust with a hot-reloading Luau UI supporting plugins, templates, and themes) and updates itself.

## Headless (CLI)

For servers and other machines without a display, such as a VPS that keeps agents running after you close your laptop. Linux only:

```bash
curl -fsSL https://zeron.sh/install.sh | sh
zeron status
```

The installer starts the engine as a background service that survives reboots.

```bash
zeron status      # local/synced mode and engine status
zeron update      # update to the latest release
zeron daemon start|stop|restart|status
```

## Working across machines

Start an agent on one machine and follow or drive it from another by pairing
them: **Settings → Devices** on the desktop prints a pairing string (or the
other machine shows up on your tailnet, approved once at the host), and
**Connect to a computer** on a phone takes it. The link is that machine's own
certificate, pinned at pairing, and its own bearer — there is no account and
no server in between, so pair only machines you trust. Unpairing forgets the
link and this device's copy of that workspace; the host keeps its own data.

## Sponsors

Thank you to [The Context Company](https://www.thecontextcompany.com/) for sponsoring Zeron, which Crosspond is built on. You can help fund upstream Zeron's development by [becoming a sponsor on GitHub](https://github.com/sponsors/zeronsh).

---

Developing or curious how it works? Read [ARCHITECTURE.md](ARCHITECTURE.md), [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md), [CONTRIBUTORS.md](CONTRIBUTORS.md) and [apps/zgx/README.md](apps/zgx/README.md).

Licensed under the [MIT License](LICENSE). Crosspond keeps Zeron's MIT copyright notice, and the
attribution of everything Zeron itself bundles, in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
