# Shared Bot v2 設計

Status: design for Shared Bot v2（2026-12-31）。
対象は v1 で先送りした 4 領域、すなわち鍵ベースの User ID による複数端末メンバー、メンバーからの共有メモリ編集提案、複数の共有ルーム、オーナー不在時のメンバー間 pull 同期である。

v1 の実装と設計は `docs/design/shared-bot-v1.md` にあり、PR #1254、#1260、#1268、#1270、#1272、#1274 で `main` に入っている。
本書はその上に積む差分だけを定め、v1 の境界を置き換えない。

## 1. 不変条件

v2 でも次の 4 つを守る。

- 共有データの書き込み権威は、1 つの Shared Bot につきオーナー端末 1 台だけとする。
- 共有行はオーナー端末が確定し、メンバー端末は pull 専用レプリカだけを持つ。
- 権限検査は `(subject, resource_kind, action)` の 3 組と `Read | Write | Use` の action のままにする。
- 中央サーバ、アカウントサービス、常時稼働のリレーを導入しない。

v2 で増やす資源種別は `SharedRoom` と `SharedMemoryProposal` の 2 つだけにする。
どちらもコアの共有境界に属し、GitHub その他の外部サービス固有の権限は持ち込まない。
外部サービス連携は v1 と同じくプラグイン、skill、workflow の側で設定する。

User ID は認証と端末の束ねに使うが、共有 Bot のデータを預かる中央の名簿にはしない。
各 Shared Bot のメンバー端末一覧と失効状態は、その Shared Bot のオーナー文書だけが権威を持つ。

## 2. 既存実装との接続

| 領域 | v1 で使っているもの | v2 で足すもの |
| --- | --- | --- |
| 端末の認証 | `crates/sync/src/direct/pairing.rs` の `DirectIdentity`、`PairedDevice`、`DeviceTokens`、証明書ピン留め、`crates/engine/src/peer_links.rs`、`direct_hosts_book.rs` | ユーザー鍵と端末鍵、`DeviceGrant`、既存ペア端末を変更しない端末リンク承認 |
| 共有 Bot のメンバー | `crates/proto/src/shared_bot.rs` の `SharedBotMember`、`SharedSubject`、`check_shared_acl`、`crates/engine/src/shared_bots.rs` の `SharedBotDocFile` | `userId`、`SharedBotMemberDevice`、端末単位の招待と失効、legacy 行の移行 |
| 共有ルーム | `DEFAULT_SHARED_ROOM_ID`、`SharedMessage.room_id`、`SharedMessageDraft.room_id`、共有ログの `seq` | `SharedRoom` 行、ルーム管理 RPC、outbox の `roomId` 保持と blocked 状態 |
| 共有メモリ | `SharedMemoryEntry`、`SharedMemoryRevision`、`PreviewSharedMemoryEdit`、`ApplySharedMemoryEdit`、`RollbackSharedMemoryEntry`、`shared_memory_diff` | `SharedMemoryProposal` 行、提案 RPC、既存の差分承認 UI への接続 |
| レプリカ同期 | `crates/engine/src/shared_bots_sync.rs` の `SharedBotSync`、`PeerLinks::client`、`DocsStore`、`RegistryDoc`、`PullSharedBotDocument`、`PullSharedMemoryDocument` | オーナー署名付きリリース、read-only peer RPC、オーナー到達不能時の候補選択 |
| UI | `apps/zgx/ui/account/shared_bots.luau`、`apps/zgx/ui/screens/bot/widgets.luau`、`apps/zgx/ui/screens/chat/shared.luau` | 端末一覧、ルーム切替、提案一覧、同期元と鮮度の表示 |

既存のペアリング文字列はサーバ証明書の pin と端末ごとの bearer を持つ。
v2 はこれを置き換えず、その上にユーザー鍵と端末鍵の証明を重ねる。

## 3. 鍵ベースの User ID と複数端末

### 3.1 User ID と鍵

**User ID** は、アカウント登録なしで作る Ed25519 のユーザー鍵対から導く公開識別子である。
秘密鍵は**ユーザー鍵**、公開鍵はユーザー公開鍵と呼ぶ。

User ID は `uid:` に続けて `SHA-256("crosspond-user-id-v1\0" || user_public_key)` の小文字 16 進 64 文字を置いた形にする。
ユーザー公開鍵は `DeviceGrant` に含めるので、受け取った側は公開鍵から User ID を再計算して一致を確かめる。

ユーザー鍵は `<data_dir>/identity/user-key` に PKCS#8 DER で置き、ファイル権限を 0600 にする。
既存の `crates/engine/src/runner.rs` と `crates/engine/src/mcp_servers/vault_client.rs` が Ed25519 鍵を PKCS#8 で保存している作りに合わせるが、Vault や runner の鍵を流用せず、用途を分けた専用の保存先にする。
鍵の生成、署名、検証は `crates/engine/src/user_identity.rs` に置き、`ring` の Ed25519 を使う。

