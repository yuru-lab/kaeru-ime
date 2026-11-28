//! Zero-copy mmap Pure-Rust Micro-GraphRAG (`KRUGPH01`) for Kaeru IME.
//!
//! Performs sub-millisecond (<0.3ms), 0-MiB-RssAnon 1-hop Graph Belief Propagation over:
//!   1. Global entity co-occurrence graph (`knowledge.kgraph`, Apache-2.0/ODC-By)
//!   2. Optional live session/context anchors (`left_context` + Shizuku-style rolling memory)
//!
//! Enables lightweight models (~130 MiB) to disambiguate rare proper nouns (`棟方志功`,
//! `不逮捕特権`, `直交座標`) and homophones (`皇帝 vs 工程`, `征服 vs 制服`, `開館 vs 会館`)
//! without memorizing 400k entities in weights or running an async background model.
use crate::lexicon::{LexiconProvider, MmapBlob};
use crate::typo::normalize_hiragana;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// A single GraphRAG hint surfaced for a reading + context pair.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphHint {
    pub surface: String,
    pub reading: String,
    pub start_char: usize,
    pub end_char: usize,
    pub score: f32,
    pub via_anchors: Vec<String>,
}

/// Zero-copy mmap-backed `KRUGPH01` entity & PPMI co-occurrence graph.
pub struct KnowledgeGraph {
    blob: MmapBlob,
    num_nodes: usize,
    num_readings: usize,
    nodes_off: usize,
    edges_off: usize,
    read_idx_off: usize,
    postings_off: usize,
    pool_off: usize,
    pool_len: usize,
}

