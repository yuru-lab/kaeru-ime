# 日本語入力ラボ v0.1

Rust で作った、完全ローカルの日本語入力パイプライン試作です。

**インストール済みの IME を置き換える完成品ではありません。** 固定版の実 Mozc converter と OSS 辞書をビルドし、実候補を Rust に渡して、別処理のモデル結果が間に合った場合だけ候補順を更新する常駐プロセス同士の最小接続まで進みました。読み・文脈はコマンド引数へ出さず、専用パイプで渡します。OS 全体への接続はまだですが、Web の入力欄から実 Mozc と常駐 AI を呼び、候補を選んでテキストへ確定する操作試作を追加しました。実画面の目視確認は環境制約で未完了です。

新規の制御・非同期処理は Rust、Mozc／llama.cpp の既存 C++ API と接する小さな bridge だけ C++、Python は評価・テスト用です。

## 実装したもの

- Rust のライブラリ、CLI、ループバック限定の確認用 HTTP サーバー。
- サンプル辞書による候補生成、ひらがな／カタカナへの退避、簡易的な連結変換。
- 実 Mozc の文節・候補・元 index・同表記の別候補を保存する Rust importer。モデル用には上位8種類の表記を使い、元の候補 identity と対象外の末尾は保持します。
- 非同期の候補再順位付け。入力側は待たず、期限切れ／処理中／エラー時は辞書候補を維持。
- リビジョンによる古い結果の破棄、確定後の上書き防止、確定の冪等性。
- 明示した機密入力スコープの除外、プライベートモード、初期状態オフのメモリー内履歴。
- Mozc ユーザー辞書の UTF-8 TSV インポート。元ファイルは変更しません。品詞・コメントはこの試作では変換判断に使いません。
- 学習済みモデル用のローカル llama.cpp アダプターと、zenz v3.2 専用プロンプト。
- 実行可能な単体・HTTP・IPC・実ネイティブ統合テスト、常駐パイプラインの人工例評価。
- 常駐化の結果は [RESIDENT_STAGE_RESULTS.md](docs/RESIDENT_STAGE_RESULTS.md)、再実行は [RESIDENT_REPRODUCE.md](docs/RESIDENT_REPRODUCE.md)。

## 入力・選択・確定を試す

ビルド済みの実 Mozc／zenz がある Linux 環境では、次を実行して同じ端末の `http://127.0.0.1:8876` を開きます。新しい環境では先に [準備手順](docs/RESIDENT_REPRODUCE.md) を実行してください。辞書・モデル・ビルド済みバイナリは GitHub に含めていません。

```sh
./try-ime.sh          # 実 Mozc、AI なし
./try-ime.sh --ai     # 実 Mozc＋実 zenz。明示的なトークナイザー互換性実験
./try-ime.sh --sample # 準備なしで試す小さなサンプル辞書。実 Mozc／AI ではありません
```

- `kami` と入力すると `かみ`。Space で変換、Space / ↑↓ で候補選択、Enter で確定、Esc で読みへ戻ります。日本語 IME の既存の composition イベント中はこの画面のキー処理を止めます。
- 確定した言葉は下の編集可能な欄へ追記します。確定文の末尾と任意の文脈欄から、最大256文字を補助に使います。選択操作を始めたあとは、遅い AI 結果で候補を並べ替えません。
- 実 Mozc の候補だけから最大8個を表示します。複数文節では先頭候補の連結と一文節ずつの代替候補に限定。全候補の表示、文節境界変更、複数文節の自由な組合せは未対応です。
- `--ai` は体験確認用の500ms予算。30ms目標達成や実用精度は保証しません。個人辞書は native Mozc 経路へ未統合です。
- HTTPと入力状態のテストは実行済み。実ブラウザー上の見た目、入力の体感、モバイル画面は未確認です。詳細は [操作試作の検証](docs/INTERACTION_STAGE_RESULTS.md)。

## すぐ試す

Rust stable が必要です。開発環境では、公式配布のツールチェーンを `.toolchain/` 内だけに導入しました。このディレクトリはリポジトリや配布ソースには含めません。

```sh
cargo test --all-targets
cargo run --release -- convert <<'JSON'
{"reading":"はし"}
JSON
cargo run --release -- serve
```

同じコンピューターで `http://127.0.0.1:8876` を開きます。サーバーは 127.0.0.1 にしか bind しません。OS の入力設定は変更しません。

```sh
# 動作確認用ルール。学習済み AI ではありません。
cargo run --release -- serve --demo-rules
cargo run --release -- convert --demo-rules <<'JSON'
{"reading":"はし","context":"ご飯を食べる"}
JSON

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
# ここでは公開可能な人工例を一回だけ変換し、JSON スナップショットを保存します。
python3 - <<'PYCODE' > /tmp/mozc-snapshot.json
import json
from eval.run_mozc_smoke import run_native
process, snapshots, _ = run_native("かみ")
assert process.returncode == 0 and len(snapshots) == 1
print(json.dumps(snapshots[0], ensure_ascii=False))
PYCODE
cargo run --release -- mozc-import /tmp/mozc-snapshot.json
```

