//! Progressive candidate lookup presentation & category-tab FSM for `ConvertingState`.
//!
//! State model: `docs/models/converting-lookup.md`.
//!
//! Models popup visibility, progressive height (`Compact(5)` -> `Expanded(8)`),
//! active category tab (`Standard` | `SingleKanji` | `Symbol`), and tab-local
//! selected index as a single sealed algebraic state (`Hidden | Compact | Expanded`)
//! so illegal combinations (e.g. `Hidden` with a non-zero cursor or filtered tab,
//! or `Compact` with `index >= COMPACT_PAGE_SIZE`) are unrepresentable at compile time.

use super::protocol::PAGE_SIZE;

/// Initial compact lookup height (shows everyday Japanese candidates cleanly before unfolding).
pub(crate) const COMPACT_PAGE_SIZE: usize = 5;
/// Full expanded lookup height (unfolded in-place once the user steps past row 5 or pages).
pub(crate) const EXPANDED_PAGE_SIZE: usize = PAGE_SIZE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum CandidateTab {
    #[default]
    Standard,
    SingleKanji,
    Symbol,
}

impl CandidateTab {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            CandidateTab::Standard => "標準",
            CandidateTab::SingleKanji => "単漢字",
            CandidateTab::Symbol => "記号",
        }
    }
}

/// A single category tab slice mapping tab-local candidate rows back to their exact
/// indices in the underlying `ConvertingState` snapshot candidate list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabSlice {
    pub(crate) tab: CandidateTab,
    pub(crate) raw_indices: Vec<usize>,
}

#[inline]
fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2FFFF}'
    )
}

#[inline]
fn is_single_kanji_candidate(text: &str, source: &str) -> bool {
    if source == "tankanji" {
        return true;
    }
    let mut chars = text.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if is_cjk_ideograph(ch))
}

#[inline]
fn is_symbol_or_emoji_candidate(text: &str, source: &str) -> bool {
    if source == "symbol" {
        return true;
    }
    if text.is_empty() || text.chars().all(char::is_whitespace) {
        return false;
    }
    !text.chars().any(|ch| {
        is_cjk_ideograph(ch)
            || matches!(
                ch,
                'ぁ'..='ゖ'
                    | 'ァ'..='ヺ'
                    | 'ｦ'..='ﾟ'
                    | 'ー'
                    | '0'..='9'
                    | '０'..='９'
                    | 'A'..='Z'
                    | 'a'..='z'
                    | 'Ａ'..='Ｚ'
                    | 'ａ'..='ｚ'
            )
    })
}

