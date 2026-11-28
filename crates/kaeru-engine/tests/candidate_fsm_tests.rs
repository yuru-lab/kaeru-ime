use kaeru_engine::candidate_fsm::{
    CandidateAction, CandidateEvent, CandidateMenuFsm, CandidateStage,
};
use kaeru_engine::lexicon::{KanjiReadingsTable, LatticeEdge, LexiconEntry, PrefixEntry};
use kaeru_engine::{CandidateItem, EditKind, LexiconProvider, TankanjiIndex};

struct MockLexicon {
    entries: Vec<(String, String, i16)>,
}

impl LexiconProvider for MockLexicon {
    fn exact_lookup(&self, reading: &str, limit: usize) -> Vec<LexiconEntry> {
        self.entries
            .iter()
            .filter(|(r, _, _)| r == reading)
            .take(limit)
            .map(|(_, s, c)| LexiconEntry {
                surface: s.clone(),
                cost: *c,
                pos_cat: 1,
                flags: 0,
            })
            .collect()
    }

    fn prefix_lookup(&self, _prefix: &str, _limit: usize) -> Vec<PrefixEntry> {
        Vec::new()
    }

    fn lattice_edges(&self, _reading: &str) -> Vec<LatticeEdge> {
        Vec::new()
    }
}

fn ai_cand(text: &str, score: f32) -> CandidateItem {
    CandidateItem {
        text: text.into(),
        source: "cursor_beam".into(),
        score,
        edit_kind: EditKind::Exact,
        reading_verified: true,
    }
}

fn empty_tankanji() -> TankanjiIndex {
    let mut blob = Vec::new();
    blob.extend_from_slice(b"KRUKLX01");
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    let kt = KanjiReadingsTable::from_bytes(blob).unwrap();
    TankanjiIndex::from_kanji_table(&kt)
}

#[test]
fn fsm_lazy_expansion_preserves_order_reaches_itaiji_and_resets_cleanly() {
    let lex = MockLexicon {
        entries: vec![
            ("たか".into(), "高".into(), 3000),
            ("たか".into(), "鷹".into(), 5000),
        ],
    };
    let tk = empty_tankanji();
    let mut fsm = CandidateMenuFsm::new();
    assert_eq!(fsm.stage(), CandidateStage::Idle);

    // 1. Begin -> TopAi only (fast path, no lexicon/tankanji yet!)
    fsm.apply(
        CandidateEvent::Begin {
            reading: "たか".into(),
            top_ai: vec![ai_cand("高", -1.0)],
        },
        &lex,
        &tk,
    );
    assert_eq!(fsm.stage(), CandidateStage::TopAi);
    assert_eq!(fsm.candidates().len(), 1);
    assert_eq!(fsm.selected_candidate().unwrap().text, "高");

    // 2. NextCandidate at end of TopAi -> automatically expands to WithLexicon!
    fsm.apply(CandidateEvent::NextCandidate, &lex, &tk);
    assert_eq!(fsm.stage(), CandidateStage::WithLexicon);
    assert_eq!(fsm.candidates()[0].text, "高");
    assert_eq!(fsm.candidates()[1].text, "鷹");
    assert_eq!(fsm.selected_candidate().unwrap().text, "鷹");

    // 3. NextCandidate at end of WithLexicon -> automatically expands to Exhaustive (includes `髙` + literals!)
    fsm.apply(CandidateEvent::NextCandidate, &lex, &tk);
    assert_eq!(fsm.stage(), CandidateStage::Exhaustive);
    assert!(fsm.candidates().iter().any(|c| c.text == "髙"));
    assert!(fsm.candidates().iter().any(|c| c.text == "たか"));
    assert!(fsm.candidates().iter().any(|c| c.text == "タカ"));

    // 4. FocusSegment cleanly resets back to TopAi for the new segment
    fsm.apply(
        CandidateEvent::FocusSegment {
            reading: "やじるし".into(),
            top_ai: vec![ai_cand("矢印", -0.5)],
        },
        &lex,
        &tk,
    );
    assert_eq!(fsm.stage(), CandidateStage::TopAi);
    assert_eq!(fsm.selected_index(), 0);
    assert_eq!(fsm.selected_candidate().unwrap().text, "矢印");

    // ExpandLexicon surfaces symbols (`→`, `⇒`, ...)
    fsm.apply(CandidateEvent::ExpandLexicon, &lex, &tk);
    assert_eq!(fsm.stage(), CandidateStage::WithLexicon);
    assert!(fsm.candidates().iter().any(|c| c.text == "→"));
    assert!(fsm.candidates().iter().any(|c| c.text == "⇒"));

    // 5. Commit returns selected text and transitions back to Idle
    let act = fsm.apply(CandidateEvent::Commit, &lex, &tk);
    assert_eq!(act, CandidateAction::Committed(Some("矢印".into())));
    assert_eq!(fsm.stage(), CandidateStage::Idle);
    assert!(fsm.candidates().is_empty());
}

#[test]
fn fsm_cancel_and_wrap_behavior_are_strictly_deterministic() {
    let lex = MockLexicon { entries: vec![] };
    let tk = empty_tankanji();
    let mut fsm = CandidateMenuFsm::new();

    fsm.apply(
        CandidateEvent::Begin {
            reading: "あいう".into(),
            top_ai: vec![ai_cand("愛憂", -1.0)],
        },
        &lex,
        &tk,
    );
    fsm.apply(CandidateEvent::ExpandAll, &lex, &tk);
    assert_eq!(fsm.stage(), CandidateStage::Exhaustive);
    let n = fsm.candidates().len();
    assert_eq!(n, 3); // 愛憂, あいう, アイウ

    // Walk to end and verify wrap back to 0 only in Exhaustive
    fsm.apply(CandidateEvent::SelectIndex(n - 1), &lex, &tk);
    fsm.apply(CandidateEvent::NextCandidate, &lex, &tk);
    assert_eq!(fsm.selected_index(), 0);

    // PrevCandidate from 0 wraps cleanly to n - 1
    fsm.apply(CandidateEvent::PrevCandidate, &lex, &tk);
    assert_eq!(fsm.selected_index(), n - 1);

    // Cancel returns to Idle
    assert_eq!(
        fsm.apply(CandidateEvent::Cancel, &lex, &tk),
        CandidateAction::Cancelled
    );
    assert_eq!(fsm.stage(), CandidateStage::Idle);
}
