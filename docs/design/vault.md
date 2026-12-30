# Crosspond 共通 Vault 仕様

Status: spec（実装前）
Scope: ローカル版 Crosspond と Cloud runner に共通する、秘密の保管、参照、権限、確認、redaction の設計
Non-goal: 本体実装、デバイス間の秘密同期、既存 Cloud vault の再設計

## 0. 結論

Crosspond の共通 Vault は、物理的に 1 つの保存先を作る構想ではない。
ローカルでは engine プロセス内の Local Vault、Cloud では既存の `zeron-vault` Worker をバックエンドにし、呼び出し側には `SecretRecord`、`Connection`、`Grant` という同じ契約を見せる。
秘密そのものは Loro ドキュメント、リレー、チャット履歴、run journal の同期対象にしない。

既定の参照方法は、秘密を呼び出し側に渡さず、信頼された engine またはホストが代わりに使う host-proxy とする。
例外は次の 3 つに限る。

- モデル CLI が自分で読む必要がある API キーやログインを、engine がそのプロセスのためだけにファイルまたは環境変数へ注入する runtime injection。
- インラインブラウザのログインで、本人の承認後に engine からアプリへ一度だけ秘密を渡し、ページの対象フィールドへ埋める one-shot autofill。
- 本人が設定画面で明示的に値を確認またはコピーする reveal。

エージェントとプラグインには、Vault の値を読む汎用 API を与えない。
プラグイン、リモート MCP、将来の Mail、Google、Apple の連携は、型付きのホスト操作を通じてのみ Vault を使う。

既存の `zeron-vault` が持つ暗号化、世代番号付き AAD、デバイス鍵署名 grant、refresh の単一実行、kill switch はそのまま活かす。
ローカルには同じ考え方の Local Vault を追加し、現在 0600 の JSON に平文で置かれているローカル MCP のヘッダーと OAuth token、および API キーの保存先を Vault に移す。
既存のパターン redaction に加えて、実際に復号または発行した既知の秘密値を engine 内で登録し、ストリーミングを含む出力境界で伏せる仕組みを追加する。

## 1. 現状と参照した設計

### 1.1 Crosspond がすでに持っているもの

Cloud 向けの credential vault はすでに存在する。
`edge/vault/src/vault.ts` と `edge/vault/src/connections.ts`、設計文書 `docs/design/cloud-device.md` の "Credential vault" がそれにあたる。

`zeron-vault` は公開 HTTP 面を持たず、main Worker からの service binding だけで呼ばれる。
呼び出し元の検証済み identity を受け取り、`VaultDevices`、`VaultAccount`、`VaultConnections` の Durable Object ごとに状態を持つ。
プロバイダー credential は `VAULT_KEK` 配下の AES-256-GCM で暗号化され、AAD は `{userId}|{provider}|{generation}` である。
接続設定は別の DO に置かれ、ヘッダー値、OAuth の access token、refresh token、client secret を `conn|${userId}|${id}|${generation}` の AAD で暗号化する。
どちらもビューと grant に秘密を含めず、grant は短命の access token またはヘッダーだけを返し、refresh token と client secret は返さない。
OAuth の更新は接続 ID ごとに single-flight で、新しい世代と暗号文を確定してから grant を返す。
デバイスは Ed25519 の鍵で grant 要求に署名し、未登録、失効済み、対象外デバイス、停止中ユーザーを拒否する。
グローバル、ユーザー単位、デバイス単位の kill switch があり、revoke と disconnect は停止中でも実行できる。

MCP には、Vault の接続を engine のループバック gateway に解決する経路がすでにある。
`crates/engine/src/mcp_servers/mod.rs` と `gateway.rs` では、リモート MCP の上流認証ヘッダーを engine の gateway が付け、エージェントの harness にはループバック gateway の bearer だけを渡す。
`VaultConnectionMaterial` と `VaultConnectionGrant` の `Debug` は秘密を出さないよう実装されている。
ローカル MCP の `local_store.rs` は、ヘッダー、OAuth token、client secret を `0600` の `mcp-servers.json` にそのまま保存している。
ローカルから `zeron-vault` を使うのは Synced または Development の profile に限られ、Local profile は Vault を使わない。

エージェントのログインは `crates/engine/src/agent_accounts.rs` が CLI ごとの置き場所へ保存する。
macOS では Keychain を使うが、Cloud では Keychain を無効にして `credentials.rs` が Vault grant から管理ファイルを作る。
Codex と Claude Code では refresh token を空にし、Vault を唯一の refresher にする。
`RunRequest::env` は serde で skip され、session doc、journal、wire に残らない。
CLI の credential blob には `mcpOAuth`、`mcpOAuthClientConfig` という sibling key があり、書き換え時に保持される。
旧 `pluginSecrets` は `agent_accounts` の読み書き境界で Local Vault のプラグイン所有接続へ移行し、live blob と保存スロットから除去する。

プラグインは manifest の権限、デバイスごとの同意、専用の同意ウィンドウを持つ。
`crates/engine/src/plugins/manifest.rs` の `KNOWN_PERMISSIONS` に権限が列挙され、`apps/zgx/src/plugins/consent.rs` と `apps/zgx/ui/consent.luau` が、プラグインやテンプレートのない専用ウィンドウで承認を取る。
プラグインのエージェント向け操作は、engine が `Sink::grants` で権限を判定し、ウィンドウや service の自己申告を信用しない。
`plugins/agents.rs` は、アカウントの確認や切り替えを許しても、token、ログインフロー、ログインの新規作成は Settings に残すと明記している。
GitHub プラグインはホストプロキシの既存例で、プラグインに token を渡さず、Crosspond のサインインを使ってホストが問い合わせる。

ブラウザは `crates/browser/src/door.rs` のループバック door で engine とアプリをつなぐ。
door は `127.0.0.1:0` にだけ開き、port と bearer を `{data_dir}/browser-host.json` に置く。
呼び出しの所有者はエージェントの引数ではなく、engine が transport から決める。
`docs/design/bot-browser.md` の保証により、password、payment、one-time code、confirmation の sensitive ノードは人のものとして扱われ、エージェントは読み取れず、`fill` と `click` を拒否される。
人が引き取ったタブは解放されるまでボットの操作を拒否する。

タグ付けされた redaction は `crates/proto/src/redact.rs`、`crates/doc/src/parts.rs`、`crates/harness/src/lib.rs` にある。
コマンドの出力末尾と全体読み出しは、cut の前にパターン redaction を通し、秘密を出して当然のコマンドは `SECRET_OUTPUT_WITHHELD` に置き換える。
Authorization、Bearer、JWT、vendor key、URL の query と userinfo、秘密ラベル付きの値、PEM、長い base64 や hex を置換する。
一方で、既知の秘密値そのものを登録して、パターンに合わない値も伏せる仕組みはまだない。

