# Zeron

在本地管理你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx），也可以打开多设备同步。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Zeron 桌面应用](docs/media/readme/app-screenshot.jpg)

## 桌面应用

从 [GitHub Releases](https://github.com/zeronsh/zeron/releases/latest) 下载对应平台的最新版本：

- **macOS**（Apple 芯片，macOS 13+）— `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`，解压后运行里面的 `install.sh`

不用账号，也不用联网，会话就存在这台设备上。桌面应用基于 [zgx](https://zgx.zeron.sh) 构建（原生 Rust 与支持热重载的 Luau 界面，支持插件、模板和主题），并会自动更新。

## 无界面运行（CLI）

适用于服务器等没有显示器的机器，比如在你合上笔记本之后继续跑 agent 的 VPS。仅支持 Linux：

```bash
curl -fsSL https://zeron.sh/install.sh | sh
zeron status
```

安装脚本会把引擎作为后台服务拉起来，重启之后也会自己回来。

```bash
zeron status      # 查看本地/同步模式和引擎状态
zeron update      # 更新到最新版本
zeron daemon start|stop|restart|status
```

## 在多台机器上工作

在一台机器上启动的 agent，可以从另一台机器接着看、接着操作——把两台机器配对即可。桌面端的 **设置 → Devices** 会显示配对字符串（在同一 tailnet 上也可以直接在主机端批准），手机端的 **Connect to a computer** 接收它。连接用的是那台机器自己的证书（配对时固定）和它自己的 bearer，既没有账号，也没有中间服务器；只配对信任的机器。解除配对会忘掉这条链路和本机上的副本，主机上的数据仍归主机所有。

## 赞助

感谢 [The Context Company](https://www.thecontextcompany.com/) 对 Zeron 的赞助。你也可以[通过 GitHub 成为赞助者](https://github.com/sponsors/zeronsh)，资助 Zeron 的开发。

---

想参与开发，或者好奇它怎么跑起来的？[Ask DeepWiki](https://deepwiki.com/zeronsh/zeron)，阅读 [ARCHITECTURE.md](ARCHITECTURE.md)，或查看 [CONTRIBUTORS.md](CONTRIBUTORS.md) 和 [apps/zgx/README.md](apps/zgx/README.md)。

采用 [MIT License](LICENSE)。
