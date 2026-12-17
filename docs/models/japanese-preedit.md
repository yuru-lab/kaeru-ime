# 日本語の編集中に予測とライブ変換が返るまで

**現状のモデル（as-built）**。対象は v2 の日本語入力で、通常のかな入力から自動候補の更新までを扱う。通常入力では候補を隠している間も変換エンジンの計算を待つ。ライブ変換では直近の変換済み部分を残し、追加の読みをつなぐ。ここでは自動処理の待ち状態だけをモデル化し、確定後の予測、英数、文節操作は対象外とする。

## 状態の所在

| 事実 | 書き手と保管場所 | 読み手・重複 |
|---|---|---|
| 編集中の原文、カーソル、入力モード | Rust の `IbusBridge.contexts` 内の `ContextMode::Composing` と `buf`。キー処理が更新 | `InputKeyFsm` が次のコマンドを決め、`build_composing_action` が描画内容を作る。OS 側の表示は応答の写し |
| 候補と変換済み範囲 | `refresh_predictions` と `poll` が `predictions`、`pred_reading`、`live_converted_reading/text` を更新。選択は `selected_pred` | 表示・Tab・Enter。**重複**あり。読みを伸ばすと、保持中の変換済み範囲と現在の読みは一致しなくてよい |
| 次の更新 | Rust の `pred_pause_debounce`、`live_conv_debounce`、`pause_settled`。後二者の役割はそれぞれライブ更新予約と候補表示許可 | `poll_after_ms` を受け取った OS がタイマーを持つ。**重複**あり。タイマーの取消と Rust の予約消費は独立。別経路の `pred_ai_*` は v2 の推論ジョブを表さない |
| 有効性 | Rust の `active_context`、`composition_id`、macOS の `inputGeneration` | 前者は入力先と一連の編集中の識別子。後者は Swift の応答適用条件。各打鍵に共通の識別子はない |
| 推論と通信 | `Session.v2` が可変エンジンを所有。macOS の `KaeruBridge` が子プロセスとの読み書きをロック | Rust は一要求ずつ処理。Swift のバックグラウンド呼び出しも同じロックを取る |

## 状態とイベント

状態は入力先ごとの **自動更新の予約** を表す。外部の Idle・Converting を含む予約なしを `None`、通常の停止待ちを `Normal`、ライブ末尾の停止待ちを `Live`、入力先破棄後を `Closed` とする。選択中は予約が残っていても発火しない。同期計算中に次の Rust イベントは割り込めない。

`Refresh` は編集で予測を作り直す操作、`Poll` は OS の照会、`Clear` は予約の明示解除または編集中状態の終了、`Keep` は予約を維持する操作、`Close` は所有者の破棄。1 キーで確定して次の入力を始める場合は Clear → Refresh の順に読む。

```mermaid
stateDiagram-v2
    [*] --> Open
    state Open {
        [*] --> None
        None --> Normal: Refresh
        None --> Live: Refresh
        Normal --> None: Poll or Clear
        Live --> None: Poll or Clear
        Normal --> None: Refresh resets reservation
        Live --> None: Refresh resets reservation
    }
    Open --> Closed: Close
    Closed --> [*]
```

## 遷移

表の「全」は Closed 以外。上から該当する一行を適用する。タイマーの経過そのものは Rust のイベントにならない。

| 元 | イベントと条件 | 先 | 効果 |
|---|---|---|---|
| Closed | 全イベント | Closed | インスタンスなし。再起動は別インスタンス |
| 全 | Close | Closed | 残りの予約を廃棄 |
| 全 | Refresh、通常 | 条件成立なら Normal、それ以外 None | 予約を消し、予測またはインラインが有効なら同期予測。ポップアップ有効で候補あり、またはポップアップ有効で AI の対象となる読みなら予約。空読み・機密入力は予約なし |
| 全 | Refresh、ライブ | 未変換の読みが残り自動変換対象なら Live、それ以外 None | 語尾の文字や進捗で同期変換。成功した先頭を保持。対象外・既に全文を変換済みなら停止後の再評価なし |
| 全 | Poll、非アクティブまたは選択中 | 同じ | 自動更新を適用しない。旧タイマーからの照会でも同一入力先なら次の行に進み得る |
| Normal | Poll | None | 予約を先に消して表示を許可。設定に応じてライブ変換、補完、続き予測を同期実行し、既存候補と統合。空・失敗でも再予約しない |
| Live | Poll | None | 予約を先に消し、未完成のローマ字を除いて同期変換。成功時だけ表示を更新。失敗・対象外なら更新なし |
| None | Poll | None | 本モデルの仕事なし。別モードの処理は各モードが担当 |
| 全 | Clear | None | 例は候補巡回による予約解除、Space、確定、編集中断、reset、focus_out、機密用途への変更 |
| 全 | Keep | 同じ | 例はカーソル移動、変形キーによる選択、単なる active_context 交代、private ヒント付与。表示・選択・実行条件は変わり得る |