### 1.2 OpenBot と他ハーネスの設計から取り込むもの

OpenBot の実装を確認し、Crosspond にそのまま写すのではなく、機構ごとに取捨選択した。

| 参照元 | 参照した機構 | Crosspond への反映 |
| --- | --- | --- |
| OpenBot `src/main/secret-storage-cipher.ts` | AES-256-GCM、OS の `safeStorage` を優先し、使えない環境では 32 バイト鍵ファイルを原子的に作る。鍵ファイルは magic、鍵、IV、tag を持ち、link、fsync、chmod で作る。 | Local Vault の保存形式と鍵プロバイダーに採用する。OS の安全な保管を優先し、利用できない場合だけ 0600 の鍵ファイルへ落とし、UI でその状態を示す。 |
| OpenBot `packages/contracts/src/ipc-browser-secret.ts` と browser 設計 | ブラウザへの秘密受け渡しを通常の tool 引数やプロンプト回答に乗せず、専用の typed IPC と capability で扱う。origin は HTTPS の完全一致で、要求はメタデータだけ、応答は一度だけ。 | ブラウザログインを専用の door メッセージとホスト専用 RPC にする。エージェントは要求だけを出し、値は受け取らない。 |
| OpenBot `src/backend/mcp-redaction.ts` | モデルへ出るテキストから既知の secret 値を伏せ、最長値分を holdBack してチャンク境界の漏れを防ぐ。 | `zeron-proto::redact` のパターン redaction の前段に、engine 内の既知秘密値レジストリとストリーミング holdback を追加する。 |
| OpenBot の Vault 接続と 1Password connector | service account token をホスト側に保管し、接続中の間だけホストが代理で操作する。エージェントに token を渡さない。 | host-proxy を既定の参照方法にする。既存の `VaultConnections` と GitHub プラグインの方式を一般化する。 |
| OpenBot email 設計 | 送信などの不可逆操作を二相にし、エージェントには draft ID だけを返し、送信前に本人の確認 UI を出す。 | Mail と Google、Apple の外部作用操作に、payload に結び付いた一度限りの確認を必須にする。 |
| Crosspond の Antigravity proxy と Cloud credential broker | token をプロセスへ直接渡さずループバック proxy で注入する例と、Vault を唯一の refresher にして refresh token を空にした管理ファイルを作る例がある。 | ローカルでも host-proxy を優先し、CLI が直接読む必要がある場合だけ短命 grant を管理ファイルまたは子プロセスへ渡す。refresh token は Vault に残す。 |
| Claude Code、Codex などのネイティブ credential store | OS Keychain や認証ファイルを使う CLI が多く、refresh を CLI 自身が行うものとホストが行うものが混在する。 | 既存の `agent_accounts` を無理に置き換えず、段階 3 でプロバイダーごとに所有者を 1 つに決める。Vault と CLI の両方が refresh を持つ状態を作らない。 |

次の設計は採用しない。

- 秘密値をチャット、tool 引数、プロンプト、モデル文脈へ載せる。
- エージェントやプラグインに汎用の Vault 読み出し tool を渡す。
- プラグインへ任意 URL と任意ヘッダーを渡す `fetchWithSecret` 型の API を渡す。
- 秘密を Loro ドキュメントやリレーで同期する。
- refresh token をデバイスや harness の grant に含める。
- 環境変数をすべての注入経路の既定にする。子プロセスが継承し、コマンド出力に現れやすいためである。

## 2. 信頼境界と主体

Vault は engine プロセス内のサービスとして動く。
ローカルでは engine が Local Vault を持ち、Cloud では runner が `zeron-vault` から grant を取る。
アプリのメインウィンドウと同意ウィンドウは本人の意思を確認する信頼された UI であり、ブラウザのページ内容は信頼しない。
エージェントの harness、MCP サーバー、プラグインの VM と service は、それぞれ必要な範囲の能力だけを持つ主体として扱う。

| 主体 | 信頼の前提 | Vault に対してできること |
| --- | --- | --- |
| 本人 | 設定画面と同意ウィンドウを操作する | 接続、権限付与、取り消し、削除、reveal を明示確認のうえで行う。 |
| アプリのメインウィンドウと同意ウィンドウ | engine の IPC と同意画面のコードは信頼する | 本人の操作を engine に届ける。プラグインやページの文言で承認を代行させない。 |
| engine と Vault サービス | 秘密を復号し grant を発行する唯一の場所 | メタデータ管理、暗号化、grant、refresh、redaction、監査を行う。 |
| ブラウザのページ | 任意の web コンテンツ | Vault の API を持たない。承認済みの fill で対象フィールドに値を受け取るだけ。 |
| エージェントの harness とその tool | モデルの出力で動くが、インストール済みのコードとしてはローカル権限を持つ | Vault の参照を管理できない。設定済みの注入を受ける。汎用の読み出し tool は持たない。 |
| リモート MCP と gateway | gateway は engine の信頼されたコード、上流サーバーは外部 | gateway だけが上流 credential を使う。harness はループバック token だけを持つ。 |
| ローカル stdio MCP | インストールされたプロセス | 起動時に渡された環境変数や管理ファイルの秘密を読める。その事実を同意画面に示す。 |
| プラグインの UI、script、service | サンドボックス内だが、manifest と本人の許可で能力を得る | 型付きホスト操作だけを使う。秘密値、refresh token、grant ヘッダーは受け取らない。 |
| `zeron-vault` と Cloud runner | Cloud の信頼境界。既存のデバイス鍵と署名 grant を使う | 認可されたデバイスだけが短命 grant を取る。refresh は Vault だけが行う。 |
| リレー、Loro ドキュメント、同期先 | 秘密を運ばない | 秘密値も、復号可能な grant も流さない。 |

同じ OS ユーザーで動く悪意あるプロセスは、ローカルの鍵ファイルや engine のメモリを読める。
OS の安全な保管はディスクやバックアップからの保護を強めるが、同じユーザー権限のマルウェアに対する完全な防御ではない。
この境界は仕様に明記し、UI でも「Vault に保存した秘密は、この端末の Crosspond と、許可した連携先が使える」と説明する。

## 3. データモデルと保存

### 3.1 論理モデル

**SecretRecord** は秘密の材料そのものを持つ。
`id`、`kind`、`provider`、`label`、非秘密の識別情報、暗号化された `material`、単調増加する `generation`、状態、作成日時、更新日時を持つ。
`kind` は少なくとも `api_key`、`oauth_bundle`、`password`、`totp`、`app_password`、`headers` を扱う。
`oauth_bundle` は access token、refresh token、client ID、client secret、token endpoint、期限、scope を持つ。
API キーのフィンガープリントやアカウントのメールアドレスはメタデータに置けるが、秘密値はメタデータに置かない。