ユーザー鍵は 1 台の**保管端末**だけが持ち、他の端末へ配らない。
共有 Bot の書き込みや通常の pull にユーザー鍵は使わない。

### 3.2 端末鍵と DeviceGrant

各端末はユーザー鍵とは別に Ed25519 の**端末鍵**を持ち、`<data_dir>/identity/device-key` に 0600 で保存する。
端末鍵の公開鍵と既存の engine device id を結ぶ証明を **`DeviceGrant`** とする。

`DeviceGrant` は次の項目を canonical JSON にして、ユーザー鍵で署名する。

- `version`、`grantId`、`userId`、`userPublicKey`、`deviceId`
- `devicePublicKey`、`deviceName`、`platform`
- `issuedAt`

署名対象には用途を分けるドメイン接頭辞を付け、プラグイン署名のペイロード形式と混ぜない。
`DeviceGrant` に有効期限は付けない。
失効は証明書の期限ではなく、各 Shared Bot の端末行の状態で判定する。

既存の直接ペアリングの bearer は、接続してきた端末の `peer_device_id` を `PairedDevice.id` から決める。
`DeviceGrant` はその端末 id と端末公開鍵を結ぶが、接続を許可する資格情報そのものにはしない。
共有 Bot のオーナーは、認証済みの `peer_device_id`、端末行、`DeviceGrant` の 3 つが一致したときだけ送信者を受け入れる。

### 3.3 端末のリンク

保管端末がユーザー鍵で新しい端末の `DeviceGrant` を発行する流れを**端末リンク**とする。
端末リンクは既存の直接ペアリングを前提にしないローカル操作で、QR やコピーで渡す短い文字列を使う。

1. 新しい端末が端末鍵を作り、`deviceId`、端末公開鍵、使い捨て nonce、端末名を含む `DeviceLinkOffer` を出す。
2. 保管端末で人が内容を確認し、承認する。
3. 保管端末が nonce と新しい端末の公開鍵を含む `DeviceGrant` に署名し、`DeviceLinkAnswer` として返す。
4. 新しい端末が nonce、自分の端末 id、端末公開鍵、User ID の導出値を検証して grant を保存する。

`DeviceLinkOffer` の受け渡しは QR やコピーで行い、有効期限を短くする。
保管端末は発行した grant の記録を `identity/grants.json` に残し、新しい端末は受け取った grant を端末ローカルの grant 保存に置く。
`DeviceLinkAnswer` にユーザー秘密鍵や既存端末の bearer を入れてはならない。

端末リンクは「この端末鍵がこの User ID のものだ」までしか証明しない。
既存メンバーへ端末を追加する操作は、Shared Bot ごとの端末行の追加として別に承認する。

### 3.4 Shared Bot のメンバー端末モデル

`SharedBot` に `ownerDeviceId` を追加し、その Shared Bot の共有文書を書き込むオーナー端末を 1 台だけ指す。
`SharedBotMember` に `user_id: Option<String>` を追加し、端末の一覧を新しい行 **`SharedBotMemberDevice`** に分ける。

`SharedBotMemberDevice` は `sharedBotId`、`memberId`、`userId`、`deviceId`、`devicePublicKey`、`state`、`grantId`、`linkedAt`、`revokedAt`、`approvedByDeviceId` を持つ。
`state` は v1 の `SharedMemberState` と同じ `invited`、`active`、`revoked` を使う。
端末行はオーナー文書に置き、行種別 `KIND_SHARED_BOT_MEMBER_DEVICES = "sharedBotMemberDevices"` を `crates/proto/src/authority.rs` に追加する。

v1 の `SharedBotMember.peer_device_id` は互換のため残し、そのメンバーの最初の active 端末を入れる。
認証と権限検査は `peer_device_id` の文字列ではなく、認証済み端末 id に対応する `SharedBotMemberDevice` 行を読む。

`SharedSubject` の形は変えない。
engine は検証済みの `SharedBotMember` と `SharedBotMemberDevice` から `memberId`、`peerDeviceId`、`role`、`state` を組み立て、`member.state` と端末行の両方が `active` でなければ拒否する。
`SharedSubject.peer_device_id` には認証済み端末 id を入れるので、`check_shared_acl` の呼び出し側と文字列は v1 のまま使える。
`member_by_device` と `require_current_member` も、`peer_device_id` の直接照合ではなく active な端末行からメンバーを引くように変える。

owner ロールの `Write` は ACL 上許可されたままにするが、engine の書き込みゲートで `subject.peer_device_id == bot.owner_device_id` を要求する。
オーナー User ID の追加端末は owner ロールの read-only レプリカとして読み取りと `Use` だけを行い、共有文書を書き換えない。

