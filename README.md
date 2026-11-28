# Crosspond

Control your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) locally by default, with optional multi-device sync.

Crosspond is a **fork of [Zeron](https://github.com/zeronsh/zeron)** (MIT, © 2026 Wing), developed
in the open at [crcrworks/crosspond](https://github.com/crcrworks/crosspond). The engine, the
desktop shell and the mobile clients are Zeron's, renamed where a person sees them; the
hosted edge, the WorkOS account machinery and the release feed stay upstream's, and the
MVP is local-only. How the fork treats all of that is written down in
[docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md) (decision: [ADR 0003](docs/adr/0003-keep-edge-and-accounts-optional.md)).

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond desktop app](docs/media/readme/app-screenshot.jpg)

## Desktop app

Download the latest release for your platform from [GitHub Releases](https://github.com/zeronsh/zeron/releases/latest):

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

## Multi-device sync (optional)

Sign in to start an agent on one device and follow or drive it from another:

```bash
zeron daemon stop
zeron login        # or: zeron logout to return to local-only
zeron daemon start
```

Devices signed in to the same account can read and write each other's workspace files, so only sign in devices you trust. Existing local sessions are never uploaded.

## Sponsors

Thank you to [The Context Company](https://www.thecontextcompany.com/) for sponsoring Zeron, which Crosspond is built on. You can help fund upstream Zeron's development by [becoming a sponsor on GitHub](https://github.com/sponsors/zeronsh).

---

Developing or curious how it works? Read [ARCHITECTURE.md](ARCHITECTURE.md), [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md), [CONTRIBUTORS.md](CONTRIBUTORS.md) and [apps/zgx/README.md](apps/zgx/README.md).

Licensed under the [MIT License](LICENSE). Crosspond keeps Zeron's MIT copyright notice, and the
attribution of everything Zeron itself bundles, in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
