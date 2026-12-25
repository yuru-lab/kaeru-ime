//! Pure-Rust Japanese Clause Chunker & Bunsetsu Segmenter for Kaeru v2.
//!
//! 1. `split_reading_chunks`: Splits long readings (>36 chars) into natural clause chunks
//!    at punctuation and particle boundaries so Kaeru v2 converts 100–256+ char sentences
//!    smoothly without timeouts or context overflow.
//! 2. `segment_surface`: Aligns a converted surface back to its reading spans using
//!    `KanjiReadingsTable` + DP and groups them into natural Japanese bunsetsu segments
//!    for interactive `Left/Right` focus and `Shift+Left/Right` boundary resizing.
use crate::lexicon::KanjiReadingsTable;
use crate::personal::PersonalIndex;
use crate::reading_cursor::is_kanji;
use crate::typo::normalize_hiragana;

/// Single particles that can follow a noun. Other endings depend on the operation.
pub fn is_noun_particle(c: char) -> bool {
    matches!(c, 'は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'の' | 'へ' | 'も')
}

#[inline]
fn is_hiragana(c: char) -> bool {
    let o = c as u32;
    (0x3041..=0x3096).contains(&o) || c == 'ー'
}

#[inline]
fn is_katakana(c: char) -> bool {
    let o = c as u32;
    (0x30A1..=0x30F6).contains(&o)
}

#[inline]
fn kana_to_hira(c: char) -> char {
    let o = c as u32;
    if (0x30A1..=0x30F6).contains(&o) {
        char::from_u32(o - 0x60).unwrap_or(c)
    } else {
        c
    }
}

#[inline]
fn is_clause_punct(c: char) -> bool {
    matches!(c, '。' | '、' | '！' | '？' | '!' | '?' | ',' | '.' | '\n')
}

#[inline]
fn is_content_starter(c: char) -> bool {
    is_kanji(c)
        || is_katakana(c)
        || c.is_ascii_alphanumeric()
        || ('０'..='９').contains(&c)
        || ('Ａ'..='Ｚ').contains(&c)
        || ('ａ'..='ｚ').contains(&c)
        || matches!(c, '「' | '『' | '（' | '(' | '[' | '【' | '《')
}

/// Splits a long hiragana reading into natural clause chunks of at most ~`max_chunk_chars`.
/// Concatenating all returned chunks is guaranteed to equal `reading`.
pub fn split_reading_chunks(reading: &str, max_chunk_chars: usize) -> Vec<String> {
    let chars: Vec<char> = reading.chars().collect();
    let max_len = max_chunk_chars.max(12);
    if chars.len() <= max_len {
        return vec![reading.to_string()];
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    let min_split = (max_len / 3).max(8);

    while start < chars.len() {
        let rem = chars.len() - start;
        if rem <= max_len {
            chunks.push(chars[start..].iter().collect());
            break;
        }
        let end_limit = (start + max_len).min(chars.len());
        let search_start = (start + min_split).min(end_limit);

        // 1. Prefer splitting right after punctuation (`、`, `。`, `！`, `？`, `\n`)
        let mut split_at: Option<usize> = None;
        for i in (search_start..=end_limit).rev() {
            if i > start && is_clause_punct(chars[i - 1]) {
                split_at = Some(i);
                break;
            }
        }

        // 2. Next prefer splitting after 2-char clause connectives (`から`, `ので`, `けど`, `まで`, `より`, `など`, `ため`)
        if split_at.is_none() {
            const TWO_CHAR_CONNECTIVES: &[&[char]] = &[
                &['か', 'ら'],
                &['の', 'で'],
                &['け', 'ど'],
                &['ま', 'で'],
                &['よ', 'り'],
                &['な', 'ど'],
                &['た', 'め'],
                &['て', 'は'],
                &['で', 'は'],
                &['に', 'は'],
                &['と', 'は'],
                &['で', 'も'],
            ];
            for i in (search_start..=end_limit).rev() {
                if i >= start + 2 {
                    let pair = &chars[i - 2..i];
                    if TWO_CHAR_CONNECTIVES.contains(&pair) {
                        split_at = Some(i);
                        break;
                    }
                }
            }
        }

        // 3. Next prefer splitting after single particles (`は`, `が`, `を`, `に`, `で`, `と`, `も`, `へ`, `て`, `の`)
        if split_at.is_none() {
            for i in (search_start..=end_limit).rev() {
                let prev = chars[i - 1];
                let next = chars.get(i).copied();
                let next_is_small = matches!(
                    next,
                    Some('ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ー')
                );
                if !next_is_small && (is_noun_particle(prev) || prev == 'て') {
                    split_at = Some(i);
                    break;
                }
            }
        }

        // 4. Safe fallback at `end_limit` avoiding small kana/prolonged mark at start of next chunk
        let mut cut = split_at.unwrap_or(end_limit);
        while cut > start + 4
            && matches!(
                chars.get(cut),
                Some('ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ー' | 'ん')
            )
        {
            cut -= 1;
        }
        if cut <= start {
            cut = end_limit;
        }
        chunks.push(chars[start..cut].iter().collect());
        start = cut;
    }

    chunks
}

/// Morpheme-boundary-aware chunk splitter backed by the Apache-2.0 SudachiDict `LexiconProvider`.
/// Runs a fast (~40us) 1-best Viterbi segmentation over `reading` so long inputs are split strictly
/// at true punctuation / particle / morpheme boundaries and NEVER sliced mid-word (preventing
/// split corruptions like `で|じたる` -> `でジタル`, `しゅうたいせいて|きな` -> `集大成手きな`).
pub fn split_reading_chunks_with_lexicon(
    reading: &str,
    max_chunk_chars: usize,
    lexicon: &dyn crate::lexicon::LexiconProvider,
) -> Vec<String> {
    let chars: Vec<char> = reading.chars().collect();
    let n = chars.len();
    let max_len = max_chunk_chars.max(12);
    if n <= max_len {
        return vec![reading.to_string()];
    }

    // Normalize katakana -> hiragana for dictionary edge lookup (keeping exact char indices)
    let lookup_hira: String = chars
        .iter()
        .map(|&c| {
            let u = c as u32;
            if (0x30A1..=0x30F6).contains(&u) {
                char::from_u32(u - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();

    // Collect edges ending at each char position for fast 1-best Viterbi DP.
    // Tuple: (start_char, adjusted_wcost, pos_cat)
    let mut incoming: Vec<Vec<(usize, i64, u8)>> = vec![Vec::new(); n + 1];
    for edge in lexicon.lattice_edges(&lookup_hira) {
        if edge.end_char <= n && edge.start_char < edge.end_char {
            let span = (edge.end_char - edge.start_char) as i64;
            let adjusted = (edge.cost as i64) - (span - 1) * 450;
            incoming[edge.end_char].push((edge.start_char, adjusted, edge.pos_cat));
        }
    }
    // Always add 1-char fallback edges so DP is guaranteed connected even on rare symbols.
    for (i, &ch) in chars.iter().enumerate() {
        let is_punct = is_clause_punct(ch)
            || matches!(ch, '（' | '）' | '「' | '」' | '・' | 'ー');
        incoming[i + 1].push((i, if is_punct { 500 } else { 11_500 }, if is_punct { 9 } else { 0 }));
    }

    #[inline]
    fn viterbi_trans(prev_pos: u8, next_pos: u8) -> i64 {
        match (prev_pos, next_pos) {
            (255, 6 | 7) => 2200,
            (255, _) => 0,
            (1 | 2, 6) => -600,
            (1 | 2, 7) => -200,
            (1 | 2, 8) => -550,
            (1 | 2, 1 | 2) => 150,
            (3 | 4, 7) => -700,
            (3 | 4, 6) => -400,
            (3 | 4, 3) => 100,
            (6, 1..=5) => -400,
            (6, 6) => 300,
            (7, 6 | 9 | 7) => -300,
            (8, 6 | 7) => -500,
            (8, 1..=3) => -200,
            (9, _) | (_, 9) => -100,
            _ => 200,
        }
    }

    // Track best (cost, prev_char, pos_cat) at each char position
    let mut best_cost = vec![i64::MAX / 4; n + 1];
    let mut prev_pos_idx = vec![0usize; n + 1];
    let mut end_pos_cat = vec![255u8; n + 1];
    best_cost[0] = 0;

    for end in 1..=n {
        let mut bc = i64::MAX / 4;
        let mut bp = end - 1;
        let mut bcat = 0u8;
        for &(start, wcost, pos_cat) in &incoming[end] {
            let prev_c = best_cost[start];
            if prev_c >= i64::MAX / 8 {
                continue;
            }
            let cand = prev_c + wcost + viterbi_trans(end_pos_cat[start], pos_cat);
            if cand < bc {
                bc = cand;
                bp = start;
                bcat = pos_cat;
            }
        }
        best_cost[end] = bc;
        prev_pos_idx[end] = bp;
        end_pos_cat[end] = bcat;
    }

    // Backtrack Viterbi 1-best path to mark true morpheme & clause boundaries
    let mut is_morph_boundary = vec![false; n + 1];
    let mut is_clause_boundary = vec![false; n + 1];
    let mut cur = n;
    while cur > 0 {
        let prev = prev_pos_idx[cur];
        let cat = end_pos_cat[cur];
        is_morph_boundary[cur] = true;
        if matches!(cat, 6 | 7 | 9) {
            // Guard against spurious 1-char particle `て` after a noun or before `き` (`〜的な`),
            // and 1-char `で` before `じたる` (`デジタル`), which should never split a word.
            let is_spurious_te = cur - prev == 1
                && chars[prev] == 'て'
                && (matches!(end_pos_cat[prev], 1 | 2) || chars.get(cur) == Some(&'き'));
            if !is_spurious_te {
                // Particle (6), Auxiliary (7), or Symbol/Punct (9) -> safe clause-ending boundary
                is_clause_boundary[cur] = true;
            }
        }
        if prev >= cur {
            break;
        }
        cur = prev;
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    let min_split = (max_len / 3).max(8);

    while start < n {
        let rem = n - start;
        if rem <= max_len {
            chunks.push(chars[start..].iter().collect());
            break;
        }
        let end_limit = (start + max_len).min(n);
        let search_start = (start + min_split).min(end_limit);

        // 1. Clause punctuation (`、`, `。`, `！`, `？`, `\n`)
        let mut split_at: Option<usize> = None;
        for i in (search_start..=end_limit).rev() {
            if i > start && is_clause_punct(chars[i - 1]) {
                split_at = Some(i);
                break;
            }
        }

        // 2. True Viterbi particle / auxiliary / punctuation boundary (never mid-word!)
        if split_at.is_none() {
            for i in (search_start..=end_limit).rev() {
                if is_clause_boundary[i] {
                    split_at = Some(i);
                    break;
                }
            }
        }

        // 3. Any true Viterbi morpheme boundary (guaranteed not to slice inside a word)
        if split_at.is_none() {
            for i in (search_start..=end_limit).rev() {
                if is_morph_boundary[i] {
                    split_at = Some(i);
                    break;
                }
            }
        }

        // 4. Safe fallback if a single unknown run exceeded `max_len`
        let mut cut = split_at.unwrap_or(end_limit);
        while cut > start + 4
            && matches!(
                chars.get(cut),
                Some('ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ー' | 'ん')
            )
        {
            cut -= 1;
        }
        if cut <= start {
            cut = end_limit;
        }
        chunks.push(chars[start..cut].iter().collect());
        start = cut;
    }

    chunks
}

fn digit_readings(c: char) -> &'static [&'static str] {
    match c {
        '0' | '０' => &["0", "ぜろ", "れい", "まる"],
        '1' | '１' => &["1", "いち", "いっ", "ひと", "ついたち"],
        '2' | '２' => &["2", "に", "ふた", "ふつ"],
        '3' | '３' => &["3", "さん", "み", "みっ"],
        '4' | '４' => &["4", "よん", "し", "よ", "よっ"],
        '5' | '５' => &["5", "ご", "いつ"],
        '6' | '６' => &["6", "ろく", "ろっ", "む", "むっ"],
        '7' | '７' => &["7", "なな", "しち", "なの"],
        '8' | '８' => &["8", "はち", "はっ", "や", "やっ", "よう"],
        '9' | '９' => &["9", "きゅう", "く", "ここの"],
        _ => &[],
    }
}

fn match_slice_hira(rchars: &[char], pos: usize, pattern: &str) -> Option<usize> {
    let mut k = 0usize;
    for pc in pattern.chars() {
        let rc = *rchars.get(pos + k)?;
        if kana_to_hira(rc) != kana_to_hira(pc) {
            return None;
        }
        k += 1;
    }
    if k > 0 {
        Some(k)
    } else {
        None
    }
}

/// Aligns `surface` to `reading` into atomic `(reading_span, surface_span)` units, then
/// groups them into natural Japanese bunsetsu segments.
///
/// Guarantees:
/// - `result.iter().map(|(r, _)| r.as_str()).collect::<String>() == reading`
/// - `result.iter().map(|(_, s)| s.as_str()).collect::<String>() == surface`
pub fn segment_surface(
    reading: &str,
    surface: &str,
    kanji: &KanjiReadingsTable,
    personal: Option<&PersonalIndex>,
) -> Vec<(String, String)> {
    let rchars: Vec<char> = reading.chars().collect();
    let schars: Vec<char> = surface.chars().collect();
    let n = rchars.len();
    let m = schars.len();
    if n == 0 || m == 0 {
        return vec![(reading.to_string(), surface.to_string())];
    }
    if n <= 4 && !rchars.iter().any(|&c| is_clause_punct(c)) {
        return vec![(reading.to_string(), surface.to_string())];
    }
    let norm_r = normalize_hiragana(reading);
    if let Some(p) = personal {
        if p.is_authorized_pair(&norm_r, surface) {
            return vec![(reading.to_string(), surface.to_string())];
        }
    }

    // DP table: dp[i][j] = min alignment cost matching surface[..i] to reading[..j]
    // back[i][j] = (prev_i, prev_j)
    let inf = 1e9f32;
    let cols = n + 1;
    let mut dp = vec![inf; (m + 1) * cols];
    let mut back: Vec<(u16, u16)> = vec![(0, 0); (m + 1) * cols];
    dp[0] = 0.0;

    let relax = |dp: &mut [f32],
                     back: &mut [(u16, u16)],
                     ni: usize,
                     nj: usize,
                     pi: usize,
                     pj: usize,
                     cost: f32| {
        let idx = ni * cols + nj;
        if cost < dp[idx] {
            dp[idx] = cost;
            back[idx] = (pi as u16, pj as u16);
        }
    };

    for i in 0..m {
        let sc = schars[i];
        for j in 0..=n {
            let base = dp[i * cols + j];
            if base >= inf * 0.5 {
                continue;
            }

            // 1. Multi-char compound / jukujikun reading match (2..=6 surface chars)
            if is_kanji(sc) || sc.is_ascii_alphabetic() {
                let max_clen = (m - i).min(6);
                let mut buf = String::new();
                buf.push(sc);
                for clen in 2..=max_clen {
                    buf.push(schars[i + clen - 1]);
                    for r in kanji.multi_readings(&buf) {
                        if let Some(rlen) = match_slice_hira(&rchars, j, r) {
                            relax(&mut dp, &mut back, i + clen, j + rlen, i, j, base + 0.05);
                        }
                    }
                }
            }

            // 2. Exact kana / punctuation / ASCII char match
            if j < n {
                let rc = rchars[j];
                if kana_to_hira(sc) == kana_to_hira(rc)
                    || (is_clause_punct(sc) && is_clause_punct(rc))
                {
                    relax(&mut dp, &mut back, i + 1, j + 1, i, j, base);
                }
            }

            // 3. Kanji single-char reading match via KanjiReadingsTable
            if is_kanji(sc) {
                for r in kanji.single_readings(sc) {
                    if let Some(rlen) = match_slice_hira(&rchars, j, r) {
                        relax(&mut dp, &mut back, i + 1, j + rlen, i, j, base + 0.1);
                    }
                    // Also allow sokuon truncation on last char (e.g. がく -> がっ)
                    let rc_vec: Vec<char> = r.chars().collect();
                    if rc_vec.len() >= 2 && j + rc_vec.len() <= n {
                        let mut pref_ok = true;
                        for k in 0..rc_vec.len() - 1 {
                            if kana_to_hira(rchars[j + k]) != kana_to_hira(rc_vec[k]) {
                                pref_ok = false;
                                break;
                            }
                        }
                        if pref_ok && rchars[j + rc_vec.len() - 1] == 'っ' {
                            relax(
                                &mut dp,
                                &mut back,
                                i + 1,
                                j + rc_vec.len(),
                                i,
                                j,
                                base + 0.15,
                            );
                        }
                    }
                }
            } else if sc == '々' && i > 0 {
                let prev_k = schars[i - 1];
                for r in kanji.single_readings(prev_k) {
                    if let Some(rlen) = match_slice_hira(&rchars, j, r) {
                        relax(&mut dp, &mut back, i + 1, j + rlen, i, j, base + 0.1);
                    }
                }
            } else {
                // Digit readings
                for r in digit_readings(sc) {
                    if let Some(rlen) = match_slice_hira(&rchars, j, r) {
                        relax(&mut dp, &mut back, i + 1, j + rlen, i, j, base + 0.1);
                    }
                }
            }

            // 4. Bounded fallback transitions (for rendaku, typo fixes, ASCII acronyms, or unseen kun-yomi)
            // Keep penalty high so real reading matches always dominate, while guaranteeing reachability!
            let max_step = if is_kanji(sc) || sc.is_ascii_alphanumeric() {
                4
            } else {
                2
            };
            for rlen in 1..=max_step {
                if j + rlen <= n {
                    let pen = if is_kanji(sc) {
                        1.5 + 0.25 * (rlen as f32)
                    } else if rlen == 1 {
                        2.5
                    } else {
                        3.5 + 0.5 * (rlen as f32)
                    };
                    relax(&mut dp, &mut back, i + 1, j + rlen, i, j, base + pen);
                }
            }
            // Rare: surface char consumes 0 reading chars (e.g., inserted punctuation or multi-kanji typo)
            relax(&mut dp, &mut back, i + 1, j, i, j, base + 4.5);
        }
    }

    if dp[m * cols + n] >= inf * 0.5 {
        return vec![(reading.to_string(), surface.to_string())];
    }

    // Reconstruct atomic (reading_span, surface_span) units
    let mut units: Vec<(String, String)> = Vec::new();
    let mut ci = m;
    let mut cj = n;
    while ci > 0 || cj > 0 {
        let (pi, pj) = back[ci * cols + cj];
        let pi = pi as usize;
        let pj = pj as usize;
        if pi == ci && pj == cj {
            return vec![(reading.to_string(), surface.to_string())];
        }
        let r_unit: String = rchars[pj..cj].iter().collect();
        let s_unit: String = schars[pi..ci].iter().collect();
        units.push((r_unit, s_unit));
        ci = pi;
        cj = pj;
    }
    units.reverse();

    // Group atomic units into natural Japanese bunsetsu segments
    let mut segments: Vec<(String, String)> = Vec::new();
    let mut cur_r = String::new();
    let mut cur_s = String::new();
    let mut seen_hira_tail = false;

    for (u_r, u_s) in units {
        let first_s = u_s.chars().next();
        let last_s = u_s.chars().last();

        // Start a new bunsetsu when transitioning from hiragana/punctuation tail into a new content word
        let starts_new = if cur_s.is_empty() || cur_r.is_empty() {
            false
        } else if cur_s.chars().last().is_some_and(is_clause_punct) {
            true
        } else if seen_hira_tail && first_s.is_some_and(is_content_starter) {
            // Don't split polite prefixes `お`/`ご` away from their noun (`お仕事`, `ご確認`)
            let is_polite_prefix = matches!(cur_s.as_str(), "お" | "ご");
            !is_polite_prefix
        } else {
            false
        };

        if starts_new && !u_r.is_empty() {
            segments.push((std::mem::take(&mut cur_r), std::mem::take(&mut cur_s)));
            seen_hira_tail = false;
        }

        cur_r.push_str(&u_r);
        cur_s.push_str(&u_s);

        if last_s.is_some_and(|c| is_hiragana(c) && c != 'ー') {
            seen_hira_tail = true;
        } else if last_s.is_some_and(is_content_starter) {
            seen_hira_tail = false;
        }

        // Punctuation finishes a bunsetsu immediately if it already has reading content
        if last_s.is_some_and(is_clause_punct) && !cur_r.is_empty() {
            segments.push((std::mem::take(&mut cur_r), std::mem::take(&mut cur_s)));
            seen_hira_tail = false;
        }
    }
    if !cur_r.is_empty() || !cur_s.is_empty() {
        if cur_r.is_empty() {
            if let Some(last) = segments.last_mut() {
                last.1.push_str(&cur_s);
            } else {
                segments.push((cur_r, cur_s));
            }
        } else {
            segments.push((cur_r, cur_s));
        }
    }

    // Merge any tiny orphan 1-char particle/punctuation segment if it ended up with empty reading
    let mut cleaned: Vec<(String, String)> = Vec::with_capacity(segments.len());
    for (r, s) in segments {
        if r.is_empty() {
            if let Some(last) = cleaned.last_mut() {
                last.1.push_str(&s);
            }
        } else {
            cleaned.push((r, s));
        }
    }

    if cleaned.is_empty() {
        return vec![(reading.to_string(), surface.to_string())];
    }

    // Final invariant verification
    let check_r: String = cleaned.iter().map(|(r, _)| r.as_str()).collect();
    let check_s: String = cleaned.iter().map(|(_, s)| s.as_str()).collect();
    if check_r != reading || check_s != surface {
        return vec![(reading.to_string(), surface.to_string())];
    }
    cleaned
}
