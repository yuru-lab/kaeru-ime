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
