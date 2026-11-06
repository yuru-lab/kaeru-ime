# 日本語入力ラボ v0.1

Rust で作った、完全ローカルの日本語入力パイプライン試作です。

**インストール済みの IME を置き換える完成品ではありません。** 固定版の実 Mozc converter と OSS 辞書をビルドし、実候補を Rust に渡して、別処理のモデル結果が間に合った場合だけ候補順を更新する最小接続まで進みました。OS 入力欄や候補の確定処理への接続はまだです。Web の確認画面は引き続きサンプル辞書の独立デモです。

新規の制御・非同期処理は Rust、Mozc C++ API と接する小さな bridge だけ C++、Python は評価・テスト用です。

## 実装したもの

- Rust のライブラリ、CLI、ループバック限定の確認用 HTTP サーバー。
- サンプル辞書による候補生成、ひらがな／カタカナへの退避、簡易的な連結変換。
- 実 Mozc の文節・候補・元 index・同表記の別候補を保存する Rust importer。モデル用には上位8種類の表記を使い、元の候補 identity と対象外の末尾は保持します。
- 非同期の候補再順位付け。入力側は待たず、期限切れ／処理中／エラー時は辞書候補を維持。
- リビジョンによる古い結果の破棄、確定後の上書き防止、確定の冪等性。
- 明示した機密入力スコープの除外、プライベートモード、初期状態オフのメモリー内履歴。
- Mozc ユーザー辞書の UTF-8 TSV インポート。元ファイルは変更しません。品詞・コメントはこの試作では変換判断に使いません。
- 学習済みモデル用のローカル llama.cpp アダプターと、zenz v3.2 専用プロンプト。
- 実行可能な単体・HTTP 統合テスト、基礎処理の測定コマンド。

## すぐ試す

Rust stable が必要です。開発環境では、公式配布のツールチェーンを `.toolchain/` 内だけに導入しました。このディレクトリはリポジトリや配布ソースには含めません。

```sh
cargo test --all-targets
cargo run --release -- convert はし
cargo run --release -- serve
```

同じコンピューターで `http://127.0.0.1:8876` を開きます。サーバーは 127.0.0.1 にしか bind しません。OS の入力設定は変更しません。

```sh
# 動作確認用ルール。学習済み AI ではありません。
cargo run --release -- serve --demo-rules
cargo run --release -- convert はし --context ご飯を食べる --demo-rules

# Mozc から明示的にエクスポートしたユーザー辞書のみを読み込みます。
cargo run --release -- serve --dictionary /path/to/user-dictionary.tsv

# 小さなサンプル辞書だけを使った参考計測。
cargo run --release -- bench
```

`run.sh` は、作業フォルダ内のツールチェーンがあればそれを使い、なければ通常の cargo を呼びます。

## 実 Mozc の候補を使う

```sh
# 初回は公式ソース・依存の取得とビルドが必要です。OS設定は変更しません。
native/mozc_bridge/build.sh
native/mozc_bridge/run.sh 'かみ' 16 > /tmp/mozc-snapshot.json
cargo run --release -- mozc-import /tmp/mozc-snapshot.json
```

実モデルを使う場合は、上記の `mozc-import` に後述の `--llama-cli`、`--model`、`--zenz`、`--zenz-tokenizer-compat` と `--context 美容院で切る --budget-ms 500` を追加します。冷間起動の実験なので既定30msの達成を示しません。

20個の人工例を固定して実行しました。一文節17例の期待表記は baseline 6例、補助あり14例で一致し、8例改善・未改善3例でした。ただし baseline は文脈と学習履歴のない単体 Mozc、AI には人工の左文脈を与えています。通常利用中の Mozc に対する実用精度の比較ではありません。3つの複数文節／混在文字例は全ての文節の構造を検査しています。

```sh
python3 eval/run_mozc_smoke.py --with-model --budget-ms 500
```

詳しい実結果・失敗例・制限は `docs/MOZC_STAGE_RESULTS.md`、形式は `docs/MOZC_SNAPSHOT_PROTOCOL.md`。現在の bridge は読みを argv に渡すため、人工入力での検証に限定してください。

## 本物の学習済みモデルの実験

モデルは `Miwa-Keita/zenz-v3.2-xsmall-gguf` の Q5_K_M（20,970,304 bytes）です。モデル取得・公式 llama.cpp の CPU ビルド・入出力の確認を行いました。モデルの自動ダウンロード、外部推論 API 呼び出しは実装していません。

