# 本変換の候補一覧表示・段階展開・カテゴリタブ（Converting Lookup）の状態モデル

本変換（`ConvertingState`）に入ると、初回は候補一覧を閉じる（2 回目の Space で開く設定）か、日常の日本語候補 5 件だけをコンパクトに表示する。ユーザーが 6 件目以降へ移動するかページ送りすると、同じ候補一覧の中で 8 件表示へその場で滑らかに展開し、ページ飛びや表示縮小を起こさずに末尾まで巡回できる。

さらに、候補集合に単漢字や記号・絵文字が含まれる場合は、フィルタリング済みの**カテゴリタブ（`標準` / `単漢字` / `記号`、該当 0 件のタブは自動非表示）**を全 3 OS 共通の状態機械として提供する。macOS / Windows は候補ポップアップ下部のセグメントバー描画とクリック切替を行い、Linux IBus は同一キー操作に加えて IBus 補助テキスト（`auxiliary_text`）へ現在タブを表示する。全 OS が単一の状態機械 `CandidateCursor` から射影された `LookupView`（`page_size`・`tabs`・`active_tab`・タブ内 `candidates` / `cursor_pos`）をそのまま描画する。

> 未確定入力と自動予測は[日本語の未確定入力と自動予測の状態機械](japanese-preedit.md)、入力保護による失効は[入力保護の状態モデル](input-privacy.md)、Windows の非同期編集キューは[Windows TSF の状態モデル](windows-tsf-composition.md)に従う。

## Where the state lives

| Fact | Owner (path, field) | Written by | Read by | Duplicate? |
|---|---|---|---|---|
| 候補一覧の表示段階（`Hidden` / `Compact` / `Expanded`）、選択位置（タブ内インデックス）、選択中カテゴリタブ（`Standard` / `SingleKanji` / `Symbol`） | `src/ibus/lookup_fsm.rs`, `CandidateCursor`（`ConvertingState.cursor` が所有、内部は非公開 `enum CursorState`） | `CandidateCursor::hidden`, `CandidateCursor::visible`, `CandidateCursor::step` | `IbusBridge::build_converting_action`, `commit_conversion`, `ConvertingSelectNumber`, `ConvertingSegment*`, `ConvertingTabStep`, `ConvertingDeleteHistory`, `select_tab` | No（唯一の真実） |
| 候補集合から算出したタブ別の元インデックス射影（`TabSlice::raw_indices`） | `src/ibus/lookup_fsm.rs`, `build_candidate_tabs`（`ConvertingState.snapshot` から毎回決定論的に算出する純粋ビュー） | 状態なし（導出値） | `IbusBridge` の表示射影・確定・文節操作・履歴削除 | No（導出のみ、状態複製なし） |
| 表示世代トークン（古いクリック・タブクリックの拒否） | `src/ibus/controller.rs`, `ConvertingState.view_id` | `ConvertingState` 生成時、`page_step`, `cursor_step`, `tab_step`, `select_tab`, `show_segment_edit`, `handle_poll` | `build_converting_action`, `candidate_clicked`, `select_tab`, `ConvertingSelectNumber` | No |
| ユーザー操作済みフラグ（遅着リランク poll の抑止） | `src/ibus/controller.rs`, `ConvertingState.navigating` | `ConvertingState` 生成時、`page_step`, `cursor_step`, `tab_step`, `select_tab`, `show_segment_edit` | `build_converting_action`, `handle_poll` | No |
| Linux IBus の最後に描画した候補 ID | `src/ibus/linux_ffi.rs`, `NativeDaemonState.displayed_lookups` | `apply_action_to_engine` | IBus `candidate_clicked` コールバック | **DUPLICATE**（読み取り専用キャッシュ）。`candidate_id == Some(view_id)` が一致しない古いクリックは Rust コアが棄却する |
| macOS ポップアップの表示行・タブ一覧・候補 ID | `platforms/macos/KaeruIME/KaeruInputController.swift`（クロージャが捕獲する `lookup.candidate_id`）と `KaeruCandidateWindow.swift`（`CandidateListView.pageItems`, `tabTitles`, `activeTabIndex`） | `showCandidates` / `KaeruCandidateWindow.update` | 行クリック・タブクリック・スクロールコールバックと再描画 | **DUPLICATE**（読み取り専用キャッシュ）。`candidate_id` と `paintedAt` で古い操作を棄却する |
| Windows ポップアップの表示状態キャッシュ | `platforms/windows/kaeru-tsf/src/popup.rs`, `PopupState.lookup` | `CandidatePopup::update` / `hide` | `WM_PAINT`, `WM_LBUTTONDOWN`, `WM_MOUSEMOVE`, `WM_MOUSEWHEEL` | **DUPLICATE**（読み取り専用キャッシュ）。`accepts_pointer` / `accepts_click` と `candidate_id` で古い操作を棄却する |

