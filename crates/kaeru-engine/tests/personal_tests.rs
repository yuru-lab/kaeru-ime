use kaeru_engine::{BigramRecord, PersonalIndex};

#[test]
fn secret_filtering_and_instant_prediction() {
    let mut idx = PersonalIndex::new(500);
    for (reading, surface) in [
        ("ぱす", "P@ssw0rd!"),
        ("ぴん", "1234"),
        ("とーくん", "sk-abc12345"),
    ] {
        idx.apply_learned_word(reading, surface, 1, 0);
        assert!(idx.exact_matches(reading).is_empty());
    }

    idx.add_user_entry("かえる", "Kaeru IME");
    idx.apply_learned_word("よろしくおねがいします", "よろしくお願いします", 1, 0);

    assert!(idx.is_authorized_pair("かえる", "Kaeru IME"));
    let preds = idx.prefix_predictions("よろし", 5);
    assert_eq!(preds.len(), 1);
    assert_eq!(preds[0].surface, "よろしくお願いします");

    for prev in ["お疲れ様です", "P@ssw0rd!"] {
        idx.apply_learned_link(&BigramRecord {
            prev_surface: prev.into(),
            reading: "かくにんします".into(),
            surface: "確認します".into(),
            count: 1,
            last_used_unix: 0,
        });
    }
    let bg = idx.context_predictions("いつもお疲れ様です", "か", 4);
    assert_eq!(bg.len(), 1);
    assert_eq!(bg[0].surface, "確認します");
    assert_eq!(bg[0].source, "personal_bigram");
    assert!(idx.context_predictions("P@ssw0rd!", "か", 4).is_empty());

    idx.apply_learned_word("せいりゅう", "聖竜の伝説", 1, 0);
    let hint_ud = idx.build_context_hint_prefix("かえるのさいしんばん", "");
    assert!(hint_ud.contains("Kaeru IME"), "got {hint_ud:?}");
    assert!(hint_ud.contains("聖竜"), "got {hint_ud:?}");
}

#[test]
fn replacing_personal_snapshot_erases_history_bigrams_and_session_terms() {
    let mut idx = PersonalIndex::new(200);
    idx.apply_learned_word("かえる", "カエル", 1, 0);
    idx.apply_learned_link(&BigramRecord {
        prev_surface: "私は".into(),
        reading: "かえる".into(),
        surface: "カエル".into(),
        count: 1,
        last_used_unix: 0,
    });
    idx.record_explicit_correction("かなえ", "佳苗");
    assert_eq!(idx.explicit_corrections(4), vec![("かなえ".into(), "佳苗".into())]);

    idx.replace_history_entries(&[], 200);
    assert!(!idx
        .exact_matches("かえる")
        .iter()
        .any(|h| h.surface == "カエル"));
    assert!(idx.context_predictions("私は", "かえる", 4).is_empty());
    assert!(idx.explicit_corrections(4).is_empty());
    assert!(idx.build_context_hint_prefix("てすとです", "").is_empty());
}

#[test]
fn explicit_correction_ring_bounds_deduplicates_and_excludes_secrets_and_registered() {
    let mut idx = PersonalIndex::new(200);
    idx.add_user_entry("かえる", "Kaeru IME");
    // Secrets and registered user_dict pairs are excluded.
    idx.record_explicit_correction("ぱす", "P@ssw0rd!");
    idx.record_explicit_correction("かえる", "Kaeru IME");
    assert!(idx.explicit_corrections(16).is_empty());

    // Bounded to 16 MRU entries, updating existing reading moves it to front.
    for i in 0..20 {
        idx.record_explicit_correction(&format!("よみ{i}"), &format!("表層{i}"));
    }
    let corrs = idx.explicit_corrections(32);
    assert_eq!(corrs.len(), 16);
    assert_eq!(corrs[0], ("よみ19".into(), "表層19".into()));

    idx.record_explicit_correction("よみ5", "新表層5");
    let corrs = idx.explicit_corrections(4);
    assert_eq!(corrs[0], ("よみ5".into(), "新表層5".into()));
}
