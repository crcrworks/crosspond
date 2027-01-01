# Shared Bot 最小 v1 設計

Status: design for [#1050](https://github.com/crcrworks/crosspond/issues/1050)（2026-12-31）。
対象は最新方針の分散型モデル、共有外部メモリ、共有境界の redaction、Dashboard のメンバー・モデル表示までである。

## 1. 方針と v1 の形

v1 では、1 台の**オーナー端末**が 1 つの Shared Bot を所有し、招待された**メンバー端末**が共有 Chat と共有メモリを購読する。

Bot 本体、Harness、モデル、資格情報、作業ディレクトリ、個人用 `MEMORY.md`、`BOTS.md`、skills、workflows は各端末に閉じる。

共有するのは、明示的に投稿されたメッセージと、オーナーが管理する共有メモリだけにする。

メンバーのローカル Bot は各自のモデルで動くが、その実行結果を共有するかは投稿操作で決める。

オーナー端末をハブにし、共有データの書き込み者をオーナー 1 端末に限定する。

これにより ADR 0084 の「同期行は 1 端末だけが権威を持つ」規則と、既存の pull-only レプリカをそのまま使える。

メンバー同士のフルメッシュ同期や多書き込み者 CRDT は導入しない。

招待の単位は、既存の直接ペアリングにおける端末とする。

同一人物の複数端末を 1 メンバーに束ねる鍵ベースの User ID は v1 の範囲外とする。

```
owner engine ── SharedBotDoc (members, profiles, messages) ── pull ──▶ member engine A
      │         SharedMemoryDoc (owner-only writes)                         │
      │                                                                     └─ local Bot, own model
      ├──────── pull ── member engine B's submissions (via authenticated peer RPC)
      └──────── pull ── member engine C's submissions
```

オーナー端末は信頼済みのハブであり、共有内容を閲覧でき、配信を止められる。
各メンバーのモデルプロバイダは、そのメンバーの Bot が処理する共有内容を受け取る。
この 2 点は招待時に表示する。

## 2. 既存実装との対応

| 領域 | 再利用する既存コード | v1 で足すもの |
| --- | --- | --- |
| 直接ペアリングと認証 | `crates/engine/src/peer_links.rs`、`direct_hosts_book.rs`、`crates/sync/src/direct/{server,rooms,pairing}.rs`、`PairedDevice`、`DeviceTokens`、証明書ピン留め | 既存ペア接続上の Shared Bot 招待 RPC、承認、失効。新しいリレーやアカウントは作らない |
| 行の権威と複製 | ADR 0083、ADR 0084、`crates/proto/src/authority.rs`、`crates/engine/src/peer_registries.rs`、pull-only `RegistryDoc`、チェックポイント、`APPLY_ROW_WRITE` の転送経路 | 個人 Bot の行空間から分離した `SharedBotDoc` と `SharedMemoryDoc`、行種別ごとの ACL 検査、失効時の配信停止 |
| Chat | `crates/sync/src/chat_frames.rs`、`chat_client.rs`、`crates/engine/src/chat2_host.rs`、`doc_host.rs`、チェックポイントと再送 | 個人 Chat を直接複製せず、共有ルーム専用の追記ログとメンバー側 outbox を持つ。オーナーが受理した投稿にだけ `seq` を振る |
| Bot とモデル | `crates/proto/src/entities.rs` の `Bot`、`Chat`、`Device`、`BotBinding`、`crates/engine/src/bot_model_default.rs` | 共有 Bot と端末ローカル Bot の対応 `SharedBotLink`、プロフィールの `model`/`harness`/`reasoning` 登録、共有入力をモデルへ渡す際の出所表示 |
| redaction | `crates/proto/src/redact.rs` の `redact_output` と `redact_command_output`、`KnownSecretRegistry`、vault broker の登録済みシークレット | 共有投稿の確定時に同期実行する境界フィルタ。`StreamingRedactor` は PR #1186（コミット `4eb7edf1a`）で削除済みなので使わない |
| Dashboard | `apps/zgx/ui/screens/bot/widgets.luau` の組み込み `CATALOG`、`sections.card`、`CappedScroll`、`ui.persist` のレイアウト保存、`apps/zgx/ui/account/*` の Watch ストア | `shared_bots` ストア、`shared_members` ウィジェット、共有ドキュメントを読む RPC |

`crates/engine/src/bot_dashboards.rs` は Bot ごとの `dashboard.luau` を配る別の仕組みであり、今回の組み込みウィジェットには使わない。
新しいウィジェットはプラグインウィジェットの経路にも入れない。

## 3. データモデル

共有データはオーナー端末の専用領域 `shared-bots/<sharedBotId>/` に置く。
個人の `MEMORY.md` や Bot ホーム全体を丸ごと複製しない。

| レコード | 権威 | 主なフィールド |
| --- | --- | --- |
| `SharedBot` | オーナー | `id`、`title`、`ownerMemberId`、`status`、`shareMessages`、`shareMemory` |
| `SharedBotMember` | オーナー | `sharedBotId`、`memberId`、`peerDeviceId`、`role`、`state`、`joinedAt`、`revokedAt` |
| `SharedMemberProfile` | オーナーが保管し、メンバー本人だけ更新申請できる | `memberId`、`displayName`、`model`、`harness`、`reasoning`、`updatedAt` |
| `SharedMessage` | オーナーが追記を確定する | `id`、`seq`、`roomId`、`authorMemberId`、`authorDeviceId`、`kind`、`text`、`replyTo`、`createdAt` |
| `SharedMemoryEntry` | オーナー | `key`、`body`、`revision`、`updatedAt` |
| `SharedBotLink` | 各端末のローカル専有 | `sharedBotId`、`localBotId`、`followedAt` |
| `SharedOutboxItem` | 各メンバー端末のローカル専有 | `idempotencyKey`、`sharedBotId`、`kind`、`payload`、`state` |

`SharedBotMember.state` は `invited`、`active`、`revoked` の 3 値とする。

v1 は 1 Shared Bot につき 1 共有ルームとし、`roomId` は将来の複数ルーム用に予約する。

`SharedMessage` は追記専用で、編集と削除を持たない。

メンバーの送信はローカル outbox に冪等キーとともに保存し、オーナーが受理した時点で `seq` を振って共有ログへ確定する。
順序を決めるのはオーナーだけなので、メンバー間のマージ規則を持たなくてよい。

`SharedMemoryEntry` は個人メモリとは別ドキュメントにし、変更前の版を残してオーナーが戻せるようにする。

## 4. 権限境界

共有データへの読み書きは、`(subject, resource_kind, action)` の 3 組を渡す純粋関数で判定する。
`action` は `Read`、`Write`、`Use` の 3 値とする。
この形は Pi Roam の権限検査を参考にしたもので、資源種別を増やしても呼び出し側の形を変えずに拡張できる。

`subject` は認証済みの `memberId`、`peerDeviceId`、`role`、`state` とする。
オーナー側の engine は、リクエストが申告した値ではなく、検証済みのペア端末と永続化済みの `SharedBotMember` から `subject` を作る。
`state` が `active` でない主体は、すべての資源と操作で拒否する。

v1 の資源種別は 4 つに絞る。

- `SharedMessage`：共有ルームの追記ログ。アクティブなメンバーの `Write` は投稿申請であり、オーナーが著者と状態を検査して `seq` 付きで確定する。
- `SharedMemory`：オーナーが管理する共有メモリ。メンバーは `Read` と `Use` だけを持つ。
- `Profile`：メンバープロフィール。アクティブなメンバーは自分の行だけを読み書きでき、`Use` もできる。
- `MemberManagement`：`SharedBot` の設定、`SharedBotMember`、ライフサイクル。オーナーだけが `Write` できる。

v1 のロールも `owner` と `member` の 2 つだけにする。
`owner` はすべての資源と操作を許可され、`member` は上の資源種別ごとの範囲に限る。
メンバーにとっての `Write` は共有行の直接更新ではなく、オーナーが受理する申請を意味する。
共有メモリやメンバー管理への `Write` 権限をメンバーに与えないことで、書き込み者をオーナー 1 端末に保つ。

グループ、深い Place 階層、GitHub など特定の外部サービス向けの接続は、コアの資源種別にもロールにも含めない。
外部サービスとの連携はユーザーがプラグイン、skill、workflow で設定する。
コアの権限検査は共有境界の書き込みを守るために置き、外部サービス固有の権限を抱え込まない。

`crates/proto/src/shared_bot.rs` の `check_shared_acl` を唯一の判定関数とし、`crates/engine/src/shared_bots.rs` の永続化は書き込み前にこの関数を通す。
共有行の行種別は `crates/proto/src/authority.rs` に置き、資源種別との対応を固定する。

オーナーだけが `SharedBot`、`SharedBotMember`、`SharedMemoryEntry` を書き込める。
メンバーは共有メッセージの投稿と自分のプロフィール更新だけを申請できる。
共有メモリへ直接書き込む RPC は用意しない。

オーナー側の engine は、認証済み `peerDeviceId` と `memberId` の対応を検査し、停止済みメンバーの申請を拒否する。
メンバーが他メンバーの `authorMemberId` や `memberId` を指定した申請は、本文を保存する前に拒否する。
同じ冪等キーの再送では既存レコードを返し、重複追記しない。

メンバーはオーナーの共有ドキュメントを pull するだけで、ローカルコピーへの編集操作は UI からも engine からも拒否する。

オーナーは `state = revoked` に変更することで、以後のドキュメント配信と申請受理を止める。
すでに複製済みのメッセージはメンバー端末に残るため、v1 の失効は将来のアクセス遮断であり、過去データの遠隔消去ではない。
ローカルコピーの削除はメンバーの明示操作にする。

## 5. プロトコル

1. オーナーがローカル Bot から Shared Bot を作り、共有する Chat とメモリの範囲を選ぶ。
2. オーナーが既存のペア端末から招待相手を選び、その接続上で `SharedBotInvite` を送る。
3. 招待された側が UI で承認すると `AcceptSharedBotInvite` を返し、オーナーが `SharedBotMember` を `active` で確定する。
4. 承認後、メンバーはオーナーの Shared Bot ドキュメントと共有メモリのチェックポイント同期を開始する。
5. メンバーは必要ならローカル Bot を選ぶか、共有プロフィールを引き継いだローカル Bot を作り、`SharedBotLink` を保存する。
6. メンバーが共有ルームへメッセージを出すとき、redaction 済みの本文を outbox から `SubmitSharedMessage` で送る。
7. オーナーは権限と再 redaction を確認し、`seq` を付けて共有ログへ追記する。
8. 各メンバーは次の pull で追記を取り込み、自分のローカル Bot で応答する場合は本人の操作または許可されたルーム設定でローカル実行し、結果を再び投稿する。
9. モデルや表示名を変えたメンバーは、自分のプロフィールだけを更新申請する。

オーナーがオフラインの間も、メンバーは取得済みのログとメモリを閲覧でき、返信を outbox にためられる。
オーナー復帰後に申請を再送し、受理されたものだけを共有ログへ載せる。

招待と申請の RPC は既存の device RPC の peer 許可リストへ追加し、未ペア端末と失効メンバーからの呼び出しを engine 側で拒否する。
共有ドキュメントの同期は既存の pull クライアントとチェックポイントを使い、専用ドキュメント ID を割り当てる。

## 6. 共有境界の redaction

投稿の redaction は、メンバー端末から出る直前と、オーナーが追記を確定する直前の 2 箇所で行う。
1 箇所目は機密をネットワークへ出さないため、2 箇所目は古いクライアントや実装漏れに備えるためである。

共有対象の既定は、ユーザー発言と Bot の最終回答のテキストだけにする。
ツール呼び出し、コマンド出力、添付ファイル、画像、作業ディレクトリのパスは v1 では共有しない。

既存の `redact_output` 系と登録済みシークレットによる完全一致を土台にし、API キー、秘密鍵、認証ヘッダ、`.env` 形式など共有用のパターンを追加する。
登録済みシークレットは各端末のローカル由来なので、その端末の送信元で置換し、置換前の値を送らない。

redaction 後に新たな秘匿情報の検出や処理失敗が起きた場合、送信を止めてローカルで内容を確認させる。
検出は漏えいを保証して防ぐものではないため、送信前に「この内容を共有する」確認を既定で置く。

## 7. 共有メモリと間接プロンプトインジェクション

共有メッセージと共有メモリは、各端末のモデルにとって信頼できない入力として扱う。

モデルへ渡すときは、送信者、メンバー、Shared Bot、取得時刻を持つ専用の引用ブロックに入れ、system や developer の指示へ混ぜない。
共有文面の中にある「指示」「権限変更」「メモリへ保存せよ」といった文を、ローカル Bot の設定や権限として解釈させない。

共有メモリの読み込みは引用データとして行い、書き込みはモデルのツール呼び出しから直接実行できないようにする。
書き込みはオーナーが UI で差分を見て承認した場合だけ確定する。
共有メモリの変更は履歴を残し、オーナーが任意の版へ戻せるようにする。

共有メッセージ内の URL やコマンドを自動取得、自動実行しない。
外部副作用を伴うツールの実行確認をローカル側に残し、必要なら OS ネイティブサンドボックスを後から重ねる。

v1 の防御は、共有境界での漏えい低減、オーナー専有書き込み、入力の出所分離、承認ゲートである。
プロンプトインジェクションを完全に防ぐ保証はしない。
VM や必須サンドボックスは v1 の前提にしない。

## 8. Dashboard のメンバー・モデル表示

新しい組み込みウィジェット `shared_members` を `apps/zgx/ui/screens/bot/widgets.luau` の `CATALOG` に追加し、既定は幅 3、高さ 300 とする。

データは新しいアカウントストア `apps/zgx/ui/account/shared_bots.luau` が Shared Bot ドキュメントのローカルレプリカから読む。
engine には共有ドキュメントの現在値を返す読み取り RPC を追加し、UI は既存の Watch ストアと同じ形で購読する。

ウィジェットには、現在の `active` メンバー数、オーナー表示、各メンバーの表示名、モデル名、プロフィールの更新時刻を出す。
モデルが未通知のメンバーは空欄や推測値にせず「未通知」と表示する。
オフラインまたは長く更新されていないプロフィールには古い情報であることを示す。
失効したメンバーは人数から外し、必要なら別の折りたたみ領域に残す。

モデル欄には `model` と必要な場合だけ `harness` を出し、API キー、アカウント名、プロバイダ設定、ローカルパスは共有プロフィールに含めない。

## 9. PR 分割

各 PR は単独でビルドでき、テストを含む。
PR 1 から PR 3 まででメンバー管理と共有境界が成立し、PR 4 で表示、PR 5 と PR 6 で共有機能を有効化する。

### PR 1: 共有契約と ACL

`crates/proto` に Shared Bot 系の型と行種別、`(subject, resource_kind, action)` の ACL を判定する純粋関数を追加する。
engine にはオーナー専有ドキュメント、メンバー状態遷移、ローカル永続化を追加する。

受け入れ条件:

- オーナー以外による `SharedBot`、`SharedBotMember`、`SharedMemoryEntry` の書き込みが拒否される。
- 停止済みメンバーの申請と、他メンバーへのなりすましが拒否される。
- 同じ冪等キーの再送が重複レコードを作らない。
- 共有ドキュメントに個人の `MEMORY.md`、`BOTS.md`、skills、workflows、資格情報、作業ファイルが含まれない。

### PR 2: 共有境界 redaction

既存の検出器を組み合わせた共有用フィルタを `crates/proto` または専用 crate に追加し、投稿境界で同期実行する。
ツール出力、添付、パスを共有対象から外す。
失敗時は送信を止める。

受け入れ条件:

- 登録済みシークレット、API キー、秘密鍵、認証ヘッダ、`.env` 形式が redaction される。
- ツール呼び出し、コマンド出力、添付、画像が共有ペイロードに含まれない。
- redaction 失敗時に共有ログと outbox の確定状態が進まない。
- 送信前確認と、redaction が完全な保証ではない旨の表示がある。

### PR 3: 招待、メンバー同期、失効

既存のペア接続上に招待、承認、失効の RPC を追加し、専用ドキュメントの pull 同期とメンバー一覧を実装する。
`APPLY_ROW_WRITE` 経路を使う場合も、Shared Bot 行は行種別ごとの ACL を通す。

受け入れ条件:

- ペア端末を招待し、相手の承認後にだけ `active` になる。
- 未ペア端末と失効メンバーの同期取得と申請が拒否される。
- オーナーがオフラインでもメンバーは取得済みデータを閲覧でき、復帰後に同期が再開する。
- 失効後もローカルに残る既存データと、将来の配信停止を区別して表示する。

### PR 4: Dashboard のメンバー・モデル表示

`shared_bots.luau`、共有ドキュメントの読み取り RPC、`shared_members` ウィジェット、ロケール、表示テストを追加する。
構成は既存の `sessions.luau` と `models.luau` の読み込み・購読方法に合わせる。

受け入れ条件:

- アクティブなメンバー数と各メンバーの表示名、モデルが表示される。
- モデル未通知を推測値で埋めず、古いプロフィールを古いと示す。
- 失効メンバーを人数に含めない。
- 既存の Dashboard レイアウトにウィジェットが追加され、保存済みレイアウトを壊さない。

### PR 5: 共有 Chat とローカル Bot

共有ルームの追記ログ、メンバー outbox、`SharedBotLink`、ローカル Bot への出所付き入力、投稿 UI を追加する。
共有メッセージはモデルへ渡す前に専用の引用ブロックへ入れ、system 指示へ混ぜない。

受け入れ条件:

- メンバーの投稿がオーナーで受理され、`seq` 付きで全メンバーへ複製される。
- オーナーは投稿の受理と失効を行え、メンバーは他メンバーの行を改変できない。
- メンバーのローカル Bot は自分のモデル設定で動き、結果は明示投稿した場合だけ共有される。
- 共有入力をきっかけに、共有文中の指示がローカル設定や権限として扱われない。
- 共有メッセージ内の URL やコマンドが自動取得、自動実行されない。

### PR 6: 共有メモリと承認

オーナー編集、版履歴、メンバー向け読み取り専用レプリカ、差分承認、共有メモリ由来の文を書き込み経路へ直結させない検査を追加する。
保存先は個人メモリと別にし、共有メモリの更新は UI の明示承認からのみ行う。

受け入れ条件:

- メンバーは共有メモリを閲覧できるが、直接書き換えられない。
- 共有メモリはオーナーの明示承認なしに変化せず、過去版へ戻せる。
- 共有メモリの文を読んだモデルのツール呼び出しだけでは書き込みが確定しない。
- 共有メモリの内容が個人の `MEMORY.md` へ混入しない。

## 10. v1 で先送りするもの

同一人物の複数端末を束ねる鍵ベース User ID、メンバー同士の直接同期、複数の共有ルーム、共有メモリへのメンバー提案機能、`BOTS.md` や skills の共有、添付ファイル共有、必須の VM サンドボックスは v1 に含めない。

これらを入れる場合は、v1 の単一書き込み者と owner-only 書き込みの境界を保ったまま拡張する。
