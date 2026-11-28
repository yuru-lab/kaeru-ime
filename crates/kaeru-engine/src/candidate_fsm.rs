//! Pure, deterministic Finite State Machine (FSM) for staged Japanese IME candidate expansion.
//!
//! Guarantees by construction:
//!   1. Fast initial conversion (`TopAi`: neural beams + deterministic date/calc rewrites)
//!   2. Lazy expansion on demand (`WithLexicon`: + VocabTrie exact homophones + symbol table)
//!   3. Zero-omission fallback (`Exhaustive`: + ALL single-kanji & kyujitai/itaiji + literals)
//!   4. Monotonic, deduplicated ordering: expanding never shuffles already-visible candidates
//!   5. Safe wrap-around only AFTER `Exhaustive` is reached, and clean reset on segment focus/commit/cancel.
use crate::decoder::CandidateItem;
use crate::lexicon::LexiconProvider;
use crate::symbols::symbol_candidates;
use crate::tankanji::TankanjiIndex;
use crate::typo::{normalize_hiragana, EditKind};
use std::collections::HashSet;

/// Explicit FSM stage of candidate expansion for the currently focused reading/segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateStage {
    /// No active conversion menu.
    Idle,
    /// Stage 1: AI neural beams + high-priority deterministic rewrites (calc/date).
    TopAi,
    /// Stage 2: + `VocabTrie` exact homophones + curated symbol table.
    WithLexicon,
    /// Stage 3: + Exhaustive single-kanji (`単漢字` + Kyujitai/Itaiji) + hiragana/katakana literals.
    Exhaustive,
}

/// Deterministic events accepted by `CandidateMenuFsm`.
#[derive(Clone, Debug)]
pub enum CandidateEvent {
    /// Enter conversion for `reading` with initial `TopAi` candidates.
    Begin {
        reading: String,
        top_ai: Vec<CandidateItem>,
    },
    /// Advance cursor by 1; automatically expands `TopAi -> WithLexicon -> Exhaustive` at boundary.
    NextCandidate,
    /// Move cursor back by 1 (wraps within loaded candidates).
    PrevCandidate,
    /// Advance cursor by `page_size`; automatically expands stages if needed to fill the next page.
    NextPage { page_size: usize },
    /// Move cursor back by `page_size`.
    PrevPage { page_size: usize },
    /// Explicitly expand to `WithLexicon` (idempotent if already at/past `WithLexicon`).
    ExpandLexicon,
    /// Explicitly expand all the way to `Exhaustive` (idempotent if already `Exhaustive`).
    ExpandAll,
    /// Select a specific candidate index (clamped if out of range).
    SelectIndex(usize),
    /// Move focus to a different segment (cleanly resets stage to `TopAi` for the new segment).
    FocusSegment {
        reading: String,
        top_ai: Vec<CandidateItem>,
    },
    /// Commit currently selected candidate and return to `Idle`.
    Commit,
    /// Cancel conversion and return to `Idle`.
    Cancel,
}

/// Outcome returned by `CandidateMenuFsm::apply`.
#[derive(Clone, Debug, PartialEq)]
pub enum CandidateAction {
    /// Menu updated; inspect `fsm.stage()`, `fsm.candidates()`, `fsm.selected_index()`.
    Updated,
    /// User committed the selected candidate text (now `Idle`).
    Committed(Option<String>),
    /// User cancelled conversion (now `Idle`).
    Cancelled,
}

/// Pure, side-effect-free candidate expansion FSM.
#[derive(Clone, Debug)]
pub struct CandidateMenuFsm {
    stage: CandidateStage,
    reading: String,
    selected_index: usize,
    candidates: Vec<CandidateItem>,
    seen: HashSet<String>,
}

impl Default for CandidateMenuFsm {
    fn default() -> Self {
        Self::new()
    }
}

impl CandidateMenuFsm {
    pub fn new() -> Self {
        Self {
            stage: CandidateStage::Idle,
            reading: String::new(),
            selected_index: 0,
            candidates: Vec::new(),
            seen: HashSet::new(),
        }
    }