## States and events

```rust
pub const COMPACT_PAGE_SIZE: usize = 5;
pub const EXPANDED_PAGE_SIZE: usize = PAGE_SIZE; // 8

pub enum CandidateTab {
    Standard,    // 「標準」: 全11層順の全候補
    SingleKanji, // 「単漢字」: 単漢字候補（0件または標準と同数なら非表示）
    Symbol,      // 「記号」: 記号・絵文字・顔文字候補（0件または標準と同数なら非表示）
}

// Private sealed state inside CandidateCursor:
enum CursorState {
    Hidden,                                      // no index or tab payload; selected() == 0, tab() == Standard
    Compact { index: usize, tab: CandidateTab }, // invariant: index < COMPACT_PAGE_SIZE (5)
    Expanded { index: usize, tab: CandidateTab },// invariant: index < active_tab_total when > 0, else 0
}

pub enum PageDirection {
    Next,
    Prev,
}

pub enum LookupEvent<'a> {
    CursorStep { delta: isize, total: usize },
    PageStep { dir: PageDirection, total: usize },
    TabStep { delta: isize, available: &'a [CandidateTab] },
    SelectTab { tab_index: usize, available: &'a [CandidateTab] },
    SegmentChanged { selected: usize, total: usize },
    PollRefreshed { total: usize, tab_still_available: bool },
}
```

- **生成規則**
  - `CandidateCursor::hidden()` → `Hidden`
  - `CandidateCursor::visible(initial_selected, total)` → `idx = if total == 0 { 0 } else { initial_selected.min(total - 1) }` とし、`idx < 5` なら `Compact { index: idx, tab: Standard }`、そうでなければ `Expanded { index: idx, tab: Standard }`。
- **親コントローラ（`IbusBridge`）側のキー・ポインタ入力と周辺イベント**
  - `Left` / `Right`（Shift なし、`ConvertingSegmentFocus`）: 複数文節（`seg_len > 1`）では文節フォーカス移動、単一文節（`seg_len <= 1`）かつ一覧表示中かつ `available.len() > 1` では `TabStep` としてタブ切替を行う。
  - `Tab` / `Shift+Tab`（`ConvertingTabStep`）: 一覧表示中かつ `available.len() > 1` では `TabStep` としてタブ切替を行い、それ以外（非表示中または 1 タブのみ）では `CursorStep` へフォールバックする。
  - `TabClick { tab_index, candidate_id }`（`StdioCommand::TabSelected`）: `candidate_id == Some(view_id)` かつ表示中かつ `tab_index < available.len()` のときのみ `SelectTab` を適用し、それ以外は `handled: false` で棄却する。
  - `SelectDigit { page_index, total }`（`ConvertingSelectNumber`: キーボード `1`〜`8`）: アクティブタブ内の行を解決し、`TabSlice::raw_indices` で元インデックスへ変換して確定する。
  - `PointerClick { page_index, candidate_id, total }`（`candidate_clicked`）: 同様に `candidate_id == Some(view_id)` を検証し、アクティブタブ内の行を元インデックスへ変換して確定する。
  - `LatePollWhileNavigating`（`handle_poll` で `conv.navigating == true`）: 無視する。
  - `Exit`（`Commit`, `PartialCommit`, `Cancel`/`Escape`, `DeleteHistory`, 単文節 `Transform`, `DiscardCandidates`, `Reset`, `FocusOut`, `ModeSwitch`）: `ConvertingState` と `CandidateCursor` を破棄し `view_id` を失効させる。

