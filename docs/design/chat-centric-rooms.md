# chat主役モデル（部屋とボット参加者）設計 spec-report

対象: issue crcrworks/crosspond#917。現行 checkout は `4fb8bd4b2` 時点。
目的: ボット間メッセージと chat のモデルを「ボット主役（各ボットの持ち物としての chat とメール）」から「chat主役（部屋にユーザーとボットが参加する）」へ作り替える設計を確定し、実装の最小単位と検証方法を spec-review に渡す。

---

## 0. 推奨案（要約）

1. **top-level chat を「部屋（Room）」にする。** 部屋は1つの共有トランスクリプトを持ち、参加者はユーザー（暗黙・常に1人）と、招待されたボット群。ボットは部屋の所有物ではなく参加者で、同じボットが複数の部屋に同時に参加できる。ボット自身の「ホーム」はチャットではなくプロフィール/ダッシュボード面になる。
2. **既存の collaboration を特別扱いから外し、全 chat が部屋の機能（招待・退出・kick・複数ボット発言）を持つ。** collaboration ledger／専用チャット種別・`collaboration_say` 系は移行後に廃止し、部屋の一般操作へ統合する。ただし移行中は既存 collaboration の chat id・トランスクリプト・メンバーを保つ。
3. **発言者は decision wake で決める。** 宛先指定は必須にしない。`@handle`・ボットの発言への返信・招待・作業完了通知など「強い合図」は decision を通さず必ずそのボットを起こす。それ以外は安価な decision モデルが「参加者プロフィール＋部屋の文脈」だけから起こす候補を選び、起こされたボット自身が「発言／短い同意や補足／沈黙」を選ぶ。複数ボットの同時発言は許容するが、逐語重複は抑止する。
4. **重複表示を構造的に消す。** 1メッセージは1つの部屋トランスクリプトに1回だけ書く。送信側チャットへの `BotMail` ミラー、返信を別チャットの新ターンとして運ぶ経路、受けたボットにユーザー向け再説明を強いる `[result for …]`／collaboration outcome の転記をやめる。返信必須の expectation は「部屋での通常発言」に置き換え、必要なときだけ限定的な「回答待ち」を残す。
5. **重い作業は従来どおり thread/task に逃がす。** 部屋のターンは軽量な「会話ターン」、thread/task はフル文脈の「作業ターン」に分離する。部屋には作業結果を短く戻す（または作業カードの参照を1つ置く）だけにする。
6. **UI は zeron 式の chat 中心に戻す。** デスクトップのサイドバーは top-level の部屋一覧（参加者アバター付き）、ボットは別のディレクトリ／プロフィール画面へ。モバイルも Bots セクションを廃止し、部屋一覧＋部屋ヘッダーの参加者／招待シート＋ボットプロフィールにする。
7. **段階分割は「単一トランスクリプト化と参加者モデル」→「decision wake と効率化」→「移行」→「デスクトップ UI」→「モバイル UI」→「旧経路削除・実測調整」。** 最初の最小単位は「部屋の参加者モデル＋1部屋1トランスクリプトで発言・招待・退出・kick が動く」こと。

---

## 1. 現行コードで確認した事実

### 1.1 ボット間メッセージの返信必須性

返信は**コードでハードに強制されてはいない**が、複数の既定挙動が重なって「事実上必須」になっている。

| 経路 | 根拠（現行コード） | 実態 | 返信不要にできる条件 |
| --- | --- | --- | --- |
| `message_bot`（ボット間メール） | `crates/engine/src/rpc/bots.rs` `message_bot`（約1999–2290、`expects_reply` 2018、`request_block` 生成）／`crates/engine/src/bot_turns.rs`（約559–570で expectation block 付与） | 送信はターンキューに積むだけで sender には返信不要を明示しない。`expects_reply: true` のときだけ durable な `ReplyExpectation` を作り、受信ターンに `[reply requested: <id>]` を付ける。受信側は `message_bot reply:true` で答えるか `decline_reply` で断る。断らず沈黙すると expectation は残る | `expects_reply=false`（既定）なら返信を構造的には期待しない。ただしプロンプトは「`[message from …]` には `reply: true` で答える」と教え、ツール説明も「その答えは `[reply from …]` として戻る」と書く（`crates/engine/src/bots.rs` `OTHER_BOTS` 約51–110、`crates/mcp/src/tools.rs` `MESSAGE_BOT_DESCRIPTION` 約1680–1705） |
| 返信待ち expectation | `crates/proto/src/reply_expectation.rs` `request_block`（約234–248）「Silence is not a decline: it keeps the wait open」／`crates/engine/src/reply_expectations.rs` watchdog（約500–640） | `expects_reply=true` の依頼は「答える」か「辞退する」のどちらかが事実上必須。放置すると30分窓で `[owed]` ターンが依頼元ボットを起こし続ける。ただし受信側のターンをブロックしたり、回答を拒否して失敗にしたりはしない | `decline_reply` で明示辞退する、依頼元が `cancel_reply` する、メッセージが undeliverable になる、で閉じる。`decline` も `cancel` もせず沈黙し続けることも技術的には可能（その場合 `[owed]` が繰り返される） |
| `send_message`（チャット間送信） | `crates/proto/src/agent_messages.rs` の routing header: `REPLY = ". Reply to it with the Crosspond \`send_message\` tool, chat "`（10行）／`crates/engine/src/rpc/agent_gate.rs` `attributed`（約450–500） | 既定のヘッダーが「これに `send_message` で返信せよ」と明示する。`notice: true` のときだけ `NOTICE`（「no reply is needed, and none should be sent」）に変わる。`delegated`（親→子スレッド）や thread→親は自動的に Delegated/Notice になる | `send_message` に `notice: true` を付ける。または親子 thread の関係で自動的に Notice/Delegated になる。 |
| collaboration thread | `crates/proto/src/collaboration.rs` `prompt`（約260–330）「A turn is addressed to exactly one bot」「Only a named addressee wakes a bot」「If you will not join, call collaboration_decline — the host is told as a turn, never by silence」／`crates/engine/src/rpc/collaborations.rs` `close_collaboration`（約566–615） | 発言のたびに `collaboration_say` で**必ず1人の相手を指名**する構造。指名しない発言は誰も起こさず存在しない。招待も辞退を返すのが前提で、沈黙はホストを待たせる。さらに host が閉じる際、`outcomeMode` が `input` ならホスト自身の会話へ報告ターン、`passthrough` でも thread の最後の言葉をホスト会話へ転記する（`crates/engine/src/doc_host.rs` `tell_host_of_closed_collaboration` 約2805–2905、`crates/engine/src/collaborations.rs` `passthrough_surface` 約524–543） | 構造的な返信不要条件はない（prompt 上も「decline は返すが沈黙は残る」）。turn budget（既定12連続ボットターン）で暴走だけ止める（`crates/proto/src/collaboration.rs` `DEFAULT_TURN_BUDGET`） |
| mention | `crates/engine/src/bot_mentions.rs`（`supervisor` 約330–435、`post` 約438–490） | ボットの通常ターン終了を待ち、その最終発言を**命名元チャットへ `BotReply` としてコピー**する。ボット自身のチャットにも同じ最終発言がアシスタント発言として残る | mention 自体が「答えを戻す」機能なので、返信不要にしたい場合は mention を使わない以外にない |

