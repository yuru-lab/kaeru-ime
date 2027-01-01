# Pure Rust v2 変換エンジン（`ResidentEngine` / `NeuralEngine`）— 状態モデル

Kaeru IME の常駐プロセス内で、2 段構成の Pure Rust 変換エンジン（候補探索モデル `explorer.k3` 1.43M ＋ 文脈採点モデル `charlm.kclm` 17.29M）と共有 read-only mmap 辞書群のライフサイクル、メインスレッド／ワーカー間の協調キャンセル、60 秒アイドル時の重み解放、無効化（`none`）、および Private 入力の隔離を定義する。所有者は `crates/kaeru-engine/src/decoder.rs`（`ResidentEngine<L>`）、`src/interaction/mod.rs`（`Session`）、および `src/ibus/prediction.rs`（バックグラウンドワーカー）。

## 状態の所在

| 事実 | 所有者（パス・フィールド） | 書き込み元 | 読み取り元 | 重複あり? |
|---|---|---|---|---|
| エンジン状態・読込済み重み・再読込パス・失敗原因 | `crates/kaeru-engine/src/decoder.rs` `ResidentEngine<L>`（`Loaded` / `Dormant` / `Failed` / `Disabled`） | `ResidentEngine::{get, unload, set_disabled, reload_assets}` | バックグラウンドワーカー・メイン入力スレッド（`Session`） | なし |
| 共有 read-only mmap 辞書・単漢字・英語・個人履歴（常時保持） | `crates/kaeru-engine/src/decoder.rs` `Arc<LexicalPredictor<L>>` ＋ `crates/kaeru-engine/src/neural/mod.rs` `Arc<NeuralLexicons>`（`VocabTrie`, `words.klex`, `bilingual_spare.klex`, `reserve.klex`, `TankanjiIndex`, `EnglishAssist`, `PersonalIndex`） | 起動時 / 確定時 / 設定再読込時 | 入力スレッド・ワーカー・`Explorer`（`Arc` 借用） | なし |
| 進行中リクエストのキャンセル・締切ゲート | `crates/kaeru-engine/src/neural/mod.rs` `InferenceGate { cancel: Arc<AtomicBool>, deadline: Option<Instant> }`（`src/ibus/prediction.rs` がワーカージョブ単位で保持） | メイン入力スレッド（新規打鍵・明示 Space・取消・フォーカス喪失・設定変更・終了時） | `Explorer` ラティス評価ループ・`CharLm` `decode_pinch_point` 各区間・16 行 `lm_head` チャンク境界 | なし |
| 大規模 Q8 行列積の内部ワーカープール | `crates/kaeru-engine/src/neural/pool.rs` `MatmulPool`（`CharLm` 所有、`cpu_threads`: `0`=自動 `(cores/2).clamp(1,4)` / `1` / `2` / `4`） | `CharLm::{open_with_threads, set_threads}`・`ResidentEngine::{set_cpu_threads, unload}` | `CharLm` の大規模 Q8/Q8_32 行列積（`rows >= 256` かつ `MACs >= 1M`） | なし |
| 最新リクエスト世代（遅延結果破棄用） | `src/ibus/prediction.rs` ワーカーキュー世代 / `Session` リビジョン（`AtomicU64`） | メイン入力スレッド | ワーカー完了時の採用判定 | なし |
| 60 秒アイドル検知タイマー | `src/ibus/prediction.rs` ワーカーの `rx.recv_timeout(Duration::from_secs(60))` → `Session::idle_task()` | ワーカー受信ループ | `Session::idle_task()` → `ResidentEngine::unload()` | なし |
| 確定後文脈校正の保留対象 | `src/ibus/controller.rs` `pending_retro_fix` | 確定受理時 / 30 秒期限切れ / 次編集時 | `Alt+Z` / `Ctrl+Shift+R` 押下時 | なし |

## 状態とイベント