**Connection** は「どのサービスに、どの認証で、何を許すか」を表す。
`id`、`kind`（`provider`、`mcp`、`integration`）、`service`、許可された endpoint、`authRef`、scope、アカウントラベル、許可したデバイスまたは consumer、状態、`generation` を持つ。
既存の `VaultAccount` は provider connection に、`VaultConnections` は remote MCP または plugin connection に対応する。
ビューは秘密値を持たず、ヘッダー名、scope、アカウントラベル、状態、更新日時だけを返す。

**Grant** は、信頼された engine またはホストが接続を使うための短命の権利である。
grant は上流へ付ける access token またはヘッダーだけを含み、refresh token と client secret を含まない。
ブラウザ autofill のための権利は通常の grant と別にし、対象 origin、タブ、フィールド、要求 ID、一度限りの nonce に結び付ける。
外部作用操作の確認 token も grant と別にし、操作内容のハッシュに結び付ける。

**View** は UI とエージェントに見せるメタデータである。
秘密値、refresh token、client secret、ヘッダー値を含めない。
既存の `VaultConnectionView` と `VaultConnectionGrant` の設計を維持し、ローカル版でも型の `Debug` が鍵名だけを出すようにする。

### 3.2 ローカル Vault の保存先

Local Vault はデバイス単位の `{data_dir}/vault/` に置く。
保存対象は `store.json` と、OS の安全な保管が使えない場合の `key` である。
`store.json` はメタデータと暗号文の封筒を持ち、所有者だけが読める権限で保存する。
メタデータにはメールアドレスやアカウントラベルが含まれうるため、同期対象のドキュメントには置かず、バックアップからも秘密と同様に扱う。

Local Vault は最初はローカル profile のデバイスに属する。
ADR 0083 により現在 Crosspond にアカウントはなく、engine のローカル profile と OS ユーザーが本人の単位である。
将来 Synced profile が戻った場合も、既存の別 profile の秘密を暗黙に共有しない。
profile 間で共有する必要があるなら、明示的なレコード単位の ACL を設計する。

`store.json` と鍵ファイルの作成は、一時ファイルへ書いて権限を整え、fsync してから rename し、ディレクトリも fsync する。
Vault ごとに書き込みロックを持ち、`generation` の更新と暗号文の差し替えを同じロック内で行う。
クラッシュ時に古い封筒と新しいメタデータが混ざらないようにする。

鍵ファイルをバックアップへ一緒に置くと暗号化の意味がなくなる。
バックアップとエクスポートの導線では、鍵を OS の保管に置くか、鍵を含めない方法を既定にする。

### 3.3 暗号化と鍵

ローカルの封筒は既存 Cloud Vault と同じ形式を使う。
`v2.{kid}.{iv}.{ct}` とし、`kid` は鍵の SHA-256 の先頭、暗号は AES-256-GCM、鍵は 32 バイト、IV はレコードごとに新しく作る 12 バイトである。
AAD は `local|{vaultId}|{recordId}|{kind}|{generation}` とする。
レコードを削除して同じ ID を作り直しても、`generation` を戻さないことで AAD を再利用しない。

鍵の取得順は、macOS の Keychain、Windows の DPAPI、Linux の Secret Service などの OS の安全な保管を優先する。
利用できない場合は `{data_dir}/vault/key` に 32 バイトの鍵を 0600 で保存し、OpenBot の鍵ファイルと同じように原子的に作成する。
鍵ファイルへ落ちた場合は Settings の Vault 画面に「この端末では OS の安全な保管が使えず、所有者だけが読める鍵ファイルに保存している」と表示する。

鍵のローテーションでは、新しい鍵を `kid` 付きで追加し、古い鍵を previous として保持する。
古い鍵で開いたレコードは、次の復号時に新しい鍵で再封する。
previous を外した後に古い封筒が残っていた場合は、黙って平文へ落とさず、そのレコードを利用不可として再接続を求める。
Cloud の `VAULT_KEK` と `VAULT_KEK_PREVIOUS` の運用は変えない。
Local Vault は Cloud の鍵や Durable Object の保存先を共有しない。

秘密値は `SecretMaterial` 型で包み、`Debug` は `<redacted>` を出し、`Serialize` を実装しない。
シリアライズが必要なのは Vault の暗号化層だけで、そこ以外の API は明示的な `expose_for_grant` 系の関数を通す。
メモリからのゼロ化はベストエフォートであり、コピーが残る可能性を仕様上の保証にしない。

### 3.4 Cloud との対応

Cloud には既存の `zeron-vault` があるため、新しい保存先を重ねない。
provider credential は `VaultAccount`、MCP やプラグインの接続設定は `VaultConnections`、デバイス鍵と失効は `VaultDevices` のままでよい。
Cloud runner は `crates/engine/src/credentials.rs` の broker を通じて grant を取り、管理ファイルを作る。
Codex と Claude Code では refresh token を空にし、Vault だけが更新する既存の性質を維持する。
Cloud では macOS の Keychain を呼ばない既存の制約を維持する。

ローカルと Cloud で共通にするのは、SecretRecord、Connection、Grant、View の契約と、呼び出し側の権限判定である。
物理的な保存先と鍵の信頼点は分けたままにする。
デバイス間でローカルの秘密を同期する機能は今回の範囲外であり、将来必要なら、この Vault の外側に別の暗号化同期プロトコルを設計する。

## 4. 参照方法と権限

### 4.1 4 つの参照方法

**host-proxy** は既定の方法である。
呼び出し側は接続 ID と操作名を指定し、信頼された engine またはホストが Vault から短命 grant を取り、上流出力の直前に秘密を付ける。
呼び出し側は秘密を見ない。
リモート MCP の gateway、GitHub プラグイン、将来の Mail、Google、Apple の連携がこれにあたる。

**runtime injection** は、モデル CLI やビルドツールなど、そのプロセス自身が秘密を読む必要がある場合に限る。
engine は run の直前に、管理された 0600 のファイルか、その子プロセスだけの環境変数へ短命 grant を書く。
refresh token は書かず、Vault を唯一の refresher にする。
副作用として、注入されたプロセスとその子プロセスは秘密を読める。
UI では「この実行プロセスは秘密を読める」と明示し、エージェントが見ないとは表現しない。
環境変数よりホストプロキシや管理ファイルを優先し、環境変数を使う場合も、engine が起動するツールの子プロセスへ無条件に継承させない。

**one-shot autofill** は、ブラウザの sensitive フィールドへ本人の承認後に一度だけ値を埋める方法である。
engine からアプリへの専用メッセージで値を渡し、エージェントの tool 引数、返り値、スナップショット、ドキュメントへ載せない。
詳細は 5.4 で定める。

**reveal** は本人だけが設定画面で行える。
対象レコードを選び、確認したうえで一度だけ表示またはコピーする。
エージェント、プラグイン、MCP、クラウド runner 向けの RPC には reveal を作らない。