実モデルを使う場合は、上記の `mozc-import` に後述のモデル指定と `--context-stdin --budget-ms 500` を追加し、文脈を UTF-8 の標準入力で渡します。`--context` 引数は受け付けません。冷間起動の実験なので既定30msの達成を示しません。

20個の人工例を固定して実行しました。一文節17例の期待表記は baseline 6例、補助あり14例で一致し、8例改善・未改善3例でした。ただし baseline は文脈と学習履歴のない単体 Mozc、AI には人工の左文脈を与えています。通常利用中の Mozc に対する実用精度の比較ではありません。3つの複数文節／混在文字例は全ての文節の構造を検査しています。

```sh
python3 eval/run_mozc_smoke.py --with-model --budget-ms 500
```

詳しい前段階の実結果・失敗例・制限は `docs/MOZC_STAGE_RESULTS.md`、形式は `docs/MOZC_SNAPSHOT_PROTOCOL.md`。現在の bridge は上限付きのバイナリ stdin/stdout フレームを使い、`run.sh` は引数を受け付けません。評価器は一例ごとに新しいプロセスを起動する冷間方式を維持し、新しい結果を `artifacts/mozc-smoke-evaluation-stdio.json` と `artifacts/mozc_snapshots_stdio/` に保存します。以前の測定記録は上書きしません。

## 本物の学習済みモデルの実験

モデルは `Miwa-Keita/zenz-v3.2-xsmall-gguf` の Q5_K_M（20,970,304 bytes）です。モデル取得・公式 llama.cpp の CPU ビルド・入出力の確認を行いました。モデルの自動ダウンロード、外部推論 API 呼び出しは実装していません。

**重要:** この GGUF の `gpt2-small-japanese-char` は、検証した標準 llama.cpp v0.9.0 ではそのままロードできません。公式 azooKey fork の処理を読み、GPT-2 の正規表現ケースを共有することを確認した上で、標準 runtime の明示的メタデータ override を使う「互換性実験」を実施しました。すべての文字列についてトークナイザーの等価性を認証したわけではありません。通常実行へ黙って override することはありません。

```sh
# llama-completion は公式 llama.cpp の raw completion executable。
# 500ms は冷間起動を観測する実験用。30ms 目標の達成を示しません。
cargo run --release -- convert \
  --llama-cli /absolute/path/llama-completion \
  --model /absolute/path/zenz-v3.2-xsmall-Q5_K_M.gguf \
  --zenz --zenz-tokenizer-compat --budget-ms 500 <<'JSON'
{"reading":"はし","context":"川を渡るために"}
JSON
```

zenz は一般的な指示追従モデルではなく、仮名から漢字への変換モデルです。通常のチャットプロンプトや JSON 順位出力の指示は使いません。変換結果が既存の非リテラル候補に完全一致した場合のみ先頭へ移し、未知の語・入力の読みそのまま・不正な出力なら従来候補を残します。

Rust の CLI 経由でも、`美容院で切る` + `かみ` が辞書の「紙」から「髪」へ、`病院で診察する` + `いし` が「石」から「医師」へ変わることを確認しました。一方「箸」などの失敗例は、元の辞書候補へ退避します。既定の 30ms では冷間推論が間に合わず、予定どおりフォールバックすることも確認しています。`artifacts/rust-model-smoke-tests.json` に実際の出力があります。

詳しい再現コマンド、ライセンス表示、測定値、品質上の失敗例は `artifacts/zenz-*` と `docs/` を参照してください。モデルの小ささだけで、実用精度や製品全体の 200MB 以下を保証できません。

## 常駐ワーカーを使う stdin/stdout 試作

Mozc と zenz のモデル・辞書をプロセス内に保持する Rust の検証用 `pipeline` があります。OS の入力欄へ接続する IME ではありません。初回の `ready` はワーカー初期化後に出力し、その後は stdin の JSONL を受け付けます。

```sh
native/resident_zenz/build.sh
cargo run --release -- pipeline \
  --mozc-worker .experiments/mozc/bin/mozc_candidate_bridge \
  --mozc-data .experiments/mozc/bin/mozc.data \
  --resident-worker .experiments/resident_zenz/resident-zenz \
  --model models/zenz-v3.2-xsmall-Q5_K_M.gguf \
  --zenz-tokenizer-compat --budget-ms 500 <<'JSON'
{"type":"convert","request_id":1,"reading":"かみ","context":"美容院で切る"}
JSON
```