## Diagram

```mermaid
stateDiagram-v2
    [*] --> Hidden: hidden()
    [*] --> Compact: visible(idx, total) [clamped < 5, tab=Standard]
    [*] --> Expanded: visible(idx, total) [clamped >= 5, tab=Standard]
    Hidden --> Hidden: CursorStep/PageStep [total == 0] | TabStep | SelectTab | PollRefreshed | SegmentChanged [clamped == 0]
    Hidden --> Compact: CursorStep [total > 0, next < 5] | PageStep [0 < total <= 5] | SegmentChanged [0 < clamped < 5]
    Hidden --> Expanded: CursorStep [total > 0, next >= 5] | PageStep [total > 5] | SegmentChanged [clamped >= 5]
    Compact --> Compact: CursorStep [next < 5] | PageStep [total <= 5] | TabStep | SelectTab | PollRefreshed | SegmentChanged [clamped < 5, tab=Standard]
    Compact --> Expanded: CursorStep [next >= 5] | PageStep [total > 5] | SegmentChanged [clamped >= 5, tab=Standard]
    Expanded --> Expanded: CursorStep | PageStep | TabStep | SelectTab | PollRefreshed | SegmentChanged [clamped >= 5, tab=Standard]
    Expanded --> Compact: SegmentChanged [clamped < 5, tab=Standard]
    Hidden --> [*]: Exit
    Compact --> [*]: Exit
    Expanded --> [*]: Exit
```

## Transitions

