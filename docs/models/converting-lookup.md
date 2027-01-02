# 本変換の候補一覧表示と段階展開（Converting Lookup）の状態モデル

本変換（`ConvertingState`）に入ると、初回は候補一覧を閉じる（2 回目の Space で開く設定）か、日常の日本語候補 5 件だけをコンパクトに表示する。ユーザーが 6 件目以降へ移動するかページ送りすると、同じ候補一覧の中で 8 件表示へその場で滑らかに展開し、ページ飛びや表示縮小を起こさずに末尾まで巡回できる。全 OS（Linux IBus / macOS InputMethodKit / Windows TSF）がこの単一の状態機械から射影された `LookupView.page_size` をそのまま描画する。

> 未確定入力と自動予測は[日本語の未確定入力と自動予測の状態機械](japanese-preedit.md)、入力保護による失効は[入力保護の状態モデル](input-privacy.md)、Windows の非同期編集キューは[Windows TSF の状態モデル](windows-tsf-composition.md)に従う。

## Where the state lives

| Fact | Owner (path, field) | Written by | Read by | Duplicate? |
|---|---|---|---|---|
| 候補一覧の表示段階（`Hidden` / `Compact` / `Expanded`）と選択位置 | `src/ibus/lookup_fsm.rs`, `CandidateCursor`（`ConvertingState.cursor` が所有、内部は非公開 `enum CursorState`） | `CandidateCursor::hidden`, `CandidateCursor::visible`, `CandidateCursor::step` | `IbusBridge::build_converting_action`, `commit_conversion`, `ConvertingSelectNumber`, `ConvertingSegment*`, `ConvertingDeleteHistory` | No（唯一の真実） |
| 表示世代トークン（古いクリックの拒否） | `src/ibus/controller.rs`, `ConvertingState.view_id` | `ConvertingState` 生成時、`page_step`, `cursor_step`, `show_segment_edit`, `handle_poll` | `build_converting_action`, `candidate_clicked`, `ConvertingSelectNumber` | No |
| ユーザー操作済みフラグ（遅着リランク poll の抑止） | `src/ibus/controller.rs`, `ConvertingState.navigating` | `ConvertingState` 生成時、`page_step`, `cursor_step`, `show_segment_edit` | `build_converting_action`, `handle_poll` | No |
| Linux IBus の最後に描画した候補 ID | `src/ibus/linux_ffi.rs`, `NativeDaemonState.displayed_lookups` | `apply_action_to_engine` | IBus `candidate_clicked` コールバック | **DUPLICATE**（読み取り専用キャッシュ）。`candidate_id == Some(view_id)` が一致しない古いクリックは Rust コアが棄却する |
| macOS ポップアップの表示行と候補 ID | `platforms/macos/KaeruIME/KaeruInputController.swift`（クロージャが捕獲する `lookup.candidate_id`）と `KaeruCandidateWindow.swift`（`CandidateListView.pageItems`） | `showCandidates` / `KaeruCandidateWindow.update` | クリック・スクロールコールバックと再描画 | **DUPLICATE**（読み取り専用キャッシュ）。`candidate_id` と `paintedAt` で古い操作を棄却する |
| Windows ポップアップの表示状態キャッシュ | `platforms/windows/kaeru-tsf/src/popup.rs`, `PopupState.lookup` | `CandidatePopup::update` / `hide` | `WM_PAINT`, `WM_LBUTTONDOWN`, `WM_MOUSEMOVE`, `WM_MOUSEWHEEL` | **DUPLICATE**（読み取り専用キャッシュ）。`accepts_click` と `candidate_id` で古い操作を棄却する |

## States and events

```rust
pub const COMPACT_PAGE_SIZE: usize = 5;
pub const EXPANDED_PAGE_SIZE: usize = PAGE_SIZE; // 8

// Private sealed state inside CandidateCursor:
enum CursorState {
    Hidden,           // no selected payload; selected() == 0
    Compact(usize),   // invariant: idx < COMPACT_PAGE_SIZE (5)
    Expanded(usize),  // invariant: idx < total when total > 0, else 0
}

pub enum PageDirection {
    Next,
    Prev,
}

pub enum LookupEvent {
    CursorStep { delta: isize, total: usize },
    PageStep { dir: PageDirection, total: usize },
    SegmentChanged { selected: usize, total: usize },
    PollRefreshed { total: usize },
}
```

- **生成規則**
  - `CandidateCursor::hidden()` → `Hidden`
  - `CandidateCursor::visible(initial_selected, total)` → `idx = if total == 0 { 0 } else { initial_selected.min(total - 1) }` とし、`idx < 5` なら `Compact(idx)`、そうでなければ `Expanded(idx)`。
