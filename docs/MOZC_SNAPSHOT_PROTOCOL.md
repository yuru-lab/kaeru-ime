# Mozc の単体変換結果を Rust に渡す境界

## この経路の範囲

`native/mozc_bridge` は、固定版の OSS Mozc エンジンと辞書を単体プロセスに組み込み、通常変換の文節と候補を JSON に出す最小限の C++ 接続部です。Rust の `mozc-import` はその出力を読み、指定した一文節の候補順を投影します。OS 入力欄、Mozc session の候補選択／確定、IBus/Fcitx5 のイベントには接続していません。

新規の制御・非同期処理・候補投影は Rust です。C++ 部は Mozc の C++ API を利用する小さな接続部分だけです。Python は任意の評価／テスト用で、変換アプリの本体ではありません。

## 入力

```json
{
  "format_version": 1,
  "backend": "mozc_converter",
  "mozc_revision": "固定した40桁commit",
  "reading": "はし",
  "segments": [{
    "index": 0,
    "reading": "はし",
    "total_candidates": 20,
    "candidates": [{
      "index": 0,
      "text": "橋",
      "cost": 100,
      "content_reading": "はし",
      "content_text": "橋"
    }]
  }]
}
```

上記の語・コスト・候補数は形式説明用の仮値で、実 Mozc の観測結果ではありません。実測 JSON は別途 `artifacts/mozc_snapshots/` に保存します。

- 任意の `timings` は `initialization_us` と `conversion_us`。初期化と最初の変換を分離した参考値で、温間 P95 ではありません。
- 文節 index は 0 からの連番。各文節の reading を結合すると入力 reading になります。
- candidate index はその変換スナップショット内の元の converter index。Mozc session の candidate ID ではありません。
- 出力した候補数と総候補数は別です。候補テキストの重複はそのまま残します。
- Rust はファイル最大512KiB、最大32文節、各文節最大64候補、文字数と重複 index を検査します。
- この形式のラベルだけで出所を認証できるわけではありません。評価では自分で固定版ソースからビルドした bridge の出力だけを使います。

## Rust 側の出力

```sh
# スナップショットの作成例は README.md の「実 Mozc の候補を使う」を参照。
# native/mozc_bridge/run.sh はバイナリのフレーム化 stdin/stdout 専用です。
cargo run --release -- mozc-import /tmp/mozc-snapshot.json
```

最初に baseline の JSON 行を出し、stdout を flush します。モデルを指定し、結果が期限内に採用できた場合は、その後で更新 JSON 行を出します。非同期処理は Rust 内部で行いますが、これはファイルを渡す一回の検証コマンドであり、常駐 IPC／入力イベント処理が完成したことを意味しません。

出力は `mozc_revision`、Rust 内部の `revision`、対象 `segment_index`、`candidate_order`、`selected_text`、処理段階と時間です。`candidate_order` に元の index を出し、同じ表記でも別候補の identity を失わないようにします。

- baseline／失敗／期限切れでは、元の index 順を完全に維持。
- AI に渡すのは最初の8種類の表記。残りの候補は破棄せず末尾に元順で保持。
- 採用した並べ替えは表記の安定ソートで元 index に戻す。同表記候補同士の元の順番は維持。
- 他の文節データは変更しません。全文 N-best の生成／順位付けではありません。
- 入力の読みそのままをモデルが返した場合も fallback。この試験的ガードは、正当な仮名表記を積極的に優先する機能ではありません。
- source revision と候補 index だけでは別ウィンドウ／別 composition の識別は不十分。本番接続では呼び出し側が window ID、composition ID、独立した request ID を管理する必要があります。

## 機密データと学習

`--sensitive` は候補・文脈をモデルへ渡さず、出力の候補一覧と選択テキストも空にします。`--private` は元候補を返しますが補助モデルと履歴を使いません。これらは呼び出し側から渡された明示フラグで、実アプリの password field を検出した結果ではありません。

今回の bridge は独立したテスト profile と incognito 設定を使い、変換を確定せず、学習を要求しません。実ユーザーのプロファイルは読みません。評価は公開可能な人工入力のみです。

現在の bridge は長さ制限付きの private stdin/stdout フレームを使い、reading 引数は拒否します。`mozc-import` の追加文脈は `--context-stdin` で標準入力から受け取り、最大1024 bytes／256文字を検査します。`--context` 引数は拒否します。常駐 IPC の形式は `native/mozc_bridge/README.md` を参照してください。人工例の検証を、製品としてのプライバシー検証完了とは扱いません。

機密抑止の範囲: `mozc-import --sensitive` は Rust 側のモデル・履歴・出力を止めますが、既に作られた Mozc スナップショットの変換は取り消しません。実入力では、信頼できるフロントエンドが機密欄を判定し、Mozc と Rust に渡す前に遮断する必要があります。その OS 接続は未実装です。
