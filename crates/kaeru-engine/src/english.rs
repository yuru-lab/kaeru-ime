//! Lightweight Pure-Rust English spell-correction and contextual prefix completion.
//!
//! 100% data-driven (zero hardcoded English word lists in Rust): loads frequency unigrams
//! (`english_freq.tsv`) and bigrams (`english_bigram.tsv`) compiled from MIT-licensed
//! SymSpell frequency tables (~3.3 MB on disk, ~6 MiB RAM, `< 0.2 ms` query latency).
use std::collections::HashMap;
use std::path::Path;

#[inline]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Optimal String Alignment (Damerau-Levenshtein) distance with adjacent transposition = 1.
pub fn damerau_levenshtein(a: &[u8], b: &[u8]) -> usize {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev2 = vec![0usize; m + 1];
    let mut prev1: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];
    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            curr[j] = v;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    prev1[m]
}

fn apply_case_like(orig: &str, replacement: &str) -> String {
    let mut chars = orig.chars();
    let Some(first) = chars.next() else {
        return replacement.to_string();
    };
    if orig.len() > 1 && orig.chars().all(|c| !c.is_ascii_lowercase()) {
        return replacement.to_ascii_uppercase();
    }
    if first.is_ascii_uppercase() {
        let mut out = String::with_capacity(replacement.len());
        let mut rchars = replacement.chars();
        if let Some(rf) = rchars.next() {
            out.push(rf.to_ascii_uppercase());
            out.push_str(rchars.as_str());
        }
        return out;
    }
    replacement.to_string()
}

fn last_alpha_word(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_alphabetic())
        .rev()
        .find(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
}

/// Compact Pure-Rust English spell-checker (SymSpell hashed delete-1 index) & bigram predictor.
pub struct EnglishAssist {
    /// Words sorted alphabetically for `O(log N)` prefix range lookup: `(word, log_freq)`.
    words_alpha: Vec<(String, f32)>,
    /// Exact lowercase word -> index into `words_alpha`.
    word_to_idx: HashMap<String, u32>,
    /// Sorted flat `(fnv1a_64(delete_1(word)), word_idx)` for top frequent words (~2.5 MiB).
    del1_index: Vec<(u64, u32)>,
    /// `(prev_word_idx, next_word_idx) -> log_count` bigram table.
    bigrams: HashMap<(u32, u32), f32>,
    /// Optional real human misspelling direct lookup (`typo_lower -> correct_lower`) loaded from
    /// `english_typos.tsv` (only consulted when `typo_lower` is NOT in `word_to_idx`).
    human_typos: HashMap<String, String>,
}

impl EnglishAssist {
    /// Loads `english_freq.tsv` (plus optional `english_bigram.tsv`, `english_extra_freq.tsv`,
    /// `english_extra_bigram.tsv`, and `english_typos.tsv`) from `lexicon_dir`.
    pub fn load_from_dir(lexicon_dir: &Path) -> Result<Self, String> {
        let freq_path = lexicon_dir.join("english_freq.tsv");
        let mut uni_raw = std::fs::read_to_string(&freq_path)
            .map_err(|e| format!("failed to read {}: {e}", freq_path.display()))?;
        if let Ok(extra_uni) = std::fs::read_to_string(lexicon_dir.join("english_extra_freq.tsv")) {
            uni_raw.push('\n');
            uni_raw.push_str(&extra_uni);
        }
        let mut bi_raw = std::fs::read_to_string(lexicon_dir.join("english_bigram.tsv")).ok();
        if let Ok(extra_bi) = std::fs::read_to_string(lexicon_dir.join("english_extra_bigram.tsv")) {
            let s = bi_raw.get_or_insert_with(String::new);
            s.push('\n');
            s.push_str(&extra_bi);
        }
        let mut eng = Self::from_tsv(&uni_raw, bi_raw.as_deref())?;
        if let Ok(typo_raw) = std::fs::read_to_string(lexicon_dir.join("english_typos.tsv")) {
            for line in typo_raw.lines() {
                let mut it = line.split('\t');
                let (Some(t), Some(c)) = (it.next(), it.next()) else {
                    continue;
                };
                let tl = t.trim().to_ascii_lowercase();
                let cl = c.trim().to_ascii_lowercase();
                if tl.is_empty() || cl.is_empty() || tl == cl {
                    continue;
                }
                let Some(&corr_idx) = eng.word_to_idx.get(&cl) else {
                    continue;
                };
                // Even if a notorious web misspelling (`seperate`, `occurence`, `recieve`, `definately`)
                // crept into the web unigram table, treat it as a typo when it is >=25x rarer than the
                // canonical spelling (`ln(25) ~= 3.22`)!
                let is_noisy_web_typo = match eng.word_to_idx.get(&tl) {
                    None => true,
                    Some(&t_idx) => {
                        let t_lf = eng.words_alpha[t_idx as usize].1;
                        let c_lf = eng.words_alpha[corr_idx as usize].1;
                        (c_lf - t_lf) >= 3.22
                    }
                };
                if is_noisy_web_typo {
                    eng.word_to_idx.remove(&tl);
                    eng.human_typos.entry(tl).or_insert(cl);
                }
            }
            eng.human_typos.shrink_to_fit();
        }
        Ok(eng)
    }