**結論（基準1）:** 返信は「必須」ではない。`message_bot` は既定で `expects_reply=false`、`send_message` は `notice` で一方向にできるし、expectation も declined/cancelled で閉じられる。しかし (a) `send_message` の既定ヘッダーが返信を指示する、(b) `message_bot` のツール説明・ボットプロンプトが返信を前提に案内する、(c) `expects_reply` の依頼は回答か辞退が事実上必須で `[owed]` が見張る、(d) collaboration は指名必須・辞退必須で、これらが重なって「ボット間は返信するもの」という運用上の必須性を作っている。一方向の連絡は `notice: true` か `expects_reply=false` の黙認に依存しており、第一級の「返信しない」モデルがない。

### 1.2 別ボットの送受信が重複表示される現行経路

1. **送信元チャットへの `BotMail` ミラー（二重表示の主因）**
   - `message_bot` は受信側の chat にターンを積むだけでなく、`crates/engine/src/rpc/bots.rs`（約2216）から `DocHost::push_bot_mail`（`crates/engine/src/doc_host.rs` 約1509–1558）を呼び、**送信元チャットのトランスクリプトに `system` 行／`MessagePart::BotMail` を書き込む**。
   - 表示側はデスクトップ `apps/zgx/src/chat.rs`（約6770–6780、テスト `sent_mail_is_the_senders_row_with_the_chat_it_went_to` 10400付近）で送信メールを「送信ボットのカード＋送り先リンク」として描く。受信側チャットには `[message from A]` が A のスピーカーカードとして描かれる（同 `chat.rs` 約6559–6635）。したがって同じ本文が「A のチャット（送信カード）」と「B のチャット（受信カード）」の両方に出る。
   - 返信でも同じことが起きる。B が `message_bot reply:true` を呼ぶと、B のチャットに B の送信 `BotMail` が書かれ、A のチャットには `[reply from B]` ターンが積まれて B のスピーカーカードとして描かれる（`doc_host.rs` `push_bot_mail`、`rpc/bots.rs` の `TurnLabel::Reply` enqueue、`chat.rs` の `mail = "reply"` 描画）。加えて A は `[reply from B]` で起きるので、A 自身がユーザー向けにアシスタント発言で要約・再説明し、A のチャットには「B の返信カード＋A の再説明」が並ぶ。
2. **`send_message` のチャット間送受信**
   - `crates/mcp/src/tools.rs` の `send_message` は送信側で `outgoing_row`（モバイル `crates/mobile/src/layout/rows.rs` 約656／デスクトップ `chat.rs` の outgoing 描画）として送信内容を表示し、受信側では `agent_message` ヘッダーを剥がして送信元付き本文として表示する（`chat.rs` 約6640–6690、テスト `a_message_from_another_chat_says_who_over_its_words` 10435付近）。返信も同様に両側に残り、受けたボットがさらにユーザー向けに説明すると重なる。
3. **スレッド結果と再説明の強制**
   - `crates/engine/src/bot_threads.rs` `report`（約765–795）は子スレッドの最終発言を引用した `[result for …]` ターンを親チャットへ積む。親向け本文 `crates/proto/src/bot_thread.rs` `result_body`（約354–399）は「Answer your person from this: they have not seen the thread, so what matters is the outcome in your own words」と明示的に**再説明を指示**する。子スレッドのチャット自体にも同じ最終発言が残るため、チャットを見比べると同じ内容が二度ある。
   - 子→親への `send_message` は `agent_gate.rs`（約477–487）で Notice になるが、親が結果ターンを受けて報告する流れ自体は残る。
4. **mention の返信コピー**
   - `crates/engine/src/bot_mentions.rs` `post`（約438–485）が、ボット自身のチャットの最終発言を命名元チャットへ `MessagePart::BotReply` として書く。ボットのチャットにも同じアシスタント発言があるので二重。命名元チャット側で見えるのは意図した UX だが、ボットのチャットも読むと重複する。
5. **collaboration の成果転記／再説明**
   - collaboration は共有スレッドに全発言を残す一方、閉じると `outcomeMode: input` ではホストの**別チャット**に `[collaboration closed: …]` ターン（最後の発言と要約指示）を積み、`passthrough` ではホストの別チャットへ最後の発言を `push_engine_message` で転記する（`doc_host.rs` `tell_host_of_closed_collaboration` 約2853–2895）。共有スレッドとホストのチャットの両方に同じ内容が現れ得る。`collaboration.rs` の prompt 自体が「what you say here stays here, nothing is copied into your conversation」と書いているが、close の outcome 転記がその例外を生んでいる。

**結論（基準2）:** 重複は (1) `push_bot_mail` の送信側ミラー、(2) 返信を相手チャットの新ターンとして起こし、受けたボットにユーザー向け再説明させる経路、(3) `send_message` の両側送受信＋再説明、(4) mention の `BotReply` コピー、(5) thread result の「あなたがユーザーに説明し直す」指示、(6) collaboration close の outcome 転記、の組み合わせで生じている。根因は「ボットの会話が私的で、共有面がなく、メッセージが別会話へ転送され、受け手が説明し直す」モデルにある。共有トランスクリプトを1つにすれば、これらは「表示転送」ではなく「1回の発言」に置き換わる。

---

## 2. 参加者モデル（chat を部屋、ユーザーとボットを参加者）

### 2.1 用語と基本原則