```text
State: Disabled | Unloaded | Loading(reqId) | Ready | Running(reqId) | Unloading | Failed(cause) | Closed

Event: Request(reqId, kind, private, explicitSpace, deadline)
         -- needsNeural := (!private) || explicitSpace
         -- lexicalOnly := private && !explicitSpace
     | Loaded(reqId) | LoadFailed(reqId, err)
     | Finished(reqId, result) | Cancelled(reqId) | DeadlineExceeded(reqId)
     | IdleTimeout60s
     | ConfigReload(enabled, assetChanged)
     | Shutdown
```

- **`Dormant`（コード表現）** が状態機械の `Unloaded` に対応する。
- **`Disabled`（コード表現）** は `active_model == "none"` または `ai_rerank_enabled == false`（起動時に `--model-dir` 未指定の場合を含む）に対応する。
- **`Failed(cause)`（コード表現）** は `explorer.k3` / `charlm.kclm` の欠損・破損・マジック不一致（`KRUPH3SL` / `KRCLM001`）時に遷移し、`ConfigReload` が来るまで再試行しない。
- **`Running(reqId)` への入室**: メイン入力スレッドが同期的に推論（明示 `Space`、`predict_zero_query`、`check_retroactive_fix`）を行う場合も、必ず先行ワーカーの `InferenceGate.cancel` を `true` に立てて早期離脱させてから `Mutex<ResidentEngine>` を取得する。

## 状態遷移図

```mermaid
stateDiagram-v2
  [*] --> Disabled: model == none / no --model-dir
  [*] --> Unloaded: model configured

  Disabled --> Disabled: Request (any, lexical only)
  Disabled --> Unloaded: ConfigReload (enabled)
  Disabled --> Closed: Shutdown

  Unloaded --> Unloaded: Request (lexicalOnly)
  Unloaded --> Loading: Request (needsNeural)
  Unloaded --> Disabled: ConfigReload (disabled)
  Unloaded --> Closed: Shutdown

  Loading --> Loading: Request (needsNeural replace / lexicalOnly cancel r1)
  Loading --> Running: Loaded (current reqId)
  Loading --> Ready: Loaded (stale reqId / lexicalOnly arrived)
  Loading --> Failed: LoadFailed (missing/corrupt)
  Loading --> Unloaded: Cancelled / DeadlineExceeded / ConfigReload (assetChanged)
  Loading --> Disabled: ConfigReload (disabled)
  Loading --> Closed: Shutdown

  Ready --> Ready: Request (lexicalOnly)
  Ready --> Running: Request (needsNeural)
  Ready --> Unloading: IdleTimeout60s / ConfigReload (assetChanged or disabled)
  Ready --> Closed: Shutdown

  Running --> Running: Request (needsNeural, cancel prev & replace)
  Running --> Ready: Finished / Cancelled / DeadlineExceeded / Request (lexicalOnly, cancel prev)
  Running --> Unloading: ConfigReload (assetChanged or disabled, after cancel)
  Running --> Closed: Shutdown

  Unloading --> Disabled: weights dropped (disabled)
  Unloading --> Unloaded: weights dropped (enabled, lexicons kept)
  Unloading --> Closed: Shutdown

  Failed --> Failed: Request (any, lexical only, no retry)
  Failed --> Unloaded: ConfigReload (enabled)
  Failed --> Disabled: ConfigReload (disabled)
  Failed --> Closed: Shutdown

  Closed --> [*]
```

## 遷移表