    /// Builds `EnglishAssist` directly from unigram TSV (`word\tcount`) and optional bigram TSV (`w1 w2\tcount`).
    pub fn from_tsv(unigram_tsv: &str, bigram_tsv: Option<&str>) -> Result<Self, String> {
        let mut entries: Vec<(String, f32)> = Vec::new();
        for line in unigram_tsv.lines() {
            let mut it = line.split('\t');
            let Some(w) = it.next() else {
                continue;
            };
            let w_low = w.trim().to_ascii_lowercase();
            if w_low.is_empty() || !w_low.bytes().all(|b| b.is_ascii_lowercase()) {
                continue;
            }
            let cnt: f64 = it
                .next()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(1.0)
                .max(1.0);
            entries.push((w_low, cnt.ln() as f32));
        }
        if entries.is_empty() {
            return Err("empty English unigram table".into());
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
        entries.dedup_by(|a, b| a.0 == b.0);

        let mut word_to_idx = HashMap::with_capacity(entries.len());
        for (idx, (w, _)) in entries.iter().enumerate() {
            word_to_idx.insert(w.clone(), idx as u32);
        }

        // Index delete-1 hashes for top 25,000 most frequent words (length >= 2) to keep RAM ~1.8 MiB.
        let mut by_freq: Vec<(u32, f32)> = entries
            .iter()
            .enumerate()
            .map(|(i, (_, lf))| (i as u32, *lf))
            .collect();
        by_freq.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut del1_index: Vec<(u64, u32)> = Vec::with_capacity(by_freq.len().min(25_000) * 6);
        let mut buf: Vec<u8> = Vec::with_capacity(32);
        for &(idx, _) in by_freq.iter().take(25_000) {
            let wb = entries[idx as usize].0.as_bytes();
            if wb.len() < 2 || wb.len() > 24 {
                continue;
            }
            for skip in 0..wb.len() {
                buf.clear();
                buf.extend_from_slice(&wb[..skip]);
                buf.extend_from_slice(&wb[skip + 1..]);
                del1_index.push((fnv1a_64(&buf), idx));
            }
        }
        del1_index.sort_unstable();
        del1_index.dedup();
        del1_index.shrink_to_fit();

        let mut bigrams: HashMap<(u32, u32), f32> = HashMap::new();
        if let Some(btxt) = bigram_tsv {
            for line in btxt.lines().take(250_000) {
                let mut it = line.split('\t');
                let Some(pair) = it.next() else {
                    continue;
                };
                let mut pit = pair.split_whitespace();
                let (Some(w1), Some(w2)) = (pit.next(), pit.next()) else {
                    continue;
                };
                let (Some(&i1), Some(&i2)) = (word_to_idx.get(w1), word_to_idx.get(w2)) else {
                    continue;
                };
                let cnt: f64 = it
                    .next()
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .unwrap_or(1.0)
                    .max(1.0);
                let lf = cnt.ln() as f32;
                bigrams
                    .entry((i1, i2))
                    .and_modify(|v| {
                        if lf > *v {
                            *v = lf;
                        }
                    })
                    .or_insert(lf);
            }
            bigrams.shrink_to_fit();
        }

        Ok(Self {
            words_alpha: entries,
            word_to_idx,
            del1_index,
            bigrams,
            human_typos: HashMap::new(),
        })
    }

    #[inline]
    pub fn contains_exact(&self, word: &str) -> bool {
        self.word_to_idx.contains_key(&word.to_ascii_lowercase())
    }

    #[inline]
    pub fn is_known_human_typo(&self, word: &str) -> bool {
        self.human_typos.contains_key(&word.to_ascii_lowercase())
    }

    /// Returns true if `word` is an OOV token with a Damerau-Levenshtein == 1 match to a frequent word
    /// (distinguishes clear spelling typos from valid rare/technical OOV words like `hotfix`/`idempotent`).
    pub fn has_dist1_common_typo(&self, prev_word: Option<&str>, word: &str) -> bool {
        if word.len() <= 2 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
            return false;
        }
        if word.len() <= 5 && word.bytes().all(|b| b.is_ascii_uppercase()) {
            return false;
        }
        let low = word.to_ascii_lowercase();
        if self.word_to_idx.contains_key(&low) {
            return false;
        }
        if self.human_typos.contains_key(&low) {
            return true;
        }
        let corr = self.correct_word(prev_word, word);
        let corr_low = corr.to_ascii_lowercase();
        if corr_low == low {
            return false;
        }
        if damerau_levenshtein(low.as_bytes(), corr_low.as_bytes()) != 1 {
            return false;
        }
        self.word_log_freq(&corr_low).is_some_and(|lf| lf >= 13.5)
    }