- **部屋（Room）**: 既存の top-level `Chat`。既存の `chat` 行・トランスクリプト・sync・worktree/task 連携をそのまま使う。特別な「collaboration thread」種別は廃止し、全 top-level chat が同じ参加者機能を持つ。
- **スレッド（Thread）**: 作業の実行コンテキスト。従来の `BotChatKind::Thread` / `ChildKind::Subagent` の子 chat を維持し、サイドバーの部屋一覧には出さない。部屋やタスクの作業パネルから読む。
- **参加者**:
  - ユーザーは部屋に暗黙的に常に1人（Crosspond にアカウント概念はなく、単一の person が全端末から操作する。ADR 0083 `there-is-no-account`）。UI 上はアバター表示するが、参加者行の必須データにはしない。
  - ボットは明示的な参加者行を持つ。新規フィールド案:
    ```rust
    // Chat 行に追加（synced）
    pub participants: Vec<RoomParticipant>,
    pub struct RoomParticipant {
        pub bot_id: String,
        pub name: String,                 // 招待時の表示名（リネーム後も履歴が読める）
        pub status: ParticipantStatus,    // invited | member | left | kicked
        pub invited_by: Option<String>,   // "person" | bot id
        pub invited_at: DateTime<Utc>,
        #[serde(default)] pub joined_at: Option<DateTime<Utc>>,
        #[serde(default)] pub left_at: Option<DateTime<Utc>>,
        #[serde(default)] pub left_reason: Option<String>,
    }
    ```
    未知ステータスは lenient decode で `left` 相当に落とし、旧 peer を壊さない。ユーザーは `participants` に含めず implicit とする（複数人アカウントを作る時は別フィールドに拡張）。
  - 既存 `Chat.bot_id` / `bot_chat_kind` は移行用のレガシー読み取りに降格する。新規部屋は `bot_id` を所有情報として使わない（設定してもよいがルーティングに使わない）。`conversation_chat_id` も廃止方向（読み取り専用）。
  - 発言者の識別は既存の `SessionMessageEntry.speaker_bot_id`（ADR 0036 で collaboration 用に追加済み）を全ボット発言に使う。ユーザー発言は従来どおり `role=user`。UI は `speaker_bot_id`→`Chat.bot_id` の推測をやめ、部屋の `participants` と `speaker_bot_id` で描く。
- **実行キー**: 複数ボットが同じ部屋で同時に起こされ得るため、turn queue / run session のキーを `chatId` から `(chatId, botId)`（actor キー）へ広げる。ADR 0036 decision 6 が「複数メンバーを同時に起こすなら `(chat, bot)` キーにせよ」と予告しており、ここで実現する。トランスクリプトは部屋の1 doc のまま、ホストの直列化された追記で順序を保つ。ボットごとに独立した `run`・セッション・カーソルを持ち、同時発言（被り）を許容する。

### 2.2 ライフサイクルと権限

- **空 chat の作成**: 既存の新規チャット（`NewChat` / plain session、ADR 0089）をそのまま「ボット0人の部屋」とする。UI の `+` は空の部屋を開き、そこへ後からボットを招待する。ボット作成時にデフォルトチャットを自動作成しない。
- **招待（invite）**:
  - 部屋の中にいる**ユーザーまたは任意のボット**が、他ボットを自由に招待できる（issue #917 の決定）。招待できるのは部屋のホスト端末で実行可能な非アーカイブボット（既存 collaboration の device 制約を踏襲。クロスデバイス実行は将来課題）。
  - 招待は `participants` に `status=invited` を追加し、部屋に system event（「Ada invited Pond」）を1行書き、招待されたボットへ**1回だけ招待 wake** を積む。招待 wake には部屋のタイトル・目的・参加者・直近の文脈（差分／要約）を含める。
  - 招待されたボットは、最初の発言（または明示的 `join_room`）で `status=member` になる。断る／入らない場合は `leave_room`（または `decline_invite`）で `left` になる。招待されたままの発言しない参加者は `invited` のまま残す（decision の通常候補からは外す）。ホストが待ち続ける必須返信にはしない（招待の通知は1回で、沈黙を `[owed]` で追わない）。
  - 既存の `invite` 権限に特別な host 制限は設けない。誰が誘ったかは `invited_by` に残す。
- **招待ボットの発言**:
  - 招待されたボットは**その部屋の中で**、自分の identity（プロンプト、`BOTS.md`、`MEMORY.md`、skills、MCP、binding/model、home の作業フォルダ）で実行され、発言は `speaker_bot_id` 付きで部屋のトランスクリプトに直接追加される。自分の別チャットへコピーしない。
  - 部屋の文脈は「招待以降の差分」または要約＋直近ウィンドウで渡す。過去の全履歴は渡さない（§4）。
  - 招待 bot が発言したことは通常の部屋発言として decision の入力になり、他参加者も反応できる。
- **退出（leave）**: ボットは `leave_room` で自主退出できる。`status=left` にし、以後の通常 wake と decision 候補から外れる。トランスクリプトの過去発言は保持。再招待可能。
- **kick**: ユーザー（または将来の room admin）がボットを `kick_participant` できる。`status=kicked` にし、その部屋での実行中ターンを中断、以後の wake を拒否する。過去の作業 thread/task は削除せず部屋に残す（状態は閉じるか中断注記）。kick されたボットは再招待されるまで戻れない。ボット同士の kick は許可しない（いがみ合いを避けるため、leave と invite のみ）。
- **部屋の終了**: ユーザーの archive/delete をそのまま使う。アーカイブされた部屋は wake を受けず、トランスクリプトは読める。collaboration の「close」はアーカイブ相当に統一する。

### 2.3 既存概念との関係