Shared Bot の作成時は、オーナーのメンバー行に加えてオーナー端末の端末行を active で作り、`ownerDeviceId` にその端末 id を入れる。
v1 文書の移行時は、既存オーナー行の `peer_device_id` を `ownerDeviceId` の初期値にする。
新規メンバーの招待は、既存のペア端末を選び、その端末が提示した有効な `DeviceGrant` の User ID を採用する。
オーナーは User ID の文字列を自由入力してメンバーを作らない。
最初の招待の承認で、その端末行が active になり、メンバー行も active になる。

同じ User ID の 2 台目以降を既存メンバーに追加するときは、次の両方を要求する。

- そのメンバーの既存 active 端末が署名した `LinkSharedBotDeviceRequest` がある。
- 追加する端末が、新しい直接ペア接続上で端末鍵による使い捨て nonce への署名を示す。

オーナーは User ID、既存端末行、追加端末行、両方の署名、認証済み `peer_device_id` を照合してから端末行を active にする。
ユーザー鍵だけで新しい端末を追加できる経路は作らない。
保管端末を失った第三者がユーザー鍵を手に入れても、既存の active 端末の署名がなければ既存メンバーには追加できない。

### 3.5 端末の失効

**端末失効**は `RevokeSharedBotMemberDevice {sharedBotId, memberId, deviceId}` で行い、その端末行を `revoked` にする。
オーナー端末だけがこの操作を行える。
同じメンバーの他の active 端末はそのまま残る。
最後の active 端末を失効させたメンバーは、メンバー行も `revoked` にする。

失効後は、その端末からの pull、メッセージ投稿、プロフィール更新、メモリ提案、端末追加要求をすべて拒否する。
端末行の `revoked` は終端状態で、同じ grant を使った再招待は拒否する。
再び参加させる場合は新しい端末鍵と新しい `DeviceGrant` を作り、新しい招待として追加する。

Shared Bot の端末失効と、直接ペアリングの bearer 失効は別物である。
Shared Bot の失効は共有 RPC だけを止める。
その端末からオーナー端末への直接接続そのものを切る場合は、既存の `DeviceTokens::revoke` による直接ペアリングの失効も UI から行う。
失効後もメンバー端末に残るレプリカの扱いは v1 と同じで、将来の配信停止であって遠隔消去ではない。

オーナー端末を失効させる場合は、書き込み権威の `ownerDeviceId` ではない追加端末に限る。
権威端末の失効は 3.6 のオーナー端末紛失として扱い、別の端末へ自動で権威を移さない。
v1 の `SharedBotMember` のオーナー行は 1 メンバーであり、書き込み権威の端末は `SharedBot.ownerDeviceId` で 1 台に固定する。
同じオーナー User ID の追加端末は owner ロールの read-only レプリカになり、共有文書への書き込みはしない。

### 3.6 鍵の紛失

ユーザー鍵と端末鍵の紛失は、アカウントサービスなしで次のように扱う。

- **補助端末の端末鍵を失った場合**、残りの active 端末からオーナーに端末失効を依頼し、必要なら直接ペアリングも失効させる。ユーザー鍵は保管端末に残るので、新しい端末を端末リンクできる。
- **保管端末を失い、ユーザー鍵のバックアップがない場合**、同じ User ID で新しい端末をリンクできない。既存の active 端末は持っている grant で動き続けるが、ユーザー鍵で新しい grant を出せない。既存メンバーの端末追加も既存 active 端末の署名とオーナーの端末行追加が要るため、新しい端末を追加できない。共有 Bot からは既存端末を失効させ、必要なら新しい User ID で再招待する。
- **保管端末を失い、ユーザー鍵のローカルバックアップがある場合**、利用者が自分でバックアップを新しい端末の `<data_dir>/identity/user-key` に戻してから起動する。オンラインの鍵復旧サービスや中央のリカバリ窓口は作らない。
- **オーナー端末を失った場合**、その端末が持つ共有文書の権威も失われる。ユーザー鍵のバックアップだけでは共有データは戻らない。バックアップしたオーナーデータを新しい端末に復元する場合も、オーナーがローカルで明示的に新しい epoch を開始し、過去のレプリカを新しい権威として自動採用しない。

失効した端末がユーザー鍵を持っていた場合、その端末は失効前に発行した grant を持ち出せる。
すでに端末行に登録されて active な端末はオーナーが個別に失効させる。
登録されていない端末は、端末追加に既存 active 端末の署名が必要なので追加できない。
ユーザー鍵が漏えいしたときは、その User ID の全端末を失効させ、新しい User ID を作る。

### 3.7 v1 データの移行

