# 入力保護の実装設計

**Critical 実装・出荷判定保留**。[入力保護の要件](../requirements/input-security.md)を満たすために、本文が通る経路と権限を変更する経路を分ける。対象は配布する IME と設定アプリ。状態遷移と機能別の許可は[入力モデル](../models/input-privacy.md)、保存の確定点は[保管庫モデル](../models/personal-vault.md)を正とする。

## 現在の境界

[入力コントローラ](../../src/ibus/controller.rs)が実効権限、失効世代、順序付きの引渡し ID を所有する。[入力モデル](../models/input-privacy.md)と同じ権限を Space、ライブ表示、候補操作、再変換、学習と統計に適用する。Private の自動推論は停止し、明示変換は現在の読みだけで行う。変換前後に主モデルと再評価モデルの KV を消す。通常の入力先変更では実行中の仕事を取り消し、モデルが使用中なら次にロックを取得した時点で消す。

[設定](../../src/config.rs)と[学習](../../src/learning.rs)は IME と設定アプリから同じ[保管庫](../../src/vault.rs)を使う。手動 Private の世代は暗号化設定の保存版。ロック取得順は設定、学習。学習書込は両者を保持し、設定更新は比較と書込を一つの排他区間に収める。設定の変更は次のイベントで受信する。設定画面は表示中に約 3 秒間隔で再検査する。全プロセスが同時に表示を消したという保証はない。

Windows の[入力パイプ](../../src/tsf_server.rs)は同一ログオン SID に限定し、リモート接続、初回の同名パイプ、アクセス制御の生成失敗を拒否する。[TSF クライアント](../../platforms/windows/kaeru-tsf/src/pipe_client.rs)は識別レベルを指定する。AppContainer からの接続は未検証。接続先の実行ファイルや署名を認証する機能は未実装。