| 既存概念 | 新モデルでの扱い |
| --- | --- |
| **collaboration**（`collaboration.rs`, `collaborations.json`, `CollaborationSay` 等） | 全 top-level 部屋が参加者・招待・退出・複数ボット発言を持つため、collaboration の専用概念は廃止方向。既存 collaboration は同じ `chat_id` のまま**部屋へ昇格**し、`members` を `participants` に、host を `invited_by/created_by` 相当の来歴に移す。turn budget は部屋の「連続ボット発言上限」へ統合。`outcomeMode` は不要（全員が部屋に直接書き、ユーザーも読む）。`collaboration_say` は `room_say`、`start_collaboration` は「部屋作成＋招待」、`collaboration_close` は archive へエイリアス/移行する。既存 open collaboration は移行後も同じ chat で続行できる。 |
| **create_thread / child thread / subbot** | 作業の実行コンテキストとして維持。親は部屋（またはタスク）。`parent_chat_id` が部屋を指す。部屋のサイドバーには出さず、部屋の「作業」パネルとタスク詳細から読む。子 scoped の identity は従来どおり subbot/worker。子の結果は親ボットへの内部 wake（`[result for]` 相当の envelope）にし、部屋へは子の全文を自動転記せず、親が部屋で短く報告するか、エンジンが「作業結果カード（子スレッドへのリンク）」を1つ置く。 |
| **task / workflow** | 構造と台帳は不変（`tasks.json`, `workflow-runs.json`, frozen criteria, stage/loop）。`Task.parentChatId` は部屋を指す。ワークフローの実装・レビュー thread は従来どおり task の下で動き、結果は task に集約。部屋の作業パネルとボットホームにタスクを表示する。 |
| **mention** | 部屋内の `@handle` は「強い合図」として decision を迂回し、そのボットを直接起こす（§3）。別チャットのボットへ `[mention]` を送って `BotReply` をコピーする現行経路は、room 内発言へ統合。ユーザーがボットのいない部屋で mention した場合、その場で参加者に追加するか「招待して発言」を選ぶ（誤爆で勝手に部屋を作らない）。 |
| **message_bot** | 廃止方向。互換のため当面は「対象ボットとの1対1部屋を作る／既存の該当部屋を探す → その部屋に発言し、必要なら1回だけ wake」にマップする。送信側チャットへの `BotMail` ミラーと、返信を別チャットのターンにする経路は削除する。 |
| **automation** | ボット所有のまま。出力先は `anchor` 部屋（既存 anchor chat を移行）とし、部屋が無い定期作業はボットホームのアクティビティ/作業ログに出して部屋を作らない。 |
| **ボットホーム（`BOTS.md`, `MEMORY.md`, `memory/`, `dashboard.luau`, `workflows/`）** | ファイル構成と能力は維持。ただし「ホームチャット」は持たない。UI のボットホームはプロフィール／ダッシュボード面（§5）。 |

---

## 3. 誰が発言するか（Discord 的な自己判断 + decision wake）

### 3.1 メッセージから wake までのパイプライン

1. ユーザー発言・ボット発言・招待・thread 完了・automation などが部屋のトランスクリプトに1回追記される（イベント行も同 doc 内）。
2. **強い合図を抽出**する。
   - 本文中の `@handle`（既存 `bot_mention::handle_of` を再利用）、またはメッセージ解決された mention。
   - あるボットの発言への明示返信（reply target がそのボット）。
   - 招待イベント → 招待されたボット1人。
   - 進行中タスク/スレッドの結果・質問イベント → その作業を持つボット。
   - ボット自身による「この参加者を呼ぶ」操作（`room_say` の mention / `wake_participant`）。
3. **強い合図がある場合は decision を呼ばず、その対象を必ず起動する**（複数指名なら各1回）。宛先指定は必須ではないが、名前指しは強い合図として必ず届く。
4. **強い合図がない場合**、短時間バッチ窓（§3.4／§4）でイベントをまとめ、decision モデルを1回呼ぶ。
5. decision の出力に従い、選ばれた参加者ごとに `(chat, bot)` キューへ wake を積む。各 wake には「トリガーイベント」「前回見た位置からの差分」「部屋の要約ヘッダ」だけを載せる。
6. 起きたボットは自分のターンで、部屋の最新差分（自分が起きてから他のボットが書いた分も含む）を読み、**発言する／短く同意・補足する／何も言わず終える（沈黙）** を選ぶ。沈黙はターンを正常終了し、トランスクリプトに何も書かない（または任意の silent 記録だけ残す）。

### 3.2 decision モデルの入出力

- **入力（テキスト1回・ツールなし・低コストモデル）**:
  - 部屋ヘッダ: タイトル、目的（任意）、直近の要約（上限付き）。
  - 参加者プロフィール（joined のみ、上限人数・上限文字数）: `name`, `handle`, `specialty`（後述、1行）, `skills/projects` の短い要約, `state`（working/idle）, 最後に発言した時刻くらいの粗い情報。
  - 部屋の文脈: 直近の差分メッセージ（発言者・種別・本文の先頭、合計トークン上限）＋現在進行中の作業所有者。
  - トリガーイベント。
- **出力（厳格な JSON）**: `{"wake": ["botId", ...], "reason": "…"}` のみ。サーバ側で参加者集合・上限数・アーカイブ・退会済みを検証し、無効 ID は捨てる。理由はログ/計測用で、ボットには渡さない。
- **参加者プロフィールの具体形**: 既存 `BOTS.md` は自由記述で長いため、decision へ全文を渡さない。ボット行に任意フィールド `description`（1〜2文の得意分野）を追加するか、`BOTS.md` 先頭の frontmatter/見出しから抽出した短い要約をキャッシュする。無ければ名前・skills・projects から決定論的に短いプロフィールを作る。プロフィールは本人の prompt/identity とは別に「他者が見る紹介文」として更新可能にする。

### 3.3 自己判断と被り・重複の扱い

- 起きたボットは、decision に選ばれたこと自体を「発言しろ」と解釈しない。プロンプトで明示する: 「自分が足せる内容がなければ沈黙する。同意だけなら短く同意と理由を言う。見解が違うなら一部同意・補足・反論を述べる。同じ文面を繰り返さない」。
- **被り発言は許容**する（複数ボットが同じ話題に触れるのは自然）。ただし**逐語的な重複は避ける**:
  - 投稿時に最新の部屋差分を再取得してから投稿する（同時 wake でも先の発言が見える）。
  - エンジンで軽いガード: 正規化（空白・句読点・大小無視）した本文が、直近（例: 10分以内）の他ボット発言と完全一致したら投稿を拒否せず「重複として投稿しない」判定にし、ターンは沈黙扱いで終える（ログに記録）。挨拶や定型句の連投を防ぐ。
  - 意味的な類似はプロンプトの尽力に任せ、機械判定しない（誤って有用な補足を消さない）。
- ループ防止: 連続ボット発言数（人間の発言を挟まない）に上限を設ける（既存 collaboration の `turn_budget` を部屋へ一般化、初期値は下げる、§3.5）。上限到達で部屋は一時停止し、ユーザーに通知する（既存 `[collaboration over budget]` 相当を部屋イベントとして表示）。停止中もユーザーの発言で再開。

### 3.4 バッチングとターンの整理

- 短時間に複数メッセージ・イベントが来たら、**debounce 2.5秒／最大6秒**で1回の decision＋1回の wake にまとめる。ユーザーが続けて短く送るチャットの自然な流れに合わせる。
- 対象ボットがビジーなら、ターンキューに1つだけ積み、現在のターン終了後に「その間に溜まった差分をまとめた1ターン」として届ける（既存 `bot_turns` の busy 延延と exactly-once を `(chat, bot)` キーで踏襲）。
- 会話ターンと作業ターンの分離は §4.4。

### 3.5 振り分けミス時の救済

