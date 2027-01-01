# Kaeru IME への Pure Rust v2 エンジン完全統合プラン

**目標（Goal）**: Linux (IBus)・macOS (InputMethodKit)・Windows (TSF) の全 Kaeru IME ユーザーが、`llama.cpp` 共有ライブラリや 67〜187 MiB の GGUF モデルなしで、**約 `19.86 MiB` の単一ニューラルモデル（`kaeru-v2-20m`）・起動 `< 150 ms`（Linux 実測 `44.1 ms`）・専用 RAM `< 80 MiB`（Linux 実測 `44.2 MiB`）・CPU 1 スレッド `~11 ms`** で、既存 `kaeru-large`（97.7M）と同等以上の日本語・英語変換、日本語タイポ修復、予測変換、確定後文脈校正、および非破壊の訂正学習を使える状態にする。

> **配布サイズに関する設計決定**: ニューラルモデル自体は `67〜187 MiB`（GGUF）＋ `libllama` 共有ライブラリから **`19.86 MiB`** へ大幅縮小する。一方、追加の mmap `.klex` 辞書 3 ファイル（`words.klex` 69.8 MiB ＋ `bilingual_spare.klex` 25.9 MiB ＋ `reserve.klex` 174 MiB、計約 `270 MiB` 非圧縮）は **OS インストーラに同梱せず、モデル（`explorer.k3`, `charlm.kclm`）と一括ダウンロード**する方針に確定した（全 OS で read-only mmap するため専用 RAM は増えず、OS インストーラ本体も既存よりさらに軽量になる）。

**制約（Constraints）**:
- **完全置換**: Pure Rust v2 へ全面移行し、最終スライス（Slice 6）で `llama.cpp` / GGUF / `libllama` ビルド・配布を完全削除する（本セッション A1）。
- **既存機能フル同等**: 本変換・文節・確定後文脈校正・訂正記憶に加え、日本語タイポ修復と辞書予測（ポップアップ・ゼロクエリ・英語・大文字混在）の `CharLm` 統合まで含める（本セッション A2）。
- **設定 UI の単純化**: `kaeru-v2-20m` を標準単一モデルにし、不要な GPU オフロード／CPU スレッド上限 UI を削除する（本セッション A3）。
- **進め方**: 設計書（本プラン＋状態モデル）を別エージェントの攻撃レビューで検証・修正し、合意後にスライス順で実装を進める（本セッション A4）。
- **リポジトリ規約** ([AGENTS.md](../../AGENTS.md)): 既存のユーザー保存データ（暗号化 Vault・個人学習・ユーザー辞書）を壊さない；CI / リリースワークフロー変更および HF Public 化は事前承認ゲート；すべてのスライス PR で全 4 CI ジョブ（`rust-linux`, `rust-windows`, `rust-macos`, `engine-smoke`）を壊さずに通す。

**対象外（Out of scope）**:
- Android / iOS アプリ本体の UI・OS 拡張開発、およびモバイル専用軽量辞書（20〜40 MiB 級）の生成（ARM64 NEON カーネルと mmap `.klex` の下地は維持）。
- 新規モデルの追加事前学習や蒸留（ロック済み `kaeru-v2-20m`：`explorer.k3` + `charlm.kclm` を使用）。
- 確定済み長文の編集校閲・リライト機能（既存の確定後 1 キー文脈校正 `Alt+Z` / `Ctrl+Shift+R` の維持・強化のみ対象）。

---

## 設計（Design）

### 全体アーキテクチャ（変更点の最小化）

既存の 3 OS フロントエンド（`src/ibus/linux_ffi.rs`, `platforms/macos/KaeruIME/`, `platforms/windows/kaeru-tsf/`）および `IbusBridge` コントローラ（`src/ibus/controller.rs`）の通信プロトコルは変更せず、その内側にある **`crates/kaeru-engine` の推論バックエンド・`ResidentEngine`・起動配線・設定 UI・セルフアップデータ・配布スクリプト** を Pure Rust v2 へ差し替える。

ライフサイクル・`Disabled`/`Failed` 状態・デュアルスレッド協調キャンセル・60 秒アイドル解放・Private 隔離は [docs/models/pure-rust-v2-engine.md](../models/pure-rust-v2-engine.md) に定義する。