以下の常駐管理サービス、専用制御接続、起動証明は将来案。実装済みの範囲と制限は[検証記録](../plans/security-hardening.md#実装結果)を参照。

## 最初に実装する範囲

[入力欄ごとの判定](../models/input-privacy.md#入力欄ごとの判定)は既存の OS アダプタと Rust コントローラで完結する。属性が変われば現在の入力先だけを失効させ、確定・学習データの参照・保存にも同じ判定を使う。設定アプリを起動していなくても動作する。全プロセスへの権限配信、起動証明、追加の常駐プロセスはこの機能に導入しない。

## プロセスと権限

以下の管理・制御経路は全アプリの手動切替と暗号鍵の一元管理を同時に必要とする場合の検討案。採用は保留し、入力パイプ自体のアクセス制限と切り離す。

```mermaid
flowchart LR
  UI[設定ウィンドウ] -->|本人の操作| Owner[設定アプリの Rust バックエンド]
  Owner -->|暗号文| Store[(個人保管庫)]
  Owner -->|鍵の取得と保護| OS[OS 鍵サービス]
  Owner <-->|許可の配信と確認・欄の失効・許可済み学習| Controller[常駐 Rust コントローラ]
  Native[OS 入力アダプタ] <-->|入力・表示・失効通知| Controller
  Controller -->|用途別の要求| Worker[推論ワーカー]
```

| 境界 | 実装先と契約 |
|---|---|
| 管理 | `apps/kaeru-settings/src-tauri/src/lib.rs` の Rust 側をログインごとに単一起動し、ウィンドウを閉じても存続。非表示時は WebView を保持しない。管理操作はローカルの同梱設定画面からの Tauri コマンドに限定し、外部ナビゲーション・別ウィンドウ・外部コンテンツに許可を与えない。二重起動と OS メニューからは画面を開く要求のみ。コマンドラインで設定を変更できない |
| 制御 | OS のログイン時または配布版 IME 起動時に上記バックエンドを起動。`src/main.rs` の常駐プロセスだけが別のローカル接続で登録。設定側が許可・失効・必要な読み取り専用データを送り、常駐側が確認・確定済みの学習差分・[入力先の失効通知](../models/personal-vault.md#書込と復旧)を送り、保存担当が受領確認を返す。任意読出し、設定変更、ファイル指定、学習の削除を受けない。TSF ホスト、一般 CLI、試験プロセスには接続させない |
| 入力 | `src/ibus/controller.rs` の `IbusBridge` が入力先を管理。Linux は同一プロセスの呼出し、macOS は起動した子の専用入出力、Windows はログオン単位の入力パイプ。各アダプタは本文を取得できるかを先に判定し、表示・ホスト反映前にも再確認する。権限昇格や他接続への操作を認めない |
| 推論 | `src/interaction/mod.rs` が利用可能な辞書・文脈を選び、`src/ibus/prediction.rs` が実行と取消を管理。モデルは管理接続や保存先を持たない。標準辞書と重みだけを公開データとして共有する |

**接続の信頼条件**。制御は Windows では専用パイプ、Unix では専用 0700 ディレクトリ内のソケットを使う。両端とも接続相手の OS 資格情報、ログインセッション、実行中の配布実体を確認してからデータを渡す。Windows は[サーバー PID](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeserverprocessid)と[クライアント PID](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientprocessid)から得たプロセスハンドル・トークンとインストール先の署名、macOS は[監査トークン](https://developer.apple.com/documentation/security/ksecguestattributeaudit)に結び付く署名要件、Linux は peer credentials、プロセスの生存と開始時刻、導入済み実行ファイルのデバイス・inode とセッションを照合する。PID、名前、自己申告だけで通さない。照合不能な配布形態は未対応とし、各 OS で成立することを配布前の必須検証とする。同一ユーザーが改変できる実行環境の侵害は防御範囲外。

**起動の証明**。実行ファイルの一致だけでは登録できない。Linux・Windows は設定バックエンド自身が配布版の常駐子を固定の起動構成で一度だけ起動する。既存ランチャーは起動要求までとする。macOS は OS の登録済み入力ソースとして動く署名済み IMK 親と設定側の専用接続を検証し、その親が直接起動した配布版の子だけを対象とする。シェルや任意の外部ランチャーに権限を継承させない。

起動元が子専用の片方向ハンドルを渡し、設定側は子のプロセス実体・起動 ID を登録して、当該ハンドル経由で一回限りの乱数を渡す。登録要求は身元照合済みの制御接続でこの値を提示し、発行先の実体と一致して初めて消費する。期限切れ、再利用、他の子、標準入出力・引数・環境変数による代用を拒否。再起動した管理側には旧接続の閉鎖確認だけを許し、新しい配信は起動を証明し直した子に限定する。通常 CLI の `--user-config`、試験用パス、任意ライブラリや設定の環境上書きは配布版の権限を得られない。既存の起動スクリプト・監視再起動・診断・テストを同時更新する。

**入力パイプ**。`src/tsf_server.rs` と `platforms/windows/kaeru-tsf/src/pipe_client.rs` でユーザーとログオン SID、セッションを相互照合し、クライアントはサーバー実体も照合する。ホストアプリは信頼済み管理者として扱わない。初回インスタンスの先取防止、遠隔拒否、ログオン SID に必要な個別の読書き権のみ付与。新規インスタンス作成権を含む汎用書込を避ける。[Microsoft のパイプ権限仕様](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)に従い、ACL 構築や確認が失敗すれば接続を開かない。AppContainer 等での互換性確保に全員許可を使わない。

## 入力プロトコル

`src/ibus/stdio.rs` のコマンドと `src/ibus/protocol.rs` の `IbusAction` の両端を同時更新する。旧形式の自動判定を廃止。Linux の直接呼出しも同じ型で検証する。通常の打鍵で設定サービスに往復しない。

1. 起動時にプロトコル版を照合。受信側が接続 ID を採番し、欄の選択ごとに新しい入力先 ID を発行する。名前空間は接続との組で扱い、文字列連結やクライアント指定の既定 ID を使わない。版不一致・未登録時は遮断。
2. 本文のない `Focus / Scope / Blur / Reset` が対象と属性を更新する。OS 側の欄世代と通知順を検査し、同じ欄の属性変化でも古い許可を先に閉じる。許可応答を受けるまで文字・周辺文を送らない。機密化や切断は待たずに現地で破棄。旧応答が新欄を開くことはない。
3. 本文を伴う要求は接続に結び付いた `(target, generation, seq)` と操作種別を必須にする。`generation` はコントローラが発行し、現在の管理権限・欄世代・データ失効世代に結び付ける。`seq` は対象ごとの単調増加値。応答にも同じ組と該当する `revision / view_id / poll_id / commit_id` を返す。重複、逆順、欠番、桁あふれ、未知の種別・フィールド、不正な型は処理せず再同期。古い接続の要求に対して現行の欄を変更しない。
4. 入力側の許可リストはキー、候補操作、ポーリングとタイマー失敗、許可時の周辺文・再変換、確定結果、失効確認。`History / Status / Shutdown` は配布版の入力経路から除く。単体試験・CLI は隔離した一時プロファイルと同じ新形式を使い、本番の個人データ・管理接続に届かない。子の終了は所有者によるチャネル切断で扱う。
5. 受信は本文のデコード前に長さを制限する。JSONL なら改行まで無制限に読まない。入力フレームの初期上限案は両方向 1 MiB、接続 64、各接続に通常要求 1 件実行中と失効通知専用の枠。応答・制御側もキュー、同時送信、分割転送の総量と期限を固定し、上限値と前後を検査する。超過・部分受信の期限切れは接続を閉じ、再送せず、診断は原因コードだけにする。送受信中に共有コントローラのロックを保持しない。

### 本文取得前の判定

| アダプタ | 許可の根拠と停止点 |
|---|---|
| Windows | `text_service.rs` のテストキー、実キー、フォーカス、編集セッション、タイマーと `popup.rs`。現在の Edit・RichEdit に対する既存の `ES_PASSWORD` または `EM_GETPASSWORDCHAR` の保護信号、secure フラグまたは [InputScope](https://learn.microsoft.com/en-us/windows/win32/api/inputscope/ne-inputscope-inputscope) の IS_PASSWORD、IS_NUMERIC_PASSWORD、IS_NUMERIC_PIN、IS_ALPHANUMERIC_PIN、IS_ALPHANUMERIC_PIN_SET のいずれかで遮断。IS_PRIVATE 単独は Private にし、機密指定と併記なら遮断を優先。名前付き定数で全要素を調べる。照会要求と実行結果の両方を確認し、成功した指定なしと失敗・未実行を分ける。現在の選択範囲を取得できなければ遮断し、文書先頭で代用しない。失効時はローカル復旧、保留リセット、候補クリックも破棄 |
| macOS | `KaeruInputController.swift` の文字取得、起動・切替・解除、確定、再変換、候補、タイマーと `KaeruBridge.swift` の送信・復旧前に [Secure Event Input](https://developer.apple.com/library/archive/technotes/tn2150/_index.html) と対象を確認。機密時は合成 Enter を送らない。Secure Event Input だけではブラウザのプライベート指定を判定しない。子が変わったら切断前の要求を再送しない |
| Linux | `src/ibus/linux_ffi.rs` のエンジン・接続・focus_in_id・フォーカス世代を束ねる。現行欄に帰属する属性が確定するまで素通し。帰属不明の遅着通知では開かない。[IBus](https://github.com/ibus/ibus/blob/main/src/ibustypes.h) の PASSWORD・PIN・HIDDEN_TEXT は遮断し、PRIVATE ヒントは Private。周辺文の要求前と受動通知のポインタ参照前に検査。確定・選択・タイマー・フォーカス喪失でも再検査 |

**IBus の帰属条件**。[デーモン](https://github.com/ibus/ibus/blob/main/bus/inputcontext.c)は実欄への FocusInId と属性同期の後に同じ接続で ProcessKeyEvent を送る。[プロキシ](https://github.com/ibus/ibus/blob/main/bus/engineproxy.c)と[エンジン](https://github.com/ibus/ibus/blob/main/src/ibusengine.c)は同値の通知を省く。FocusInId では権限を出さず、現在の実欄の先頭キーで ibus_engine_get_content_type を読む。属性値だけで過去の権限を復活させない。本文取得もこの時点まで禁止。入力欄を識別できない通知・ダミーは素通し。属性が (0,0) の標準自由入力は未指定と区別できないため、実欄でのみ Private の範囲で日本語を扱う。無通知のパスワード欄を識別できる保証はない。保護通知は即時反映し、同じ入力欄パスでの遅着した弱い指定は無視する。パスを再利用した通常欄には[離脱前と復帰後の照合](../models/input-privacy.md#実装した遷移)で Private 入力を許す。復帰後だけの通常通知は遅着と区別できず、もう一度欄を離れて戻る必要がある。属性はキャッシュされるため、ホストが継続して誤った属性を返す場合は検出できない。

**境界試験**。TSF 指定なしと Win32 保護の組合せ、先頭が公開で現在選択の照会失敗、同じ実行ファイル・引数の手動起動による登録と個人取得の拒否（管理接続を採用する場合）を試す。IBus は再利用直後に旧欄の公開通知を遅着させ、先頭キーと周辺文を拒否する。別に実際の専用エンジンで公開属性を明示し日本語変換が成功する陽性対照を取る。既存 E2E の通常入力試験を除外・緩和しない。応答停止中の TSF ホストと他アプリの並行動作は[切替試験](../models/input-privacy.md#検証の対応)で確認する。

## 推論と確定の境界

`PrivacyMode` は [許可表](../models/input-privacy.md#許可表)から Rust 側で導出。`Sensitive` には要求を作る経路がない。`Private` 用の要求は現在の読み、変換種別、公開辞書、取消識別子だけを受け取る。個人索引を含む `Session` の複製、既存の外部辞書を混ぜたフォールバック、別の未確定入力からの先読み結果の流用は禁止する。`Normal` でも鍵や設定で利用を許可されていない情報は渡さない。設定、統計、学習データのファイル再読込を打鍵経路から外す。

既存の仕事 ID に入力先・世代を束ね、`Predictions::start / take_full / result`、同期 Space、英語、校正、再ランキング、補助モデルも同じ境界で扱う。失効は推論ロックの外で通知する。各ランタイムを所有するワーカーが実行終了時に全系列・接頭辞・下書き・補助キャッシュの破棄を確認し、次の用途へ貸す。中断・エラー時も必ず通す。再利用条件は[実行中の仕事](../models/input-privacy.md#モードとイベント)に従う。

**確定処理**。`Session::commit` の確定候補検証と学習を分ける。`record_accepted_commit` の各呼出しを一つの受理処理に集約し、Enter、Tab、クリック、自動、部分、ライブ、補完、直接英語、再変換を網羅する。

- コントローラは確定の意図を一度だけ作り、ホスト用本文と一回限りの `commit_id` を返す。学習対象の読み・分節・補正由来は許可された場合だけ Rust 側に保留する。Private は学習用の保留を作らない。
- アダプタは反映直前に対象・許可・置換範囲を再検査し、適用した ID を再適用しない。OS への引渡しが成功した時だけ本文なしで `Applied(id)` を返す。TSF は編集セッション内の実行結果、macOS と IBus は現行の対象への API 呼出し完了までを観測範囲とし、アプリ内部の保存成功は保証しない。失敗・不明時は `Aborted(id)` とし再送しない。
- [確定の保留](../models/input-privacy.md#確定の保留)を有効な `Applied` で消費した時だけ、許可された文脈・学習・提案・統計・校正を更新する。校正置換の学習だけは置換後の本文一致も必要とし、`set_surrounding_text` 内の独立した学習を廃止する。誤入力補正や学習不可の選択は連鎖を切る。失効・期限超過・切断は保留を破棄。確認前に進めた編集で古い候補を復元しない。ホストに既に渡した文字は巻き戻さない。

## 学習の更新

[保管庫の集計](../models/personal-vault.md#学習の保存単位)だけが更新元。[状態の所有者](../models/input-privacy.md#状態の所有者)に従い、入力先ごとの実効権限と保管庫の可用性から学習可否を導く。独立した学習用 FSM や学習 ON フラグを持たない。確定時・削除時の更新先を以下に集約し、置換と同時に旧経路を削除する。

| 実装の境界 | 置換対象 |
|---|---|
| `src/interaction/mod.rs`、`src/ibus/controller.rs` | 通常・ライブ・予測・部分確定とも、ホスト受理前に `record_accepted_commit` や変換側から学習する経路を廃止。保留を消費した時だけ検証済みの差分を渡す。`Session::learn` から永続側と `PersonalIndex` の両方へ加算する処理を廃止する |
| `src/history.rs`、`src/engine.rs`、`crates/kaeru-engine/src/personal.rs` | 独立した履歴ストア、個人索引の独自加算と削除、容量到達時の再同期を廃止。標準の変換と代替の辞書変換は同じ版を読む。短期の話題・直前語は永続化しない |
| `src/config.rs`、設定の Rust バックエンド・TypeScript | 旧学習フラグ、履歴専用の一覧・削除コマンドと提案ファイルへの書込を廃止。設定 UI で全データを一括保存せず、学習だけを版付きで照会・削除する。旧形式を読むのは明示移行時だけ |

## Why this shape

| 根拠 | 種別 | 参照 | 再検討条件 |
|---|---|---|---|
| 接続別の欄名だけでは管理命令を制限できない | 設計上の制約 | [共有ディスパッチ](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/stdio.rs#L124-L162) | 管理経路の廃止 |
| 子への再送とホスト側の復旧が独立して動く | 設計上の制約 | [再送](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/macos/KaeruIME/KaeruBridge.swift#L288-L315)、[TSF の復旧](../models/windows-tsf-composition.md) | ホストが確定の重複を排除する |
| 変換の学習と別経路の記録が存在する | 設計上の制約 | [変換](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/interaction/mod.rs#L1987-L2019)、[記録](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/controller.rs#L379-L406) | 確定経路が変わる |
