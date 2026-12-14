# Kaeru-Bench v1 — 日本語・日英 IME 総合診断ベンチマーク

**Kaeru-Bench v1** は、既存ベンチマーク（AJIMEE 等の Wikipedia 偏重・左文脈のみ・Top-1 のみ）では見えにくい **「実際の IME として困る弱点」** を 5 軸・全 **1,668 問**（Dev `1,073` 問 / Blind `595` 問）で網羅的に可視化するためのオープン診断ベンチマークです。

- **Dev 分割（公開・弱点分析用）**: [`benchmarks/cases_v11_diag_dev.json`](../cases_v11_diag_dev.json) — **1,073 問**
- **Blind 分割（非公開検証用・リーク防止）**: [`benchmarks/cases_v11_diag_blind.json`](../cases_v11_diag_blind.json) — **595 問**
- **最新リーダーボード（Greedy & Beam 両対応）**: [`LEADERBOARD.md`](./LEADERBOARD.md)

---

## 1. 5 つの評価軸（すべて Greedy ＆ Beam の両方を計測）

| 軸 | 内容 | 規模 (Dev) | 主な評価指標 |
| :--- | :--- | ---: | :--- |
| **Axis A: 同音異義語網羅**<br>`homophone_recall` | 文脈なしの単一読みに対して、2〜5+通りの同音異義語を候補リストに網羅的に出せるか | 332 問 | `Recall@5`, `Recall@8`, **`Recall@10`**, **`FullSet@10`**（2/3/4/5+通り別） |
| **Axis B1: 熟語文脈ペア**<br>`compound_pairs` | 同音熟語（例: 構成/公正/校正/厚生）を文脈で正しく使い分けられるか | 254 問<br>*(82 グループ)* | **Greedy Top-1 / Pair完全一致**、**Beam-1 / Pair完全一致 / Top-3** |
| **Axis B2: 述語・動詞ペア**<br>`predicate_pairs` | 同音動詞・形容詞（例: 収める/納める/治める/修める）を文脈で正しく使い分けられるか | 123 問<br>*(46 グループ)* | **Greedy Top-1 / Pair完全一致**、**Beam-1 / Pair完全一致 / Top-3** |
| **Axis C: 10 分野＋現代長文**<br>`domain_conversion` | IT・AI / ビジネス・金融 / 法律・政治 / 医療・生物 / 理工・数学 / 歴史・文化 / 日常・料理 / 口語・ネット / 現代固有名詞 / 現代長文(30–60字) | 237 問<br>*(10 分野)* | 分野別 **Greedy Top-1 / CER↓**、**Beam-1 / CER↓ / Top-3**（弱い分野順レーダー） |
| **Axis D: 日英・スペル・保護**<br>`bilingual_stress` | 日本語内英単語混在、英語スペル修正、正しい英語の過修正防止（Clean Guard）、日本語タイポ回復 | 38 問 | サブタスク別 **Greedy / Beam-1 / Top-3** |
| **Axis E: 左右文脈（BOR）**<br>`bidirectional_context` | **右文脈のみ**（`E1`）と**左右両文脈**（`E2`）での同音変換。右文脈あり vs なしのアブレーション同時計測 | 89 問<br>*(32 グループ)* | **With-R Greedy / Beam-1 / Top-3 / Pair完全一致**、**右文脈ゲイン (`+pt`)** |

---

## 2. 総合スコア定義（透明な重み付け）

日本語専用モデル（`sweet-zenz`, `zenz` 等）とも公平に比較できるよう、**JP-Core** と **Bilingual-All** の 2 指標を **Greedy（貪欲）**・**Beam（ビーム探索）** それぞれで算出します。

- **JP-Core**（日本語 5 軸総合）:
  `0.25 × Axis A (R@10) + 0.15 × Axis B1 + 0.15 × Axis B2 + 0.25 × Axis C + 0.20 × Axis E (With-R)`
- **Bilingual-All**（日英統合）:
  `0.85 × JP-Core + 0.15 × Axis D (Overall)`

---

## 3. 使い方（CLI: `./scripts/kaeru-bench`）

```bash
# 1. 問題数・軸・分野の内訳を確認
./scripts/kaeru-bench info

# 2. モデルを評価（ローカル checkpoint でも HuggingFace ID でも 1 引数で OK）
./scripts/kaeru-bench eval /path/to/kaeru-large \
  --name kaeru_large \
  --out benchmarks/kaeru_bench/results/kaeru_large.json \
  --md benchmarks/kaeru_bench/results/kaeru_large.md

# 例: 外部モデル（sweet-zenz / zenz）もそのまま同じ条件で評価可能
./scripts/kaeru-bench eval Miwa-Keita/zenz-v3.2-small \
  --name zenz_v3.2_small \
  --out benchmarks/kaeru_bench/results/zenz_v3.2_small.json

# 3. 保存済み結果を Greedy / Beam それぞれのリーダーボード + 10分野ヒートマップで比較
./scripts/kaeru-bench compare --domains --md benchmarks/kaeru_bench/LEADERBOARD.md

# 日本語専用スコア（JP-Core）順に並べる場合
./scripts/kaeru-bench compare --sort-by jp_core

# 4. 特定モデルの弱点（誤答ケース）を軸・分野別に詳細確認（blind split は自動ブロック）
./scripts/kaeru-bench inspect benchmarks/kaeru_bench/results/kaeru_large.json --axis C --limit 5
./scripts/kaeru-bench inspect benchmarks/kaeru_bench/results/kaeru_large.json --axis E --limit 10

# 5. Sudachi-Full 読み検証・重複 0% チェック込みでデータセットを再生成
./scripts/kaeru-bench rebuild
```

---

## 4. データ品質とリーク防止設計

1. **Sudachi-Full 読み検証**: 全問題の読み（カタカナ/ひらがな）を `sudachidict_full` + 難読語オーバーライド辞書で機械検証し、読み不一致を排除。
2. **グループ単位の厳密分割**: 対比ペア（Axis B1 / B2 / E）は同じ同音グループが Dev と Blind にまたがらないよう、グループ ID 単位の決定的ハッシュで 65% Dev / 35% Blind に分割。
3. **既存ベンチとの 0% 重複保証**: `ajimee_bench_v1.json` / `cases_v8_sweet_plus.json` / `cases_v9_unseen_holdout.json` / `cases_v10_v2_blind.json` との重複をビルド時に自動検証。
4. **Blind 保護**: `kaeru-bench inspect` は `split == "blind"` のレポートの誤答閲覧をコード側で拒否し、チューニング汚染を防止。