### 1. 本番モジュール昇格と 3 OS mmap・協調キャンセル（Slice 1）
- `crates/kaeru-engine/src/phase3/` から本番に必要な最小コンポーネントだけを `crates/kaeru-engine/src/neural/` へ整理・昇格する（`crates/kaeru-engine/Cargo.toml` に `ndarray = "0.17"` を正式追加）：
  - `neural/explorer.rs` + `neural/weights.rs` + `neural/network.rs` + `neural/forms.rs`: `Explorer`（`explorer.k3`（マジック `KRUPH3SL`）INT8 BiGRU 辺スコアラー＋`forms.rs` 動的数詞規則）。**`VocabTrie`・`TankanjiIndex`・`NeuralLexicons`（`words.klex`・`bilingual_spare.klex`・`reserve.klex`）を借用**して辞書の二重読込を防ぐ。
  - `neural/charlm.rs` + `neural/graph.rs`: `CharLm`（`charlm.kclm`（マジック `KRCLM001`）`q8_32 --emb-q8` 10 層 Dual-Mode Transformer、Batch Prefix-Trie 共有、x86_64 AVX2/AVX-VNNI + aarch64 NEON/dotprod SIMD、ラティスビーム復号・Phase 20a ベイズ較正付き訂正記憶）および `words.klex` mmap 読込＋2 段高速スキップ復号（`tau_skip=2.2, tau_dual=1.5`）。
  - `neural/mod.rs`: `NeuralEngine`, `NeuralLexicons`, `ResidentNeuralEngine<L>`（Slice 3 で `decoder.rs` `ResidentEngine` へ統合）, バックエンド非依存の `InferenceGate { cancel: Arc<AtomicBool>, deadline: Option<Instant> }`（旧 `llama_ffi::GenerationGate` を置換）および `RepairEvidence`（旧 `llama_ffi::DraftConfidence` を置換）。
- **Windows Win32 read-only mmap の必須化（Slice 1）**:
  - 現行の `crates/kaeru-engine/src/lexicon.rs:124-175` は `#[cfg(not(unix))]` で `std::fs::read`（ヒープ `Vec<u8>`）を使っており、5 つの `.klex` ファイル（計 `~379 MiB`）で専用 RAM が約 10 倍に膨張し起動 `< 150 ms` も破綻する。
  - Slice 1 で `lexicon.rs` の Windows 実装を Win32 `CreateFileMappingW(PAGE_READONLY)` + `MapViewOfFile(FILE_MAP_READ)`（`Drop` で `UnmapViewOfFile` + `CloseHandle`）へ書き換え、3 OS すべてで read-only mmap を達成する。
- **協調キャンセル（Slice 1）**:
  - `Explorer` のラティス辺評価ループおよび `CharLm::decode_lattice_beam` の各文字ステップ／候補評価境界で `gate.is_cancelled()` を確認し、`< 2 ms` 以内に途中離脱して `Mutex<ResidentEngine>` を解放する。
  - メイン入力スレッド（`src/interaction/mod.rs`）は同期ロック前にワーカーの `InferenceGate.cancel` を立ててからロックする。
- **`single_kanji.tsv` 依存の解消（Slice 1）**:
  - 実験コードが参照していた外部 Mozc の `single_kanji.tsv` は本リポジトリ・配布パッケージに含まれない。一方 `kanji_readings.klex`（`TankanjiIndex`、`data/itaiji_variants.tsv` 統合済み）はすでに配布済みかつ `ReadingAligner` / `segmenter.rs` / `Session::reading_for_surface` が必須としている。
  - `Explorer` の単漢字候補は既存の **`TankanjiIndex`（`kanji_readings.klex`）から直接供給**して単一情報源へ統一し、Slice 1 で `Kaeru-Bench dev`・`AJIMEE v1` のパリティを実測検証する（仮に有意差が出た場合のみ、Mozc BSD-3-Clause 明記の上で `single_kanji.tsv` を `package-lexicon.sh` と `THIRD_PARTY_NOTICES.md` へ追加する）。

### 2. 既存 IME 全機能・内部契約の Pure Rust v2 マッピング

