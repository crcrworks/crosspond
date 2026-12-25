# Crosspond

**Bots for Engineers — エンジニアのための Bot インターフェース。** コーディングエージェント（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx）をローカルで動かし、信頼できるマシン同士をペアリングして横断的に使えます。

一般的な Bot は作業をチャットの吹き出しの裏に隠します。Crosspond はエンジニアリングのための Bot インターフェースです。**Thinking** は見えるままにされ、タスクは並列に走り、用途ごとにエージェント・モデル・推論の強さを選べ、会話ごとに独立したコンテキストを確認しながら整理できます。

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | 日本語 | [Español](README.es.md)*

![Crosspond デスクトップアプリ](docs/media/readme/app-screenshot.jpg)

## エンジニアが Crosspond を使う理由

- **Thinking が見える。** エージェントの推論は、返信のアクティビティグループの中でツールの隣に独立した行として表示されます。ストリーミング中は書かれた分から見え、後から折りたたむこともできます。最終回答だけでなく、なぜそうしたのかを読めます。
- **1 本のキューではなく、並列に進む。** デフォルトの画面では最大 6 つのチャットを分割ペインで並べて表示できます。エージェントは 1 回の呼び出しで最大 32 本の独立したサイドチャットを起動して、終わったものから結果を受け取れます。子スレッドへの委譲は、別のプロバイダーやペアリング済みのデバイス上でバックグラウンドのまま進み、ワークフローのステージは独立したコンテキストへファンアウトできます。詳しくは [docs/mcp.md](docs/mcp.md#parallel-side-chats)、[docs/delegation.md](docs/delegation.md)、[apps/zgx/docs/templates.md](apps/zgx/docs/templates.md) を参照してください。
- **用途ごとにモデルを選ぶ。** チャットごとに、コンポーザーでエージェント、モデル、推論の強さ、モデル固有のオプションを選べます。ターンの合間にプロバイダーを切り替えても、直近の会話は引き継がれます。Bot・サブボット・プリセットはそれぞれのモデルを固定でき、ワークフローのステージには判定専用のモデルを使えます。詳しくは [docs/mcp.md](docs/mcp.md#switching-a-chats-provider) を参照してください。
- **コンテキストは分割して、整理する。** 各チャット、サイドチャット、委譲された子スレッドは、それぞれ独立したトランスクリプトとコンテキストウィンドウを持ちます。各コンポーザーの下のコンテキストリングが計測済みトークン数と残り容量を示し（75% でアンバー、90% で赤）、TODO リスト、折りたたまれた Thinking とツール呼び出し、対応しているプロバイダーの標準 `/compact`、キューイング／ステアリングが長い作業を整理します。詳しくは [docs/context-usage.md](docs/context-usage.md)、[docs/harness-skill-completion.md](docs/harness-skill-completion.md)、[docs/reference/message-queue.md](docs/reference/message-queue.md) を参照してください。

## デスクトップアプリ

[GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest) から、お使いのプラットフォーム向けの最新 Crosspond リリースをダウンロードしてください。

- **macOS**（Apple Silicon、macOS 13 以降）— `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`（ポータブルな `.zip` も配布されています）
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`（`x86_64` または `aarch64`）を展開し、中の `install.sh` を実行

アカウントもネットワーク接続も不要で、セッションはお使いのデバイスに保存されます。デスクトップアプリは [zgx](https://github.com/zeronsh/zgx)（プラグイン・テンプレート・テーマに対応したネイティブ Rust ＋ ホットリロード対応 Luau UI）で構築されており、自動でアップデートされます。

## ヘッドレス実行（CLI）

サーバーなど、ディスプレイのないマシン向けです。たとえば、ノートパソコンを閉じたあともエージェントを動かし続ける VPS に使えます。リリースでサポートしているのは Linux です。上の Linux 向け tarball を展開して `install.sh` を実行し、同梱の `zeron` CLI を使います。

```bash
zeron headless    # ウィンドウなしでエンジンを起動
zeron status      # ワークスペースのモードとエンジンの状態を確認
zeron update      # 最新リリースにアップデート
```

tarball の `install.sh` は Crosspond を `~/.zeron/app` にインストールします。Linux（systemd の user ユニット）と macOS（launchd）では、`zeron daemon install` がヘッドレスエンジンを再起動後も残るバックグラウンドサービスとして登録し、`zeron daemon start|stop|restart|status` で管理できます。

## 複数のマシンで作業する

あるマシンで起動したエージェントを、別のマシンから確認したり操作したりするには、2 台をペアリングします。デスクトップの **設定 → Devices** がペアリング文字列を表示し（tailnet 上ならホスト側で 1 回承認するだけでも見つかります）、スマートフォンの **Connect to a computer** がそれを受け取ります。接続はそのマシン自身の証明書（ペアリング時にピン留め）と、そのマシン専用の bearer で、アカウントも間のサーバーもありません。信頼できるマシンだけをペアリングしてください。ペアリングを解除すると、そのリンクとこのデバイス側のコピーが消えます（ホストのデータはホストのものです）。

## フォーク・スポンサー・ライセンス

Crosspond は [Zeron](https://github.com/zeronsh/zeron)（MIT、© 2026 Wing）の **フォーク** で、[crcrworks/crosspond](https://github.com/crcrworks/crosspond) でオープンに開発されています。エンジン、デスクトップシェル、モバイルクライアントは Zeron のもので、人が見る名前を Crosspond に改名しています。Crosspond にはアカウントがありません。マシンは自分のワークスペースを開き、別のマシンとはペアリングでつながります（ADR 0083）。ホストされた edge とアカウントをフォークがどう扱うかは [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md) に書かれています。

Crosspond が土台にしている Zeron をスポンサーしてくださっている [The Context Company](https://www.thecontextcompany.com/) に感謝します。[GitHub でスポンサーになって](https://github.com/sponsors/zeronsh)、上流の Zeron の開発を支援することもできます。

---

開発に参加したい方や仕組みが気になる方は、[ARCHITECTURE.md](ARCHITECTURE.md)、[docs/BUILD.md](docs/BUILD.md)、[docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md)、[CONTRIBUTORS.md](CONTRIBUTORS.md)、[apps/zgx/README.md](apps/zgx/README.md) をご覧ください。

[MIT License](LICENSE) のもとで公開されています。Crosspond は Zeron の MIT 著作権表示と、Zeron が同梱するものの帰属表示を [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) に維持しています。
