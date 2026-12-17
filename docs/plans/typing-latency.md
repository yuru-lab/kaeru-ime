# 日本語の打鍵を予測待ちから切り離し、ライブ変換の途中表示を安定させる

**提案・未実装**　まずライブ変換で入力末尾が消える不具合を防ぎ、通常入力の打鍵ごとの処理から言語モデルの採点を外す。次に、入力再開時に直前の推論を待たないようにする。ライブ変換の候補を変える判断は、意図した表記と途中表示を比較してから行う。

## 目的と範囲

Mac で日本語を入力したとき、文中でも打った文字がすぐに未確定文字列に反映され、候補更新の途中で入力を再開しても引っかからないようにする。通常とライブの両方が使う Rust の制御を対象にする。速さのために Space の探索や短い読みの補完を削らない。

- **オーナーの観察**　この依頼で「通常、タイプしてすぐ文字が出ない」「ライブ変換、タイプ遅延が無いが少しおバカ？」。機種、利用アプリ、モデル、許容遅延は未指定。
- **対象外**　モデル再学習、量子化や GPU 既定値の変更、設定追加、英語・確定後予測の仕様変更、CI・リリース設定変更。全かな漢字変換を非同期化する計画でもない。

## 根拠

[現状の状態モデル](../models/japanese-preedit.md) を参照。キーの解釈は `InputKeyFsm`、候補の探索は `ConversionPipelineFsm` が担う。両者の間で「この編集には、まだこの予測が必要か」を管理しているのは、複数の予約フラグと OS タイマーである。