v1 の `SharedBotMember` と `shared-bot.json` はそのまま読めるようにする。
`user_id` がなく、端末行がないメンバーは、既存の `peer_device_id` を `legacy: true` の端末行 1 行に変換して読む。
`LocalSharedMembership` にも `deviceId` と `userId` を省略可能な項目として追加し、v1 の `membership.json` は従来の端末 1 台のまま読む。

legacy メンバーは v1 と同じくその端末 1 台だけで動く。
移行時にユーザー鍵を自動生成しない。
legacy 端末が `DeviceGrant` を提示し、オーナーがローカル UI で紐付けを承認したときだけ、そのメンバーに `user_id` と通常の端末行を付ける。
承認までは v2 の端末追加、提案の新経路、peer 同期の署名対象にはならない。

## 4. 複数の共有ルーム

`SharedRoom` をオーナー文書の行として追加する。
行種別は `KIND_SHARED_ROOMS = "sharedRooms"`、ACL の資源種別は `SharedRoom` とする。

`SharedRoom` は `id`、`sharedBotId`、`title`、`createdAt`、`updatedAt`、`archivedAt: Option<DateTime<Utc>>` を持つ。
ルーム id は `MAX_SHARED_ROOM_ID = 64` の安全な 1 パスセグメントとし、`valid_shared_bot_id` と同じ文字規則で検査する。
v1 の `DEFAULT_SHARED_ROOM_ID = "shared"` を既定ルームの id として残す。

`SharedRoom` の ACL は、オーナーが `Read`、`Write`、`Use`、メンバーが `Read` と `Use` とする。
ルームの作成、名前変更、アーカイブはオーナーだけが行う。
ルームごとのメンバー一覧やロールは v2 では持たず、Shared Bot の active メンバー全員が全ルームを読める。
ルーム単位の権限が必要になった場合は、`SharedRoom` の `subject` と resource の対応を増やして拡張する。

v1 の文書を読んだとき、ルーム行がなければ `id = "shared"`、`title = "Shared"` の既定ルームを 1 つ補う。
v1 の既存メッセージはすべて `room_id = "shared"` なので、そのまま既定ルームに入る。

`SharedMessage.seq` は v1 と同じく Shared Bot 全体で単調増加させる。
部屋ごとに `seq` を分けると、複数ルームをまとめて読む側と既存ログの順序が変わるためである。
クライアントは `roomId` で表示を分け、送信順は Shared Bot 全体の `seq` で決める。

投稿の受理時に、オーナーは `roomId` が存在し、アーカイブされていないことを検査する。
`replyTo` がある場合は、同じルームの既存メッセージを指すことを検査する。
存在しないルーム、アーカイブ済みルーム、他ルームへの返信を指す投稿は本文を確定せず拒否する。

`SharedOutboxItem` に `room_id` を追加し、v1 の未知フィールド省略時は `"shared"` にする。
`EnqueueSharedOutboxItem` は `roomId` を保存し、`SharedBotSync::flush_outbox_once` は v1 の固定値ではなく item の `room_id` を送る。
`SharedOutboxState` に `blocked` を追加し、オーナーがアーカイブ済みルームや削除済みルームを理由に拒否した item は自動再送を止める。
利用者は item を編集して別ルームへ移すか破棄するまで、同じ item を繰り返し送らない。

RPC は `CreateSharedRoom`、`UpdateSharedRoom`、`SetSharedRoomArchived` をオーナーのローカル操作として追加する。
共有文書の view に `rooms` を追加し、既存の Shared Bot 画面にルーム切替とルーム管理を追加する。

## 5. 共有メモリの編集提案

メンバーは共有メモリの行を直接書き換えられない。
v2 では、メンバーが**共有メモリ編集提案**を出し、オーナーが既存の差分承認 UI で承認したときだけ、オーナーの `SharedMemoryEntry` が更新される。

`SharedMemoryProposal` をオーナー文書の行として追加する。
行種別は `KIND_SHARED_MEMORY_PROPOSALS = "sharedMemoryProposals"`、ACL の資源種別は `SharedMemoryProposal` とする。

提案は `id`、`key`、`body`、`baseRevision: Option<u64>`、`note`、`authorMemberId`、`authorDeviceId`、`state`、`createdAt`、`resolvedAt`、`resolvedByDeviceId`、`acceptedRevision: Option<u64>`、`editedByOwner: bool` を持つ。
`state` は `open`、`accepted`、`declined`、`withdrawn` とする。
`key` と `body` は対象の共有メモリ項目と同じ形で、既存項目を更新する提案と新規項目を作る提案の両方を扱う。
提案は個人の `MEMORY.md` を読まず、共有メモリ文書の現在値だけを基準にする。

