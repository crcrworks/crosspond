# Crosspond

**Bots for Engineers —— 为工程师打造的 Bot 界面。** 在本地驱动你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx），并把已经信任的机器配对起来跨设备协作。

通用 Bot 把工作藏在聊天气泡背后。Crosspond 是为工程工作打造的 Bot 界面：**Thinking** 保持可见，任务并行执行，每个任务都能挑选合适的 agent、模型和推理强度，每个对话都保留各自可以查看和整理的上下文。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond 桌面应用](docs/media/readme/app-screenshot.jpg)

## 工程师为什么使用 Crosspond

- **Thinking 看得见。** Agent 的推理会作为独立的一行，和工具一起显示在回复的活动分组里——流式输出时随写随看，结束后可以折叠——你能读懂它为什么这么做，而不只是看到最终答案。
- **并行推进，而不是排一条队。** 默认界面最多可把 6 个聊天并排放在分栏里。Agent 一次调用最多可启动 32 个独立的侧聊，并在它们完成时逐个收取结果；委派的子线程可以在其他 provider 或已配对的设备上后台继续工作；工作流阶段可以 fan-out 到彼此独立的上下文。参见 [docs/mcp.md](docs/mcp.md#parallel-side-chats)、[docs/delegation.md](docs/delegation.md) 和 [apps/zgx/docs/templates.md](apps/zgx/docs/templates.md)。
- **每个任务用合适的模型。** 每个聊天都能在输入框里选择自己的 agent、模型、推理强度和模型选项；聊天的不同轮次之间可以切换 provider，并带上最近的对话。Bot、subbot 和预设都可以固定自己的模型，工作流阶段也可以使用专门的判定模型。参见 [docs/mcp.md](docs/mcp.md#switching-a-chats-provider)。
- **上下文分开，也整理得好。** 每个聊天、侧聊和委派子线程都有各自独立的会话记录和上下文窗口。每个输入框下方的上下文圆环显示实测 token 数与剩余容量（75% 变琥珀色，90% 变红色）；待办列表、折叠的 Thinking 与工具调用、受支持 provider 的原生 `/compact`，以及排队/引导消息，让长时间的工作保持有序。参见 [docs/context-usage.md](docs/context-usage.md)、[docs/harness-skill-completion.md](docs/harness-skill-completion.md) 和 [docs/reference/message-queue.md](docs/reference/message-queue.md)。

## 桌面应用

从 [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest) 下载对应平台的最新 Crosspond 版本：

- **macOS**（Apple 芯片，macOS 13+）— `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`（同时提供便携 `.zip`）
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`（`x86_64` 或 `aarch64`），解压后运行里面的 `install.sh`

不用账号，也不用联网，会话就存在这台设备上。桌面应用基于 [zgx](https://github.com/zeronsh/zgx) 构建（原生 Rust 与支持热重载的 Luau 界面，支持插件、模板和主题），并会自动更新。

## 无界面运行（CLI）

适用于服务器等没有显示器的机器，比如在你合上笔记本之后继续跑 agent 的 VPS。发行版支持 Linux：解压上面的 Linux tarball，运行其中的 `install.sh`，然后使用随附的 `zeron` CLI：

```bash
zeron headless    # 无窗口运行引擎
zeron status      # 查看工作区模式和引擎状态
zeron update      # 更新到最新版本
```

tarball 里的 `install.sh` 会把 Crosspond 安装到 `~/.zeron/app`。在 Linux（systemd user 单元）和 macOS（launchd）上，`zeron daemon install` 会把无界面引擎注册为重启后仍然存在的后台服务，`zeron daemon start|stop|restart|status` 用来管理它。

## 在多台机器上工作

在一台机器上启动的 agent，可以从另一台机器接着看、接着操作——把两台机器配对即可。桌面端的 **设置 → Devices** 会显示配对字符串（在同一 tailnet 上也可以直接在主机端批准），手机端的 **Connect to a computer** 接收它。连接用的是那台机器自己的证书（配对时固定）和它自己的 bearer，既没有账号，也没有中间服务器；只配对信任的机器。解除配对会忘掉这条链路和本机上的副本，主机上的数据仍归主机所有。

## 分支、赞助与许可

Crosspond 是 [Zeron](https://github.com/zeronsh/zeron)（MIT，© 2026 Wing）的 **fork**，在 [crcrworks/crosspond](https://github.com/crcrworks/crosspond) 公开开发。引擎、桌面 shell 和移动客户端都来自 Zeron，只在用户可见的地方改名；Crosspond 没有账号：每台机器打开自己的工作区，另一台机器通过配对接入（ADR 0083）。这个 fork 如何对待托管 edge 与账号，写在 [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md) 里。

感谢 [The Context Company](https://www.thecontextcompany.com/) 赞助 Crosspond 所基于的 Zeron。你也可以[通过 GitHub 成为赞助者](https://github.com/sponsors/zeronsh)，资助上游 Zeron 的开发。

---

想参与开发，或者好奇它怎么跑起来的？阅读 [ARCHITECTURE.md](ARCHITECTURE.md)、[docs/BUILD.md](docs/BUILD.md)、[docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md)、[CONTRIBUTORS.md](CONTRIBUTORS.md) 和 [apps/zgx/README.md](apps/zgx/README.md)。

采用 [MIT License](LICENSE)。Crosspond 在 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 中保留了 Zeron 的 MIT 版权声明，以及 Zeron 自身捆绑内容的归属声明。
