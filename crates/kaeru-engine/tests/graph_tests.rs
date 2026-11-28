use kaeru_engine::{KnowledgeGraph, VocabTrie};
use std::collections::HashMap;

fn build_synthetic_graph() -> KnowledgeGraph {
    let mut raw_nodes = [
        ("遺言", "ゆいごん", 500u16, 2u16),
        ("皇帝", "こうてい", 600u16, 2u16),
        ("工程", "こうてい", 700u16, 2u16),
        ("版画", "はんが", 550u16, 2u16),
        ("棟方志功", "むなかたしこう", 400u16, 3u16),
    ];
    raw_nodes.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let idx = |name: &str| raw_nodes.iter().position(|x| x.0 == name).unwrap();
    let id_yuigon = idx("遺言");
    let id_koutei_emp = idx("皇帝");
    let id_hanga = idx("版画");
    let id_munakata = idx("棟方志功");

    let mut adj: Vec<Vec<(usize, u16)>> = vec![Vec::new(); raw_nodes.len()];
    adj[id_yuigon].push((id_koutei_emp, 4500));
    adj[id_koutei_emp].push((id_yuigon, 4500));
    adj[id_hanga].push((id_munakata, 5200));
    adj[id_munakata].push((id_hanga, 5200));
    for a in &mut adj {
        a.sort_by_key(|x| x.0);
    }

    let mut pool = Vec::new();
    let mut intern = |s: &str| -> (u32, u16) {
        let off = pool.len() as u32;
        pool.extend_from_slice(s.as_bytes());
        (off, s.len() as u16)
    };

    let mut node_buf = Vec::new();
    let mut edge_buf = Vec::new();
    let mut ecur = 0u32;
    let mut rmap: HashMap<&str, Vec<u32>> = HashMap::new();
    for (nid, &(surf, rd, df, fl)) in raw_nodes.iter().enumerate() {
        let (so, sl) = intern(surf);
        node_buf.extend_from_slice(&so.to_le_bytes());
        node_buf.extend_from_slice(&sl.to_le_bytes());
        node_buf.extend_from_slice(&df.to_le_bytes());
        node_buf.extend_from_slice(&ecur.to_le_bytes());
        node_buf.extend_from_slice(&(adj[nid].len() as u16).to_le_bytes());
        node_buf.extend_from_slice(&fl.to_le_bytes());
        for &(nb, w) in &adj[nid] {
            edge_buf.extend_from_slice(&(nb as u32).to_le_bytes());
            edge_buf.extend_from_slice(&w.to_le_bytes());
        }
        ecur += adj[nid].len() as u32;
        rmap.entry(rd).or_default().push(nid as u32);
    }

    let mut rkeys: Vec<&str> = rmap.keys().copied().collect();
    rkeys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut ridx_buf = Vec::new();
    let mut post_buf = Vec::new();
    let mut pcur = 0u32;
    for rk in &rkeys {
        let (ro, rl) = intern(rk);
        let posts = &rmap[rk];
        ridx_buf.extend_from_slice(&ro.to_le_bytes());
        ridx_buf.extend_from_slice(&rl.to_le_bytes());
        ridx_buf.extend_from_slice(&(posts.len() as u16).to_le_bytes());
        ridx_buf.extend_from_slice(&pcur.to_le_bytes());
        for &nid in posts {
            post_buf.extend_from_slice(&nid.to_le_bytes());
        }
        pcur += posts.len() as u32;
    }

    let mut blob = Vec::new();
    blob.extend_from_slice(b"KRUGPH01");
    blob.extend_from_slice(&(raw_nodes.len() as u32).to_le_bytes());
    blob.extend_from_slice(&ecur.to_le_bytes());
    blob.extend_from_slice(&(rkeys.len() as u32).to_le_bytes());
    blob.extend_from_slice(&pcur.to_le_bytes());
    blob.extend_from_slice(&(pool.len() as u32).to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&node_buf);
    blob.extend_from_slice(&edge_buf);
    blob.extend_from_slice(&ridx_buf);
    blob.extend_from_slice(&post_buf);
    blob.extend_from_slice(&pool);

    KnowledgeGraph::from_bytes(blob).unwrap()
}

#[test]
fn graph_rag_disambiguates_context_and_intra_sentence_entities() {
    let g = build_synthetic_graph();
    let h1 = g.retrieve_hints("遺言に従い、", "じきこうていには", 4);
    assert_eq!(h1.first().map(|h| h.surface.as_str()), Some("皇帝"));

    let h2 = g.retrieve_hints("", "むなかたしこうさくひんのはんが", 4);
    assert!(
        h2.iter()
            .any(|h| h.surface == "棟方志功" && h.via_anchors.iter().any(|a| a == "版画"))
    );

    let anchors = g.extract_context_anchors("遺言に従い、", 8);
    let s_emp = g.score_candidate_against_anchors(&anchors, "皇帝");
    let s_proc = g.score_candidate_against_anchors(&anchors, "工程");
    assert!(s_emp > 4.0 && s_proc == 0.0, "expected 皇帝 > 工程: {s_emp} vs {s_proc}");
}

