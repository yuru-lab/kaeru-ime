//! Progressive candidate lookup presentation FSM for `ConvertingState`.
//!
//! State model: `docs/models/converting-lookup.md`.
//!
//! Models the popup presentation and selected candidate index as a single sealed
//! algebraic state (`Hidden | Compact(usize) | Expanded(usize)`) so illegal
//! combinations (e.g. `Hidden` with a non-zero cursor or `Compact` with
//! `selected >= COMPACT_PAGE_SIZE`) are unrepresentable at compile time.

use super::protocol::PAGE_SIZE;

/// Initial compact lookup height (shows everyday Japanese candidates cleanly before unfolding).
pub(crate) const COMPACT_PAGE_SIZE: usize = 5;
/// Full expanded lookup height (unfolded in-place once the user steps past row 5 or pages).
pub(crate) const EXPANDED_PAGE_SIZE: usize = PAGE_SIZE;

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
pub(crate) enum LookupEvent {
    CursorStep { delta: isize, total: usize },
    PageStep { dir: PageDirection, total: usize },
    SegmentChanged { selected: usize, total: usize },
    PollRefreshed { total: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorState {
    Hidden,
    Compact(usize),
    Expanded(usize),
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
            state: visible_state_for(clamped),
        }
    }

    pub(crate) fn step(&mut self, event: LookupEvent) {
        self.state = match (self.state, event) {
            // CursorStep: Hidden/Compact unfold to Expanded once selection reaches >= 5;
            // Expanded never shrinks back to Compact within the same candidate list.
            (CursorState::Hidden, LookupEvent::CursorStep { total: 0, .. }) => CursorState::Hidden,
            (CursorState::Hidden, LookupEvent::CursorStep { delta, total }) => {
                let next = delta.rem_euclid(total as isize) as usize;
                visible_state_for(next)
            }
            (CursorState::Compact(_), LookupEvent::CursorStep { total: 0, .. }) => {
                CursorState::Compact(0)
            }
            (CursorState::Compact(cur), LookupEvent::CursorStep { delta, total }) => {
                let base = clamp_index(cur, total) as isize;
                let next = (base + delta).rem_euclid(total as isize) as usize;
                visible_state_for(next)
            }
            (CursorState::Expanded(_), LookupEvent::CursorStep { total: 0, .. }) => {
                CursorState::Expanded(0)
            }
            (CursorState::Expanded(cur), LookupEvent::CursorStep { delta, total }) => {
                let base = clamp_index(cur, total) as isize;
                let next = (base + delta).rem_euclid(total as isize) as usize;
                CursorState::Expanded(next)
            }

            // PageStep: from Hidden/Compact with total > 5, Next unfolds directly to row 5
            // (first unseen candidate, zero skipped) and Prev jumps to start of last 8-row page.
            (CursorState::Hidden, LookupEvent::PageStep { total: 0, .. }) => CursorState::Hidden,
            (CursorState::Compact(_), LookupEvent::PageStep { total: 0, .. }) => {
                CursorState::Compact(0)
            }
            (CursorState::Expanded(_), LookupEvent::PageStep { total: 0, .. }) => {
                CursorState::Expanded(0)
            }
            (CursorState::Hidden | CursorState::Compact(_), LookupEvent::PageStep { dir, total }) => {
                if total <= COMPACT_PAGE_SIZE {
                    CursorState::Compact(0)
                } else {
                    match dir {
                        PageDirection::Next => CursorState::Expanded(COMPACT_PAGE_SIZE),
                        PageDirection::Prev => {
                            let last_page_start = ((total - 1) / EXPANDED_PAGE_SIZE) * EXPANDED_PAGE_SIZE;
                            CursorState::Expanded(last_page_start)
                        }
                    }
                }
            }
            (CursorState::Expanded(cur), LookupEvent::PageStep { dir, total }) => {
                let clamped = clamp_index(cur, total);
                let total_pages = total.div_ceil(EXPANDED_PAGE_SIZE).max(1) as isize;
                let cur_page = (clamped / EXPANDED_PAGE_SIZE) as isize;
                let delta = match dir {
                    PageDirection::Next => 1,
                    PageDirection::Prev => -1,
                };
                let next_page = (cur_page + delta).rem_euclid(total_pages) as usize;
                let next = (next_page * EXPANDED_PAGE_SIZE).min(total - 1);
                CursorState::Expanded(next)
            }

            // SegmentChanged: keeps Hidden when popup was Hidden and new segment starts at 0;
            // otherwise resets to Compact (< 5) or Expanded (>= 5) for the new segment's list.
            (CursorState::Hidden, LookupEvent::SegmentChanged { selected, total }) => {
                let clamped = clamp_index(selected, total);
                if clamped == 0 {
                    CursorState::Hidden
                } else {
                    visible_state_for(clamped)
                }
            }
            (
                CursorState::Compact(_) | CursorState::Expanded(_),
                LookupEvent::SegmentChanged { selected, total },
            ) => {
                let clamped = clamp_index(selected, total);
                visible_state_for(clamped)
            }

            // PollRefreshed: preserves presentation state while clamping index into new total.
            (CursorState::Hidden, LookupEvent::PollRefreshed { .. }) => CursorState::Hidden,
            (CursorState::Compact(cur), LookupEvent::PollRefreshed { total }) => {
                CursorState::Compact(clamp_index(cur, total).min(COMPACT_PAGE_SIZE - 1))
            }
            (CursorState::Expanded(cur), LookupEvent::PollRefreshed { total }) => {
                CursorState::Expanded(clamp_index(cur, total))
            }
        };
    }