ACL は既存の triple のまま、資源種別 `SharedMemoryProposal` をメンバーに `Read`、`Write`、`Use`、オーナーにすべて許可する。
ここでのメンバーの `Write` は提案行の申請だけを意味し、`SharedMemory` の `Write` をメンバーに与えるものではない。
`check_shared_acl` は `SharedMemory` に対するメンバーの `Write` を引き続き拒否し、`write_memory_entry` と `rollback_memory_entry` はオーナー subject だけを通す。

提案の提出は `SubmitSharedMemoryProposal {sharedBotId, idempotencyKey, key, body, baseRevision?, note?}` をメンバー端末からオーナーへ送る。
オーナーは認証済みメンバーと端末を検査し、提案者を `authorMemberId` と `authorDeviceId` に固定する。
同じ `(memberId, idempotencyKey)` の再送は同じ提案を返し、本文や key が違う再送は拒否する。
提出時は v1 の共有境界 redaction を送信側とオーナー側の 2 箇所で実行し、保存する提案本文は redaction 後のものだけにする。
redaction が失敗した提案は保存せず、idempotency key も消費しない。

提案はローカル Bot のモデルツールから直接提出させない。
`SubmitSharedMemoryProposal` はメンバー端末のアプリ操作からのみ送り、モデルの出力をそのまま RPC 引数に写す自動経路を作らない。
共有メモリを読んだモデルが「提案を送れ」「承認せよ」と出力しても、送信と承認は利用者の UI 操作を必ず通る。

オーナー側の UI は、open の提案を選んだときに既存の `PreviewSharedMemoryEdit` と同じ差分表示へ遷移する。
差分は現在の `SharedMemoryEntry` と提案本文から `shared_memory_diff` で作り、提案時の `baseRevision` が現在の revision と違う場合は古い提案であることを表示する。
オーナーは提案本文をそのまま承認してもよく、編集してから承認してもよい。
承認は既存の `ApplySharedMemoryEdit {sharedBotId, key, body, approved: true, baseRevision, proposalId?}` に `proposalId` を追加して行う。

`ApplySharedMemoryEdit` は引き続き `require_local()` と `approved: true` を要求し、`baseRevision` が現在の revision と一致しなければ拒否する。
`proposalId` がある場合は、提案が `open` で、対象の Shared Bot に属することを確認し、コミットが成功したら提案を `accepted` にして `acceptedRevision` と `resolvedByDeviceId` を記録する。
提案本文と承認した本文が違う場合は、`editedByOwner` を真にして同じく記録する。
拒否は `DeclineSharedMemoryProposal`、提案者による取り下げは `WithdrawSharedMemoryProposal` で行い、どちらも終端状態にする。
`open` 以外の提案への `proposalId` 付き承認は拒否する。

提案の検査は、v1 で入れた「共有メモリ由来の文を書き込み経路へ直結させない」規則をそのまま通る。
提案の文を読んだモデルは、提案を承認する RPC も `write_memory_entry` も呼べない。
共有メモリの更新は、オーナーが `ApplySharedMemoryEdit` の差分を見てローカルで承認したときだけ確定する。
確定後は v1 の履歴に通常の revision として残り、`RollbackSharedMemoryEntry` で戻せる。

## 6. メンバー間の pull 同期

### 6.1 署名付きリリース

オーナー端末は、共有文書と共有メモリ文書の現在値を 1 つの**リリース**としてまとめ、オーナー端末の端末鍵で署名する。
**`SharedBotRelease`** は、両方の文書のスナップショットを 1 つの世代として結ぶ。

リリースは `sharedBotId`、`epoch`、`generation`、`ownerDeviceId`、`ownerUserId`、`issuedAt`、`botDigest`、`memoryDigest`、スナップショットのバイト列、署名を持つ。
`botDigest` と `memoryDigest` はそれぞれのスナップショットのハッシュで、署名は両方の digest とヘッダを含む。
文書のうち片方だけが新しくなる場合も、オーナーは現在の両方をその世代のリリースとして署名する。
レプリカは片方だけの更新を採用しない。

オーナーは書き込みを確定するたびに `generation` を 1 増やし、現在の両文書をまとめたリリースを作る。
書き込みの途中で落ちてリリースだけが古い場合は、次のリリース作成時に現在の文書から新しい世代を作り直す。
未署名の文書や、リリースと digest が合わない文書を peer に配らない。

招待の承認応答は、オーナーの `userId` とオーナー端末の `DeviceGrant` を含める。
メンバー端末は、招待を承認した時点の直接接続でオーナーの `userId`、`ownerDeviceId`、オーナー端末の公開鍵を信頼の起点として `membership.json` に保存する。
受け取ったリリースは、この起点の User ID と端末 id に一致する `DeviceGrant`、端末鍵の署名、両方の digest、現在より新しい世代の 4 つを確認してから保存する。
同じ epoch と同じ generation で digest が違うリリースは、オーナーの二重署名として扱い、採用せずに警告を出す。

