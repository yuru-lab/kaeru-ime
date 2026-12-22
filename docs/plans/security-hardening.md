# Kaeru IME の入力保護・学習制御・保存保護

**Groundwork Critical／実装レビュー中**。実装の比較元は `agent/typing-plan` の `c17f873`。調査表の根拠は設計開始時の `7077da3`。

設計の入口は[要件と受入試験](../requirements/input-security.md)。実装は[プロセスと通信](../architecture/input-security.md)、[入力の遷移](../models/input-privacy.md)、[保管庫と復旧](../models/personal-vault.md)に従う。

## 実装結果

| 項目 | 判定と根拠 |
|---|---|
| 入力と確定 | [既存コントローラ](../../src/ibus/controller.rs)に統合。OS 要求と手動指定を合成し、確定 ID の消費を一回に限定。フォーカス変更・拒否・遅延・重複・校正の試験を追加 |
| 設定・学習 | ホームの Private と学習画面を実装。単語と連接の集計から個人索引と提案を導出。旧履歴ストアと提案の平文書込、独立した学習スイッチを削除。[保存形式](../models/personal-vault.md#実装中の保存形式)と[測定](../BENCHMARKS.md#personal-learning)を参照 |
| 独立レビュー | OS・引渡し、UI・設定、保管庫の 3 観点。古い設定による上書き、初回保存中の失効、移行後の再開、遅延応答による再表示を修正し再確認。再フォーカス時の古い許可と TSF での連続確定の追い越しを修正。再レビューで該当経路を確認。TSF の[状態モデル](../models/windows-tsf-composition.md)に反映 |
| Linux 検証 | Rust 242 件、隔離した Secret Service で設定 4 件、TSF 状態 18 件が成功。実 IBus の 24 シナリオと識別不能なクライアントの拒否を確認。再フォーカス・学習保存・補正推論を独立レビューし、同一エンジンでの失効範囲、未保存語の参照、補正候補の一致を再確認 |
| 実機検証 | macOS は Rust 185 件と Swift ブリッジ 6 例。Windows は Rust 179 件、TSF 20 件と専用パイプで変換・確定を確認 |
| 精度と応答 | [即時移動と再入力](../BENCHMARKS.md#linux-refocus-and-confirmed-learning)で確定済み学習を保存。Top-1 は 368 / 488、Top-3 は 411 → 413。補正の推論呼出しは 3% 減少。[同一入力欄への復帰と先読み](../BENCHMARKS.md#protected-field-reuse-and-normal-space)では通常の Space 108 件の候補順が一致。中央値が短縮し、p95 は悪化。変更後の高負荷 2 回では期限超過なし |
| 出荷保留 | Linux の機密欄と同じパスでの復帰は[明示属性の照合](../models/input-privacy.md#実装した遷移)後の Private 入力に限る。実アプリの GUI、ネイティブ鍵管理、ロック中の即時消去、ホストの連続位置確認、実プロセス強制終了での復旧は未検証。全プロセスへの同期失効、管理接続、起動証明、90 日の自動削除は未採用 |

下記のチェックリストは元の受入基準を残している。部分実装や OS 実機での未検証を含む項目は完了扱いにしていない。

## 優先順位と調査結果

**通常は学習 ON、プライベート指定のある欄は自動 OFF、パスワード・PIN は IME を通さない。** 最初は[入力欄ごとの判定](../models/input-privacy.md#入力欄ごとの判定)を既存の入力セッションに集約する。保存設定を変更しないので、通常欄と Private 欄の併用に全アプリの同期は要らない。通知への本文出力も止める。

手動の一括切替や暗号化保存は個別に扱う。設定アプリの常駐と管理用通信は採用保留で、入力欄の保護の前提にしない。

以下は対象版のソースの確認結果。実機での漏えいを再現したという意味ではない。

| 対象版の根拠 | 判断と必要な変更 |
|---|---|
| [TSF の照会](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/windows/kaeru-tsf/src/text_service.rs#L365-L381)、[列挙判定](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/windows/kaeru-tsf/src/text_service.rs#L2315-L2321) | 57 は通常の IS_TEXT。数値パスワードは 63。取得失敗を非機密と区別できない。PIN 設定を含めて名前付き定数で検査 |
| [macOS の確定](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/macos/KaeruIME/KaeruInputController.swift#L122-L148)、[キー処理](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/macos/KaeruIME/KaeruInputController.swift#L232-L248) | キー処理には保護がある。確定コールバックは Enter を送る前に同じ判定をしていない |
| [IBus のフォーカス](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/linux_ffi.rs#L670-L684)、[周辺文](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/linux_ffi.rs#L730-L774) | フォーカス時に周辺文を要求する。Rust が本文を捨てる前に、取得・文字列化の入口で止める必要がある |
| [パイプの作成](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/tsf_server.rs#L120-L161)、[コマンド](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/stdio.rs#L119-L151) | 共有名、Everyone 等への広い許可、記述子生成失敗時も処理継続。接続単位の名前空間とアクセス制御を区別する |
| [入力属性](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/controller.rs#L1836-L1872)、[キー入口](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/ibus/controller.rs#L2647-L2673) | 既存の破棄処理は生かす。活動記録より前に共通ガードを置き、遅着・混在経路まで適用 |
| [既定値](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/config.rs#L131-L155)、[通知](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/config.rs#L646-L676) | 学習は既定で有効。通知文とプロセス引数に読み・表記が入る |
| [履歴保存](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/history.rs#L122-L149)、[設定保存](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/config.rs#L827-L847) | 平文の一時書込、作成後の権限変更、Windows で置換前の削除、設定の直接上書きを共通保存処理で廃止 |

## 実装単位と依存関係

### 1　機密入力を OS 境界で遮断する

- [ ] Windows `platforms/windows/kaeru-tsf/src/{text_service,client_state,keys,popup,pipe_client}.rs`。既存の Win32 Edit・RichEdit 保護、TSF の secure フラグと全 InputScope を併合。現在選択の照会失敗時には文書先頭で代用しない。[Microsoft の定義](https://learn.microsoft.com/en-us/windows/win32/api/inputscope/ne-inputscope-inputscope)の IS_PASSWORD、IS_NUMERIC_PASSWORD、IS_NUMERIC_PIN、IS_ALPHANUMERIC_PIN、IS_ALPHANUMERIC_PIN_SET を Sensitive にする。IS_PRIVATE 単独は Private とし、パスワード・PIN 等との複合指定は Sensitive を優先。IS_TEXT・一般数値欄を誤遮断しない。照会の HRESULT と実行結果、未実行、空スコープを区別。現在の欄の正常な「指定なし」だけを通常扱い。同一コンテキスト内の移動時もテストキー・実キー・周辺文・確定・遅延処理で再判定。
- [ ] macOS `platforms/macos/KaeruIME/{KaeruInputController,KaeruBridge,KaeruCandidateWindow,KaeruGhostOverlay}.swift`。[Secure Event Input](https://developer.apple.com/library/archive/technotes/tn2150/_index.html) をイベントの文字取得前、起動・切替・解除、IME 外からの確定要求、候補操作、周辺文、再変換、ポーリング、応答適用、復旧の各入口で検査。Secure 中に Enter を合成しない。
- [ ] Linux `src/ibus/{linux_ffi,protocol}.rs`。[IBus の定義](https://github.com/ibus/ibus/blob/main/src/ibustypes.h)と導入版の PASSWORD・PIN・PRIVATE、複合属性、通知順を照合。この環境の GI 列挙値は順に 8、9、2048。`focus_in_id` のオブジェクトパス、接続、フォーカス世代を組にし、エンジンポインタだけで以前の許可を使わない。HIDDEN_TEXT も遮断し、[入力欄の帰属条件](../architecture/input-security.md#本文取得前の判定)を満たして初めて処理する。初回の実欄で既定値 (0,0) は Private に限定する。識別不能・順序不明の場合と、保護解除の根拠がない機密欄では最初のキーから素通しし、周辺文も要求しない。受動通知は本文参照前に破棄。機密遷移時はフォーカス喪失による未確定文字の自動確定も抑止。
- [ ] Rust `src/ibus/{controller,stdio}.rs` でも判定。標準入力・パイプに来た旧要求は処理せず、UI の古い表示を消す。秘密らしさの文字列判定を主防御にしない。通知は固定文だけに変更。Private は既定 OFF とし、旧学習設定を反転して移行する。

### 2　状態・IPC・推論を分離する

1 の遮断を基に [状態モデル](../models/input-privacy.md) を実装する。入力先ごとの OS 要求と利用者指定の合成は一か所に置き、旧判定を同時に削除。設定を許可リストに使わない。

- [ ] `src/ibus/{controller,prediction,protocol,stdio}.rs`、`src/{engine,interaction/mod,interaction/ranking,interaction/segments,dictionary}.rs`。直接英語、混在、ライブ、確定と部分確定、校正、メニュー、学習の削除、統計、提案の全経路を権限表で制約。ロック取得前にも失効を伝達できるようにし、キュー済みの応答・書込は実行直前に再検査。
- [ ] `crates/kaeru-engine/src/{decoder,conversion_fsm,personal,llama_ffi}.rs`。Private の通常・ライブ変換には個人データを含まない要求と索引を渡す。モデル本体の再読込を毎回課さず、ワーカー所有の推論文脈だけを分離する。
- [ ] `src/tsf_server.rs`、TSF `pipe_client.rs`。ログオン単位の識別、ローカル限定、必要最小限の [名前付きパイプの権限](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)、接続相手のユーザー・セッションとサーバー実体の確認を送受信前に行う。作成失敗時は開かない。AppContainer、LPAC、低整合性の互換性は実機で確認し、権限を広げて通さない。クライアントに別の接続の操作やグローバルな学習切替、終了、管理を許さない。改行の有無にかかわらずフレーム受理前にメッセージ長を制限し、接続数、キュー、待ち時間も制限。子プロセスの世代・切断時の破棄も確認する。

### 3　Private を利用者に提供する

[ホームの Private と学習タブ](../requirements/input-security.md#画面)を実装する。手動指定はアプリ切替・再起動をまたいで維持し、自動判定で書き換えない。既存の設定変更経路で通知し、反映確認がとれない場合は完了表示しない。入力用 IPC からの設定変更を禁止する。

### 4 保存と移行

2 の世代管理とともに設計し、3 の UI と並行可。IME と設定の書き手を一本化し、学習の語と連接・ユーザー辞書・個人校閲ルールとプロファイルを認証付き暗号で保護する。鍵や本文を設定・コマンド引数・環境変数・通知・ログ・バックアップ用一時ファイルに出さない。外部 TSV 原本や明示エクスポートは自動変更せず平文となる境界を説明する。

- [ ] `src/{history,config,stats,diag_log,main}.rs`、`apps/kaeru-settings/src-tauri/src/lib.rs` と UI、各 OS の起動スクリプト、診断、インポート・エクスポート、削除経路を棚卸し。非機密の起動設定と個人保管庫を別にする。設定画面の一括保存で古い辞書や履歴を戻さない。外部辞書パス、URL、アプリ除外リストも個人情報として扱う。本文や鍵を起動設定に入れない。
- [ ] 対象は `config.json`、`history.json`、`suggestions.json`、管理下の `packs/`、各一時ファイルとバックアップ。起動側は `platforms/linux/kaeru-ibus.sh`、`platforms/macos/kaeru-macos-engine.sh`、`platforms/windows/scripts/start-kaeru-server.ps1`、`KAERU_IME_CONFIG`、テスト用の設定生成を更新する。統計は数値集計だけ、診断は既存の限定されたイベントだけ。`apps/kaeru-settings/src-tauri/src/lib.rs` の設定読込、提案の承認・却下、辞書の入出力・更新、全状態返却と学習操作も対象。
- [ ] [辞書更新処理](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/apps/kaeru-settings/src-tauri/src/lib.rs#L358-L403) は URL をプロセス引数へ出さず、管理下に作る辞書コピーを暗号化対象にする。手動・自動更新ともにダウンロード中のロックで破棄。外部原本と、アプリが生成するコピーを区別する。鍵失効時は [設定画面の保持値](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/apps/kaeru-settings/src/main.ts#L584-L596) も即時失効させる。
- [ ] 実績あるライブラリの [XChaCha20-Poly1305](https://doc.libsodium.org/secret-key_cryptography/aead/chacha20-poly1305/xchacha20-poly1305_construction) を第一候補に、依存・保守・OS 対応を確認。OS 乱数で利用者別の鍵と書込ごとの新しい nonce を生成。形式版・用途・保管庫 ID・世代を認証し、長さに上限を設けて認証成功後だけ内容を解析。自作暗号は禁止。
- [ ] [Keychain](https://developer.apple.com/documentation/security/keychain-services) は署名した設定バックエンドだけがアクセスできる構成を確認。[ユーザー単位の DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) はマシン単位のフラグを禁止し、保護済み鍵を本文と分離。[Secret Service](https://specifications.freedesktop.org/secret-service/latest/description.html) はサービスなし、ロック、対話拒否を通常の失敗経路にし、[検索属性](https://specifications.freedesktop.org/secret-service/latest/lookup-attributes.html)とラベルに秘密を置かない。鍵は非同期に取得し、入力中の問い合わせや解除ダイアログを禁止。
- [ ] Unix は専用ディレクトリ 0700、ファイル 0600 を作成時から指定。Windows はユーザー限定 ACL と継承を確認。安全な親、所有者、リンクやリパースポイント、排他作成を検証。個人データを世代ごとの暗号化スナップショットにまとめ、同一ディレクトリで暗号文だけを書き、同期、検証、原子的な置換と永続化を行う。現行ファイルを先に消さない。失敗時は個人機能を停止し、平文保存・無断初期化を禁止。
- [ ] 旧版の書き手を停止し、旧ファイルは明示移行時だけ読取専用で開く。[移行時の照合](../models/personal-vault.md#書込と復旧)に従い、全文や由来不明の提案をそのまま引き継がない。移行対象と対象外を分けて確認し、復号と照合に成功した一式だけを公開する。失敗時の旧形式への書戻し・自動再移行は禁止する。
- [ ] **旧平文の削除はオーナーの明示承認を要する別作業**。残存中は場所と保護範囲を表示し「すべて保護済み」と表示しない。学習のリセットと移行を混同しない。OS スナップショット、バックアップ、SSD の物理消去は保証外。

### 5　履歴を学習に統合

- [ ] [学習](../requirements/input-security.md#学習)は既定 ON。旧 `learning_history_enabled` は移行時だけ反転してホームの Private に統合する。学習履歴タブ、独立した履歴ログ、履歴だけを残す操作を廃止する。
- [ ] [保存単位](../models/personal-vault.md#学習の保存単位)は語と最小限の二語の連接に絞る。学習は候補の順位と次語予測に使い、モデルの再学習は行わない。対象外の確定全文を提案・別ファイル・ログにも残さない。
- [ ] [更新元の一本化](../architecture/input-security.md#学習の更新)に合わせ、旧ストア・二重加算・旧コマンドを削除。個別削除・全リセットは関連連接・索引・提案にも反映し、Private では変換からの参照・更新を止める。
- [ ] 打鍵中は保存先にアクセスしない。設定変更通知や世代に欠落があれば再同期まで個人化を停止する。

### 6 各段階の合格条件と出荷判定

最初の変更から検証する。合成入力だけを使い、各観測点が Normal で正に動作する対照試験を用意する。カウンタ・本文照合は隔離したテスト専用。結果報告、失敗文、CI 成果物に入力本文を載せない。

| 観測対象 | 必須の結果 |
|---|---|
| Windows 全列挙値、複合属性、照会失敗、macOS Secure 切替、IBus 通知順 | 検知以降の本文取得・送信、変換開始、推論開始、候補採用、確定、学習、通知、入力統計が各 0。過去の仕事の終了は別計数。IBus エンジン再利用、属性遅延、順序逆転、未通知時の最初のキーから検査 |
| 3×3 遷移と Idle、編集中、推論待機・実行中、候補選択中、確定・校正確認・保存中 | 同じ読み・同じ欄 ID の再利用、逆順応答、切断・再起動を含め旧結果反映と境界越え KV 再利用 0。Private では標準辞書と通常・ライブ変換を確認。個人辞書・学習・周辺文・確定後の予測・記録は 0 |
| 受理方法 | Enter・Tab・クリック・自動確定・部分確定・直接英語・手動変形・再変換を通常／ライブで検査。拒否時は副作用なし。許可時も二重学習なし |
| IPC と保存 | 別ユーザー・別セッション・リモート・同じログイン内の一般クライアントからの Private 解除や管理要求・不正サイズは拒否。鍵拒否、誤鍵、改変、切詰め、未知版、容量不足、同時更新、各書込点での強制終了を注入。旧確定版の消失、無断初期化、旧形式再利用、保護対象の新規平文出現は各 0 |
| 復旧と学習設定 | 同時初回起動、鍵作成直後の中断、切替前後のクラッシュ、管理レコード欠落、旧平文が残る状態での削除後再起動を検査。手動 Private の既定 OFF、学習設定の反転移行、設定破損、自動保護中に手動設定を変えて戻る場合を検証 |
| 学習 | 確定した語・二語のつながりを再起動後に確認。単語だけの案、単語と連接を使う案を[対比較](../BENCHMARKS.md#personal-learning)する。個別削除・全リセットと、キャンセル・二重操作・失敗・再起動・再学習を検査。手動 Private OFF で個別削除・全リセット後に IME で再検索しても再起動後の登録 0 件。移動・外部編集・置換や位置不明時の連接 0 件 |
| 設定の失効 | 編集・エクスポート・遅延応答・辞書更新中に鍵をロックし、旧表示の復活、書込、平文キャッシュ、URL の引数出現を 0 にする |
| 診断・設定 | [診断契約](../rules/diagnostic-privacy.md) と `tests/diagnostics_privacy.rs` を拡張。ファイル、一時領域、通知引数、標準出力・エラー、診断コピーと統計を検査。必須の Normal／Private の入力先への応答だけは許可 |
| 性能と精度 | [比較方法](../BENCHMARKS.md#commit-and-dictionary-isolation)を 7077da3 と実装版で再実行。490 件の Top-1/3/10 と誤補正、100 件の品質、通常／ライブ、即時 Space、入力と補完 p50/p95/p99、期限超過、KV 再利用を比較。学習 ON/OFF・満杯・鍵ロック中、平常時と競合時を別集計。打鍵同期 I/O 0。品質低下・誤補正増・期限超過増を許容しない。同じ機材で各条件を交互に最低 3 組測り、反復する遅延悪化は解消まで保留 |

過去の比較では Kaeru Large Q5_K_M、Linux CPU 4 スレッド、beam 設定 1、個人化なしの Space 490 件で Top-1/3/10 は 384 / 417 / 420、推論失敗・期限超過は 0、リリース品質 100 件は 89.7。今回の測定値ではない。実装時には同一のモデル・辞書・ライブラリで `scripts/repair_bench.py`、`scripts/typing_bench.py`、`scripts/release_quality.py` の入力経路も確認し、競合 CPU ワーカー 0・2 の両条件で再測定する。現行の `repair_bench.py` と `release_quality.py` は `IBUS_INPUT_HINT_PRIVATE` を送る。変更前後とも通常品質の測定には隔離プロファイルで学習 OFF・ヒントなしの同じ試験経路を使い、従来のヒント付き経路も別途残して保護を検証する。予測・ライブ・入力中の先読みは Normal で比較し、Private は個人化と周辺文を除いた Space とライブ変換を別に照合する。両者の待ち時間を混ぜない。

`cargo test --workspace`、workspace と TSF の Clippy、TSF 単体、macOS Swift テスト、隔離 IBus E2E、署名した配布構成の macOS・Windows と Linux の実機で確認。クロスコンパイルは実機確認に数えない。実装前の欠陥を検出するテストを先に作り、既存の品質条件を緩めない。プロトコル更新時は `scripts/engine_probe.py`、`smoke-engine.py`、タイピング・ランキング・補正・リリース評価の全クライアントとテスト用要求も同時に移行する。

## 独立レビューと判断事項

計画段階と実装完了時に、別々の担当が A「OS・IPC・流出」、B「状態・非同期・KV・学習」、C「暗号・権限・移行・障害」を独立に確認する。重大指摘の修正は該当担当が再確認する。未解消の P0/P1、必須検証の欠落、未決の必須判断があれば出荷しない。

計画版では 3 名の独立レビューで P1 指摘が延べ 12 件あった。A の 3 件、B の 4 件、C の 5 件を設計に反映し、各担当が再確認した。対象は計画とソースの照合まで。実装後は改めて 3 観点でコード・試験結果を確認する。検証に実パスワード・実ユーザー履歴を使わない。

以下は学習タブへの統合前のレビュー記録。変更後の確認とは区別する。

具体設計の独立レビューは `d468ca7` を基準とする。初回の P1 は次の 11 件。すべて修正し、同じ担当の対象限定の再確認 1 回で設計上の未解決 P0/P1 は 0 件。実装・実機・性能の検証結果は含まない。

| 担当 | 初回 | 設計に追加した条件 | 再確認 |
|---|---:|---|---|
| A | 4 | Win32 保護信号、常駐子の起動証明、IBus の欄の識別、無応答ホストの隔離 | 完了 |
| B | 4 | 初回判定と実保護の区別、管理側再起動時の閉鎖確認、後続打鍵の順序、置換後の本文一致 | 完了 |
| C | 3 | 初回だけの移行再開、旧履歴の保持期間、由来が曖昧な派生提案 | 完了 |

学習への統合後、`38e1657` を基準に画面、確定と入力状態、保存と失効を 3 名が独立に確認した。通常保存中の次の確定、欄ごとの失効通知の 2 件を遷移表と制御経路に反映し、各担当の再確認で未解決の P0/P1 は 0 件。[連続確定](../models/input-privacy.md#検証の対応)と[複数欄の同時保存](../models/personal-vault.md#不変条件と検査)の実装試験は未実施。

実装前にオーナーが判断する項目と推奨案を示す。

| 判断項目 | 推奨案 |
|---|---|
| 起動構成 | 入力欄の保護は現行プロセス内で完結。後続機能でも常駐プロセスの追加が必要と判明した場合に限り再検討 |
| Private 中のライブ変換 | 現在の未確定入力だけで動かす案。次の入力との分離を検証してから採用 |
| 学習の保持 | 新規プロファイルに 90 日を提案。既存データに遡って適用しない。旧平文の削除は別途オーナー承認を要する |
| OS との互換性 | IBus の属性が不明な間は最初のキーから素通しとする。[IBus での帰属判定](../architecture/input-security.md#本文取得前の判定)を先に実機で検証。未通知・エンジン再利用時の制約が通常入力を妨げる場合は出荷前に再設計。手動切替はホームに集約 |

残存リスクは OS・アプリによる通知漏れ、同一権限の侵害、既存の平文コピー、メモリダンプ、正規の古い暗号文への巻戻し。暗号化は稼働中の同権限プロセスからの完全な防御を保証しない。ネットワークサービス化、モデル再学習、リリース操作、CI 設定変更は範囲外。