| 機能 / 内部契約 | 既存実装（GGUF / `llama.cpp`） | 新実装（Pure Rust v2） |
|---|---|---|
| **本変換（通常・ライブ・長文）** | `LlamaRuntime` 読み制約ビーム探索 | `Explorer` (`1.47 ms`) → `CharLm`（Mode 1 + Mode 2, `w_read=0.5, w_path=0.35`）。ライブ変換は 2 段高速スキップ、明示 Space / 曖昧入力はラティスビーム（24 文字以下・右文脈・訂正ありは `beam=10, max_regret=8.0`、25 文字以上は `beam=8, max_regret=6.0`）。長文（35 文字以上かつ読点あり）は読点区切りで順次文脈引き継ぎ。 |
| **左右文脈（後方同音判別）** | PUA `U+EE07` (`BOR`) プロンプト | `CharLm` Mode 1 右文脈採点（`w_right=1.5`、`Kaeru-Bench blind Axis E = 94.64% / E1 = 100%` 実証済み）。 |
| **文節伸縮（`←/→`, `Shift+←/→`）** | `segment_and_candidates` + `LlamaRuntime` | 既存 `segmenter.rs` + `Explorer`/`CharLm` による部分読み変換（左右確定文脈付き）。 |
| **日本語タイポ修復 & `CandidatePool`** | PUA `U+EE09` + `llama_ffi::DraftConfidence` | `typo.rs`（`expand_typo_variants` / `expand_qwerty_soft_variants` / `rescue_stranded_romaji_consonant`）で 1 編集距離の候補読みを生成 → 元読み候補と修復読み候補を `CharLm` Mode 1 で対照採点。`CandidatePool`（`candidate_pool.rs`）の `DraftConfidence` をバックエンド非依存の `RepairEvidence { nat_gain, min_char_logp, edit_verified }` へ置換し、クリーンガードと `is_repair` 非学習を維持する。 |
| **ポップアップ予測（`predict_popup`）** | `completion.rs`（`LlamaRuntime`）→ `Completion.mean_log_prob` → `ranking.rs` | `LexicalPredictor`（登録辞書・個人履歴・主辞書前方一致）が収集した候補を `CharLm` Mode 1（Batch Prefix-Trie 共有）で 1 パス採点し、文字平均対数確率を `ranking.rs` へ渡す。`completion.rs` は Slice 6 で削除。 |
| **ゼロクエリ予測（`predict_zero_query_neural`）** | `LlamaRuntime` による自由因果生成 | **不変条件 #5（自由生成なし）を維持**: `PersonalIndex` バイグラム・登録辞書・文脈頻出接続語など辞書由来の次語候補を収集し、`CharLm` Mode 1 で文脈リランクする方式へ置換。`Private` 時はスキップ。 |
| **英語予測・日英混在（`predict_english_neural`, `convert_uppercase_mixed`）** | PUA `U+EE0A/EE0B` + `EnglishAssist` | `EnglishAssist` + `bilingual_spare.klex`（`latin_cost=10500`）の候補を `CharLm` Mode 1 で文脈採点・スペル修復クリーンガード（`+1.5 nat`、`en_spell 100% / en_clean_guard 100%` 実証済み）適用。 |
| **単漢字・同音頻度順（`single_kanji_freq_key`, `ordered_tankanji_candidates`, `ordered_lexicon_homophones`）** | `llama.tokenize()` / `n_vocab()` / `has_v2_pua_tags()` | `CharLm` の 8,192 語彙テーブル（頻度順構築済み）の語彙 ID ＋ `TankanjiIndex` ランク ＋ `VocabTrie` コストで JIS 第一水準の常用漢字を優先整列。 |
| **確定後 1 キー文脈校正（`check_retroactive_fix`）** | `pending_retro_fix` + `LlamaRuntime` | 既存 `pending_retro_fix` 状態機械を維持し、`before + candidate + right_context` 採点のみ `CharLm` Mode 1 へ差し替え。 |
| **ユーザー訂正学習（明示訂正記憶）** | `PersonalIndex` Frecency 加算 | 既存 `PersonalIndex`（暗号化 Vault・Frecency・バイグラム・シークレット除外）を維持しつつ、**非 Top-1 候補を明示選択して確定したペアのみ**を記録する軽量リング（`PersonalIndex` 内の明示訂正リング、既存 Vault と後方互換）を追加。上位 $K$ 件（例：$K=16$、`is_repair`・登録語を除く）だけを `BeamConfig::corrections` へ投影（Phase 20a ベイズ較正 $\alpha=0.85$、`nagamochi_bench control 12/12` 維持）。 |
| **`knowledge.kgraph` / `conversion_profile`** | 18 MiB 共起グラフ / スタイル設定 | `knowledge.kgraph` は `CharLm` が文脈共起を内包するため **Slice 6 で削除**。`conversion_profile`（`src/config.rs` のスタイル規則）は `llama.cpp` 非依存のため **維持**。 |
| **メトリクス・品質プローブ（`release_metrics.rs`, `engine_probe.py`, `release_quality.py`, `release_assets.py`）** | `llama_ffi.rs` で `decode_calls` 加算・旧ソース名・単一 `--model` SHA-256 | `CharLm` 推論呼び出しで `decode_calls` を加算し、新ソース名（`"neural_beam"`, `"neural_fast"` 等）を `has_neural_candidate == true` として計上。`release_quality.py` / `release_assets.py` / `quality-baseline.json` は `--model-dir` 配下 2 ファイル（`explorer.k3` + `charlm.kclm`）の結合 SHA-256 に対応。 |
| **60 秒アイドル解放 & `active_model == "none"`** | `ResidentEngine::unload()`（`none` 未配線） | `ResidentEngine` を `Loaded / Dormant / Failed / Disabled` へ拡張。`unload()` は重み（~22 MiB）のみ解放し `Arc<LexicalPredictor>` を維持。`active_model == "none"` または `ai_rerank_enabled == false` は `Session::apply_user_config` で即時 `Disabled` へ遷移（再起動不要）し、3 OS ランチャーも `"none"` 時に `--model-dir` を省略。 |

### 3. CLI・設定・セルフアップデータ・3 OS 配布・CI の整理
- **CLI & 診断（`src/main.rs`, `src/diag_log.rs`）**:
  - `--model-dir DIR`（`explorer.k3` + `charlm.kclm`）と `--lexicon-dir DIR`（`vocab_trie.klex`, `words.klex`, `bilingual_spare.klex`, `reserve.klex`, `kanji_readings.klex`, 英語 TSV）を標準化。
  - `src/main.rs:169-192` のモデルマジック検証を `b"GGUF"` から `b"KRUPH3SL"` / `b"KRCLM001"` へ更新し、Slice 6 で `GOMP_SPINCOUNT`（`src/main.rs:682-687`）と旧 CLI フラグを削除。
  - `src/diag_log.rs` の `Step::LlamaLibrary` / `Rescorer` および `Cause::{NotAModelFile, LibraryRefused, IncompatibleLibrary, ModelContextFailed, ModelBatchFailed}` を Pure Rust v2 の診断ステップ・原因コード（`docs/rules/diagnostic-privacy.md` 準拠）へ更新。