`epoch` はオーナー端末の通常運用では変わらない。
オーナーがバックアップから新しい端末で権威を再開するときだけ、オーナーがローカルで明示的に新しい epoch を切り、メンバーは直接オーナーから新しい epoch を受け取ったときだけ切り替える。
peer から受け取った新しい epoch を自動採用してはならない。

### 6.2 peer の read-only 配信

active なメンバー端末は、自分が検証して保存したリリースを、直接ペアリング済みの他の端末へ配ってよい。
この配信を**peer 配信**と呼ぶ。
peer は共有データの書き込み権威を持たず、持っている署名付きリリースを返すだけのキャッシュである。

RPC は `PullSharedBotReplica {sharedBotId, haveEpoch?, haveGeneration?}` を追加する。
応答は、利用可能なら検証済みの `SharedBotRelease` とその世代、変わっていなければ `unchanged`、持っていなければ `unavailable` を返す。
peer はこの RPC で書き込みを受け付けない。
投稿、プロフィール、提案、メモリ変更の転送経路を peer に作らない。

peer 配信のサーバ側は、呼び出し元の認証済み `peer_device_id` が、自分が持つ最新の検証済みリリースの端末一覧で active なメンバー端末であることを確認する。
未知の端末、招待中、失効済みの端末にはリリースを返さない。
Shared Bot のメンバーであることは、直接ペアリングの代わりにはならない。
peer 配信は既存の `PeerLinks` と `direct-hosts.json` に既にあるピン留め済みの直接リンクだけを使い、共有メンバーだからという理由で新しいペアリングを自動生成しない。

メンバー同士は、互いが直接ペアリング済みであれば、オーナーがオフラインでも相手の端末から新しいリリースを取得できる。
直接ペアリング済みの相手がオンラインでなければ取得できず、取得済みのローカルレプリカだけが残る。
中央の rendezvous や DHT は追加しない。

### 6.3 メンバー端末の取得順序

`SharedBotSync::tick` は、まず v1 と同じくオーナー端末から pull する。
オーナーが到達不能なトランスポートエラーやタイムアウトのときだけ、peer 配信へフォールバックする。

フォールバックの候補は、最新の検証済みリリースで active なメンバー端末のうち、自分自身とオーナーを除き、`PeerLinks::has_peer` が真の端末だけにする。
候補が複数あるときは、取得したリリースの `epoch` と `generation` が最も新しい有効なものを選ぶ。
peer から得たリリースも 6.1 の検証を通し、現在の世代を後退させるものは捨てる。

オーナーから明示的な失効拒否が返った場合は、peer へフォールバックしない。
権威であるオーナーの拒否を、古いコピーを持つ peer で覆さないためである。
peer から取得した新しいリリースに自分の端末行の失効が含まれていれば、v1 の失効と同じく同期を止め、ローカル状態を `revoked` にする。

投稿の outbox は peer へ転送しない。
オーナーがオフラインの間も、メンバーは outbox に投稿を貯め、取得済みリリースを読める。
オーナーが復帰したら、v1 の `flush_outbox_once` がオーナーへ直接送る。
peer が投稿を代理受理することはない。

失効の反映は、端末が新しいリリースを取得するまでの間は遅れる。
v1 と同じく、失効は将来の配信停止であり、すでに端末に残ったデータの遠隔消去ではない。
peer 配信のサーバも、自分が知っている最新リリースの端末一覧で判定するため、オーナーの新しい失効リリースを受け取るまでは古い一覧で判定する。

UI は共有 Bot の画面に、最後に取得したリリースの世代、取得時刻、取得元がオーナーか peer か、古くなっているかを表示する。
オフラインで peer からも取得できないときは、取得済みデータを読み取り専用のまま表示する。

## 7. UI への反映

共有 Bot の既存画面と `apps/zgx/ui/account/shared_bots.luau` のストアを拡張する。

- オーナー画面にメンバーごとの端末一覧、grant の User ID、端末の状態、端末単位の失効ボタンを出す。
- メンバー画面に自分の端末一覧と、端末リンクの QR またはコピー文字列、直接ペアリングも失効させる導線を出す。
- 共有 Chat にルーム切替とルーム管理を追加し、アーカイブ済みルームを読み取り専用にする。
- 共有メモリ画面に open の提案一覧を追加し、選択した提案を既存の差分承認画面へ渡す。差分は現在のメモリに対する実際の差分を表示し、古い提案であることも表示する。
- 共有 Bot の同期状態に取得元と鮮度を出す。

モデル欄やプロフィールに User ID の秘密鍵、端末鍵、grant の署名、直接ペアリングの bearer を表示しない。
端末一覧に出すのは、端末名、User ID の表示用短縮値、端末 id、状態、最終更新時刻までとする。

## 8. PR 分割