- `conversion` は最初に実 Mozc の候補を返し、補助が終わると `terminal:true` の結果を返します。間に合わない場合は元候補を維持します。上の500msは動作確認用で、速度目標の達成を意味しません。
- 同じプロセスへ続けて JSONL を送り、`request_id` を正の整数で増やします。新しい変換や `{"type":"cancel"}` は前の補助処理を取り消します。
- `{"type":"stats"}` で PID と処理数を確認できます。`{"type":"shutdown"}` は処理を止めて終了します。stdin の EOF は最後の補助結果を待って終了します。
- `--budget-ms` と `--mozc-budget-ms` は既定30ms、範囲1〜10000ms。`--profile-root` の既定は `.experiments/pipeline-profiles` です。モデルを使わない場合は `--resident-worker`、`--model`、互換性フラグを全て外します。
- サンプル辞書の `serve` / `convert` やスナップショットの `mozc-import` にも `--resident-worker PATH --model PATH --zenz-tokenizer-compat` を指定できます。`--llama-cli` や `--demo-rules` と併用はできません。

`convert` は標準入力の単一 Request JSON（最大16KiB）、`mozc-import --context-stdin` は UTF-8 文脈（最大1024 bytes、256文字）を読みます。読み・文脈をコマンド引数に入れる旧方式は拒否します。llama-completion の冷間比較も `-f /dev/stdin` を使います。ここに示す入力は人工例です。実データをシェル履歴や評価ログへ残さない運用、OSの機密欄との接続、メモリー消去まで保証する仕組みは未完成です。

## 確認範囲と未完了

大きな人工評価JSON3個は同内容の `.json.gz` として保存しています。`gzip -dk artifacts/*.json.gz` で元のJSON名に展開できます。詳細は [圧縮記録](artifacts/COMPRESSED_RECORDS.md)。

- 最新のテスト件数と結果は `artifacts/verification-summary.json`。Rust単体・CLI・HTTP・異常IPC・実ネイティブ、Python評価器、実workerのフレーム検査を含みます。前段の記録は `artifacts/rust-tests-mozc-stage.txt` に保存しています。
- `benchmarks/baseline.json` は release build、10,000 回、サンプル辞書のみの in-process 参考値。OS 入力、Mozc、本番辞書、実モデル、HTTP、描画を含みません。
- UI 用の HTML/CSS/JavaScript は存在し、配信・CSRF・Host/Origin 保護などは HTTP 統合テスト済みです。
- **実画面の目視確認とブラウザー操作テストは未完了。** 前段の Chromium はローカルソケット権限制限で停止。今回も CUA ブラウザーから loopback preview は接続拒否、エラーページの観察は URL ポリシーで拒否され、ローカルソケット作成は EPERM でした。制限を迂回せず、HTTP・DOMモデル試験と区別します。`tests/browser_qa.py` は通常のローカル環境での確認用に更新しましたが未実行です。
- Mozc の単体 converter→Rust のスナップショット接続は実証済み。Mozc session への反映、IBus/Fcitx5 登録、実際の入力欄の機密判定、Windows TSF、macOS InputMethodKit は未実装。
- Mozc の学習履歴・設定を移植したわけではありません。既存データを保つ構造については `docs/MOZC_INTEGRATION.md` を参照。
- 誤変換率、文脈精度、P95 10ms／AI 30ms／全体 200MB は、製品として未検証です。

## プライバシー上の境界

- 入力と文脈は外部送信しません。OS の入力監視権限も取得しません。
- 履歴は初期状態オフ。オンにしても読み・確定候補・回数だけをメモリーに保存します。文脈は履歴に保存しません。
- 履歴オフでメモリー内履歴を消去します。プロセス終了でも消えます。永続履歴や暗号化保存は未実装。
- Rust の機密フラグは候補生成・モデル・履歴を抑止します。Web の実 Mozc 経路では native IPC の前に除外します。ただし既に作られた Mozc スナップショットの変換は取り消しません。実 OS 入力欄から信頼できるフラグを受け取り、Mozc と Rust の手前で遮断する接続が今後必要です。
- 常駐経路ではモード切替で前のモデル処理を協調的にキャンセルし、応答しなければ停止します。新しい機密入力は渡さず、古い結果も反映しません。以前の文脈が即座にゼロ化される保証はなく、停止処理やOSのスケジューリングは追加時間を要し得ます。
- 現 UI は一人・一タブの検証用途。複数ウィンドウ／入力先ごとの分離は本番 IME 接続時に必要です。
- ローカル管理者、OS スワップ、クラッシュダンプ、他プロセスの侵入まで防ぐ仕組みではありません。

本リポジトリは非公開開発用です。新規コードの公開ライセンスは未選定です。依存ライブラリ・モデルのライセンスはそれぞれ維持します。
