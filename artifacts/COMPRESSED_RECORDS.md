# 圧縮した測定記録

大きな人工例評価JSON3個は、転送量を抑えるため同じ内容をgzipで保存しています。コード・テスト・測定値は変更していません。元のJSONが必要な場合は、リポジトリのルートで `gzip -dk artifacts/*.json.gz` を実行してください。`.gz` は保持され、文書・評価スクリプトの元の `.json` パスを復元できます。

- `artifacts/resident-both-30ms.json.gz`
- `artifacts/resident-memory-check.json.gz`
- `artifacts/resident-smoke-evaluation.json.gz`