- **名前指し（`@handle`）、返信先がボット、招待、作業結果、明示 `wake_participant` は decision を迂回して必ず起こす。** これが第一の救済。
- **進行中の作業を持つボットの扱い**: 部屋で実行中/待機中の task・thread を持つボットは、その作業の完了・質問・ユーザーからの関連返信イベントで必ず wake される。decision 入力にも「作業所有者」として明示し、選ばれやすくする（ユーザーの発言が作業の続きなら原則その所有者を起こす）。
- **ボットによる招集**: 部屋にいるボットは `wake_participant`（または発言内 `@handle`）で別の参加者を直接起こせる。decision が誰も選ばなかった/誤った場合の自助手段。
- **decision の失敗・タイムアウト時のフォールバック**: 実行を止めない。人間の発言に対しては「直近にその部屋で発言した参加者1人」を起こし、ボット発言に対しては起こさない（誤爆より沈黙を選ぶ）。理由をログに残す。
- **観測可能性**: ユーザーには「この発言で誰を起こしたか／誰も起こさなかったか」を軽量に表示できるようにし（例: 部屋の委細やツールチップ、デバッグ設定）、「起きなかった」を調査可能にする。必要なら部屋の「起こす」ボタン/明示 mention を案内する。
- ユーザーはいつでも `@handle` で直接起こせる。decision の誤りを修正する主導線は「メンション」と「ボット同士の招集」。

### 3.6 発言量の初期値（実測調整前提）

「どれくらいボットが発言するか」は運用でしか決まらないため、以下を**初期値**として実装し、計測して調整する。

| 設定 | 初期値 | 備考 |
| --- | --- | --- |
| 部屋の既定 verbosity | `normal` | `quiet`（明示 mention・作業結果のみ）/`normal`/`lively`（decision の上限を緩める） |
| 人間の通常発言（宛先なし）で decision が起こす最大数 | `1`（normal）/ `2`（lively）/ `0`（quiet、ただし作業所有者・強い合図除く） | decision は0人も選べる |
| 人間が複数作業や並列実行を明示した発言 | `2` まで | decision 判断 |
| ボット発言（宛先なし）で decision が起こす最大数 | `0`（normal / quiet、強い合図は迂回）/ `1`（lively）、既定バイアスは `0` | ボット同士の連鎖を抑える（Unit 9 実測で normal を 1→0、上限0のときは decision を呼ばない） |
| 連続ボット発言上限（人間の発言なし） | `6`（旧 collaboration は12） | 到達で pause しユーザーへ通知 |
| decision バッチ窓 | debounce 2.0秒 / 最大 5秒 | 連投を1ターンに（Unit 9 実測で 2.5/6秒から短縮） |
| 逐語重複ガード窓 | 10分 | 正規化完全一致のみ |
| 招待 wake | 1回 | 沈黙を追わない |
| thread 結果 wake | 所有者1人 | 部屋へ全文自動転記しない |
| 計測項目 | decision 呼び出し数、候補数/起動数、発言/沈黙、重複抑止、ターンあたり入出力トークン、人間発言あたりボット発言数、連続ボット発言数 | 実測後に上表を調整 |

### 3.6.1 Unit 9 の実測と調整（2026-12-20）

実測は `crates/engine/tests/rooms_unit9.rs` を実際の `RoomDecider`・順番付きターンキュー・
3ボット（Ada/Bo/Cy）の部屋で実行して取得した。decision モデルは「人間の発言で次の1人を選び、
ボットの発言でも次々に別の1人を選ぶ」eager な固定応答とし、§3.6 の計測項目をそのまま集計した。
3回の人間発言（各発言後にボットが部屋へ返信し、その発言を decision が再評価する連鎖）で比較:

| 項目 | 調整前（bot normal 上限1、debounce 2.5秒/最大6秒） | 調整後（bot normal 上限0＋上限0は decision 省略、debounce 2.0秒/最大5秒） |
| --- | --- | --- |
| decision 呼び出し数 | 18 | 3 |
| 起動数（woken） | 18 | 3 |
| ボット発言数 | 18 | 3 |
| 人間発言あたりボット発言数 | 6.0 | 1.0 |
| 連続ボット発言最大 | 6 | 1 |
| pause 回数 | 3 | 0 |
| decision 入力/出力トークン推定合計 | 6457 / 216 | 927 / 36 |
| 4通（600ms間隔）の連投 | 1 decision（最後の1通から+2.5秒、計4.37秒） | 1 decision（最後の1通から+2.0秒、計3.84秒） |

この結果から、**normal の宛先なしボット発言の上限を 1→0**（lively は 1 のまま、強い合図は従来どおり迂回）、
**上限0のイベント種別では decision モデルを呼ばずにログだけ残す**、**debounce を 2.5→2.0秒、最大待ちを 6→5秒**
へ調整した。人間発言の上限（normal 1 / lively 2 / quiet 0）、連続ボット発言上限 6、逐語重複ガード 10分、
招待 wake 1回、thread 結果 wake 1人は実測でも問題がなかったため据え置いた。上限値は引き続き設定・
計測可能で、運用データが増えたら同じテストとログで再調整する。

---

## 4. トークン効率の方針

### 4.1 decision wake の入出力

- 入力は §3.2 の固定テンプレート。**上限目安**: 部屋ヘッダ要約 ≤400 tok、参加者プロフィール ≤80 tok × 最大10人、直近差分 ≤1,500 tok、トリガー ≤200 tok、合計おおよそ 2.5k tok 以内。全文履歴・`MEMORY.md` 全文・ツール定義・スレッドログは渡さない。
- 出力は JSON 数十トークン。decision 用モデルは通常モデルと別に設定可能（安価・高速・tools なし）。モデル未設定／失敗時は §3.5 のフォールバック。
- 大きな添付やツール出力は decision 入力では「添付あり／要約1行」に潰す。

### 4.2 差分だけのコンテキスト供給

- 部屋ごと・参加者ごとに `last_seen_entry_id` カーソル（デバイスローカルの実行状態）を持ち、wake 時のプロンプトには**カーソル以降の追加分（delta）だけ**を渡す。起きた後に他ボットが書いた分も投稿前に取り込む。
- 履歴全体は渡さない。代わりに部屋のローリング要約（タイトル・目的・確定事項・未解決・担当）を維持する。要約は毎発言で更新せず、差分が窓を超えたときだけ低コストで更新する（または決定論的ダイジェストで代用）。
- 参加者プロフィールも短いキャッシュとし、毎 wake で全プロフィールをフル展開しない。

### 4.3 短時間発言のバッチング

