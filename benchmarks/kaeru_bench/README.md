# Kaeru-Bench v1.0 — 日本語・日英 IME 診断ベンチマーク

**Kaeru-Bench v1.0** は、既存ベンチマークでは測りにくい実用上の弱点（同音網羅・文脈ペア・専門分野・日英混在・右文脈）を 5 軸・全 **1,668 問** で診断するためのオープンベンチマークです。

- **Dev 分割（公開評価・弱点分析用）**: [`benchmarks/kaeru_bench_dev.json`](../kaeru_bench_dev.json) — **1,073 問**
- **Blind 分割（ホールドアウト検証用）**: [`benchmarks/kaeru_bench_blind.json`](../kaeru_bench_blind.json) — **595 問**（チューニング汚染を防ぐため、`kaeru-bench inspect` による誤答閲覧をコード側で制限）
- **リーダーボード**: [`LEADERBOARD.md`](./LEADERBOARD.md)

---

## 1. 5 つの評価軸

| 軸 | 内容 | 規模 (Dev) | 主な指標 |
| :--- | :--- | ---: | :--- |
| **A: 同音異義語網羅** | 文脈なしの単一読みに対し、2〜5+ 通りの同音異義語を候補に出せるか | 332 問 | `Recall@10`（上位 10 候補の網羅率）、`FullSet@10`（全候補網羅率） |
| **B1: 熟語文脈ペア** | 同音熟語（例: 構成/公正/校正/厚生）を文脈で使い分けられるか | 254 問 *(82 グループ)* | Top-1、`Pair`（同一グループの全問を同時に正解した率）、Top-3 |
| **B2: 述語・動詞ペア** | 同音動詞・形容詞（例: 収める/納める/治める/修める）の使い分け | 123 問 *(46 グループ)* | Top-1、`Pair`、Top-3 |
| **C: 10 分野＋長文** | IT・ビジネス・法律・医療・理工・歴史・日常・口語・固有名詞・現代長文 (30–60 字) | 237 問 *(10 分野)* | 分野別 Top-1、`CER↓`（文字誤り率）、Top-3 |
| **D: 日英・スペル・保護** | 日本語内英単語混在、英語スペル修正、正しい英語の過修正防止、日本語タイポ回復 | 38 問 | サブタスク別 Top-1、Top-3 |
| **E: 左右文脈** | 右文脈（`U+EE07`）のみ、または左右両文脈での同音変換 | 89 問 *(32 グループ)* | `With-R`（右文脈あり正答率）、`Gain`（右文脈なしからの改善幅 `+pt`）、`Pair`、Top-3 |

---

## 2. 総合スコア定義

日本語専用モデルとも公平に比較できるよう、**JP-Core** と **Bilingual-All** を算出します。

- **JP-Core**（日本語 5 指標の加重総合点）:
  `0.25·A(R@10) + 0.15·B1 + 0.15·B2 + 0.25·C + 0.20·E(With-R)`
- **Bilingual-All**（日英統合）:
  `0.85·JP-Core + 0.15·D(Overall)`

---

## 3. 使い方（`./scripts/kaeru-bench`）

```bash
# 問題数・軸・分野の内訳を確認
./scripts/kaeru-bench info

# モデルを評価（ローカル checkpoint / Hugging Face ID どちらも可）
./scripts/kaeru-bench eval /path/to/kaeru-large \
  --name kaeru_large \
  --out benchmarks/kaeru_bench/results/kaeru_large.json \
  --md benchmarks/kaeru_bench/results/kaeru_large.md

# 保存済み結果からリーダーボードを生成
./scripts/kaeru-bench compare --domains --md benchmarks/kaeru_bench/LEADERBOARD.md

# 特定モデルの誤答例を確認（blind 分割は自動ブロック）
./scripts/kaeru-bench inspect benchmarks/kaeru_bench/results/kaeru_large.json --axis C --limit 5

# データセットを再生成（読み検証・重複チェック込み）
./scripts/kaeru-bench rebuild
```

---

## 4. データ品質とリーク防止

1. **読み検証**: 全問題の読みを `sudachidict_full` と難読語辞書で機械検証し、読み不一致を排除。
2. **グループ単位分割**: 対比ペア（B1 / B2 / E）は同じ同音グループが Dev と Blind にまたがらないよう、グループ単位で 65% Dev / 35% Blind に分割。
3. **重複ゼロ検証**: ビルド時に AJIMEE-Bench および内部評価スイートとの重複がないことを自動検証。
4. **Blind 保護**: `kaeru-bench inspect` は Blind 分割の誤答閲覧を拒否。
