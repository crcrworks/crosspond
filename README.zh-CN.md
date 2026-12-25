# Crosspond

**Bots for Engineers。** 在本地运行你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx），并配对信任的机器跨设备协作。无需账号，也没有中间服务器。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond 桌面应用](docs/media/readme/app-screenshot.jpg)

## 工程师为什么选择 Crosspond

- **Thinking 看得见。** 推理过程会与工具调用一起流式显示，结束后可折叠起来，让你不只看到最终答案，还能看懂它为什么这么做。
- **原生并行。** 在分栏中并排运行多个聊天，批量启动独立侧聊，将后台线程委派给其他 provider 或已配对设备，并并行展开工作流阶段。
- **每个任务用对模型。** 按聊天选择 agent、模型与推理强度。轮次间可切换 provider，Bot 和预设可固定模型，工作流步骤也可交给专门的判定模型。
- **上下文拆分有序。** 每个聊天、侧聊和委派线程都拥有独立的上下文窗口。实时上下文圆环、可折叠活动、待办列表、`/compact` 和消息排队让长任务始终井井有条。

## 桌面应用

从 [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest) 下载最新版本：

- **macOS**（Apple 芯片，macOS 13+）— `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`（也提供便携 `.zip`）
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`（`x86_64` / `aarch64`），解压后运行 `install.sh`

所有会话都保存在本机。基于 [zgx](https://github.com/zeronsh/zgx)（原生 Rust 与支持热重载的 Luau 界面）构建，支持应用内自动更新。

## 无界面运行（CLI）

在没有显示器的服务器或 VPS 上运行 agent。解压 Linux 发行包并运行 `install.sh`（安装到 `~/.zeron/app`），然后使用随附的 `zeron` CLI：

```bash
zeron headless    # 无窗口运行引擎
zeron status      # 查看工作区和引擎状态
zeron update      # 更新到最新版本
```

如需开机自启（Linux systemd / macOS launchd）：

```bash
zeron daemon install
zeron daemon start|stop|restart|status
```

## 在多台机器上工作

直接配对两台机器，即可从另一台设备查看和驱动 agent：

- **桌面端**：打开 **设置 → Devices** 获取配对字符串（也可在 tailnet 中直接批准）。
- **移动端**：选择 **Connect to a computer** 并粘贴。

连接采用点对点方式，使用固定设备证书与 bearer token。解除配对只会移除本机的链路和副本，主机数据不受影响。

## 分支、赞助与许可

Crosspond 是 [Zeron](https://github.com/zeronsh/zeron)（MIT，© 2026 Wing）的分支，在 [crcrworks/crosspond](https://github.com/crcrworks/crosspond) 持续开发。

感谢 [The Context Company](https://www.thecontextcompany.com/) 赞助 Zeron。你也可以在 [GitHub Sponsors](https://github.com/sponsors/zeronsh) 上支持上游 Zeron。

采用 [MIT License](LICENSE)。上游版权声明及第三方归属见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

---

[架构](ARCHITECTURE.md) · [构建指南](docs/BUILD.md) · [Edge 与账号](docs/EDGE-AND-ACCOUNTS.md) · [参与贡献](CONTRIBUTORS.md) · [zgx UI](apps/zgx/README.md)