| From | Event | Guard | To | Effects |
|---|---|---|---|---|
| `Hidden` | `CursorStep { delta, total }` | `total == 0` | `Hidden` | 無操作 |
| `Hidden` | `CursorStep { delta, total }` | `total > 0`, `next = delta.rem_euclid(total) < 5` | `Compact { index: next, tab: Standard }` | 標準タブを 5 行で開く |
| `Hidden` | `CursorStep { delta, total }` | `total > 0`, `next = delta.rem_euclid(total) >= 5` | `Expanded { index: next, tab: Standard }` | 標準タブを 8 行で開く（例: 先頭から `Shift+Space`/`Up` で末尾へラップ） |
| `Hidden` | `PageStep { dir, total }` | `total == 0` | `Hidden` | 無操作 |
| `Hidden` | `PageStep { dir, total }` | `0 < total <= 5` | `Compact { index: 0, tab: Standard }` | 標準タブを 5 行で開く |
| `Hidden` | `PageStep { Next, total }` | `total > 5` | `Expanded { index: 5, tab: Standard }` | 5 行の直後（6 件目）へその場で展開 |
| `Hidden` | `PageStep { Prev, total }` | `total > 5` | `Expanded { index: ((total - 1) / 8) * 8, tab: Standard }` | 最終 8 行ページの先頭へ展開 |
| `Hidden` | `TabStep` / `SelectTab` | — | `Hidden` | 無操作（非表示中はタブを切り替えず `Standard` を維持） |
| `Hidden` | `SegmentChanged { selected, total }` | `clamped == 0` | `Hidden` | 非表示を維持 |
| `Hidden` | `SegmentChanged { selected, total }` | `0 < clamped < 5` | `Compact { index: clamped, tab: Standard }` | 標準タブを 5 行で表示 |
| `Hidden` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded { index: clamped, tab: Standard }` | 標準タブを 8 行で表示 |
| `Hidden` | `PollRefreshed` | `!navigating` | `Hidden` | 非表示を維持 |
| `Compact { index: i, tab }` | `CursorStep { delta, total }` | `total == 0` | `Compact { index: 0, tab }` | `0` に丸める（射影 `visible == false`） |
| `Compact { index: i, tab }` | `CursorStep { delta, total }` | `total > 0`, `next < 5` | `Compact { index: next, tab }` | 同一タブのまま 5 行で移動 |
| `Compact { index: i, tab }` | `CursorStep { delta, total }` | `total > 0`, `next >= 5` | `Expanded { index: next, tab }` | 同一タブのまま 8 行へその場で展開 |
| `Compact { index: i, tab }` | `PageStep { dir, total }` | `total <= 5` | `Compact { index: 0, tab }` | 1 ページのみのため先頭へ |
| `Compact { index: i, tab }` | `PageStep { Next, total }` | `total > 5` | `Expanded { index: 5, tab }` | 最初の未表示候補（6 件目）へ展開 |
| `Compact { index: i, tab }` | `PageStep { Prev, total }` | `total > 5` | `Expanded { index: ((total - 1) / 8) * 8, tab }` | 最終 8 行ページの先頭へ展開 |
| `Compact { index: _, tab }` | `TabStep { delta, available }` | `available.len() > 1` | `Compact { index: 0, tab: next_tab }` | タブを循環切替し先頭候補を選択（`Compact` 維持） |
| `Compact { index: _, tab }` | `SelectTab { tab_index, available }` | `tab_index < available.len()` | `Compact { index: 0, tab: available[tab_index] }` | 指定タブへ切替し先頭候補を選択（同一タブなら選択維持） |
| `Compact { index: _, .. }` | `SegmentChanged { selected, total }` | `clamped < 5` | `Compact { index: clamped, tab: Standard }` | 新文節を標準タブ・5 行で表示 |
| `Compact { index: _, .. }` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded { index: clamped, tab: Standard }` | 新文節を標準タブ・8 行で表示 |
| `Compact { index: i, tab }` | `PollRefreshed { total, tab_still_available }` | `!navigating` | `Compact { index: clamped.min(4), tab: if tab_still_available { tab } else { Standard } }` | タブ存続なら維持、消滅なら標準へフォールバック |
| `Expanded { index: i, tab }` | `CursorStep { delta, total }` | `total > 0` | `Expanded { index: next, tab }` | 同一タブ・8 行を維持（0..4 へ戻っても縮小しない） |
| `Expanded { index: i, tab }` | `PageStep { Next / Prev, total }` | `total > 0` | `Expanded { index: (next_page * 8).min(total - 1), tab }` | 同一タブ内で 8 行単位のページ送り |
| `Expanded { index: _, tab }` | `TabStep { delta, available }` | `available.len() > 1` | `Expanded { index: 0, tab: next_tab }` | タブを循環切替し先頭候補を選択（`Expanded` 維持、高さの跳ね戻りを防止） |
| `Expanded { index: _, tab }` | `SelectTab { tab_index, available }` | `tab_index < available.len()` | `Expanded { index: 0, tab: available[tab_index] }` | 指定タブへ切替し先頭候補を選択（同一タブなら選択維持） |
| `Expanded { index: _, .. }` | `SegmentChanged { selected, total }` | `clamped < 5` | `Compact { index: clamped, tab: Standard }` | 文節切替・伸縮・変形では新一覧を標準タブ・5 行へ戻す |
| `Expanded { index: _, .. }` | `SegmentChanged { selected, total }` | `clamped >= 5` | `Expanded { index: clamped, tab: Standard }` | 新文節を標準タブ・8 行で表示 |
| `Expanded { index: i, tab }` | `PollRefreshed { total, tab_still_available }` | `!navigating` | `Expanded { index: clamped, tab: if tab_still_available { tab } else { Standard } }` | タブ存続なら維持、消滅なら標準へフォールバック |
| Any | `LatePollWhileNavigating` | `conv.navigating == true` | Unchanged | 遅着リランクを無視し、現在のカーソル・タブ・一覧を保つ |
| `Hidden` | `SelectDigit { page_index, total }` | — | `Exit` → 新編集 | 現変換を確定し、数字文字で新しい編集を開始 |
| `Compact` / `Expanded` | `SelectDigit { page_index, total }` | `index_for_page_row == Some(tab_idx)` | `Exit` → `Idle` | `raw_indices[tab_idx]` を明示的に確定 |
| `Compact` / `Expanded` | `SelectDigit { page_index, total }` | `index_for_page_row == None` | Unchanged | `handled: true` で現在の変換表示を返す |
| `Hidden` | `PointerClick` / `TabClick` | — | `Hidden` | 棄却（`handled: false`） |
| `Compact` / `Expanded` | `PointerClick { page_index, candidate_id, total }` | `candidate_id == Some(view_id)` かつ `index_for_page_row == Some(tab_idx)` | `Exit` → `Idle` | `raw_indices[tab_idx]` を明示的に確定（不一致は `handled: false`） |
| `Compact` / `Expanded` | `TabClick { tab_index, candidate_id }` | `candidate_id == Some(view_id)` かつ `tab_index < available.len()` | `Compact/Expanded` | `SelectTab` を適用して `view_id` を更新（不一致は `handled: false`） |
| Any | `Exit` | — | `[*]`: `ConvertingState` 破棄 | `CandidateCursor` と `view_id` を破棄し、OS キャッシュからの遅着クリックを全て無効化 |