#[test]
fn graph_rag_real_kgraph_probe() {
    let gpath = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/knowledge.kgraph");
    let vpath = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.experiments/v2-assets/lexicon/vocab_trie.klex");
    if !gpath.is_file() || !vpath.is_file() {
        return;
    }
    let g = KnowledgeGraph::open(&gpath).unwrap();
    let vocab = VocabTrie::open(&vpath).unwrap();
    let cases = [
        ("遺言に従い、", "じきこうていにはかれのむすこである", "皇帝"),
        ("の男性方の土蔵から、", "むなかたしこうさくひんとおもわれるはんがなどこっとうひん", "版画"),
        ("例えば", "ちょっこうざひょうへいめんじょうのてんのげんてんから", "座標"),
        ("では、議員の", "ふたいほとっけん", "特権"),
        ("", "ちきゅうせいふくけいかくをそしする", "征服"),
        ("いますので、状況", "をちゅうししたいとおもいます", "注視"),
        ("", "にゅーぎゃらりーのかいかんに", "開館"),
        ("", "いせかいてんせいしてまほうをつかう", "転生"),
        ("大統領の", "じょせいしゅせきほさかん", "補佐官"),
        ("味を抑え、", "ちゃじゅをしゃこうか", "遮光"),
    ];
    let t0 = std::time::Instant::now();
    let mut hits = 0usize;
    for (ctx, rd, target) in cases {
        let hints = g.retrieve_hints_with_lexicon(ctx, rd, &vocab, 6);
        let ok = hints
            .iter()
            .any(|h| h.surface.contains(target) || target.contains(&h.surface));
        if ok {
            hits += 1;
        }
        let summary: Vec<String> = hints
            .iter()
            .map(|h| format!("{}({:.1}<-{:?})", h.surface, h.score, h.via_anchors))
            .collect();
        eprintln!(
            "  [{}] target={target} -> {:?}",
            if ok { "HIT " } else { "MISS" },
            summary
        );
    }
    let avg_us = t0.elapsed().as_micros() as f64 / cases.len() as f64;
    eprintln!(
        "LEXICON-ANCHORED KGRAPH PROBE: nodes={} hits={}/{} avg={:.1}us",
        g.num_nodes(),
        hits,
        cases.len(),
        avg_us
    );

    if g.lookup_surface("モンハンワイルズ").is_some() {
        let modern_cases = [
            ("モンハンワイルズの", "あるしゅべるどをたおした", "アルシュベルド"),
            ("原神の", "ふりーなとらいでんしょうぐん", "フリーナ"),
            ("ホロライブの", "ほうしょうまりんとほしまちすいせい", "宝鐘マリン"),
            ("にじさんじの", "かのうとくずはのコラボ", "叶"),
            ("呪術廻戦の", "いたどりゆうじとげとうすぐる", "虎杖悠仁"),
            ("鬼滅の刃の", "つゆりかなをとれんごくきょうじゅろう", "栗花落カナヲ"),
            ("薬屋のひとりごとの", "じんしとまおまお", "壬氏"),
            ("ドジャースの", "おおたにしょうへいとやまもとよしのぶ", "大谷翔平"),
            ("星街すいせいと", "さくらみこのユニット", "さくらみこ"),
        ];
        let mut mhits = 0usize;
        for (ctx, rd, target) in modern_cases {
            let hints = g.retrieve_hints_with_lexicon(ctx, rd, &vocab, 6);
            let ok = hints.iter().any(|h| h.surface == target);
            if ok {
                mhits += 1;
            }
        }
        assert!(
            mhits >= 8,
            "Expected >=8/9 modern curated GraphRAG hits, got {mhits}"
        );

        let p_holo = g.predict_context_entities("ホロライブの", "ほ", &vocab, 4);
        assert!(
            p_holo
                .iter()
                .any(|(s, _, _)| s == "宝鐘マリン" || s == "星街すいせい"),
            "expected hololive prediction for `ほ`, got {p_holo:?}"
        );
        let p_mlb = g.predict_context_entities("ドジャースの", "お", &vocab, 4);
        assert!(
            p_mlb.iter().any(|(s, _, _)| s == "大谷翔平"),
            "expected 大谷翔平 prediction for `お`, got {p_mlb:?}"
        );
        let p_gen = g.predict_context_entities("原神の", "ふ", &vocab, 4);
        assert!(
            p_gen.iter().any(|(s, _, _)| s == "フリーナ"),
            "expected フリーナ prediction for `ふ`, got {p_gen:?}"
        );
    }
}