- **設定と無破壊マイグレーション（`src/config.rs`, `apps/kaeru-settings/`）**:
  - `active_model` の正規値を `"kaeru_v2_20m"`（既定）と `"none"`（辞書のみ）に整理。
  - 既存ユーザーの `config.json` / 暗号化 Vault に残る旧値（`"kaeru_large"`, `"kaeru_medium"`, `"kaeru_small"`, `"zenz"` 等）は読み込み時に無エラーで `"kaeru_v2_20m"` へ正規化。`UserConfig` に `#[serde(deny_unknown_fields)]` を付けないことで、旧 JSON キー（`gpu_offload`, `v2_threads`）を serde が自動的に無視して安全に読み込める（Vault＋平文 `config.json` 双方の往復移行テストを追加）。
  - `src/config.rs:918` の `write_bootstrap` から `gpu_offload` / `v2_threads` の書き出しを削除。
  - `apps/kaeru-settings/src/main.ts` から「CPU スレッド数の上限」「GPU を使う」UI を削除し、モデル選択を「Kaeru v2（標準・20MB）」／「AI なし（辞書のみ）」へ簡潔化。
- **全 3 OS セルフアップデータ（`apps/kaeru-settings/src-tauri/src/updates/*`）とパッケージング**:
  - `updates/{archive.rs,deb.rs,linux.rs,macos.rs,macos/apply.py,windows/installer.rs,windows/restart.rs}` の `libllama.*` / `ggml*.dll` / `kaeru-large-Q5_K_M.gguf` / `--llama-dylib` チェックを `explorer.k3` + `charlm.kclm` + `--model-dir` スモーク検証へ全面更新（Slice 5）。
  - **既出荷 `v0.3.5` セルフアップデータとの切替境界（`v0.3.6` 橋渡しリリース）**: 既出荷の `v0.3.5`（`origin/main` `00871bd`）バイナリは `libllama.*` と旧 GGUF によるスモーク検証（および Windows では `worker.exe` の存在）を必須とするため、先に **`v0.3.6`（Slice 0）** として現行 `libllama` 構成のまま 3 OS セルフアップデータだけ「`0.4.0+` Pure Rust v2 パッケージ（`libllama` なし、Windows は `kaeru-updater.exe`）も検証・適用可能」へ最小限拡張してリリースし、`v0.3.5 → v0.3.6 → v0.4.0` の 2 段階で自動更新を繋げる。`v0.4.0`（Slice 5）ではこの橋渡し契約を満たすため、(a) Windows Setup（`[InstallDelete]`）および ZIP（`install-tsf.ps1 -UpdateOnly`）が `C:\ProgramData\KaeruIME` の旧 `llama.dll` / `ggml*.dll` を削除すること、(b) `start-kaeru-server.ps1` が新モデル未取得状態でも `-ProbeAssets` で `lexicon`（＋任意の `model_dir`）を返し 45 秒以内に `\\.\pipe\kaeru-ime-v2` を起動すること、(c) macOS IMK ホストも新モデル未取得状態で 45 秒以内に起動ハンドシェイクへ応答し、Homebrew Cask テンプレート（`kaeru-ime.rb.in`）の構造を維持すること、を受け入れ要件とする。
  - **Windows アップデータ実行ファイル名の整理**: `v0.3.6`（Slice 0）は自分自身の配置を `worker.exe` のまま保ちつつ更新先検証だけ `kaeru-updater.exe` も受理し、`v0.4.0`（Slice 5）で `install-identity.ps1`・`worker.rs`・テスト・`docs/models/windows-update.md` を **`kaeru-updater.exe`** へ完全統一して `worker.exe` 記述を削除する。
  - 全 3 OS ランチャー・インストーラ・パッケージャ・`scripts/release/*`・`kaeru.{sh,ps1}` から `libllama` ビルド・探索・コピーを撤去。
  - `.github/workflows/{ci.yml,release.yml}` から `llama.cpp` clone/CMake/Ninja ビルド工程を削除（Slice 6・**事前承認ゲート**）。

### 却下した代替案と理由
1. **`llama.cpp` との恒久併用（切替フラグ維持）**: 3 OS ビルド・CI・ABI 監視（`llama-cpp-tag`）・配布負担が残り、A1 および [AGENTS.md](../../AGENTS.md) の「旧コードを残さない」原則に反するため却下。
2. **オンライン重み更新（LoRA 等）による履歴学習**: 破滅的忘却・対照文破壊のリスクがあり暗号化保存も複雑化する。重み不変の Phase 20a ベイズ較正（`nagamochi_bench control 12/12`）で上回るため却下。
3. **Windows での `MmapBlob` ヒープ読込（`std::fs::read`）維持**: 5 つの `.klex` ファイルで `~379 MiB` の専用ヒープを消費し、メモリ・起動目標を完全に破綻させるため却下（Slice 1 で Win32 `CreateFileMappingW` を必須化）。
4. **`words.jsonl` / `spare_v2.jsonl` のテキスト読込継続**: 専用ヒープ `+222 MiB`・起動 `672 ms` を消費し、`.klex` mmap で `44.2 MiB` / `44.1 ms`・AJIMEE v1 `200/200` 完全一致が実証済みのため却下。