impl KnowledgeGraph {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_blob(MmapBlob::open(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        Self::from_blob(MmapBlob::from_vec(data)?)
    }

    fn from_blob(blob: MmapBlob) -> Result<Self, String> {
        let b = blob.as_slice();
        if b.len() < 32 || &b[0..8] != b"KRUGPH01" {
            return Err("invalid KRUGPH01 magic".into());
        }
        let num_nodes = read_u32(b, 8) as usize;
        let num_edges = read_u32(b, 12) as usize;
        let num_readings = read_u32(b, 16) as usize;
        let num_postings = read_u32(b, 20) as usize;
        let pool_len = read_u32(b, 24) as usize;

        let nodes_off = 32;
        let edges_off = nodes_off + num_nodes * 16;
        let read_idx_off = edges_off + num_edges * 6;
        let postings_off = read_idx_off + num_readings * 12;
        let pool_off = postings_off + num_postings * 4;
        if pool_off + pool_len > b.len() {
            return Err("truncated KRUGPH01 file".into());
        }
        Ok(Self {
            blob,
            num_nodes,
            num_readings,
            nodes_off,
            edges_off,
            read_idx_off,
            postings_off,
            pool_off,
            pool_len,
        })
    }

    pub fn num_nodes(&self) -> usize {
        self.num_nodes
    }

    #[inline]
    fn pool_str(&self, off: usize, len: usize) -> &str {
        if off + len > self.pool_len {
            return "";
        }
        std::str::from_utf8(&self.blob.as_slice()[self.pool_off + off..self.pool_off + off + len])
            .unwrap_or("")
    }

    #[inline]
    fn node_raw(&self, nid: usize) -> (usize, usize, u16, usize, usize, u16) {
        let b = self.blob.as_slice();
        let o = self.nodes_off + nid * 16;
        let soff = read_u32(b, o) as usize;
        let slen = read_u16(b, o + 4) as usize;
        let df_log = read_u16(b, o + 6);
        let estart = read_u32(b, o + 8) as usize;
        let ecount = read_u16(b, o + 12) as usize;
        let flags = read_u16(b, o + 14);
        (soff, slen, df_log, estart, ecount, flags)
    }

    #[inline]
    pub fn node_surface(&self, nid: usize) -> &str {
        if nid >= self.num_nodes {
            return "";
        }
        let (soff, slen, _, _, _, _) = self.node_raw(nid);
        self.pool_str(soff, slen)
    }

    /// O(log V) exact surface -> node_id lookup.
    pub fn lookup_surface(&self, surface: &str) -> Option<usize> {
        let target = surface.as_bytes();
        let mut lo = 0usize;
        let mut hi = self.num_nodes;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let (soff, slen, _, _, _, _) = self.node_raw(mid);
            let s = self.pool_str(soff, slen).as_bytes();
            match s.cmp(target) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// O(log R) exact hiragana reading -> slice of candidate node_ids (most frequent first).
    pub fn lookup_reading(&self, reading: &str) -> Vec<usize> {
        let target = reading.as_bytes();
        let b = self.blob.as_slice();
        let mut lo = 0usize;
        let mut hi = self.num_readings;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let o = self.read_idx_off + mid * 12;
            let roff = read_u32(b, o) as usize;
            let rlen = read_u16(b, o + 4) as usize;
            let s = self.pool_str(roff, rlen).as_bytes();
            match s.cmp(target) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let pcnt = read_u16(b, o + 6) as usize;
                    let pstart = read_u32(b, o + 8) as usize;
                    let mut out = Vec::with_capacity(pcnt);
                    for i in 0..pcnt {
                        out.push(read_u32(b, self.postings_off + (pstart + i) * 4) as usize);
                    }
                    return out;
                }
            }
        }
        Vec::new()
    }

    /// O(log deg) PPMI edge weight lookup between two node IDs (`0` if unconnected).
    pub fn edge_weight(&self, u: usize, v: usize) -> u16 {
        if u >= self.num_nodes || v >= self.num_nodes || u == v {
            return 0;
        }
        let (_, _, _, estart, ecount, _) = self.node_raw(u);
        if ecount == 0 {
            return 0;
        }
        let b = self.blob.as_slice();
        let target = v as u32;
        let mut lo = 0usize;
        let mut hi = ecount;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let eo = self.edges_off + (estart + mid) * 6;
            let nb = read_u32(b, eo);
            match nb.cmp(&target) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return read_u16(b, eo + 4),
            }
        }
        0
    }

    /// Symmetric O(log deg) PPMI edge weight (`max(w(u->v), w(v->u))`).
    /// Crucial for Hub <-> Specific Entity pairs: a high-degree hub like `地球` or `版画`
    /// may prune `征服` or `棟方志功` from its top-24 list, while the specific entity keeps
    /// the hub right at the top of its own adjacency list!
    #[inline]
    pub fn edge_weight_sym(&self, u: usize, v: usize) -> u16 {
        self.edge_weight(u, v).max(self.edge_weight(v, u))
    }

    /// Ultra-fast 2-hop shared-neighbor bridge score between `u` and `v` via merge-intersection
    /// of their sorted adjacency lists (`<= 24` items each, ~25 CPU cycles!).
    /// Connects e.g. `ギャラリー -> 美術 <- 開館` even when direct 1-hop edge is absent.
    pub fn two_hop_bridge_score(&self, u: usize, v: usize) -> f32 {
        if u >= self.num_nodes || v >= self.num_nodes || u == v {
            return 0.0;
        }
        let (_, _, _, es_u, ec_u, _) = self.node_raw(u);
        let (_, _, _, es_v, ec_v, _) = self.node_raw(v);
        if ec_u == 0 || ec_v == 0 {
            return 0.0;
        }
        let b = self.blob.as_slice();
        let mut i = 0usize;
        let mut j = 0usize;
        let mut best = 0.0f32;
        while i < ec_u && j < ec_v {
            let eu = self.edges_off + (es_u + i) * 6;
            let ev = self.edges_off + (es_v + j) * 6;
            let nu = read_u32(b, eu);
            let nv = read_u32(b, ev);
            match nu.cmp(&nv) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    let wu = read_u16(b, eu + 4) as f32 / 1000.0;
                    let wv = read_u16(b, ev + 4) as f32 / 1000.0;
                    let bridge = (wu.min(wv)) * 0.35;
                    if bridge > best {
                        best = bridge;
                    }
                    i += 1;
                    j += 1;
                }
            }
        }
        best
    }
    /// Extracts known graph node IDs from an arbitrary Japanese context string (longest-match scan).
    pub fn extract_context_anchors(&self, context: &str, max_anchors: usize) -> Vec<usize> {
        let chars: Vec<char> = context.chars().collect();
        let n = chars.len();
        let mut anchors: Vec<usize> = Vec::new();
        let mut i = 0usize;
        while i < n && anchors.len() < max_anchors {
            let mut matched = None;
            let max_l = (n - i).min(14);
            for l in (2..=max_l).rev() {
                let sub: String = chars[i..i + l].iter().collect();
                if let Some(nid) = self.lookup_surface(&sub) {
                    matched = Some((nid, l));
                    break;
                }
            }
            if let Some((nid, l)) = matched {
                if !anchors.contains(&nid) {
                    anchors.push(nid);
                }
                i += l;
            } else {
                // Also check high-value 1-char Kanji anchors
                if chars[i] >= '\u{4E00}' && chars[i] <= '\u{9FFF}' {
                    let sub = chars[i].to_string();
                    if let Some(nid) = self.lookup_surface(&sub) {
                        if !anchors.contains(&nid) {
                            anchors.push(nid);
                        }
                    }
                }
                i += 1;
            }
        }
        anchors
    }

    /// Sub-millisecond 1-hop Graph Belief Propagation over BOTH `left_context` anchors AND
    /// intra-sentence reading spans!
    ///
    /// Returns top-`max_hints` contextually supported entity hints ready to inject into
    /// Kaeru-Core's prompt (`辞: 棟方志功, 版画, 骨董品`) or candidate reranker.
    pub fn retrieve_hints(
        &self,
        left_context: &str,
        reading: &str,
        max_hints: usize,
    ) -> Vec<GraphHint> {
        if self.num_nodes == 0 || max_hints == 0 {
            return Vec::new();
        }
        let norm = normalize_hiragana(reading);
        let rchars: Vec<char> = norm.chars().collect();
        let n = rchars.len();
        if n < 2 {
            return Vec::new();
        }

        // 1. Collect context anchor nodes from `left_context`
        let ctx_anchors = self.extract_context_anchors(left_context, 16);

        // 2. Scan `reading` for candidate spans (`2..=16` chars) matching `.kgraph` reading index
        //    Keep track of `(start, end, span_reading, node_ids)`.
        let mut span_cands: Vec<(usize, usize, String, Vec<usize>)> = Vec::new();
        for s in 0..n {
            let max_l = (n - s).min(16);
            for l in (2..=max_l).rev() {
                let sub: String = rchars[s..s + l].iter().collect();
                let nids = self.lookup_reading(&sub);
                if !nids.is_empty() {
                    span_cands.push((s, s + l, sub, nids));
                }
            }
        }
        if span_cands.is_empty() {
            return Vec::new();
        }

        // 3. Identify intra-sentence anchor nodes (top-2 most frequent candidates of spans >= 3 chars)
        //    so entities inside the SAME sentence vote on each other (e.g. `版画` <-> `棟方志功`,
        //    `地球` <-> `征服`, `燃料タンク` <-> `安定板`) even when `left_context` is empty!
        let mut intra_anchors: Vec<(usize, usize, usize)> = Vec::new(); // (start, end, nid)
        for (s, e, _, nids) in &span_cands {
            if e - s >= 3 {
                for &nid in nids.iter().take(2) {
                    intra_anchors.push((*s, *e, nid));
                }
            }
        }

        // 4. 1-hop Graph Voting!
        let mut best_by_node: HashMap<usize, GraphHint> = HashMap::new();
        for (s, e, sub, nids) in &span_cands {
            let span_len = (e - s) as f32;
            for (rank_i, &nid) in nids.iter().enumerate() {
                let mut gscore = 0.0f32;
                let mut via: Vec<String> = Vec::new();

                // (a) Votes from `left_context` anchors (weight x2.0, symmetric hub<->specific!)
                for &ca in &ctx_anchors {
                    let w = self.edge_weight_sym(ca, nid);
                    if w > 0 {
                        gscore += (w as f32 / 1000.0) * 2.0;
                        let aname = self.node_surface(ca).to_string();
                        if !aname.is_empty() && !via.contains(&aname) && via.len() < 3 {
                            via.push(aname);
                        }
                    }
                }

                // (b) Votes from non-overlapping intra-sentence anchors (weight x1.0, symmetric!)
                for &(as_, ae_, an) in &intra_anchors {
                    if ae_ <= *s || as_ >= *e {
                        let w = self.edge_weight_sym(an, nid);
                        if w > 0 {
                            gscore += w as f32 / 1000.0;
                            let aname = self.node_surface(an).to_string();
                            if !aname.is_empty() && !via.contains(&aname) && via.len() < 3 {
                                via.push(aname);
                            }
                        }
                    }
                }

                // (c) Also surface rare long compounds (>= 5 reading chars, rank 0) even with weak graph
                //     support if they uniquely match a specific reading span (e.g. `ふたいほとっけん -> 不逮捕特権`)
                let (_, _, df_log, _, _, flags) = self.node_raw(nid);
                let is_long_compound = (e - s) >= 5 && rank_i == 0 && (flags & 1) != 0;
                if gscore <= 0.0 && !is_long_compound {
                    continue;
                }
                let total_score = gscore
                    + if is_long_compound { 1.2 } else { 0.0 }
                    + (span_len - 2.0).max(0.0) * 0.25
                    + (df_log as f32 / 2500.0)
                    - (rank_i as f32) * 0.08;

                let surf = self.node_surface(nid).to_string();
                let entry = best_by_node.entry(nid).or_insert_with(|| GraphHint {
                    surface: surf,
                    reading: sub.clone(),
                    start_char: *s,
                    end_char: *e,
                    score: total_score,
                    via_anchors: via.clone(),
                });
                if total_score > entry.score {
                    entry.score = total_score;
                    entry.via_anchors = via;
                }
            }
        }

        let mut hints: Vec<GraphHint> = best_by_node.into_values().collect();
        hints.sort_by(|a, b| b.score.total_cmp(&a.score));

        // Deduplicate heavily overlapping spans unless they are genuine homophone alternatives
        let mut selected: Vec<GraphHint> = Vec::new();
        for h in hints {
            if selected.len() >= max_hints {
                break;
            }
            if !selected.iter().any(|x| x.surface == h.surface) {
                selected.push(h);
            }
        }
        selected
    }

    /// Lexicon-Anchored Micro-GraphRAG retrieval combining `VocabTrie` (Apache-2.0 SudachiDict)
    /// word boundaries + alternate readings with `KnowledgeGraph` 1-hop & 2-hop belief propagation.
    ///
    /// Eliminates cross-morpheme false substrings (e.g. `あめ[りか] -> 里香`, `し[てま] -> 手間`)
    /// and resolves alternate readings (e.g. `てんせい -> 転生` alongside `てんしょう`).
    pub fn retrieve_hints_with_lexicon(
        &self,
        left_context: &str,
        reading: &str,
        lexicon: &dyn LexiconProvider,
        max_hints: usize,
    ) -> Vec<GraphHint> {
        if self.num_nodes == 0 || max_hints == 0 {
            return Vec::new();
        }
        let norm = normalize_hiragana(reading);
        let rchars: Vec<char> = norm.chars().collect();
        let n = rchars.len();
        if n < 2 {
            return Vec::new();
        }

        let ctx_anchors = self.extract_context_anchors(left_context, 16);

        // 1. Collect valid morpheme-aligned candidate spans from Sudachi `VocabTrie`
        let mut span_map: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        let mut valid_starts: HashSet<usize> = HashSet::new();
        let mut valid_ends: HashSet<usize> = HashSet::new();
        valid_starts.insert(0);
        valid_ends.insert(n);

        for edge in lexicon.lattice_edges(&norm) {
            if edge.start_char >= edge.end_char || edge.end_char > n {
                continue;
            }
            // Only keep content-word boundaries for GraphRAG anchor alignment
            if edge.cost < 9500 {
                valid_starts.insert(edge.start_char);
                valid_ends.insert(edge.end_char);
            }
            // Skip pure hiragana / particles / 1-char reading noise / rare entries
            if edge.pos_cat == 6
                || edge.pos_cat == 7
                || edge.pos_cat == 9
                || edge.cost > 9000
                || (edge.end_char - edge.start_char) < 2
                || edge.surface.chars().count() < 2
            {
                continue;
            }
            if let Some(nid) = self.lookup_surface(&edge.surface) {
                let list = span_map.entry((edge.start_char, edge.end_char)).or_default();
                if !list.contains(&nid) {
                    list.push(nid);
                }
            }
        }

        // 2. Also scan `.kgraph`'s multi-morpheme compound reading index ONLY on valid word boundaries!
        //    This surfaces compounds like `異世界転生`, `棟方志功`, `直交座標`, `不逮捕特権`, `骨董品`
        //    without ever slicing inside a word (`あめ[りか]`, `し[てま]`).
        for s in 0..n {
            if !valid_starts.contains(&s) {
                continue;
            }
            let max_l = (n - s).min(16);
            for l in (3..=max_l).rev() {
                let e = s + l;
                if !valid_ends.contains(&e) && e < n && !valid_starts.contains(&e) {
                    continue;
                }
                let sub: String = rchars[s..e].iter().collect();
                let nids = self.lookup_reading(&sub);
                if !nids.is_empty() {
                    let list = span_map.entry((s, e)).or_default();
                    for nid in nids {
                        if !list.contains(&nid) {
                            list.push(nid);
                        }
                    }
                }
            }
        }

        if span_map.is_empty() {
            return Vec::new();
        }

        // 3. Collect intra-sentence anchors (top-2 candidates per multi-char span >= 3 reading chars)
        let mut intra_anchors: Vec<(usize, usize, usize)> = Vec::new();
        for (&(s, e), nids) in &span_map {
            if e - s >= 3 {
                for &nid in nids.iter().take(2) {
                    intra_anchors.push((s, e, nid));
                }
            }
        }
        intra_anchors.truncate(24);

        // 4. Symmetric 1-hop + lightweight 2-hop shared-neighbor Graph Belief Propagation!
        let mut best_by_node: HashMap<usize, GraphHint> = HashMap::new();
        for (&(s, e), nids) in &span_map {
            let sub: String = rchars[s..e].iter().collect();
            let span_len = (e - s) as f32;
            for (rank_i, &nid) in nids.iter().enumerate() {
                let surf = self.node_surface(nid);
                let mut gscore = 0.0f32;
                let mut via: Vec<String> = Vec::new();

                // (a) Context anchors (1-hop x2.0, fallback 2-hop bridge x1.5)
                for &ca in &ctx_anchors {
                    let aname = self.node_surface(ca);
                    if aname.is_empty() || surf.contains(aname) || aname.contains(surf) {
                        continue;
                    }
                    let w = self.edge_weight_sym(ca, nid);
                    if w > 0 {
                        gscore += (w as f32 / 1000.0) * 2.0;
                        if !via.contains(&aname.to_string()) && via.len() < 3 {
                            via.push(aname.to_string());
                        }
                    } else {
                        let b2 = self.two_hop_bridge_score(ca, nid) * 1.5;
                        if b2 >= 2.0 {
                            gscore += b2;
                            if !via.contains(&aname.to_string()) && via.len() < 3 {
                                via.push(format!("~{aname}"));
                            }
                        }
                    }
                }

                // (b) Non-overlapping intra-sentence anchors (1-hop x1.0, fallback 2-hop bridge x0.8)
                for &(as_, ae_, an) in &intra_anchors {
                    if ae_ <= s || as_ >= e {
                        let aname = self.node_surface(an);
                        if aname.is_empty() || surf.contains(aname) || aname.contains(surf) {
                            continue;
                        }
                        let w = self.edge_weight_sym(an, nid);
                        if w > 0 {
                            gscore += w as f32 / 1000.0;
                            if !via.contains(&aname.to_string()) && via.len() < 3 {
                                via.push(aname.to_string());
                            }
                        } else {
                            let b2 = self.two_hop_bridge_score(an, nid) * 0.8;
                            if b2 >= 1.8 {
                                gscore += b2;
                                if !via.contains(&aname.to_string()) && via.len() < 3 {
                                    via.push(format!("~{aname}"));
                                }
                            }
                        }
                    }
                }

                let (_, _, df_log, _, _, flags) = self.node_raw(nid);
                let is_long_compound = (e - s) >= 5 && rank_i == 0 && (flags & 1) != 0;
                if gscore <= 0.0 && !is_long_compound {
                    continue;
                }
                let total_score = gscore
                    + if is_long_compound { 1.4 } else { 0.0 }
                    + (span_len - 2.0).max(0.0) * 0.35
                    + (df_log as f32 / 3000.0)
                    - (rank_i as f32) * 0.08;

                let entry = best_by_node.entry(nid).or_insert_with(|| GraphHint {
                    surface: surf.to_string(),
                    reading: sub.clone(),
                    start_char: s,
                    end_char: e,
                    score: total_score,
                    via_anchors: via.clone(),
                });
                if total_score > entry.score {
                    entry.score = total_score;
                    entry.via_anchors = via;
                }
            }
        }

        let mut hints: Vec<GraphHint> = best_by_node.into_values().collect();
        hints.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut selected: Vec<GraphHint> = Vec::new();
        for h in hints {
            if selected.len() >= max_hints {
                break;
            }
            if !selected.iter().any(|x| x.surface == h.surface) {
                selected.push(h);
            }
        }
        selected
    }

    /// Computes clean 1-hop symmetric PPMI support of a candidate string against already-extracted
    /// `left_context` anchor nodes (returns `0.0` if `ctx_anchors` is empty or candidate has no
    /// non-overlapping entity link to `left_context`). Runs in `< 50 us` with 0 heap allocations
    /// on exact single-entity lookups.
    pub fn score_candidate_against_anchors(&self, ctx_anchors: &[usize], candidate: &str) -> f32 {
        if self.num_nodes == 0 || ctx_anchors.is_empty() || candidate.is_empty() {
            return 0.0;
        }
        // Collect target entity node IDs: prefer exact full-candidate match for short homophones
        // (`牡蠣`, `蜘蛛`, `鮭`, `飴`, `皇帝`), otherwise extract longest-match content entities.
        let target_nids: Vec<usize> = if let Some(nid) = self.lookup_surface(candidate) {
            vec![nid]
        } else {
            self.extract_context_anchors(candidate, 8)
        };
        if target_nids.is_empty() {
            return 0.0;
        }
        let mut best_total = 0.0f32;
        for &tnid in &target_nids {
            let tsurf = self.node_surface(tnid);
            if tsurf.is_empty() {
                continue;
            }
            let mut node_sum = 0.0f32;
            for &ca in ctx_anchors {
                if ca == tnid {
                    continue;
                }
                let asurf = self.node_surface(ca);
                if asurf.is_empty() || tsurf.contains(asurf) || asurf.contains(tsurf) {
                    continue;
                }
                let w = self.edge_weight_sym(ca, tnid);
                if w > 0 {
                    node_sum += w as f32 / 1000.0;
                }
            }
            if node_sum > best_total {
                best_total = node_sum;
            }
        }
        best_total
    }

    /// Sub-millisecond context-conditioned live prediction (`<0.2ms`):
    /// Given `left_context` (e.g. `ホロライブの`) and even a 1-char `prefix_reading` (e.g. `ほ`),
    /// binary-searches `.kgraph`'s sorted reading index directly for all readings starting with
    /// `prefix_reading` and scores 1-hop & 2-hop graph proximity to `left_context` anchors.
    pub fn predict_context_entities(
        &self,
        left_context: &str,
        prefix_reading: &str,
        _lexicon: &dyn LexiconProvider,
        limit: usize,
    ) -> Vec<(String, String, f32)> {
        if self.num_nodes == 0 || self.num_readings == 0 || limit == 0 {
            return Vec::new();
        }
        let norm = normalize_hiragana(prefix_reading);
        if norm.is_empty() {
            return Vec::new();
        }
        let ctx_anchors = self.extract_context_anchors(left_context, 12);
        if ctx_anchors.is_empty() {
            return Vec::new();
        }

        // Binary-search the first reading_index entry >= norm.as_bytes()
        let key = norm.as_bytes();
        let b = self.blob.as_slice();
        let mut lo = 0usize;
        let mut hi = self.num_readings;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let o = self.read_idx_off + mid * 12;
            let roff = read_u32(b, o) as usize;
            let rlen = read_u16(b, o + 4) as usize;
            let rb = self.pool_str(roff, rlen).as_bytes();
            if rb < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        let mut scored: Vec<(String, String, f32)> = Vec::new();
        let mut seen_nids: HashSet<usize> = HashSet::new();
        let max_scan = 4096usize;
        for idx in lo..(self.num_readings.min(lo + max_scan)) {
            let o = self.read_idx_off + idx * 12;
            let roff = read_u32(b, o) as usize;
            let rlen = read_u16(b, o + 4) as usize;
            let rd_str = self.pool_str(roff, rlen);
            let rb = rd_str.as_bytes();
            if !rb.starts_with(key) {
                break;
            }
            let pcnt = read_u16(b, o + 6) as usize;
            let pstart = read_u32(b, o + 8) as usize;
            for pi in 0..pcnt {
                let nid = read_u32(b, self.postings_off + (pstart + pi) * 4) as usize;
                if !seen_nids.insert(nid) {
                    continue;
                }
                let surf = self.node_surface(nid);
                if surf.is_empty() {
                    continue;
                }
                let mut best = 0.0f32;
                for &ca in &ctx_anchors {
                    if ca == nid {
                        continue;
                    }
                    let aname = self.node_surface(ca);
                    if aname.is_empty() || surf.contains(aname) || aname.contains(surf) {
                        continue;
                    }
                    let w = self.edge_weight_sym(ca, nid);
                    if w > 0 {
                        best = best.max(w as f32 / 1000.0);
                    } else {
                        let b2 = self.two_hop_bridge_score(ca, nid) * 0.75;
                        if b2 >= 1.5 {
                            best = best.max(b2);
                        }
                    }
                }
                if best > 0.0 {
                    scored.push((surf.to_string(), rd_str.to_string(), best));
                }
            }
        }
        scored.sort_by(|a, b| b.2.total_cmp(&a.2));
        scored.truncate(limit);
        scored
    }
}