/// Partitions raw `(text, source)` candidates into available category tabs in exact 11-layer order.
///
/// Always puts `Standard` (`標準`) first when `raw` is non-empty, followed by `SingleKanji` (`単漢字`)
/// and `Symbol` (`記号`) whenever each contains at least one candidate and strictly filters the
/// full list (`0 < len < raw.len()`).
pub(crate) fn build_candidate_tabs<'a, I>(raw: I) -> Vec<TabSlice>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut standard = Vec::new();
    let mut single_kanji = Vec::new();
    let mut symbols = Vec::new();
    for (idx, (text, source)) in raw.into_iter().enumerate() {
        standard.push(idx);
        if is_single_kanji_candidate(text, source) {
            single_kanji.push(idx);
        }
        if is_symbol_or_emoji_candidate(text, source) {
            symbols.push(idx);
        }
    }
    let total = standard.len();
    if total == 0 {
        return Vec::new();
    }
    let mut tabs = vec![TabSlice {
        tab: CandidateTab::Standard,
        raw_indices: standard,
    }];
    if !single_kanji.is_empty() && single_kanji.len() < total {
        tabs.push(TabSlice {
            tab: CandidateTab::SingleKanji,
            raw_indices: single_kanji,
        });
    }
    if !symbols.is_empty() && symbols.len() < total {
        tabs.push(TabSlice {
            tab: CandidateTab::Symbol,
            raw_indices: symbols,
        });
    }
    tabs
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LookupPresentation {
    Hidden,
    Compact,
    Expanded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageDirection {
    Next,
    Prev,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LookupEvent<'a> {
    CursorStep {
        delta: isize,
        total: usize,
    },
    PageStep {
        dir: PageDirection,
        total: usize,
    },
    TabStep {
        delta: isize,
        available: &'a [CandidateTab],
    },
    SelectTab {
        tab_index: usize,
        available: &'a [CandidateTab],
    },
    SegmentChanged {
        selected: usize,
        total: usize,
    },
    PollRefreshed {
        total: usize,
        tab_still_available: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorState {
    Hidden,
    Compact { index: usize, tab: CandidateTab },
    Expanded { index: usize, tab: CandidateTab },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CandidateCursor {
    state: CursorState,
}

impl CandidateCursor {
    pub(crate) fn hidden() -> Self {
        Self {
            state: CursorState::Hidden,
        }
    }

    pub(crate) fn visible(initial_selected: usize, total: usize) -> Self {
        let clamped = clamp_index(initial_selected, total);
        Self {
            state: visible_state_for(clamped, CandidateTab::Standard),
        }
    }

    pub(crate) fn step(&mut self, event: LookupEvent<'_>) {
        self.state = match (self.state, event) {
            // CursorStep: Hidden/Compact unfold to Expanded once selection reaches >= 5;
            // Expanded never shrinks back to Compact within the same candidate list.
            (CursorState::Hidden, LookupEvent::CursorStep { total: 0, .. }) => CursorState::Hidden,
            (CursorState::Hidden, LookupEvent::CursorStep { delta, total }) => {
                let next = delta.rem_euclid(total as isize) as usize;
                visible_state_for(next, CandidateTab::Standard)
            }
            (CursorState::Compact { tab, .. }, LookupEvent::CursorStep { total: 0, .. }) => {
                CursorState::Compact { index: 0, tab }
            }
            (CursorState::Compact { index: cur, tab }, LookupEvent::CursorStep { delta, total }) => {
                let base = clamp_index(cur, total) as isize;
                let next = (base + delta).rem_euclid(total as isize) as usize;
                visible_state_for(next, tab)
            }
            (CursorState::Expanded { tab, .. }, LookupEvent::CursorStep { total: 0, .. }) => {
                CursorState::Expanded { index: 0, tab }
            }
            (
                CursorState::Expanded { index: cur, tab },
                LookupEvent::CursorStep { delta, total },
            ) => {
                let base = clamp_index(cur, total) as isize;
                let next = (base + delta).rem_euclid(total as isize) as usize;
                CursorState::Expanded { index: next, tab }
            }

            // PageStep: from Hidden/Compact with total > 5, Next unfolds directly to row 5
            // (first unseen candidate, zero skipped) and Prev jumps to start of last 8-row page.
            (CursorState::Hidden, LookupEvent::PageStep { total: 0, .. }) => CursorState::Hidden,
            (CursorState::Compact { tab, .. }, LookupEvent::PageStep { total: 0, .. }) => {
                CursorState::Compact { index: 0, tab }
            }
            (CursorState::Expanded { tab, .. }, LookupEvent::PageStep { total: 0, .. }) => {
                CursorState::Expanded { index: 0, tab }
            }
            (CursorState::Hidden, LookupEvent::PageStep { dir, total }) => {
                page_step_from_compact(dir, total, CandidateTab::Standard)
            }
            (CursorState::Compact { tab, .. }, LookupEvent::PageStep { dir, total }) => {
                page_step_from_compact(dir, total, tab)
            }
            (CursorState::Expanded { index: cur, tab }, LookupEvent::PageStep { dir, total }) => {
                let clamped = clamp_index(cur, total);
                let total_pages = total.div_ceil(EXPANDED_PAGE_SIZE).max(1) as isize;
                let cur_page = (clamped / EXPANDED_PAGE_SIZE) as isize;
                let delta = match dir {
                    PageDirection::Next => 1,
                    PageDirection::Prev => -1,
                };
                let next_page = (cur_page + delta).rem_euclid(total_pages) as usize;
                let next = (next_page * EXPANDED_PAGE_SIZE).min(total - 1);
                CursorState::Expanded { index: next, tab }
            }

            // TabStep: cycles active category tab while keeping current presentation (Compact/Expanded)
            // and resetting cursor to 0 in the new tab. Hidden is a strict no-op (I5).
            (CursorState::Hidden, LookupEvent::TabStep { .. }) => CursorState::Hidden,
            (CursorState::Compact { index, tab }, LookupEvent::TabStep { delta, available }) => {
                if available.len() <= 1 {
                    CursorState::Compact { index, tab }
                } else {
                    let next_tab = step_tab(tab, delta, available);
                    CursorState::Compact {
                        index: if next_tab == tab { index } else { 0 },
                        tab: next_tab,
                    }
                }
            }
            (CursorState::Expanded { index, tab }, LookupEvent::TabStep { delta, available }) => {
                if available.len() <= 1 {
                    CursorState::Expanded { index, tab }
                } else {
                    let next_tab = step_tab(tab, delta, available);
                    CursorState::Expanded {
                        index: if next_tab == tab { index } else { 0 },
                        tab: next_tab,
                    }
                }
            }

            // SelectTab: switches directly to a clicked tab while keeping presentation (I3).
            (CursorState::Hidden, LookupEvent::SelectTab { .. }) => CursorState::Hidden,
            (
                CursorState::Compact { index, tab },
                LookupEvent::SelectTab {
                    tab_index,
                    available,
                },
            ) => match available.get(tab_index).copied() {
                Some(next_tab) => CursorState::Compact {
                    index: if next_tab == tab { index } else { 0 },
                    tab: next_tab,
                },
                None => CursorState::Compact { index, tab },
            },
            (
                CursorState::Expanded { index, tab },
                LookupEvent::SelectTab {
                    tab_index,
                    available,
                },
            ) => match available.get(tab_index).copied() {
                Some(next_tab) => CursorState::Expanded {
                    index: if next_tab == tab { index } else { 0 },
                    tab: next_tab,
                },
                None => CursorState::Expanded { index, tab },
            },

            // SegmentChanged: always resets active tab to Standard; keeps Hidden when popup was
            // Hidden and new segment starts at 0; otherwise resets to Compact (< 5) or Expanded (>= 5).
            (CursorState::Hidden, LookupEvent::SegmentChanged { selected, total }) => {
                let clamped = clamp_index(selected, total);
                if clamped == 0 {
                    CursorState::Hidden
                } else {
                    visible_state_for(clamped, CandidateTab::Standard)
                }
            }
            (
                CursorState::Compact { .. } | CursorState::Expanded { .. },
                LookupEvent::SegmentChanged { selected, total },
            ) => {
                let clamped = clamp_index(selected, total);
                visible_state_for(clamped, CandidateTab::Standard)
            }

            // PollRefreshed: preserves presentation state, keeps tab if still available else falls
            // back to Standard, and clamps index into new active-tab total.
            (CursorState::Hidden, LookupEvent::PollRefreshed { .. }) => CursorState::Hidden,
            (
                CursorState::Compact { index: cur, tab },
                LookupEvent::PollRefreshed {
                    total,
                    tab_still_available,
                },
            ) => {
                let next_tab = if tab_still_available {
                    tab
                } else {
                    CandidateTab::Standard
                };
                CursorState::Compact {
                    index: clamp_index(cur, total).min(COMPACT_PAGE_SIZE - 1),
                    tab: next_tab,
                }
            }
            (
                CursorState::Expanded { index: cur, tab },
                LookupEvent::PollRefreshed {
                    total,
                    tab_still_available,
                },
            ) => {
                let next_tab = if tab_still_available {
                    tab
                } else {
                    CandidateTab::Standard
                };
                CursorState::Expanded {
                    index: clamp_index(cur, total),
                    tab: next_tab,
                }
            }
        };
    }

    pub(crate) fn selected(&self) -> usize {
        match self.state {
            CursorState::Hidden => 0,
            CursorState::Compact { index, .. } | CursorState::Expanded { index, .. } => index,
        }
    }

    pub(crate) fn tab(&self) -> CandidateTab {
        match self.state {
            CursorState::Hidden => CandidateTab::Standard,
            CursorState::Compact { tab, .. } | CursorState::Expanded { tab, .. } => tab,
        }
    }

    #[cfg(test)]
    pub(crate) fn presentation(&self) -> LookupPresentation {
        match self.state {
            CursorState::Hidden => LookupPresentation::Hidden,
            CursorState::Compact { .. } => LookupPresentation::Compact,
            CursorState::Expanded { .. } => LookupPresentation::Expanded,
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        !matches!(self.state, CursorState::Hidden)
    }

    pub(crate) fn page_size(&self) -> usize {
        match self.state {
            CursorState::Hidden => 0,
            CursorState::Compact { .. } => COMPACT_PAGE_SIZE,
            CursorState::Expanded { .. } => EXPANDED_PAGE_SIZE,
        }
    }

    /// Maps a 0-based row within the currently visible page to a tab-local candidate index.
    /// Returns `None` when `Hidden`, `total == 0`, `page_index >= page_size()`, or past `total`.
    pub(crate) fn index_for_page_row(&self, page_index: usize, total: usize) -> Option<usize> {
        if total == 0 {
            return None;
        }
        let ps = self.page_size();
        if ps == 0 || page_index >= ps {
            return None;
        }
        let cur = self.selected().min(total - 1);
        let idx = (cur / ps) * ps + page_index;
        (idx < total).then_some(idx)
    }
}

#[inline]
fn clamp_index(idx: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        idx.min(total - 1)
    }
}

#[inline]
fn visible_state_for(idx: usize, tab: CandidateTab) -> CursorState {
    if idx < COMPACT_PAGE_SIZE {
        CursorState::Compact { index: idx, tab }
    } else {
        CursorState::Expanded { index: idx, tab }
    }
}

#[inline]
fn page_step_from_compact(dir: PageDirection, total: usize, tab: CandidateTab) -> CursorState {
    if total <= COMPACT_PAGE_SIZE {
        CursorState::Compact { index: 0, tab }
    } else {
        match dir {
            PageDirection::Next => CursorState::Expanded {
                index: COMPACT_PAGE_SIZE,
                tab,
            },
            PageDirection::Prev => {
                let last_page_start = ((total - 1) / EXPANDED_PAGE_SIZE) * EXPANDED_PAGE_SIZE;
                CursorState::Expanded {
                    index: last_page_start,
                    tab,
                }
            }
        }
    }
}

#[inline]
fn step_tab(cur: CandidateTab, delta: isize, available: &[CandidateTab]) -> CandidateTab {
    let pos = available.iter().position(|&t| t == cur).unwrap_or(0) as isize;
    let next = (pos + delta).rem_euclid(available.len() as isize) as usize;
    available[next]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_invariants(cursor: CandidateCursor, total: usize, available: &[CandidateTab]) {
        match cursor.presentation() {
            LookupPresentation::Hidden => {
                assert_eq!(cursor.selected(), 0, "I1: Hidden must have selected == 0");
                assert!(!cursor.is_visible(), "I1: Hidden must not be visible");
                assert_eq!(cursor.page_size(), 0, "I1: Hidden must have page_size == 0");
                assert_eq!(
                    cursor.tab(),
                    CandidateTab::Standard,
                    "I5: Hidden must always be on Standard tab"
                );
            }
            LookupPresentation::Compact => {
                assert!(
                    cursor.selected() < COMPACT_PAGE_SIZE,
                    "I2: Compact selected {} must be < {}",
                    cursor.selected(),
                    COMPACT_PAGE_SIZE
                );
                assert!(cursor.is_visible(), "I2: Compact must be visible");
                assert_eq!(cursor.page_size(), COMPACT_PAGE_SIZE);
                if !available.is_empty() {
                    assert!(available.contains(&cursor.tab()), "I6: active tab must be valid");
                }
            }
            LookupPresentation::Expanded => {
                assert!(cursor.is_visible(), "I3: Expanded must be visible");
                assert_eq!(cursor.page_size(), EXPANDED_PAGE_SIZE);
                if !available.is_empty() {
                    assert!(available.contains(&cursor.tab()), "I6: active tab must be valid");
                }
            }
        }
        if total > 0 {
            assert!(
                cursor.selected() < total,
                "I4: selected {} must be < total {}",
                cursor.selected(),
                total
            );
        } else {
            assert_eq!(cursor.selected(), 0, "I4: total == 0 must clamp selected to 0");
            assert_eq!(cursor.index_for_page_row(0, 0), None);
        }
    }

    #[test]
    fn exhaustive_state_event_invariants() {
        let totals = [0usize, 1, 3, 5, 6, 8, 9, 20];
        let deltas = [-9isize, -1, 0, 1, 5, 8];
        let tab_sets: [&[CandidateTab]; 3] = [
            &[CandidateTab::Standard],
            &[CandidateTab::Standard, CandidateTab::Symbol],
            &[
                CandidateTab::Standard,
                CandidateTab::SingleKanji,
                CandidateTab::Symbol,
            ],
        ];

        for &total in &totals {
            for &available in &tab_sets {
                let mut seeds = vec![CandidateCursor::hidden(), CandidateCursor::visible(0, total)];
                if total > 4 {
                    seeds.push(CandidateCursor::visible(4, total));
                }
                if total > 5 {
                    seeds.push(CandidateCursor::visible(5, total));
                }
                if total > 1 {
                    seeds.push(CandidateCursor::visible(total - 1, total));
                }
                // Also seed non-Standard tabs (Compact and Expanded) whenever present in `available`.
                for (tab_idx, _) in available.iter().enumerate().skip(1) {
                    let mut c_compact = CandidateCursor::visible(0, total);
                    c_compact.step(LookupEvent::SelectTab {
                        tab_index: tab_idx,
                        available,
                    });
                    seeds.push(c_compact);
                    if total > 5 {
                        let mut c_exp = CandidateCursor::visible(5, total);
                        c_exp.step(LookupEvent::SelectTab {
                            tab_index: tab_idx,
                            available,
                        });
                        seeds.push(c_exp);
                    }
                }

                for seed in seeds {
                    assert_invariants(seed, total, available);

                    for &delta in &deltas {
                        let mut c = seed;
                        let was_expanded = c.presentation() == LookupPresentation::Expanded;
                        c.step(LookupEvent::CursorStep { delta, total });
                        assert_invariants(c, total, available);
                        if was_expanded {
                            assert_eq!(
                                c.presentation(),
                                LookupPresentation::Expanded,
                                "I3: Expanded must never shrink on CursorStep"
                            );
                        }

                        let mut t = seed;
                        let was_exp_t = t.presentation() == LookupPresentation::Expanded;
                        t.step(LookupEvent::TabStep { delta, available });
                        assert_invariants(t, total, available);
                        if was_exp_t {
                            assert_eq!(
                                t.presentation(),
                                LookupPresentation::Expanded,
                                "I3: Expanded must never shrink on TabStep"
                            );
                        }
                    }

                    for tab_index in 0..=available.len() {
                        let mut c = seed;
                        let was_expanded = c.presentation() == LookupPresentation::Expanded;
                        c.step(LookupEvent::SelectTab {
                            tab_index,
                            available,
                        });
                        assert_invariants(c, total, available);
                        if was_expanded {
                            assert_eq!(
                                c.presentation(),
                                LookupPresentation::Expanded,
                                "I3: Expanded must never shrink on SelectTab"
                            );
                        }
                    }

                    for dir in [PageDirection::Next, PageDirection::Prev] {
                        let mut c = seed;
                        let was_expanded = c.presentation() == LookupPresentation::Expanded;
                        c.step(LookupEvent::PageStep { dir, total });
                        assert_invariants(c, total, available);
                        if was_expanded {
                            assert_eq!(
                                c.presentation(),
                                LookupPresentation::Expanded,
                                "I3: Expanded must never shrink on PageStep"
                            );
                        }
                    }

                    for &new_total in &totals {
                        for &sel in &[0usize, 2, 4, 5, 9] {
                            let mut c = seed;
                            c.step(LookupEvent::SegmentChanged {
                                selected: sel,
                                total: new_total,
                            });
                            assert_invariants(c, new_total, available);
                            assert_eq!(
                                c.tab(),
                                CandidateTab::Standard,
                                "SegmentChanged must reset active tab to Standard"
                            );
                        }
                        for tab_still_available in [true, false] {
                            let mut c = seed;
                            let prev_pres = c.presentation();
                            c.step(LookupEvent::PollRefreshed {
                                total: new_total,
                                tab_still_available,
                            });
                            assert_invariants(c, new_total, available);
                            assert_eq!(
                                c.presentation(),
                                prev_pres,
                                "PollRefreshed must preserve presentation"
                            );
                            if !tab_still_available {
                                assert_eq!(c.tab(), CandidateTab::Standard);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn progressive_unfold_5_to_8_monotonic_and_zero_skip() {
        let total = 20;
        let mut c = CandidateCursor::hidden();
        assert!(!c.is_visible());

        c.step(LookupEvent::CursorStep { delta: 1, total });
        assert_eq!(c.presentation(), LookupPresentation::Compact);
        assert_eq!(c.selected(), 1);
        assert_eq!(c.page_size(), 5);
        assert_eq!(c.index_for_page_row(4, total), Some(4));
        assert_eq!(c.index_for_page_row(5, total), None);
        assert_eq!(c.index_for_page_row(7, total), None);

        for expected in 2..=4 {
            c.step(LookupEvent::CursorStep { delta: 1, total });
            assert_eq!(c.presentation(), LookupPresentation::Compact);
            assert_eq!(c.selected(), expected);
        }

        c.step(LookupEvent::CursorStep { delta: 1, total });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 5);
        assert_eq!(c.page_size(), 8);
        assert_eq!(c.index_for_page_row(5, total), Some(5));
        assert_eq!(c.index_for_page_row(7, total), Some(7));

        c.step(LookupEvent::CursorStep { delta: -1, total });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 4);
        assert_eq!(c.page_size(), 8);
    }

    #[test]
    fn tab_classification_and_cycling_preserve_raw_indices_and_presentation() {
        let raw = [
            ("顔", "neural_beam"),
            ("かお", "literal"),
            ("カオ", "literal"),
            ("薫", "lexicon_homophone"),
            ("貌", "tankanji"),
            ("😀", "symbol"),
            ("😃", "symbol"),
        ];
        let tabs = build_candidate_tabs(raw.iter().copied());
        let labels: Vec<&str> = tabs.iter().map(|t| t.tab.label()).collect();
        assert_eq!(labels, vec!["標準", "単漢字", "記号"]);
        assert_eq!(tabs[0].raw_indices, vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(tabs[1].raw_indices, vec![0, 3, 4]);
        assert_eq!(tabs[2].raw_indices, vec![5, 6]);

        let avail: Vec<CandidateTab> = tabs.iter().map(|t| t.tab).collect();
        let mut c = CandidateCursor::visible(6, 7); // Expanded on Standard
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        c.step(LookupEvent::TabStep {
            delta: 1,
            available: &avail,
        });
        assert_eq!(c.tab(), CandidateTab::SingleKanji);
        assert_eq!(c.selected(), 0);
        assert_eq!(c.presentation(), LookupPresentation::Expanded);

        c.step(LookupEvent::TabStep {
            delta: 1,
            available: &avail,
        });
        assert_eq!(c.tab(), CandidateTab::Symbol);
        assert_eq!(c.selected(), 0);
        assert_eq!(tabs[2].raw_indices[c.selected()], 5);

        // Selecting a multi-char sentence hides SingleKanji & Symbol automatically.
        let phrase = [
            ("顔を洗う", "neural_beam"),
            ("かおをあらう", "literal"),
            ("カオヲアラウ", "literal"),
        ];
        let phrase_tabs = build_candidate_tabs(phrase.iter().copied());
        assert_eq!(phrase_tabs.len(), 1);
        assert_eq!(phrase_tabs[0].tab, CandidateTab::Standard);
    }

    #[test]
    fn page_down_from_compact_lands_on_row_5_without_skipping() {
        let mut c = CandidateCursor::visible(0, 20);
        assert_eq!(c.presentation(), LookupPresentation::Compact);
        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 5);
        assert_eq!(c.page_size(), 8);

        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.selected(), 8);

        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.selected(), 16);

        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.selected(), 0);
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
    }

    #[test]
    fn segment_change_resets_expanded_to_compact_when_selected_below_5() {
        let mut c = CandidateCursor::visible(6, 12);
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        c.step(LookupEvent::SegmentChanged {
            selected: 0,
            total: 10,
        });
        assert_eq!(c.presentation(), LookupPresentation::Compact);
        assert_eq!(c.selected(), 0);
        assert_eq!(c.tab(), CandidateTab::Standard);

        let mut hidden = CandidateCursor::hidden();
        hidden.step(LookupEvent::SegmentChanged {
            selected: 0,
            total: 10,
        });
        assert_eq!(hidden.presentation(), LookupPresentation::Hidden);
    }
}