    pub fn stage(&self) -> CandidateStage {
        self.stage
    }

    pub fn reading(&self) -> &str {
        &self.reading
    }

    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    pub fn candidates(&self) -> &[CandidateItem] {
        &self.candidates
    }

    pub fn selected_candidate(&self) -> Option<&CandidateItem> {
        self.candidates.get(self.selected_index)
    }

    fn reset_to_idle(&mut self) {
        self.stage = CandidateStage::Idle;
        self.reading.clear();
        self.selected_index = 0;
        self.candidates.clear();
        self.seen.clear();
    }

    fn push_unique(&mut self, item: CandidateItem) {
        if !item.text.is_empty() && self.seen.insert(item.text.clone()) {
            self.candidates.push(item);
        }
    }

    fn enter_top_ai(&mut self, reading: String, top_ai: Vec<CandidateItem>) {
        self.reading = normalize_hiragana(&reading);
        self.selected_index = 0;
        self.candidates.clear();
        self.seen.clear();
        for item in top_ai {
            self.push_unique(item);
        }
        self.stage = CandidateStage::TopAi;
    }

    fn expand_to_lexicon<L: LexiconProvider>(&mut self, lexicon: &L) {
        if self.stage >= CandidateStage::WithLexicon || self.stage == CandidateStage::Idle {
            return;
        }
        let base_score = self
            .candidates
            .last()
            .map(|c| c.score - 1.5)
            .unwrap_or(-10.0);

        // 1. Deterministic symbols for the reading
        for sym in symbol_candidates(&self.reading, base_score) {
            self.push_unique(sym);
        }

        // 2. Clean VocabTrie exact homophones (for single words / clauses <= 12 chars)
        let rlen = self.reading.chars().count();
        if rlen <= 12 {
            let mut added = 0usize;
            for entry in lexicon.exact_lookup(&self.reading, 48) {
                if entry.cost > 12500 || is_noisy_lexicon_surface(&entry.surface, &self.reading) {
                    continue;
                }
                self.push_unique(CandidateItem {
                    text: entry.surface,
                    source: "lexicon_exact".into(),
                    score: base_score - 1.0 - (added as f32) * 0.1,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
                added += 1;
            }
        }
        self.stage = CandidateStage::WithLexicon;
    }

    fn expand_to_exhaustive<L: LexiconProvider>(
        &mut self,
        lexicon: &L,
        tankanji: &TankanjiIndex,
    ) {
        if self.stage == CandidateStage::Idle {
            return;
        }
        if self.stage < CandidateStage::WithLexicon {
            self.expand_to_lexicon(lexicon);
        }
        if self.stage >= CandidateStage::Exhaustive {
            return;
        }
        let base_score = self
            .candidates
            .last()
            .map(|c| c.score - 2.0)
            .unwrap_or(-20.0);

        // 1. ALL matching single-kanji & kyujitai/itaiji (zero truncation!)
        if self.reading.chars().count() <= 8 {
            for item in tankanji.candidates(&self.reading, base_score) {
                self.push_unique(item);
            }
        }

        // 2. Guaranteed hiragana & katakana literals at the tail
        let hira = self.reading.clone();
        let kata = to_katakana(&hira);
        for lit in [hira, kata] {
            if !lit.is_empty() {
                self.push_unique(CandidateItem {
                    text: lit,
                    source: "literal".into(),
                    score: base_score - 10.0,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }
        self.stage = CandidateStage::Exhaustive;
    }

    /// Applies one `CandidateEvent` deterministically and returns the resulting `CandidateAction`.
    pub fn apply<L: LexiconProvider>(
        &mut self,
        event: CandidateEvent,
        lexicon: &L,
        tankanji: &TankanjiIndex,
    ) -> CandidateAction {
        match event {
            CandidateEvent::Begin { reading, top_ai }
            | CandidateEvent::FocusSegment { reading, top_ai } => {
                self.enter_top_ai(reading, top_ai);
                if self.candidates.is_empty() {
                    self.expand_to_exhaustive(lexicon, tankanji);
                }
                CandidateAction::Updated
            }
            CandidateEvent::ExpandLexicon => {
                self.expand_to_lexicon(lexicon);
                CandidateAction::Updated
            }
            CandidateEvent::ExpandAll => {
                self.expand_to_exhaustive(lexicon, tankanji);
                CandidateAction::Updated
            }
            CandidateEvent::NextCandidate => {
                if self.stage == CandidateStage::Idle {
                    return CandidateAction::Updated;
                }
                let next = self.selected_index + 1;
                if next >= self.candidates.len() {
                    if self.stage == CandidateStage::TopAi {
                        self.expand_to_lexicon(lexicon);
                    }
                    if next >= self.candidates.len() && self.stage == CandidateStage::WithLexicon {
                        self.expand_to_exhaustive(lexicon, tankanji);
                    }
                }
                if !self.candidates.is_empty() {
                    self.selected_index = if next < self.candidates.len() {
                        next
                    } else {
                        0 // Wrap cleanly only after Exhaustive has been reached!
                    };
                }
                CandidateAction::Updated
            }
            CandidateEvent::PrevCandidate => {
                if self.stage == CandidateStage::Idle || self.candidates.is_empty() {
                    return CandidateAction::Updated;
                }
                self.selected_index = if self.selected_index == 0 {
                    self.candidates.len() - 1
                } else {
                    self.selected_index - 1
                };
                CandidateAction::Updated
            }
            CandidateEvent::NextPage { page_size } => {
                if self.stage == CandidateStage::Idle {
                    return CandidateAction::Updated;
                }
                let step = page_size.max(1);
                let target = self.selected_index + step;
                if target >= self.candidates.len() && self.stage == CandidateStage::TopAi {
                    self.expand_to_lexicon(lexicon);
                }
                if target >= self.candidates.len() && self.stage == CandidateStage::WithLexicon {
                    self.expand_to_exhaustive(lexicon, tankanji);
                }
                if !self.candidates.is_empty() {
                    self.selected_index = if target < self.candidates.len() {
                        target
                    } else {
                        0
                    };
                }
                CandidateAction::Updated
            }
            CandidateEvent::PrevPage { page_size } => {
                if self.stage == CandidateStage::Idle || self.candidates.is_empty() {
                    return CandidateAction::Updated;
                }
                let step = page_size.max(1);
                self.selected_index = self.selected_index.saturating_sub(step);
                CandidateAction::Updated
            }
            CandidateEvent::SelectIndex(idx) => {
                if self.stage != CandidateStage::Idle && !self.candidates.is_empty() {
                    self.selected_index = idx.min(self.candidates.len() - 1);
                }
                CandidateAction::Updated
            }
            CandidateEvent::Commit => {
                let text = self.selected_candidate().map(|c| c.text.clone());
                self.reset_to_idle();
                CandidateAction::Committed(text)
            }
            CandidateEvent::Cancel => {
                self.reset_to_idle();
                CandidateAction::Cancelled
            }
        }
    }
}

/// Shared clean filter rejecting corrupted mixed-kana/digit SudachiDict artifacts.
pub fn is_noisy_lexicon_surface(surface: &str, reading: &str) -> bool {
    if surface.is_empty() {
        return true;
    }
    let mut has_kata = false;
    let mut has_hira = false;
    let mut has_kanji = false;
    let mut has_digit = false;
    for c in surface.chars() {
        if ('\u{30A1}'..='\u{30F6}').contains(&c) {
            has_kata = true;
        } else if ('\u{3041}'..='\u{3096}').contains(&c) {
            has_hira = true;
        } else if crate::reading_cursor::is_kanji(c) {
            has_kanji = true;
        } else if c.is_ascii_digit() || ('０'..='９').contains(&c) {
            has_digit = true;
        }
    }
    if has_kata && has_hira && !has_kanji {
        return true;
    }
    if surface.contains('ヰ') || surface.contains('ヱ') || surface.contains('〼') {
        return true;
    }
    if has_digit && !reading.chars().any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c)) {
        return true;
    }
    false
}

fn to_katakana(s: &str) -> String {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x3041..=0x3096).contains(&u) {
                char::from_u32(u + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}