## Invariants

1. **I1（非表示整合）**: `Hidden` なら常に `selected() == 0`、`is_visible() == false`、`page_size() == 0`、`tab() == CandidateTab::Standard`、射影 `LookupView.candidate_id == None`、`LookupView.tabs.is_empty()`。
2. **I2（コンパクト範囲）**: `Compact { index, .. }` なら常に `index < COMPACT_PAGE_SIZE (5)` かつ `page_size() == 5`。
3. **I3（単調展開）**: `Expanded { .. }` なら常に `page_size() == EXPANDED_PAGE_SIZE (8)` であり、同一候補一覧内の `CursorStep`・`PageStep`・`TabStep`・`SelectTab`・`PollRefreshed` が `Expanded` を `Compact` や `Hidden` に縮小することはない。
4. **I4（空一覧・範囲安全）**: アクティブタブの候補数 `total > 0` のときは常に `selected() < total`。`total == 0` のときは `selected() == 0` で射影 `LookupView.visible == false`。
5. **I5（非表示時タブ標準）**: `CursorState::Hidden` はタブペイロードを持たず、非表示中にフィルタ済みタブへ滞留する状態は型レベルで表現不能。
6. **I6（有効タブ整合・元インデックス保存）**: `build_candidate_tabs` の先頭は必ず `Standard` であり、追加タブ（`SingleKanji`, `Symbol`）は `0 < raw_indices.len() < raw.len()` を満たすときのみ出現する。確定・履歴削除・文節操作はすべて `raw_indices[tab_idx]` 経由で元スナップショットの正確な候補を参照する。

## Alive at each edge

| Transition | Still running | Owner | Ended by | If it finishes late |
|---|---|---|---|---|
| `Converting` 開始（デモ/非同期リランク時 `detail == "reranking_pending"`) | OS タイマー（15 ms poll） | `IbusBridge` + OS フロントエンド | 完了 poll、または `CursorStep`/`PageStep`/`TabStep`/`SelectTab`/`SegmentChanged`（`navigating = true`）、または `Exit` | `navigating == true` なら無視。`Exit` 後なら `Converting` でないため無操作 |
| 表示中の OS 候補ポップアップ | OS 側描画キャッシュ（Linux `displayed_lookups` + `auxiliary_text` / macOS `KaeruCandidateWindow` / Windows `PopupState`） | 各 OS フロントエンド | 次回の `IbusAction` 更新・非表示 | 古い一覧への行クリック・タブクリックは `candidate_id != Some(view_id)` で必ず棄却される |

## Guards

