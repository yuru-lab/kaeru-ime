use kaeru_engine::{KanjiReadingsTable, TankanjiIndex};

#[test]
fn klex_synthetic_roundtrip() {
    let mut data = Vec::new();
    data.extend_from_slice(b"KRUKLX01");
    let single_cp = '焼' as u32;
    let mut real_pool = Vec::new();
    let s_off = real_pool.len() as u32;
    let s_bytes = "や\0しょう".as_bytes();
    real_pool.extend_from_slice(s_bytes);
    let m_surf_off = real_pool.len() as u32;
    let m_surf = "牡蠣".as_bytes();
    real_pool.extend_from_slice(m_surf);
    let m_read_off = real_pool.len() as u32;
    let m_read = "かき".as_bytes();
    real_pool.extend_from_slice(m_read);

    data.extend_from_slice(&1u32.to_le_bytes());
    data.extend_from_slice(&1u32.to_le_bytes());
    data.extend_from_slice(&(real_pool.len() as u32).to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&single_cp.to_le_bytes());
    data.extend_from_slice(&s_off.to_le_bytes());
    data.extend_from_slice(&(s_bytes.len() as u32).to_le_bytes());
    data.extend_from_slice(&m_surf_off.to_le_bytes());
    data.extend_from_slice(&(m_surf.len() as u16).to_le_bytes());
    data.extend_from_slice(&(m_read.len() as u16).to_le_bytes());
    data.extend_from_slice(&m_read_off.to_le_bytes());
    data.extend_from_slice(&real_pool);

    let tbl = KanjiReadingsTable::from_bytes(data).unwrap();
    assert_eq!(tbl.single_readings('焼'), vec!["や", "しょう"]);
    assert_eq!(tbl.multi_readings("牡蠣"), vec!["かき"]);
    assert!(tbl.has_longer_multi_prefix("牡"));
    assert!(!tbl.has_longer_multi_prefix("牡蠣"));

    let mut idx = TankanjiIndex::from_kanji_table(&tbl);
    assert_eq!(idx.lookup_ranked("ヤ"), &[(0, '焼'), (1, '燒')]);
    assert!(idx.lookup_ranked("しょう").contains(&(2, '燒')));
    idx.extend_variants_tsv("@や\t焼,燒,矢,矢");
    assert_eq!(idx.lookup_ranked("や"), &[(0, '焼'), (1, '燒'), (1, '矢')]);
    assert!(idx.lookup_ranked("たか").contains(&(1, '髙')));
}

#[test]
fn tankanji_real_klex_propagates_shinjitai_readings_to_kyujitai_and_itaiji() {
    let kpath = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/kanji_readings.klex");
    if !kpath.is_file() {
        return;
    }
    let table = KanjiReadingsTable::open(&kpath).unwrap();
    let idx = TankanjiIndex::from_kanji_table(&table);
    assert!(idx.reading_count() > 2000, "readings={}", idx.reading_count());

    let chars = |reading: &str| {
        idx.lookup_ranked(reading)
            .iter()
            .map(|&(_, ch)| ch)
            .collect::<Vec<_>>()
    };
    let kou = chars("こう");
    assert!(kou.len() > 60, "expected >60 kanji for こう, got {}", kou.len());
    assert!(kou.contains(&'高'));
    assert!(kou.contains(&'髙'), "expected 髙 propagated to こう via 高");

    assert!(chars("たか").contains(&'髙'));
    assert!(chars("さき").contains(&'﨑'));
    assert!(chars("さい").contains(&'齋'));
    assert!(chars("べ").contains(&'邊'));
    assert!(chars("べ").contains(&'邉'));
    assert!(chars("がく").contains(&'學'));
    assert!(chars("こく").contains(&'國'));
    assert!(chars("くに").contains(&'國'));
    assert!(chars("えき").contains(&'驛'));
    assert!(chars("けん").contains(&'劍'));
    assert!(chars("さくら").contains(&'櫻'));
    assert!(chars("しょう").contains(&'魈'));
}