- §3.4 の debounce/最大待ち。ボットがビジーな間のイベントは1つの wake に統合し、ターンごとの固定費（プロンプト読込・記憶読込・セッション起動）を抑える。
- 同じ部屋で同じボットへの連続イベント（例: 連投メッセージ、複数 mention）は1ターンにまとめ、差分として並べる。

### 4.4 会話ターンと作業ターンの分離

- **会話ターン（部屋 wake の既定）**: 軽量プロファイル。
  - プロンプト: 部屋ヘッダ＋参加者＋差分＋ボットの短い identity（声・振る舞い・得意分野）＋必要なら `MEMORY.md` の短いインデックス（全文は注入しない）。`BOTS.md` 全文や workflow procedure、タスク一覧、フル MCP/ツール一覧は読み込まない。
  - ツール: 部屋操作（`room_say`、`stay_silent`、`invite_participant`、`leave_room`、`wake_participant`）、必要なら `start_work`（thread/task 起動）、`read_room`。重い調査・実装・コマンド実行ツールは出さない。
  - 出力: 短い発言、または沈黙。ツール呼び出し中心の長いターンにしない。
- **作業ターン（thread/task 内）**: 従来のフル文脈（identity、`BOTS.md`、`MEMORY.md`、skills、MCP、プロジェクト、workflow procedure、作業ツール）。部屋から `start_work` / `create_thread` / `start_task` で起動し、結果は部屋へ要約1回または作業カード1枚で戻す。作業ターンの長いログやツール出力を部屋のプロンプトへ持ち込まない。
- ボットが会話ターンで「これは作業だ」と判断したら、thread を起動して短く部屋へ知らせて終了する（既存 `WORK_BOUNDARY` の考え方を維持・軽量化）。

### 4.5 振り分けミス時の救済と効率の両立

- 名前指し・返信・作業イベントは decision を呼ばず直接 wake するため、decision の誤りに対するコストの高い再試行ループを作らない。
- ボット同士の招集（`@`/`wake_participant`）で人間が介入せず修正できる。
- decision の判断ログ（候補・選択・理由・発言/沈黙）を残し、誤振り分けの傾向を測ってプロフィール文や上限値を調整する。必要ならテスト用に decision をモック/固定応答に差し替え可能にする。

---

## 5. UI 刷新と移行

### 5.1 デスクトップ（`apps/zgx`）

- **左サイドバー（`apps/zgx/ui/screens/shell/sidebar.luau`, `ds/sidebar.luau`）**:
  - Bots ツリー（ボット行の下にチャットが吊り下がる現行構造、`ds/bot_row.luau` の `BotBranch`）を廃止。
  - top-level の**部屋一覧**を中心にする: 既存の Recent / Pinned / sections / project grouping を部屋に適用。各部屋行はタイトル、参加ボットのアバタースタック（＋必要ならユーザー）、未読・状態・実行中作業数。ソートは既存の lastActivity を維持。
  - ボットはサイドバーの別導線（例: フッターまたは上部の「Bots」エントリ）から**ボット一覧／ボットホーム**へ。ボット行は部屋の親ではなくディレクトリ項目。
  - 空の部屋もユーザーの操作で作れる（`+` は空の部屋を新規作成。ボット選択を強制しない）。空の部屋は初回メッセージまたは招待後に表示する現行ルール（issue #672）を踏襲。
- **部屋画面**:
  - ヘッダー／コンポーザーに参加者アバターと「Invite」導線。`@` ピッカーは部屋の参加者＋新規ボット招待を出す。
  - 右パネル（現 `panel/bot_info.luau` のボット専用ペイン）を**部屋パネル**へ: 参加者一覧（招待・leave・kick・ボット詳細へ）、部屋の作業（実行中/完了 thread、タスク、workflow）、ファイル/ブラウザ/ターミナル等の既存タブ。ボット設定はボット詳細/ボットホームへ移す。
  - トランスクリプトは既存のスピーカーカード描画（`chat.rs` / `ds/bot_message.luau`）を全ボット発言に使い、`speaker_bot_id` で帰属。`BotMail` 送信ミラー行は新規には出さない（過去ログは読める）。
- **ボットホーム（`screens/bot/dashboard.luau`, `screens/bot/page.luau`, `screens/panel/bot_sections.luau`）**:
  - 「ボットが所有するチャット一覧」から「ボットのプロフィール／ホーム」へ刷新。表示: アバター、名前、ハンドル、得意分野/説明（新規プロフィール）、device、model/binding、参加中の部屋（参照リンク）、実行中/最近の作業（task/thread）、automations、使い方/instructions・memory ファイルの閲覧、設定。
  - 「このボットと部屋を始める」CTA を置き、作成するのは「そのボットを招待した部屋」。既存の `conversation_chat_id` への暗黙誘導はしない。
  - `dashboard.luau` の `data` も新モデル（rooms/participants/作業）に合わせて更新し、旧 Conversations 所有リストは「参加中の部屋」に置き換える（破壊的変更を許容）。
- **通知/表示**:
  - `[reply from …]` / `BotMail` の転送カードではなく、部屋の通常のスピーカーカードとして1回だけ表示。
  - 作業結果は部屋に「作業カード（thread/task リンク＋状態）」またはボットの短い報告1回。子スレッドの全文を部屋へ複製しない。

### 5.2 モバイル（`crates/mobile`, `apps/ios`, `apps/android`）

- **ホーム一覧（`apps/ios/Zeron/Threads/SessionListController.swift`, `Home/BotRowModel.swift`, `BotCell.swift`, `BotChildCell.swift`, `crates/mobile/src/layout/rows.rs`）**:
  - 現行の「Bots セクションが Chats の上、ボットの下に子チャットがぶら下がる」構造（ADR 0033 系列）を廃止。
  - 部屋一覧を主画面にする: タイトル、参加者アバターの重なり、状態/未読、プロジェクトまとまり。ボットは一覧の親行にしない。
  - Bots へは「新規部屋の招待シート」「検索」「部屋ヘッダーの参加者」「ボットプロフィール画面」から到達。既存のボットプロフィール/ダッシュボード画面は「プロフィール＋参加中の部屋＋作業＋設定」に刷新。
  - Android は同データモデル/FFI を使い、未実装だった Bots セクションを追加するのではなく room 中心 UI として実装する（`crates/mobile` のレイアウト行型を共有）。
- **部屋画面**:
  - 部屋ヘッダーにタイトル＋参加者アバター。タップで参加者シート（招待・leave/kick・プロフィールへ）。トランスクリプトは既存のスピーカーカード／BotReply 帰属描画を流用。作業中スレッド/タスクは部屋のヘッダー下またはシートで読む（現行どおりスレッドは部屋一覧の行にしない）。