---

## 不変条件（Invariants）

1. **ユーザーデータ非破壊**: 既存ユーザーの暗号化 Vault（`vault/settings`, `vault/learning`）・ユーザー辞書・統計ファイル（`stats.json`）はアップグレード後もそのまま読み込め、データ消失・復号失敗を起こさない。
2. **プライバシー隔離**: `private == true` では自動推論・予測・履歴参照・学習保存を行わず、明示 `Space` のみ空文脈・空訂正・非学習でローカル変換する（`tests/diagnostics_privacy.rs`・`tests/test_ibus_admission.py`・`scripts/release_quality.py` 全パス維持）。
3. **修復候補の非学習**: タイポ修復候補を確定しても、誤入力の読みで `PersonalIndex`・明示訂正リング・`pending_retro_fix` に登録されない。
4. **診断ログの秘匿性**: 変換テキスト・打鍵列・生のエラー文字列を診断ログに出力しない（[docs/rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md) 準拠）。
5. **コミット非ブロック**: 推論エラー・モデル欠損・締切超過・高速打鍵キャンセル時も `< 2 ms` で中断し辞書フォールバックで確定を止めない。
6. **全スライスで CI グリーン**: すべてのスライス PR が 4 つの CI ジョブ（`rust-linux`, `rust-windows`, `rust-macos`, `engine-smoke`）を壊さずに通過する。

---

## 影響棚卸し（Inventory）

| 区分 | 対象ファイル | 主な担当 Slice |
|---|---|---|
| **コアエンジン新規・昇格** | `crates/kaeru-engine/Cargo.toml`（`ndarray = "0.17"`）, `crates/kaeru-engine/src/neural/{mod.rs,explorer.rs,charlm.rs,graph.rs,forms.rs,network.rs,weights.rs}`, `crates/kaeru-engine/src/lexicon.rs`（Win32 `CreateFileMappingW` + `MapViewOfFile` mmap） | Slice 1 |
| **コアエンジン改修** | `crates/kaeru-engine/src/{lib.rs,decoder.rs,conversion_fsm.rs,candidate_pool.rs,personal.rs,typo.rs,release_metrics.rs}` | Slice 1–3 |
| **コアエンジン削除・ベンチ更新** | 削除: `crates/kaeru-engine/src/{llama_ffi.rs,parallelism.rs,completion.rs}`, `crates/kaeru-engine/llama-cpp-tag`, 実験用 `src/phase3/` 残骸, `knowledge.kgraph` 配線。更新: `crates/kaeru-engine/src/bin/kaeru-engine-bench.rs`, `crates/kaeru-engine/tests/{candidate_quality_tests.rs,conversion_fsm_tests.rs,llama_and_personal_tests.rs}` | Slice 6（テスト一部は Slice 1–2） |
| **常駐デーモン・設定・学習・診断** | `src/{main.rs,engine.rs,config.rs,learning.rs,diag_log.rs}`, `src/interaction/{mod.rs,ranking.rs}`, `src/ibus/prediction.rs` | Slice 3（旧フラグ・`GOMP_SPINCOUNT` 削除は Slice 6） |
| **設定アプリ UI & Tauri 本体** | `apps/kaeru-settings/src/main.ts`, `apps/kaeru-settings/src-tauri/src/lib.rs`（`lib.rs:890` 既定値テストは Slice 3 で先行同期） | Slice 3–4 |
| **全 3 OS セルフアップデータ** | `apps/kaeru-settings/src-tauri/src/updates/{archive.rs,deb.rs,linux.rs,macos.rs,macos/apply.py,windows/installer.rs,windows/restart.rs}` + ユニットテスト | Slice 5 |
| **3 OS ランチャー・インストーラ** | `platforms/linux/{kaeru-ibus.sh,install-ibus.sh}`, `platforms/macos/{kaeru-macos-engine.sh,build-macos.sh,install-macos.sh,test_macos_bridge.swift}`, `platforms/windows/scripts/{start-kaeru-server.ps1,install-tsf.ps1}`, `platforms/windows/installer/{kaeru-ime.iss,post-install.ps1}`, `kaeru.sh`, `kaeru.ps1` | Slice 5 |
| **リリース・品質スクリプト** | `scripts/release/{build-linux-deb.sh,package-linux.sh,package-macos.sh,package-windows.ps1,build-windows-installer.ps1,package-lexicon.sh,download-model.sh,download-model.ps1,quality-baseline.json}`, `scripts/{smoke-engine.py,engine_probe.py,release_quality.py,release_assets.py,run-all-tests.sh}` | Slice 5 |
| **テストスイート** | `tests/{protocol.rs,chaos_and_live_conversion.rs,diagnostics_privacy.rs,test_ibus_e2e.py,test_deb_update.py,test_macos_install.py,test_macos_update.py,test_check_macos_min.py,test_windows_installers.py,test_release_quality.py}` | Slice 3 & 5 |
| **CI / リリース（事前承認ゲート）** | `.github/workflows/ci.yml`, `.github/workflows/release.yml` | Slice 6 |
| **Living docs** | `docs/architecture/overview.md`, `docs/models/{pure-rust-v2-engine.md,japanese-preedit.md,release-quality.md,charlm.md}`, `README.md`, `AGENTS.md`, `THIRD_PARTY_NOTICES.md` | Slice 6 |