**重要:** この GGUF の `gpt2-small-japanese-char` は、検証した標準 llama.cpp v0.9.0 ではそのままロードできません。公式 azooKey fork の処理を読み、GPT-2 の正規表現ケースを共有することを確認した上で、標準 runtime の明示的メタデータ override を使う「互換性実験」を実施しました。すべての文字列についてトークナイザーの等価性を認証したわけではありません。通常実行へ黙って override することはありません。

```sh
# llama-completion は公式 llama.cpp の raw completion executable。
# 500ms は冷間起動を観測する実験用。30ms 目標の達成を示しません。
cargo run --release -- convert はし --context 川を渡るために \
  --llama-cli /absolute/path/llama-completion \
  --model /absolute/path/zenz-v3.2-xsmall-Q5_K_M.gguf \
  --zenz --zenz-tokenizer-compat --budget-ms 500
```

zenz は一般的な指示追従モデルではなく、仮名から漢字への変換モデルです。通常のチャットプロンプトや JSON 順位出力の指示は使いません。変換結果が既存の非リテラル候補に完全一致した場合のみ先頭へ移し、未知の語・入力の読みそのまま・不正な出力なら従来候補を残します。

Rust の CLI 経由でも、`美容院で切る` + `かみ` が辞書の「紙」から「髪」へ、`病院で診察する` + `いし` が「石」から「医師」へ変わることを確認しました。一方「箸」などの失敗例は、元の辞書候補へ退避します。既定の 30ms では冷間推論が間に合わず、予定どおりフォールバックすることも確認しています。`artifacts/rust-model-smoke-tests.json` に実際の出力があります。

詳しい再現コマンド、ライセンス表示、測定値、品質上の失敗例は `artifacts/zenz-*` と `docs/` を参照してください。モデルの小ささだけで、実用精度や製品全体の 200MB 以下を保証できません。

## 確認範囲と未完了

- Rust 57テスト、評価用 Python 8テストに加え、実 Mozc の構造／引数プローブを実行。記録は `artifacts/rust-tests-mozc-stage.txt`、`artifacts/evaluation-tests.txt`、`native/mozc_bridge/RESULTS.md`。
- `benchmarks/baseline.json` は release build、10,000 回、サンプル辞書のみの in-process 参考値。OS 入力、Mozc、本番辞書、実モデル、HTTP、描画を含みません。
- UI 用の HTML/CSS/JavaScript は存在し、配信・CSRF・Host/Origin 保護などは HTTP 統合テスト済みです。
- **実画面の目視確認と Playwright 操作テストは未完了。** Chromium の起動が環境のローカルソケット権限制限で停止し、許可付き再試行でも同じ結果でした。`tests/browser_qa.py` を実行可能なローカル環境で再実行する必要があります。画面を確認済みとは扱いません。
- Mozc の単体 converter→Rust のスナップショット接続は実証済み。Mozc session への反映、IBus/Fcitx5 登録、実際の入力欄の機密判定、Windows TSF、macOS InputMethodKit は未実装。
- Mozc の学習履歴・設定を移植したわけではありません。既存データを保つ構造については `docs/MOZC_INTEGRATION.md` を参照。
- 誤変換率、文脈精度、P95 10ms／AI 30ms／全体 200MB は、製品として未検証です。

## プライバシー上の境界

- 入力と文脈は外部送信しません。OS の入力監視権限も取得しません。
- 履歴は初期状態オフ。オンにしても読み・確定候補・回数だけをメモリーに保存します。文脈は履歴に保存しません。
- 履歴オフでメモリー内履歴を消去します。プロセス終了でも消えます。永続履歴や暗号化保存は未実装。
- Rust の機密フラグは候補生成・モデル・履歴を抑止します。ただし既に作られた Mozc スナップショットの変換は取り消しません。実 OS 入力欄から信頼できるフラグを受け取り、Mozc と Rust の手前で遮断する接続が今後必要です。
- モード切替前に開始済みのモデル処理は、その期限まで以前の文脈を保持し得ます。新しい機密入力は渡さず、古い結果も反映しません。即時ゼロ化や既存処理の即時キャンセルは保証しません。
- 現 UI は一人・一タブの検証用途。複数ウィンドウ／入力先ごとの分離は本番 IME 接続時に必要です。
- ローカル管理者、OS スワップ、クラッシュダンプ、他プロセスの侵入まで防ぐ仕組みではありません。

本リポジトリは非公開開発用です。新規コードの公開ライセンスは未選定です。依存ライブラリ・モデルのライセンスはそれぞれ維持します。