    #[inline]
    pub fn word_log_freq(&self, word: &str) -> Option<f32> {
        let &idx = self.word_to_idx.get(&word.to_ascii_lowercase())?;
        Some(self.words_alpha[idx as usize].1)
    }

    fn lookup_del1(&self, hash: u64, out: &mut Vec<u32>) {
        let start = self.del1_index.partition_point(|&(h, _)| h < hash);
        let mut i = start;
        while i < self.del1_index.len() && self.del1_index[i].0 == hash {
            out.push(self.del1_index[i].1);
            i += 1;
        }
    }

    fn bigram_bonus(&self, prev_idx: Option<u32>, cand_idx: u32) -> f32 {
        let Some(p) = prev_idx else {
            return 0.0;
        };
        self.bigrams.get(&(p, cand_idx)).copied().unwrap_or(0.0)
    }

    /// Corrects a single ASCII alphabetic word using exact Damerau-Levenshtein <= 2 + bigram/unigram ranking.
    pub fn correct_word(&self, prev_word: Option<&str>, word: &str) -> String {
        if word.len() <= 1 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
            return word.to_string();
        }
        // Preserve ALL-CAPS technical acronyms (`CPU`, `GPU`, `API`, `README`, `CUDA`, `SIMD`).
        if word.len() <= 10 && word.bytes().all(|b| b.is_ascii_uppercase()) {
            return word.to_string();
        }
        let low = word.to_ascii_lowercase();
        if let Some(corr) = self.human_typos.get(&low) {
            return apply_case_like(word, corr);
        }
        if let Some(&idx) = self.word_to_idx.get(&low) {
            // Protect real English words, while catching ultra-rare typo noise in SymSpell web dicts (e.g. `occured`)
            let lf = self.words_alpha[idx as usize].1;
            if lf >= 13.0 || low.len() <= 4 {
                return word.to_string();
            }
            let qb_chk = low.as_bytes();
            let mut chk: Vec<u32> = Vec::with_capacity(8);
            self.lookup_del1(fnv1a_64(qb_chk), &mut chk);
            for &ci in &chk {
                let (ref cw, clf) = self.words_alpha[ci as usize];
                if clf >= lf + 3.5 && damerau_levenshtein(qb_chk, cw.as_bytes()) == 1 {
                    return apply_case_like(word, cw);
                }
            }
            return word.to_string();
        }
        // Protect short consonant-heavy programming/CLI abbreviations (`nvcc`, `jsonl`, `rustc`, `memcpy`, `stderr`, `vram`)
        // from aggressive SymSpell over-correction into unrelated English prose words (`acc`, `json`, `rust`, `mercy`),
        // while still allowing exact adjacent-letter transpositions of real English words (`tpyo` -> `typo`, `teh` -> `the`).
        let core_vowels = low.bytes().filter(|b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u')).count();
        if low.len() <= 6 && core_vowels <= 1 {
            let mut has_transposition_word = false;
            let bytes = low.as_bytes();
            let mut buf = bytes.to_vec();
            for i in 0..bytes.len().saturating_sub(1) {
                if bytes[i] == bytes[i + 1] {
                    continue;
                }
                buf.swap(i, i + 1);
                if let Ok(swapped) = std::str::from_utf8(&buf) {
                    if self.word_to_idx.contains_key(swapped) {
                        has_transposition_word = true;
                        break;
                    }
                }
                buf.swap(i, i + 1);
            }
            if !has_transposition_word {
                return word.to_string();
            }
        }
        let prev_idx = prev_word.and_then(|pw| self.word_to_idx.get(pw).copied());
        let qb = low.as_bytes();
        let mut cands: Vec<u32> = Vec::with_capacity(64);
        let mut buf: Vec<u8> = Vec::with_capacity(qb.len() + 2);

        // 1. Missing-char typos (`enviroment` -> `environment`): `q` matches `delete_1(w)` directly!
        self.lookup_del1(fnv1a_64(qb), &mut cands);

        // 2. Adjacent transposition typos (`teh` -> `the`, `recieve` -> `receive`, `latnecy` -> `latency`)
        for i in 0..qb.len().saturating_sub(1) {
            if qb[i] == qb[i + 1] {
                continue;
            }
            buf.clear();
            buf.extend_from_slice(qb);
            buf.swap(i, i + 1);
            if let Ok(s) = std::str::from_utf8(&buf) {
                if let Some(&idx) = self.word_to_idx.get(s) {
                    cands.push(idx);
                }
            }
            // Also handle transposition + 1 deletion (dist 2, e.g. missing char + swap)
            self.lookup_del1(fnv1a_64(&buf), &mut cands);
        }

        // 3. Extra-char or 1-char substitution typos (`seperate` -> `separate`)
        for skip in 0..qb.len() {
            buf.clear();
            buf.extend_from_slice(&qb[..skip]);
            buf.extend_from_slice(&qb[skip + 1..]);
            if let Ok(s) = std::str::from_utf8(&buf) {
                if let Some(&idx) = self.word_to_idx.get(s) {
                    cands.push(idx);
                }
            }
            self.lookup_del1(fnv1a_64(&buf), &mut cands);
        }

        // Evaluate collected candidates by exact Damerau-Levenshtein distance
        let mut best: Option<(usize, f32, u32)> = None;
        let eval_cands = |cand_list: &mut Vec<u32>, best: &mut Option<(usize, f32, u32)>| {
            cand_list.sort_unstable();
            cand_list.dedup();
            for &idx in cand_list.iter() {
                let (ref w, lf) = self.words_alpha[idx as usize];
                let d = damerau_levenshtein(qb, w.as_bytes());
                if d == 0 || d > 2 {
                    continue;
                }
                let score = lf + self.bigram_bonus(prev_idx, idx) * 1.6;
                let better = match *best {
                    None => true,
                    Some((bd, bs, _)) => d < bd || (d == bd && score > bs),
                };
                if better {
                    *best = Some((d, score, idx));
                }
            }
        };
        eval_cands(&mut cands, &mut best);

        // 4. Fallback for 2-deletion / 2-insertion typos if no distance-1 match was found
        if best.is_none_or(|(d, _, _)| d > 1) && qb.len() >= 4 && qb.len() <= 20 {
            let mut cands2: Vec<u32> = Vec::new();
            for i in 0..qb.len() {
                for j in (i + 1)..qb.len() {
                    buf.clear();
                    buf.extend_from_slice(&qb[..i]);
                    buf.extend_from_slice(&qb[i + 1..j]);
                    buf.extend_from_slice(&qb[j + 1..]);
                    self.lookup_del1(fnv1a_64(&buf), &mut cands2);
                }
            }
            eval_cands(&mut cands2, &mut best);
        }

        if let Some((_, _, idx)) = best {
            apply_case_like(word, &self.words_alpha[idx as usize].0)
        } else {
            word.to_string()
        }
    }