| 遷移前 | イベント（送信元） | ガード | 遷移後 | 副作用 | 備考 |
|---|---|---|---|---|---|
| `Disabled` | `Request(r)` (`Session`) | 任意（`private` / `explicitSpace` 不問） | `Disabled` | 辞書のみ応答を返却（モデル読込なし） | `active_model == "none"` 等 |
| `Disabled` | `ConfigReload(true, _)` (`Session`) | モデル有効化 | `Unloaded` | 新アセットパスを `DormantEngine` へ反映 | 次回要求で読込 |
| `Unloaded` | `Request(r)` (`Session`) | `lexicalOnly`（`private && !explicitSpace`） | `Unloaded` | 辞書応答（`PersonalIndex` 除外）を即時返却 | モデルを起こさない |
| `Unloaded` | `Request(r1)` (`Session`) | `needsNeural`（`!private \|\| explicitSpace`） | `Loading(r1)` | `explorer.k3` / `charlm.kclm` を読込（共有 `Arc<LexicalPredictor>` は常駐済み） | `private && explicitSpace` 時は外部文脈・訂正記憶空・学習なし（同一未確定入力内の先行セグメント／句のみ参照） |
| `Unloaded` | `ConfigReload(false, _)` (`Session`) | モデル無効化 | `Disabled` | 以降のリクエストでモデル読込を抑止 | — |
| `Loading(r1)` | `Request(r2)` (`Session`) | `needsNeural` かつ `r2 > r1` | `Loading(r2)` | `r1` の `cancel` を立て、読込完了後の実行対象を `r2` に置換 | 高速打鍵中の再読込 |
| `Loading(r1)` | `Request(r2)` (`Session`) | `lexicalOnly` | `Loading(r1)`（`r1` 取消） | `r1` を取消済みとして `r2` に辞書応答を即時返却（読込完了時は `Ready` へ） | Private 欄へのフォーカス移動 |
| `Loading(r1)` | `Loaded(r1)` (loader) | `r1 == current_rev` かつ未超過 | `Running(r1)` | `r1` の推論開始（`Explorer` → `CharLm`） | — |
| `Loading(r1)` | `Loaded(r0)` (loader) | `r0 != current_rev`（取消済み含む） | `Ready` | 読込済み重みは保持し、`r0` の処理は開始しない | 遅延読込完了 |
| `Loading(r1)` | `LoadFailed(r1, err)` (loader) | — | `Failed(cause)` | 診断ログに原因コード記録、辞書フォールバック応答を返却 | パニック禁止 |
| `Loading(r1)` | `Cancelled(r1)` / `DeadlineExceeded(r1)` | — | `Unloaded`（読込前）/ `Ready`（読込後） | `r1` 破棄、辞書フォールバック応答 | コミット非ブロック |
| `Loading(r1)` | `ConfigReload(false, _)` | モデル無効化 | `Disabled` | `r1` 取消、途中読込結果を破棄して重み未保持へ | — |
| `Loading(r1)` | `ConfigReload(true, true)` | アセット変更 | `Unloaded` | `r1` 取消、新パスを反映して次回再読込 | — |
| `Ready` | `Request(r)` (`Session`) | `lexicalOnly` | `Ready` | 辞書応答（`PersonalIndex` 除外）を即時返却 | 自動変換・予測・訂正記憶をバイパス |
| `Ready` | `Request(r2)` (`Session`) | `needsNeural` | `Running(r2)` | 世代更新・新 `InferenceGate` 発行・推論開始。`private == false` のみ外部文脈・明示訂正を注入；`private && explicitSpace` は外部の左右文脈・訂正記憶を空・非学習にしてローカル変換（同一未確定入力内の先行セグメント／句のみ参照） | `docs/models/input-privacy.md` / `release_quality.py` 準拠 |
| `Running(r1)` | `Request(r2)` (`Session`) | `needsNeural` かつ `r2 > r1` | `Running(r2)` | `r1` の `InferenceGate.cancel = true` で各ステップ境界中断 → `Mutex` 解放後 `r2` 開始 | メインスレッド同期要求も同様に先行ワーカーを中断 |
| `Running(r1)` | `Request(r2)` (`Session`) | `lexicalOnly` | `Ready` | `r1` の `cancel = true` で中断し、`r2` に辞書応答を即時返却 | Private 欄への切替時に進行中ジョブを遮断 |
| `Running(r1)` | `Finished(r1, res)` (runner) | `r1 == current_rev` | `Ready` | 候補列を `CandidatePool` へ渡して返却 | リクエスト間で KV 状態を持たない |
| `Running(r1)` | `Finished(r0, res)` (runner) | `r0 != current_rev` | `Running(r1)` | `r0` の結果を即破棄 | 遅延結果 |
| `Running(r1)` | `Cancelled(r1)` / `DeadlineExceeded(r1)` | `r1 == current_rev` | `Ready` | 途中計算を破棄し、辞書フォールバック候補を返却 | コミットを絶対にブロックしない |
| `Ready` | `IdleTimeout60s` (`prediction.rs` `recv_timeout(60s)`) | 進行中なし | `Unloading` → `Unloaded` | `ResidentEngine::unload()` で `Explorer`・`CharLm` 重み・KV バッファ・`MatmulPool` ワーカースレッドを解放（`Drop::join` で残留スレッド 0、`~22 MiB` 回収） | `Arc<LexicalPredictor>`（mmap 辞書・個人履歴）は維持 |
| `Ready` | `ConfigReload(true, false)`（`cpu_threads` 変更） | 有効継続・アセット不変 | `Ready` | `ResidentEngine::set_cpu_threads()` で旧 `MatmulPool` を `Drop::join` した後に新プールへ置換（モデル重みは再読込しない） | `cpu_threads == 1` ではワーカー 0 本 |
| `Ready` / `Running` | `ConfigReload(enabled, assetChanged)` | `enabled == false` または `assetChanged == true` | `Unloading` → `Disabled` / `Unloaded` | 進行中 `r1` を `cancel = true` で中断後、`Mutex` 下で重み・`MatmulPool` 解放 | `enabled == false` なら `Disabled`、それ以外は `Unloaded` |
| `Failed(cause)` | `Request(r)` (`Session`) | 任意 | `Failed(cause)` | 毎打鍵リトライせず辞書フォールバックを即時返却 | 無限再読込ループ防止 |
| `Failed(cause)` | `ConfigReload(true, _)` (`Session`) | モデル有効化／設定再読込 | `Unloaded` | 失敗状態を解除し次回リクエストで再試行可能に戻す | Mermaid と完全一致 |
| `Failed(cause)` | `ConfigReload(false, _)` (`Session`) | モデル無効化 | `Disabled` | 無効化へ遷移 | — |
| 任意 | `Shutdown` (daemon exit) | — | `Closed` | 進行中 `cancel = true`、ワーカー終了待機、全リソース解放 | 以降のイベントは無視 |