1. **通常入力**　[毎打鍵の予測](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L790-L808) はポップアップとインラインのどちらかが有効なら走る。[辞書候補の後段](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/decoder.rs#L3433-L3498) は左文脈と候補があれば最大 8 候補を採点する。既定の 500 ms は表示までの待ち時間で、この採点を遅らせない。ポップアップだけの無効化や待ち時間調整では解消しない。
2. **再開時**　[キー受信](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/KaeruIME/KaeruInputController.swift#L359-L395) は Rust の応答後に [未確定文字を反映](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/KaeruIME/KaeruInputController.swift#L547-L561) する。別スレッドの Poll も同じロックと直列の標準入出力を通る。表示の世代チェックだけでは、送信済み Poll の残り時間を待つ可能性がある。
3. **ライブ**　語尾の「か」等や進捗条件で同期変換し、既に変換済みの先頭に追加入力を連結する。暫定結果が全文に一致すると停止後の更新予約もない。通常の停止後の先頭も同じ `convert_live` 由来になり得る。両モードの Space は [本変換](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L3293-L3345) を使う。Mac 既定の探索幅 1 では、純日本語の短い読みの本変換は [探索幅を 3 に広げ、条件付きで文脈なしの再探索を行う](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/conversion_fsm.rs#L462-L533)。毎打鍵の補完採点を省いても Space の探索は残せる。

### 最新 main での再測定

`d0c1c3b0242654f1bc4a91828b050a8f66ab780a`、Linux、release、libllama v1.2.0、Kaeru Large Q5_K_M、CPU 4 スレッド指定、GPU 0、探索幅 1。時刻は JSONL を送る直前から応答の一行を読み終えるまで。各 237 打鍵、単位 ms。Mac の描画時間を含まない。

| 条件 | 中央値 | p95 | 16.67 ms 超 |
|---|---:|---:|---:|
| 通常、左文脈なし | 0.033 | 0.179 | 0 |
| 通常、左文脈あり | 19.557 | 30.822 | 145 |
| ライブ、左文脈あり | 0.019 | 10.938 | 3 |
| 通常、左文脈あり、ポップアップ・インライン両方 OFF | 0.013 | 0.015 | 0 |

通常・左文脈ありで入力後に送った Poll は 18 回で中央値 64.715 ms。全打鍵がこの時間を待つわけではない。旧作業ツリー（`d6e9d92` と未コミット差分、libllama 0.9.0）の一時コピーで採点部分だけ除外した対照実験は中央値 19.46 → 0.05 ms。最新 main での改善量は実装後に測り直す。

**打鍵時間の再現手順**　空の一時設定と履歴で `kaeru-ime ibus-stdio --user-config` を起動。上記条件を [Mac ランチャー](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/kaeru-macos-engine.sh#L101-L109) と同様に指定する。各語で reset → focus_in → set_surrounding_text（空、または「明日の会議について、」の末尾）→ 1 文字ずつ ime_key_event → 予約があれば最後に Poll を 1 回送る。打鍵間隔を空けず、次の 6 語を 1 周ウォームアップ後に 3 周。Poll は打鍵の集計から除外する。

```text
kyouhaiitenkidesu ashitanokaigi henkan nihongo yoroshikuonegaisimasu ohayougozaimasu
```

**入力再開の切り分け**　同じ左文脈で `ashitanokaigi` の後、500 ms で Poll を送信し、応答を待たずに 5 ms 後に `w` を送った。キー送信からその応答までの中央値は **89.92 ms**、Poll を送らず同じ 505 ms 後に入力した対照は **24.13 ms**（各 18 回、初回除外）。Swift のロックがなくても標準入出力の直列処理で遅延が生じる。

**表記の比較**　次の 22 入力 × 上記 2 文脈で、各モードの自動更新後と Space 後を比較。各語で最後に予約があれば 1 回照会した。自動更新後のライブ表示と通常の先頭候補は 44/44 一致し、Space 後の両モードの先頭も 44/44 一致した。一方、ライブ表示と Space 後の先頭は 6/44 で異なった。80 ms 間隔の `ashitanokaigi` は左文脈なしで「明日の日いぎ」→ 停止後「あしたの会議」→ Space「明日の会議」。同音異義語の違いだけで正誤は決められない。

```text
ashitanokaigi kyouhaiitenkidesu kanji henkann kaeru hashi nikai kisha kouen seikou koushou
kaigi kikan kikai suisenn yoyaku shiyou oshokuji kousei igai kakunin kachou
```

## 設計と実装順

### 1. 表示用の先頭と選択候補を分け、打った文字を守る

- [ ] ライブで `ashitana` と入力して末尾更新前に ↓ → Enter を押すと「明日な」の「な」が落ちて「明日」が確定した。BackTab → Enter では「アシタ」、直接 Enter と Tab → Enter では「明日な」だった。最新 main の共通エンジンに左文脈なし、学習 OFF で JSONL のキーイベントを送り再現した。学習への影響はテスト用のメモリ内履歴で検証する。
- [ ] まず状態モデルを更新し、読みや生のキー列の変更時に選択候補を失効させる。保持してよいのは一致する先頭の**表示**だけ。変換失敗時も古い一覧を復活させない。候補なしの ↓ は現読みの本変換、逆巡回は旧一覧を選ばない。ライブの Tab で本変換できた操作を維持するため、候補の有無だけで分岐する [キー判定](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/input_fsm.rs#L915-L927) も見直す。通常 Tab の選択と英数の補完は変えない。

### 2. 通常の打鍵からモデル採点を外す

- [ ] [候補収集](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/decoder.rs#L3099-L3164) と文脈によるモデル採点を分ける。既存の `predict` は両方を使い、通常の打鍵では収集と事前スコアによる整列まで。左文脈を空にする近道は履歴・直前の語・グラフの手掛かりまで失うので採らない。
- [ ] 通常の候補表示が有効なら、停止後に最新の読みで一度だけ文脈採点し、現行の変換・補完・続き予測に合流する。2〜4 かなでは変換先頭とそれと異なる補完を優先する。停止前の Tab とインラインのみの場合は軽量候補を即時に使い、表示済みインライン候補は勝手に入れ替えない。この場合の先頭順位の変化を別に評価する。
- [ ] 予測とインライン両方 OFF なら予測を作らない。AI 無効・機密・private の制限を守る。補完候補と本変換の選択・確定処理を混ぜない。ここで打鍵単体の効果と Poll の増分を測る。**停止後の処理中に再開する問題は次項まで残る。**

### 3. 自動推論を通信から分離する

- [ ] 実装前に [状態モデル](../models/japanese-preedit.md) を以下の設計へ更新し、後述の失敗テストを先に書く。既存の Idle / Composing / Converting は維持し、自動処理の予約だけを排他的な状態にする。v2 に不要になる予約フラグは該当経路から除く。
- [ ] Rust の常駐セッションに推論の実行先を一つ置く。モデル・KV キャッシュは単独所有とし、入力スレッドが推論中のロックを取らずに辞書検索できるよう、読み取り専用の辞書と確定時に更新する個人索引を推論から分ける。モデルの二重ロードや打鍵ごとの辞書コピーは禁止。明示変換・履歴更新・設定反映も含めて順序を検証する。
- [ ] 実行中 1 件と置換可能な最新予約 1 件まで。結果も最新の 1 件だけ保持。通常は停止時、ライブは既存の節目または末尾待ちで起動し、結果は Poll で回収する。自動計算は確定・学習・統計上の明示変換を発生させない。明示変換を優先し、古い計算には [既存の中断フラグ](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/llama_ffi.rs#L715-L728) を各段で渡す。中断が遅れても正しさは結果の照合で守る。
- [ ] `poll_after_ms` を再利用する。未完了なら `handled=false` で次回時刻だけ返し、表示を消さない。Windows は [再予約済み](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/windows/kaeru-tsf/src/text_service.rs#L697-L708)。[Mac](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/KaeruIME/KaeruInputController.swift#L685-L704) と [Linux](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/linux_ffi.rs#L352-L372) は表示変更のない応答でもタイマーだけ再設定できるようにする。新しいキーへの応答を待たせる長い Poll や無期限の再照会を作らない。

**遷移案**　入力先、`composition_id`、編集ごとに更新する世代の組で仕事を識別する。世代を入力先の再利用で巻き戻さない。

Rust は v2 の日本語自動更新の各予約に再利用しない `poll_id` を付ける。OS は予約時の値をタイマーに保持し、Poll にそのまま返す。新しい予約の値を発火時に読み直さない。Rust は入力先・予約 ID の検証を予約や結果の消費前に行う。対象予約で ID なし・不一致なら更新なしとし、旧コールバックが現タイマーを止めることも防ぐ。接続をまたいで旧 Poll を再送しない。この対象外の Poll は従来どおり。現予約でも単調時計で早すぎる発火を検出する。失敗時の中断期限も開始時に決め、Poll で延長しない。

| 状態・イベント | 次の状態と効果 |
|---|---|
| 編集、削除、読みの変更 | 前世代を失効し、原文を即時反映。対象外は予約なし、対象は待ち、節目なら実行を依頼 |
| 待ちで早すぎる Poll ／ 期限到来 | 残り時間を返す ／ 一度だけ依頼し実行中へ |
| 実行中の Poll | 未完なら再予約。現世代の完了なら編集中・同一入力先・未選択・許可中を再確認し一度だけ表示して予約なしへ |
| 空、失敗、期限切れ、実行先の切断 | 現世代の予約を終え、原文と有効な手動選択を保持。自動再試行しない |
| 移動、変形、選択、確定、取消、フォーカス交代、設定・機密区分変更、リセット | 先に世代を失効し保留結果を破棄。キー本来の処理へ。入力先を戻しても旧結果は復活させない |
| 任意の旧結果・重複結果、予約なしの Poll | 現世代の表示・予約・確定・履歴を一切変えない |
| 終了・再起動 | 予約破棄と中断を要求し、所有者が実行終了後に推論資源を解放。旧接続の応答を適用しない |

### 4. ライブの途中表示と確定を検証する

- [ ] 「あしたのか」の「か」のように語の途中でも境界とみなす例を固定し、入力中の変換済み範囲、未完成のローマ字、停止後、Enter、Space を別々に記録する。最初に試す変更は曖昧な語尾での早すぎる変換を抑え、直前の有効な先頭に新しいかなをつなぐこと。単純な文字除外で別の進捗条件に入る例も含める。
- [ ] 停止後の本変換はまず固定例で比較する。意図した正解に対する改善、再描画回数、追加の推論時間を確認できるまで自動適用しない。既に全文がプレビュー済みなら再予約されない経路も検証対象。Enter は手動選択を優先し、全文一致した表示はそのまま一度だけ確定する。未一致の場合は従来の左右文脈付きライブ変換を保つ。

## 不変条件と受け入れテスト

| 観点 | 現状で検出する問題と合格条件 |
|---|---|
| 打鍵 | 偽の採点器で左文脈ありの入力を検査。現状の同期採点を検出し、変更後は通常・ライブとも通常文字追加中の同期モデル呼出し 0。停止前の Tab、インラインのみ、両方 OFF を別ケースにする |
| 旧候補 | テスト用変換器で「あした」→「明日」を返し「な」を追加。末尾更新の待ち・実行中・失敗時の各状態から ↓、BackTab、Tab、直接 Enter を試す。先頭だけの確定・履歴登録は 0、表示では「明日」を維持 |
| 旧タイマー | 同一入力先で `ashi` の予約 N を遅らせ、`tana` を追加入力。N+1 の期限後・結果完成後に N、N+1、再度 N+1 を送る。現状は最初の Poll が更新を消費し、2 回目は未処理応答になることを JSONL で確認。変更後は 2 回目だけで表示する |
| 再開 | 推論をバリアで止め、完了を解放する前に次の文字と Backspace の応答を得る。現状は直列処理で後続応答を得られない。未完了の照会で表示を消さず、完了と失敗の両方で再予約が止まる |
| 順序とプライバシー | 同じ読みに戻る編集、A→B→A、早着・重複 Poll、選択、Esc、Enter、private、パスワード、PIN、再読み込みを全待ち状態から注入。古い結果の適用、二重確定、意図しない学習、入力内容のログ出力は各 0。時刻は注入し、待ち時間依存のテストを避ける |
| 品質 | 44 条件で変更前後の Space 先頭と Enter 確定を突き合わせる。正解付きの補完・同音異義語・文脈・ユーザー辞書の Top-1 と上位候補を分け、既存の合格条件を維持。ライブの対象例では誤った途中置換を減らし、先頭のちらつき・未完成文字の脱落を増やさない |
| 実機 | 同一 Mac、同一アプリ・モデルで空欄／文中、連打／80 ms 間隔／停止直後の再開を別集計。各条件 200 打鍵以上。提案目標は暖機後の通常文字キーで応答 p95 ≤ 8 ms、IMK 受信から setMarkedText 戻りまで p95 ≤ 16.7 ms。p50・p95・最大、初打、候補表示まで、Space、Enter は別記。実画面の描画完了とは区別する |

## 影響箇所と検証

- 共通処理は `src/ibus/{controller,protocol,stdio,linux_ffi}.rs`、`src/interaction/mod.rs`、`src/tsf_server.rs`。エンジンは `crates/kaeru-engine/src/{input_fsm,conversion_fsm,decoder,llama_ffi,personal,release_metrics}.rs`。既存の採点付き API は `crates/kaeru-engine/src/bin/kaeru-engine-bench.rs` でも使う。設定の境界は `src/config.rs` と `apps/kaeru-settings/src/main.ts`。
- OS は `platforms/macos/KaeruIME/{KaeruInputController,KaeruBridge}.swift`、`platforms/windows/kaeru-tsf/src/{text_service,client_state,pipe_client,popup}.rs`。[TSF の状態モデル](../models/windows-tsf-composition.md) と [診断の制約](../rules/diagnostic-privacy.md) を維持。実機では入力本文を収集せず、合成入力と区間時間だけを使う。
- `src/ibus/tests.rs`、`tests/{protocol,chaos_and_live_conversion}.rs`、`platforms/macos/test_macos_bridge.swift`、TSF の `client_state_test.rs`、`tests/test_ibus_e2e.py` で該当境界を確認。予約 ID の伝搬は OS 3 系統、標準入出力のテスト、`scripts/release_quality.py` を一緒に更新する。既存の即時 Poll テストでは時計を進め、確定と候補の検証を保持し、実ワーカーの複数 Poll を別途試す。
- 実装時は `./scripts/run-all-tests.sh` と各 OS の実機確認。[配布品質検証](../models/release-quality.md) は多くの変換で private を使い、文中の打鍵を単独集計しない。既存の [Poll 回数、推論記録数、時間・精度基準](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/scripts/release_quality.py#L65-L141) は維持する。推論記録はスレッド単位なので開始・完了を同じ実行先で記録する。

## スライス・限界・未決のこと

1 は確定内容の保護、2 は同期処理の短縮で、それぞれ独立して検証できる。3 は 1 と 2 の後に行い、共有資源と 3 OS のタイマーを一緒に検証する。4 の比較は先行でき、表示規則の変更は 3 の後に独立して判断する。各変更はテストと設計更新を同時に行い、問題時はその差分を Git で戻す。最後に恒久的な制約を設計文書に残し、この計画を削除する。

**unverified**　Mac 実機のロック待ちと描画、提案目標の達成、停止後の本変換による正解率の改善。まず 1〜3 を進め、4 の比較で根拠が得られるまで、停止後の自動的な本変換への切替は保留する。
