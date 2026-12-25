# Crosspond

**Bots for Engineers。** コーディングエージェント（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx）をローカルで動かし、信頼できるマシン同士をペアリングして横断的に使えます。アカウントも仲介サーバーも不要です。

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | 日本語 | [Español](README.es.md)*

![Crosspond デスクトップアプリ](docs/media/readme/app-screenshot.jpg)

## エンジニアが Crosspond を選ぶ理由

- **Thinking が見える。** 推論はツール呼び出しと並んでストリーミング表示され、後から折りたたむこともできます。最終回答だけでなく、判断の過程まで追えます。
- **最初から並列実行。** 分割ペインで複数のチャットを並べ、サイドチャットをまとめて起動し、別プロバイダーやペアリング済みマシンへ子スレッドを委譲できます。ワークフローのステージも並列に展開できます。
- **用途ごとのモデル使い分け。** チャット単位でエージェント、モデル、推論の強さを選び、ターンの合間にプロバイダーを切り替えられます。Bot やプリセットごとのモデル固定や、ワークフローの判定専用モデルにも対応しています。
- **コンテキストを分けて整理。** チャット、サイドチャット、委譲スレッドはそれぞれ独立したコンテキストを持ちます。コンテキストリング、アクティビティの折りたたみ、TODO リスト、`/compact`、メッセージキューで長い作業もすっきり保てます。

## デスクトップアプリ

[GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest) から最新版をダウンロードできます。

- **macOS**（Apple Silicon、macOS 13 以降）：`zeron-<version>-macos-arm64.dmg`
- **Windows**：`zeron-<version>-windows-x86_64-setup.exe`（ポータブル `.zip` もあり）
- **Linux**：`zeron-<version>-linux-<arch>.tar.gz`（`x86_64` / `aarch64`）を展開し、`install.sh` を実行

セッションはお使いのデバイスに保存されます。ネイティブ Rust とホットリロード対応 Luau UI の [zgx](https://github.com/zeronsh/zgx) で構築されており、アプリ内で自動アップデートされます。

## ヘッドレス実行（CLI）

ディスプレイのないサーバーや VPS でもエージェントを動かせます。Linux 向け tarball を展開して `install.sh` を実行すると `~/.zeron/app` にインストールされ、同梱の `zeron` CLI が使えます。

```bash
zeron headless    # ウィンドウなしでエンジンを起動
zeron status      # ワークスペースとエンジンの状態を確認
zeron update      # 最新版にアップデート
```

再起動後も自動起動させたい場合は（Linux systemd / macOS launchd）:

```bash
zeron daemon install
zeron daemon start|stop|restart|status
```

## 複数マシンで作業する

マシン同士を直接ペアリングすれば、別の端末からエージェントを確認したり操作したりできます。

- **デスクトップ**：**設定 → Devices** でペアリング文字列を表示（tailnet 上の端末は承認するだけでも接続可能）
- **モバイル**：**Connect to a computer** を選んで貼り付け

接続はピン留めした端末証明書と bearer トークンを使う直接通信です。ペアリングを解除すると、この端末のリンクとコピーだけが消え、ホスト側のデータは残ります。

## フォーク・スポンサー・ライセンス

Crosspond は [Zeron](https://github.com/zeronsh/zeron)（MIT、© 2026 Wing）のフォークで、[crcrworks/crosspond](https://github.com/crcrworks/crosspond) で開発されています。

Zeron をスポンサーしてくださっている [The Context Company](https://www.thecontextcompany.com/) に感謝します。上流の Zeron は [GitHub Sponsors](https://github.com/sponsors/zeronsh) で支援できます。

[MIT License](LICENSE) のもとで公開されています。上流の著作権表示とサードパーティの帰属表示は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) に記載しています。

---

[アーキテクチャ](ARCHITECTURE.md) · [ビルドガイド](docs/BUILD.md) · [Edge とアカウント](docs/EDGE-AND-ACCOUNTS.md) · [コントリビューション](CONTRIBUTORS.md) · [zgx UI](apps/zgx/README.md)