### 4.2 主体ごとの権限

| 主体 | 管理と認可 | メタデータ参照 | host-proxy | runtime injection | autofill | reveal |
| --- | --- | --- | --- | --- | --- | --- |
| 本人（Settings と同意ウィンドウ） | 可。確認を伴う | 可 | 設定した連携の確認に使える | 設定のみ | 承認と取り消し | 可。確認を伴う |
| エージェント | 不可 | 設定済み接続の利用可否だけ。列挙の汎用 API は作らない | 原則不可。型付き host tool があればその操作だけ | engine が run 前に注入する。エージェントが値を受け取る API はない | 要求のみ。値は受け取らない | 不可 |
| プラグイン | 不可 | 許可した接続のラベルと状態だけ | manifest、本人の接続 grant、操作確認の 3 つを通った型付き操作だけ | 不可 | 不可 | 不可 |
| リモート MCP | 不可 | gateway が管理 | gateway が上流 header を付ける | harness はループバック token だけ | 不可 | 不可 |
| ローカル stdio MCP | 不可 | 不可 | 不可 | 起動時に env または管理ファイルを受け取る | 不可 | 不可 |
| ブラウザページ | 不可 | 不可 | 不可 | 不可 | 承認済みターゲットへ値を受け取るだけ | 不可 |
| Cloud runner | 不可。Vault の grant だけ | 認可済み connection のビューだけ | 可 | 可。refresh は空 | 不可 | 不可 |

接続の作成、scope の追加、デバイス認可、プラグインへの接続共有、削除、reveal は本人の操作である。
プラグインのインストールを許可する同意ウィンドウは、manifest の権限を承認する場所であり、すべての接続を自動で共有する場所ではない。
接続ごとの共有は、Settings または同じ信頼された同意ウィンドウで別に確認する。
エージェントの turn やプラグインからのメッセージを契機に、本人の確認なしで接続共有を追加しない。

### 4.3 grant とデバイス認可

grant は呼び出し元の transport から engine が特定した主体に対して発行する。
エージェントの引数やプラグインが名乗るデバイス ID を権限の根拠にしない。
既存の `Sink::grants` と `calling_chat` の考え方を、Vault の操作判定にもそのまま使う。

Cloud の grant は既存どおり、enrolled で失効していないデバイス鍵の署名を検証し、`authorizedDevices` に載っていること、対象の provider または connection が connected であることを確認する。
Cloud session の child デバイスは parent の論理 Cloud デバイスに紐づき、parent が失効すればすべて拒否する。
ローカルにはデバイス登録の仕組みがないため、engine の IPC 呼び出し主体と、ローカルの OS ユーザー境界を権限の根拠にする。
将来ローカルの複数デバイス間で共有する場合も、Cloud と同じ署名 grant と失効の仕組みを省略しない。

refresh は Vault だけが行う。
同じ接続に対する更新は single-flight にし、更新後の世代と暗号文を確定してから grant を返す。
OAuth の token endpoint は HTTPS かつ許可した endpoint に限り、リダイレクトを自動追跡しない。
既存の `edge/vault/src/ssrf.ts` と `VaultConnections` の検査をローカルにも適用する。

### 4.4 API キーとモデル認証の受け渡し

API キーは Settings の Vault 画面で追加し、モデル、ボット、MCP、プラグインの連携先へ接続として紐付ける。
一覧には非秘密の識別子、ラベル、利用先、最終利用日時だけを出し、キーの全体や refresh token は出さない。
エージェントは「どのモデルや接続が利用可能か」を設定済みの範囲で知ることができるが、値を読む tool は持たない。

モデル CLI へ API キーを渡す必要がある場合は、engine の credential broker が run の直前に注入する。
注入先は、そのプロバイダーが読む管理ディレクトリ内の 0600 ファイルか、その harness プロセスの環境変数に限る。
プロジェクトの作業ディレクトリへは書かない。
コマンドライン引数にも載せない。
可能な harness では、API の base URL を engine のループバック proxy に向け、proxy が上流へ認証を付ける方法を優先する。
Antigravity の既存 proxy はこのパターンの先例である。

ローカルで既存の `agent_accounts` が CLI のネイティブなログインを持っている場合、段階 3 まではその保存先を維持する。
Vault へ移す場合は、プロバイダーごとに「Vault が refresh を持ち、CLI へは空の refresh で短命 access token を渡す」か「CLI のネイティブ保存を唯一の所有者とし、Vault は参照しない」のどちらかに決める。
両方が refresh token を持つ状態を作らない。
既存の `agent_accounts` が credential blob を書き換えるとき、`mcpOAuth`、`mcpOAuthClientConfig` を保持する処理は維持する。
旧 `pluginSecrets` は保持せず Local Vault の接続へ移行し、元の blob とスロットから除去する。

ローカル stdio MCP は、そのプロセスが環境変数や設定ファイルを読めるため、秘密はそのプロセスへ開示される。
同意画面には、インストールした MCP サーバーが credential を読めることを示す。
可能ならリモート MCP の gateway 接続へ寄せる。
リモート MCP の harness には、engine の gateway が発行するループバック token だけを渡し、上流の API キーや OAuth token は渡さない。

## 5. プラグイン、ブラウザ、将来の連携

### 5.1 プラグインの `vault.use` と接続 grant

プラグイン manifest に `vault.use` 権限を追加する。
`KNOWN_PERMISSIONS` に加え、manifest の `vault` 宣言で利用したいサービスと操作を列挙させる。
例を示す。

```json
{
  "permissions": ["service", "vault.use"],
  "vault": {
    "services": ["mail", "google", "apple"],
    "actions": ["mail.list", "mail.read", "mail.draft"]
  }
}
```

検証では、`vault` 宣言があり `vault.use` がない manifest を拒否し、`vault.use` があるのに宣言がない manifest も拒否する。
サービス名と操作名は engine の allowlist に存在するものだけを許し、ワイルドカードや未知の操作を拒否する。
同意画面には、manifest の文言ではなく engine が用意した平易な説明で、どのサービスに何を許すのかを表示する。

インストール時の許可と、実際のアカウント共有は別の判断である。
プラグインは、本人が Settings または信頼された同意ウィンドウでその接続を許可するまで、どのアカウントも使えない。
許可は `(pluginId, connectionId, action set)` の単位で保存し、プラグインの削除、デバイスでの許可取り消し、接続の disconnect、デバイス失効のいずれかで無効になる。
プラグインは接続 ID、アカウントラベル、状態を見られるが、token、ヘッダー、refresh token、client secret、grant の生値は見られない。

プラグイン向けの API は `fetchWithSecret(url, headers)` のような汎用の形にしない。
engine またはホストのアダプターが提供する型付き操作だけを呼ばせる。
操作は接続とアカウントを検証し、許可された上流 endpoint へ固定のプロトコルで実行し、結果を正規化して返す。
プラグインが指定した URL をそのまま Vault の grant で叩く経路は作らない。
既存の `plugin-guard` の network policy と `zeron.fetch` の userinfo 拒否は、プラグイン自身の通信に対して引き続き適用する。