#[test]
fn tankanji_covers_all_2136_joyo_kanji_and_official_readings() {
    let joyo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/joyo_kanji.tsv");
    let raw = std::fs::read_to_string(&joyo_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", joyo_path.display()));
    let mut entries: Vec<(char, Vec<String>)> = Vec::with_capacity(2136);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut cols = trimmed.split('\t');
        let kanji = cols
            .next()
            .and_then(|s| s.chars().next())
            .expect("missing kanji column in joyo_kanji.tsv");
        let standalone_rds: Vec<String> = cols
            .next()
            .unwrap_or("")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        entries.push((kanji, standalone_rds));
    }
    assert_eq!(
        entries.len(),
        2136,
        "data/joyo_kanji.tsv must list all 2,136 official Joyo Kanji"
    );

    // Always verify embedded Joyo supplements even when external .klex assets are absent (CI).
    let mut empty_klex = Vec::new();
    empty_klex.extend_from_slice(b"KRUKLX01");
    empty_klex.extend_from_slice(&[0u8; 16]);
    let base_idx = TankanjiIndex::from_kanji_table(
        &KanjiReadingsTable::from_bytes(empty_klex).unwrap(),
    );
    for (rd, ch) in [
        ("ぼう", '肪'),
        ("ふん", '雰'),
        ("しつ", '𠮟'),
        ("らく", '落'),
        ("はく", '迫'),
        ("ふ", '富'),
        ("もつ", '物'),
        ("おのおの", '各'),
    ] {
        assert!(
            base_idx.lookup_ranked(rd).iter().any(|&(_, c)| c == ch),
            "embedded itaiji_variants.tsv must expose Joyo {ch} under `{rd}`"
        );
    }

    assert!(base_idx.joyo_chars("しつ").contains(&'𠮟'));
    assert!(!base_idx.joyo_chars("たか").contains(&'髙'));
    assert!(base_idx.joyo_chars("い").contains(&'囲'));
    assert!(!base_idx.joyo_chars("い").contains(&'水'));
    assert!(base_idx.joyo_chars("いばら").contains(&'茨'));

    // When real kanji_readings.klex is present, assert 100% (2,136/2,136) Joyo Kanji coverage
    // and 100% of all official ON-yomi and bare-kanji KUN-yomi.
    let kpath = std::env::var_os("KAERU_NEURAL_LEXICON_DIR")
        .map(|d| std::path::PathBuf::from(d).join("kanji_readings.klex"))
        .filter(|p| p.is_file())
        .or_else(|| {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.experiments/v2-assets/lexicon/kanji_readings.klex");
            p.is_file().then_some(p)
        });
    let Some(kpath) = kpath else {
        return;
    };
    let table = KanjiReadingsTable::open(&kpath).unwrap();
    let idx = TankanjiIndex::from_kanji_table(&table);

    let mut missing_kanji = Vec::new();
    let mut missing_pairs = Vec::new();
    for (ch, standalone_rds) in &entries {
        if table.single_readings(*ch).is_empty()
            && !standalone_rds
                .iter()
                .any(|rd| idx.lookup_ranked(rd).iter().any(|&(_, c)| c == *ch))
        {
            missing_kanji.push(*ch);
        }
        for rd in standalone_rds {
            if !idx.lookup_ranked(rd).iter().any(|&(_, c)| c == *ch) {
                missing_pairs.push((*ch, rd.clone()));
            }
        }
    }
    assert!(
        missing_kanji.is_empty(),
        "Joyo Kanji completely unreachable in TankanjiIndex ({}): {:?}",
        missing_kanji.len(),
        missing_kanji
    );
    assert!(
        missing_pairs.is_empty(),
        "Official Joyo ON/bare-KUN readings missing from TankanjiIndex ({}): {:?}",
        missing_pairs.len(),
        missing_pairs
    );
}