## 不変条件

1. **単一進行中ジョブと有界な行列積並列**: `Mutex<ResidentEngine>` により同時に実行されるニューラル変換リクエストは常に最大 1 件。大規模 Q8/Q8_32 行列積（`rows >= 256 && MACs >= 1M`）のみ `CharLm` 所有の有界 `MatmulPool`（呼出スレッド＋最大 3 ワーカー、出力行 16 要素境界分割による 1T ビット完全一致・短時間スピン後 Condvar 待機）で並列化でき、`cpu_threads = 1` ではスレッドを一切生成せず、`ResidentEngine::unload()` 時の `Drop` で全ワーカーを `join` して終了する。
2. **ステートレス推論（ゼロ漏洩）**: `CharLm` はリクエストごとに新規の KV キャッシュ領域を使い、リクエスト間・入力コンテキスト（`context_id`）間で KV 状態を持ち越さない。
3. **Private 入力の完全隔離**: `private == true` では (a) 自動変換・予測・ゼロクエリ・確定後校正でニューラル推論を実行しない、(b) 明示 `Space` 押下時のみ外部の左右文脈・訂正記憶・`PersonalIndex` を完全に空にしてローカル変換し（同一未確定入力内の先行セグメント／句のみ参照）`has_neural_candidate == true` を満たす（`docs/models/input-privacy.md` 準拠）、(c) 確定結果を一切学習・保存しない。
4. **修復候補の学習除外と重複評価防止**: `typo.rs` 由来の非完全一致修復候補は `is_repair` メタデータを保持し、確定しても `PersonalIndex`・明示訂正リング・`pending_retro_fix` に登録しない。また `ConversionPipelineFsm` は `VerifyCorrection` 実行後に `ExpandReadings` でニューラル再評価を重複実行せず（辞書展開のみ）、未知カタカナを含まない自然な漢字一次変換では CharLM 単一評価で不要な複数タイポ推論をスキップする。
5. **ハルシネーション 0%**: 本変換・タイポ修復・予測変換・ゼロクエリ予測のすべての候補は辞書ラティス／個人履歴／登録辞書／リライタ／記号／検証済み 1 編集修復の合法候補のみから構成され、自由生成を行わない。
6. **コミット非ブロック**: メイン入力スレッドが同期要求を行う前にワーカーの `InferenceGate.cancel` を立て、`Explorer` / `CharLm` が各ステップ境界（`< 2 ms`）で協調離脱するため、`Enter` / `Space` / `FocusOut` が `Mutex` 待ちでハングしない。
7. **3 OS 共通の mmap 辞書常駐**: Linux / macOS（`mmap`）および Windows（Win32 `CreateFileMappingW` + `MapViewOfFile`）の全 OS で `.klex` 辞書群を read-only マッピングし、モデル重み解放時にも辞書を再読込せず専用ヒープを増やさない。

