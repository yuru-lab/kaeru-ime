# 入力操作プロトタイプの検証

## 今回つながった範囲

Rust の loopback HTTP セッションから、常駐 Mozc converter と常駐 zenz v3.2 を使います。ブラウザー用の読み入力、候補選択、テキスト確定まで接続しました。ローマ字のかな化と表示は JavaScript、変換と候補検証・非同期制御は Rust、既存の Mozc／llama.cpp API 境界は C++ です。OS の入力設定は変更していません。

- ローマ字入力。Space / ↑↓ で候補選択、Enter で確定、Esc で読みへ戻す。
- 最大64候補の保持と8件ごとのページング（`PageUp` / `PageDown`、`◀ 前へ` / `次へ ▶`）。
- 複数文節の個別候補選択・自由な組合せ（`/api/segment`、`←` / `→`、文節ピル選択）および文節境界の伸縮（`/api/resize`、`Shift+←` / `Shift+→`、`◀ 短く` / `長く ▶`）。
- ネイティブ実 Mozc 経路における `--dictionary`（UTF-8 TSV ユーザー辞書）の優先マージと、文節単位のセッション内学習履歴反映。
- 確定した語を編集可能なテキスト欄へ追記。文脈は最大256 Unicodeコードポイント。
- 選択操作または候補へのフォーカス開始後、遅い AI 応答で候補の並びを動かさない。
- 新しい入力、取消、機密モード切替で前の応答を無効化。確定処理中に次の読みを入力しても失わない。
- 学習設定の更新に失敗したらサーバーの設定を照合。照合不能なら変換・確定を停止し、不確定状態のまま学習しない。
- 空入力と機密入力は実 Mozc の IPC より前に除外。Mozc の失敗時にサンプル候補を実候補と偽って表示しない。

## 実際に動かした試験

`tests/http_native.py` はビルド済みの実 Mozc／zenz を起動し、実 HTTP 経由で次を確認しました。全入力は人工例です。

- `美容院で切る` + `かみ`: 実 Mozc 先頭の「上」から「髪」を先頭へ変更して確定。
- `病院で診察する` + `いし`: 「医師」を先頭に保持して確定。これは改善例ではありません。
- `きょうははれ`: 複数文節の「今日は晴れ」を全体文字列として保持し、8件超の候補保持、`/api/segment` による文節別の独立候補選択と自由な組合せ、`/api/resize` による文節境界の伸縮と確定を検証。
- `--dictionary`: 実 Mozc 経路で UTF-8 TSV ユーザー辞書を読み込み、`user_dictionary` 候補が最優先で返ることを確認。
- 同じ確定の再送は冪等。取消後のポーリング・確定、候補にない文字列の確定は拒否。
- プライベート時は実 Mozc を維持して AI／履歴を除外。機密・空入力では native request 数が増えない。

`tests/frontend_live.cjs` は実サーバーが配信する JavaScript を読み、DOMモデルのキーイベントから実 Mozc／zenz HTTP を呼びます。`kami` → `かみ` → 「髪」 → Enter確定、次の語の候補選択・追記、Esc、`kyouhahare` による複数文節移動・ページング・確定、機密切替を検証しました。**DOMモデルの試験であり、実ブラウザーの描画・操作感を検証したものではありません。**

通常の Rust テスト88件、明示的な実nativeテスト6件、評価器Pythonテスト41件が成功。Rust fmt / clippy（警告をエラー）/ release build、ローマ字・入力状態のNode回帰テストも成功しました。並列実行時に合成IPC peer起動で発生し得たLinux `ETXTBSY` 競合と、ワーカー完了後の遅延クライアントポーリングで期限切れと誤判定される問題も修正済みです。

## 実ブラウザー試験と目視確認

ローカル Linux 環境で `tests/browser_qa.py`（Playwright Chromium）を実行し、実画面の自動検証とスクリーンショットの目視確認を完了しました（`artifacts/browser-interaction-qa.json`）。

- サンプルルール経路: `ご飯を食べる` + `hashi` → `はし` → 「箸」先頭表示 → Enter確定、2語目の `ArrowDown` 選択と追記、Escによる読み維持、機密モード切替と復帰、複数文節バーの表示と文節境界変更。
- 実 Mozc + 常駐 zenz 経路: `美容院で切る` + `kami` → `かみ` → `AI 補助を反映` で「髪」先頭表示 → Enter確定（`artifacts/interaction-native-ai-desktop.png`）、および `きょうははれ` での候補ページングと複数文節調整（`artifacts/interaction-native-segments-desktop.png`）。
- 1280px（`artifacts/interaction-desktop.png`）、760px（`artifacts/interaction-760px.png`）、390px（`artifacts/interaction-390px.png`）の各画面幅で横スクロールあふれ・文字切れ・表示崩れがないことを確認。コンソールエラー・外部通信ともに0件。

## 実モデル・IMEの境界

- 表示候補は最大64表記（1ページ8件表示、AI再順位付け対象は上位8件）。元のMozc文節候補indexを保持しますが、Mozc sessionのIDではありません。
- OSアプリへの入力、実際の機密欄判定、複数タブの分離は未対応。
- 既存のOS辞書やOS設定は触りません（明示的に `--dictionary` で渡した UTF-8 TSV のみ読み込みます）。
- zenz Q5_K_M（約21MB）は実際の学習済みモデルですが、明示的なGPT-2トークナイザー互換性実験が必要で、等価性認証は未完了。
- 操作確認用のAI／Mozc予算は各500ms。製品の30ms目標、誤変換率、総メモリー、実機の体感速度の達成を示しません。
- 入力は外部送信しません。履歴は明示した場合だけサーバーのメモリー内。ブラウザーの確定文はページ内のみで、リロードすると消えます。

## 再実行

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --test resident_real -- --ignored --test-threads=1
cargo build --release
python3 -m unittest discover -s tests -p 'test_*evaluation.py'
node tests/frontend_roman.cjs
node tests/frontend_interaction.cjs
python3 tests/http_native.py
node tests/frontend_live.cjs
./try-ime.sh --ai
```

nativeの準備は [RESIDENT_REPRODUCE.md](RESIDENT_REPRODUCE.md)。実行記録は `artifacts/http-native-interaction.json`、`artifacts/frontend-live-interaction.json`、`artifacts/verification-summary.json` にあります。