`VaultConnections` の `kind: "plugin"` は接続設定の分類として使ってよいが、その grant をプラグインの VM や script へ返してはならない。
grant を受け取れるのは、engine 内の信頼されたホストアダプターだけである。

### 5.2 Mail、Google、Apple のホストプロキシ

将来のプラグインは、メール、カレンダー、連絡先のプロトコルや OAuth を自前で話さず、ホストのアダプターを呼ぶ。
ホストアダプターは信頼された engine 側で動き、Vault の Connection と SecretRecord を使う。
プラグインは結果の正規化されたデータだけを受け取る。
アダプターは、既存の plugin service の VM とは別の権限で動き、プラグインの引数から上流のホスト名を書き換えられないようにする。

| 連携 | Vault に置く秘密 | ホストが行うこと | プラグインへ返すもの |
| --- | --- | --- | --- |
| Mail（IMAP と SMTP） | アプリ固有パスワードまたは認証情報。OAuth を使えるプロバイダーは OAuth bundle | 接続、検索、本文取得、下書き作成、送信、削除を固定のプロトコルで行う。SMTP の送信と削除は確認後だけ実行する | メッセージ ID、ヘッダー、本文、下書き ID、状態。資格情報は返さない |
| Google（Gmail、Calendar など） | OAuth の access token、refresh token、client secret | PKCE の OAuth を本人の操作で開始し、scope ごとに接続を分ける。更新は Vault で single-flight。API 呼び出しをホストが行う | 正規化したメッセージ、スレッド、予定。token は返さない |
| Apple（iCloud の Mail や Calendar など） | アプリ固有パスワード、またはプロバイダーが対応する OAuth bundle | 本人が設定画面で入力した秘密を Vault に保存し、ホストがプロトコルを話す | Mail と同じ正規化データ。秘密は返さない |

OAuth の接続は、本人が Settings または信頼された同意ウィンドウで開始する。
scope は最初から全部を要求せず、機能ごとに要求する。
scope の追加は本人の再同意を必要とし、プラグインが勝手に要求できない。
token endpoint とリソースの URL は allowlist と既存の SSRF 検査を通す。
refresh に失敗した接続は `needs_auth` または `needs_reconnect` にし、エラー文に token や client secret を入れない。
再接続は Settings から行う。

外部作用のある操作には、ホストが操作の種類を分類する。
読み取り、検索、下書き作成のような可逆な操作は、本人が許可した接続 grant の範囲で実行できる。
送信、共有、招待、削除、移動、購入のように、外部へ影響する操作は、実行のたびに本人の確認を取る。
確認 UI はプラグインの文言や HTML ではなく、ホストが用意した信頼された画面に出す。
確認には、実際の宛先、件名、本文の要約、対象リソースなど、実行内容を特定できるプレビューを出す。
確認 token は `pluginId`、`connectionId`、操作名、実行内容のハッシュ、期限に結び付けた一度限りの値にし、実行前に内容が変われば拒否する。
送信と削除には「常に許可」を保存しない。
既存の `input_ledger` の汎用承認は再利用してよいが、Vault の reveal、ブラウザ autofill、外部送信の常時許可には使わない。

Mail の送信では、プラグインとエージェントが下書きを作るところまでにし、本人が送信を確認する。
エージェントへは下書き ID と状態を返し、本文の送信実行や確認 token をエージェントの tool 引数に載せない。
この二相の流れは、OpenBot の email 設計で確認したものと同じである。

### 5.3 デバイスをまたぐ接続

Cloud runner や別デバイスのプラグイン service が接続を使う場合、そのデバイスが `authorizedDevices` に含まれている必要がある。
含まれていなければ `not_authorized` を返し、別デバイスへ秘密を問い合わせる経路を作らない。
プラグインの service は、そのデバイスでプラグインが許可されていて、かつ接続がそのデバイスに認可されているときだけ Vault 操作を行える。
ローカルに複数デバイスの仕組みを入れるまで、ローカル Vault は同一 engine プロセス内の呼び出しに限る。

### 5.4 インラインブラウザのログイン

ブラウザの sensitive ノードに関する既存の保証は変えない。
パスワード、支払い、ワンタイムコード、確認のノードは人のものであり、エージェントの `fill` と `click` は拒否され、スナップショットにも値は出ない。
新しいログイン経路は、この保証を緩めずに、本人が承認したときだけ Vault の値を埋める専用の道として追加する。

流れは次のとおりにする。

1. エージェントはブラウザのログイン要求を出す。要求に含めてよいのは、`kind`（password、otp、totp）、対象の origin、必要ならフィールドの参照だけである。値は含めない。engine は要求元の chat とタブの所有者を transport から決め、タブの現在の origin と要求の origin が完全一致することを確認する。要求の時点でエージェントへ返すのは受付 ID と待機状態だけにする。
2. アプリは本人に、対象の origin とサービス名、選べる Vault のアカウント、手動で引き取る選択肢を、信頼された画面で示す。本人がアカウントを選んで承認するか、手動入力のためにタブを引き取る。プラグインやページの文言でこの承認を代行させない。
3. 本人が承認したら、engine は対象の SecretRecord と Connection がその origin とサービスに許可されていること、タブの世代と origin が要求時から変わっていないことを再確認する。問題がなければ、専用の `BrowserSecretHandoff` メッセージをループバック door でアプリへ送る。このメッセージは通常の `BrowserReply` にもブラウザ tool の引数にも含めず、エージェントの token では呼べないホスト専用の経路にする。メッセージには、要求 ID、タブ ID、世代、origin、対象 ref、フィールドの種類、一度限りの nonce、期限、値だけを入れる。
4. アプリは対象の sensitive フィールドへ値を入れ、値の読み戻しをしない。engine へは成功したか、取り消したかだけを返し、nonce を消費する。値は `browser-host.json` にもログにも書かない。
5. 遷移が起きた、origin が変わった、タブの世代が変わった、本人がタブを引き取った、期限が切れた、のいずれかで handoff を無効にし、値を埋めない。人が引き取ったタブは、既存の takeover と同じく解放されるまでボットの操作を拒否する。
6. ログイン後に本人が「Vault に保存」を選んだ場合だけ、アプリから engine のホスト専用 RPC で保存する。エージェントは保存の有無も値も見ない。自動保存はしない。ユーザー名やメールアドレスは非秘密のメタデータとして保存してよい。
7. TOTP は Vault に秘密を置き、engine が一度限りのコードを計算して handoff で渡す。コードをエージェントへ返さない。OTP の短い数字は既知値レジストリへ登録すると通常の出力を過剰に伏せてしまうため、レジストリには載せず、この専用経路から漏れないことを保証する。