- **移行 UI の互換**: 旧 collaboration 部屋・旧ボットチャットは移行後に通常の部屋として同じ見た目で表示。ボットホーム内の旧 Conversations は「参加中の部屋」に読み替える。

### 5.3 既存データの移行範囲

| 既存データ | 移行 | 保持/破棄 |
| --- | --- | --- |
| ユーザーの plain chat（`bot_id=None`） | そのまま部屋（ボット0人、ユーザーのみ）。トランスクリプト不変 | chat id, title, archive, project/space, tasks すべて保持 |
| ボットの user-facing chat（`bot_id` あり／`bot_chat_kind=chat`／旧 main conversation） | 部屋へ移行。そのボットを `participants` の `member` として追加（旧 `bot_id` は来歴として読めるように残すか、新フィールドへ写す）。 | chat id, title, transcript, archive, project 保持。ルーティングは部屋参加者＋`speaker_bot_id` へ。 |
| collaboration thread（`collaborations.json`, `ChildKind::Collaboration`） | 同じ chat id の**top-level 部屋**へ昇格。members を participants に変換（host=member、invited は invite 状態、declined は left/declined 相当）。closed は archive。provenance（元 host/room）はリンクとして残す。 | transcript 全文・id・archive 保持。`collaboration_say` 等の履歴ラベルは旧形式として読める。ledger は一方向移行後に読み取り専用/削除。 |
| ボット child thread / subagent（`bot_chat_kind=thread`, `ChildKind::Subagent`） | スレッドのまま。`parent_chat_id` を部屋へ再ポイント（すでに部屋なら不変）。部屋内の作業パネルへ表示。 | 子 chat・transcript・worktree・task リンク・workflow run 保持。サイドバーには出さない。 |
| side chat（`ChildKind::Side`） | スレッド／子コンテキストのまま（部屋一覧には出さない）。 | 保持 |
| task / workflow run | `parentChatId` を部屋へ。task ledger・frozen criteria・workflow stages/loops/artifacts・review threads は不変。 | すべて保持 |
| automation | bot 所有のまま。anchor chat が存在すれば対応部屋へ付け替え。存在しなければボットホームの activity に出力し、部屋を作らない。 | automation 行・履歴保持 |
| bot home ファイル（`BOTS.md`, `MEMORY.md`, `memory/`, `workflows/`, `dashboard.luau`） | そのまま保持。`description/specialty` を追加可能。`conversation_chat_id` は読み取り専用に。 | ファイル不変 |
| 旧メール表示（`BotMail`, `[message from]`, `[reply from]`） | 移行後も既存トランスクリプトはそのまま読める。新規送信では `BotMail` ミラーを作らない。旧経路の API は一定期間エイリアス。 | 履歴保持、新規重複なし |
| 未配信ターン／reply expectation | 部屋の `(chat, bot)` キューへ移行。既存 open expectation は「部屋での回答待ち」として閉じられるよう読み替え、または期限付きで移行（未配信は undeliverable 扱い）。 | 取りこぼしがないよう idempotent migration |

移行は**一方向・冪等・起動時一回**。移行フラグ/バックアップ用の旧行は読み取り専用として残し、ロールバックは新規書込み停止＋旧読み取りフォールバックで行えるようにする。既存の collaboration / bot chat / thread の id とトランスクリプトは削らない。

### 5.4 段階分割（最小単位から UI 刷新まで）

1. **Unit 1: 参加者モデルと単一トランスクリプトの読み書き**
   - `Chat.participants` / `RoomParticipant` / proto helper、`speaker_bot_id` の全ボット発言適用、旧 `bot_id` の互換読み取り。
   - まだ decision は入れず、`@mention` と「部屋への投稿」だけで動く `room_say` / `invite` / `leave` / `kick` RPC を実装。1メッセージ1回表示を統合テストで確認。
2. **Unit 2: `(chat, bot)` 実行キーと重複経路の停止**
   - turn queue / run/session の actor キー化、部屋トランスクリプトへの直列追記。
   - `push_bot_mail` の新規書込み停止、返信の別チャットターン化停止、mention コピー/thread result 再説明/collaboration outcome 転記の新モデル置換（既存履歴は読むだけ）。thread は `start_work` として部屋から起動し結果は所有者へ内部 wake。
3. **Unit 3: 招待・退出・kick と collaboration 統合**
   - 自由招待、招待 wake、leave/kick、権限、監査イベント。既存 collaboration を部屋へ移行する migrator と旧 API エイリアス。
4. **Unit 4: decision wake と振り分け**
   - 参加者プロフィール、decision 入力テンプレート/JSON 出力、強い合図の迂回、バッチング、ループ上限、フォールバック、計測ログ。decision モデルは差し替え可能にし、テストは固定応答で行う。
5. **Unit 5: トークン効率**
   - 参加者カーソル＋差分プロンプト、部屋要約、会話ターン／作業ターン分離、プロンプト/ツールプロファイルの軽量化、decision 入出力上限の計測。既存 `bot_turns` の exactly-once と再開性を維持。
6. **Unit 6: データ移行と互換 API**
   - 既存 chat / bot chat / collaboration / thread / task / workflow / automation / bot home の一回移行、idempotence、`message_bot`・`start_collaboration`・`collaboration_*` の互換マップ、ボット作成時のデフォルトチャット廃止。
7. **Unit 7: デスクトップ UI 刷新**
   - サイドバー部屋中心化、ボットディレクトリ、部屋パネル（参加者/招待/leave/kick/作業）、ボットホーム刷新、fixture/snapshot 更新。
8. **Unit 8: モバイル UI 刷新**
   - 部屋一覧中心、Bots セクション廃止、部屋ヘッダー参加者シート、ボットプロフィール、Android 展開。
9. **Unit 9: 旧経路削除・実測調整**
   - collaboration ledger / `BotMail` / bot tree / 旧ボット専用 pane の整理、ADR 追加・更新、実測で §3.6 の初期値を調整。

各 Unit は独立にチェック可能で、Unit 1–2 だけでも「重複表示が構造的に消える」「部屋で複数ボットが直接話せる」という中核価値が検証できる。UI 刷新は Unit 6 の移行データと Unit 7–8 の順で、先にエンジン契約を固めてから壊す。

### 5.5 検証方法（具体的に）