各 PR は単独でビルドでき、テストを含む。
PR 1 は v1 の Shared Bot 文書形式を変えずに実装できるので、v2 の最初の PR にできる。
依存関係は各節に書き、後続 PR は先行 PR が `main` にある前提で小さく積む。

### PR 1: User ID の鍵と端末リンク

`crates/proto` に `UserId`、`DeviceGrant`、`DeviceLinkOffer`、`DeviceLinkAnswer` のワイヤ型を追加する。
`crates/engine/src/user_identity.rs` に Ed25519 のユーザー鍵、端末鍵、grant の署名と検証、`identity/` 配下の 0600 保存を追加する。
ローカル RPC として、User ID の作成と取得、リンク offer の作成、保管端末での offer 承認、新しい端末での answer 受け入れ、端末 grant の一覧取得を追加する。

受け入れ条件:

- ユーザー鍵から導いた User ID を公開鍵から再計算して検証できる。
- `DeviceLinkOffer` と `DeviceLinkAnswer` の nonce、端末 id、端末公開鍵、User ID のどれか 1 つでも違えば grant を保存しない。
- grant の署名対象にドメイン接頭辞が入り、プラグイン署名や他の用途の署名と相互に使えない。
- `DeviceLinkAnswer`、grant、ログのどこにもユーザー秘密鍵と端末秘密鍵が出てこない。
- ユーザー鍵と端末鍵のファイル権限が 0600 で、既存の秘密鍵保存の扱いと一致する。
- 保管端末がない場合に新しい grant を発行できないことをテストで確認する。

### PR 2: メンバー端末モデルと端末単位の招待・失効

PR 1 に依存する。
`SharedBotMember` に `userId` を追加し、`SharedBotMemberDevice` と行種別、共有文書ファイルの端末一覧を追加する。
招待、承認、端末追加、端末失効の RPC と永続化を追加し、`SharedSubject` を認証済み端末行から組み立てる。
v1 文書の legacy 移行と、legacy 端末を grant に紐付けるローカル承認を追加する。
オーナー画面とメンバー画面に端末一覧と失効操作を追加する。

受け入れ条件:

- 既存の v1 文書がそのまま読め、既存メンバーは従来の 1 端末のまま動く。
- 同じ User ID の 2 台の端末が 1 メンバーに束ねられ、2 台目は既存 active 端末の署名と新しい端末の端末鍵署名の両方があるときだけ active になる。
- ユーザー鍵だけで既存メンバーに端末を追加する要求が拒否される。
- 端末を 1 台失効させても同じメンバーの他の端末は pull と投稿を続けられ、失効端末の全共有 RPC が拒否される。
- 最後の active 端末を失効させるとメンバー行も `revoked` になる。
- 書き込み権威の `ownerDeviceId` の端末を失効させる要求が拒否され、2 台目のオーナー端末は read-only レプリカとして扱われ、失効できるのは追加端末だけである。
- owner ロールでも `ownerDeviceId` ではない端末からの共有文書書き込みが拒否される。
- 端末失効と直接ペアリングの bearer 失効が別操作であり、UI が両方を区別して表示する。
- 認証済み `peer_device_id` と端末行の `deviceId` が違う要求が、本文を保存する前に拒否される。

### PR 3: 複数の共有ルーム

v1 にのみ依存し、PR 2 と並行して実装できる。
`SharedRoom`、行種別 `sharedRooms`、ACL の資源種別 `SharedRoom`、共有文書の `rooms`、ルーム管理 RPC を追加する。
`SharedMessageDraft` と `SharedOutboxItem` の `roomId` を end-to-end で扱い、outbox を固定の `"shared"` から外す。
v1 文書の既定ルーム補完、返信の同一ルーム検査、アーカイブ済みルームへの投稿拒否と outbox の blocked 状態を追加する。
共有 Chat のルーム切替とルーム管理 UI を追加する。

受け入れ条件:

- v1 の既存データが既定ルーム `shared` の 1 ルームとして表示される。
- 複数ルームのメッセージが混ざらず、`seq` は Shared Bot 全体で単調増加する。
- 別ルームのメッセージを指す `replyTo` と、存在しないルームへの投稿が拒否され、`seq` を消費しない。
- アーカイブ済みルームへの新規投稿が拒否され、そのルーム宛ての pending outbox item は自動再送されない。
- outbox item の `roomId` が再起動後も保たれ、flush が元のルームへ送る。
- ルームの作成、名前変更、アーカイブをメンバーが実行できない。
- メンバーは active な全ルームを読めるが、`SharedRoom` の `Write` は持たない。

### PR 4: 共有メモリ編集提案