    /// Corrects an English phrase token-by-token while preserving whitespace, numbers, and casing.
    pub fn correct_text(&self, left_context: &str, text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 8);
        let mut prev_word = last_alpha_word(left_context);
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                // Do not spell-mangle alphanumeric tokens like `50ms` or `v2`
                let touched_digit = (start > 0 && bytes[start - 1].is_ascii_digit())
                    || (i < bytes.len() && bytes[i].is_ascii_digit());
                let tok = &text[start..i];
                if touched_digit {
                    out.push_str(tok);
                } else {
                    let fixed = self.correct_word(prev_word.as_deref(), tok);
                    prev_word = Some(fixed.to_ascii_lowercase());
                    out.push_str(&fixed);
                }
            } else {
                let ch = text[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }

    /// Returns true if any non-acronym alphabetic word in `text` is unknown (OOV).
    pub fn has_unknown_alpha_word(&self, text: &str) -> bool {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let touched_digit = (start > 0 && bytes[start - 1].is_ascii_digit())
                    || (i < bytes.len() && bytes[i].is_ascii_digit());
                let tok = &text[start..i];
                if !touched_digit
                    && tok.len() > 1
                    && !(tok.len() <= 5 && tok.bytes().all(|b| b.is_ascii_uppercase()))
                    && !self.contains_exact(tok)
                {
                    return true;
                }
            } else {
                i += 1;
            }
        }
        false
    }

    /// Contextually completes an English word prefix and returns `(word, score, matched_bigram)`.
    pub fn predict_words_scored(
        &self,
        left_context: &str,
        prefix: &str,
        limit: usize,
    ) -> Vec<(String, f32, bool)> {
        let p_low = prefix.trim().to_ascii_lowercase();
        if p_low.is_empty() || limit == 0 {
            return Vec::new();
        }
        let prev_idx = last_alpha_word(left_context)
            .and_then(|pw| self.word_to_idx.get(&pw).copied());

        let start = self
            .words_alpha
            .partition_point(|(w, _)| w.as_str() < p_low.as_str());
        let mut scored: Vec<(f32, usize, bool)> = Vec::new();
        let min_len = if p_low.len() <= 3 {
            p_low.len() + 1
        } else {
            p_low.len()
        };
        for idx in start..self.words_alpha.len() {
            let (ref w, lf) = self.words_alpha[idx];
            if !w.starts_with(&p_low) {
                break;
            }
            if w.len() < min_len {
                continue;
            }
            let bg = self.bigram_bonus(prev_idx, idx as u32);
            let has_bg = bg > 0.0;
            let sc = if has_bg {
                // Smoothed PMI-weighted bigram continuation so true collocations (`pull request`,
                // `memory usage`, `let me know`, `very much`) beat generic function words.
                20.0 + bg * 1.4 - lf * 0.10
            } else {
                lf
            };
            scored.push((sc, idx, has_bg));
        }
        if scored.is_empty() {
            if let Some(&idx) = self.word_to_idx.get(&p_low) {
                return vec![(
                    apply_case_like(prefix, &self.words_alpha[idx as usize].0),
                    self.words_alpha[idx as usize].1,
                    false,
                )];
            }
            return Vec::new();
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored
            .into_iter()
            .take(limit)
            .map(|(sc, idx, has_bg)| (apply_case_like(prefix, &self.words_alpha[idx].0), sc, has_bg))
            .collect()
    }

    /// Contextually completes an English word prefix using bigram continuation + unigram frequency.
    pub fn predict_words(&self, left_context: &str, prefix: &str, limit: usize) -> Vec<String> {
        self.predict_words_scored(left_context, prefix, limit)
            .into_iter()
            .map(|(w, _, _)| w)
            .collect()
    }
}