origin の比較は、scheme、host、port の完全一致で行う。
HTTPS を必須とし、開発用の `http://localhost` と `http://127.0.0.1` だけを明示的な例外にする。
サブドメインのワイルドカードや、iframe 内の別 origin への fill は許可しない。
既存の sensitive ノードの拒否、タブの世代管理、ループバック door の bearer と所有者解決はそのまま使う。
engine からアプリへ値が loopback のメモリ上を一度通るが、アプリは本人の UI として信頼する。
door のファイル、ログ、tool の返り値、チャットのドキュメントへ値を載せない。

### 5.5 ローカル MCP の移行

ローカル MCP の `mcp-servers.json` にあるカスタムヘッダー、bearer token、OAuth の access token、refresh token、client secret を、段階 1 で Local Vault の Connection と SecretRecord に移す。
移行後、`mcp-servers.json` には接続 ID と非秘密の設定だけを残す。
ローカルの OAuth 更新は Vault の single-flight に移し、gateway が上流へヘッダーを付ける。
harness へは引き続きループバック gateway の token だけを渡し、上流の秘密を渡さない。
ローカルの stdio MCP だけは、プロセスが読む必要があるため、環境変数または管理された 0600 ファイルで渡す。
stdio MCP の引数へ秘密を置かない。
移行はロック内で行い、途中で失敗したら古いストアを壊さずに読み込める状態を残す。

### 5.6 Vault 入力カード

チャット中にボットが秘密情報（API キー、トークン、パスワードなど）を必要としたとき、ボットは**共通の入力カード基盤**の一種として Vault 入力カードを依頼する。
専用のダイアログや別系統の承認 UI は作らない。

- 構造化種別: `UserInputKind::VaultSecret`（`vault_secret`）。
  承認種別（`is_approval`）には含めず、`requires_human_by_default()` は Vault カードで常に真になる。
  `input_ledger` の既存の `requires_human` 強制、自己解決禁止、always-allow grant 不可（承認種別のみ許可）をそのまま受ける。
- RPC:
  - `RequestVaultSecret { chatId?, service, label?, kind?, reason? }` → `{ request }`。ボットは自分のチャットでのみ依頼でき、同じチャットの同じ `service`・`label` の未解決カードがあればそれを返す。
  - `GetVaultSecretRequest { requestId }` → `{ request, status, vaultSecretRef? }`。ボットは自分のチャットのカードだけを参照できる。返るのは状態と、解決済みなら保存された `vault_secret_ref` のみ。
  - `RespondVaultSecret { requestId, secret }` → `{ request, vaultSecretRef }`。このデバイスのアプリ（`Caller::Local` かつ人間）だけが呼べる。ボット・プラグイン・peer からは拒否する。
  - キャンセルは既存の `CancelInputRequest` を使い、`answers = []` で閉じる。取消時に秘密は保存されない。
  - 上記 3 メソッドは `local_only`（peer relay へ転送しない）。`RequestVaultSecret` と `GetVaultSecretRequest` だけを `agent_allowed` に含める。
- 入力とマスク:
  - zgx の composer ピル内で Vault カードを表示し、`ds/text_field.luau` の `password = true`（マスクと表示切替）で入力する。チャットの下書き（プレーンテキストの `ui.textarea`）は Vault カード表示中は使わない。
  - 値は composer のローカル状態にのみ保持し、送信時に `RespondVaultSecret` へ直接渡す。
- 保存と漏えい防止:
  - `RespondVaultSecret` はホスト側で `LocalVault::put_secret_with_id`（ID は `chat-input-{requestId}`）により Local Vault に直接保存する。値は `SecretMaterial` として扱い、`register_material` により既知秘密値レジストリへ登録される。
  - `input-requests.json`、Loro ドキュメントの `MessagePart::Input`、transcript、ログ、RPC 応答、ボット／LLM への応答のいずれにも生の値は書かない。カードの answer は作成された `vault_secret_ref`（レコード ID）1 件のみをラベルとして持つ。
  - 保存後に台帳の解決が競合して失敗した場合は、保存直後のレコードを削除して孤立した秘密を残さない。
  - `RespondInput`（共通の回答コマンド）では `VaultSecret` 種別のカードを解決できない。必ず `RespondVaultSecret`（このデバイスのアプリ）を通る。
- ボット向けツール:
  - MCP ツール `request_vault_secret { service, label?, kind?, reason?, wait_secs? }` はカードを依頼して `request` を返し、必要なら最大 600 秒まで 2 秒間隔で状態を確認する。
  - 返すのは `vaultSecretRef`（既存 MCP の `vault_secret_ref` と同じ参照 ID）と状態だけで、秘密値は返さない。
  - 既存の `vault_secret_ref` 登録（MCP サーバー設定の参照検証・kill switch 拒否）と同じ参照を使う。

## 6. Redaction 仕様

### 6.1 二段の redaction

出力境界では、次の順に redaction を行う。

1. **既知秘密値レジストリ**で、実際に復号、発行、注入した値を伏せる。engine が Vault から grant を出したとき、OAuth の token を得たとき、管理ファイルや子プロセスへ注入したときに値を登録する。値は 4 文字以上を対象とし、最大 4096 文字まで登録する。`Bearer <値>` や空白区切りを含む表記も同じように扱う。短すぎる値は誤置換を避けるため登録せず、ラベル付きのパターン redaction と、秘密を出して当然のコマンドを withhold する規則に任せる。
2. **既存のパターン redaction** で、Authorization、Bearer、JWT、vendor key、URL の query と userinfo、秘密ラベル付きの値、PEM、長い base64 や hex、上部キー付き環境変数、webhook URL の path を伏せる。`zeron_proto::redact` の `redact_output`、`redact_command_output`、`command_prints_secrets` と `SECRET_OUTPUT_WITHHELD` を維持する。

置換文字列は既存の `[redacted]` に揃える。
OpenBot の `•••` は使わない。
既存のテストと UI の文言を壊さず、既知値レジストリが追加されても同じ記号で伏せられるようにする。

### 6.2 ストリーミングの holdback

モデルへのテキスト、ツール結果、コマンド出力、プラグインの出力は、チャンク単位で届くことがある。
既知秘密値がチャンク境界で分割されると、単純な逐次置換では肉抜きになる。
レジストリが持つ最長の値の長さまで出力を保留し、保留分の中に秘密値が完成したら伏せてから安全な先頭を出す。
ストリームの終了時には保留分を検査してから flush する。
保留バッファは上限を持ち、上限を超えた場合は、処理中の秘密値より前の安全な部分だけを出すか、そのストリームの出力を withhold する。
既知値の登録はプロセス内のメモリだけに置き、run の終了、レコードの削除、値のローテーション、プロファイル切り替えで消す。