- **Unit 1–3（エンジン統合テスト、新規 `crates/engine/tests/rooms.rs` 等）**:
  - `message_bot`／部屋投稿後のトランスクリプトを読み、1つの本文が相手の別チャットに重複していないこと（`BotMail` 新規行ゼロ、送信側/受信側で本文1回）を assert。
  - 招待 → 招待 wake 1回、無視しても `[owed]` が積まれないこと。leave/kick 後に wake が積まれないこと、kick で実行中ターンが止まること。
  - 複数ボット同時 wake で `(chat, bot)` ごとに1 run、部屋トランスクリプトに両者の `speaker_bot_id` 付き発言が順序付きで1回ずつ入ること。
  - thread 完了で子の全文が部屋へ複製されず、所有者へ内部 wake が1回入り、部屋には短い報告または作業カードが1回だけ出ること。
  - 旧 collaboration / bot chat / thread / task / automation の移行を fixture で実行し、2回実行しても変化しない（idempotent）こと、id/title/transcript/archive/task link ���保たれること。
- **Unit 4–5（decision・トークン効率のテスト）**:
  - 固定 decision 応答で「人間発言→最大1人」「ボット発言→既定0」「mention→decision 不呼び出しで必ず対象」「作業結果→所有者」「decision 失敗→フォールバック」を assert。
  - decision に渡る入力の文字数/推定トークン数が上限以下で、`MEMORY.md` 全文・全履歴・ツール定義が含まれないこと。
  - 2.5秒以内の連投が1 decision・1 wake にまとまること、ビジー中の複数イベントが1 wake に統合されること。
  - 会話ターンのプロンプト/ツール一覧に重い workflow/実装ツール・フル記憶が含まれないこと、作業ターンには含まれること。
  - 正規化完全一致の逐語重複が抑止され、非完全一致の同意・補足は通ること。
  - 計測ログ（decision 入力/出力トークン、wake 数、発言/沈黙）が取得できること。
- **Unit 6–8（UI・移行検証）**:
  - 既存の Luau UI テスト（`apps/zgx/ui/tests/*.test.luau`）に部屋サイドバー、参加者アバター、招待/leave/kick、ボットホーム、空部屋の新規作成、旧 collaboration/ボットチャットが部屋として表示されるケースを追加。fixture（`sidebar_fixture`, `bot_*_fixture`）を更新し、旧 bot tree / bot dashboard conversations のテストは新仕様へ置換。
  - モバイルは `crates/mobile/src/layout/tests.rs` の行生成テスト＋iOS の `SessionListController` / `BotRowModel` テストを「部屋一覧＋参加者」に更新し、Bots セクション廃止・部屋ヘッダー参加者シート・ボットプロフィールのケースを追加（Android はロジック共有後に実機/エミュレータ確認）。
  - 移行前後で既存 chat/thread/task/workflow の id・トランスクリプト・archive・task link が一致するゴールデン/統合テスト。
  - 実測: 実際の部屋で §3.6 の計測項目を収集し、発言過多/過少を判断して既定値を調整（初期値は設定可能にし、変更をテストで固定しすぎない）。
- **既存チェック**: 変更した crate の `cargo test`（`crates/engine`, `crates/proto`, `crates/mcp`, `crates/mobile`）と `apps/zgx` の UI テスト/スナップショット、必要なら `cargo test --bin zeron-zgx`。仕様段階なので本 report では実装テストは未実行だが、各 Unit の受入条件を上記テスト名/観点で固定する。

---

## 6. 代替案と採用理由

- **案A（採用）: collaboration を一般化した部屋モデル＋decision wake＋conversation/work turn 分離。**
  - 理由: 1部屋1トランスクリプトにすることで重複表示が実装ミスではなく構造的に消える。既存の durable turn queue、`speaker_bot_id`、thread/task/workflow、subbot を再利用でき、新しい実行エンジンを作らない。`@mention` を強い合図として残すので decision 誤りの影響を限定でき、自分で発言するか決める点が issue #917 の方向に一致する。
- **案B: 現行 `message_bot` のまま送信ミラーと再説明プロンプトだけ削る小改修。**
  - 不採用: 重複の一部は減るが、返信必須の期待構造、ボットごとの別チャット、collaboration の特殊さ、ボットホーム中心の UI は残る。issue #917 の「chat を部屋に」「サイドバー/ボットホーム刷新」を満たさない。
- **案C: すべてを decision モデルに任せ、mention も decision 経由にする。**
  - 不採用: 振り分けミスで名前指しが無視され、ユーザーの意図が届かない。名前指し・返信・作業イベントは decision を迂回させるのが安全で安価。
- **案D: 部屋でも全ボットにフル文脈・フルツールを渡す。**
  - 不採用: トークン費用とレイテンシが増大し、会話と作業の境界も崩れる。会話ターンを軽量にし、作業を thread に逃がす案Aが効率的。
- **案E: ボットのホームチャットを維持し、そこに複数ボットを招待する。**
  - 不採用: 結局「誰かのホーム」が部屋になり、ボット削除・アーカイブ・所有関係が再びボット中心に戻る。部屋は誰のものでもない独立した chat にする。

---

## 7. spec-review への最小実装単位と検証の要約

- **最初に実装する最小単位（Unit 1–2）**: `Chat.participants` と `(chat, bot)` の実行キーを追加し、部屋の単一トランスクリプトへ `room_say` で直接発言、`invite`/`leave`/`kick`、`@mention` 直接 wake を動かす。同時に `push_bot_mail` の新規書込みと返信の別チャットターン化を止める。これだけで「別ボットの発言が送信元・受信側で重複せず、1つの部屋で直接やり取りでき、ボットがユーザーへ再説明する必要がない」ことを統合テストで示せる。
- **次に（Unit 3–5）**: collaboration 移行と自由招待、decision wake、差分コンテキスト、バッチング、会話/作業ターン分離。decision はテストで固定応答にし、名前指し迂回・作業所有者起動・フォールバック・トークン上限を検証する。
- **最後に（Unit 6–8）**: 既存データの冪等移行、デスクトップ／モバイルの chat 中心 UI 刷新（サイドバー部屋一覧、ボットディレクトリ/プロフィール、部屋の参加者パネル）。旧 collaboration 専用 UI とボットツリーを削除する。発言量は §3.6 の初期値で開始し、計測ログで調整する。
- **判定の根拠**: 現行コードの返信実態は §1.1、重複経路は §1.2 にファイル・関数付きで示した。設計は §2–§4、UI と移行・段階分割・検証は §5 に示した。未決事項だった「decision へ渡すプロフィール/文脈の具体形」「振り分けミス救済」「既存 collaboration/thread/task との関係と移行範囲」「小改修か全面移行か」は、それぞれ §3.2/§4、§3.5、§2.3/§5.3、§0/§6 で推奨を確定した。