---

## 根拠（Evidence）

- 現行 `ResidentEngine`（`Loaded`/`Dormant`）と `Session` 同期ロック境界: [crates/kaeru-engine/src/decoder.rs](../../crates/kaeru-engine/src/decoder.rs#L179-L225), [src/interaction/mod.rs](../../src/interaction/mod.rs#L189), [L601-L860](../../src/interaction/mod.rs#L601-L860)
- 現行 60 秒アイドル解放とジョブ単位キャンセル: [src/ibus/prediction.rs](../../src/ibus/prediction.rs#L536), [L593-L608](../../src/ibus/prediction.rs#L593-L608)
- Windows read-only mmap 実装（Slice 1 で `CreateFileMappingW` + `MapViewOfFile` 化済み）: [crates/kaeru-engine/src/lexicon.rs](../../crates/kaeru-engine/src/lexicon.rs#L124-L240)
- 既出荷セルフアップデータの `libllama` / GGUF 必須検証: [apps/kaeru-settings/src-tauri/src/updates/archive.rs](../../apps/kaeru-settings/src-tauri/src/updates/archive.rs#L315-L320), [linux.rs](../../apps/kaeru-settings/src-tauri/src/updates/linux.rs#L139), [macos/apply.py](../../apps/kaeru-settings/src-tauri/src/updates/macos/apply.py#L149-L151), [windows/restart.rs](../../apps/kaeru-settings/src-tauri/src/updates/windows/restart.rs#L113-L117)
- `Private` 入力での明示 `Space` 変換要件と 10pt 非劣化ゲート: [docs/models/input-privacy.md](../models/input-privacy.md#L52), [scripts/release_quality.py](../../scripts/release_quality.py#L100-L141), [scripts/release/quality-baseline.json](../../scripts/release/quality-baseline.json)
- ロック済み `kaeru-v2-20m` 精度・速度・メモリ・パリティ実測: 開発評価ログ（`Kaeru-Bench blind JP-Core = 87.22 / Axis E = 94.64%`、`AJIMEE v1 NFKC = 88.00% / CER 1.018%`、`RssAnon = 44.2 MiB`、起動 `44.1 ms`、`1T p50 = 11.39 ms`）および Slice 1 統合テスト実測（`neural_engine_tests`: `TankanjiIndex` AJIMEE v1 raw exact `170/200 (85.00%)` で `single_kanji.tsv` と完全一致、`open = 34.6 ms`、60 秒解放後リロード `9.8 ms`）
- Private HF 配置済みアセット: `Yurup/kaeru-models-v2`（commit `425e8dac`, `private=True`）

---

## 受け入れテスト（Acceptance tests）

1. **`libllama` ゼロで `scripts/smoke-engine.py` が通る**: `kaeru-ime ibus-stdio --model-dir MODEL_DIR --lexicon-dir LEX_DIR` 単体で `kyouhaiitenki` → `今日はいい天気` を確定し、`decode_calls >= 1`・`has_neural_candidate == true`・推論エラー 0 で通る（今日の `main` は `--llama-dylib` なしで起動失敗する）。
2. **Linux & Windows 双方の専用 RAM・起動時間ゲート**: `kaeru-ime ibus-stdio` の起動〜初回変換が `< 150 ms`、専用ヒープ（Linux `RssAnon` / Windows Private Working Set）が `< 80 MiB`（全 5 `.klex` mmap 込み）であること（今日の Windows `MmapBlob` は `~379 MiB` 消費する）。
3. **60 秒アイドル解放→再読込・`Failed` 非リトライ・`"none"` ライブ切替**:
   - 60 秒無操作で `ResidentEngine::unload()` が重み（`~22 MiB`）を解放し、次回変換が `< 150 ms` で自動復帰すること。
   - 破損・欠損モデルでパニックせず `Failed` へ遷移し、2 打鍵目以降に毎打鍵ディスク再読込を行わず辞書フォールバック応答を返すこと。
   - 実行中に `active_model = "none"` へ切り替えると再起動なしで `Disabled` へ遷移して重みを解放し、ランチャーも `"none"` 時に `--model-dir` を渡さないこと。
4. **高速打鍵時の協調キャンセル**: バックグラウンド推論実行中にメインスレッドの `Space`/`Enter`/`FocusOut` を連打しても、`InferenceGate.cancel` により `< 5 ms` 以内で中断されコミットがブロックされないこと。
5. **日本語タイポ修復＋クリーンガード**: `きぷをなくした → 切符をなくした` 等を修復しつつ、クリーン入力を誤修復せず、修復確定が `PersonalIndex`・明示訂正リング・`pending_retro_fix` に登録されないこと（`release_quality.py` の `typo` 10 問・`candidate_quality_tests` 全パス）。
6. **予測変換（ポップアップ・ゼロクエリ・英語・Private 隔離）**: `release_quality.py` の `prediction` 10 問および既存予測テスト（登録語・個人履歴優先、自由生成なし、Private 自動推論スキップ＋明示 `Space` のみローカル変換）が全パスすること。
7. **確定後文脈校正（`Alt+Z`）＆ ユーザー訂正記憶**: 確定後の右文脈 1 キー差し替えが動作し、明示非 Top-1 訂正が再入力・文脈転移で反映されつつ対照文を壊さないこと（`nagamochi_bench control 12/12` 維持）。
8. **旧 `config.json` / Vault 無破壊移行**: `"active_model": "kaeru_large", "gpu_offload": true, "v2_threads": 4` を含む既存平文設定および暗号化 Vault がエラーなく `"kaeru_v2_20m"` へ読み込まれ、`update_config` / `write_bootstrap` 往復後もユーザー辞書・学習 Vault がそのまま維持されること。
9. **`release_quality.py` 100 問＋カテゴリ別 10pt 非劣化ゲート**: `quality-baseline.json` 更新前に、既存 `kaeru-large` ベースライン（`homophone: 100.0`, `tech: 100.0`, `daily: 95.0`, `business: 95.3`, `long: 90.0`）に対して全カテゴリ 10pt 以上の劣化がないことを実測確認すること。
10. **全テスト・セルフアップデータ・ライブ E2E・クロスビルド**: `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy -p kaeru-engine --target aarch64-apple-darwin -- -D warnings`、`apps/kaeru-settings` `npm run build`、`tests/test_ibus_e2e.py`（19 シナリオ）、`tests/test_{deb_update,macos_install,macos_update,check_macos_min,windows_installers,release_quality}.py` がすべて通ること。

---

## スライス分割（Slices）

すべてのスライス PR が既存 CI 4 ジョブ（`rust-linux`, `rust-windows`, `rust-macos`, `engine-smoke`）を壊さずに単独でグリーンになるよう境界を切る。

| Slice | 内容（1 コヒーレント成果） | 依存 | 主な検証 |
|---|---|---|---|
| **Slice 0: `v0.3.6` 橋渡しセルフアップデータ（`main` 向け独立 PR）** | 現行 `libllama` 構成を維持したまま、全 3 OS セルフアップデータ（`updates/{archive.rs,deb.rs,linux.rs,macos/apply.py,windows.rs,windows/{installer.rs,restart.rs,worker.rs}}`）のみ「`0.4.0+` Pure Rust v2 パッケージ（`libllama`/`ggml` なし、`KRUVOC01` 確認、Windows は `kaeru-updater.exe`）も検証・適用可能」へ最小限拡張。`v0.3.5 → v0.3.6 → v0.4.0` の 2 段階自動更新ルートを開く。 | なし（独立先行） | `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `test_{deb_update,macos_update,windows_installers,release_quality}.py`, 独立レビュー 2 系統 |
| **Slice 1: コア Pure Rust v2＋Win32 mmap＋協調キャンセル** | `origin/main` から切った `feat/pure-rust-v2-engine` 上で、`crates/kaeru-engine/Cargo.toml`（`ndarray = "0.17"`）、`src/neural/` 昇格、`lexicon.rs` Win32 `CreateFileMappingW` mmap、`InferenceGate` 協調キャンセル、`RepairEvidence`、`ResidentEngine` 拡張（`Loaded/Dormant/Failed/Disabled`）、`Arc<LexicalPredictor>` 共有、`TankanjiIndex` 対 `single_kanji.tsv` パリティ確認。既存 `ConversionEngine` 呼び出し元は維持しビルドを壊さない。 | なし | `cargo test -p kaeru-engine`, `aarch64` clippy, Win32 mmap 単体テスト, `nagamochi_bench`, `Kaeru-Bench dev` 単漢字パリティ |
| **Slice 2: タイポ修復＋予測変換＋明示訂正リング** | `typo.rs` + `CharLm` + `CandidatePool` (`RepairEvidence`) による日本語タイポ修復、`predict_popup` / `predict_zero_query`（非自由生成） / `predict_english` / `convert_uppercase_mixed` の `CharLm` 統合、`single_kanji_freq_key` 置換、`PersonalIndex` 明示訂正リング。 | Slice 1 | `Kaeru-Bench dev`（`Axis D` 改善確認）、`candidate_quality_tests`, `conversion_fsm_tests` |
| **Slice 3: デーモン接続・設定移行・`"none"` 配線・メトリクス** | `src/main.rs`（`--model-dir` + `KRUPH3SL`/`KRCLM001` マジック、旧 `--model`/`--llama-dylib` は CI 維持のため残置）、`src/interaction/mod.rs`（`active_model == "none"` ライブ `Disabled` 遷移＋ワーカー先行キャンセル）、`src/config.rs`（`write_bootstrap` 更新・旧値正規化・Vault/平文移行テスト）、`src/diag_log.rs`、`release_metrics.rs`、`apps/kaeru-settings/src-tauri/src/lib.rs:890` 同期、`tests/diagnostics_privacy.rs`。 | Slice 2 | `smoke-engine.py`（`--model-dir` 実行）、`protocol.rs`, `chaos_and_live_conversion.rs`, `diagnostics_privacy.rs`, `cargo test --workspace` 全通過、RAM/起動時間実測 |
| **Slice 4: 設定アプリ（`kaeru-settings`）の UI 整理** | `apps/kaeru-settings/src/main.ts` と `src-tauri` で単一モデル選択（`kaeru_v2_20m` / `none`）へ整理し、GPU・スレッド設定 UI を削除。 | Slice 3 | `npm run build`, `cargo test -p kaeru-settings`, 設定往復テスト |
| **Slice 5: 3 OS ランチャー・インストーラ・セルフアップデータ・品質/E2E 更新** | 全 3 OS ランチャー（`"none"` 時 `--model-dir` 省略含む）・インストーラ（`install-ibus.sh`, `kaeru-ime.iss`, `post-install.ps1`）・**全 3 OS セルフアップデータ（`updates/*`）**・パッケージャ・`download-model.{sh,ps1}`・`kaeru.{sh,ps1}`・`engine_probe.py` / `release_quality.py` / `release_assets.py` / `quality-baseline.json`（2 ファイル結合 SHA-256）・E2E テスト群を更新。 | Slice 4 | `release_quality.py` 100 問（カテゴリ別 10pt 非劣化ゲート）, `test_ibus_e2e.py` (19 シナリオ), `test_{deb_update,macos_install,macos_update,check_macos_min,windows_installers,release_quality}.py` |
| **Slice 6: `llama.cpp` 完全削除・CI/Release 更新・Docs 仕上げ** | 1 PR で原子的に `llama_ffi.rs`, `parallelism.rs`, `completion.rs`, `llama-cpp-tag`, `knowledge.kgraph` 配線, 旧 CLI フラグ, `GOMP_SPINCOUNT`, 実験用 `phase3/` 残骸を削除し、`kaeru-engine-bench.rs` を Pure Rust v2 化。事前承認のうえ `.github/workflows/{ci.yml,release.yml}` と living docs（`docs/architecture/overview.md` 等）を更新し、本プランファイルを削除。 | Slice 5 + 承認 | `./scripts/run-all-tests.sh` 全通過、`grep llama` 残存ゼロ確認、CI 4 ジョブ全グリーン |

---

## 限界・未検証事項（Limits）

- **macOS Apple Silicon・Windows 実機での速度とメモリ**: Linux x86_64（Core i5-12600）での実測および `aarch64-apple-darwin` クロスコンパイル／clippy 通過までは検証済みだが、macOS 実機（NEON/`dotprod`）および Windows 実機（Slice 1 の Win32 `CreateFileMappingW` 適用後）の速度・Private Working Set は未検証。
- **日本語タイポ修復および `TankanjiIndex` 統一の精度数値**: Slice 1 で `TankanjiIndex` 対 `single_kanji.tsv` のパリティを、Slice 2 で `typo.rs` + `CharLm` + `RepairEvidence` の `Kaeru-Bench dev` / `release_quality.py` スコアを実測して確定させる。

---

## 確定した判断事項（Decisions in force）

すべて本セッション内で合意済み（未解決の設計分岐なし）。

1. **既出荷 `v0.3.5` からの移行方針（Slice 0）**: **案 2 — 先に `v0.3.6` 橋渡し版をリリースし、`v0.3.5 → v0.3.6 → v0.4.0` の 2 段階で自動更新を繋げる**（`v0.3.6` は `libllama` 構成のまま 3 OS セルフアップデータのみ `0.4.0+` 新レイアウト＋`kaeru-updater.exe` 受理対応、`v0.4.0` 側には `libllama` / `worker.exe` 互換シムを残さない）。
2. **モデルと追加 mmap 辞書の配布元・同梱方針（Slice 5〜6）**: **HF Public 化（`Yurup/kaeru-models-v2`、ライセンス確認後）＋ 追加 mmap 辞書 3 ファイル（`words.klex`, `bilingual_spare.klex`, `reserve.klex`）はモデル（`explorer.k3`, `charlm.kclm`）と一括ダウンロード**。OS インストーラ本体には既存の基本辞書（`vocab_trie.klex`, `kanji_readings.klex`）のみ残し、軽量サイズを維持する。
3. **実装ブランチ（Slice 1 着手時）**: **`origin/main` から新しい綺麗な統合ブランチ（`feat/pure-rust-v2-engine`）を切り、本番に必要なファイルだけ持ち込んで進める**（`v0.3.6` 橋渡し用の Slice 0 も `origin/main` から独立ブランチ `feat/v2-updater-bridge` で切り出す）。
4. **事前承認ゲート（[AGENTS.md](../../AGENTS.md)）**: `v0.3.6` / `v0.4.0` のリリース発火、`Yurup/kaeru-models-v2` の Public 化、および `.github/workflows/{ci.yml,release.yml}` の変更は実行前に都度確認を取る。