PR 2 と v1 PR 6 に依存する。
`SharedMemoryProposal`、行種別、ACL の資源種別を追加し、提案行を共有文書のスナップショットと view に含める。
`SubmitSharedMemoryProposal`、`DeclineSharedMemoryProposal`、`WithdrawSharedMemoryProposal` を追加し、`ApplySharedMemoryEdit` に任意の `proposalId` を追加する。
提案本文に v1 の redaction を送信側とオーナー側で実行し、提案一覧から既存の `PreviewSharedMemoryEdit` 差分画面へ遷移する UI を追加する。

受け入れ条件:

- メンバーが `SharedMemory` の行を直接書き換える要求と、`SharedMemory` の `Write` を必要とする RPC が引き続き拒否される。
- 提案を提出しても、オーナーが `ApplySharedMemoryEdit` を `approved: true` で実行するまで `SharedMemoryEntry` と履歴が変わらない。
- 提案の `baseRevision` が現在と違うとき、UI が古い提案として表示し、現在値との差分を表示する。
- `ApplySharedMemoryEdit` の `baseRevision` 不一致が拒否され、承認成功時だけ提案が `accepted` になり `acceptedRevision` が付く。
- 同じ idempotency key の再送が同じ提案を返し、本文が違う再送が拒否される。
- `declined` と `withdrawn` の提案を `proposalId` 付きで承認できない。
- 提案本文を読んだモデルの出力だけでは提出も承認も確定しない。
- 提案行が pull 専用レプリカに複製されるが、レプリカ側では提案もメモリも変更できない。

### PR 5: 署名付きリリースと peer 配信

PR 1、PR 2、PR 3、PR 4 に依存する。
`SharedBotRelease` と署名検証を追加し、オーナー端末が世代付きの両文書スナップショットを端末鍵で署名して保存する。
メンバー端末の `membership.json` にオーナーの User ID、端末 id、端末公開鍵の信頼起点を保存する。
`PullSharedBotReplica` を追加し、検証済みリリースだけを、最新リリース上で active な直接ペア済み端末へ返す read-only の peer 配信を実装する。

受け入れ条件:

- オーナーの端末鍵署名と両文書の digest が一致しないリリースをメンバーが採用しない。
- 信頼起点と違う User ID、端末 id、端末公開鍵のリリースを採用しない。
- 同じ epoch で世代が古いリリース、または同じ世代で digest が違うリリースを現在のレプリカへ上書きしない。
- peer 配信の要求元が最新リリースの端末一覧で active でない場合、未知の端末の場合、直接ペアリングがない場合にリリースを返さない。
- peer 配信 RPC が投稿、プロフィール、提案、メモリの書き込みを受け付けない。
- 新しい epoch を peer から受け取っても自動採用しない。
- v1 の legacy Shared Bot は移行されるまで従来のオーナー pull だけを使い、peer 配信の対象にならない。

### PR 6: オーナー不在時の peer フォールバックと同期 UI

PR 5 に依存する。
`SharedBotSync` にオーナー到達不能時の peer 候補選択と検証済みリリースの取得を追加する。
候補は active メンバー端末かつ `PeerLinks::has_peer` が真の端末に限り、最も新しい有効な世代を採用する。
同期元と鮮度の UI を追加する。

受け入れ条件:

- オーナー端末を止めても、直接ペア済みの active メンバー端末がオンラインなら、別のメンバー端末がその peer から新しい共有ルーム、メッセージ、共有メモリ、提案を取得できる。
- オーナーから失効拒否が返った場合、peer へフォールバックせず同期を止める。
- peer から取得した新しいリリースに自分の端末の失効が含まれる場合、同期を止めてローカル状態を `revoked` にする。
- peer が改ざんしたリリース、世代を戻すリリース、別のオーナーのリリースを返した場合、採用せず現在のレプリカを残す。
- オーナーがオフラインの間も outbox はローカルに残り、peer へ転送されない。オーナー復帰後、v1 の flush がオーナーへ直接送る。
- peer が 1 台もオンラインでない場合、取得済みのローカルレプリカを読み取り専用で表示する。
- UI が取得元をオーナーか peer かで区別し、最後に検証した世代と時刻、古くなっているかを表示する。
- 中央サーバや自動生成のメンバー間ペアリングなしで、上記の 2 台以上のメンバー端末テストが通る。

## 9. v2 でも先送りするもの

ルームごとのメンバーシップとロール、共有メモリのルーム別分割、提案の自動マージ、モデルによる提案の自動提出や自動承認、複数書き込み者の CRDT、peer による投稿の代理受理、中央サーバやアカウントによる鍵復旧、メンバー間ペアリングの自動設定、添付ファイルや `BOTS.md`、skills、workflows の共有は v2 に含めない。

これらを入れる場合も、オーナー 1 端末の書き込み権威、`(subject, resource_kind, action)` の ACL、pull 専用レプリカ、既存の直接ペアリングと証明書ピン留めを土台にする。