    pub(crate) fn selected(&self) -> usize {
        match self.state {
            CursorState::Hidden => 0,
            CursorState::Compact(i) | CursorState::Expanded(i) => i,
        }
    }

    #[cfg(test)]
    pub(crate) fn presentation(&self) -> LookupPresentation {
        match self.state {
            CursorState::Hidden => LookupPresentation::Hidden,
            CursorState::Compact(_) => LookupPresentation::Compact,
            CursorState::Expanded(_) => LookupPresentation::Expanded,
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        !matches!(self.state, CursorState::Hidden)
    }

    pub(crate) fn page_size(&self) -> usize {
        match self.state {
            CursorState::Hidden => 0,
            CursorState::Compact(_) => COMPACT_PAGE_SIZE,
            CursorState::Expanded(_) => EXPANDED_PAGE_SIZE,
        }
    }

    /// Maps a 0-based row within the currently visible page to a global candidate index.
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
fn visible_state_for(idx: usize) -> CursorState {
    if idx < COMPACT_PAGE_SIZE {
        CursorState::Compact(idx)
    } else {
        CursorState::Expanded(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_invariants(cursor: CandidateCursor, total: usize) {
        match cursor.presentation() {
            LookupPresentation::Hidden => {
                assert_eq!(cursor.selected(), 0, "I1: Hidden must have selected == 0");
                assert!(!cursor.is_visible(), "I1: Hidden must not be visible");
                assert_eq!(cursor.page_size(), 0, "I1: Hidden must have page_size == 0");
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
            }
            LookupPresentation::Expanded => {
                assert!(cursor.is_visible(), "I3: Expanded must be visible");
                assert_eq!(cursor.page_size(), EXPANDED_PAGE_SIZE);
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

        for &total in &totals {
            let mut starts = vec![CandidateCursor::hidden(), CandidateCursor::visible(0, total)];
            if total > 0 {
                starts.push(CandidateCursor::visible(total.min(4), total));
                starts.push(CandidateCursor::visible(total - 1, total));
            }
            if total > COMPACT_PAGE_SIZE {
                starts.push(CandidateCursor::visible(COMPACT_PAGE_SIZE, total));
            }

            for start in starts {
                assert_invariants(start, total);

                // CursorStep
                for &delta in &deltas {
                    let mut c = start;
                    c.step(LookupEvent::CursorStep { delta, total });
                    assert_invariants(c, total);
                    if start.presentation() == LookupPresentation::Expanded {
                        assert_eq!(
                            c.presentation(),
                            LookupPresentation::Expanded,
                            "I3: CursorStep must never shrink Expanded"
                        );
                    }
                }

                // PageStep
                for dir in [PageDirection::Next, PageDirection::Prev] {
                    let mut c = start;
                    c.step(LookupEvent::PageStep { dir, total });
                    assert_invariants(c, total);
                    if start.presentation() == LookupPresentation::Expanded {
                        assert_eq!(
                            c.presentation(),
                            LookupPresentation::Expanded,
                            "I3: PageStep must never shrink Expanded"
                        );
                    }
                }

                // SegmentChanged
                for sel in [0usize, 2, 4, 5, 7, 19] {
                    let mut c = start;
                    c.step(LookupEvent::SegmentChanged {
                        selected: sel,
                        total,
                    });
                    assert_invariants(c, total);
                }

                // PollRefreshed
                for &next_total in &totals {
                    let mut c = start;
                    c.step(LookupEvent::PollRefreshed { total: next_total });
                    assert_invariants(c, next_total);
                    assert_eq!(
                        c.presentation(),
                        start.presentation(),
                        "PollRefreshed must preserve presentation state"
                    );
                }
            }
        }
    }

    #[test]
    fn progressive_unfold_and_monotonic_expanded_behavior() {
        let mut c = CandidateCursor::hidden();
        assert_eq!(c.presentation(), LookupPresentation::Hidden);
        assert_eq!(c.index_for_page_row(0, 20), None);

        // 2nd Space: delta = 1 opens Compact at row 1
        c.step(LookupEvent::CursorStep { delta: 1, total: 20 });
        assert_eq!(c.presentation(), LookupPresentation::Compact);
        assert_eq!(c.selected(), 1);
        assert_eq!(c.page_size(), 5);
        assert_eq!(c.index_for_page_row(4, 20), Some(4));
        assert_eq!(c.index_for_page_row(5, 20), None); // digit '6' out of bounds in Compact

        // Step through rows 2, 3, 4 -> stays Compact
        for expected in 2..=4 {
            c.step(LookupEvent::CursorStep { delta: 1, total: 20 });
            assert_eq!(c.presentation(), LookupPresentation::Compact);
            assert_eq!(c.selected(), expected);
        }

        // Row 5 -> unfolds in-place to Expanded (page_size 8, still on page 0!)
        c.step(LookupEvent::CursorStep { delta: 1, total: 20 });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 5);
        assert_eq!(c.page_size(), 8);
        assert_eq!(c.index_for_page_row(5, 20), Some(5));
        assert_eq!(c.index_for_page_row(7, 20), Some(7));

        // Stepping back up to row 2 keeps Expanded (I3)
        c.step(LookupEvent::CursorStep {
            delta: -3,
            total: 20,
        });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 2);

        // SegmentChanged to 0 resets back to Compact
        c.step(LookupEvent::SegmentChanged {
            selected: 0,
            total: 12,
        });
        assert_eq!(c.presentation(), LookupPresentation::Compact);
        assert_eq!(c.selected(), 0);
    }

    #[test]
    fn page_step_from_compact_never_skips_candidates() {
        let mut c = CandidateCursor::visible(0, 20);
        assert_eq!(c.presentation(), LookupPresentation::Compact);

        // PageDown from Compact -> unfolds to first unseen candidate (index 5)
        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.presentation(), LookupPresentation::Expanded);
        assert_eq!(c.selected(), 5);

        // Next PageDown -> page 1 (index 8)
        c.step(LookupEvent::PageStep {
            dir: PageDirection::Next,
            total: 20,
        });
        assert_eq!(c.selected(), 8);
        assert_eq!(c.index_for_page_row(0, 20), Some(8));
        assert_eq!(c.index_for_page_row(7, 20), Some(15));

        // PageUp from Compact -> unfolds to start of last 8-row page (index 16 for total=20)
        let mut c2 = CandidateCursor::visible(1, 20);
        c2.step(LookupEvent::PageStep {
            dir: PageDirection::Prev,
            total: 20,
        });
        assert_eq!(c2.presentation(), LookupPresentation::Expanded);
        assert_eq!(c2.selected(), 16);
        assert_eq!(c2.index_for_page_row(3, 20), Some(19));
        assert_eq!(c2.index_for_page_row(4, 20), None);
    }
}