## 不変条件と残る穴

1. 通常の v2 Refresh とライブの v2 Refresh は同じ編集で両方の停止待ちを立てない。
2. 自動更新で確定・学習しない。選択中の候補を Poll で並べ替えない。
3. ライブの表示は変換済みの読みが先頭に一致するときだけ後続のかなと未完成の末尾を連結する。Enter で再利用するには読み全体の一致が必要。未一致なら条件に応じてライブ変換を再実行する。これは手動選択のない場合に限る。
4. **保証されないこと** は、表示より先に推論が終わるのを待たずに済むことと、古い Poll が新しい予約を消費しないこと。Poll は入力先だけを指定し、Rust は経過時間を検査しない。

### 現状で破れる性質

- **表示中の読みと選択可能な候補がずれる。** Refresh で読みを伸ばしても、ライブの再計算が未完了・失敗なら `predictions` に古い一覧が残る。`has_predictions` は一覧の空判定なので ↓ で選択でき、選択時の Enter は読みの一致を確認せずその候補を確定する。たとえば `ashitana` で「明日な」→ 末尾更新前に ↓ → Enter で「明日」になる。学習有効時は新しい読みと古い表記を渡し得る。
- **発火元を区別できない。** 同じ入力先で先のタイマーが後から届くと、現在の予約を消費できる。世代違いで Swift が応答を捨てると、本来の照会には更新が残っていない。標準入出力での消費は再現済み。Mac の実際の発生頻度は unverified。

## 遷移ごとに残る仕事と防止策

| 境界 | 残る仕事、終了条件、遅着時の扱い | 防止策と水準 |
|---|---|---|
| Refresh → 待ち | OS がタイマーを予約。変更、解除、発火で終わる。発火後の Swift の送信は取消しきれない | Rust は非アクティブな入力先を無視。別入力先への遅着は既存の個別テスト（5） |
| Poll → 応答 | 送信後は Rust の要求終了まで通信を占有。推論の個別期限は通信全体の期限ではない。Swift は世代違いの表示を捨てる | 読み一致と確定は既存の個別テスト（5）。Swift の世代確認は Rust の計算を止めない |
| Clear・Close | 未発火分の取消は OS 側。子プロセス終了時は接続を閉じる。通信失敗時の再送はブリッジ側の責務 | 複数の bool と OS タイマーを横断するため、状態の組合せを型で制限していない。全遷移の自動検証は未整備 |

**未確認（unverified）**　実際の IMK の描画時間とロック待ちの内訳は、Mac 上で入力、ロック取得、応答、`setMarkedText` の各時点を計測して確かめる。

## Why this shape

| # | 根拠 | 種別 | 参照 | 見直す条件 |
|---|---|---|---|---|
| G1 | 同じ Composing 中でも予約の有無と選択状態で Poll の効果が変わる | rule | [編集](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L743-L809)、[照会](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L1714-L1855)、[選択と移動](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L2816-L2929) | 要求の寿命が独立した型になる |
| G2 | 表示更新の取消と推論中断の境界が異なる | rule | [Swift](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/KaeruIME/KaeruInputController.swift#L674-L704)、[ロック](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/platforms/macos/KaeruIME/KaeruBridge.swift#L138-L159)、[直列処理](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/stdio.rs#L203-L264) | 通信が推論の終了から独立する |
| G3 | 表示用の部分変換と確定用の全文は一致しない場合がある | rule | [連結](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/input_fsm.rs#L489-L507)、[Enter](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L2934-L2987)、[回帰テスト](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/tests.rs#L1557-L1732) | 部分変換の保持または確定規則が変わる |
| G4 | 選択済みの候補はプレビューの読み一致検査を通らない | incident | [キー分岐](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/crates/kaeru-engine/src/input_fsm.rs#L915-L927)、[選択](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L3189-L3209)、[確定](https://github.com/yuru-lab/kaeru-ime/blob/d0c1c3b0242654f1bc4a91828b050a8f66ab780a/src/ibus/controller.rs#L2948-L2988) | 旧編集の候補が選択対象から外れる |

**除外した表現**　Composing だけの図では予約を消費できる条件（G1）と、フロントエンドに残る仕事（G2）が欠ける。