## 各遷移で生存している処理

| 遷移 | まだ動いている処理 | 所有者 | 終了させる契機 | 遅れて完了した場合 |
|---|---|---|---|---|
| `Running(r1)` → `Running(r2)` | `r1` の現在ステップ（1 ビーム展開または 1 トライ層） | ワーカーまたは前スレッド | `InferenceGate.cancel`（`Explorer` / `CharLm` 各文字・候補境界で `< 2 ms` 確認） | `r0 != current_rev` で結果破棄 |
| `Running(r1)` → `Ready`（`lexicalOnly` 到来） | `r1` の現在ステップ | ワーカー | `InferenceGate.cancel` 確認後に `Mutex` 解放 | 破棄（メインスレッドは辞書応答を先行返却済み） |
| `Ready` → `Unloading` | なし（`Mutex` 獲得により進行中ゼロ確認済み） | `ResidentEngine` | `Mutex` 下で即時ドロップ | 発生しない |
| 任意 → `Closed` | 進行中ステップ（あれば） | ワーカー | `InferenceGate.cancel` + チャネル閉鎖 + `JoinHandle::join` | プロセス終了前に破棄 |

## ガード一覧

| 防止したい異常状態 | 防ぐ仕組み | 防御レベル (1–5) |
|---|---|---|
| 古い打鍵の推論結果が最新プリエディットを上書き | リビジョン（`AtomicU64`）による世代照合 | 4（型・世代強制） |
| バックグラウンド推論がメインスレッドの `Space`/`FocusOut` をブロック | `Mutex` 獲得前の `InferenceGate.cancel` 通知＋`Explorer`/`CharLm` 内の協調キャンセル・締切チェック | 4（構造的協調中断） |
| 破損・欠損モデルで IME デーモンがクラッシュまたは毎打鍵再読込 | `KRUPH3SL` / `KRCLM001` マジック・次元・有限値検証＋`ResidentEngine::Failed(cause)` 非リトライ状態 | 4（起動時＋状態機械ガード） |
| `active_model == "none"` なのに次打鍵で再読込される | 明示的 `ResidentEngine::Disabled` 状態（3 OS ランチャーはモデル配置時に `--model-dir` を常時渡し、`kaeru-ime` 側が設定に応じて重みを読まずに `Disabled` 初期化することで、設定画面からの再起動なしライブ切替も両立） | 4（状態機械ガード） |
| Private 入力欄からの履歴漏洩・意図しない学習 | `lexicalOnly` 入口ガード＋明示 `Space` 時の外部左右文脈・訂正記憶の空化強制＋確定時ガード | 4（二重境界ガード） |
| 辞書ヒープ展開による RAM 肥大（Linux 266 MiB / Windows 379 MiB） | Unix `mmap` + Windows `CreateFileMappingW`/`MapViewOfFile` の read-only `.klex` 統一＋`Arc<LexicalPredictor>` 共有 | 5（データ表現による構造排除） |

