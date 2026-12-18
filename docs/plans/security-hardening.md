# Kaeru IME の入力保護・学習制御・保存保護

**Groundwork Critical／計画案**。対象は `agent/typing-plan` の [7077da3](https://github.com/yuru-lab/kaeru-ime/tree/7077da3b891a896374c5467dd2f82a94738a2446)。現時点では設計と調査だけで、下記の防御は未実装。対象版の [構成と保存先](../architecture/overview.md) は現行動作を示す。オーナー指定の「機密入力を受け取らない、利用者が学習を制御できる、保存した情報を保護する」を [権限表と遷移](../models/input-privacy.md) の合格条件にする。コード変更前に設計を確定し、各段階で現行仕様とテストを更新する。

設計の入口は[要件と受入試験](../requirements/input-security.md)。実装は[プロセスと通信](../architecture/input-security.md)、[入力の遷移](../models/input-privacy.md)、[保管庫と復旧](../models/personal-vault.md)に従う。

## 優先順位と調査結果

先にパスワード欄の入口を閉じる。次に全経路を既存セッションの同じ権限判定へ統合する。暗号化の完成を待たず、通知への本文出力と新規利用者の自動学習を止める。Private は IPC とモデルの分離を確認してから提供する。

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

- [ ] Windows `platforms/windows/kaeru-tsf/src/{text_service,client_state,keys,popup,pipe_client}.rs`。既存の Win32 Edit・RichEdit 保護、TSF の secure フラグと全 InputScope を併合。現在選択の照会失敗時には文書先頭で代用しない。[Microsoft の定義](https://learn.microsoft.com/en-us/windows/win32/api/inputscope/ne-inputscope-inputscope)の IS_PASSWORD、IS_NUMERIC_PASSWORD、IS_NUMERIC_PIN、IS_ALPHANUMERIC_PIN、IS_ALPHANUMERIC_PIN_SET を Sensitive にする。現在ブロック中の IS_PRIVATE は保護を弱めず当面 Sensitive に維持。IS_TEXT・一般数値欄を誤遮断しない。照会の HRESULT と実行結果、未実行、空スコープを区別。現在の欄の正常な「指定なし」だけを通常扱い。同一コンテキスト内の移動時もテストキー・実キー・周辺文・確定・遅延処理で再判定。
- [ ] macOS `platforms/macos/KaeruIME/{KaeruInputController,KaeruBridge,KaeruCandidateWindow,KaeruGhostOverlay}.swift`。[Secure Event Input](https://developer.apple.com/library/archive/technotes/tn2150/_index.html) をイベントの文字取得前、起動・切替・解除、IME 外からの確定要求、候補操作、周辺文、再変換、ポーリング、応答適用、復旧の各入口で検査。Secure 中に Enter を合成しない。
- [ ] Linux `src/ibus/{linux_ffi,protocol}.rs`。[IBus の定義](https://github.com/ibus/ibus/blob/main/src/ibustypes.h)と導入版の PASSWORD・PIN・PRIVATE、複合属性、通知順を照合。この環境の GI 列挙値は順に 8、9、2048。`focus_in_id` のオブジェクトパス、接続、フォーカス世代を組にし、エンジンポインタだけで以前の許可を使わない。HIDDEN_TEXT も遮断し、[専用エンジンでの帰属条件](../architecture/input-security.md#本文取得前の判定)を満たして初めて処理する。旧値と区別できない既定値、通知なし、遅延中、順序不明なら先頭キーからパススルーし、周辺文も要求しない。通知しないクライアントで日本語入力できなくなる互換性リスクを実機評価し、例外を暗黙に入れない。受動通知は本文参照前に破棄。機密遷移時はフォーカス喪失による未確定文字の自動確定も抑止。
- [ ] Rust `src/ibus/{controller,stdio}.rs` でも判定。標準入力・パイプに来た旧要求は処理せず、UI の古い表示を消す。秘密らしさの文字列判定を主防御にしない。通知は固定文だけに変更。新規学習 OFF の識別条件を確定して先行適用。

### 2　状態・IPC・推論を分離する

1 の遮断を基に [状態モデル](../models/input-privacy.md) を実装する。入力先ごとの OS 要求と利用者指定の合成は一か所に置き、旧判定を同時に削除。設定を許可リストに使わない。

- [ ] `src/ibus/{controller,prediction,protocol,stdio}.rs`、`src/{engine,interaction/mod,interaction/ranking,interaction/segments,dictionary}.rs`。直接英語、混在、ライブ、確定と部分確定、校正、メニュー、履歴削除、統計、提案の全経路を権限表で制約。ロック取得前にも失効を伝達できるようにし、キュー済みの応答・書込は実行直前に再検査。
- [ ] `crates/kaeru-engine/src/{decoder,conversion_fsm,personal,llama_ffi}.rs`。Private の明示変換には個人データを含まない要求と索引を渡す。モデル本体の再読込を毎回課さず、ワーカー所有の推論文脈だけを分離する。
- [ ] `src/tsf_server.rs`、TSF `pipe_client.rs`。ログオン単位の識別、ローカル限定、必要最小限の [名前付きパイプの権限](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)、接続相手のユーザー・セッションとサーバー実体の確認を送受信前に行う。作成失敗時は開かない。AppContainer、LPAC、低整合性の互換性は実機で確認し、権限を広げて通さない。クライアントに別の接続の操作やグローバルな学習切替、終了、管理を許さない。改行の有無にかかわらずフレーム受理前にメッセージ長を制限し、接続数、キュー、待ち時間も制限。子プロセスの世代・切断時の破棄も確認する。

### 3　Private を利用者に提供する

2 の合格後、macOS メニュー、Windows `langbar.rs`、IBus プロパティ、`apps/kaeru-settings/src/main.ts` と Tauri コマンドを同一の利用者指定に接続する。利用者のログインセッションごとに信頼済みの所有者を一つにし、権限変更と入力用 IPC を分離する。入力プロセスからの管理命令は拒否。Windows の言語バーは [既存の設定起動経路](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/platforms/windows/kaeru-tsf/src/langbar.rs#L402-L418) から該当画面を開き、本人が信頼済み UI で確定する。起動引数や URL だけで OFF にしない。ほかの OS も同等の信頼境界を満たす。鍵アイコンと文字で「プライベート」「OS により保護中」「切替中」を区別。要求元以外も即時遮断し、反映確認のないプロセスでは入力を再開しない。[応答しない入力接続](../models/input-privacy.md#ログイン内の切替)の隔離後は、正常な接続だけ再開できる。制御経路が切れたら旧許可を失効し、再接続・世代確認まで保護を緩めない。別プロセスからの変更では、未確認の宛先を含めて切替完了を表示しない。端末間同期や入力先別の利用者指定は対象外。OS 由来の制約を解除する操作は提供しない。

### 4 保存と移行

2 の世代管理とともに設計し、3 の UI と並行可。IME と設定の書き手を一本化し、履歴・隣接語・登録提案・ユーザー辞書・個人校閲ルールとプロファイルを認証付き暗号で保護する。鍵や本文を設定・コマンド引数・環境変数・通知・ログ・バックアップ用一時ファイルに出さない。外部 TSV 原本や明示エクスポートは自動変更せず平文となる境界を説明する。

- [ ] `src/{history,config,stats,diag_log,main}.rs`、`apps/kaeru-settings/src-tauri/src/lib.rs` と UI、各 OS の起動スクリプト、診断、インポート・エクスポート、削除経路を棚卸し。非機密の起動設定と個人保管庫を別にする。設定画面の一括保存で古い辞書や履歴を戻さない。外部辞書パス、URL、アプリ除外リストも個人情報として扱う。本文や鍵を起動設定に入れない。
- [ ] 対象は `config.json`、`history.json`、`suggestions.json`、管理下の `packs/`、各一時ファイルとバックアップ。起動側は `platforms/linux/kaeru-ibus.sh`、`platforms/macos/kaeru-macos-engine.sh`、`platforms/windows/scripts/start-kaeru-server.ps1`、`KAERU_IME_CONFIG`、テスト用の設定生成を更新する。統計は数値集計だけ、診断は既存の限定されたイベントだけ。`apps/kaeru-settings/src-tauri/src/lib.rs` の設定読込、提案の承認・却下、辞書の入出力・更新、全状態返却と履歴操作も対象。
- [ ] [辞書更新処理](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/apps/kaeru-settings/src-tauri/src/lib.rs#L358-L403) は URL をプロセス引数へ出さず、管理下に作る辞書コピーを暗号化対象にする。手動・自動更新ともにダウンロード中のロックで破棄。外部原本と、アプリが生成するコピーを区別する。鍵失効時は [設定画面の保持値](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/apps/kaeru-settings/src/main.ts#L584-L596) も即時失効させる。
- [ ] 実績あるライブラリの [XChaCha20-Poly1305](https://doc.libsodium.org/secret-key_cryptography/aead/chacha20-poly1305/xchacha20-poly1305_construction) を第一候補に、依存・保守・OS 対応を確認。OS 乱数で利用者別の鍵と書込ごとの新しい nonce を生成。形式版・用途・保管庫 ID・世代を認証し、長さに上限を設けて認証成功後だけ内容を解析。自作暗号は禁止。
- [ ] [Keychain](https://developer.apple.com/documentation/security/keychain-services) は署名した設定バックエンドだけがアクセスできる構成を確認。[ユーザー単位の DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) はマシン単位のフラグを禁止し、保護済み鍵を本文と分離。[Secret Service](https://specifications.freedesktop.org/secret-service/latest/description.html) はサービスなし、ロック、対話拒否を通常の失敗経路にし、[検索属性](https://specifications.freedesktop.org/secret-service/latest/lookup-attributes.html)とラベルに秘密を置かない。鍵は非同期に取得し、入力中の問い合わせや解除ダイアログを禁止。
- [ ] Unix は専用ディレクトリ 0700、ファイル 0600 を作成時から指定。Windows はユーザー限定 ACL と継承を確認。安全な親、所有者、リンクやリパースポイント、排他作成を検証。個人データを世代ごとの暗号化スナップショットにまとめ、同一ディレクトリで暗号文だけを書き、同期、検証、原子的な置換と永続化を行う。現行ファイルを先に消さない。失敗時は個人機能を停止し、平文保存・無断初期化を禁止。
- [ ] 移行時は旧版の書き手を停止し、旧設定・履歴・提案・管理下の辞書を読取専用で厳密に検証。空の既定値で破損を隠さない。旧パスを上書きせず、新しい起動設定と暗号文を別名で作る。復号後に全レコード・回数・時刻・順序・ルールを照合し、[保存の状態とイベント](../models/personal-vault.md#状態と遷移) に従い、検証済みの暗号文・鍵 ID・起動設定を指す一つの管理レコードの確定を切替点とする。鍵の初回作成は検証済み新規または明示承認した初回移行だけで許可し、既存鍵紛失時は再発行しない。起動時に切替済みなら旧版へ戻さない。移行途中の障害は旧データを維持し、明示再試行。移行専用の読取処理に限定し、通常動作での二重書込・互換分岐を廃止。
- [ ] **旧平文の削除はオーナーの明示承認を要する別作業**。残存中は場所と保護範囲を表示し「すべて保護済み」と表示しない。履歴削除と移行を混同しない。OS スナップショット、バックアップ、SSD の物理消去は保証外。

### 5　学習と保持の制御

- [ ] 新規プロファイルは学習・提案を OFF。旧版は [初回起動で既定設定を保存する](https://github.com/yuru-lab/kaeru-ime/blob/7077da3b891a896374c5467dd2f82a94738a2446/src/config.rs#L749-L773) ため、既存の true だけでは同意を証明できない。OFF は維持し、同意記録のない ON はデータを消さず参照・更新を停止。本人の再確認後に用途ごとの同意と説明の版を保管庫に保存する。他項目の保存、欠落値・破損を ON と解釈しない。有効化前に読み、表記、隣接語、回数、時刻、保存先、保持期間を説明。鍵が使えない間は有効化不可。
- [ ] 学習停止では個人履歴の参照と更新を即時停止し、メモリ索引を消去。保存済み履歴と利用者が登録した辞書は保持する。個別・全削除は対応する前後の連鎖と派生提案も削除し、保留保存や古い画面から復活させない。[適用対象の記録](../models/personal-vault.md#保持期間と削除の対象)のみ最終使用・適用開始の遅い方から期間を判定し、起動・解除・定期処理で期限切れを除く。暗号化状態、鍵の利用可否、削除失敗と再試行を表示する。
- [ ] 打鍵経路ではディスクを読まず、変更通知と世代付きメモリ参照を使う。鍵・同期保存はバックグラウンドで行う。通知欠落や他プロセスの更新競合を検出したら読込完了まで個人機能を停止。保存成功前の学習と保存済みデータを区別する。

### 6 各段階の合格条件と出荷判定

最初の変更から検証する。合成入力だけを使い、各観測点が Normal で正に動作する対照試験を用意する。カウンタ・本文照合は隔離したテスト専用。結果報告、失敗文、CI 成果物に入力本文を載せない。

| 観測対象 | 必須の結果 |
|---|---|
| Windows 全列挙値、複合属性、照会失敗、macOS Secure 切替、IBus 通知順 | 検知以降の本文取得・送信、変換開始、推論開始、候補採用、確定、学習、通知、入力統計が各 0。過去の仕事の終了は別計数。IBus エンジン再利用、属性遅延、順序逆転、未通知時の最初のキーから検査 |
| 3×3 遷移と Idle、編集中、推論待機・実行中、候補選択中、確定・校正確認・保存中 | 同じ読み・同じ欄 ID の再利用、逆順応答、切断・再起動を含め旧結果反映と境界越え KV 再利用 0。Private では標準辞書と明示変換が動き、個人辞書・履歴・周辺文・自動推論・記録は 0 |
| 受理方法 | Enter・Tab・クリック・自動確定・部分確定・直接英語・手動変形・再変換を通常／ライブで検査。拒否時は副作用なし。許可時も二重学習なし |
| IPC と保存 | 別ユーザー・別セッション・リモート・同じログイン内の一般クライアントからの Private 解除や管理要求・不正サイズは拒否。鍵拒否、誤鍵、改変、切詰め、未知版、容量不足、同時更新、各書込点での強制終了を注入。旧確定版の消失、無断初期化、旧形式再利用、保護対象の新規平文出現は各 0 |
| 復旧と同意 | 同時初回起動、鍵作成直後の中断、切替前後のクラッシュ、管理レコード欠落、旧平文が残る状態での削除後再起動を検査。自動作成した ON、別項目だけの保存、明示 OFF、欠落・破損、同意記録ありを区別 |
| 設定の失効 | 編集・エクスポート・遅延応答・辞書更新中に鍵をロックし、旧表示の復活、書込、平文キャッシュ、URL の引数出現を 0 にする |
| 診断・設定 | [診断契約](../rules/diagnostic-privacy.md) と `tests/diagnostics_privacy.rs` を拡張。ファイル、一時領域、通知引数、標準出力・エラー、診断コピーと統計を検査。必須の Normal／Private の入力先への応答だけは許可 |
| 性能と精度 | [比較方法](../BENCHMARKS.md#commit-and-dictionary-isolation)を 7077da3 と実装版で再実行。490 件の Top-1/3/10 と誤補正、100 件の品質、通常／ライブ、即時 Space、入力と補完 p50/p95/p99、期限超過、KV 再利用を比較。学習 ON/OFF・満杯・鍵ロック中、平常時と競合時を別集計。打鍵同期 I/O 0。品質低下・誤補正増・期限超過増を許容しない。同じ機材で各条件を交互に最低 3 組測り、反復する遅延悪化は解消まで保留 |

過去の比較では Kaeru Large Q5_K_M、Linux CPU 4 スレッド、beam 設定 1、個人化なしの Space 490 件で Top-1/3/10 は 384 / 417 / 420、推論失敗・期限超過は 0、リリース品質 100 件は 89.7。今回の測定値ではない。実装時には同一のモデル・辞書・ライブラリで `scripts/repair_bench.py`、`scripts/typing_bench.py`、`scripts/release_quality.py` の入力経路も確認し、競合 CPU ワーカー 0・2 の両条件で再測定する。現行の `repair_bench.py` と `release_quality.py` は `IBUS_INPUT_HINT_PRIVATE` を送る。変更前後とも通常品質の測定には隔離プロファイルで学習 OFF・ヒントなしの同じ試験経路を使い、従来のヒント付き経路も別途残して保護を検証する。予測・ライブ・入力中の先読みは Normal で比較し、Private は個人化と文脈を除いた明示変換を照合する。両者の待ち時間を混ぜない。

`cargo test --workspace`、workspace と TSF の Clippy、TSF 単体、macOS Swift テスト、隔離 IBus E2E、署名した配布構成の macOS・Windows と Linux の実機で確認。クロスコンパイルは実機確認に数えない。実装前の欠陥を検出するテストを先に作り、既存の品質条件を緩めない。プロトコル更新時は `scripts/engine_probe.py`、`smoke-engine.py`、タイピング・ランキング・補正・リリース評価の全クライアントとテスト用要求も同時に移行する。

## 独立レビューと判断事項

計画段階と実装完了時に、別々の担当が A「OS・IPC・流出」、B「状態・非同期・KV・学習」、C「暗号・権限・移行・障害」を独立に確認する。重大指摘の修正は該当担当が再確認する。未解消の P0/P1、必須検証の欠落、未決の必須判断があれば出荷しない。

計画版では 3 名の独立レビューで P1 指摘が延べ 12 件あった。A の 3 件、B の 4 件、C の 5 件を設計に反映し、各担当が再確認した。対象は計画とソースの照合まで。実装後は改めて 3 観点でコード・試験結果を確認する。検証に実パスワード・実ユーザー履歴を使わない。

具体設計の独立レビューは `d468ca7` を基準とする。初回の P1 は次の 11 件。すべて修正し、同じ担当の対象限定の再確認 1 回で設計上の未解決 P0/P1 は 0 件。実装・実機・性能の検証結果は含まない。

| 担当 | 初回 | 設計に追加した条件 | 再確認 |
|---|---:|---|---|
| A | 4 | Win32 保護信号、常駐子の起動証明、IBus の欄の識別、無応答ホストの隔離 | 完了 |
| B | 4 | 初回判定と実保護の区別、管理側再起動時の閉鎖確認、後続打鍵の順序、置換後の本文一致 | 完了 |
| C | 3 | 初回だけの移行再開、旧履歴の保持期間、由来が曖昧な派生提案 | 完了 |

実装前にオーナーが判断する項目と推奨案を示す。

| 判断項目 | 推奨案 |
|---|---|
| 起動構成 | 設定アプリの Rust 側をログイン中の管理担当とし、画面を閉じたら WebView を解放。プロセス増分のメモリ、起動時間、待機時 CPU、障害からの復帰を配布構成で測定 |
| Private の有効期間 | アプリをまたいで同じログイン中は維持し、再ログイン時に利用者指定を解除。OS の制約は常に優先 |
| 学習への同意 | 新規は OFF。旧版の ON に同意記録がなければ、データを保全し、再同意まで参照・更新を停止 |
| 履歴の保持 | 新たに有効化する際に 90 日を提案。既存データに遡って適用しない。旧平文の削除は別途オーナー承認を要する |
| OS との互換性 | IBus の属性が不明な間は最初のキーから素通しとする。[IBus での帰属判定](../architecture/input-security.md#本文取得前の判定)を先に実機で検証。未通知・エンジン再利用時の制約が通常入力を妨げる場合は出荷前に再設計。Windows の IS_PRIVATE は引き続き Sensitive とし、利用者の切替は言語バーから設定画面を開いて確定 |

残存リスクは OS・アプリによる通知漏れ、同一権限の侵害、既存の平文コピー、メモリダンプ、正規の古い暗号文への巻戻し。暗号化は稼働中の同権限プロセスからの完全な防御を保証しない。ネットワークサービス化、モデル再学習、リリース操作、CI 設定変更は範囲外。