- **親コントローラ（`IbusBridge`）側の周辺イベント**（`CandidateCursor` を経由して判定・破棄する閉じた集合）
  - `SelectDigit { page_index, total }`（`ConvertingSelectNumber`: キーボード `1`〜`8`）
  - `PointerClick { page_index, candidate_id, total }`（`candidate_clicked`）
  - `LatePollWhileNavigating`（`handle_poll` で `conv.navigating == true`）
  - `Exit`（`Commit`, `PartialCommit`, `Cancel`/`Escape`, `DeleteHistory`, 単文節 `Transform`, `DiscardCandidates`, `Reset`, `FocusOut`, `ModeSwitch`）

## Diagram

```mermaid
stateDiagram-v2
    [*] --> Hidden: hidden()
    [*] --> Compact: visible(idx, total) [clamped < 5]
    [*] --> Expanded: visible(idx, total) [clamped >= 5]
    Hidden --> Hidden: CursorStep/PageStep [total == 0] | PollRefreshed | SegmentChanged [clamped == 0]
    Hidden --> Compact: CursorStep [total > 0, next < 5] | PageStep [0 < total <= 5] | SegmentChanged [0 < clamped < 5]
    Hidden --> Expanded: CursorStep [total > 0, next >= 5] | PageStep [total > 5] | SegmentChanged [clamped >= 5]
    Compact --> Compact: CursorStep [total == 0 or next < 5] | PageStep [total <= 5] | PollRefreshed | SegmentChanged [clamped < 5]
    Compact --> Expanded: CursorStep [total > 0, next >= 5] | PageStep [total > 5] | SegmentChanged [clamped >= 5]
    Expanded --> Expanded: CursorStep | PageStep | PollRefreshed [clamped] | SegmentChanged [clamped >= 5]
    Expanded --> Compact: SegmentChanged [clamped < 5]
    Hidden --> [*]: Exit (Commit / Cancel / DeleteHistory / Transform / Discard / Reset / FocusOut)
    Compact --> [*]: Exit (Commit / Cancel / DeleteHistory / Transform / Discard / Reset / FocusOut)
    Expanded --> [*]: Exit (Commit / Cancel / DeleteHistory / Transform / Discard / Reset / FocusOut)
```

## Transitions