### 6.3 境界ごとの適用

既知値レジストリとパターン redaction を、少なくとも次の境界に適用する。

- モデルへ送る tool 結果、エラー文、モデルへ戻るストリーミングの delta。
- チャットのドキュメントへ入るコマンドの出力末尾と、`ReadToolOutput` がホストから返す全体出力。cut の前に redaction する。
- run journal に保存するコマンド出力。段階 1 で保存前 redaction へ寄せ、少なくとも読み出し時に必ず redaction する。秘密を出して当然のコマンドは `SECRET_OUTPUT_WITHHELD` にする。
- harness の起動失敗、インストール、クラッシュ診断。harness の別プロセスではパターン redaction だけを行い、engine が受け取った後に既知値レジストリを適用してから保存または表示する。
- MCP gateway が返す tool 結果、上流のエラー本文、OAuth や refresh の失敗文。
- プラグインの tool 結果、通知、service のログとエラー。`zeron.emit` の上限と `zeron.fetch` の応答も engine 側で redaction してから外へ出す。
- アプリのログ、通知、プレビュー、設定画面のビュー。秘密値はビューにそもそも含めない。
- Cloud の relay と edge が返すエラー文、Vault の `lastError`。URL の query と userinfo を落とす。
- 監査ログとテレメトリ。秘密値、Authorization ヘッダー、refresh token、client secret を記録しない。記録するのは操作種別、接続 ID、プロバイダー、結果、世代番号までにする。

`SecretMaterial` と grant の型は、`Debug`、`Serialize`、エラー表示のすべてで秘密を出さない。
既存の `VaultConnectionMaterial` と `VaultConnectionGrant` の `Debug` は維持し、ローカルの `LocalMcpServer`、`LocalOAuthState`、新しい Vault の型にも同じ規則を適用する。
`zeron.fetch` は URL に credential を入れた要求をすでに拒否しているため、この規則を緩めない。

### 6.4 限界

既知秘密値レジストリは、扱った値の完全一致と空白表記を伏せる。
暗号化や base64 などに変換された値や、エージェントが自分で計算した派生値は検出できない。
runtime injection を受けたプロセスは秘密を読めるため、そのプロセスが悪意ある場合の持ち出しを redaction で防げない。
host-proxy と autofill を既定にし、runtime injection を必要なプロセスへ限定することで、露出する主体を減らす。
redaction は最後の防御であり、秘密をそもそも出力しない設計を優先する。

## 7. 同意と確認の規則

Vault の操作は、次の 4 種類を混ぜない。

- **インストール許可**：プラグインの manifest 権限をデバイスで許可する。既存の同意ウィンドウで行う。
- **接続共有**：特定の Connection と操作を、特定のプラグイン、ボット、MCP などへ許可する。Settings か信頼された同意ウィンドウで、接続ごとに確認する。
- **外部作用の確認**：送信、共有、削除などの実行ごとに、内容のプレビューと一緒に一度だけ確認する。常時許可を保存しない。
- **秘密の参照**：本人が Settings で reveal するか、ブラウザで autofill を承認する。エージェントやプラグインの操作では代行できない。

承認 UI は、プラグイン、ページ、エージェントが差し込んだ文言や画面で代用しない。
既存の `consent.rs` と `ui/consent.luau` の性質、つまりプラグインやテンプレートのない専用ウィンドウで、main window の script から回答できないことを、Vault の接続共有と外部作用の確認でも守る。
デバイスをまたぐ操作は、そのデバイスでのプラグイン許可と、接続のデバイス認可の両方を必要とする。
取り消しは即時に効かせ、すでに発行した grant は短命にして、次の refresh や認可確認で拒否する。

## 8. 段階的な実装計画

### 段階 0：契約、暗号、redaction の土台

- `crates/proto` に SecretRecord、Connection、Grant、View の共通型と、秘密を出さない `Debug` の契約を置く。
- Local Vault の暗号化と鍵プロバイダーを独立したモジュールで実装する。既存の `edge/vault/src/crypto.ts` の封筒、AAD、previous key の考え方をローカル向けに移植し、tamper と世代再利用のテストを置く。
- engine に既知秘密値レジストリとストリーミング holdback を追加し、既存の `zeron_proto::redact` の前段に差し込む。まず MCP gateway、tool 結果、コマンド出力、ドキュメント末尾、ログへ適用する。
- 保存先の移行はまだ行わない。既存の `zeron-vault`、`VaultConnections`、MCP gateway、`agent_accounts` の挙動を変えない。

完了条件は、暗号文の改ざんと AAD の取り違えが失敗し、既知値がチャンク境界をまたいでも出力に現れず、既存のパターン redaction のテストがすべて通ることである。

### 段階 1：Local Vault とローカル MCP、API キー

- `{data_dir}/vault/` の Local Vault サービス、OS の安全な保管と 0600 鍵ファイルのフォールバック、kill switch、監査、Settings の一覧と reveal を作る。
- ローカル MCP の `mcp-servers.json` からヘッダー、bearer token、OAuth token、client secret を Local Vault へ移す。移行後はメタデータと参照だけを残し、OAuth の更新を Vault の single-flight にする。gateway が上流へ認証を付ける既存の流れを維持する。
- API キーを Vault に置き、ローカルの credential broker からモデル CLI の管理ファイルまたは子プロセスへ注入する。可能な harness ではループバック proxy を優先し、すべての注入値をレジストリへ登録する。
- ローカル MCP の stdio サーバーには、必要な秘密がプロセスへ開示されることを同意画面と設定に示す。
- 移行の失敗時に元のストアを壊さないロールバックと、移行後に秘密が残っていないことを検査するテストを置く。

完了条件は、Local profile のローカル MCP と API キーに平文の秘密が残らず、harness へ上流 MCP の秘密が渡らず、既知値の redaction が tool 結果、ドキュメント、ログ、ストリームで効くことである。

### 段階 2：ブラウザ autofill とプラグイン、Mail、Google、Apple

- ブラウザにログイン要求と `BrowserSecretHandoff` を追加する。要求はメタデータだけ、承認はホスト専用、fill は対象 origin と世代へ一度だけ、値を engine へ読み戻さない。既存の sensitive ノード拒否と takeover を維持する。
- プラグイン manifest に `vault.use` と `vault` 宣言を追加し、検証、同意画面、接続ごとの grant、型付きホスト操作を実装する。
- engine にホストアダプターの境界を作り、Mail、Google、Apple の接続と操作を追加する。OAuth とアプリ固有パスワードの入口は本人の Settings に置き、refresh は Vault だけで行う。
- 読み取りと下書きは接続 grant で実行し、送信、削除、共有などの外部作用は、内容のハッシュに結び付いた一度限りの確認を必須にする。`input_ledger` の常時許可をこれらの操作へ使わない。
- `VaultConnections` の `kind: "plugin"` は設定の分類に留め、その grant をプラグインへ返さない。プラグインは型付きホスト操作だけを使う。
- `agent_accounts` の sibling key にある `pluginSecrets` の利用箇所を確認し、Vault の接続またはホストアダプターへ移す。洗い出しでは `pluginSecrets` を読む Crosspond プラグインは 0 件だったため、既存の保存値は Local Vault の `ConnectionKind::Plugin` 接続（許可利用者は `host:claude-code` のみ）へ移行し、live blob と保存スロットからは除去する。

