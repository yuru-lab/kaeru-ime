# 操作試作の保存・再確認（2026-11-07 UTC）

ローカルに残っていた常駐処理・入力操作の実装を、旧リモート commit `a7163b33c866247b2a61e3afb3f2d3183bb47668` と比較して保存しました。今回、アプリのソースコードは変更していません。大きな人工評価JSON3個は内容を変えずgzipで保存しました。展開方法は [圧縮記録](../artifacts/COMPRESSED_RECORDS.md) を参照してください。モデル、辞書、ビルド済みバイナリ、ツールチェーン、実験用の上流ソースはリポジトリへ追加していません。

## 今回実行した確認

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、release build: 成功。
- `cargo test --all-targets`: 86件成功、実ネイティブ用6件は通常どおり除外。
- `cargo test --test resident_real -- --ignored --test-threads=1`: 実 Mozc／zenz の6件成功。
- Python評価器: 41件成功。
- ローマ字と入力状態のNodeテスト: 成功。
- 実HTTPテスト: 変換、非同期更新、確定、取消、機密・プライベート入力の5グループ成功。
- 実HTTP＋DOMモデル: `kami` → `かみ` → `髪` → Enter確定など4グループ成功。実ブラウザーではありません。
- `./try-ime.sh --sample`、`./try-ime.sh`、`./try-ime.sh --ai`: それぞれ起動とHTTP応答を確認。確認後のサーバーは終了しました。

記録は `artifacts/recovery-verification-20261107.txt`、`artifacts/recovery-native-verification-20261107.txt`、`artifacts/recovery-launcher-verification-20261107.json` にあります。起動確認用の最初の自作アサーションは、サンプルエンジン名を `sample` と誤記したため失敗しました。実装の返す `sample_dictionary` に検査側を合わせて再実行し、3モードとも成功しました。アプリは変更していません。

## 試す最短手順

検証した環境は Linux x86_64、Rust stable/Cargo ありです。GitHubにアクセスできる自分の端末で:

```sh
git clone https://github.com/yuru-lab/japanese-ai-ime-prototype.git
cd japanese-ai-ime-prototype
./try-ime.sh --sample
```

同じ端末のブラウザーで `http://127.0.0.1:8876` を開きます。英数入力にして `kami`、Space、↑↓、Enterの順に操作すると、かな入力、変換、候補選択、下のテキスト欄への確定を試せます。Escは確定前の読みへ戻します。終了は端末で Ctrl+C。

`--sample` は小さなサンプル辞書のみで、実 Mozc やAIではありません。実 Mozc／AIを試す場合は [RESIDENT_REPRODUCE.md](RESIDENT_REPRODUCE.md) の準備後に `./try-ime.sh` または `./try-ime.sh --ai` を実行します。AIは明示的なトークナイザー互換性実験で、各500ms予算は体験用です。通常アプリへ入力するOS IMEではありません。

## 未確認のままの点

実ブラウザー上の描画、目視、体感、異なる画面幅の表示は未確認です。以前の localhost／ブラウザー制限を迂回する試行は今回していません。既存のブラウザー試験スクリプトも実行していません。HTTP・DOMモデルの成功を、見た目や操作感の検証済みと解釈しないでください。

OS統合、ネイティブ経路の個人辞書、複数タブ、実用精度、30ms目標、総メモリーは引き続き未完了です。