## 未確定事項

- macOS Apple Silicon（`aarch64-apple-darwin`）および Windows x64（Win32 `CreateFileMappingW` 導入後）での 60 秒解放→再読込の実機遅延・Private Working Set（Linux x86_64 では `44.1 ms` / `RssAnon 44.2 MiB` 実測済み、macOS/Windows 実機は未検証）。
- `CharLm::open` の重み配列自体を将来 `mmap` 直接参照にするか（現状ヒープ `19.86 MiB` はデスクトップでは十分小さく、iOS 展開時に別途検討）。

## Why this shape

| # | 根拠 | 種別 | 参照 | 覆る条件 |
|---|---|---|---|---|
| G1 | Pure Rust v2（`explorer.k3` + `charlm.kclm`）は外部 C++ 推論共有ライブラリ（OpenMP 競合・ABI 不整合、issue #21）を持たず、1 リクエスト逐次実行＋大規模 Q8 行列積のみの有界行分割プール（`MatmulPool` 最大 4T、1T ビット完全一致、省電力 1T 選択可）により専用ヒープ `~59 MiB`（`RssAnon`）・起動 `~65 ms`・AJIMEE v1 `p50 ~41 ms`（1T 比 ~1.45x 高速化）を両立できる。 | 実測 | [crates/kaeru-engine/src/neural/mod.rs](../../crates/kaeru-engine/src/neural/mod.rs), [crates/kaeru-engine/src/neural/pool.rs](../../crates/kaeru-engine/src/neural/pool.rs) | Pure Rust 実装が 3 OS のいずれかで品質・遅延ゲートを満たせない場合 |
| G2 | 既存の `Session` / `Predictions` はすでに `ResidentEngine`（`Loaded` / `Dormant`、60 秒 `recv_timeout` 解放）と `Arc<LexicalPredictor>`（常駐辞書・個人履歴）の境界を持っているため、`Failed` / `Disabled` 状態と協調キャンセルを追加して内側を差し替えるだけで 3 OS フロントエンドを無改変で維持できる。 | 設計原則 | [docs/architecture/overview.md](../architecture/overview.md), [crates/kaeru-engine/src/decoder.rs](../../crates/kaeru-engine/src/decoder.rs#L179-L225), [src/ibus/prediction.rs](../../src/ibus/prediction.rs#L536) | OS 固有フロントエンド側のプロトコル変更が必要になった場合 |
| G3 | `CharLm` はリクエスト単位で完全にステートレス（KV 持ち越しなし）かつ `PinchConfig::corrections` による非破壊ベイズ較正（`nagamochi_bench` `control 12/12`）で動くため、Private 入力やマルチウィンドウ切替でコンテキスト汚染が原理的に起きない。 | 規則・実測 | [crates/kaeru-engine/src/neural/charlm.rs](../../crates/kaeru-engine/src/neural/charlm.rs), [docs/models/input-privacy.md](input-privacy.md) | セッション横断の状態ベクトルをモデル内部に持つ方式へ移行する場合 |
| G4 | 全大型辞書（`vocab_trie.klex`, `words.klex`, `bilingual_spare.klex`, `reserve.klex`）を `KRUVOC01` read-only マッピングに統一し、Unix `mmap` に加えて Windows でも `CreateFileMappingW` + `MapViewOfFile` を実装することで、3 OS すべてで専用ヒープ増大（Windows での ~379 MiB 展開を含む）と起動遅延を構造的に防げる。 | 実測・コード検証 | [crates/kaeru-engine/src/lexicon.rs](../../crates/kaeru-engine/src/lexicon.rs) | Windows で read-only マッピングがファイルロック等の運用障害を起こす場合 |