完了条件は、ブラウザのスナップショットと tool 返り値に秘密が現れず、プラグインが token やヘッダーを取得できず、Mail の送信と削除が本人の一度限りの確認なしに実行できないことである。

### 段階 3：エージェントログインの所有者整理と Cloud との揃え

- `agent_accounts` の各 CLI ログインについて、Vault が refresh を持つか、CLI のネイティブ保存を唯一の所有者にするかをプロバイダーごとに決める。
  - Claude Code と Grok：CLI の live login が唯一の live 所有者。保存済みスロットは zeron が single-flight で更新するが、live へ切り替わっているスロットの token は回さず、プロバイダーが access token を拒否した非 live スロットだけを回す。
  - Antigravity：保存済みスロットの refresh は engine が single-flight で所有し、CLI の `antigravity-oauth-token` はキャッシュとして扱う。legacy `acp_token.json` の access token が新鮮なら refresh せず、refresh 応答をスロットへ書き戻す。
  - Codex、Cursor、Devin、OpenCode、Pi、Hermes、Muse、ACP registry、Fx、decision、mock：CLI ネイティブ保存を唯一の所有者とし、zeron は refresh しない。
  - ローカルには Cloud の `credentials.rs` のような管理 token endpoint がないため、ローカル CLI へ空の refresh token を渡す方式は採らない。Cloud の `credentials.rs` は従来どおり短命 access token と空の refresh token を管理ファイルへ書き、Vault の single-flight で更新する。
- Cloud の `credentials.rs` と同じく、Vault が refresh を持つ場合は短命 access token を管理ファイルへ書き、更新を Vault の single-flight にする。CLI の Keychain や認証ファイルに refresh token が重複しないことをテストする。ローカルでは CLI ネイティブの sibling key をスロットへ複製せず live 側だけに置き、切り替え時に live 側から合成することをテストする。
- ローカルの API キー、MCP、プラグインの接続を Vault に寄せ、既存の `mcp-servers.json` と CLI の sibling key に秘密が残らないようにする。stage 1 で `mcp-servers.json` から平文秘密を除去済みで、stage 3 の洗い出しでは `pluginSecrets` を読む Crosspond プラグインは 0 件だった。旧 `pluginSecrets` は `agent_accounts` が読み書きする境界で Local Vault のプラグイン所有接続へ移行し、live credential blob と保存スロットから除去する。`mcpOAuth` と `mcpOAuthClientConfig` は CLI ネイティブの所有者に残し、スロットには複製しない。ローカル Vault の単一接続削除と Settings の Connections 一覧・削除を追加し、秘密を消さずに接続だけ失効できるようにする。
- MCP server URL と OAuth discovery の token / authorization / registration endpoint に Vault と同じ HTTPS・公開ホスト検証を適用し、MCP gateway と `agent_accounts` の HTTP client はリダイレクトを自動追跡しない。
- Cloud runner は引き続き `zeron-vault` の device 鍵、署名 grant、`authorizedDevices`、kill switch を使い、ローカル Vault と契約だけを揃える。`VAULT_KEK`、DO の保存先、macOS Keychain を使わない制約は変えない。
- デバイス間の秘密同期は実装しない。必要になった時点で、Loro やリレーとは別の暗号化同期プロトコルとして設計する。

完了条件は、秘密ごとに所有者が 1 つであり、refresh token の二重管理がなく、Cloud の既存の失効と kill switch のテストが維持されていることである。

[Showing lines 1-479 of 505 (50.0KB limit). Use offset=480 to continue.]

## 9. 未決事項とリスク

- Linux で Secret Service が使えない環境の割合と、鍵ファイルへのフォールバックをどこまで警告するかは、利用環境の調査で決める。
- ローカル profile とデバイスのどちらを Vault の所有単位にするかは、現在の ADR 0083 に合わせてデバイスに置く。Synced profile が戻る場合の ACL は別途設計する。
- run journal の生のコマンド出力をどこまで保存前に redaction するかは、既存のデバッグ用途と秘密保護のバランスで決める。少なくとも読み出し境界の redaction を先に維持し、段階 1 で保存前へ寄せる。
- ブラウザの「Vault に保存」で、アプリがフォーム送信後の値をどう扱うか、パスキーや外部パスワード管理との関係をどうするかは、ブラウザ側の設計で詰める。今回の autofill は既存の sensitive フィールドを緩めない範囲に限る。
- Mail、Google、Apple の操作分類と provider ごとの scope は、実装前に allowlist としてレビューする。送信と削除を常時許可しない方針は固定する。
- ホストアダプターを engine 内に置くか、アプリ側の信頼されたプロセスに置くかは、ローカルで engine とアプリが分かれている現状に合わせて決める。どちらでも、秘密の復号と grant 判定を engine の Vault に集める。
- `pluginSecrets` を読む Crosspond プラグインは 0 件で、保存値は Local Vault のホスト専用接続へ移行済みである。将来プラグインが個別の plugin secret を必要とする場合は、保存済みの不透明な JSON をプラグインへ渡さず、型付きホスト操作のアダプターを追加して接続 grant の対象を絞る。

## 10. 受け入れ基準との対応

| 基準 | この仕様での該当箇所 |
| --- | --- |
| OpenBot や他ハーネスの Vault とシークレット管理の設計を踏まえ、保存先、暗号化、redaction を定義する | 1.2 の比較と採用判断、3 の Local Vault と Cloud の保存先、鍵、封筒、AAD、世代、ローテーション、6 の既知値レジストリ、holdback、境界適用と限界 |
| インラインブラウザのログイン、エージェントとプラグインへの API キー受け渡し、将来の Mail、Google、Apple のホストプロキシの参照境界と権限、確認ルールを整理する | 2 の信頼境界、4 の参照方法と権限、4.4 の API キーと CLI 注入、5.1 の `vault.use` と接続 grant、5.2 のホストアダプターと外部作用確認、5.4 のブラウザ handoff、7 の同意と確認の種類 |
| 既存の credential 保存、プラグイン権限、同意機構との整合と、段階的な実装計画をレビュー可能な形でまとめる | 1.1 の既存実装の整理、3.4 の Cloud 対応、4.3 の既存 grant と失効、5.5 のローカル MCP 移行、6.3 と 6.4 の既存 redaction の拡張、8 の段階 0 から 3、9 の未決事項 |