| Bad state | Prevented by | Level (1–5) |
|---|---|---|
| `Hidden` なのに非ゼロ `selected` や非標準タブを持つ、`Compact` なのに `index >= 5` になる、`page_size` と `lookup_visible` が食い違う | `CandidateCursor` の非公開 `enum CursorState { Hidden, Compact { index, tab }, Expanded { index, tab } }` による代数的表現（`Hidden` にペイロードなし） | 1 |
| `PageStep` に `delta == 0` が渡る | `enum PageDirection { Next, Prev }` で `0` を表現不能化 | 1 |
| 任意の状態 × イベント × タブ集合 × 候補数での不変条件 I1–I6 違反 | `src/ibus/lookup_fsm.rs` の網羅テスト（全状態 × 全イベント × `{0, 1, 3, 5, 6, 8, 9, 20}` × タブ構成） | 2 |
| 5 行コンパクト表示中の `6`〜`8` キーが OS に漏れる、またはタブ切替後の数字確定・クリック確定が元インデックスとズレる | `src/ibus/tests.rs` の統合テスト（`Left`/`Right`・`Tab`・`TabSelected` クリック後の確定、および stale `candidate_id` 棄却を検証） | 3 |
| 複数文節変換で `Left`/`Right` がタブ切替に奪われて文節移動できなくなる | `ConvertingSegmentFocus` が `seg_len > 1` を最優先し、単一文節（`seg_len <= 1`）のみタブ切替へ委譲する統合テスト（`src/ibus/tests.rs` + `tests/test_ibus_e2e.py` シナリオ 8） | 3 |
| Linux IBus でポップアップ閉鎖後に補助テキスト（タブ表示）が残る | `apply_action_to_engine` が非表示・ターゲット失効時に必ず `ibus_engine_hide_auxiliary_text` を呼ぶ＋`format_ibus_tab_aux` 単体テスト（`src/ibus/linux_ffi.rs`） | 2 |

## Unknown

- Linux の各デスクトップ IBus パネル（GNOME Shell / KDE Kimpanel / `ibus-ui-gtk3`）での `page_size` 5→8 変化、`auxiliary_text` タブ表示、縦表示・アンダーライン描画の見た目はコンポジタ実装に依存するため、実機目視確認までは **unverified**。
- macOS (`KaeruCandidateWindow.swift`) および Windows 11 (`popup.rs`) の下部セグメントタブバー描画・クリック応答・ライト/ダーク配色は実機目視確認までは **unverified**。

## Why this shape

`LookupView` に後方互換なオプショナルフィールド（`tabs`, `active_tab`）と `StdioCommand::TabSelected` だけを追加し、カテゴリ分類（`build_candidate_tabs`）とタブ状態（`CandidateCursor`）を Rust コアに閉じ込めることで、全 3 OS が同一のフィルタ結果・元インデックス確定・キー操作（単一文節の `←`/`→`、`Tab`/`Shift+Tab`、クリック）を共有できる。macOS / Windows は自前ポップアップ下部に macOS Sequoia 準拠のセグメントタブバーを描画し、カスタムタブ枠を描画できない Linux IBus でも `auxiliary_text` により同一の操作性を保てる。

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | 全 3 OS フロントエンドは `LookupView.page_size` を動的に参照しており、`tabs` / `active_tab` も空のとき省略される後方互換な射影として追加できる | architecture | `src/ibus/protocol.rs`, `src/ibus/linux_ffi.rs`, `platforms/macos/KaeruIME/KaeruCandidateWindow.swift`, `platforms/windows/kaeru-tsf/src/popup.rs` | いずれかの OS フロントエンドが固定レイアウトを必要とするとき |
| G2 | 5 行コンパクト→8 行展開と `標準 / 単漢字 / 記号` タブを組み合わせることで、通常の変換では日常語彙をスッキリ見せつつ、絵文字や単漢字へ 1 操作（クリック・`←`/`→`・`Tab`）で直接アクセスできる | requirement | `docs/architecture/overview.md`（Candidate ranking） | 部首辞書や人名辞書が追加され、タブ集合を拡張するとき |
| G3 | Linux Wayland ではデスクトップコンポジタが IBus 候補枠を所有するため、ネイティブ枠を置き換えず `IBUS_ORIENTATION_VERTICAL` と `ibus_engine_update_auxiliary_text` を使うのが唯一安全な経路である | platform limit | Wayland `input-method-v2` / GNOME Shell `ibusCandidatePopup.js` | Wayland で外部 IME ポップアップの安全な配置プロトコルが標準化されたとき |