| From | Event | Guard | To | Effects |
|---|---|---|---|---|
| `Hidden` | `CursorStep { delta, total }` | `total == 0` | `Hidden` | 無操作 |
| `Hidden` | `CursorStep { delta, total }` | `total > 0`, `next = delta.rem_euclid(total) < 5` | `Compact(next)` | 一覧を 5 行で開く |
| `Hidden` | `CursorStep { delta, total }` | `total > 0`, `next = delta.rem_euclid(total) >= 5` | `Expanded(next)` | 一覧を 8 行で開く（例: 先頭から `Shift+Space`/`Up` で末尾へラップ） |
| `Hidden` | `PageStep { dir, total }` | `total == 0` | `Hidden` | 無操作 |
| `Hidden` | `PageStep { dir, total }` | `0 < total <= 5` | `Compact(0)` | 一覧を 5 行で開く |
| `Hidden` | `PageStep { Next, total }` | `total > 5` | `Expanded(5)` | 5 行の直後（6 件目）へその場で展開 |
| `Hidden` | `PageStep { Prev, total }` | `total > 5` | `Expanded(((total - 1) / 8) * 8)` | 最終 8 行ページの先頭へ展開 |
| `Hidden` | `SegmentChanged { selected, total }` | `clamped == 0` | `Hidden` | 非表示を維持（`Left`/`Right` 文節移動で一覧を勝手に開かない） |
| `Hidden` | `SegmentChanged { selected, total }` | `0 < clamped < 5` | `Compact(clamped)` | 既存選択位置が先頭以外なら 5 行で表示 |
| `Hidden` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded(clamped)` | 既存選択位置が 6 件目以降なら 8 行で表示 |
| `Hidden` | `PollRefreshed { total }` | `!navigating` | `Hidden` | 非表示を維持 |
| `Compact(i)` | `CursorStep { delta, total }` | `total == 0` | `Compact(0)` | `0` に丸める（射影 `LookupView.visible == false`） |
| `Compact(i)` | `CursorStep { delta, total }` | `total > 0`, `next = (i.min(total-1) + delta).rem_euclid(total) < 5` | `Compact(next)` | 5 行のまま移動 |
| `Compact(i)` | `CursorStep { delta, total }` | `total > 0`, `next >= 5` | `Expanded(next)` | 8 行へその場で展開（ページ飛びなし） |
| `Compact(i)` | `PageStep { dir, total }` | `total == 0` | `Compact(0)` | `0` に丸める |
| `Compact(i)` | `PageStep { dir, total }` | `0 < total <= 5` | `Compact(0)` | 1 ページのみのため先頭へ |
| `Compact(i)` | `PageStep { Next, total }` | `total > 5` | `Expanded(5)` | 最初の未表示候補（6 件目）へ展開。候補を飛ばさない |
| `Compact(i)` | `PageStep { Prev, total }` | `total > 5` | `Expanded(((total - 1) / 8) * 8)` | 最終 8 行ページの先頭へ展開 |
| `Compact(i)` | `SegmentChanged { selected, total }` | `clamped < 5` | `Compact(clamped)` | 新文節を 5 行で表示 |
| `Compact(i)` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded(clamped)` | 新文節の選択位置に合わせて 8 行で表示 |
| `Compact(i)` | `PollRefreshed { total }` | `!navigating` | `Compact(clamped.min(4))` | 表示段階を維持して範囲内へクランプ |
| `Expanded(i)` | `CursorStep { delta, total }` | `total == 0` | `Expanded(0)` | `0` に丸める（射影 `visible == false`） |
| `Expanded(i)` | `CursorStep { delta, total }` | `total > 0` | `Expanded((i.min(total-1) + delta).rem_euclid(total))` | 8 行を維持（0..4 へ戻っても縮小しない） |
| `Expanded(i)` | `PageStep { dir, total }` | `total == 0` | `Expanded(0)` | `0` に丸める |
| `Expanded(i)` | `PageStep { Next / Prev, total }` | `total > 0` | `Expanded((next_page * 8).min(total - 1))` | 8 行単位でページ送り（`total_pages = total.div_ceil(8)`） |
| `Expanded(i)` | `SegmentChanged { selected, total }` | `clamped < 5` | `Compact(clamped)` | 文節切替・伸縮・変形では新一覧を 5 行コンパクトへ戻す |
| `Expanded(i)` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded(clamped)` | 6 件目以降が選ばれていれば 8 行維持 |
| `Expanded(i)` | `PollRefreshed { total }` | `!navigating` | `Expanded(clamped)` | 8 行を維持して範囲内へクランプ |
| Any | `LatePollWhileNavigating` | `conv.navigating == true` | Unchanged | 遅着リランクを無視し、現在のカーソルと一覧を保つ |
| `Hidden` | `SelectDigit { page_index, total }` | — | `Exit` → 新編集 | 現変換を確定し、数字文字で新しい編集を開始（`AfterCommit::Start(ch)`） |
| `Compact` / `Expanded` | `SelectDigit { page_index, total }` | `index_for_page_row(page_index, total) == Some(idx)` | `Exit` → `Idle` | `idx` を明示的に確定 |
| `Compact` / `Expanded` | `SelectDigit { page_index, total }` | `index_for_page_row == None`（例: 5 行表示中の `6`〜`8`） | Unchanged | **`handled: true` で現在の変換表示を返す**（OS 側へ数字を漏らさず未確定文字列も消さない） |
| `Hidden` | `PointerClick` | — | `Hidden` | 棄却（`handled: false`） |
| `Compact` / `Expanded` | `PointerClick { page_index, candidate_id, total }` | `candidate_id == Some(view_id)` かつ `index_for_page_row == Some(idx)` | `Exit` → `Idle` | `idx` を明示的に確定（それ以外は `handled: false` で棄却） |
| Any | `Exit` | — | `[*]`: `ConvertingState` 破棄 | `CandidateCursor` と `view_id` を破棄し、OS キャッシュからの遅着クリックを全て無効化 |

## Invariants

1. **I1（非表示整合）**: `Hidden` なら常に `selected() == 0`、`is_visible() == false`、`page_size() == 0`、射影 `LookupView.candidate_id == None`。
2. **I2（コンパクト範囲）**: `Compact(i)` なら常に `i < COMPACT_PAGE_SIZE (5)` かつ `page_size() == 5`。
3. **I3（単調展開）**: `Expanded(_)` なら常に `page_size() == EXPANDED_PAGE_SIZE (8)` であり、同一候補一覧内の `CursorStep`・`PageStep`・`PollRefreshed` が `Expanded` を `Compact` や `Hidden` に縮小することはない。
4. **I4（空一覧・範囲安全）**: `total > 0` のときは常に `selected() < total`。`total == 0` のときは `selected() == 0` で射影 `LookupView.visible == false`。

## Alive at each edge

| Transition | Still running | Owner | Ended by | If it finishes late |
|---|---|---|---|---|
| `Converting` 開始（デモ/非同期リランク時 `detail == "reranking_pending"`) | OS タイマー（15 ms poll） | `IbusBridge` + OS フロントエンド | 完了 poll、または `CursorStep`/`PageStep`/`SegmentChanged`（`navigating = true`）、または `Exit` | `navigating == true` なら無視。`Exit` 後なら `Converting` でないため無操作 |
| 表示中の OS 候補ポップアップ | OS 側描画キャッシュ（Linux `displayed_lookups` / macOS `KaeruCandidateWindow` / Windows `PopupState`） | 各 OS フロントエンド | 次回の `IbusAction` 更新・非表示 | 古い一覧へのクリックは `candidate_id != Some(view_id)` で必ず棄却される |

## Guards

| Bad state | Prevented by | Level (1–5) |
|---|---|---|
| `Hidden` なのに非ゼロの `selected` を持つ、`Compact` なのに `idx >= 5` になる、`page_size` と `lookup_visible` が食い違う | `CandidateCursor` の非公開 `enum CursorState { Hidden, Compact(usize), Expanded(usize) }` による代数的表現と生 `selected` / `lookup_visible` フィールドの削除（`commit_conversion` は確定位置 `selected: usize` を明示引数で受け取る） | 1 |
| `PageStep` に `delta == 0` が渡る | `enum PageDirection { Next, Prev }` で `0` を表現不能化 | 1 |
| 任意の状態 × イベント × 候補数での不変条件 I1–I4 違反 | `src/ibus/lookup_fsm.rs` の全状態 × 全イベント × `{0, 1, 3, 5, 6, 8, 9, 20}` 網羅テスト | 2 |
| 5 行コンパクト表示中の `6`〜`8` キーが OS に漏れて未確定文字を消す／数字を入力する | `ConvertingSelectNumber` が `index_for_page_row == None` 時に `build_converting_action`（`handled: true`）を返す統合テスト（`src/ibus/tests.rs`） | 3 |
| `candidate_clicked` が `page_size == 5` のときに `PAGE_SIZE (8)` で行計算する | `candidate_clicked` が `view.page_size` を使用し、Compact ページと Expanded 2 ページ目のクリックを検証（`src/ibus/tests.rs`） | 3 |

## Unknown

- Linux の各デスクトップ IBus パネル（GNOME Shell / KDE Kimpanel / `ibus-ui-gtk3`）が、変換途中で `ibus_lookup_table_new` の `page_size` が `5` から `8` に変化した際のアニメーション・再配置挙動、および縦表示・アンダーライン描画の見た目はコンポジタ実装に依存するため、実機での目視確認までは **unverified**。
- macOS (`KaeruCandidateWindow.swift` / `KaeruInputController.swift`) および Windows 11 (`popup.rs` / `display_attr.rs`) の実際の描画・ライト/ダーク配色・DWM 角丸は Linux 開発環境では実行できないため、各 OS 実機での目視確認までは **unverified**。

## Why this shape

`LookupView.page_size` は Linux IBus (`src/ibus/linux_ffi.rs`)・macOS (`platforms/macos/KaeruIME/KaeruCandidateWindow.swift`)・Windows (`platforms/windows/kaeru-tsf/src/popup.rs`) の全フロントエンドが既に動的に参照しているため、段階展開（5 行 → 8 行）を Rust コアの単一 FSM に閉じ込めることで、ワイヤプロトコル変更ゼロ・OS 間の動作差異ゼロで実現できる。

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | 全 3 OS フロントエンドは `LookupView.page_size` を動的に使って表示行とウィンドウ高さを計算しており、変換中の `page_size == 8` 固定仮定を持たない | architecture | `src/ibus/linux_ffi.rs`, `platforms/macos/KaeruIME/KaeruCandidateWindow.swift`, `platforms/windows/kaeru-tsf/src/popup.rs` | いずれかの OS フロントエンドが固定行数レイアウトを必要とするとき |
| G2 | 5 行コンパクト表示で日常の日本語候補・かな・主要単漢字をスッキリ見せつつ、6 件目以降やページ送りで 8 行へ展開することで、絵文字を削減せず視覚ノイズだけを解消できる | requirement | `docs/architecture/overview.md`（Candidate ranking） | 絵文字専用タブやカテゴリ切替 UI を全 OS に導入するとき |
| G3 | Linux Wayland では非コンポジタ工程にキャレット座標が渡らないため、IBus パネルへ `IBUS_ORIENTATION_VERTICAL` と動的 `page_size` を渡すのが唯一の安全な経路である | platform limit | Wayland `input-method-v2` / GNOME Shell `ibusCandidatePopup.js` | Wayland で外部 IME ポップアップの安全な配置プロトコルが標準化されたとき |
